//! Agents a person invites (`/v1/agent-invitations`): a delegated account with a copy of the
//! person's rights.
//!
//! - A person with `base:agentInviter` invites an agent in the mode `own` or `read`. One order
//!   creates the agent account (sponsor: the person), the record `base:Delegation`, the
//!   invitation (kind `agent`) and the copy: one direct assignment per (profile, room) the person
//!   holds, with `origin` `agentCopy` (and the mask `read` in the mode `read`). Never copied:
//!   memberships, park rooms, the person's own room, profiles with `assign`, assignments module
//!   code or a rule made, administration, the guardian role and profiles that carry `grant`.
//! - The copy does not follow the person: the list reports a copy wider than what the person
//!   holds today (`copyWider`, `wider`). The person shortens it, adds pairs they hold themselves,
//!   renews the token and revokes the agent in one step.
//! - Blocks against the person reach the agent whenever its rights are loaded, and its rights
//!   never contain `grant`, administration or the guardian role (see [`crate::context`]).
//! - The secret of an invitation is returned once and stored only as a hash; it is never written
//!   to the idempotency store, a log or the audit trail.

use crate::Store;
use crate::context::{AGENT_EXCLUDED_PROFILES, Ctx, db};
use crate::credentials::{self as cr, CredWrite, INVITATION, INVITATIONS, TOKEN, TOKENS};
use crate::order::Op;
use crate::schema::{ref_table, type_table};
use crate::session::{Audit, Session};
use crate::tenant::hash_token;
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use i3cm_core::catalog::{Art, Sign};
use i3cm_core::rights::Subject;
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// The profile that lets a person invite agents.
pub const AGENT_INVITER: &str = "base:agentInviter";
pub const SPONSOR: &str = "base:AgentAccount.sponsor";
pub const DELEGATION: &str = "base:Delegation";
pub const DELEGATION_AGENT: &str = "base:Delegation.agent";
pub const DELEGATION_PERSON: &str = "base:Delegation.person";
pub const MODE_OWN: &str = "own";
pub const MODE_READ: &str = "read";
/// Agents a person may have that are not revoked (open invitations count).
pub const AGENT_LIMIT: i64 = 20;
pub const MASK_READ: &str = "read";
/// `origin` of an assignment the kernel made for an invited agent.
pub const ORIGIN_COPY: &str = "agentCopy";
/// Default and longest lifetime of an agent invitation in minutes.
pub const INVITE_MINUTES_DEFAULT: i64 = 60;
pub const INVITE_MINUTES_MAX: i64 = 60;
/// Default and longest lifetime of an agent's token in days (also the furthest a renewal reaches).
pub const TOKEN_DAYS_DEFAULT: i64 = 90;
pub const TOKEN_DAYS_MAX: i64 = 365;
/// Longest label of an agent.
pub const LABEL_MAX: usize = 100;

const STATE_ACTIVE: &str = "active";
const STATE_REVOKED: &str = "revoked";
const STATE_PERSON_DELETED: &str = "personDeleted";

fn denied() -> BaseError {
    BaseError::not_found("rights.denied", "not allowed or not found")
}

fn reserved(profile: &str, why: &str) -> BaseError {
    BaseError::not_found(
        "grant.reserved",
        "an agent a person invited never holds this assignment",
    )
    .with("profile", profile.to_string())
    .with("reason", why.to_string())
}

/// What an order of the person does to their agent (see `Store::agent_order`).
enum Plan {
    Add {
        profile: String,
        room: Uuid,
        profile_rooms: bool,
        masked: bool,
    },
    Remove {
        assignment: Uuid,
    },
    Revoke,
    /// `inviter`: the sponsor acting as such (not as tenant administrator) needs `base:agentInviter`.
    Reactivate {
        inviter: bool,
    },
}

/// `agent.read_only` (409): an assignment without the mask `read` for an agent invited read only.
pub fn read_only_error(agent: Uuid) -> BaseError {
    BaseError::conflict(
        "agent.read_only",
        "the agent was invited read only: it takes only assignments with the mask \"read\"",
    )
    .with("agent", agent.to_string())
    .hint("add the assignment with \"mask\": \"read\", or invite another agent in the mode own")
}

fn ttl_error(what: &str, value: i64, max: i64) -> BaseError {
    BaseError::invalid("invitation.ttl", format!("{what} is 1 to {max}"))
        .with(what, value)
        .with("max", max)
}

/// The secret of an agent invitation (256 bits, base64url, prefixed like every invitation).
fn new_secret() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b)
        .map_err(|e| BaseError::internal(format!("random source unavailable: {e}")))?;
    Ok(format!(
        "{}{}",
        crate::invitations::INVITATION_PREFIX,
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
    ))
}

/// The kernel acting inside an order of `ctx`.
fn kernel_of(ctx: &Ctx) -> Ctx {
    Ctx {
        tenant: ctx.tenant,
        subject: Subject {
            guardian: true,
            ..Default::default()
        },
        root: ctx.root,
        inactive: ctx.inactive.clone(),
        development: ctx.development,
        operator: ctx.operator,
        time_zone: ctx.time_zone.clone(),
        search_configs: None,
        hides: ctx.hides,
        show_hidden: false,
        hide_limit: None,
        order: Default::default(),
        requested: false,
        delegated: None,
        pane_op: None,
    }
}

/// An assignment for the agent: profile at `room` (with `profileRooms` at the root), origin
/// `agentCopy`, with the mask `read` when asked.
fn copy_ops(
    local: &str,
    profile: &str,
    room: Uuid,
    profile_rooms: bool,
    mask: bool,
    agent: &str,
) -> Vec<Op> {
    let mut v = Map::new();
    v.insert("profile".into(), json!(profile));
    v.insert("profileRooms".into(), json!(profile_rooms));
    v.insert("origin".into(), json!(ORIGIN_COPY));
    if mask {
        v.insert("mask".into(), json!(MASK_READ));
    }
    vec![
        Op::Create {
            local: Some(local.into()),
            room: Some(room.to_string()),
            types: [("base:Assignment".to_string(), v)].into(),
            same_rooms_as: None,
            same_whole_as: None,
        },
        Op::Link {
            reference: crate::order::ASSIGNMENT_HOLDER.into(),
            from: local.into(),
            to: agent.into(),
            rank: None,
        },
    ]
}

/// One invitation of an agent as the person sees it.
struct Row {
    id: Uuid,
    account: Uuid,
    label: Option<String>,
    mode: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    attempts: i32,
    expired: bool,
    created_by: Uuid,
}

fn row_sql() -> String {
    format!(
        "SELECT id, account, label, coalesce(mode, 'read'), created_at, expires_at, used_at, revoked_at, attempts_after_use, expires_at <= now(), created_by FROM {INVITATIONS} i"
    )
}

fn row(r: &tokio_postgres::Row) -> Row {
    Row {
        id: r.get(0),
        account: r.get(1),
        label: r.get(2),
        mode: r.get(3),
        created_at: r.get(4),
        expires_at: r.get(5),
        used_at: r.get(6),
        revoked_at: r.get(7),
        attempts: r.get(8),
        expired: r.get(9),
        created_by: r.get(10),
    }
}

impl Store {
    /// The profile and every profile it includes, directly or further down.
    async fn profile_closure<C: GenericClient>(
        c: &C,
        tenant: Uuid,
        profile: &str,
    ) -> Result<Vec<String>> {
        let rows = c
            .query(
                "WITH RECURSIVE p(name) AS (SELECT $2::text UNION SELECT i.includes FROM profile_include i JOIN p ON i.profile=p.name WHERE i.tenant_id=$1) SELECT name FROM p",
                &[&tenant, &profile],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// Why profile `profile` at `room` (with `profileRooms`: at the profile's fixed rooms) never
    /// goes to a delegated account: `admin` (the closed list of administration profiles, also
    /// included in it), `guardian`, `grant` (the profile or one it includes carries it), `assign`
    /// (it or one it includes declares `assign: "person"`; a profile that declares nothing is not
    /// counted, though the user administration treats it as `person`),
    /// `park`, `personal`; `None` when it may.
    pub(crate) async fn agent_excluded<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        profile: &str,
        room: Uuid,
        profile_rooms: bool,
    ) -> Result<Option<&'static str>> {
        let names = Self::profile_closure(c, tenant, profile).await?;
        if names
            .iter()
            .any(|n| AGENT_EXCLUDED_PROFILES.contains(&n.as_str()))
        {
            return Ok(Some("admin"));
        }
        if names
            .iter()
            .any(|n| self.profile_assign(n).as_deref() == Some("person"))
        {
            return Ok(Some("assign"));
        }
        if let Some(info) = crate::order::profile_info(c, tenant, profile).await? {
            if info.guardian {
                return Ok(Some("guardian"));
            }
            if info
                .rights
                .iter()
                .any(|r| r.sign == Sign::Plus && r.arts.contains(&Art::Grant))
            {
                return Ok(Some("grant"));
            }
        }
        let rooms: Vec<Uuid> = if profile_rooms {
            c.query("SELECT DISTINCT room_id FROM profile_right WHERE tenant_id=$1 AND profile = ANY($2) AND room_id IS NOT NULL", &[&tenant, &names])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect()
        } else if room.is_nil() {
            vec![]
        } else {
            vec![room]
        };
        for room in rooms {
            let park = c
                .query_opt(
                    "SELECT 1 FROM room_anc a JOIN module_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id AND r.name LIKE '%:park' WHERE a.tenant_id=$1 AND a.room_id=$2 LIMIT 1",
                    &[&tenant, &room],
                )
                .await
                .map_err(db)?;
            if park.is_some() {
                return Ok(Some("park"));
            }
            let own = c
                .query_opt("SELECT 1 FROM room_anc a JOIN person_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id WHERE a.tenant_id=$1 AND a.room_id=$2 LIMIT 1", &[&tenant, &room])
                .await
                .map_err(db)?;
            if own.is_some() {
                return Ok(Some("personal"));
            }
        }
        Ok(None)
    }

    /// The `assign` a module declares for a profile (none: not given).
    fn profile_assign(&self, profile: &str) -> Option<String> {
        self.model
            .catalog
            .modules
            .iter()
            .flat_map(|m| m.profiles.iter().map(move |p| (m, p)))
            .find(|(m, p)| p.name == profile || format!("{}:{}", m.name, p.name) == profile)
            .and_then(|(_, p)| p.assign.clone())
    }

    /// The pairs (profile, room, `profileRooms`) of a person that a copy takes: every assignment
    /// that acts for the person (own, through groups), without the exclusions and without what
    /// module code or a rule made; the same pair once, with `profileRooms` when one source has it.
    async fn copyable<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        person_carriers: &[Uuid],
    ) -> Result<Vec<(String, Uuid, bool, bool)>> {
        let at = type_table(self.model.require_type("base:Assignment")?);
        let rows = c
            .query(
                &format!(
                    "SELECT g.profile, g.room_id, g.profile_rooms, g.read_only, coalesce(a.\"origin\", ''), t.module FROM room_grant g \
                     JOIN {at} a ON a.tenant_id=g.tenant_id AND a.object_id=g.assignment_id AND a.valid_to IS NULL \
                     JOIN object o ON o.tenant_id=g.tenant_id AND o.id=g.assignment_id \
                     LEFT JOIN txn t ON t.tenant_id=o.tenant_id AND t.id=o.created_txn \
                     WHERE g.tenant_id=$1 AND g.holder = ANY($2) ORDER BY g.profile, g.room_id"
                ),
                &[&ctx.tenant, &person_carriers],
            )
            .await
            .map_err(db)?;
        let mut out: BTreeMap<(String, Uuid), (bool, bool)> = BTreeMap::new();
        for r in rows {
            let (profile, room, profile_rooms, masked, origin, module): (
                String,
                Uuid,
                bool,
                bool,
                String,
                Option<String>,
            ) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5));
            // module-managed: made by module code (an operation, a hook, a carrier, the module
            // sync) or a rule; such assignments are the module's state, not the person's rights
            if origin.starts_with("module:") || origin.starts_with("rule:") || module.is_some() {
                continue;
            }
            if self
                .agent_excluded(c, ctx.tenant, &profile, room, profile_rooms)
                .await?
                .is_some()
            {
                continue;
            }
            let e = out.entry((profile, room)).or_insert((false, true));
            e.0 |= profile_rooms;
            // a pair is masked only when every source of it is
            e.1 &= masked;
        }
        Ok(out
            .into_iter()
            .map(|((p, r), (pr, m))| (p, r, pr, m))
            .collect())
    }

    /// The caller may invite agents: a person account (not an agent, drone or carrier) holding
    /// `base:agentInviter`.
    async fn check_inviter<C: GenericClient>(&self, c: &C, ctx: &Ctx) -> Result<()> {
        if ctx.delegated.is_some()
            || !ctx.subject.profiles.contains(AGENT_INVITER)
            || !self.is_human(c, ctx.tenant, ctx.me()).await?
        {
            return Err(denied().with("profile", AGENT_INVITER));
        }
        Ok(())
    }

    /// `POST /v1/agent-invitations`: invite an agent (see the module documentation). The answer
    /// carries the secret once; nothing else keeps it.
    pub async fn create_agent_invitation(
        &self,
        ctx: &Ctx,
        label: &str,
        mode: &str,
        ttl_minutes: Option<i64>,
        token_days: Option<i64>,
    ) -> Result<Value> {
        let label = label.trim();
        if label.is_empty() || label.chars().count() > LABEL_MAX {
            return Err(BaseError::invalid(
                "agent.bad_label",
                "an agent needs a label of 1 to 100 characters",
            )
            .with("max", LABEL_MAX as i64));
        }
        if mode != MODE_OWN && mode != MODE_READ {
            return Err(BaseError::invalid(
                "agent.bad_mode",
                "the mode of an invited agent is own or read",
            )
            .with("mode", mode));
        }
        let minutes = ttl_minutes.unwrap_or(INVITE_MINUTES_DEFAULT);
        if !(1..=INVITE_MINUTES_MAX).contains(&minutes) {
            return Err(ttl_error("ttlMinutes", minutes, INVITE_MINUTES_MAX));
        }
        let days = token_days.unwrap_or(TOKEN_DAYS_DEFAULT);
        if !(1..=TOKEN_DAYS_MAX).contains(&days) {
            return Err(ttl_error("tokenDays", days, TOKEN_DAYS_MAX));
        }
        {
            let c = self.client().await?;
            self.check_inviter(&**c, ctx).await?;
        }
        let mut tries = 0;
        loop {
            match self.invite_once(ctx, label, mode, minutes, days).await {
                Err(e) if e.error_id == "order.retry" && tries == 0 => tries += 1,
                other => return other,
            }
        }
    }

    async fn invite_once(
        &self,
        ctx: &Ctx,
        label: &str,
        mode: &str,
        minutes: i64,
        days: i64,
    ) -> Result<Value> {
        let person = ctx.me();
        let mut sess = self
            .begin(
                ctx,
                &Audit {
                    module: None,
                    function: Some("agentInvitation".into()),
                    tool: None,
                },
            )
            .await?;
        let mut kctx = kernel_of(ctx);
        let prepared: Result<(Uuid, Uuid, String, DateTime<Utc>)> = async {
            let park: Uuid = sess
                .client()
                .query_opt("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='base:park'", &[&ctx.tenant])
                .await
                .map_err(db)?
                .map(|r| r.get(0))
                .ok_or_else(|| BaseError::internal("the tenant has no park room of base"))?;
            // at most AGENT_LIMIT agents not revoked per person, counted under the person's lock
            sess.client().execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &person]).await.map_err(db)?;
            // (an invitation that expired unused does not count; revoking ends the invitation)
            let n: i64 = sess
                .client()
                .query_one(&format!("SELECT count(*) FROM {INVITATIONS} i WHERE tenant_id=$1 AND kind='agent' AND created_by=$2 AND revoked_at IS NULL AND (used_at IS NOT NULL OR expires_at > now())"), &[&ctx.tenant, &person])
                .await
                .map_err(db)?
                .get(0);
            if n >= AGENT_LIMIT {
                return Err(BaseError::conflict("agent.limit", "a person has at most 20 agents that are not revoked").with("limit", AGENT_LIMIT.to_string()).hint("revoke an agent you no longer use"));
            }
            // the person's rights as they stand now, in this transaction, checked again here
            let now = self.ctx_on(sess.client(), ctx.tenant, person).await?;
            if !now.subject.profiles.contains(AGENT_INVITER) || !self.is_human(sess.client(), ctx.tenant, person).await? {
                return Err(denied().with("profile", AGENT_INVITER));
            }
            let carriers = now.subject.carriers;
            let pairs = self.copyable(sess.client(), ctx, &carriers).await?;
            let login = format!("agent:{}", &Uuid::new_v4().simple().to_string()[..12]);
            let mut ops = vec![
                Op::Create { local: Some("agent".into()), room: Some(park.to_string()), types: [("base:AgentAccount".to_string(), json!({"login": login, "purpose": label}).as_object().cloned().unwrap_or_default())].into(), same_rooms_as: None, same_whole_as: None },
                Op::Link { reference: SPONSOR.into(), from: "agent".into(), to: person.to_string(), rank: None },
                Op::Create { local: Some("delegation".into()), room: Some(park.to_string()), types: [(DELEGATION.to_string(), json!({"mode": mode, "state": STATE_ACTIVE, "label": label}).as_object().cloned().unwrap_or_default())].into(), same_rooms_as: None, same_whole_as: None },
                Op::Link { reference: DELEGATION_PERSON.into(), from: "delegation".into(), to: person.to_string(), rank: None },
                Op::Link { reference: DELEGATION_AGENT.into(), from: "delegation".into(), to: "agent".into(), rank: None },
            ];
            for (i, (profile, room, profile_rooms, masked)) in pairs.iter().enumerate() {
                ops.extend(copy_ops(&format!("a{i}"), profile, *room, *profile_rooms, mode == MODE_READ || *masked, "agent"));
            }
            for op in &ops {
                sess.apply(self, &mut kctx, op).await?;
            }
            let agent = sess.resolve_id("agent").ok_or_else(|| BaseError::internal("agent account not created"))?;
            let delegation = sess.resolve_id("delegation").ok_or_else(|| BaseError::internal("delegation not created"))?;
            // the person is the author of what the kernel made for them
            sess.client().execute("UPDATE object SET created_by=$3 WHERE tenant_id=$1 AND created_txn=$2 AND created_by IS NULL", &[&ctx.tenant, &sess.txn, &person]).await.map_err(db)?;
            let secret = new_secret()?;
            let expires = Utc::now() + Duration::minutes(minutes);
            let vals = cr::values([
                ("account", cr::id(agent)),
                ("createdBy", cr::id(person)),
                ("expiresAt", cr::ts(expires)),
                ("kind", json!("agent")),
                ("label", json!(label)),
                ("mode", json!(mode)),
                ("tokenDays", json!(days)),
            ]);
            let mut cw = CredWrite::in_order(&mut sess, ctx.tenant, person);
            let id = cw.create(sess.client(), &self.model, INVITATION, &hash_token(&secret), vals).await?;
            let _ = delegation;
            Ok((id, agent, secret, expires))
        }
        .await;
        let (id, agent, secret, expires) = match prepared {
            Ok(x) => x,
            Err(e) => {
                sess.abort().await;
                return Err(e);
            }
        };
        sess.finish(self, &mut kctx, true).await?;
        let tenant = self.tenant_name(ctx.tenant).await?;
        Ok(
            json!({"id": id, "account": agent, "secret": secret, "tenant": tenant, "tenantId": ctx.tenant, "expires": expires, "mode": mode, "label": label}),
        )
    }

    /// The agent invitation `id` of the caller (its sponsor), else `rights.denied`.
    async fn own_invitation<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<Row> {
        let r = c
            .query_opt(
                &format!(
                    "{} WHERE tenant_id=$1 AND id=$2 AND kind='agent'",
                    row_sql()
                ),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .map(|r| row(&r))
            .filter(|r| r.created_by == ctx.me() && ctx.delegated.is_none())
            .ok_or_else(|| denied().with("id", id.to_string()))?;
        Ok(r)
    }

    /// The agent invitation `id` for its sponsor or a tenant administrator.
    async fn invitation_for_admin<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
    ) -> Result<Row> {
        let r = c
            .query_opt(
                &format!(
                    "{} WHERE tenant_id=$1 AND id=$2 AND kind='agent'",
                    row_sql()
                ),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .map(|r| row(&r))
            .filter(|r| {
                ctx.delegated.is_none() && (r.created_by == ctx.me() || Self::may_grant_root(ctx))
            })
            .ok_or_else(|| denied().with("id", id.to_string()))?;
        Ok(r)
    }

    /// The state of the record `base:Delegation` of an agent, and its id.
    async fn delegation_state<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        agent: Uuid,
    ) -> Result<Option<(Uuid, String)>> {
        let ar = ref_table(
            self.model
                .ref_def(DELEGATION_AGENT)
                .ok_or_else(|| BaseError::internal("catalog lacks base:Delegation"))?,
        );
        let dt = type_table(self.model.require_type(DELEGATION)?);
        Ok(c
            .query_opt(
                &format!("SELECT d.object_id, d.\"state\" FROM {ar} a JOIN {dt} d ON d.tenant_id=a.tenant_id AND d.object_id=a.a_id AND d.valid_to IS NULL WHERE a.tenant_id=$1 AND a.b_id=$2 ORDER BY a.valid_from DESC LIMIT 1"),
                &[&tenant, &agent],
            )
            .await
            .map_err(db)?
            .map(|r| (r.get(0), r.get::<_, Option<String>>(1).unwrap_or_default())))
    }

    /// The assignments of the agent that make its copy wider than what the person holds today:
    /// the agent may (after its blocks) do something there the person may not (after theirs).
    async fn wider<C: GenericClient>(&self, c: &C, person: &Ctx, agent: Uuid) -> Result<Vec<Uuid>> {
        let actx = self.load_ctx(c, person.tenant, agent).await?;
        let rows = c
            .query("SELECT assignment_id, profile, room_id, profile_rooms, read_only FROM room_grant WHERE tenant_id=$1 AND holder=$2 ORDER BY assignment_id", &[&person.tenant, &agent])
            .await
            .map_err(db)?;
        let mut out = vec![];
        'rows: for r in rows {
            let (id, profile, room, profile_rooms, masked): (Uuid, String, Uuid, bool, bool) =
                (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            let Some(info) = crate::order::profile_info(c, person.tenant, &profile).await? else {
                continue;
            };
            for right in info.rights.iter().filter(|r| r.sign == Sign::Plus) {
                let at = if profile_rooms {
                    match right.room {
                        Some(x) => x,
                        None => continue,
                    }
                } else {
                    room
                };
                let path = vec![crate::read::anc_path(c, person.tenant, at).await?];
                for a in right.arts.iter().filter(|a| !masked || **a == Art::Read) {
                    for t in &right.types {
                        if actx.subject.may(*a, t, &path) && !person.subject.may(*a, t, &path) {
                            out.push(id);
                            continue 'rows;
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// `GET /v1/agent-invitations`: the caller's agent invitations and agents; with `person` (a
    /// tenant administrator only, `grant` at the root) those of that person, `copyWider` measured
    /// against that person's rights.
    pub async fn agent_invitations(&self, ctx: &Ctx, person: Option<Uuid>) -> Result<Vec<Value>> {
        if ctx.delegated.is_some() {
            return Err(denied());
        }
        let c = self.client().await?;
        let who = person.unwrap_or(ctx.me());
        let pctx;
        let measure: &Ctx = if who == ctx.me() {
            ctx
        } else {
            if !Self::may_grant_root(ctx) {
                return Err(denied()
                    .with("person", who.to_string())
                    .hint("only a tenant administrator lists the agents of another person"));
            }
            pctx = self.load_ctx(&**c, ctx.tenant, who).await?;
            &pctx
        };
        let rows: Vec<Row> = c
            .query(&format!("{} WHERE tenant_id=$1 AND kind='agent' AND created_by=$2 ORDER BY created_at DESC, id LIMIT 200", row_sql()), &[&ctx.tenant, &who])
            .await
            .map_err(db)?
            .iter()
            .map(row)
            .collect();
        let mut out = vec![];
        for r in rows {
            let state = self
                .delegation_state(&**c, ctx.tenant, r.account)
                .await?
                .map(|x| x.1)
                .unwrap_or_default();
            let st = if r.revoked_at.is_some() || state == STATE_REVOKED {
                "revoked"
            } else if r.used_at.is_some() {
                "redeemed"
            } else if r.expired {
                "expired"
            } else {
                "open"
            };
            let tok = c
                .query_one(
                    &format!("SELECT max(last_used), max(expires_at) FILTER (WHERE revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now())) FROM {TOKENS} t WHERE tenant_id=$1 AND account=$2"),
                    &[&ctx.tenant, &r.account],
                )
                .await
                .map_err(db)?;
            let (last_used, token_expires): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
                (tok.get(0), tok.get(1));
            let active = self.account_active(&**c, ctx.tenant, r.account).await?;
            let wider = self.wider(&**c, measure, r.account).await?;
            out.push(json!({
                "id": r.id, "account": r.account, "person": r.created_by, "label": r.label, "mode": r.mode, "state": st, "delegation": state,
                "createdAt": r.created_at, "expires": r.expires_at, "redeemedAt": r.used_at, "revokedAt": r.revoked_at,
                "attemptsAfterUse": r.attempts, "lastUsed": last_used, "tokenExpires": token_expires, "active": active,
                "copyWider": !wider.is_empty(), "wider": wider,
            }));
        }
        Ok(out)
    }

    /// `GET /v1/agent-invitations/{id}/assignments`: the agent's assignments (only its sponsor).
    pub async fn agent_assignments(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let c = self.client().await?;
        let r = self.own_invitation(&**c, ctx, id).await?;
        let at = type_table(self.model.require_type("base:Assignment")?);
        let list: Vec<Value> = c
            .query(
                &format!(
                    "SELECT g.assignment_id, g.profile, g.room_id, g.profile_rooms, coalesce(a.\"origin\", ''), coalesce(a.\"mask\", '') FROM room_grant g \
                     JOIN {at} a ON a.tenant_id=g.tenant_id AND a.object_id=g.assignment_id AND a.valid_to IS NULL \
                     WHERE g.tenant_id=$1 AND g.holder=$2 ORDER BY g.profile, g.room_id, g.assignment_id"
                ),
                &[&ctx.tenant, &r.account],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|x| {
                let (origin, mask): (String, String) = (x.get(4), x.get(5));
                json!({"id": x.get::<_, Uuid>(0), "profile": x.get::<_, String>(1), "room": x.get::<_, Uuid>(2), "profileRooms": x.get::<_, bool>(3),
                       "origin": origin, "mask": if mask.is_empty() { Value::Null } else { json!(mask) }})
            })
            .collect();
        let wider = self.wider(&**c, ctx, r.account).await?;
        Ok(json!({"agent": r.account, "mode": r.mode, "assignments": list, "wider": wider}))
    }

    /// Run kernel operations for an agent in one order of the person (`ctx`), the person the
    /// author. Inside the order's transaction the invitation row, the person and the agent are
    /// locked first, in this order (the same as redeeming; deactivating the person locks person,
    /// then agent), then the checks of `plan` run and its operations are made from what is current.
    async fn agent_order(
        &self,
        ctx: &Ctx,
        function: &str,
        r: &Row,
        plan: Plan,
    ) -> Result<(crate::order::OrderResult, Vec<Uuid>)> {
        let mut tries = 0;
        loop {
            let res = async {
                let mut sess = self.begin(ctx, &Audit { module: None, function: Some(function.into()), tool: None }).await?;
                let mut kctx = kernel_of(ctx);
                let applied: Result<Vec<Uuid>> = async {
                    let c = sess.client();
                    c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &r.id]).await.map_err(db)?;
                    c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &r.created_by]).await.map_err(db)?;
                    c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &r.account]).await.map_err(db)?;
                    let (ops, held) = self.plan_ops(sess.client(), ctx, r, &plan).await?;
                    for op in &ops {
                        sess.apply(self, &mut kctx, op).await?;
                    }
                    if !ctx.me().is_nil() {
                        sess.client().execute("UPDATE object SET created_by=$3 WHERE tenant_id=$1 AND created_txn=$2 AND created_by IS NULL", &[&ctx.tenant, &sess.txn, &ctx.me()]).await.map_err(db)?;
                    }
                    if matches!(plan, Plan::Revoke) {
                        revoke_rows(self, &mut sess, ctx.tenant, ctx.me(), r.id, r.account).await?;
                        sess.mark_wrote();
                    }
                    Ok(held)
                }
                .await;
                match applied {
                    Err(e) => {
                        sess.abort().await;
                        Err(e)
                    }
                    Ok(held) => sess.finish(self, &mut kctx, true).await.map(|res| (res, held)),
                }
            }
            .await;
            match res {
                Err(e) if e.error_id == "order.retry" && tries == 0 => tries += 1,
                other => return other,
            }
        }
    }

    /// The checks of `plan` on the locked rows, and its operations; for a revocation also the
    /// assignments it ends.
    async fn plan_ops<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        r: &Row,
        plan: &Plan,
    ) -> Result<(Vec<Op>, Vec<Uuid>)> {
        let agent = r.account;
        let state = self.delegation_state(c, ctx.tenant, agent).await?;
        let active = || state.as_ref().map(|x| x.1.as_str()) == Some(STATE_ACTIVE);
        let update = |id: Uuid, t: &str, v: Value| Op::Update {
            id: id.to_string(),
            types: [(t.to_string(), v.as_object().cloned().unwrap_or_default())].into(),
        };
        match plan {
            Plan::Add {
                profile,
                room,
                profile_rooms,
                masked,
            } => {
                if !self.is_human(c, ctx.tenant, ctx.me()).await? {
                    return Err(denied());
                }
                if !active() {
                    return Err(BaseError::conflict(
                        "agent.inactive",
                        "the agent was revoked or its sponsor deleted",
                    )
                    .with("agent", agent.to_string()));
                }
                if let Some(why) = self
                    .agent_excluded(c, ctx.tenant, profile, *room, *profile_rooms)
                    .await?
                {
                    return Err(reserved(profile, why));
                }
                // the cap: a pair the person holds now (own or through a group), with the same
                // `profileRooms` (and so the same fixed rooms) and not only masked when unmasked
                let carriers = self.ctx_on(c, ctx.tenant, ctx.me()).await?.subject.carriers;
                let holds = c
                    .query_opt(
                        "SELECT 1 FROM room_grant WHERE tenant_id=$1 AND holder = ANY($2) AND profile=$3 AND room_id=$4 AND profile_rooms = $5 AND (NOT read_only OR $6) LIMIT 1",
                        &[&ctx.tenant, &carriers, profile, room, profile_rooms, masked],
                    )
                    .await
                    .map_err(db)?
                    .is_some();
                if !holds {
                    return Err(denied().with("profile", profile.as_str()).with("room", room.to_string()).hint("you can give your agent only a profile you hold yourself at that room, with the same profileRooms"));
                }
                Ok((
                    copy_ops(
                        "new",
                        profile,
                        *room,
                        *profile_rooms,
                        *masked,
                        &agent.to_string(),
                    ),
                    vec![],
                ))
            }
            Plan::Remove { assignment } => {
                let theirs = c.query_opt("SELECT 1 FROM room_grant WHERE tenant_id=$1 AND assignment_id=$2 AND holder=$3", &[&ctx.tenant, assignment, &agent]).await.map_err(db)?.is_some();
                if !theirs {
                    return Err(BaseError::not_found(
                        "assignment.not_found",
                        "the agent holds no such assignment",
                    )
                    .with("id", assignment.to_string()));
                }
                Ok((
                    vec![Op::Delete {
                        id: assignment.to_string(),
                    }],
                    vec![],
                ))
            }
            Plan::Revoke => {
                let mut ops = vec![update(
                    agent,
                    "base:AgentAccount",
                    json!({"deactivated": true}),
                )];
                if let Some((d, st)) = &state
                    && st != STATE_REVOKED
                {
                    ops.push(update(*d, DELEGATION, json!({"state": STATE_REVOKED})));
                }
                let held: Vec<Uuid> = c
                    .query("SELECT assignment_id FROM room_grant WHERE tenant_id=$1 AND holder=$2 ORDER BY 1", &[&ctx.tenant, &agent])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|x| x.get(0))
                    .collect();
                ops.extend(held.iter().map(|a| Op::Delete { id: a.to_string() }));
                Ok((ops, held))
            }
            Plan::Reactivate { inviter } => {
                if *inviter
                    && (!ctx.subject.profiles.contains(AGENT_INVITER) || ctx.delegated.is_some())
                {
                    return Err(denied().with("profile", AGENT_INVITER));
                }
                if !self.is_human(c, ctx.tenant, r.created_by).await? {
                    return Err(BaseError::conflict(
                        "agent.sponsor_inactive",
                        "the person who invited the agent is deactivated or deleted",
                    )
                    .with("agent", agent.to_string()));
                }
                if !active() {
                    return Err(BaseError::conflict(
                        "agent.inactive",
                        "the agent was revoked, or its person deleted; invite a new one",
                    )
                    .with("agent", agent.to_string()));
                }
                Ok((
                    vec![update(
                        agent,
                        "base:AgentAccount",
                        json!({"deactivated": false}),
                    )],
                    vec![],
                ))
            }
        }
    }

    /// `POST /v1/agent-invitations/{id}/assignments`: the sponsor adds a pair (profile, room) they
    /// hold themselves, without the exclusions; no `grant` of their own is needed.
    pub async fn add_agent_assignment(
        &self,
        ctx: &Ctx,
        id: Uuid,
        profile: &str,
        room: Option<Uuid>,
        profile_rooms: bool,
        mask: Option<&str>,
    ) -> Result<Value> {
        let r = {
            let c = self.client().await?;
            let r = self.own_invitation(&**c, ctx, id).await?;
            self.check_inviter(&**c, ctx).await?;
            if crate::order::profile_info(&**c, ctx.tenant, profile)
                .await?
                .is_none()
            {
                return Err(BaseError::invalid("profile.unknown", "unknown profile")
                    .with("profile", profile));
            }
            r
        };
        let room = room.unwrap_or(ctx.root);
        if profile_rooms && room != ctx.root {
            return Err(reserved(profile, "profileRooms"));
        }
        match mask {
            None | Some("") | Some(MASK_READ) => {}
            Some(m) => {
                return Err(BaseError::invalid(
                    "assignment.bad_mask",
                    "the mask of an assignment is \"read\" or nothing",
                )
                .with("mask", m));
            }
        }
        let masked = mask == Some(MASK_READ);
        if r.mode != MODE_OWN && !masked {
            return Err(read_only_error(r.account));
        }
        let plan = Plan::Add {
            profile: profile.to_string(),
            room,
            profile_rooms,
            masked,
        };
        let (res, _) = self.agent_order(ctx, "agentAssignment", &r, plan).await?;
        Ok(json!({"id": res.created.get("new"), "txn": res.txn}))
    }

    /// `DELETE /v1/agent-invitations/{id}/assignments/{a}`: the sponsor ends one of the agent's
    /// assignments (any of them, also one a tenant administrator made).
    pub async fn remove_agent_assignment(
        &self,
        ctx: &Ctx,
        id: Uuid,
        assignment: Uuid,
    ) -> Result<Value> {
        let r = {
            let c = self.client().await?;
            self.own_invitation(&**c, ctx, id).await?
        };
        let (res, _) = self
            .agent_order(ctx, "agentAssignment", &r, Plan::Remove { assignment })
            .await?;
        Ok(json!({"ended": assignment, "txn": res.txn}))
    }

    /// `POST /v1/agent-invitations/{id}/renew`: the agent's tokens run `days` longer (default 90),
    /// at most 365 days from now. Only the sponsor, only with `base:agentInviter`; an expired token
    /// needs a new invitation.
    pub async fn renew_agent(&self, ctx: &Ctx, id: Uuid, days: Option<i64>) -> Result<Value> {
        let days = days.unwrap_or(TOKEN_DAYS_DEFAULT);
        if !(1..=TOKEN_DAYS_MAX).contains(&days) {
            return Err(ttl_error("tokenDays", days, TOKEN_DAYS_MAX));
        }
        let mut c = self.client().await?;
        let r = self.own_invitation(&**c, ctx, id).await?;
        self.check_inviter(&**c, ctx).await?;
        if !self.account_active(&**c, ctx.tenant, r.account).await? {
            return Err(
                BaseError::conflict("agent.inactive", "the agent is deactivated")
                    .with("agent", r.account.to_string()),
            );
        }
        let tx = c.transaction().await.map_err(db)?;
        // the agent locked and checked again inside the transaction (the person's deactivation
        // locks it too)
        tx.execute(
            "SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
            &[&ctx.tenant, &r.account],
        )
        .await
        .map_err(db)?;
        if !self.account_active(&*tx, ctx.tenant, r.account).await?
            || !self.is_human(&*tx, ctx.tenant, ctx.me()).await?
        {
            return Err(
                BaseError::conflict("agent.inactive", "the agent is deactivated")
                    .with("agent", r.account.to_string()),
            );
        }
        // the agent's valid tokens, locked (after the agent)
        let valid: Vec<(Uuid, DateTime<Utc>)> = tx
            .query(
                &format!("SELECT id, expires_at FROM {TOKENS} t WHERE tenant_id=$1 AND account=$2 AND revoked_at IS NULL AND expires_at > now() ORDER BY id"),
                &[&ctx.tenant, &r.account],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|x| (x.get(0), x.get(1)))
            .collect();
        let mut cw = CredWrite::new(ctx.tenant, ctx.me());
        let ids: Vec<Uuid> = valid.iter().map(|v| v.0).collect();
        cw.lock(&*tx, &ids).await?;
        let current: Option<DateTime<Utc>> = valid.iter().map(|v| v.1).max();
        let Some(current) = current else {
            return Err(BaseError::conflict(
                "agent.token_expired",
                "the agent has no valid token; an expired token needs a new invitation",
            )
            .with("agent", r.account.to_string()));
        };
        let expires =
            (current + Duration::days(days)).min(Utc::now() + Duration::days(TOKEN_DAYS_MAX));
        // checked again under the lock: a token revoked meanwhile stays revoked
        let still: Vec<Uuid> = tx
            .query(&format!("SELECT id FROM {TOKENS} t WHERE tenant_id=$1 AND id = ANY($2) AND revoked_at IS NULL AND expires_at > now() ORDER BY id"), &[&ctx.tenant, &ids])
            .await
            .map_err(db)?
            .iter()
            .map(|x| x.get(0))
            .collect();
        for t in still {
            cw.set(
                &*tx,
                &self.model,
                TOKEN,
                t,
                cr::values([("expiresAt", cr::ts(expires))]),
            )
            .await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(json!({"id": id, "account": r.account, "tokenExpires": expires}))
    }

    /// `DELETE /v1/agent-invitations/{id}`: revoke in one order: the invitation ends, the account
    /// is deactivated, its tokens revoked, every assignment it holds ended and its record set to
    /// `revoked`. The sponsor or a tenant administrator.
    pub async fn revoke_agent(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let r = {
            let c = self.client().await?;
            self.invitation_for_admin(&**c, ctx, id).await?
        };
        let (res, held) = self
            .agent_order(ctx, "agentRevoke", &r, Plan::Revoke)
            .await?;
        Ok(json!({"revoked": id, "account": r.account, "ended": held, "txn": res.txn}))
    }

    /// `POST /v1/agent-invitations/{id}/reactivate`: switch a deactivated agent on again, while its
    /// sponsor is active and its record active: by the sponsor (with `base:agentInviter`) or a
    /// tenant administrator. Its tokens stay as they were (revoked ones stay revoked).
    pub async fn reactivate_agent(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let r = {
            let c = self.client().await?;
            self.invitation_for_admin(&**c, ctx, id).await?
        };
        let inviter = r.created_by == ctx.me() && !Self::may_grant_root(ctx);
        let (res, _) = self
            .agent_order(ctx, "agentReactivate", &r, Plan::Reactivate { inviter })
            .await?;
        Ok(json!({"reactivated": r.account, "txn": res.txn}))
    }

    /// Inside an order that deactivated or deleted the accounts `freed`: the agents those people
    /// invited are deactivated with them; for a deleted person their copied assignments
    /// (`agentCopy`) end and the record says `personDeleted`.
    pub(crate) async fn settle_agents(
        &self,
        sess: &mut Session,
        ctx: &Ctx,
        freed: &[Uuid],
    ) -> Result<()> {
        let m = &self.model;
        let (Some(pr), Some(ar), Some(_)) = (
            m.ref_def(DELEGATION_PERSON),
            m.ref_def(DELEGATION_AGENT),
            m.type_def(DELEGATION),
        ) else {
            return Ok(());
        };
        let (pr, ar) = (ref_table(pr), ref_table(ar));
        let dt = type_table(m.require_type(DELEGATION)?);
        let txn = sess.txn;
        let rows = sess
            .client()
            .query(
                &format!(
                    "SELECT DISTINCT p.b_id, a.b_id, d.object_id, d.\"state\" FROM {pr} p JOIN {ar} a ON a.tenant_id=p.tenant_id AND a.a_id=p.a_id AND (a.valid_to IS NULL OR a.valid_to >= $3) \
                     JOIN {dt} d ON d.tenant_id=p.tenant_id AND d.object_id=p.a_id AND d.valid_to IS NULL \
                     WHERE p.tenant_id=$1 AND p.b_id = ANY($2) AND (p.valid_to IS NULL OR p.valid_to >= $3) ORDER BY 2"
                ),
                &[&ctx.tenant, &freed, &txn],
            )
            .await
            .map_err(db)?;
        if rows.is_empty() {
            return Ok(());
        }
        let at = type_table(m.require_type("base:Assignment")?);
        let hr = ref_table(
            m.ref_def(crate::order::ASSIGNMENT_HOLDER)
                .ok_or_else(|| BaseError::internal("catalog lacks base:Assignment.holder"))?,
        );
        let mut kctx = kernel_of(ctx);
        let mut done = BTreeSet::new();
        for r in rows {
            let (person, agent, delegation, state): (Uuid, Uuid, Uuid, Option<String>) =
                (r.get(0), r.get(1), r.get(2), r.get(3));
            if !done.insert(agent) {
                continue;
            }
            let deleted = crate::read::state_of(sess.client(), ctx.tenant, person, None)
                .await?
                .is_none_or(|s| s.deleted.is_some());
            let agent_live = crate::read::state_of(sess.client(), ctx.tenant, agent, None)
                .await?
                .is_some_and(|s| s.deleted.is_none());
            if agent_live
                && self
                    .account_active(sess.client(), ctx.tenant, agent)
                    .await?
            {
                sess.apply(
                    self,
                    &mut kctx,
                    &Op::Update {
                        id: agent.to_string(),
                        types: [(
                            "base:AgentAccount".to_string(),
                            json!({"deactivated": true})
                                .as_object()
                                .cloned()
                                .unwrap_or_default(),
                        )]
                        .into(),
                    },
                )
                .await?;
            }
            if deleted {
                let copies: Vec<Uuid> = sess
                    .client()
                    .query(
                        &format!(
                            "SELECT a.object_id FROM {at} a JOIN {hr} h ON h.tenant_id=a.tenant_id AND h.a_id=a.object_id AND h.valid_to IS NULL \
                             JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                             WHERE a.tenant_id=$1 AND h.b_id=$2 AND a.valid_to IS NULL AND a.\"origin\"=$3 ORDER BY 1"
                        ),
                        &[&ctx.tenant, &agent, &ORIGIN_COPY],
                    )
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|x| x.get(0))
                    .collect();
                for a in copies {
                    sess.apply(self, &mut kctx, &Op::Delete { id: a.to_string() })
                        .await?;
                }
                if state.as_deref() != Some(STATE_PERSON_DELETED) {
                    sess.apply(
                        self,
                        &mut kctx,
                        &Op::Update {
                            id: delegation.to_string(),
                            types: [(
                                DELEGATION.to_string(),
                                json!({"state": STATE_PERSON_DELETED})
                                    .as_object()
                                    .cloned()
                                    .unwrap_or_default(),
                            )]
                            .into(),
                        },
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }
}

/// The credentials a revocation ends, in the same order: the invitation and every token of the
/// account.
async fn revoke_rows(
    store: &Store,
    sess: &mut Session,
    tenant: Uuid,
    by: Uuid,
    invitation: Uuid,
    account: Uuid,
) -> Result<()> {
    let mut cw = CredWrite::in_order(sess, tenant, by);
    cw.revoke_invitations(sess.client(), &store.model, &[invitation])
        .await?;
    cw.revoke_tokens_where(sess.client(), &store.model, "t.account=$2", &[&account])
        .await?;
    Ok(())
}

impl Store {
    /// Whether `account` is a delegated account (an agent a person invited), for the routes it
    /// never reaches.
    pub async fn is_delegated(&self, tenant: Uuid, account: Uuid) -> Result<bool> {
        let c = self.client().await?;
        Ok(self.delegation_of(&**c, tenant, account).await?.is_some())
    }

    /// For the module sync report: each assignment of a delegated account whose profile it never
    /// acts with (administration, guardian, a profile that carries `grant`, also through what it
    /// includes): `agent <id>: profile <p> gives it nothing (<why>)`.
    pub(crate) async fn agents_with_excluded_profiles<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
    ) -> Result<Vec<String>> {
        let Some(agent_ref) = self.model.ref_def(DELEGATION_AGENT) else {
            return Ok(vec![]);
        };
        let agent_ref = crate::schema::ref_table(agent_ref);
        let rows = c
            .query(
                &format!("SELECT DISTINCT g.holder, g.profile FROM room_grant g JOIN {agent_ref} d ON d.tenant_id=g.tenant_id AND d.b_id=g.holder WHERE g.tenant_id=$1 ORDER BY 1, 2"),
                &[&tenant],
            )
            .await
            .map_err(db)?;
        let mut out = vec![];
        for r in rows {
            let (agent, profile): (Uuid, String) = (r.get(0), r.get(1));
            let names = Self::profile_closure(c, tenant, &profile).await?;
            let why = if names
                .iter()
                .any(|n| AGENT_EXCLUDED_PROFILES.contains(&n.as_str()))
            {
                Some("admin")
            } else {
                match crate::order::profile_info(c, tenant, &profile).await? {
                    Some(i) if i.guardian => Some("guardian"),
                    Some(i)
                        if i.rights
                            .iter()
                            .any(|r| r.sign == Sign::Plus && r.arts.contains(&Art::Grant)) =>
                    {
                        Some("grant")
                    }
                    _ => None,
                }
            };
            if let Some(why) = why {
                out.push(format!("agent {agent}: profile {profile} gives it nothing ({why}); its sponsor may remove the assignment"));
            }
        }
        Ok(out)
    }
}

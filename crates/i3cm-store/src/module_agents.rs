//! Agent accounts a module makes for a person (host functions of `i3cm:module@0.11.0`).
//!
//! - A carrier of a module (a handle after `impersonate`) creates an agent account in a room of
//!   the module's own tree, in an operation an active person started with a request of their own:
//!   the account carries `origin` `module:<name>` and that person as its sponsor, and no
//!   assignment. The module hands out redemption codes (an agent invitation, kind `agent`) to the
//!   sponsor only, switches its agent accounts off and on, revokes their tokens, reads how they
//!   were redeemed and used, and passes them to another sponsor in an operation the guardian role
//!   started.
//! - Such an account never grants: it holds no right `grant`, never the guardian role, and an
//!   assignment whose profile (or one it includes) carries `grant`, `place`, `remove`, a block or
//!   the guardian role is refused for it (`grant.agent_reserved`) and, if it got one otherwise
//!   (through a group), gives it nothing. Only a carrier of its module and its sponsor make
//!   assignments and memberships for it; a carrier of another module assigns it one of that
//!   module's own profiles without `grant`, in that module's rooms, in an operation the sponsor
//!   started (see `Exec::check_foreign_module_grant`); anyone who may end an assignment ends one
//!   of them.
//! - When its sponsor is deactivated or deleted, the kernel deactivates it in the same order. The
//!   kernel records who switched it off (`deactivatedBy`: `module`, `sponsor`, `admin`): module
//!   code brings back only an account it switched off itself, in a request of the sponsor; any
//!   other comes back only through an administrator, and never while the sponsor is inactive.
//! - A person sponsors at most [`MODULE_AGENT_LIMIT`] agent accounts of one module.
//! - A request that rests on a browser session (the device cookie, or a token made through it)
//!   never counts as the person asking: page code of a module could send it.

use crate::Store;
use crate::agents::{SPONSOR, kernel_of, new_secret};
use crate::context::{AGENT_EXCLUDED_PROFILES, Ctx, db};
use crate::credentials::{self as cr, CredWrite, INVITATION, INVITATIONS, TOKENS};
use crate::order::Op;
use crate::schema::{ref_table, type_table};
use crate::session::Session;
use crate::tenant::hash_token;
use chrono::{DateTime, Duration, Utc};
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::{Value, json};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// `origin` of an agent account a module made: `module:<name>`.
pub const ORIGIN_PREFIX: &str = "module:";
/// `mode` of an agent invitation for an agent account of a module (the invitation dialog uses
/// `own` and `read`).
pub const MODE_MODULE: &str = "module";
/// Longest name of an agent account a module makes.
pub const NAME_MAX: usize = 100;
/// Default and longest lifetime of a redemption code in minutes.
pub const CODE_MINUTES_MAX: i64 = 60;
/// Lifetime of the token a redemption code yields, in days.
pub const CODE_TOKEN_DAYS: i64 = 90;
/// Most agent accounts of one module a person sponsors (deactivated ones count, deleted ones not).
pub const MODULE_AGENT_LIMIT: i64 = 20;
/// `deactivatedBy` of an agent account of a module: switched off by module code
/// (`deactivate-account`), with its sponsor (deactivated or deleted), or outside the module (an
/// administrator through the object routes).
pub const OFF_MODULE: &str = "module";
pub const OFF_SPONSOR: &str = "sponsor";
pub const OFF_ADMIN: &str = "admin";

/// The type of agent accounts.
pub const AGENT_ACCOUNT_TYPE: &str = "base:AgentAccount";
const AGENT_ACCOUNT: &str = AGENT_ACCOUNT_TYPE;

/// The person who made the request an operation runs in: set only for the operation the
/// request started (and what it calls of its own module, as itself or as its carriers), never for
/// hooks, schedules or generators. `guardian`: the person acted with the guardian role;
/// `session`: the request rests on a browser session (it never counts as the person asking).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Requester {
    pub account: Uuid,
    pub guardian: bool,
    pub session: bool,
    /// The request came with a personal tool's token: no redemption code for it.
    pub personal_tool: bool,
}

fn not_found(account: Uuid) -> BaseError {
    BaseError::not_found("agent.not_found", "no agent account of this module with this id").with("account", account.to_string())
}

fn not_requested() -> BaseError {
    BaseError::conflict("agent.not_requested", "only an operation an active person started with a request of their own does this")
        .hint("run the operation from the person's own request; schedules, generators and hooks do not")
}

/// `grant.agent_reserved` (404): an agent account of a module never holds this assignment or
/// membership; `reason` says why.
pub fn agent_reserved(account: Uuid, reason: &str) -> BaseError {
    BaseError::not_found("grant.agent_reserved", "an agent account of a module never holds this assignment or membership")
        .with("holder", account.to_string())
        .with("reason", reason.to_string())
}

impl Store {
    /// The `origin` of agent account `account` (`module:<name>`), if a module made it and it is
    /// not deleted (a delete marks the object's state, not its type row).
    pub(crate) async fn agent_origin<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<Option<String>> {
        let Some(t) = self.model.type_def(AGENT_ACCOUNT) else {
            return Ok(None);
        };
        if !t.attributes.iter().any(|a| a.name == "origin") {
            return Ok(None);
        }
        let t = type_table(t);
        Ok(c.query_opt(
            &format!(
                "SELECT x.\"origin\" FROM {t} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL"
            ),
            &[&tenant, &account],
        )
        .await
        .map_err(db)?
        .and_then(|r| r.get::<_, Option<String>>(0))
        .filter(|o| o.starts_with(ORIGIN_PREFIX)))
    }

    /// The sponsor of agent account `account`, if it has one.
    pub(crate) async fn sponsor_on<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<Option<Uuid>> {
        let Some(r) = self.model.ref_def(SPONSOR) else {
            return Ok(None);
        };
        let r = ref_table(r);
        Ok(c.query_opt(
            &format!("SELECT b_id FROM {r} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL ORDER BY valid_from DESC LIMIT 1"),
            &[&tenant, &account],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0)))
    }

    /// Whether `account` is a carrier of `module` in the tenant.
    pub(crate) async fn is_carrier_of<C: GenericClient>(&self, c: &C, tenant: Uuid, module: &str, account: Uuid) -> Result<bool> {
        Ok(c.query_opt("SELECT 1 FROM module_carrier WHERE tenant_id=$1 AND module=$2 AND account=$3", &[&tenant, &module, &account])
            .await
            .map_err(db)?
            .is_some())
    }

    /// Why a profile never goes to an agent account of a module: `admin`, `guardian`, or
    /// `reserved` (it or one it includes carries `grant`, `place`, `remove` or a block).
    pub(crate) async fn module_agent_excluded<C: GenericClient>(&self, c: &C, tenant: Uuid, profile: &str) -> Result<Option<&'static str>> {
        let names = Self::profile_closure(c, tenant, profile).await?;
        if names.iter().any(|n| AGENT_EXCLUDED_PROFILES.contains(&n.as_str())) {
            return Ok(Some("admin"));
        }
        Ok(match crate::order::profile_info(c, tenant, profile).await? {
            Some(i) if i.guardian => Some("guardian"),
            Some(i) if i.reserved() => Some("reserved"),
            _ => None,
        })
    }

    /// The handle acts as a carrier of `module` (module code after `impersonate`).
    async fn check_carrier<C: GenericClient>(&self, c: &C, h: &Ctx, module: &str) -> Result<()> {
        if h.order.as_module && !h.me().is_nil() && self.is_carrier_of(c, h.tenant, module, h.me()).await? {
            return Ok(());
        }
        Err(BaseError::invalid(
            "module.not_carrier",
            "only a handle acting as a carrier of the module (impersonate) manages its agent accounts",
        )
        .with("module", module)
        .hint("impersonate a carrier of the module in an operation marked for it"))
    }

    /// The person of the request, still an active person, asking with a token that was not
    /// made in a browser session (`agent.token_required`, 403, otherwise).
    async fn check_requester<C: GenericClient>(&self, c: &C, tenant: Uuid, req: Option<Requester>) -> Result<Requester> {
        match req {
            Some(r) if r.session => Err(BaseError::new(
                ErrorKind::Forbidden,
                "agent.token_required",
                "making or handing out an agent account takes a token that was not made in a browser session",
            )
            .hint(
                "ask with a token of your own (POST /v1/tokens from a device that is not a browser session), not with the device cookie",
            )),
            Some(r) if self.is_human(c, tenant, r.account).await? => Ok(r),
            _ => Err(not_requested()),
        }
    }

    /// `account` is an agent account `module` made (live), else `agent.not_found`.
    async fn own_agent<C: GenericClient>(&self, c: &C, tenant: Uuid, module: &str, account: Uuid) -> Result<()> {
        match self.agent_origin(c, tenant, account).await? {
            Some(o) if o == format!("{ORIGIN_PREFIX}{module}") => Ok(()),
            _ => Err(not_found(account)),
        }
    }

    /// May the handle read the state of agent account `account` of `module`: a carrier of the
    /// module, the account's sponsor, or the guardian role.
    async fn may_see_agent<C: GenericClient>(&self, c: &C, h: &Ctx, module: &str, account: Uuid) -> Result<()> {
        self.own_agent(c, h.tenant, module, account).await?;
        if self.check_carrier(c, h, module).await.is_ok() || (h.subject.guardian && h.delegated.is_none()) {
            return Ok(());
        }
        if h.delegated.is_none() && self.sponsor_on(c, h.tenant, account).await? == Some(h.me()) {
            return Ok(());
        }
        Err(not_found(account))
    }

    /// A room of the module's own tree under the root: a declared room (by path) or one below it.
    async fn module_tree_room<C: GenericClient>(&self, c: &C, tenant: Uuid, module: &str, room: &str) -> Result<Uuid> {
        let declared = self.module_rooms_on(c, tenant, module).await?;
        let tree: Vec<Uuid> = declared.iter().filter(|(p, _)| !i3cm_core::catalog::is_park_path(p)).map(|(_, id)| *id).collect();
        let bad = || {
            BaseError::invalid("agent.bad_room", "an agent account of a module lies in a room of the module's own tree under the root")
                .with("room", room.to_string())
                .with("module", module)
        };
        let id = match declared.get(room) {
            Some(id) => *id,
            None => Uuid::parse_str(room).map_err(|_| bad())?,
        };
        if tree.contains(&id) {
            return Ok(id);
        }
        let below = c
            .query_opt("SELECT 1 FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND anc_id = ANY($3) LIMIT 1", &[&tenant, &id, &tree])
            .await
            .map_err(db)?
            .is_some();
        if below { Ok(id) } else { Err(bad()) }
    }

    /// `create-agent-account(name, room)`: a new agent account of `module` in `room`, its sponsor
    /// the person of the request, `origin` `module:<module>`, no assignment.
    pub async fn module_create_agent_account(
        &self,
        sess: &mut Session,
        h: &Ctx,
        module: &str,
        req: Option<Requester>,
        name: &str,
        room: &str,
    ) -> Result<Uuid> {
        self.check_carrier(sess.client(), h, module).await?;
        let req = self.check_requester(sess.client(), h.tenant, req).await?;
        let name = name.trim();
        if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
            return Err(BaseError::invalid(
                "agent.bad_name",
                "an agent account needs a name of 1 to 100 characters without control characters",
            )
            .with("max", NAME_MAX as i64));
        }
        let room = self.module_tree_room(sess.client(), h.tenant, module, room).await?;
        // at most so many per sponsor and module, counted under the person's lock: switched-off
        // accounts count (they can come back), deleted ones not (their sponsor link stays, but
        // their state carries the delete)
        let at = type_table(self.model.require_type(AGENT_ACCOUNT)?);
        let sr = ref_table(self.model.ref_def(SPONSOR).ok_or_else(|| BaseError::internal("no sponsor reference"))?);
        let c = sess.client();
        c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&h.tenant, &req.account]).await.map_err(db)?;
        let n: i64 = c
            .query_one(
                &format!("SELECT count(DISTINCT s.a_id) FROM {sr} s JOIN {at} a ON a.tenant_id=s.tenant_id AND a.object_id=s.a_id AND a.valid_to IS NULL AND a.deleted_at IS NULL \
                 JOIN object_state o ON o.tenant_id=s.tenant_id AND o.object_id=s.a_id AND o.valid_to IS NULL AND o.deleted_at IS NULL WHERE s.tenant_id=$1 AND s.b_id=$2 AND s.valid_to IS NULL AND a.\"origin\"=$3"),
                &[&h.tenant, &req.account, &format!("{ORIGIN_PREFIX}{module}")],
            )
            .await
            .map_err(db)?
            .get(0);
        if n >= MODULE_AGENT_LIMIT {
            return Err(BaseError::conflict("agent.module_limit", "a person sponsors at most 20 agent accounts of one module")
                .with("max", MODULE_AGENT_LIMIT)
                .with("module", module)
                .hint("switched-off accounts count too: delete one of this module you no longer use, or pass one to another sponsor"));
        }
        let login = format!("agent:{}", &Uuid::new_v4().simple().to_string()[..12]);
        let local = format!("moduleAgent{}", Uuid::new_v4().simple());
        let values =
            json!({"login": login, "purpose": name, "origin": format!("{ORIGIN_PREFIX}{module}")}).as_object().cloned().unwrap_or_default();
        let ops = [
            Op::Create {
                local: Some(local.clone()),
                room: Some(room.to_string()),
                types: [(AGENT_ACCOUNT.to_string(), values)].into(),
                same_rooms_as: None,
                same_whole_as: None,
            },
            Op::Link { reference: SPONSOR.into(), from: local.clone(), to: req.account.to_string(), rank: None, replace: false },
        ];
        let mut kctx = kernel_of(h);
        for op in &ops {
            sess.apply(self, &mut kctx, op).await?;
        }
        let id = sess.resolve_id(&local).ok_or_else(|| BaseError::internal("agent account not created"))?;
        // the person is the author of the account the module made for them
        sess.client()
            .execute("UPDATE object SET created_by=$3 WHERE tenant_id=$1 AND id=$2 AND created_by IS NULL", &[&h.tenant, &id, &req.account])
            .await
            .map_err(db)?;
        Ok(id)
    }

    /// The open (unused, not revoked) agent invitations of `account` end now (written by `by`).
    async fn revoke_open_codes(&self, sess: &mut Session, tenant: Uuid, by: Uuid, account: Uuid) -> Result<u64> {
        let ids: Vec<Uuid> = sess
            .client()
            .query(&format!("SELECT i.id FROM {INVITATIONS} i WHERE i.tenant_id=$1 AND i.account=$2 AND i.kind='agent' AND i.used_at IS NULL AND i.revoked_at IS NULL"), &[&tenant, &account])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if ids.is_empty() {
            return Ok(0);
        }
        let mut cw = CredWrite::in_order(sess, tenant, by);
        cw.revoke_invitations(sess.client(), &self.model, &ids).await
    }

    /// `issue-redeem-code(account, ttl-minutes)`: a redemption code for an agent account of
    /// `module`, only for its sponsor as the person of the request; open codes of the account end.
    /// The secret is returned once and kept only as a hash.
    pub async fn module_issue_redeem_code(
        &self,
        sess: &mut Session,
        h: &Ctx,
        module: &str,
        req: Option<Requester>,
        account: Uuid,
        ttl_minutes: i64,
    ) -> Result<Value> {
        self.check_carrier(sess.client(), h, module).await?;
        let req = self.check_requester(sess.client(), h.tenant, req).await?;
        // a personal tool's token issues no token or invitation, also not through module code
        if req.personal_tool {
            return Err(crate::credentials::tool_cannot_issue());
        }
        self.own_agent(sess.client(), h.tenant, module, account).await?;
        if !(1..=CODE_MINUTES_MAX).contains(&ttl_minutes) {
            return Err(BaseError::invalid("invitation.ttl", "ttlMinutes is 1 to 60")
                .with("ttlMinutes", ttl_minutes)
                .with("max", CODE_MINUTES_MAX));
        }
        // the person, then the agent: as redeeming takes them
        let c = sess.client();
        c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&h.tenant, &req.account]).await.map_err(db)?;
        c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&h.tenant, &account]).await.map_err(db)?;
        if self.sponsor_on(c, h.tenant, account).await? != Some(req.account) {
            return Err(BaseError::not_found("agent.not_sponsor", "only the sponsor of the agent account gets its redemption code")
                .with("account", account.to_string()));
        }
        if !self.account_active(c, h.tenant, account).await? {
            return Err(BaseError::conflict("agent.inactive", "the agent account is deactivated")
                .with("account", account.to_string())
                .hint("activate it first (activate-account)"));
        }
        self.revoke_open_codes(sess, h.tenant, req.account, account).await?;
        let c = sess.client();
        let label: Option<String> = c
            .query_opt(
                &format!(
                    "SELECT \"purpose\" FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                    type_table(self.model.require_type(AGENT_ACCOUNT)?)
                ),
                &[&h.tenant, &account],
            )
            .await
            .map_err(db)?
            .and_then(|r| r.get(0));
        let secret = new_secret()?;
        let expires: DateTime<Utc> = Utc::now() + Duration::minutes(ttl_minutes);
        let vals = cr::values([
            ("account", cr::id(account)),
            ("createdBy", cr::id(req.account)),
            ("expiresAt", cr::ts(expires)),
            ("kind", json!("agent")),
            ("label", json!(label)),
            ("mode", json!(MODE_MODULE)),
            ("tokenDays", json!(CODE_TOKEN_DAYS)),
        ]);
        let mut cw = CredWrite::in_order(sess, h.tenant, req.account);
        let id = cw.create(sess.client(), &self.model, INVITATION, &hash_token(&secret), vals).await?;
        sess.mark_wrote();
        Ok(json!({"invitation": id, "secret": secret, "expires": expires}))
    }

    /// `deactivate-account` and `activate-account`: switch an agent account of `module` off or
    /// on. Switching off records `deactivatedBy` `module`. Switching on needs a request of the
    /// sponsor, an active person (`agent.not_sponsor` otherwise), and an account module code
    /// switched off (`agent.deactivated_outside`, 409, for one an administrator or the sponsor's
    /// deactivation switched off).
    pub async fn module_set_agent_active(
        &self,
        sess: &mut Session,
        h: &Ctx,
        module: &str,
        req: Option<Requester>,
        account: Uuid,
        active: bool,
    ) -> Result<()> {
        self.check_carrier(sess.client(), h, module).await?;
        let req = if active { Some(self.check_requester(sess.client(), h.tenant, req).await?) } else { None };
        self.own_agent(sess.client(), h.tenant, module, account).await?;
        let c = sess.client();
        if let Some(r) = req {
            c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&h.tenant, &r.account]).await.map_err(db)?;
        }
        c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&h.tenant, &account]).await.map_err(db)?;
        if self.account_active(c, h.tenant, account).await? == active {
            return Ok(());
        }
        if let Some(r) = req {
            let sponsor = self.sponsor_on(c, h.tenant, account).await?;
            if sponsor != Some(r.account) {
                return Err(BaseError::not_found(
                    "agent.not_sponsor",
                    "only a request of the agent account's sponsor switches it on again",
                )
                .with("account", account.to_string()));
            }
            let by = self.deactivated_by(c, h.tenant, account).await?;
            if by.as_deref() != Some(OFF_MODULE) {
                return Err(BaseError::conflict(
                    "agent.deactivated_outside",
                    "the agent account was not switched off by the module; only an administrator switches it on again",
                )
                .with("account", account.to_string())
                .with("deactivatedBy", by.unwrap_or_default())
                .hint("ask a tenant administrator to activate the account (while its sponsor is active)"));
            }
        }
        let mut values = json!({"deactivated": !active});
        if !active {
            values["deactivatedBy"] = json!(OFF_MODULE);
            sess.kernel_off.insert(account);
        }
        let op = Op::Update {
            id: account.to_string(),
            types: [(AGENT_ACCOUNT.to_string(), values.as_object().cloned().unwrap_or_default())].into(),
        };
        let mut kctx = kernel_of(h);
        sess.apply(self, &mut kctx, &op).await?;
        Ok(())
    }

    /// Who switched off agent account `account` (`deactivatedBy`), if recorded.
    pub(crate) async fn deactivated_by<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<Option<String>> {
        let Some(t) = self.model.type_def(AGENT_ACCOUNT) else { return Ok(None) };
        if !t.attributes.iter().any(|a| a.name == "deactivatedBy") {
            return Ok(None);
        }
        let t = type_table(t);
        Ok(c.query_opt(
            &format!("SELECT \"deactivatedBy\" FROM {t} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
            &[&tenant, &account],
        )
        .await
        .map_err(db)?
        .and_then(|r| r.get(0)))
    }

    /// `revoke-tokens(account)`: every token and every open redemption code of an agent account
    /// of `module` ends; answers how many tokens were valid. Never in an order of an agent a
    /// person invited (`grant.reserved`): such an order ends no token, as it creates none.
    pub async fn module_revoke_agent_tokens(&self, sess: &mut Session, h: &Ctx, module: &str, account: Uuid) -> Result<u64> {
        self.check_carrier(sess.client(), h, module).await?;
        // a request with a personal tool's token ends no credential, also not through module code
        crate::credentials::refuse_personal_tool(h)?;
        if h.delegated.is_some() {
            return Err(BaseError::not_found(
                "grant.reserved",
                "an order of an agent a person invited creates or ends no assignment, membership or token, also not through module code",
            )
            .with("type", "token")
            .with("reason", "delegated"));
        }
        self.own_agent(sess.client(), h.tenant, module, account).await?;
        let c = sess.client();
        c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&h.tenant, &account]).await.map_err(db)?;
        // how many were still valid; all that are not revoked end
        let n: i64 = c
            .query_one(&format!("SELECT count(*) FROM {TOKENS} t WHERE t.tenant_id=$1 AND t.account=$2 AND t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > now())"), &[&h.tenant, &account])
            .await
            .map_err(db)?
            .get(0);
        let by = h.me();
        let mut cw = CredWrite::in_order(sess, h.tenant, by);
        cw.revoke_tokens_where(sess.client(), &self.model, "t.account=$2", &[&account]).await?;
        self.revoke_open_codes(sess, h.tenant, by, account).await?;
        sess.mark_wrote();
        Ok(n as u64)
    }

    /// `account-info(account)`: whether an agent account of `module` is active, when its last
    /// code was redeemed, the attempts after that, its valid tokens and when one was last used.
    /// For a carrier of the module, the sponsor, or the guardian role.
    pub async fn module_agent_info<C: GenericClient>(&self, c: &C, h: &Ctx, module: &str, account: Uuid) -> Result<Value> {
        self.may_see_agent(c, h, module, account).await?;
        let active = self.account_active(c, h.tenant, account).await?;
        let (redeemed, attempts): (Option<DateTime<Utc>>, i32) = c
            .query_opt(&format!("SELECT i.used_at, i.attempts_after_use FROM {INVITATIONS} i WHERE i.tenant_id=$1 AND i.account=$2 AND i.kind='agent' ORDER BY i.created_at DESC, i.id DESC LIMIT 1"), &[&h.tenant, &account])
            .await
            .map_err(db)?
            .map(|r| (r.get(0), r.get(1)))
            .unwrap_or((None, 0));
        let t = c
            .query_one(
                &format!(
                    "SELECT count(*) FILTER (WHERE t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > now())), max(t.last_used), \
                     max(t.expires_at) FILTER (WHERE t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > now())) FROM {TOKENS} t WHERE t.tenant_id=$1 AND t.account=$2"
                ),
                &[&h.tenant, &account],
            )
            .await
            .map_err(db)?;
        let (tokens, last_used, token_expires): (i64, Option<DateTime<Utc>>, Option<DateTime<Utc>>) = (t.get(0), t.get(1), t.get(2));
        let sponsor = self.sponsor_on(c, h.tenant, account).await?;
        Ok(
            json!({"account": account, "active": active, "sponsor": sponsor, "redeemedAt": redeemed, "attemptsAfterUse": attempts, "tokens": tokens, "tokenExpires": token_expires, "lastUsed": last_used}),
        )
    }

    /// `sponsor-of(account)`: the sponsor of an agent account of `module` (`None`: none). For a
    /// carrier of the module, the sponsor, or the guardian role.
    pub async fn module_sponsor_of<C: GenericClient>(&self, c: &C, h: &Ctx, module: &str, account: Uuid) -> Result<Option<Uuid>> {
        self.may_see_agent(c, h, module, account).await?;
        self.sponsor_on(c, h.tenant, account).await
    }

    /// `set-sponsor(account, sponsor)`: pass an agent account of `module` to another sponsor, an
    /// active person; only in an operation the guardian role started. Open codes of the account
    /// end (they were the former sponsor's).
    pub async fn module_set_sponsor(
        &self,
        sess: &mut Session,
        h: &Ctx,
        module: &str,
        req: Option<Requester>,
        account: Uuid,
        sponsor: Uuid,
    ) -> Result<()> {
        self.check_carrier(sess.client(), h, module).await?;
        let req = self.check_requester(sess.client(), h.tenant, req).await?;
        if !req.guardian {
            return Err(BaseError::not_found(
                "rights.denied",
                "only an operation the guardian role started passes an agent account to another sponsor",
            )
            .with("reason", "guardian"));
        }
        self.own_agent(sess.client(), h.tenant, module, account).await?;
        let c = sess.client();
        c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&h.tenant, &account]).await.map_err(db)?;
        if !self.is_human(c, h.tenant, sponsor).await? {
            return Err(BaseError::invalid("agent.bad_sponsor", "the sponsor of an agent account is an active person account")
                .with("sponsor", sponsor.to_string()));
        }
        let current = self.sponsor_on(c, h.tenant, account).await?;
        if current == Some(sponsor) {
            return Ok(());
        }
        let mut ops = vec![];
        if current.is_some() {
            ops.push(Op::Unlink { reference: Some(SPONSOR.into()), id: account.to_string(), end: Some("sponsor".into()), target: None });
        }
        ops.push(Op::Link { reference: SPONSOR.into(), from: account.to_string(), to: sponsor.to_string(), rank: None, replace: false });
        let mut kctx = kernel_of(h);
        for op in &ops {
            sess.apply(self, &mut kctx, op).await?;
        }
        // the open code was the former sponsor's
        self.revoke_open_codes(sess, h.tenant, req.account, account).await?;
        Ok(())
    }

    /// Inside an order that deactivated or deleted the accounts `freed`: the agent accounts of
    /// modules they sponsor are deactivated with them.
    pub(crate) async fn settle_module_agents(&self, sess: &mut Session, ctx: &Ctx, freed: &[Uuid]) -> Result<()> {
        let m = &self.model;
        let (Some(sr), Some(at)) = (m.ref_def(SPONSOR), m.type_def(AGENT_ACCOUNT)) else {
            return Ok(());
        };
        if !at.attributes.iter().any(|a| a.name == "origin") {
            return Ok(());
        }
        let (sr, at) = (ref_table(sr), type_table(at));
        let txn = sess.txn;
        let agents: Vec<Uuid> = sess
            .client()
            .query(
                &format!(
                    "SELECT DISTINCT s.a_id FROM {sr} s JOIN {at} a ON a.tenant_id=s.tenant_id AND a.object_id=s.a_id AND a.valid_to IS NULL AND a.deleted_at IS NULL AND a.\"origin\" LIKE 'module:%' \
                     WHERE s.tenant_id=$1 AND s.b_id = ANY($2) AND (s.valid_to IS NULL OR s.valid_to >= $3) ORDER BY 1"
                ),
                &[&ctx.tenant, &freed, &txn],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut kctx = kernel_of(ctx);
        for a in agents {
            if !self.account_active(sess.client(), ctx.tenant, a).await? {
                continue;
            }
            sess.kernel_off.insert(a);
            let values = json!({"deactivated": true, "deactivatedBy": OFF_SPONSOR});
            let op = Op::Update {
                id: a.to_string(),
                types: [(AGENT_ACCOUNT.to_string(), values.as_object().cloned().unwrap_or_default())].into(),
            };
            sess.apply(self, &mut kctx, &op).await?;
        }
        // module agents this order switched off itself, outside the module: recorded so module
        // code does not switch them on again (a deleted one has no origin any more: it never
        // comes back)
        let mut outside = vec![];
        for a in freed {
            if sess.kernel_off.contains(a)
                || self.agent_origin(sess.client(), ctx.tenant, *a).await?.is_none()
                || self.account_active(sess.client(), ctx.tenant, *a).await?
            {
                continue;
            }
            outside.push(*a);
        }
        for a in outside {
            let op = Op::Update {
                id: a.to_string(),
                types: [(AGENT_ACCOUNT.to_string(), json!({"deactivatedBy": OFF_ADMIN}).as_object().cloned().unwrap_or_default())].into(),
            };
            sess.apply(self, &mut kctx, &op).await?;
        }
        Ok(())
    }
}

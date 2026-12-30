//! The operator tenant of an instance and the profile `base:operator`.
//!
//! - At most one tenant of an instance is the operator tenant (`tenant.operator`, a unique
//!   partial index); it is created with `init-tenant --operator`, a second one is
//!   `operator.exists`. Otherwise it is a tenant like any other.
//! - `base:operator` is assigned only there, only at its root, only to a person account and only
//!   by a person who holds it (`grant.reserved`); its last assignment to an active person does
//!   not end (`operator.last`). It gives no rights on objects.
//! - The operator routes accept the person's own token (not one made in a browser session) or an
//!   operator session: a token of the kind `operator`, valid 30 minutes, only at those routes.
//! - Tenants created through the operator routes get no start token: the future administrator
//!   gives the hash of a secret only they know (a claim), redeemed like an invitation within 7
//!   days.
//! - Every operator route for people that changes something, and listing the tenants (a read
//!   across the instance), leaves a line in the audit of the operator tenant (the person as
//!   actor) and one in each other tenant it acts in (`operator:<login>`). Listing the modules'
//!   operator pages reads only the catalog and is not audited.

use crate::context::{Ctx, db};
use crate::credentials::{self as cr, CredWrite, INVITATIONS, TOKENS};
use crate::schema::type_table;
use crate::tenant::{Issued, TenantInit, hash_token};
use crate::{Auth, Store};
use chrono::{DateTime, Duration, Utc};
use i3cm_core::catalog::Model;
use i3cm_core::rights::Subject;
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::json;
use std::collections::HashMap;
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// The profile of the operator's people.
pub const OPERATOR_PROFILE: &str = "base:operator";
/// The beginning of a claim secret (`i3cm claim new`).
pub const CLAIM_PREFIX: &str = "clm_";
/// Lifetime of an operator session in minutes.
pub const SESSION_MINUTES: i64 = 30;
/// Lifetime of a claim in days.
pub const CLAIM_DAYS: i64 = 7;
/// The kind of an operator session token.
pub const SESSION_KIND: &str = "operator";
/// Open operator sessions per person; opening one more ends the oldest.
pub const MAX_SESSIONS: i64 = 5;

pub fn exists_error() -> BaseError {
    BaseError::conflict("operator.exists", "the instance has an operator tenant already; there is only one")
}

pub fn no_tenant() -> BaseError {
    BaseError::conflict("operator.no_tenant", "the instance has no operator tenant yet")
}

pub fn last_error() -> BaseError {
    BaseError::conflict("operator.last", "this would leave the operator tenant without an active person holding base:operator")
}

pub fn session_required() -> BaseError {
    BaseError::new(
        ErrorKind::Unauthenticated,
        "operator.session_required",
        "operator routes take an operator session or the person's own token, not the sign-in of the browser",
    )
}

pub fn claim_invalid() -> BaseError {
    BaseError::conflict("claim.invalid", "the claim is not valid: wrong, already redeemed or expired")
}

pub fn reserved_error(profile: &str, room: Uuid) -> BaseError {
    BaseError::not_found(
        "grant.reserved",
        "base:operator is assigned only in the operator tenant, at its root, to a person account, by a person who holds it",
    )
    .with("profile", profile)
    .with("room", room.to_string())
    .with("reason", "operator")
}

pub fn claim_redeemed() -> BaseError {
    BaseError::conflict(
        "claim.redeemed",
        "the tenant was claimed already, or was not created with a claim; its administrators invite people",
    )
}

fn bad_hash(d: &str) -> BaseError {
    BaseError::invalid("claim.bad_hash", d).with("attribute", "adminClaim")
}

fn denied() -> BaseError {
    BaseError::not_found("rights.denied", "not allowed or not found").with("profile", OPERATOR_PROFILE)
}

/// Whether `account` holds `base:operator` in `tenant`: a live assignment to the account itself,
/// which is an active person account (no agent).
pub(crate) async fn holds_operator<C: GenericClient>(c: &C, m: &Model, tenant: Uuid, account: Uuid) -> Result<bool> {
    if account.is_nil() {
        return Ok(false);
    }
    Ok(!operators(c, m, tenant, Some(account)).await?.is_empty())
}

/// The active person accounts holding `base:operator` in `tenant` (only `account`, if given).
async fn operators<C: GenericClient>(c: &C, m: &Model, tenant: Uuid, account: Option<Uuid>) -> Result<Vec<Uuid>> {
    let acc = type_table(m.require_type("base:Account")?);
    let person = type_table(m.require_type("base:PersonAccount")?);
    let agent = type_table(m.require_type("base:AgentAccount")?);
    let sql = format!(
        "SELECT DISTINCT g.holder FROM room_grant g \
         JOIN {acc} a ON a.tenant_id=g.tenant_id AND a.object_id=g.holder AND a.valid_to IS NULL AND a.deleted_at IS NULL AND coalesce(a.\"deactivated\", false) = false \
         JOIN {person} p ON p.tenant_id=g.tenant_id AND p.object_id=g.holder AND p.valid_to IS NULL AND p.deleted_at IS NULL \
         JOIN object_state s ON s.tenant_id=g.tenant_id AND s.object_id=g.holder AND s.valid_to IS NULL AND s.deleted_at IS NULL \
         WHERE g.tenant_id=$1 AND g.profile=$2 AND ($3::uuid IS NULL OR g.holder=$3) \
         AND NOT EXISTS (SELECT 1 FROM {agent} x WHERE x.tenant_id=g.tenant_id AND x.object_id=g.holder AND x.valid_to IS NULL AND x.deleted_at IS NULL)"
    );
    Ok(c.query(&sql, &[&tenant, &OPERATOR_PROFILE, &account]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
}

/// At the end of an order in the operator tenant: a person still holds `base:operator`.
pub(crate) async fn check_last<C: GenericClient>(c: &C, m: &Model, tenant: Uuid) -> Result<()> {
    // two orders that each end a different last-but-one assignment wait for each other
    c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-operators:' || ($1::uuid)::text, 0))", &[&tenant]).await.map_err(db)?;
    if operators(c, m, tenant, None).await?.is_empty() {
        return Err(last_error());
    }
    Ok(())
}

/// Who calls an operator route.
#[derive(Debug, Clone)]
pub enum OperatorCaller {
    /// The instance's operator secret (`I3CM_OPERATOR_TOKEN`).
    Secret,
    /// The command line on the host (`i3cm-server new-claim`).
    Host,
    /// A person holding `base:operator` in the operator tenant.
    Person { ctx: Box<Ctx>, login: String, auth: Auth },
}

impl OperatorCaller {
    /// `token.tool_cannot_issue` for a person calling with a personal tool's token: it opens no
    /// operator session and makes no tenant, claim or host credential.
    pub fn refuse_personal_tool(&self) -> Result<()> {
        match self {
            OperatorCaller::Person { auth, .. } if auth.is_personal_tool() => Err(crate::credentials::tool_cannot_issue()),
            _ => Ok(()),
        }
    }

    /// The actor as the other tenants' audit names it.
    pub fn actor(&self) -> String {
        match self {
            OperatorCaller::Secret => "operator:secret".into(),
            OperatorCaller::Host => "operator:host".into(),
            OperatorCaller::Person { login, .. } => format!("operator:{login}"),
        }
    }
}

/// A tenant as the operator routes list it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantInfo {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub operator: bool,
    /// A development tenant (created as one, or switched for good).
    pub development: bool,
    /// Since when it is one; absent for an ordinary tenant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub development_since: Option<DateTime<Utc>>,
}

/// What creating a tenant through the operator routes answers: never a secret.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantCreated {
    pub id: Uuid,
    pub name: String,
    pub root_room: Uuid,
    pub admin_account: Uuid,
    pub claim_expires_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// A context for the kernel acting in `tenant` (audit lines of the operator routes).
pub(crate) fn kernel_ctx(tenant: Uuid, root: Uuid, operator: bool) -> Ctx {
    Ctx {
        tenant,
        subject: Subject {
            account: Uuid::nil(),
            carriers: vec![],
            rights: HashMap::new(),
            assigned_rooms: vec![],
            profiles: Default::default(),
            guardian: true,
            drone: false,
            root: Uuid::nil(),
            personal: Uuid::nil(),
            unnarrowed: None,
            protected: vec![],
            protect_hit: Default::default(),
        },
        root,
        inactive: Default::default(),
        development: false,
        operator,
        time_zone: None,
        search_configs: None,
        hides: false,
        show_hidden: false,
        hide_limit: None,
        order: Default::default(),
        requested: false,
        delegated: None,
        pane_op: None,
        module_code: None,
        session: false,
        personal_tool: false,
        token: None,
    }
}

impl Store {
    /// The operator tenant of the instance: id and name, if there is one.
    pub async fn operator_tenant(&self) -> Result<Option<(Uuid, String)>> {
        let c = self.client().await?;
        Ok(c.query_opt("SELECT id, name FROM tenant WHERE operator", &[]).await.map_err(db)?.map(|r| (r.get(0), r.get(1))))
    }

    /// Whether `account` holds `base:operator` in the operator tenant `tenant`.
    pub async fn is_operator(&self, tenant: Uuid, account: Uuid) -> Result<bool> {
        let c = self.client().await?;
        let op: bool =
            c.query_opt("SELECT operator FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.map(|r| r.get(0)).unwrap_or(false);
        Ok(op && holds_operator(&**c, &self.model, tenant, account).await?)
    }

    /// The login of an account (empty if it has none).
    async fn login_of(&self, tenant: Uuid, account: Uuid) -> Result<String> {
        let c = self.client().await?;
        let t = type_table(self.model.require_type("base:Account")?);
        Ok(c.query_opt(
            &format!("SELECT \"login\" FROM {t} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
            &[&tenant, &account],
        )
        .await
        .map_err(db)?
        .and_then(|r| r.get::<_, Option<String>>(0))
        .unwrap_or_default())
    }

    /// The caller of an operator route with a bearer credential that is not the operator secret:
    /// a person holding `base:operator` in the operator tenant, with an operator session or a
    /// token of their own that no browser session made (`operator.session_required` otherwise);
    /// anyone else `rights.denied`.
    pub async fn operator_person(&self, token: &str) -> Result<OperatorCaller> {
        let auth = self.authenticate(token).await?;
        if auth.kind != SESSION_KIND && auth.taints() {
            return Err(session_required());
        }
        if !self.is_operator(auth.tenant, auth.account).await? {
            return Err(denied());
        }
        let mut ctx = self.ctx(auth.tenant, auth.account).await?;
        ctx.token = Some(auth.token);
        let login = self.login_of(auth.tenant, auth.account).await?;
        Ok(OperatorCaller::Person { ctx: Box::new(ctx), login, auth })
    }

    /// Open an operator session: a token of the kind `operator` for the person, valid 30 minutes
    /// and only at operator routes. Opened with the person's own token (the confirmation), never
    /// with a session (`operator.session_required`).
    pub async fn open_operator_session(&self, caller: &OperatorCaller) -> Result<Issued> {
        caller.refuse_personal_tool()?;
        let OperatorCaller::Person { ctx, auth, .. } = caller else {
            return Err(denied().hint("an operator session is for a person holding base:operator; the operator secret needs none"));
        };
        if auth.kind == SESSION_KIND {
            return Err(session_required().hint("open a new session with your own token; a session does not extend itself"));
        }
        let token = crate::tenant::new_token();
        // never longer than the token it is opened with; it ends with that token, too
        let expires = auth
            .expires_at
            .map_or(Utc::now() + Duration::minutes(SESSION_MINUTES), |e| e.min(Utc::now() + Duration::minutes(SESSION_MINUTES)));
        let id: Uuid = {
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            tx.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-operator-sessions:' || ($1::uuid)::text, 0))", &[&ctx.me()])
                .await
                .map_err(db)?;
            // at most MAX_SESSIONS open: the oldest end first
            let older: Vec<Uuid> = tx
                .query(
                    &format!("SELECT id FROM {TOKENS} t WHERE tenant_id=$1 AND account=$2 AND kind=$3 AND revoked_at IS NULL AND expires_at > now() ORDER BY created_at DESC, id OFFSET $4"),
                    &[&ctx.tenant, &ctx.me(), &SESSION_KIND, &(MAX_SESSIONS - 1)],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            let mut w = CredWrite::new(ctx.tenant, ctx.me());
            w.revoke_tokens(&*tx, &self.model, &older).await?;
            let vals = cr::values([
                ("account", cr::id(ctx.me())),
                ("kind", json!(SESSION_KIND)),
                ("label", json!("operator session")),
                ("expiresAt", cr::ts(expires)),
                ("parent", cr::id(auth.token)),
            ]);
            let id = w.create(&*tx, &self.model, cr::TOKEN, &hash_token(&token), vals).await?;
            tx.commit().await.map_err(db)?;
            id
        };
        self.operator_audit(caller, "operator.session", &id.to_string(), None).await?;
        Ok(Issued { id, token, expires_at: Some(expires) })
    }

    /// End the operator session the request carries (`DELETE /v1/operator/session`).
    pub async fn end_operator_session(&self, caller: &OperatorCaller) -> Result<Uuid> {
        let OperatorCaller::Person { auth, .. } = caller else {
            return Err(denied().hint("send the operator session itself in Authorization"));
        };
        if auth.kind != SESSION_KIND {
            return Err(denied().hint("send the operator session itself in Authorization; revoke other tokens with DELETE /v1/tokens/{id}"));
        }
        {
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            CredWrite::new(auth.tenant, auth.account).revoke_tokens(&*tx, &self.model, &[auth.token]).await?;
            tx.commit().await.map_err(db)?;
        }
        self.operator_audit(caller, "operator.session_ended", &auth.token.to_string(), None).await?;
        Ok(auth.token)
    }

    /// The tenants of the instance (operator routes).
    pub async fn operator_tenants(&self) -> Result<Vec<TenantInfo>> {
        let c = self.client().await?;
        Ok(c.query("SELECT id, name, created_at, operator, development, CASE WHEN development THEN development_since END FROM tenant ORDER BY created_at, name", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| TenantInfo { id: r.get(0), name: r.get(1), created_at: r.get(2), operator: r.get(3), development: r.get(4), development_since: r.get(5) })
            .collect())
    }

    /// Create a tenant through the operator routes: with the hash of a secret only the future
    /// administrator knows (`admin_claim`, SHA-256 in hex). The administrator redeems the secret
    /// like an invitation within 7 days; the answer and the audit name no secret.
    pub async fn operator_create_tenant(
        &self,
        caller: &OperatorCaller,
        name: &str,
        admin_login: &str,
        admin_claim: &str,
        time_zone: Option<&str>,
    ) -> Result<TenantCreated> {
        caller.refuse_personal_tool()?;
        let name = name.trim();
        let admin_login = admin_login.trim();
        if name.is_empty() || admin_login.is_empty() {
            return Err(BaseError::invalid("operator.bad_request", "name and adminLogin are required"));
        }
        let claim = self.check_claim(admin_claim).await?;
        let made: TenantInit = self.setup_tenant(name, admin_login, false, time_zone, false).await?;
        // tenant, claim and audit stand or fall together: without its claim nobody gets in
        let res = async {
            let expires = self.insert_claim(caller, made.tenant, made.admin_account, &claim).await?;
            let target = format!("{} {}", made.tenant, name);
            self.operator_audit(caller, "operator.tenant_created", &target, Some((made.tenant, made.root_room))).await?;
            Ok::<_, BaseError>(expires)
        }
        .await;
        match res {
            Ok(expires) => Ok(TenantCreated {
                id: made.tenant,
                name: name.to_string(),
                root_room: made.root_room,
                admin_account: made.admin_account,
                claim_expires_at: expires,
                warnings: made.warnings,
            }),
            Err(e) => {
                self.undo_tenant(name).await;
                Err(e)
            }
        }
    }

    /// Check the form of a claim (SHA-256 in hex) and that it was not given before.
    async fn check_claim(&self, admin_claim: &str) -> Result<String> {
        let claim = admin_claim.trim().to_ascii_lowercase();
        if claim.len() != 64 || !claim.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad_hash("adminClaim is the SHA-256 of the administrator's secret: 64 hexadecimal digits"));
        }
        let c = self.client().await?;
        if cr::by_hash(&**c, &claim).await?.is_some() {
            return Err(bad_hash("this hash was given before; the administrator creates a new secret"));
        }
        Ok(claim)
    }

    /// Record a claim for the administrator `account` of `tenant`, valid 7 days; a hash given
    /// before (also by a concurrent call) is `claim.bad_hash`.
    async fn insert_claim(&self, caller: &OperatorCaller, tenant: Uuid, account: Uuid, claim: &str) -> Result<DateTime<Utc>> {
        let expires = Utc::now() + Duration::days(CLAIM_DAYS);
        let by = match caller {
            OperatorCaller::Person { ctx, .. } => ctx.me(),
            OperatorCaller::Secret | OperatorCaller::Host => Uuid::nil(),
        };
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let vals =
            cr::values([("account", cr::id(account)), ("createdBy", cr::id(by)), ("expiresAt", cr::ts(expires)), ("claim", json!(true))]);
        // a hash given before (also by a concurrent call) meets the unique hash of the invitations
        // or the key of `token_hash`
        match CredWrite::new(tenant, by).create(&*tx, &self.model, cr::INVITATION, claim, vals).await {
            Ok(_) => {}
            Err(e)
                if e.error_id == "value.not_unique"
                    && matches!(
                        e.params.get("constraint").and_then(|v| v.as_str()),
                        Some("token_hash_pkey" | "t_base_invitation_hash_u")
                    ) =>
            {
                return Err(bad_hash("this hash was given before; the administrator creates a new secret"));
            }
            Err(e) => return Err(e),
        }
        tx.commit().await.map_err(db)?;
        Ok(expires)
    }

    /// A new claim for a tenant created with one that nobody redeemed yet (expired, revoked or
    /// lost): the open claims of the tenant end, the new one is valid 7 days. A tenant claimed
    /// already, or created otherwise, is `claim.redeemed`.
    pub async fn operator_reissue_claim(&self, caller: &OperatorCaller, tenant: Uuid, admin_claim: &str) -> Result<TenantCreated> {
        caller.refuse_personal_tool()?;
        let claim = self.check_claim(admin_claim).await?;
        let (name, root): (String, Uuid) = {
            let c = self.client().await?;
            let r = c
                .query_opt("SELECT name, root_room FROM tenant WHERE id=$1", &[&tenant])
                .await
                .map_err(db)?
                .ok_or_else(|| BaseError::not_found("tenant.unknown", "no such tenant").with("tenant", tenant.to_string()))?;
            (r.get(0), r.get(1))
        };
        let account: Uuid = {
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            let claims = format!("SELECT id, account, used_at IS NOT NULL FROM {INVITATIONS} i WHERE tenant_id=$1 AND claim ORDER BY id");
            let ids: Vec<Uuid> = tx.query(&claims, &[&tenant]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
            let mut w = CredWrite::new(tenant, Uuid::nil());
            w.lock(&*tx, &ids).await?;
            // read again under the locks: a redemption meanwhile wins
            let rows = tx.query(&claims, &[&tenant]).await.map_err(db)?;
            if rows.is_empty() || rows.iter().any(|r| r.get::<_, bool>(2)) {
                return Err(claim_redeemed().with("tenant", tenant.to_string()));
            }
            let account: Uuid = rows[0].get(1);
            w.revoke_invitations(&*tx, &self.model, &ids).await?;
            tx.commit().await.map_err(db)?;
            account
        };
        let expires = self.insert_claim(caller, tenant, account, &claim).await?;
        self.operator_audit(caller, "operator.claim_reissued", &format!("{tenant} {name}"), Some((tenant, root))).await?;
        Ok(TenantCreated { id: tenant, name, root_room: root, admin_account: account, claim_expires_at: expires, warnings: vec![] })
    }

    /// The audit line of a command of the command line (`init-tenant`, `create-token`, `invite`,
    /// `module install`, `worker install`): in `tenant`, or without one in the operator tenant
    /// (an instance-wide command). A transaction of its own with `function` `cli`, the tool
    /// `cli:<user>` (the user running it, as the host says) and the kernel as identity; `target`
    /// never holds a secret. `Ok(false)`: no tenant to write in (an instance-wide command on an
    /// instance without an operator tenant).
    pub async fn cli_audit(&self, tenant: Option<Uuid>, user: &str, action: &str, target: &str) -> Result<bool> {
        let tenant = match tenant {
            Some(t) => t,
            None => match self.operator_tenant().await? {
                Some((t, _)) => t,
                None => return Ok(false),
            },
        };
        let tool = format!("cli:{user}");
        let _turn = self.write_turn(tenant).await;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let txn: i64 = tx.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0);
        tx.execute(
            "INSERT INTO txn (tenant_id, id, account, module, function, tool) VALUES ($1,$2,NULL,NULL,'cli',$3)",
            &[&tenant, &txn, &tool],
        )
        .await
        .map_err(db)?;
        crate::session::audit_line(&*tx, tenant, txn, 0, None, Some("cli"), Uuid::nil(), action, Some(target)).await?;
        crate::session::commit_seq(&*tx, tenant, txn).await?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    /// The audit of an operator route: a line in the operator tenant (the person as actor; with
    /// the secret the kernel, `operator:secret`) and, when it acts in another tenant `other`
    /// (id, root room), a line there with the actor `operator:<login>`.
    pub async fn operator_audit(&self, caller: &OperatorCaller, action: &str, target: &str, other: Option<(Uuid, Uuid)>) -> Result<()> {
        let actor = caller.actor();
        let audit = crate::session::Audit { module: None, function: Some("operator".into()), tool: Some(actor.clone()) };
        let own = match caller {
            OperatorCaller::Person { ctx, .. } => Some((**ctx).clone()),
            OperatorCaller::Secret | OperatorCaller::Host => {
                let c = self.client().await?;
                c.query_opt("SELECT id, root_room FROM tenant WHERE operator", &[])
                    .await
                    .map_err(db)?
                    .map(|r| kernel_ctx(r.get(0), r.get(1), true))
            }
        };
        // the tenant acted in first: when its line fails, the caller can still undo the act
        if let Some((tenant, root)) = other {
            let mut ctx = kernel_ctx(tenant, root, false);
            if let OperatorCaller::Person { auth, .. } = caller {
                ctx.token = Some(auth.token);
            }
            let _turn = self.write_turn(tenant).await;
            let mut sess = self.begin(&ctx, &audit).await?;
            sess.audit(&ctx, 0, None, Some("operator"), action, Some(&actor)).await?;
            sess.mark_wrote();
            sess.finish(self, &mut ctx, true).await?;
        }
        if let Some(mut ctx) = own.filter(|c| other.map(|o| o.0) != Some(c.tenant)) {
            let _turn = self.write_turn(ctx.tenant).await;
            let mut sess = self.begin(&ctx, &audit).await?;
            sess.audit(&ctx, 0, None, Some("operator"), action, Some(target)).await?;
            sess.mark_wrote();
            sess.finish(self, &mut ctx, true).await?;
        }
        Ok(())
    }
}

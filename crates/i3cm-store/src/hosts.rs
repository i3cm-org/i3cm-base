//! Hosts, deployments and the bridge for drone tokens, in the operator tenant.
//!
//! - `base:Host` is a machine that runs drones, driven by its controller (`i3cm-start`) through
//!   an agent account of the operator tenant bound to that host alone. `base:Deployment` is one
//!   drone of one tenant on one host. Both lie in the park room of `base` in the operator tenant and
//!   are written only here (`base.managed` for every order); every change leaves an audit line with
//!   the person or the controller as actor and raises the generation of the desired state, which
//!   never falls.
//! - A deployment is `requested` when a module with a drone form is activated in a tenant (the
//!   kernel also creates its drone account there); only a person with `base:operator` approves it.
//! - The controller's account reads the desired state of its own host, holds the host's lock,
//!   reports, and fetches the tokens of the drones of its host over the bridge; nothing else. No
//!   profile and no group can be given to it (`grant.reserved`).
//! - The bridge issues a token for the drone account in the deployment's tenant when the reason
//!   the controller names fits the state the kernel keeps (`start`, `due`, `replace`, `recover`).
//!   The token is provisional: valid at once, the drone's previous tokens stay valid until it is
//!   acknowledged (by the controller, or by the drone's first sign-in with it); then the others
//!   are revoked and it counts against the cap (6 acknowledged tokens per deployment and 24 hours,
//!   `I3CM_BRIDGE_TOKENS_PER_DAY`). Asked again while the token is provisional, the kernel replaces
//!   it (at most 5 times); a provisional token expires unacknowledged after 10 minutes. Issue and
//!   acknowledgement leave a line in the audit of the operator tenant and one in the drone's
//!   tenant (`bridge:<host>`), in one transaction; the token itself is in neither.

use crate::context::{Ctx, db};
use crate::credentials::{self as cr, CredWrite, TOKENS};
use crate::operator::{OperatorCaller, kernel_ctx, no_tenant};
use crate::order::{Op, Order};
use crate::schema::type_table;
use crate::session::{Audit, Session, audit_line, commit_seq};
use crate::tenant::{Issued, TOKEN_TTL_DAYS, hash_token, new_token};
use crate::{Auth, Store};
use chrono::{DateTime, Duration, Utc};
use i3cm_core::catalog::Model;
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::{Map, Value, json};
use tokio_postgres::GenericClient;
use tokio_postgres::types::ToSql;
use uuid::Uuid;

pub const HOST: &str = "base:Host";
pub const DEPLOYMENT: &str = "base:Deployment";
/// The types only the operator routes write.
pub const OPERATOR_TYPES: &[&str] = &[HOST, DEPLOYMENT];
/// How long the controller's lock on its host lasts, in seconds.
pub const LOCK_SECS: i64 = 300;
/// How long a provisional bridge token is valid without acknowledgement, in minutes.
pub const PROVISIONAL_MINUTES: i64 = 10;
/// How often a provisional bridge token is replaced at most.
pub const MAX_REPLACEMENTS: i32 = 5;
/// Tokens the bridge issues per deployment in 24 hours, acknowledged or not, as a multiple of the
/// cap on acknowledged ones (repeats that replace a provisional token not counted).
pub const ISSUES_PER_CAP: i64 = 2;
/// Renewals of its own token a controller may ask for per host in 24 hours.
pub const RENEWALS_PER_DAY: i64 = 1;
/// Acknowledged bridge tokens per deployment and 24 hours (default of
/// `I3CM_BRIDGE_TOKENS_PER_DAY`).
pub const TOKENS_PER_DAY: i64 = 6;
/// A drone's token is due this many days before it expires.
pub const TOKEN_DUE_DAYS: i64 = 14;
/// Most approved outbound targets of a deployment.
pub const MAX_EGRESS: usize = 30;
/// The format of the desired state.
pub const DESIRED_FORMAT: i64 = 1;
/// Seconds a controller's long poll for a new desired state waits at most (`wait`).
pub const MAX_EVENTS_WAIT_SECS: u64 = 60;
/// How often a waiting long poll reads the generation (changes made by other containers of the
/// instance; this container's own changes wake it at once).
const EVENTS_POLL_MS: u64 = 1000;

/// Woken after every committed change of the desired state in this container.
static GENERATION_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// The largest report a host may send, in bytes.
pub const MAX_REPORT: usize = 256 * 1024;
/// The reasons for a bridge token.
pub const REASONS: &[&str] = &["start", "due", "replace", "recover"];

pub(crate) fn denied() -> BaseError {
    BaseError::not_found("rights.denied", "not allowed or not found")
}

pub(crate) fn host_reserved(holder: Uuid) -> BaseError {
    BaseError::not_found("grant.reserved", "the account of a host's controller holds no profile and belongs to no group")
        .with("holder", holder.to_string())
        .with("reason", "host")
}

fn host_not_found(id: &str) -> BaseError {
    BaseError::not_found("object.not_found", "no such host").with("id", id.to_string())
}

fn deployment_not_found(id: &str) -> BaseError {
    BaseError::not_found("object.not_found", "no such deployment").with("id", id.to_string())
}

pub fn deployment_active(deployment: Uuid) -> BaseError {
    BaseError::conflict("deployment.active", "a deployment of this drone account or tenant is approved or running")
        .with("deployment", deployment.to_string())
        .hint("an operator stops the deployment first (PATCH /v1/operator/deployments/{id} with state stopped)")
}

pub(crate) fn bad(id: &str, d: &str) -> BaseError {
    BaseError::invalid(id, d)
}

/// The cap of acknowledged bridge tokens per deployment and 24 hours.
pub fn tokens_per_day() -> i64 {
    std::env::var("I3CM_BRIDGE_TOKENS_PER_DAY")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(TOKENS_PER_DAY)
}

/// A host's name: 1 to 64 letters, digits, underscores and hyphens.
fn host_name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A restart window: `always`, or `HH:MM-HH:MM` in UTC.
pub fn window_ok(s: &str) -> bool {
    if s == "always" {
        return true;
    }
    let hm = |x: &str| {
        let (h, m) = x.split_once(':')?;
        let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60 && x.len() == 5).then_some(h * 60 + m)
    };
    matches!(s.split_once('-'), Some((a, b)) if hm(a).is_some() && hm(b).is_some() && hm(a) != hm(b))
}

/// Whether `now` lies in a restart window (`always`, or `HH:MM-HH:MM` in UTC, across midnight
/// when the end is before the start).
pub fn in_window(window: Option<&str>, now: DateTime<Utc>) -> bool {
    use chrono::Timelike;
    let Some(w) = window else { return false };
    if w == "always" {
        return true;
    }
    let hm = |x: &str| -> Option<u32> {
        let (h, m) = x.split_once(':')?;
        Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?)
    };
    let Some((a, b)) = w.split_once('-') else { return false };
    let (Some(a), Some(b)) = (hm(a), hm(b)) else { return false };
    let t = now.hour() * 60 + now.minute();
    if a < b { a <= t && t < b } else { t >= a || t < b }
}

/// The restart window as the desired state names it: `"always"`, `{"from", "to"}` or `null`.
fn window_value(w: Option<&str>) -> Value {
    match w {
        None => Value::Null,
        Some("always") => json!("always"),
        Some(x) => match x.split_once('-') {
            Some((a, b)) => json!({"from": a, "to": b}),
            None => Value::Null,
        },
    }
}

/// Who changes hosts and deployments: an operator (person or secret), a host's controller, or the
/// kernel itself (activation).
pub enum Actor<'a> {
    Operator(&'a OperatorCaller),
    Host(&'a HostCaller),
    Kernel,
    /// The kernel on behalf of someone named in the transaction's tool (`host:<name>` in a tenant).
    Named(String),
    /// An account of the tenant written in (an install it requested).
    Account(Uuid),
}

impl Actor<'_> {
    fn identity(&self) -> Uuid {
        match self {
            Actor::Operator(OperatorCaller::Person { ctx, .. }) => ctx.me(),
            Actor::Operator(_) | Actor::Kernel | Actor::Named(_) => Uuid::nil(),
            Actor::Host(h) => h.auth.account,
            Actor::Account(a) => *a,
        }
    }

    /// The token the actor called with, if any (named by the transactions it writes).
    fn token(&self) -> Option<Uuid> {
        match self {
            Actor::Operator(OperatorCaller::Person { auth, .. }) => Some(auth.token),
            Actor::Host(h) => Some(h.auth.token),
            _ => None,
        }
    }

    fn tool(&self) -> String {
        match self {
            Actor::Operator(c) => c.actor(),
            Actor::Host(h) => format!("host:{}", h.name),
            Actor::Kernel => "kernel".into(),
            Actor::Named(n) => n.clone(),
            Actor::Account(_) => "installs".into(),
        }
    }
}

/// The controller of a host, calling with its account's token.
#[derive(Debug, Clone)]
pub struct HostCaller {
    pub auth: Auth,
    pub host: Uuid,
    pub name: String,
    /// The operator tenant and its root room.
    pub tenant: Uuid,
    pub root: Uuid,
}

/// Whether `account` is the controller's account of a live host in `tenant`.
pub(crate) async fn is_host_account<C: GenericClient>(c: &C, m: &Model, tenant: Uuid, account: Uuid) -> Result<bool> {
    let Some(t) = m.type_def(HOST) else { return Ok(false) };
    let tb = type_table(t);
    Ok(c.query_opt(
        &format!("SELECT 1 FROM {tb} WHERE tenant_id=$1 AND \"account\"=$2 AND valid_to IS NULL AND deleted_at IS NULL LIMIT 1"),
        &[&tenant, &account.to_string()],
    )
    .await
    .map_err(db)?
    .is_some())
}

/// Whether `login` is the kernel's login for the drone form `module:form`: `drone:<module>:<form>`,
/// or that with the 8-character suffix a renewed account gets while the old login is still held.
fn form_login(login: &str, module: &str, form: &str) -> bool {
    let Some(rest) = login
        .strip_prefix("drone:")
        .and_then(|l| l.strip_prefix(module))
        .and_then(|l| l.strip_prefix(':'))
        .and_then(|l| l.strip_prefix(form))
    else {
        return false;
    };
    rest.is_empty() || rest.strip_prefix(':').is_some_and(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A deployment as stored (the object's attributes).
#[derive(Debug, Clone)]
struct Dep {
    id: Uuid,
    host: Option<Uuid>,
    tenant: Uuid,
    drone: Option<Uuid>,
    module: String,
    form: String,
    state: String,
    egress: Vec<String>,
    host_change: Option<DateTime<Utc>>,
    recover: bool,
    form_trusted: bool,
}

fn uuid_of(v: &Value, k: &str) -> Option<Uuid> {
    v.get(k).and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok())
}

impl Dep {
    fn from_row(id: Uuid, v: &Value) -> Dep {
        Dep {
            id,
            host: uuid_of(v, "host"),
            tenant: uuid_of(v, "tenant").unwrap_or_default(),
            drone: uuid_of(v, "drone"),
            module: v.get("module").and_then(Value::as_str).unwrap_or_default().to_string(),
            form: v.get("form").and_then(Value::as_str).unwrap_or_default().to_string(),
            state: v.get("state").and_then(Value::as_str).unwrap_or_default().to_string(),
            egress: v
                .get("egress")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            host_change: v
                .get("hostChange")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc)),
            recover: v.get("recoverAllowed").and_then(Value::as_bool).unwrap_or(false),
            form_trusted: v.get("formTrusted").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    fn live(&self) -> bool {
        self.state == "approved" || self.state == "running"
    }
}

/// What the bridge knows of a deployment: the last acknowledged token, the open provisional one.
#[derive(Debug, Clone, Default)]
struct Bridge {
    last_ack: Option<(Uuid, DateTime<Utc>)>,
    open: Option<(Uuid, i32, String)>,
    acked_today: i64,
    /// Tokens issued in 24 hours that replaced none (lapsed or acknowledged alike).
    issued_today: i64,
}

/// An open write in the operator tenant: the kernel's order with its write turn.
pub(crate) struct OpWrite {
    pub(crate) sess: Session,
    pub(crate) ctx: Ctx,
    _turn: tokio::sync::OwnedMutexGuard<()>,
}

impl Store {
    /// The operator tenant and its root room, or `operator.no_tenant`.
    pub(crate) async fn op_tenant(&self) -> Result<(Uuid, Uuid)> {
        let c = self.client().await?;
        c.query_opt("SELECT id, root_room FROM tenant WHERE operator", &[])
            .await
            .map_err(db)?
            .map(|r| (r.get(0), r.get(1)))
            .ok_or_else(no_tenant)
    }

    /// Live objects of type `t` in `tenant` that meet `cond` (parameters from `$2`): id and the
    /// stored row as JSON, by id.
    pub(crate) async fn live_rows<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        t: &str,
        cond: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<(Uuid, Value)>> {
        let tb = type_table(self.model.require_type(t)?);
        let sql = format!(
            "SELECT x.object_id, to_jsonb(x) FROM {tb} x \
             JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND ({cond}) ORDER BY x.object_id"
        );
        let mut p: Vec<&(dyn ToSql + Sync)> = vec![&tenant];
        p.extend_from_slice(params);
        Ok(c.query(&sql, &p).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    pub(crate) async fn base_park<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<Uuid> {
        c.query_opt("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='base:park'", &[&tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| BaseError::internal("the operator tenant lacks the park room of base"))
    }

    pub(crate) async fn op_begin(&self, tenant: Uuid, root: Uuid, actor: &Actor<'_>) -> Result<OpWrite> {
        self.begin_in(tenant, root, actor, true).await
    }

    /// A kernel write in any tenant (`operator`: whether it is the operator tenant), ended with
    /// [`Self::op_end`].
    pub(crate) async fn begin_in(&self, tenant: Uuid, root: Uuid, actor: &Actor<'_>, operator: bool) -> Result<OpWrite> {
        let turn = self.write_turn(tenant).await;
        let mut ctx = kernel_ctx(tenant, root, operator);
        ctx.token = actor.token();
        let sess = self.begin(&ctx, &Audit { module: None, function: Some("operator".into()), tool: Some(actor.tool()) }).await?;
        Ok(OpWrite { sess, ctx, _turn: turn })
    }

    /// End a write in the operator tenant: its audit line, a new generation, the commit.
    pub(crate) async fn op_end(&self, mut w: OpWrite, actor: &Actor<'_>, action: &str, target: &str) -> Result<()> {
        audit_line(w.sess.client(), w.ctx.tenant, w.sess.txn, 0, None, Some("operator"), actor.identity(), action, Some(target)).await?;
        bump_generation(w.sess.client()).await?;
        w.sess.mark_wrote();
        w.sess.finish(self, &mut w.ctx, true).await?;
        // controllers waiting in a long poll here learn it at once
        GENERATION_CHANGED.notify_waiters();
        Ok(())
    }

    // ------------------------------------------------------------------ callers

    /// The controller of a host: the token of the host's account in the operator tenant (a token,
    /// not a browser session or an operator session); anyone else `rights.denied`.
    pub async fn host_caller(&self, token: &str) -> Result<HostCaller> {
        let (tenant, root) = self.op_tenant().await?;
        let auth = self.authenticate(token).await?;
        if auth.tenant != tenant || auth.kind != "bearer" {
            return Err(denied());
        }
        let c = self.client().await?;
        let rows = self.live_rows(&**c, tenant, HOST, "x.\"account\"=$2", &[&auth.account.to_string()]).await?;
        let Some((host, v)) = rows.into_iter().next() else { return Err(denied()) };
        let name = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        Ok(HostCaller { auth, host, name, tenant, root })
    }

    // ------------------------------------------------------------------ hosts

    pub(crate) async fn host_rows(&self, tenant: Uuid, id: Option<Uuid>) -> Result<Vec<(Uuid, Value)>> {
        let c = self.client().await?;
        match id {
            Some(id) => self.live_rows(&**c, tenant, HOST, "x.object_id=$2", &[&id]).await,
            None => self.live_rows(&**c, tenant, HOST, "true", &[]).await,
        }
    }

    async fn host_view(&self, id: Uuid, v: &Value) -> Result<Value> {
        let c = self.client().await?;
        let st =
            c.query_opt("SELECT lock_holder, lock_until, reported_at, report FROM host_state WHERE host=$1", &[&id]).await.map_err(db)?;
        let lock = st.as_ref().and_then(|r| {
            let until: Option<DateTime<Utc>> = r.get(1);
            let holder: Option<String> = r.get(0);
            match (holder, until) {
                (Some(h), Some(u)) if u > Utc::now() => Some(json!({"holder": h, "until": u})),
                _ => None,
            }
        });
        let pick = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
        Ok(json!({
            "id": id,
            "name": pick("name"),
            "account": pick("account"),
            "restartWindow": pick("restartWindow"),
            "confirmGeneration": pick("confirmGeneration"),
            "memoryBudgetMb": pick("memoryBudgetMb"),
            "diskBudgetMb": pick("diskBudgetMb"),
            "maxDeployments": pick("maxDeployments"),
            "lock": lock,
            "reportedAt": st.as_ref().and_then(|r| r.get::<_, Option<DateTime<Utc>>>(2)),
            "report": st.as_ref().and_then(|r| r.get::<_, Option<Value>>(3)),
        }))
    }

    /// The hosts of the instance (operator routes).
    pub async fn operator_hosts(&self) -> Result<Vec<Value>> {
        let (tenant, _) = self.op_tenant().await?;
        let mut out = vec![];
        for (id, v) in self.host_rows(tenant, None).await? {
            out.push(self.host_view(id, &v).await?);
        }
        Ok(out)
    }

    /// One host (operator routes).
    pub async fn operator_host(&self, id: &str) -> Result<Value> {
        let (tenant, _) = self.op_tenant().await?;
        let uid = Uuid::parse_str(id).map_err(|_| host_not_found(id))?;
        let (id, v) = self.host_rows(tenant, Some(uid)).await?.into_iter().next().ok_or_else(|| host_not_found(id))?;
        self.host_view(id, &v).await
    }

    /// The host attributes an operator may set, checked: `restartWindow` (`always`,
    /// `HH:MM-HH:MM` or `null`), `confirmGeneration`, the budgets.
    fn host_values(body: &Map<String, Value>) -> Result<Map<String, Value>> {
        let mut out = Map::new();
        for (k, v) in body {
            match k.as_str() {
                "name" => {}
                "restartWindow" => {
                    if !(v.is_null() || v.as_str().is_some_and(window_ok)) {
                        return Err(bad("host.bad_window", "restartWindow is \"always\", \"HH:MM-HH:MM\" in UTC, or null")
                            .with("attribute", "restartWindow"));
                    }
                    out.insert(k.clone(), v.clone());
                }
                "confirmGeneration" | "memoryBudgetMb" | "diskBudgetMb" | "maxDeployments" => {
                    if !(v.is_null() || v.as_i64().is_some_and(|n| n >= 0)) {
                        return Err(bad("host.bad_value", "a whole number of at least 0, or null").with("attribute", k.clone()));
                    }
                    out.insert(k.clone(), v.clone());
                }
                _ => return Err(bad("host.bad_value", "unknown attribute of a host").with("attribute", k.clone())),
            }
        }
        Ok(out)
    }

    /// Create a host (operator routes): the host object and the agent account of its controller,
    /// with a token for that account (returned once; the controller keeps it as a file).
    pub async fn operator_create_host(&self, caller: &OperatorCaller, body: &Map<String, Value>) -> Result<(Value, Issued)> {
        caller.refuse_personal_tool()?;
        let (tenant, root) = self.op_tenant().await?;
        let name = body.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !host_name_ok(&name) {
            return Err(bad("host.bad_name", "a host's name is 1 to 64 letters, digits, underscores and hyphens").with("attribute", "name"));
        }
        {
            let c = self.client().await?;
            if !self.live_rows(&**c, tenant, HOST, "x.\"name\"=$2", &[&name]).await?.is_empty() {
                return Err(BaseError::conflict("host.exists", "a host of this name exists").with("name", name));
            }
        }
        let mut values = Self::host_values(body)?;
        let actor = Actor::Operator(caller);
        let mut w = self.op_begin(tenant, root, &actor).await?;
        let park = self.base_park(w.sess.client(), tenant).await?;
        let mut acc = Map::new();
        acc.insert("login".into(), json!(format!("host:{name}")));
        acc.insert("purpose".into(), json!("host"));
        let account = w
            .sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Create {
                    local: None,
                    room: None,
                    types: [("base:AgentAccount".to_string(), acc)].into(),
                    same_rooms_as: None,
                    same_whole_as: None,
                },
            )
            .await?
            .ok_or_else(|| BaseError::internal("host account not created"))?;
        values.insert("name".into(), json!(name));
        values.insert("account".into(), json!(account.to_string()));
        let host = w
            .sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Create {
                    local: None,
                    room: Some(park.to_string()),
                    types: [(HOST.to_string(), values)].into(),
                    same_rooms_as: None,
                    same_whole_as: None,
                },
            )
            .await?
            .ok_or_else(|| BaseError::internal("host not created"))?;
        self.op_end(w, &actor, "host.created", &format!("{host} {name}")).await?;
        let issued = self.issue_token(tenant, account, Some("host"), Some(Utc::now() + Duration::days(TOKEN_TTL_DAYS))).await?;
        Ok((self.operator_host(&host.to_string()).await?, issued))
    }

    /// Change a host (operator routes): `restartWindow`, `confirmGeneration`, the budgets.
    pub async fn operator_patch_host(&self, caller: &OperatorCaller, id: &str, body: &Map<String, Value>) -> Result<Value> {
        let (tenant, root) = self.op_tenant().await?;
        let uid = Uuid::parse_str(id).map_err(|_| host_not_found(id))?;
        let (_, row) = self.host_rows(tenant, Some(uid)).await?.into_iter().next().ok_or_else(|| host_not_found(id))?;
        if body.get("name").is_some_and(|n| n.as_str() != row.get("name").and_then(Value::as_str)) {
            return Err(bad("host.bad_value", "a host keeps its name; create a new host instead").with("attribute", "name"));
        }
        let values = Self::host_values(body)?;
        if values.is_empty() {
            return self.operator_host(id).await;
        }
        let actor = Actor::Operator(caller);
        let mut w = self.op_begin(tenant, root, &actor).await?;
        let keys: Vec<String> = values.keys().cloned().collect();
        w.sess.apply(self, &mut w.ctx, &Op::Update { id: uid.to_string(), types: [(HOST.to_string(), values)].into() }).await?;
        self.op_end(w, &actor, "host.changed", &format!("{uid} {}", keys.join(","))).await?;
        self.operator_host(id).await
    }

    /// Give a host a new controller account (the machine or its controller was replaced): the old
    /// account is deactivated and its tokens revoked, as are the tokens of the drone accounts of the
    /// host's deployments; those deployments get a booked host change (reason `replace`). Returns
    /// the host and the new account's token (once).
    pub async fn operator_replace_host_account(&self, caller: &OperatorCaller, id: &str) -> Result<(Value, Issued)> {
        caller.refuse_personal_tool()?;
        let (tenant, root) = self.op_tenant().await?;
        let uid = Uuid::parse_str(id).map_err(|_| host_not_found(id))?;
        let (_, row) = self.host_rows(tenant, Some(uid)).await?.into_iter().next().ok_or_else(|| host_not_found(id))?;
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        let old = uuid_of(&row, "account");
        let actor = Actor::Operator(caller);
        // the drones' tenants first (in a fixed order), then the operator tenant
        let others: std::collections::BTreeSet<Uuid> = self
            .deployments_where(tenant, "x.\"host\"=$2", &[&uid.to_string()])
            .await?
            .iter()
            .filter(|d| d.tenant != tenant)
            .map(|d| d.tenant)
            .collect();
        let mut turns = vec![];
        for t in &others {
            turns.push(self.write_turn(*t).await);
        }
        let mut w = self.op_begin(tenant, root, &actor).await?;
        // the controller's steps wait for this, and see the new account after it
        lock_host(w.sess.client(), uid).await?;
        let deps: Vec<Dep> = self
            .live_rows(w.sess.client(), tenant, DEPLOYMENT, "x.\"host\"=$2", &[&uid.to_string()])
            .await?
            .iter()
            .map(|(id, v)| Dep::from_row(*id, v))
            .collect();
        if deps.iter().any(|d| d.tenant != tenant && !others.contains(&d.tenant)) {
            return Err(BaseError::conflict("host.changed", "a deployment was moved to this host meanwhile").hint("repeat the request"));
        }
        for d in &deps {
            lock_deployment(w.sess.client(), d.id).await?;
        }
        let mut acc = Map::new();
        acc.insert("login".into(), json!(format!("host:{name}:{}", &Uuid::new_v4().simple().to_string()[..8])));
        acc.insert("purpose".into(), json!("host"));
        let account = w
            .sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Create {
                    local: None,
                    room: None,
                    types: [("base:AgentAccount".to_string(), acc)].into(),
                    same_rooms_as: None,
                    same_whole_as: None,
                },
            )
            .await?
            .ok_or_else(|| BaseError::internal("host account not created"))?;
        let mut hv = Map::new();
        hv.insert("account".into(), json!(account.to_string()));
        w.sess.apply(self, &mut w.ctx, &Op::Update { id: uid.to_string(), types: [(HOST.to_string(), hv)].into() }).await?;
        if let Some(old) = old {
            let mut off = Map::new();
            off.insert("deactivated".into(), json!(true));
            w.sess
                .apply(self, &mut w.ctx, &Op::Update { id: old.to_string(), types: [("base:AgentAccount".to_string(), off)].into() })
                .await?;
            let mut cw = CredWrite::in_order(&mut w.sess, tenant, Uuid::nil());
            cw.revoke_tokens_where(w.sess.client(), &self.model, "t.account=$2", &[&old]).await?;
        }
        let now = Utc::now();
        // the drones' tokens: in the operator tenant within this order, in another tenant under a
        // transaction of that tenant
        let mut creds: std::collections::BTreeMap<Uuid, CredWrite> = std::collections::BTreeMap::new();
        for d in &deps {
            let mut dv = Map::new();
            dv.insert("hostChange".into(), json!(now.to_rfc3339()));
            w.sess.apply(self, &mut w.ctx, &Op::Update { id: d.id.to_string(), types: [(DEPLOYMENT.to_string(), dv)].into() }).await?;
            if let Some(drone) = d.drone {
                if let std::collections::btree_map::Entry::Vacant(e) = creds.entry(d.tenant) {
                    let cw = if d.tenant == tenant {
                        CredWrite::in_order(&mut w.sess, tenant, Uuid::nil())
                    } else {
                        CredWrite::new(d.tenant, Uuid::nil())
                    };
                    e.insert(cw);
                }
                if let Some(cw) = creds.get_mut(&d.tenant) {
                    cw.revoke_tokens_where(w.sess.client(), &self.model, "t.account=$2", &[&drone]).await?;
                }
                w.sess
                    .client()
                    .execute(
                        "UPDATE bridge_token SET ended_at=now() WHERE deployment=$1 AND acked_at IS NULL AND ended_at IS NULL",
                        &[&d.id],
                    )
                    .await
                    .map_err(db)?;
            }
        }
        // the tenants whose drones lost their tokens learn it in their own audit, in the same
        // transaction
        let who = caller.actor();
        for t in &others {
            other_line(w.sess.client(), *t, Uuid::nil(), &who, "host.replaced", &format!("{uid} {name} {who}")).await?;
        }
        // the old controller's lock does not hold up the new one
        w.sess.client().execute("UPDATE host_state SET lock_holder=NULL, lock_until=NULL WHERE host=$1", &[&uid]).await.map_err(db)?;
        self.op_end(w, &actor, "host.replaced", &format!("{uid} {name}")).await?;
        drop(turns);
        let issued = self.issue_token(tenant, account, Some("host"), Some(Utc::now() + Duration::days(TOKEN_TTL_DAYS))).await?;
        Ok((self.operator_host(id).await?, issued))
    }

    pub(crate) async fn tenant_root(&self, tenant: Uuid) -> Result<Option<Uuid>> {
        let c = self.client().await?;
        Ok(c.query_opt("SELECT root_room FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.map(|r| r.get(0)))
    }

    // ------------------------------------------------------------------ deployments

    async fn deployments_where(&self, tenant: Uuid, cond: &str, params: &[&(dyn ToSql + Sync)]) -> Result<Vec<Dep>> {
        let c = self.client().await?;
        Ok(self.live_rows(&**c, tenant, DEPLOYMENT, cond, params).await?.iter().map(|(id, v)| Dep::from_row(*id, v)).collect())
    }

    /// A deployment read inside an open transaction `c` (after its lock was taken).
    async fn deployment_in<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Dep> {
        self.live_rows(c, tenant, DEPLOYMENT, "x.object_id=$2", &[&id])
            .await?
            .iter()
            .map(|(id, v)| Dep::from_row(*id, v))
            .next()
            .ok_or_else(|| deployment_not_found(&id.to_string()))
    }

    async fn deployment(&self, tenant: Uuid, id: &str) -> Result<Dep> {
        let uid = Uuid::parse_str(id).map_err(|_| deployment_not_found(id))?;
        self.deployments_where(tenant, "x.object_id=$2", &[&uid]).await?.into_iter().next().ok_or_else(|| deployment_not_found(id))
    }

    /// What the bridge knows of a deployment (inside a transaction, or not).
    async fn bridge_of<C: GenericClient>(c: &C, deployment: Uuid) -> Result<Bridge> {
        let last = c
            .query_opt(
                "SELECT token, acked_at FROM bridge_token WHERE deployment=$1 AND acked_at IS NOT NULL ORDER BY acked_at DESC LIMIT 1",
                &[&deployment],
            )
            .await
            .map_err(db)?
            .map(|r| (r.get(0), r.get(1)));
        let open = c
            .query_opt(
                &format!(
                    "SELECT b.token, b.replaces, b.reason FROM bridge_token b JOIN {TOKENS} t ON t.tenant_id=b.tenant_id AND t.id=b.token \
                     WHERE b.deployment=$1 AND b.acked_at IS NULL AND b.ended_at IS NULL AND t.revoked_at IS NULL AND t.expires_at > now() ORDER BY b.issued_at DESC LIMIT 1"
                ),
                &[&deployment],
            )
            .await
            .map_err(db)?
            .map(|r| (r.get(0), r.get(1), r.get(2)));
        let acked_today: i64 = c
            .query_one("SELECT count(*) FROM bridge_token WHERE deployment=$1 AND acked_at > now() - interval '24 hours'", &[&deployment])
            .await
            .map_err(db)?
            .get(0);
        let issued_today: i64 = c
            .query_one(
                "SELECT count(*) FROM bridge_token WHERE deployment=$1 AND replaces=0 AND issued_at > now() - interval '24 hours'",
                &[&deployment],
            )
            .await
            .map_err(db)?
            .get(0);
        Ok(Bridge { last_ack: last, open, acked_today, issued_today })
    }

    /// When the drone's running token is due: it was acknowledged once, and no valid token that
    /// is not provisional expires later than 14 days from now. The latest expiry (or now).
    async fn token_due<C: GenericClient>(c: &C, d: &Dep, b: &Bridge) -> Result<Option<DateTime<Utc>>> {
        let (Some(drone), Some(_)) = (d.drone, b.last_ack) else { return Ok(None) };
        let row = c
            .query_one(
                &format!("SELECT coalesce(bool_or(expires_at IS NULL), false), max(expires_at) FROM {TOKENS} t WHERE tenant_id=$1 AND account=$2 AND revoked_at IS NULL AND NOT provisional AND (expires_at IS NULL OR expires_at > now())"),
                &[&d.tenant, &drone],
            )
            .await
            .map_err(db)?;
        // a token without expiry is never due
        if row.get::<_, bool>(0) {
            return Ok(None);
        }
        let latest: Option<DateTime<Utc>> = row.get(1);
        Ok(match latest {
            Some(t) if t > Utc::now() + Duration::days(TOKEN_DUE_DAYS) => None,
            Some(t) => Some(t),
            None => Some(Utc::now()),
        })
    }

    pub(crate) async fn tenant_names(&self) -> Result<std::collections::HashMap<Uuid, String>> {
        let c = self.client().await?;
        Ok(c.query("SELECT id, name FROM tenant", &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    async fn deployment_view(&self, d: &Dep, names: &std::collections::HashMap<Uuid, String>) -> Result<Value> {
        let c = self.client().await?;
        let b = Self::bridge_of(&**c, d.id).await?;
        let due = Self::token_due(&**c, d, &b).await?;
        Ok(json!({
            "id": d.id,
            "host": d.host,
            "tenant": d.tenant,
            "tenantName": names.get(&d.tenant),
            "drone": d.drone,
            "module": d.module,
            "form": d.form,
            "state": d.state,
            "egress": self.effective_egress(d),
            "hostChange": d.host_change,
            "recoverAllowed": d.recover,
            "formTrusted": self.form_trusted_now(d),
            "formTrustedAtRequest": d.form_trusted,
            "tokenId": b.last_ack.map(|x| x.0),
            "tokenAcknowledged": b.last_ack.map(|x| x.1),
            "tokenDue": due,
            "provisional": b.open.as_ref().map(|x| x.0),
        }))
    }

    /// The deployments of the instance (operator routes).
    pub async fn operator_deployments(&self) -> Result<Vec<Value>> {
        let (tenant, _) = self.op_tenant().await?;
        let names = self.tenant_names().await?;
        let mut out = vec![];
        for d in self.deployments_where(tenant, "true", &[]).await? {
            out.push(self.deployment_view(&d, &names).await?);
        }
        Ok(out)
    }

    /// One deployment (operator routes).
    pub async fn operator_deployment(&self, id: &str) -> Result<Value> {
        let (tenant, _) = self.op_tenant().await?;
        let d = self.deployment(tenant, id).await?;
        self.deployment_view(&d, &self.tenant_names().await?).await
    }

    /// The drone form a deployment names, from the loaded module's drones section.
    fn form_of(&self, module: &str, form: &str) -> Option<Value> {
        let m = self.model.catalog.modules.iter().find(|m| m.name == module)?;
        i3cm_core::drones::forms(m.drones.as_ref()?).into_iter().find(|(n, _)| n == form).map(|(_, f)| f)
    }

    /// The approved outbound targets that the module's current drone form still asks for (a newer
    /// package may ask for fewer): the stored list, filtered as [`Self::check_egress`] checks.
    fn effective_egress(&self, d: &Dep) -> Vec<String> {
        let Some(f) = self.form_of(&d.module, &d.form) else { return vec![] };
        let fixed = i3cm_core::drones::egress_of(&f);
        let dynamic = i3cm_core::drones::egress_dynamic_of(&f);
        let mut per_port: std::collections::HashMap<i64, i64> = Default::default();
        d.egress
            .iter()
            .filter(|e| {
                if fixed.contains(e) {
                    return true;
                }
                let Some(port) = e.rsplit_once(':').and_then(|(_, p)| p.parse::<i64>().ok()) else { return false };
                let n = per_port.entry(port).or_default();
                *n += 1;
                dynamic.iter().any(|(p, max)| *p == port && *n <= *max)
            })
            .cloned()
            .collect()
    }

    /// Whether the module of a deployment is loaded from a trusted package now (not when the
    /// deployment was requested).
    fn form_trusted_now(&self, d: &Dep) -> bool {
        self.form_of(&d.module, &d.form).is_some() && !self.model.untrusted.iter().any(|m| m == &d.module)
    }

    /// Check the approved outbound targets of a deployment: at most 30 `host:port`, each a fixed
    /// target of the form or within its frame for dynamic targets (the operator may shorten what
    /// the package asks for, never extend it).
    fn check_egress(&self, module: &str, form: &str, egress: &[String]) -> Result<()> {
        if egress.len() > MAX_EGRESS {
            return Err(bad("deployment.bad_egress", "at most 30 outbound targets").with("attribute", "egress"));
        }
        let f = self.form_of(module, form);
        let fixed = f.as_ref().map(i3cm_core::drones::egress_of).unwrap_or_default();
        let dynamic = f.as_ref().map(i3cm_core::drones::egress_dynamic_of).unwrap_or_default();
        let mut per_port: std::collections::HashMap<i64, i64> = Default::default();
        for e in egress {
            let ok_form = e
                .rsplit_once(':')
                .and_then(|(h, p)| Some((h, p.parse::<i64>().ok()?)))
                .filter(|(h, p)| i3cm_core::drones::is_hostname(h) && i3cm_core::drones::EGRESS_PORTS.contains(p));
            let Some((_, port)) = ok_form else {
                return Err(bad("deployment.bad_egress", "an outbound target is host:port, a fully qualified name and 443, 465 or 993")
                    .with("target", e.clone()));
            };
            if fixed.contains(e) {
                continue;
            }
            let n = per_port.entry(port).or_default();
            *n += 1;
            if !dynamic.iter().any(|(p, max)| *p == port && *n <= *max) {
                return Err(BaseError::conflict(
                    "deployment.egress_not_requested",
                    "the module's drone form does not ask for this outbound target",
                )
                .with("target", e.clone()));
            }
        }
        Ok(())
    }

    /// Create a deployment by hand (operator routes): `{"tenant", "drone", "module", "form",
    /// "host"?}`; the drone account belongs to the tenant, is active and in no other deployment.
    /// It starts `requested`.
    pub async fn operator_create_deployment(&self, caller: &OperatorCaller, body: &Map<String, Value>) -> Result<Value> {
        let (tenant, root) = self.op_tenant().await?;
        let s = |k: &str| body.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty());
        let (Some(t), Some(drone), Some(module), Some(form)) = (s("tenant"), s("drone"), s("module"), s("form")) else {
            return Err(bad("deployment.bad_request", "the body is {\"tenant\", \"drone\", \"module\", \"form\", \"host\"?}"));
        };
        let target = match Uuid::parse_str(t) {
            Ok(u) => u,
            Err(_) => self.tenant_by_name(t).await?,
        };
        let drone = Uuid::parse_str(drone).map_err(|_| {
            bad("deployment.bad_drone", "drone is the id of a drone account of the tenant").with("drone", drone.to_string())
        })?;
        self.check_drone_account(target, drone).await?;
        if !self
            .deployments_where(tenant, "x.\"drone\"=$2 AND x.\"tenant\"=$3", &[&drone.to_string(), &target.to_string()])
            .await?
            .is_empty()
        {
            return Err(
                BaseError::conflict("deployment.exists", "the drone account is in another deployment").with("drone", drone.to_string())
            );
        }
        let host = match s("host") {
            Some(h) => Some(self.host_id(tenant, h).await?),
            None => None,
        };
        let egress = self.form_of(module, form).map(|f| i3cm_core::drones::egress_of(&f)).unwrap_or_default();
        let trusted = self.model.catalog.modules.iter().any(|m| m.name == module) && !self.model.untrusted.iter().any(|m| m == module);
        let id = self.insert_deployment(&Actor::Operator(caller), tenant, root, target, drone, module, form, host, egress, trusted).await?;
        self.operator_deployment(&id.to_string()).await
    }

    async fn host_id(&self, tenant: Uuid, h: &str) -> Result<Uuid> {
        let uid = Uuid::parse_str(h).map_err(|_| host_not_found(h))?;
        self.host_rows(tenant, Some(uid)).await?.into_iter().next().map(|(id, _)| id).ok_or_else(|| host_not_found(h))
    }

    /// The drone account `drone` is a live, active drone account of `tenant`.
    async fn check_drone_account(&self, tenant: Uuid, drone: Uuid) -> Result<()> {
        let c = self.client().await?;
        let set = crate::read::types_of(&**c, tenant, drone, None).await?;
        if !self.model.set_is_a(set.keys(), "base:DroneAccount") || !self.account_active(&**c, tenant, drone).await? {
            return Err(
                bad("deployment.bad_drone", "drone is the id of an active drone account of the tenant").with("drone", drone.to_string())
            );
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_deployment(
        &self,
        actor: &Actor<'_>,
        tenant: Uuid,
        root: Uuid,
        target: Uuid,
        drone: Uuid,
        module: &str,
        form: &str,
        host: Option<Uuid>,
        egress: Vec<String>,
        trusted: bool,
    ) -> Result<Uuid> {
        let mut w = self.op_begin(tenant, root, actor).await?;
        // one deployment per tenant, module and form, and per drone account, also when two
        // containers request it at once
        w.sess
            .client()
            .execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-deployment:' || ($1::uuid)::text, 0))", &[&target])
            .await
            .map_err(db)?;
        let have = self
            .live_rows(
                w.sess.client(),
                tenant,
                DEPLOYMENT,
                "x.\"tenant\"=$2 AND (x.\"drone\"=$3 OR (x.\"module\"=$4 AND x.\"form\"=$5))",
                &[&target.to_string(), &drone.to_string(), &module, &form],
            )
            .await?;
        if let Some((id, _)) = have.first() {
            return Err(BaseError::conflict("deployment.exists", "the drone account or the form has a deployment already")
                .with("deployment", id.to_string()));
        }
        let park = self.base_park(w.sess.client(), tenant).await?;
        let mut v = Map::new();
        v.insert("tenant".into(), json!(target.to_string()));
        v.insert("drone".into(), json!(drone.to_string()));
        v.insert("module".into(), json!(module));
        v.insert("form".into(), json!(form));
        v.insert("state".into(), json!("requested"));
        v.insert("egress".into(), json!(egress));
        v.insert("formTrusted".into(), json!(trusted));
        if let Some(h) = host {
            v.insert("host".into(), json!(h.to_string()));
            v.insert("hostChange".into(), json!(Utc::now().to_rfc3339()));
        }
        let id = w
            .sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Create {
                    local: None,
                    room: Some(park.to_string()),
                    types: [(DEPLOYMENT.to_string(), v)].into(),
                    same_rooms_as: None,
                    same_whole_as: None,
                },
            )
            .await?
            .ok_or_else(|| BaseError::internal("deployment not created"))?;
        self.op_end(w, actor, "deployment.requested", &format!("{id} {target} {module}:{form}")).await?;
        Ok(id)
    }

    /// Change a deployment (operator routes): `state` (`approved` from `requested` or `stopped`,
    /// with a host and a drone account; `stopped` from `approved` or `running`), `host` (books a
    /// host change), `egress`, `recoverAllowed`.
    pub async fn operator_patch_deployment(&self, caller: &OperatorCaller, id: &str, body: &Map<String, Value>) -> Result<Value> {
        let (tenant, root) = self.op_tenant().await?;
        let mut d = self.deployment(tenant, id).await?;
        // approving a deployment whose drone account was deleted gives it a new one first
        if body.get("state").and_then(Value::as_str) == Some("approved") && !d.live() && !self.drone_exists(d.tenant, d.drone).await? {
            self.ensure_deployments(d.tenant).await?;
            d = self.deployment(tenant, id).await?;
        }
        let mut v = Map::new();
        let mut host = d.host;
        for (k, val) in body {
            match k.as_str() {
                "state" => {}
                "host" => {
                    let h = match val.as_str() {
                        Some(h) => Some(self.host_id(tenant, h).await?),
                        None if val.is_null() => None,
                        None => return Err(bad("deployment.bad_value", "host is the id of a host, or null").with("attribute", "host")),
                    };
                    if h != d.host {
                        v.insert("host".into(), h.map_or(Value::Null, |h| json!(h.to_string())));
                        v.insert("hostChange".into(), json!(Utc::now().to_rfc3339()));
                        host = h;
                    }
                }
                "egress" => {
                    let list: Vec<String> = match val.as_array() {
                        Some(a) if a.iter().all(Value::is_string) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                        _ => return Err(bad("deployment.bad_egress", "egress is a list of host:port").with("attribute", "egress")),
                    };
                    self.check_egress(&d.module, &d.form, &list)?;
                    v.insert("egress".into(), json!(list));
                }
                "recoverAllowed" => {
                    let b = val.as_bool().ok_or_else(|| {
                        bad("deployment.bad_value", "recoverAllowed is true or false").with("attribute", "recoverAllowed")
                    })?;
                    v.insert("recoverAllowed".into(), json!(b));
                }
                _ => return Err(bad("deployment.bad_value", "unknown attribute of a deployment").with("attribute", k.clone())),
            }
        }
        let mut action = "deployment.changed";
        if let Some(st) = body.get("state") {
            let st = st.as_str().unwrap_or("");
            match (d.state.as_str(), st) {
                (a, b) if a == b => {}
                ("requested" | "stopped", "approved") => {
                    if host.is_none() {
                        return Err(BaseError::conflict("deployment.no_host", "a deployment is approved for a host")
                            .hint("name the host in the same request (host)"));
                    }
                    let Some(drone) = d.drone else {
                        return Err(BaseError::conflict("deployment.no_drone", "the deployment has no drone account"));
                    };
                    self.check_drone_account(d.tenant, drone).await?;
                    v.insert("state".into(), json!("approved"));
                    action = "deployment.approved";
                }
                ("approved" | "running", "stopped") => {
                    v.insert("state".into(), json!("stopped"));
                    action = "deployment.stopped";
                }
                _ => {
                    return Err(BaseError::conflict("deployment.bad_state", "this change of state is not possible")
                        .with("from", d.state.clone())
                        .with("to", st.to_string())
                        .hint("an operator sets approved (from requested or stopped) or stopped (from approved or running); running follows the first acknowledged token"));
                }
            }
        }
        if v.is_empty() {
            return self.operator_deployment(id).await;
        }
        let keys: Vec<String> = v.keys().cloned().collect();
        let actor = Actor::Operator(caller);
        // the drone's tenant first, then the operator tenant, as the bridge
        let two = action != "deployment.changed" && d.tenant != tenant;
        let _t = if two { Some(self.write_turn(d.tenant).await) } else { None };
        let mut w = self.op_begin(tenant, root, &actor).await?;
        lock_deployment(w.sess.client(), d.id).await?;
        // what was checked above still holds: a bridge step or another change came in between
        let now = self.deployment_in(w.sess.client(), tenant, d.id).await?;
        if now.state != d.state || now.host != d.host {
            return Err(BaseError::conflict("deployment.bad_state", "the deployment changed meanwhile")
                .with("from", now.state.clone())
                .hint("read the deployment again and repeat the change"));
        }
        let ends = action == "deployment.stopped" || v.contains_key("host");
        w.sess.apply(self, &mut w.ctx, &Op::Update { id: d.id.to_string(), types: [(DEPLOYMENT.to_string(), v)].into() }).await?;
        if ends {
            // the provisional token lies in the drone's tenant: within this order when that is the
            // operator tenant, else under a transaction of the drone's tenant
            let mut cw = if d.tenant == tenant {
                CredWrite::in_order(&mut w.sess, tenant, Uuid::nil())
            } else {
                CredWrite::new(d.tenant, Uuid::nil())
            };
            end_open_bridge(w.sess.client(), &self.model, &mut cw, d.id).await?;
        }
        if two {
            let who = caller.actor();
            other_line(w.sess.client(), d.tenant, Uuid::nil(), &who, action, &format!("{} {}:{} {who}", d.id, d.module, d.form)).await?;
        }
        self.op_end(w, &actor, action, &format!("{} {}", d.id, keys.join(","))).await?;
        self.operator_deployment(id).await
    }

    /// Request the deployments of the active modules of `tenant` that bring drone forms: one per
    /// module and form, `requested`, with a drone account the kernel creates in the tenant
    /// (`drone:<module>:<form>`, no profiles: the tenant's administrator gives it what it needs)
    /// and the only host, if the instance has exactly one. Idempotent. Without an operator tenant
    /// nothing is requested (a warning says so).
    pub async fn ensure_deployments(&self, tenant: Uuid) -> Result<Vec<String>> {
        let inactive = {
            let c = self.client().await?;
            self.inactive_modules(&**c, tenant).await?
        };
        let wanted: Vec<(String, String, Value)> = self
            .model
            .catalog
            .modules
            .iter()
            .filter(|m| !inactive.contains(&m.name))
            .flat_map(|m| {
                m.drones
                    .as_ref()
                    .map(|d| i3cm_core::drones::forms(d).into_iter().map(|(f, v)| (m.name.clone(), f, v)).collect::<Vec<_>>())
                    .unwrap_or_default()
            })
            .collect();
        if wanted.is_empty() {
            return Ok(vec![]);
        }
        let (op, op_root) = match self.op_tenant().await {
            Ok(x) => x,
            Err(e) if e.error_id == "operator.no_tenant" => {
                return Ok(vec!["operator.no_tenant: the instance has no operator tenant, so no deployment was requested for the drone forms of its modules".into()]);
            }
            Err(e) => return Err(e),
        };
        let mut warnings = vec![];
        let hosts = self.host_rows(op, None).await?;
        let host = if hosts.len() == 1 { Some(hosts[0].0) } else { None };
        let root = self.tenant_root(tenant).await?.ok_or_else(|| BaseError::internal("tenant without root room"))?;
        let is_op = tenant == op;
        let mut modules: Vec<String> = wanted.iter().map(|(m, _, _)| m.clone()).collect();
        modules.dedup();
        for (module, form, def) in wanted {
            let have = self
                .deployments_where(op, "x.\"tenant\"=$2 AND x.\"module\"=$3 AND x.\"form\"=$4", &[&tenant.to_string(), &module, &form])
                .await?;
            if let Some(d) = have.first() {
                // a deployment not running whose drone account was deleted gets a new one
                if !d.live() && !self.drone_exists(tenant, d.drone).await? {
                    match self.drone_account(tenant, root, is_op, &module, &form).await? {
                        Ok(acc) => self.set_drone(op, op_root, d, acc).await?,
                        Err(w) => warnings.push(w),
                    }
                }
                continue;
            }
            let drone = match self.drone_account(tenant, root, is_op, &module, &form).await? {
                Ok(acc) => acc,
                Err(w) => {
                    warnings.push(w);
                    continue;
                }
            };
            let egress = i3cm_core::drones::egress_of(&def);
            let trusted = !self.model.untrusted.iter().any(|m| m == &module);
            match self.insert_deployment(&Actor::Kernel, op, op_root, tenant, drone, &module, &form, host, egress, trusted).await {
                Ok(_) => {}
                Err(e) if e.error_id == "deployment.exists" => {}
                Err(e) => return Err(e),
            }
        }
        // the drone accounts act for their module: registered as soon as they exist (also
        // accounts made before the kernel registered them), as every module sync does
        warnings.extend(self.register_form_drones(tenant, root, is_op, &modules).await?);
        Ok(warnings)
    }

    async fn object_live(&self, tenant: Uuid, id: Uuid) -> Result<bool> {
        let c = self.client().await?;
        Ok(c.query_opt(
            "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
            &[&tenant, &id],
        )
        .await
        .map_err(db)?
        .is_some())
    }

    /// The drone accounts the kernel made in `tenant` for the drone forms of module `m`: form and
    /// account, for each deployment of the module whose drone is live and carries the kernel's
    /// login for the form (`drone:<module>:<form>`, after a renewal with a suffix) and that the
    /// kernel created for it ([`Self::kernel_made_drone`]). A drone a tenant made itself
    /// (`POST /v1/drones`, login `drone:<name>`) and deployed is none of them, nor is one a tenant
    /// gave a form's login.
    pub(crate) async fn form_drones<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        m: &i3cm_core::catalog::Module,
    ) -> Result<Vec<(String, Uuid)>> {
        let forms: Vec<String> =
            m.drones.as_ref().map(|d| i3cm_core::drones::forms(d).into_iter().map(|(f, _)| f).collect()).unwrap_or_default();
        if forms.is_empty() || self.model.type_def(DEPLOYMENT).is_none() {
            return Ok(vec![]);
        }
        let Some(op) = c.query_opt("SELECT id FROM tenant WHERE operator", &[]).await.map_err(db)?.map(|r| r.get::<_, Uuid>(0)) else {
            return Ok(vec![]);
        };
        let deps = self.live_rows(c, op, DEPLOYMENT, "x.\"tenant\"=$2 AND x.\"module\"=$3", &[&tenant.to_string(), &m.name]).await?;
        let at = type_table(self.model.require_type("base:Account")?);
        let mut out = vec![];
        for (id, v) in deps {
            let d = Dep::from_row(id, &v);
            let Some(acc) = d.drone.filter(|_| forms.contains(&d.form)) else { continue };
            let login: Option<String> = c
                .query_opt(
                    &format!(
                        "SELECT x.\"login\" FROM {at} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                         WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL"
                    ),
                    &[&tenant, &acc],
                )
                .await
                .map_err(db)?
                .and_then(|r| r.get(0));
            if !login.is_some_and(|l| form_login(&l, &d.module, &d.form))
                || !self.kernel_made_drone(c, tenant, acc, &d.module, &d.form).await?
            {
                continue;
            }
            let set = crate::read::types_of(c, tenant, acc, None).await?;
            if self.model.set_is_a(set.keys(), "base:DroneAccount") {
                out.push((d.form, acc));
            }
        }
        Ok(out)
    }

    /// Whether the kernel created `acc` as the drone account of the form `module:form`: the
    /// account's first version carries the form's login (`drone:<module>:<form>`, after a renewal
    /// with a suffix) and the object was created by the kernel's own context (`created_by` nil).
    /// Only the kernel writes that: every order of a tenant records its writer as the creator, and
    /// a later change of the login does not touch the first version. So a drone account a tenant
    /// made, or renamed, to look like a form's is never taken for one; accounts the kernel made
    /// before this check existed pass it as they are.
    async fn kernel_made_drone<C: GenericClient>(&self, c: &C, tenant: Uuid, acc: Uuid, module: &str, form: &str) -> Result<bool> {
        let at = type_table(self.model.require_type("base:Account")?);
        let first: Option<String> = c
            .query_opt(
                &format!(
                    "SELECT x.\"login\" FROM {at} x JOIN object o ON o.tenant_id=x.tenant_id AND o.id=x.object_id AND x.valid_from=o.created_txn \
                     WHERE x.tenant_id=$1 AND x.object_id=$2 AND o.created_by=$3"
                ),
                &[&tenant, &acc, &Uuid::nil()],
            )
            .await
            .map_err(db)?
            .and_then(|r| r.get(0));
        Ok(first.is_some_and(|l| form_login(&l, module, form)))
    }

    /// Whether `drone` is a live drone account of `tenant` (deactivated or not).
    async fn drone_exists(&self, tenant: Uuid, drone: Option<Uuid>) -> Result<bool> {
        let Some(drone) = drone else { return Ok(false) };
        if !self.object_live(tenant, drone).await? {
            return Ok(false);
        }
        let c = self.client().await?;
        let set = crate::read::types_of(&**c, tenant, drone, None).await?;
        Ok(self.model.set_is_a(set.keys(), "base:DroneAccount"))
    }

    /// The kernel's drone account for a module's form in `tenant` (`drone:<module>:<form>`),
    /// created when missing; `Err(warning)` when the login is taken by an account that is no drone.
    async fn drone_account(
        &self,
        tenant: Uuid,
        root: Uuid,
        is_op: bool,
        module: &str,
        form: &str,
    ) -> Result<std::result::Result<Uuid, String>> {
        let login = format!("drone:{module}:{form}");
        let mut login = login;
        if let Ok(id) = self.account_by_login(tenant, &login).await {
            if self.object_live(tenant, id).await? {
                if !self.drone_exists(tenant, Some(id)).await? {
                    return Ok(Err(format!(
                        "deployment.bad_drone: the login {login} is taken by an account that is not a drone; no deployment requested for {module}:{form}"
                    )));
                }
                // only an account the kernel made for this form is taken again
                let c = self.client().await?;
                if !self.kernel_made_drone(&**c, tenant, id, module, form).await? {
                    return Ok(Err(format!(
                        "deployment.bad_drone: the login {login} is taken by a drone account the kernel did not make; no deployment requested for {module}:{form}"
                    )));
                }
                return Ok(Ok(id));
            }
            // a deleted account keeps its login: the new one gets a suffix
            login = format!("{login}:{}", &Uuid::new_v4().simple().to_string()[..8]);
        }
        let mut attrs = Map::new();
        attrs.insert("login".into(), json!(login));
        attrs.insert("purpose".into(), json!("drone"));
        let mut kctx = kernel_ctx(tenant, root, is_op);
        let op_ = Op::Create {
            local: Some("d".into()),
            room: None,
            types: [("base:DroneAccount".to_string(), attrs)].into(),
            same_rooms_as: None,
            same_whole_as: None,
        };
        match self.execute(&mut kctx, &Order { ops: vec![op_], ..Default::default() }).await {
            Ok(res) => Ok(Ok(*res.created.get("d").ok_or_else(|| BaseError::internal("drone account not created"))?)),
            // another container created it at the same moment
            Err(e) => match self.account_by_login(tenant, &login).await {
                Ok(id) => Ok(Ok(id)),
                Err(_) => Err(e),
            },
        }
    }

    /// Give a deployment that is not running a new drone account (its own was deleted).
    async fn set_drone(&self, op: Uuid, op_root: Uuid, d: &Dep, drone: Uuid) -> Result<()> {
        let actor = Actor::Kernel;
        let mut w = self.op_begin(op, op_root, &actor).await?;
        lock_deployment(w.sess.client(), d.id).await?;
        let now = self.deployment_in(w.sess.client(), op, d.id).await?;
        if now.live() || now.drone == Some(drone) {
            return Ok(());
        }
        let mut v = Map::new();
        v.insert("drone".into(), json!(drone.to_string()));
        w.sess.apply(self, &mut w.ctx, &Op::Update { id: d.id.to_string(), types: [(DEPLOYMENT.to_string(), v)].into() }).await?;
        if d.tenant != op {
            other_line(
                w.sess.client(),
                d.tenant,
                Uuid::nil(),
                "kernel",
                "deployment.drone_renewed",
                &format!("{} {}:{} {drone}", d.id, d.module, d.form),
            )
            .await?;
        }
        self.op_end(w, &actor, "deployment.drone_renewed", &format!("{} {drone}", d.id)).await
    }

    /// An approved or running deployment of `tenant` (of the drone account `account`, if given).
    pub(crate) async fn active_deployment_of<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Option<Uuid>) -> Result<Option<Uuid>> {
        let Some(op) = c.query_opt("SELECT id FROM tenant WHERE operator", &[]).await.map_err(db)?.map(|r| r.get::<_, Uuid>(0)) else {
            return Ok(None);
        };
        let Some(t) = self.model.type_def(DEPLOYMENT) else { return Ok(None) };
        let tb = type_table(t);
        let acc = account.map(|a| a.to_string());
        Ok(c.query_opt(
            &format!(
                "SELECT x.object_id FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND x.\"tenant\"=$2 AND ($3::text IS NULL OR x.\"drone\"=$3) AND x.\"state\" IN ('approved','running') LIMIT 1"
            ),
            &[&op, &tenant.to_string(), &acc],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0)))
    }

    // ------------------------------------------------------------------ the controller

    /// Take or extend the lock on the controller's host for 5 minutes. `holder` names the
    /// controller (default: the token); another holder while the lock lasts is `host.locked`.
    pub async fn host_lock(&self, h: &HostCaller, holder: Option<&str>) -> Result<Value> {
        let holder = holder.map(str::trim).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| h.auth.token.to_string());
        if holder.len() > 200 {
            return Err(bad("host.bad_holder", "holder is at most 200 characters"));
        }
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        lock_host(&*tx, h.host).await?;
        check_controller(self, &*tx, h).await?;
        tx.execute("INSERT INTO host_state (host) VALUES ($1) ON CONFLICT (host) DO NOTHING", &[&h.host]).await.map_err(db)?;
        let row = tx.query_one("SELECT lock_holder, lock_until FROM host_state WHERE host=$1 FOR UPDATE", &[&h.host]).await.map_err(db)?;
        let (cur, until): (Option<String>, Option<DateTime<Utc>>) = (row.get(0), row.get(1));
        if let (Some(cur), Some(until)) = (cur, until)
            && cur != holder
            && until > Utc::now()
        {
            return Err(BaseError::conflict("host.locked", "another controller holds the lock of this host")
                .with("holder", cur)
                .with("until", until.to_rfc3339()));
        }
        let until = Utc::now() + Duration::seconds(LOCK_SECS);
        tx.execute("UPDATE host_state SET lock_holder=$2, lock_until=$3 WHERE host=$1", &[&h.host, &holder, &until]).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"host": h.host, "holder": holder, "until": until}))
    }

    /// The controller's long poll (`GET /v1/operator/hosts/me/events?after=&wait=`): answers as
    /// soon as the generation of the desired state is above `after` (`changed: true`), or after
    /// `wait` seconds (at most [`MAX_EVENTS_WAIT_SECS`]) with the current generation
    /// (`changed: false`). It holds no database connection while it waits. The generation is the
    /// instance's: a change for another host wakes it too, and the controller reads `desired`.
    pub async fn host_events(&self, h: &HostCaller, after: i64, wait_secs: u64) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait_secs.min(MAX_EVENTS_WAIT_SECS));
        loop {
            // registered before the read: a change committed right after it still wakes us
            let woken = GENERATION_CHANGED.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            let generation: i64 = {
                let c = self.client().await?;
                c.query_one("SELECT generation FROM host_generation WHERE id=1", &[]).await.map_err(db)?.get(0)
            };
            if generation > after {
                return Ok(json!({"host": h.host, "generation": generation, "changed": true}));
            }
            let now = tokio::time::Instant::now();
            // a stopping server answers at once: nothing new, poll again (elsewhere)
            if now >= deadline || self.is_stopping() {
                return Ok(json!({"host": h.host, "generation": generation, "changed": false}));
            }
            let step = (deadline - now).min(std::time::Duration::from_millis(EVENTS_POLL_MS));
            tokio::select! {
                _ = tokio::time::sleep(step) => {}
                _ = &mut woken => {}
                _ = self.stopping() => {}
            }
        }
    }

    /// The desired state of the controller's host (format 1): generation, the host, its
    /// deployments with what the bridge knows, the installs in work.
    pub async fn host_desired(&self, h: &HostCaller) -> Result<Value> {
        let c = self.client().await?;
        let generation: i64 = c.query_one("SELECT generation FROM host_generation WHERE id=1", &[]).await.map_err(db)?.get(0);
        let (_, row) = self.live_rows(&**c, h.tenant, HOST, "x.object_id=$2", &[&h.host]).await?.into_iter().next().ok_or_else(denied)?;
        let names = self.tenant_names().await?;
        let mut host = json!({"id": h.host, "restartWindow": window_value(row.get("restartWindow").and_then(Value::as_str))});
        if let Some(g) = row.get("confirmGeneration").and_then(Value::as_i64) {
            host["confirmGeneration"] = json!(g);
        }
        let mut deployments = vec![];
        for (id, v) in self.live_rows(&**c, h.tenant, DEPLOYMENT, "x.\"host\"=$2", &[&h.host.to_string()]).await? {
            let d = Dep::from_row(id, &v);
            // a deployment of a purged tenant has no container to name
            if !names.contains_key(&d.tenant) {
                continue;
            }
            let b = Self::bridge_of(&**c, d.id).await?;
            let due = Self::token_due(&**c, &d, &b).await?;
            let mut o = json!({
                "id": d.id,
                "tenant": names.get(&d.tenant).cloned().unwrap_or_default(),
                "state": d.state,
                "form": format!("{}:{}", d.module, d.form),
                "formTrusted": self.form_trusted_now(&d),
                "recoverAllowed": d.recover,
                "egress": self.effective_egress(&d),
                "config": {},
            });
            if let Some((t, _)) = b.last_ack {
                o["tokenId"] = json!(t);
            }
            if let Some(t) = due {
                o["tokenDue"] = json!(t);
            }
            if let Some(t) = d.host_change {
                o["hostChange"] = json!(t);
            }
            deployments.push(o);
        }
        let installs = self.installs_for_hosts(&**c, h.host, row.get("restartWindow").and_then(Value::as_str)).await?;
        Ok(json!({"format": DESIRED_FORMAT, "generation": generation, "host": host, "deployments": deployments, "installs": installs}))
    }

    /// Keep the controller's report of its host (at most 256 KiB, never secrets: a value that
    /// looks like a token of this kernel is refused, `report.secret`).
    pub async fn host_report(&self, h: &HostCaller, report: &Value) -> Result<Value> {
        let text = serde_json::to_string(report).unwrap_or_default();
        if text.len() > MAX_REPORT {
            return Err(bad("report.too_large", "a report is at most 256 KiB").with("limit", MAX_REPORT as i64));
        }
        if !report.is_object() {
            return Err(bad("report.bad_request", "a report is a JSON object"));
        }
        if looks_secret(report) {
            return Err(bad("report.secret", "the report holds a value that looks like a token; a report never holds secrets"));
        }
        if text.contains("\\u0000") {
            return Err(bad("report.bad_request", "a report holds no NUL characters"));
        }
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        lock_host(&*tx, h.host).await?;
        check_controller(self, &*tx, h).await?;
        // what changed against the previous report of the host: its trusted lists, the kind of
        // its runtime and its mode, each a line in the audit of the operator tenant
        let before: Option<Value> =
            tx.query_opt("SELECT report FROM host_state WHERE host=$1", &[&h.host]).await.map_err(db)?.and_then(|r| r.get(0));
        if let Some(before) = before.filter(Value::is_object) {
            let changes =
                [("host.trust_changed", trust_change(&before, report)), ("host.runtime_changed", runtime_change(&before, report))];
            if changes.iter().any(|(_, c)| c.is_some()) {
                crate::session::set_token(&*tx, Some(h.auth.token)).await?;
            }
            for (action, change) in changes {
                if let Some(what) = change {
                    other_line(&*tx, h.tenant, h.auth.account, &format!("host:{}", h.name), action, &format!("{} {what}", h.host)).await?;
                }
            }
        }
        let at: DateTime<Utc> = tx
            .query_one(
                "INSERT INTO host_state (host, report, reported_at) VALUES ($1,$2,now()) ON CONFLICT (host) DO UPDATE SET report=EXCLUDED.report, reported_at=EXCLUDED.reported_at RETURNING reported_at",
                &[&h.host, report],
            )
            .await
            .map_err(db)?
            .get(0);
        tx.commit().await.map_err(db)?;
        Ok(json!({"host": h.host, "reportedAt": at}))
    }

    // ------------------------------------------------------------------ the bridge

    /// Whether `reason` fits the state of the deployment the kernel keeps.
    async fn reason_fits<C: GenericClient>(c: &C, d: &Dep, b: &Bridge, reason: &str) -> Result<bool> {
        Ok(match reason {
            "start" => b.last_ack.is_none(),
            "due" => Self::token_due(c, d, b).await?.is_some(),
            "replace" => d.host_change.is_some_and(|hc| b.last_ack.is_none_or(|(_, at)| hc > at)),
            "recover" => d.recover,
            _ => false,
        })
    }

    /// The bridge: a new token for the drone of a deployment of the controller's host, in the
    /// deployment's tenant (see the module docs). Answers once with the token.
    pub async fn bridge_token(&self, h: &HostCaller, deployment: &str, reason: &str, note: Option<&str>) -> Result<Value> {
        if !REASONS.contains(&reason) {
            return Err(bad("bridge.bad_reason", "the reason is start, due, replace or recover").with("reason", reason.to_string()));
        }
        if note.is_some_and(|n| n.chars().count() > 200 || n.chars().any(char::is_control) || looks_secret(&json!(n))) {
            return Err(bad("bridge.bad_note", "a note is at most 200 characters"));
        }
        let d = self.deployment(h.tenant, deployment).await?;
        if d.host != Some(h.host) {
            return Err(deployment_not_found(deployment));
        }
        if !d.live() {
            return Err(BaseError::conflict("deployment.not_approved", "an operator has not approved this deployment")
                .with("state", d.state.clone()));
        }
        let Some(drone) = d.drone else {
            return Err(BaseError::conflict("deployment.no_drone", "the deployment has no drone account"));
        };
        // the drone's tenant first, then the operator tenant (write turns and clocks), as every
        // bridge step and operator route that acts in two tenants
        let _t1 = self.write_turn(d.tenant).await;
        let _t2 = if d.tenant != h.tenant { Some(self.write_turn(h.tenant).await) } else { None };
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        tx.batch_execute(&format!("SET LOCAL lock_timeout = '{}s'", crate::session::WRITE_WAIT_SECS)).await.map_err(db)?;
        lock_host(&*tx, h.host).await?;
        check_controller(self, &*tx, h).await?;
        lock_deployment(&*tx, d.id).await?;
        // read again under the lock: an operator may have stopped or moved it meanwhile
        let d = self.deployment_in(&*tx, h.tenant, d.id).await?;
        if d.host != Some(h.host) {
            return Err(deployment_not_found(deployment));
        }
        if !d.live() {
            return Err(BaseError::conflict("deployment.not_approved", "an operator has not approved this deployment")
                .with("state", d.state.clone()));
        }
        if d.drone != Some(drone) {
            return Err(BaseError::conflict("deployment.no_drone", "the drone account of the deployment changed"));
        }
        // the drone account's row locked as orders lock what they change: a deletion or
        // deactivation of the drone waits for this, or comes first
        tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&d.tenant, &drone]).await.map_err(db)?;
        if !self.account_active(&*tx, d.tenant, drone).await? {
            return Err(BaseError::conflict("deployment.no_drone", "the drone account of the deployment is deleted or deactivated"));
        }
        let b = Self::bridge_of(&*tx, d.id).await?;
        // the drone's tokens in its tenant, under a transaction of that tenant (numbered at its
        // first write: the drone's tenant first, as below)
        let mut cw = CredWrite::new(d.tenant, Uuid::nil());
        if !Self::reason_fits(&*tx, &d, &b, reason).await? {
            let why = match reason {
                "start" => "a token was acknowledged for this deployment already",
                "due" => "the drone's token is not due",
                "replace" => "no host change is booked after the last acknowledged token",
                _ => "an operator has not set recoverAllowed",
            };
            return Err(BaseError::conflict("bridge.reason_mismatch", "the reason does not fit the state of the deployment")
                .with("reason", reason.to_string())
                .with("why", why));
        }
        let replaces = match b.open {
            // a repeat after a lost answer names the reason it asked with
            Some((_, _, ref r)) if r != reason => {
                return Err(BaseError::conflict("bridge.reason_mismatch", "a provisional token for another reason is open")
                    .with("reason", reason.to_string())
                    .with("why", "repeat with the reason of the open provisional token")
                    .with("open", r.clone()));
            }
            Some((_, n, _)) if n >= MAX_REPLACEMENTS => {
                return Err(BaseError::new(ErrorKind::TooMany, "bridge.retry_limit", "the provisional token was replaced 5 times")
                    .with("limit", MAX_REPLACEMENTS as i64));
            }
            Some((open, n, _)) => {
                // a repeat after a lost answer: the provisional token is replaced, the cap untouched
                cw.revoke_tokens(&*tx, &self.model, &[open]).await?;
                tx.execute("UPDATE bridge_token SET ended_at=now() WHERE token=$1", &[&open]).await.map_err(db)?;
                n + 1
            }
            None => {
                let cap = tokens_per_day();
                if b.acked_today >= cap {
                    return Err(BaseError::new(
                        ErrorKind::TooMany,
                        "bridge.cap",
                        "the deployment had its acknowledged tokens for 24 hours",
                    )
                    .with("limit", cap));
                }
                // provisional tokens left to lapse count too, or a controller could keep a
                // fresh one at all times without ever acknowledging
                if b.issued_today >= cap * ISSUES_PER_CAP {
                    return Err(BaseError::new(ErrorKind::TooMany, "bridge.cap", "the deployment had its tokens for 24 hours")
                        .with("limit", cap * ISSUES_PER_CAP));
                }
                0
            }
        };
        let token = new_token();
        let provisional_until = Utc::now() + Duration::minutes(PROVISIONAL_MINUTES);
        let expires = Utc::now() + Duration::days(TOKEN_TTL_DAYS);
        let vals = cr::values([
            ("account", cr::id(drone)),
            ("kind", json!("bearer")),
            ("label", json!("bridge")),
            ("expiresAt", cr::ts(provisional_until)),
            ("provisional", json!(true)),
        ]);
        let id = cw.create(&*tx, &self.model, cr::TOKEN, &hash_token(&token), vals).await?;
        tx.execute(
            "INSERT INTO bridge_token (token, deployment, tenant_id, account, reason, expires_at, replaces) VALUES ($1,$2,$3,$4,$5,$6,$7)",
            &[&id, &d.id, &d.tenant, &drone, &reason, &expires, &replaces],
        )
        .await
        .map_err(db)?;
        let note = note.map(|n| format!(" {n}")).unwrap_or_default();
        two_sided(
            &*tx,
            (h.tenant, h.auth.account, &format!("host:{}", h.name), &format!("{} {reason}{note}", d.id)),
            (d.tenant, &format!("bridge:{}", h.name), &format!("{drone} {reason} {id}")),
            "bridge.issued",
        )
        .await?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"token": token, "tokenId": id, "expires": expires, "provisional": true, "provisionalUntil": provisional_until}))
    }

    /// A controller renews its own token: a new one for 90 days, provisional until its first use,
    /// which ends the token it was asked with. At most one a day per host (`host.renew_limit`).
    pub async fn host_token_renew(&self, h: &HostCaller) -> Result<Value> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        lock_host(&*tx, h.host).await?;
        check_controller(self, &*tx, h).await?;
        let n: i64 = tx
            .query_one("SELECT count(*) FROM host_renewal WHERE host=$1 AND issued_at > now() - interval '24 hours'", &[&h.host])
            .await
            .map_err(db)?
            .get(0);
        if n >= RENEWALS_PER_DAY {
            return Err(BaseError::new(
                ErrorKind::TooMany,
                "host.renew_limit",
                "the controller renewed its token within the last 24 hours",
            )
            .with("limit", RENEWALS_PER_DAY));
        }
        let token = new_token();
        let expires = Utc::now() + Duration::days(TOKEN_TTL_DAYS);
        let vals = cr::values([
            ("account", cr::id(h.auth.account)),
            ("kind", json!("bearer")),
            ("label", json!("host")),
            ("expiresAt", cr::ts(expires)),
            ("provisional", json!(true)),
        ]);
        let id = CredWrite::new(h.tenant, h.auth.account).create(&*tx, &self.model, cr::TOKEN, &hash_token(&token), vals).await?;
        tx.execute("INSERT INTO host_renewal (token, old, host) VALUES ($1,$2,$3)", &[&id, &h.auth.token, &h.host]).await.map_err(db)?;
        other_line(&*tx, h.tenant, h.auth.account, &format!("host:{}", h.name), "host.token_renewed", &format!("{} {id}", h.host)).await?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"token": token, "tokenId": id, "expires": expires, "provisional": true}))
    }

    /// Acknowledge a provisional token at its first use: a bridge token, or a controller's
    /// renewed token (its old token ends).
    pub(crate) async fn ack_provisional(&self, token: Uuid) -> Result<()> {
        let renewal = {
            let c = self.client().await?;
            c.query_opt("SELECT host FROM host_renewal WHERE token=$1", &[&token]).await.map_err(db)?.map(|r| r.get::<_, Uuid>(0))
        };
        let Some(host) = renewal else { return self.ack_bridge(token, None).await };
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        lock_host(&*tx, host).await?;
        let row = tx.query_opt("SELECT old FROM host_renewal WHERE token=$1 AND used_at IS NULL", &[&token]).await.map_err(db)?;
        let Some(row) = row else {
            return Err(BaseError::conflict("bridge.not_provisional", "the renewed token was acknowledged already"));
        };
        let old: Uuid = row.get(0);
        // a controller's tokens lie in the operator tenant
        let tenant: Uuid = tx.query_one("SELECT id FROM tenant WHERE operator", &[]).await.map_err(db)?.get(0);
        let mut cw = CredWrite::new(tenant, Uuid::nil());
        cw.lock(&*tx, &[old, token]).await?;
        cw.revoke_tokens(&*tx, &self.model, &[old]).await?;
        cw.set(&*tx, &self.model, cr::TOKEN, token, cr::values([("provisional", json!(false))])).await?;
        tx.execute("UPDATE host_renewal SET used_at=now() WHERE token=$1", &[&token]).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// Acknowledge a bridge token for a deployment of the controller's host.
    pub async fn bridge_ack(&self, h: &HostCaller, deployment: &str, token: &str) -> Result<Value> {
        let d = self.deployment(h.tenant, deployment).await?;
        if d.host != Some(h.host) {
            return Err(deployment_not_found(deployment));
        }
        let tid = Uuid::parse_str(token).map_err(|_| {
            BaseError::conflict(
                "bridge.not_provisional",
                "no provisional token of this deployment; tokenId is the id the bridge answered, never the token",
            )
        })?;
        self.ack_bridge(tid, Some((d.id, h))).await?;
        Ok(json!({"acknowledged": tid, "deployment": d.id}))
    }

    /// Acknowledge the provisional bridge token `token`: by the controller of the deployment's
    /// host (`by`), or by the drone's first sign-in with it (`None`). The drone's other tokens are
    /// revoked, the token keeps its full lifetime, the deployment becomes `running`, a
    /// `recoverAllowed` mark it was issued for falls.
    pub(crate) async fn ack_bridge(&self, token: Uuid, by: Option<(Uuid, &HostCaller)>) -> Result<()> {
        let (op, op_root) = self.op_tenant().await?;
        let row = {
            let c = self.client().await?;
            c.query_opt("SELECT deployment, tenant_id, account, reason, acked_at FROM bridge_token WHERE token=$1", &[&token])
                .await
                .map_err(db)?
        };
        let not_open =
            || BaseError::conflict("bridge.not_provisional", "no provisional token of this deployment").with("tokenId", token.to_string());
        let Some(row) = row else { return Err(not_open()) };
        let (dep, tenant, drone, reason): (Uuid, Uuid, Uuid, String) = (row.get(0), row.get(1), row.get(2), row.get(3));
        let acked: Option<DateTime<Utc>> = row.get(4);
        if by.is_some_and(|(d, _)| d != dep) {
            return Err(not_open());
        }
        // the controller acknowledging what the drone's sign-in acknowledged already (or a repeat
        // after a lost answer): done
        if by.is_some() && acked.is_some() {
            return Ok(());
        }
        let d = self.deployment(op, &dep.to_string()).await?;
        let host_name = match by {
            Some((_, h)) => h.name.clone(),
            None => match d.host {
                Some(hid) => self
                    .host_rows(op, Some(hid))
                    .await?
                    .first()
                    .and_then(|(_, v)| v.get("name").and_then(Value::as_str).map(String::from))
                    .unwrap_or_default(),
                None => String::new(),
            },
        };
        let actor = match by {
            Some((_, h)) => Actor::Host(h),
            None => Actor::Kernel,
        };
        let other_turn = if tenant != op { Some(self.write_turn(tenant).await) } else { None };
        let mut w = self.op_begin(op, op_root, &actor).await?;
        let res = async {
            if let Some((_, h)) = by {
                lock_host(w.sess.client(), h.host).await?;
                check_controller(self, w.sess.client(), h).await?;
            }
            lock_deployment(w.sess.client(), dep).await?;
            // read again under the lock: a stopped deployment is not started again, a deployment
            // moved to another host is not acknowledged by the old one
            let d = self.deployment_in(w.sess.client(), op, dep).await?;
            if !d.live() {
                return Err(BaseError::conflict("deployment.not_approved", "an operator has not approved this deployment").with("state", d.state.clone()));
            }
            if by.is_some_and(|(_, h)| d.host != Some(h.host)) || d.drone != Some(drone) {
                return Err(not_open());
            }
            let c = w.sess.client();
            let open = c
                .query_opt(
                    &format!("SELECT 1 FROM bridge_token b JOIN {TOKENS} t ON t.tenant_id=b.tenant_id AND t.id=b.token WHERE b.token=$1 AND b.acked_at IS NULL AND b.ended_at IS NULL AND t.revoked_at IS NULL AND t.expires_at > now()"),
                    &[&token],
                )
                .await
                .map_err(db)?
                .is_some();
            if !open {
                return Err(not_open());
            }
            let full: DateTime<Utc> = c
                .query_opt("UPDATE bridge_token SET acked_at=now() WHERE token=$1 AND acked_at IS NULL AND ended_at IS NULL RETURNING expires_at", &[&token])
                .await
                .map_err(db)?
                .ok_or_else(not_open)?
                .get(0);
            let mut v = Map::new();
            if d.state == "approved" {
                v.insert("state".into(), json!("running"));
            }
            if d.recover {
                v.insert("recoverAllowed".into(), json!(false));
            }
            if !v.is_empty() {
                w.sess.apply(self, &mut w.ctx, &Op::Update { id: dep.to_string(), types: [(DEPLOYMENT.to_string(), v)].into() }).await?;
            }
            // the drone's tokens: within this order when the drone is in the operator tenant,
            // else under a transaction of the drone's tenant
            let mut cw = if tenant == op { CredWrite::in_order(&mut w.sess, op, Uuid::nil()) } else { CredWrite::new(tenant, Uuid::nil()) };
            let c = w.sess.client();
            let others: Vec<Uuid> = c
                .query(&format!("SELECT t.id FROM {TOKENS} t WHERE t.tenant_id=$1 AND t.account=$2 AND t.id<>$3 AND t.revoked_at IS NULL"), &[&tenant, &drone, &token])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            cw.lock(c, &[others.as_slice(), &[token]].concat()).await?;
            // still open under the lock (a stop or move may have revoked it meanwhile)
            let still = c
                .query_opt(&format!("SELECT 1 FROM {TOKENS} t WHERE t.tenant_id=$1 AND t.id=$2 AND t.revoked_at IS NULL AND t.expires_at > now()"), &[&tenant, &token])
                .await
                .map_err(db)?
                .is_some();
            if !still {
                return Err(not_open());
            }
            cw.set(c, &self.model, cr::TOKEN, token, cr::values([("provisional", json!(false)), ("expiresAt", cr::ts(full))])).await?;
            cw.revoke_tokens(c, &self.model, &others).await?;
            let how = if by.is_some() { "ack" } else { "sign-in" };
            other_line(w.sess.client(), tenant, Uuid::nil(), &format!("bridge:{host_name}"), "bridge.acknowledged", &format!("{drone} {reason} {token} {how}")).await?;
            Ok::<_, BaseError>(())
        }
        .await;
        match res {
            Ok(()) => {
                self.op_end(w, &actor, "bridge.acknowledged", &format!("{dep} {reason} {token}")).await?;
                drop(other_turn);
                Ok(())
            }
            Err(e) => {
                w.sess.abort().await;
                Err(e)
            }
        }
    }
}

/// The lock every step on one deployment takes inside its transaction: bridge, acknowledgement and
/// the operator's changes of it wait for each other, in every container.
async fn lock_deployment<C: GenericClient>(c: &C, dep: Uuid) -> Result<()> {
    c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-bridge:' || ($1::uuid)::text, 0))", &[&dep]).await.map_err(db)?;
    Ok(())
}

/// The lock of a host: every step of its controller and the replacement of its account take it,
/// before the lock of a deployment.
pub(crate) async fn lock_host<C: GenericClient>(c: &C, host: Uuid) -> Result<()> {
    c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-host:' || ($1::uuid)::text, 0))", &[&host]).await.map_err(db)?;
    Ok(())
}

/// Under the host's lock: the controller's token is still valid and its account is still the
/// host's (a replacement of the account committed while the request waited ends it here).
pub(crate) async fn check_controller<C: GenericClient>(store: &Store, c: &C, h: &HostCaller) -> Result<()> {
    let valid = c
        .query_opt(&format!("SELECT 1 FROM {TOKENS} t WHERE tenant_id=$1 AND id=$2 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now())"), &[&h.tenant, &h.auth.token])
        .await
        .map_err(db)?
        .is_some();
    if !valid {
        return Err(BaseError::new(ErrorKind::Unauthenticated, "auth.revoked_token", "the token was revoked"));
    }
    let host = store.live_rows(c, h.tenant, HOST, "x.object_id=$2", &[&h.host]).await?.into_iter().next();
    if host.and_then(|(_, v)| uuid_of(&v, "account")) != Some(h.auth.account) {
        return Err(denied());
    }
    Ok(())
}

/// End the open provisional token of a deployment (stopped, or moved to another host).
async fn end_open_bridge<C: GenericClient>(c: &C, m: &Model, cw: &mut CredWrite, dep: Uuid) -> Result<()> {
    let open: Vec<Uuid> = c
        .query("SELECT token FROM bridge_token WHERE deployment=$1 AND acked_at IS NULL AND ended_at IS NULL", &[&dep])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect();
    cw.revoke_tokens(c, m, &open).await?;
    c.execute("UPDATE bridge_token SET ended_at=now() WHERE deployment=$1 AND acked_at IS NULL AND ended_at IS NULL", &[&dep])
        .await
        .map_err(db)?;
    Ok(())
}

/// Raise the generation of the desired state.
pub(crate) async fn bump_generation<C: GenericClient>(c: &C) -> Result<()> {
    c.execute("UPDATE host_generation SET generation = generation + 1 WHERE id=1", &[]).await.map_err(db)?;
    Ok(())
}

/// One audit line in `tenant` in a transaction of its own number, inside the open database
/// transaction `c` (numbered at once: the tenant's clock stays locked until the commit).
pub(crate) async fn other_line<C: GenericClient>(
    c: &C,
    tenant: Uuid,
    identity: Uuid,
    tool: &str,
    action: &str,
    target: &str,
) -> Result<()> {
    let txn: i64 = c.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0);
    c.execute(
        "INSERT INTO txn (tenant_id, id, account, module, function, tool) VALUES ($1,$2,$3,NULL,'operator',$4)",
        &[&tenant, &txn, &identity, &tool],
    )
    .await
    .map_err(db)?;
    audit_line(c, tenant, txn, 0, None, Some("operator"), identity, action, Some(target)).await?;
    commit_seq(c, tenant, txn).await?;
    Ok(())
}

/// The audit lines of a bridge step on both sides, in one transaction: in the operator tenant
/// (the controller's account; deployment and reason) and in the drone's tenant (`bridge:<host>`;
/// drone account, reason, token id), each with the commit number of its tenant.
async fn two_sided<C: GenericClient>(c: &C, op: (Uuid, Uuid, &str, &str), drone: (Uuid, &str, &str), action: &str) -> Result<()> {
    // the drone's tenant first, then the operator tenant: two bridge steps never wait on each
    // other crosswise
    other_line(c, drone.0, Uuid::nil(), drone.1, action, drone.2).await?;
    other_line(c, op.0, op.1, op.2, action, op.3).await
}

/// Characters of the description of a change in a report the audit line keeps.
const MAX_CHANGE_CHARS: usize = 1000;

/// The trusted lists of a report as far as their change is audited: per list name its address,
/// registry prefixes, root fingerprint and package keys (not its version, expiry or state, which
/// change with every update of the list).
fn trust_of(r: &Value) -> std::collections::BTreeMap<String, Value> {
    let sorted = |v: Option<&Value>| {
        let mut a: Vec<String> = v
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect())
            .unwrap_or_default();
        a.sort();
        a
    };
    r.pointer("/host/lists")
        .and_then(Value::as_array)
        .map(|lists| {
            lists
                .iter()
                .map(|l| {
                    let name = l.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    (name, json!({"url": l.get("url"), "registries": sorted(l.get("registries")), "rootSha256": l.get("rootSha256"), "moduleKeys": sorted(l.get("moduleKeys"))}))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What changed in the trusted lists between two reports (`added`, `removed`, `changed` with the
/// list names), or `None`.
fn trust_change(before: &Value, now: &Value) -> Option<String> {
    let (a, b) = (trust_of(before), trust_of(now));
    if a == b {
        return None;
    }
    let names = |it: Vec<&String>| it.into_iter().map(String::as_str).collect::<Vec<_>>().join(",");
    let added = names(b.keys().filter(|k| !a.contains_key(*k)).collect());
    let removed = names(a.keys().filter(|k| !b.contains_key(*k)).collect());
    let changed = names(b.iter().filter(|(k, v)| a.get(*k).is_some_and(|w| w != *v)).map(|(k, _)| k).collect());
    let mut parts = vec![];
    for (label, list) in [("added", added), ("removed", removed), ("changed", changed)] {
        if !list.is_empty() {
            parts.push(format!("{label}={list}"));
        }
    }
    Some(parts.join(" ").chars().take(MAX_CHANGE_CHARS).collect())
}

/// What changed in the kind of runtime and the mode of a host between two reports
/// (`runtime=podman->docker`, `mode=…`, `development=…`), or `None`.
fn runtime_change(before: &Value, now: &Value) -> Option<String> {
    let show = |v: Option<&Value>| match v {
        None | Some(Value::Null) => "-".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(x) => x.to_string(),
    };
    let parts: Vec<String> = [("runtime", "/host/runtime/kind"), ("mode", "/host/mode"), ("development", "/host/development")]
        .iter()
        .filter_map(|(label, ptr)| {
            let (a, b) = (before.pointer(ptr), now.pointer(ptr));
            (a != b).then(|| format!("{label}={}->{}", show(a), show(b)))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" ").chars().take(MAX_CHANGE_CHARS).collect())
}

/// Whether a report holds a value that looks like a token of this kernel.
fn looks_secret(v: &Value) -> bool {
    match v {
        Value::String(s) => s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| w.starts_with("bt_") && w.len() >= 40),
        Value::Array(a) => a.iter().any(looks_secret),
        Value::Object(o) => o.values().any(looks_secret),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows() {
        assert!(window_ok("always"));
        assert!(window_ok("22:00-04:00"));
        assert!(!window_ok("22:00-22:00"));
        assert!(!window_ok("24:00-01:00"));
        assert!(!window_ok("2:00-04:00"));
        let at = |h: u32, m: u32| chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 8, h, m, 0).unwrap();
        assert!(in_window(Some("22:00-04:00"), at(23, 0)));
        assert!(in_window(Some("22:00-04:00"), at(3, 59)));
        assert!(!in_window(Some("22:00-04:00"), at(4, 0)));
        assert!(in_window(Some("01:00-02:00"), at(1, 30)));
        assert!(!in_window(None, at(1, 30)));
        assert!(in_window(Some("always"), at(12, 0)));
    }

    #[test]
    fn changes_between_reports() {
        let r = |lists: Value, kind: &str, mode: &str| json!({"host": {"mode": mode, "runtime": {"kind": kind, "version": "5"}, "lists": lists}});
        let org = json!({"name": "org", "url": "u", "registries": ["b", "a"], "rootSha256": "r1", "moduleKeys": ["k"], "version": 1, "state": "fresh"});
        let a = r(json!([org.clone()]), "podman", "backend");
        // a new version of the same list, a new runtime version: nothing to audit
        let mut same = a.clone();
        same["host"]["lists"][0]["version"] = json!(2);
        same["host"]["lists"][0]["registries"] = json!(["a", "b"]);
        same["host"]["runtime"]["version"] = json!("6");
        assert_eq!(trust_change(&a, &same), None);
        assert_eq!(runtime_change(&a, &same), None);
        let own = json!({"name": "own", "url": "v", "registries": ["acme-"], "rootSha256": "r2", "moduleKeys": []});
        let mut b = r(json!([org, own]), "docker", "single");
        b["host"]["lists"][0]["rootSha256"] = json!("r9");
        assert_eq!(trust_change(&a, &b).as_deref(), Some("added=own changed=org"));
        assert_eq!(runtime_change(&a, &b).as_deref(), Some("runtime=podman->docker mode=backend->single"));
        assert_eq!(trust_change(&b, &r(json!([]), "docker", "single")).as_deref(), Some("removed=org,own"));
    }

    #[test]
    fn secrets_in_reports() {
        assert!(looks_secret(&json!({"a": [{"b": format!("token bt_{}", "a".repeat(64))}]})));
        assert!(!looks_secret(&json!({"a": "bt_short", "n": 3})));
    }
}

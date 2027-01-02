//! Per-request context: who is `me` (carriers, rights) and the tenant's root room.

use crate::Store;
use crate::schema::ref_table;
use i3cm_core::catalog::{Art, Sign};
use i3cm_core::rights::{EffRight, Subject};
use i3cm_core::{BaseError, Result};
use std::collections::{BTreeSet, HashMap};
use tokio_postgres::GenericClient;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Ctx {
    pub tenant: Uuid,
    pub subject: Subject,
    /// The tenant's root room.
    pub root: Uuid,
    /// Installed modules not active in this tenant: their types are invisible.
    pub inactive: std::collections::BTreeSet<String>,
    /// Development tenant (studio): set at creation, allowed by the operator.
    pub development: bool,
    /// The operator tenant of the instance (`base:operator` is assigned only here).
    pub operator: bool,
    /// The tenant's time zone (IANA name such as `Europe/Berlin`), if set; `today()` is the
    /// calendar day there (see [`crate::Store::zone_of`]).
    pub time_zone: Option<String>,
    /// The tenant's text search configurations (its own list or the server's default), as loaded
    /// with the context; `None`: not loaded, looked up when needed.
    pub search_configs: Option<Vec<String>>,
    /// The tenant had hidden objects when the context was loaded (or an order of it hid one): only
    /// then do reads ask whether an object is hidden. The kernel's own contexts leave it off.
    pub hides: bool,
    /// Lists, searches and counts take in the hidden objects the caller may see (`hidden=true`);
    /// otherwise they leave out every hidden object. Reads by id are not affected.
    pub show_hidden: bool,
    /// A carrier reached with `impersonate` lists hidden objects only of the types the calling
    /// identity may hide (`Some`); `None`: no limit beyond the carrier's own rights.
    pub hide_limit: Option<Vec<String>>,
    /// What the current order brings beyond its operations: locks it holds, expected versions,
    /// its idempotency key.
    pub order: OrderCtx,
    /// The account made this request itself (a request over the API with its own token or
    /// device), not module code acting on its own (schedules, generators, carriers): only then
    /// may module code read the person's settings.
    pub requested: bool,
    /// The request rests on a browser session: the device cookie, or a token made through it.
    /// Page code of a module could send it, so it never counts as the person asking where a
    /// module makes or hands out an agent account for them.
    pub session: bool,
    /// The request came with a personal tool's token: module code hands out no redemption code
    /// for it (`token.tool_cannot_issue`), as the token itself issues no token or invitation.
    pub personal_tool: bool,
    /// The order is made by an agent a person invited (a delegated account), also where module
    /// code acts for it as a carrier (`impersonate` carries it over): such an order never creates
    /// assignments, memberships or tokens, and its audit names the person (`onBehalfOf`).
    pub delegated: Option<Delegated>,
    /// Set only by the pane routes (`GET /v1/agents/{a}/pane`, `POST …/pane/keys`): the module and
    /// operation they resolved. The operations a module names in its `pane` declaration run only
    /// with it (`operation.pane_only` otherwise).
    pub pane_op: Option<(String, String)>,
    /// The module whose code reads with this context (its handle; set by the module runtime):
    /// a bare reference end name that several types of an object declare means the end of the
    /// module's own types ([`i3cm_core::Model::read_end`]), as do bare names in its queries.
    /// `None` for requests over HTTP, where such a name is ambiguous.
    pub module_code: Option<String>,
    /// The token the request came with (its id), if any: every transaction the order writes
    /// names it and its label (`txn.token_id`, `txn.token_label`). `None` for the kernel's own
    /// work (schedules, the command line, module syncs).
    pub token: Option<Uuid>,
}

/// An agent account a person invited through the invitation dialog: its sponsor and its mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegated {
    pub agent: Uuid,
    /// The person who invited the agent.
    pub person: Uuid,
    /// Invited in the mode `read`: it runs only data sources (and its assignments give only `read`).
    pub read_only: bool,
}

/// Profiles a delegated account never acts with, whoever assigned them and however they came
/// about (besides every guardian profile and every profile that carries `grant`): administration.
pub const AGENT_EXCLUDED_PROFILES: [&str; 5] =
    ["base:admin", "base:operator", "base:installer", crate::agents::AGENT_INVITER, "base:backupReader"];

/// The profile named by the right a module's carrier holds on its own: `protect` on the module's
/// own rooms (no profile of a package; the kernel adds it when it loads the carrier's rights).
pub const MODULE_ROOMS_PROFILE: &str = "base:moduleRooms";

/// A right of a profile at the room an assignment lies in (`Some`), or at the right's fixed room
/// (`None`, `profileRooms`; a right without one gives nothing then).
fn placed(mut e: EffRight, at: Option<Uuid>) -> Option<EffRight> {
    match at {
        Some(room) => e.room = room,
        None if e.room.is_nil() => return None,
        None => {}
    }
    Some(e)
}

/// Per-order settings carried in the context (empty outside an order).
#[derive(Debug, Clone, Default)]
pub struct OrderCtx {
    /// Ids of locks the caller holds and presents with this order.
    pub locks: Vec<String>,
    /// Release the presented locks when the order commits.
    pub release: bool,
    /// Expected version per object: the order is refused with `version.changed` if an object
    /// it writes has another version.
    pub expect: std::collections::BTreeMap<Uuid, i64>,
    /// Idempotency key: the answer is recorded in the same transaction as the order.
    pub idem: Option<String>,
    /// Who presented the locks (a carrier's handle writes with the locks of the order's caller).
    pub holder: Option<Uuid>,
    /// The writer is module code acting as one of its carriers (an operation that impersonates
    /// it, a schedule, a generator running the module's operation, a placement rule). Only such a
    /// writer, or the kernel, sets the room ends of the module's placement rules and assurances;
    /// a token of the carrier's account alone does not.
    pub as_module: bool,
    /// The module whose code makes this order (an operation, a hook, a schedule, also inside a
    /// plain request's order, also as itself without a carrier): an assignment it creates carries
    /// `origin` `module:<m>`.
    pub module: Option<String>,
    /// The person whose own request started the operation of [`Self::module`] that writes this
    /// order: set by the module runtime for each `order` of module code from the requester of
    /// its frame, which only the operation a request started and calls into the same module
    /// carry (never hooks, schedules, generators, view providers, calls from another module, an
    /// agent a person invited, or a request that rests on a browser session). A carrier of that
    /// module assigns one of its own profiles to another module's agent account only when this
    /// is the agent's sponsor.
    pub requester: Option<Uuid>,
    /// The person whose own request started the operation of [`Self::module`] that writes this
    /// order, browser sessions included: set like [`Self::requester`] from the requester of the
    /// frame (so never for hooks, schedules, generators, view providers, calls from another
    /// module or an agent a person invited), but also where the request rests on a browser
    /// session, since seating the person who asked creates no credential. A carrier of that
    /// module seats and unseats this account without a read right on it (feature
    /// `seat-requester`).
    pub asker: Option<Uuid>,
    /// Uploads a module carrier may assign for the caller of the running operation: the
    /// caller's account and the handles that came in the operation's parameters unchanged.
    pub uploads_of: Option<UploadsOf>,
    /// The WOPI lock (lease id) a save of an online office presents: content writes and the
    /// object's lock with `scope = content` let it through.
    pub wopi: Option<String>,
    /// Taking an office's autosave buffer as the version: (object, lease id, SHA-256). Under the
    /// object's row lock the order removes exactly this buffer row with the content write and
    /// refuses (`wopi.buffer_gone`) when it is no longer there (a save or another autosave came
    /// first).
    pub wopi_adopt: Option<(Uuid, String, String)>,
    /// The explicit transaction this request belongs to: its writes are pending.
    pub transaction: Option<Uuid>,
    /// The objects the order's `delete` operations named: a blocker names them as its target
    /// although the caller may not read them (the caller gave their ids).
    pub named_deletes: std::collections::BTreeSet<Uuid>,
    /// Module code reads the ends of an object this order deleted: (object, the version before
    /// the delete). Its types are taken from that version, its links as they are now (see
    /// [`crate::Store::deleted_in_order`]).
    pub read_deleted: Option<(Uuid, i64)>,
    /// The request is the end of [`Self::transaction`] (`endTransaction`).
    pub tx_end: bool,
    /// The end is a dry run: everything runs and is checked, then rolled back; the transaction
    /// stays open.
    pub tx_dry: bool,
    /// Set once the request entered [`Self::transaction`] as its owner (the transaction row was
    /// found, locked and its owner checked): only then may an error abort the transaction.
    pub tx_entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// What the order confirms in advance (`confirm`, or `I3cm-Confirm` on a shortcut).
    pub confirm: std::collections::BTreeSet<String>,
}

impl OrderCtx {
    /// The lock of the order's transaction (empty without one): the order writes past it,
    /// whoever presents the other locks (a drone's lock on a work item, see `transactions`).
    pub fn tx_lease(&self) -> String {
        self.transaction.map(crate::transactions::lease_id).unwrap_or_default()
    }
}

/// Uploads of another account a handle may assign: the caller of a module operation whose
/// carrier writes, limited to the handles passed to the operation.
#[derive(Debug, Clone)]
pub struct UploadsOf {
    pub owner: Uuid,
    pub handles: std::sync::Arc<std::collections::BTreeSet<String>>,
}

impl Ctx {
    /// The accounts whose upload `id` this context may assign: its own, and the caller of the
    /// running operation when a carrier writes with a handle passed in.
    pub fn upload_owners(&self, id: &str) -> Vec<Uuid> {
        let mut out = vec![self.me()];
        if let Some(u) = &self.order.uploads_of
            && u.owner != self.me()
            && u.handles.contains(id)
        {
            out.push(u.owner);
        }
        out
    }

    pub fn me(&self) -> Uuid {
        self.subject.account
    }
}

/// Seconds a side request waits for a row lock before it gives up with `order.retry` (see
/// [`side_request`]).
pub const SIDE_LOCK_TIMEOUT_SECS: u64 = 5;

tokio::task_local! {
    /// Set while a side request runs (see [`side_request`]), with the deadline of the module code
    /// that started it.
    static SIDE: Option<std::time::Instant>;
}

/// Run `f` as a side request: a database transaction that module code starts beside the order it
/// runs in (explicit transactions, `fail`). The order waits while the side request runs, so a
/// row the order holds would never come free: every transaction the side request begins waits at
/// most [`SIDE_LOCK_TIMEOUT_SECS`] for a row lock and then fails with `order.retry`. With `until`
/// (the deadline of the module code that started it) every statement of those transactions also
/// ends then (cancelled, `module.timeout` inside module code), as the statements of the order
/// itself do (`Session::limit_statements`).
pub async fn side_request<F: std::future::Future>(until: Option<std::time::Instant>, f: F) -> F::Output {
    let _ = SIDE_SEEN.try_with(|s| s.store(true, std::sync::atomic::Ordering::SeqCst));
    SIDE.scope(until, f).await
}

tokio::task_local! {
    /// Set while the end of an explicit transaction runs: marked once module code starts a side
    /// request inside it (see [`watch_side_requests`]).
    static SIDE_SEEN: std::sync::Arc<std::sync::atomic::AtomicBool>;
}

/// Run `f` and note in `seen` whether a side request ran inside it: a side request commits on a
/// connection of its own, so what it did stays even when `f` rolls back.
pub(crate) async fn watch_side_requests<F: std::future::Future>(seen: std::sync::Arc<std::sync::atomic::AtomicBool>, f: F) -> F::Output {
    SIDE_SEEN.scope(seen, f).await
}

/// Whether a side request runs in this task.
pub(crate) fn in_side_request() -> bool {
    SIDE.try_with(|_| ()).is_ok()
}

/// The milliseconds left until the deadline of the module code that started the side request
/// running in this task (at least 1; `None`: no side request, or one without a deadline).
pub(crate) fn side_statement_ms() -> Option<u64> {
    SIDE.try_with(|u| *u).ok().flatten().map(|u| (u.saturating_duration_since(std::time::Instant::now()).as_millis() as u64).max(1))
}

/// The statement setting `statement_timeout` for the rest of the transaction to `ms`, never
/// looser than what the database or role sets (in ms, 0: none).
pub(crate) fn statement_bound_sql(ms: u64) -> String {
    let ms = ms.max(1);
    format!(
        "SELECT set_config('statement_timeout', (CASE WHEN s.setting::bigint = 0 OR s.setting::bigint > {ms} THEN {ms} ELSE s.setting::bigint END)::text, true) \
         FROM pg_settings s WHERE s.name = 'statement_timeout'"
    )
}

/// How a transaction begins: in a side request with its lock timeout and the deadline of the
/// module code that started it as the bound of each statement.
pub(crate) fn begin_sql() -> String {
    if !in_side_request() {
        return "BEGIN".into();
    }
    match side_statement_ms() {
        Some(ms) => format!("BEGIN; SET LOCAL lock_timeout = '5s'; {}", statement_bound_sql(ms)),
        None => "BEGIN; SET LOCAL lock_timeout = '5s'".into(),
    }
}

/// The lock timeout after a wait with a timeout of its own (the tenant clock): none, or that of a
/// side request.
pub(crate) fn lock_timeout_sql() -> &'static str {
    if in_side_request() { "SET LOCAL lock_timeout = '5s'" } else { "SET LOCAL lock_timeout = 0" }
}

pub(crate) fn db(e: tokio_postgres::Error) -> BaseError {
    if let Some(dbe) = e.as_db_error() {
        // another writer holds an object this order needs (lock timeout) or both wait for each
        // other (deadlock): nothing was written, the order can simply be repeated
        if dbe.code().code() == "40P01" || dbe.code().code() == "55P03" {
            return BaseError::conflict("order.retry", "another order is changing the same objects")
                .hint("repeat the order (with the same Idempotency-Key)");
        }
        // a second live configuration of a module in the tenant (the index of `catalog_ddl`)
        if dbe.code().code() == "23505" && dbe.constraint().is_some_and(|c| c.starts_with(crate::schema::CONFIG_INDEX_PREFIX)) {
            return BaseError::conflict("config.exists", "the module's configuration exists already in this tenant")
                .hint("update the existing configuration object (GET /v1/modules/{module}/config)");
        }
        // a pending unique value of another open transaction (`schema::reserve_ddl`): refuses
        // only this request
        if dbe.code().code() == "I3R01" {
            return BaseError::conflict("value.reserved", "another open transaction holds this value")
                .with("attribute", dbe.hint().unwrap_or("").to_string())
                .with("until", dbe.detail().unwrap_or("").to_string());
        }
        // a write inside an explicit transaction that cannot be held back (`i3cm_tx_row`)
        if dbe.code().code() == "I3T01" {
            return BaseError::invalid("tx.unsupported", "this change cannot be made inside a transaction")
                .with("detail", dbe.message().trim_start_matches("tx.unsupported: ").to_string());
        }
        // a statement module code caused ran past the deadline of that code
        // (`Session::limit_statements`); elsewhere a cancel stays what it is
        if dbe.code().code() == "57014" && in_module_frame() {
            return BaseError::invalid("module.timeout", "a statement of module code ran past its deadline").with("sqlstate", "57014");
        }
        // an earlier statement of the transaction failed and the database aborted it (module code
        // caught that error and went on): nothing more runs in it, and nothing of it is kept
        if dbe.code().code() == "25P02" {
            return BaseError::invalid("order.aborted", "an earlier statement of the order failed; the database aborted its transaction")
                .with("sqlstate", "25P02");
        }
        if dbe.code().code() == "23505" {
            return BaseError::conflict("value.not_unique", "value must be unique")
                .with("constraint", dbe.constraint().unwrap_or("").to_string());
        }
        // the SQLSTATE tells a fault of the database or connection from one of the statement
        return BaseError::internal(format!("database: {}", dbe.message())).with("sqlstate", dbe.code().code());
    }
    // no answer of the database: the connection failed or was closed
    BaseError::internal(format!("database: {e}")).with("fault", "connection")
}

tokio::task_local! {
    /// Set while module code runs in this task (its host calls included): a cancelled statement
    /// there is the module's `module.timeout`.
    pub static MODULE_FRAME: bool;
}

/// Whether module code runs in this task ([`MODULE_FRAME`]).
pub fn in_module_frame() -> bool {
    MODULE_FRAME.try_with(|b| *b).unwrap_or(false)
}

impl Store {
    pub(crate) async fn load_ctx<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<Ctx> {
        let m = &self.model;
        let member =
            ref_table(m.ref_def("base:GroupMembership.member").ok_or_else(|| BaseError::internal("catalog lacks base:GroupMembership"))?);
        let group = ref_table(m.ref_def("base:GroupMembership.group").unwrap());
        let sql = format!(
            "WITH RECURSIVE c(id) AS (SELECT $2::uuid UNION \
             SELECT g.b_id FROM c JOIN {member} mm ON mm.tenant_id=$1 AND mm.b_id=c.id AND mm.valid_to IS NULL \
             JOIN {group} g ON g.tenant_id=$1 AND g.a_id=mm.a_id AND g.valid_to IS NULL \
             JOIN object_state s ON s.tenant_id=$1 AND s.object_id=mm.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL) \
             SELECT id FROM c"
        );
        let delegated = self.delegation_of(c, tenant, account).await?;
        // an agent account a module made: never grants, and never acts with a profile that moves
        // or grants (see `crate::module_agents`)
        let module_agent = delegated.is_none() && self.agent_origin(c, tenant, account).await?.is_some();
        // a delegated account is never a member of a group: only its own assignments count
        let carriers: Vec<Uuid> = if delegated.is_some() {
            vec![account]
        } else {
            c.query(&sql, &[&tenant, &account]).await.map_err(db)?.iter().map(|r| r.get(0)).collect()
        };

        // profiles assigned to any carrier (with the room the assignment lies in), expanded with
        // includes: one index lookup in the rows derived from the assignment objects
        let rows = c
            .query(
                "SELECT holder, profile, room_id, profile_rooms, read_only FROM room_grant WHERE tenant_id=$1 AND holder = ANY($2)",
                &[&tenant, &carriers],
            )
            .await
            .map_err(db)?;
        let includes: Vec<(String, String)> = c
            .query("SELECT profile, includes FROM profile_include WHERE tenant_id=$1", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let mut profile_rights: HashMap<String, Vec<EffRight>> = HashMap::new();
        // profiles that carry `grant` (a plus right): a delegated account never acts with them
        let mut grants: BTreeSet<String> = BTreeSet::new();
        // profiles that move, grant or block (a plus right with `place`, `remove` or `grant`, or
        // any block): an agent account of a module never acts with them
        let mut moves: BTreeSet<String> = BTreeSet::new();
        let mut guardians = BTreeSet::new();
        for r in c.query("SELECT name, guardian FROM profile WHERE tenant_id=$1", &[&tenant]).await.map_err(db)? {
            if r.get::<_, bool>(1) {
                guardians.insert(r.get::<_, String>(0));
            }
        }
        // a profile with a condition or a minus right (rows of an older package, until the module's
        // 0.12 version is synced) gives nothing at all: dropping only those rows would leave its
        // plus rights without the restrictions that came with them
        let unsupported: BTreeSet<String> = c
            .query("SELECT DISTINCT profile FROM profile_right WHERE tenant_id=$1 AND (cond IS NOT NULL OR sign = '-')", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for r in c.query("SELECT profile, sign, arts, types, room_id FROM profile_right WHERE tenant_id=$1 AND cond IS NULL AND sign <> '-' ORDER BY profile, idx", &[&tenant]).await.map_err(db)? {
            if unsupported.contains(&r.get::<_, String>(0)) {
                continue;
            }
            let profile: String = r.get(0);
            let sign = match r.get::<_, String>(1).as_str() {
                "+" => Sign::Plus,
                _ => Sign::Block,
            };
            // a right without a fixed room acts only at the room of an assignment (marked with the
            // nil room here; such rights are left out under `profileRooms`)
            let fixed: Option<Uuid> = r.get(4);
            // `*` names every art: expanded here, so the arts a drone never holds can be taken out
            let arts: Vec<Art> = Art::expand(&r.get::<_, Vec<String>>(2).iter().filter_map(|a| Art::parse(a)).collect::<Vec<_>>());
            // a right on a type applies to that type's part of every object carrying it, also
            // of objects of a subtype (their supertype part); never to the subtype's own part
            let mut types: Vec<String> = r.get(3);
            // the person's own profile covers the settings of every module: base:PersonSettings
            // and each subtype the catalog holds
            if profile == i3cm_core::catalog::SELF_PROFILE {
                types = types.iter().flat_map(|t| m.subtypes_closure(t)).collect::<BTreeSet<_>>().into_iter().collect();
            }
            if sign == Sign::Plus && arts.contains(&Art::Grant) {
                grants.insert(profile.clone());
            }
            if sign == Sign::Block || (sign == Sign::Plus && arts.iter().any(|a| matches!(a, Art::Grant | Art::Place | Art::Remove))) {
                moves.insert(profile.clone());
            }
            profile_rights.entry(profile.clone()).or_default().push(EffRight { sign, arts, types, room: fixed.unwrap_or_default(), profile });
        }
        // profiles of modules installed but not loaded give nothing, not even what they include
        // (rows of an earlier version stay in the database)
        let loaded: BTreeSet<&str> = self.model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
        let not_loaded: BTreeSet<&str> = self.model.not_loaded.iter().map(|n| n.name.as_str()).filter(|n| !loaded.contains(n)).collect();
        let off = |p: &str| not_loaded.contains(i3cm_core::Model::module_of(p));
        let expand = |profile: &str| -> BTreeSet<String> {
            if off(profile) {
                return BTreeSet::new();
            }
            let mut set: BTreeSet<String> = [profile.to_string()].into();
            loop {
                let more: Vec<String> =
                    includes.iter().filter(|(r, i)| set.contains(r) && !off(r) && !set.contains(i)).map(|(_, i)| i.clone()).collect();
                if more.is_empty() {
                    return set;
                }
                set.extend(more);
            }
        };
        // a module's carrier never acts as a guardian (assignments of an earlier version stay),
        // neither through its own assignments nor through a group it is a member of
        let module_carriers: BTreeSet<Uuid> = c
            .query("SELECT account FROM module_carrier WHERE tenant_id=$1 AND account = ANY($2)", &[&tenant, &carriers])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let acting_as_module = module_carriers.contains(&account);
        let root: Uuid = c
            .query_opt("SELECT root_room FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .and_then(|r| r.get::<_, Option<Uuid>>(0))
            .unwrap_or_default();
        let mut subject = Subject { account, carriers: carriers.clone(), root, ..Default::default() };
        // what a delegated account never acts with: administration, the guardian role, granting
        let excluded = |p: &str| AGENT_EXCLUDED_PROFILES.contains(&p) || guardians.contains(p) || grants.contains(p);
        for r in rows {
            let carrier: Uuid = r.get(0);
            let profile: String = r.get(1);
            // an assignment lies in the room it acts at; with `profileRooms` (only in the root)
            // each right acts at its fixed room
            let lies: Uuid = r.get(2);
            let at: Option<Uuid> = if r.get::<_, bool>(3) { None } else { Some(lies) };
            let read_only: bool = r.get(4);
            // a delegated account: an assignment whose profile is, or includes, one it never acts
            // with gives nothing at all (also when the profile gained `grant` after the copy)
            if delegated.is_some() && expand(&profile).iter().any(|x| excluded(x)) {
                continue;
            }
            // an agent account of a module: the same, and also a profile that moves objects or
            // blocks (also through a group): the whole profile gives nothing
            if module_agent && expand(&profile).iter().any(|x| excluded(x) || moves.contains(x)) {
                continue;
            }
            if !off(&profile) && !subject.assigned_rooms.contains(&lies) {
                subject.assigned_rooms.push(lies);
            }
            // the kernel assigns the person's own profile at the person's own room only
            if profile == i3cm_core::catalog::SELF_PROFILE && carrier == account {
                subject.personal = lies;
            }
            for x in expand(&profile) {
                if off(&x) {
                    continue;
                }
                if !unsupported.contains(&x) {
                    subject.profiles.insert(x.clone());
                }
                // the guardian role acts only from the root
                if guardians.contains(&x) && lies == root && !read_only && !acting_as_module && !module_carriers.contains(&carrier) {
                    subject.guardian = true;
                }
                if let Some(rs) = profile_rights.get(&x) {
                    let mine = subject.rights.entry(carrier).or_default();
                    // an assignment at a room gives every right of the profile there; without a
                    // room each right acts at the fixed room the profile names
                    mine.extend(rs.iter().cloned().filter_map(|e| {
                        let mut e = placed(e, at)?;
                        // the mask `read`: of the plus rights only `read` acts; blocks stay
                        if read_only && e.sign == Sign::Plus {
                            e.arts.retain(|a| *a == Art::Read);
                            if e.arts.is_empty() {
                                return None;
                            }
                        }
                        Some(e)
                    }));
                }
            }
        }
        subject.assigned_rooms.sort();
        // a module's carrier may protect the module's own rooms (and lift the protection), so that
        // its upgrade can lift and set again a protection in one order
        if acting_as_module {
            let modules: Vec<String> = c
                .query("SELECT DISTINCT module FROM module_carrier WHERE tenant_id=$1 AND account=$2", &[&tenant, &account])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            for module in modules {
                for room in self.module_rooms_on(c, tenant, &module).await?.into_values() {
                    subject.rights.entry(account).or_default().push(EffRight {
                        sign: Sign::Plus,
                        arts: vec![Art::Protect],
                        types: vec![i3cm_core::catalog::ROOM.to_string()],
                        room,
                        profile: MODULE_ROOMS_PROFILE.to_string(),
                    });
                }
            }
        }

        // a delegated account: never a guardian, never `grant`, and every block that hits the
        // person (through the person's own assignments or a group the person is in) hits it too
        if let Some(d) = &delegated {
            subject.guardian = false;
            for rs in subject.rights.values_mut() {
                for r in rs.iter_mut() {
                    r.arts.retain(|a| *a != Art::Grant);
                }
            }
            let person_carriers: Vec<Uuid> = c.query(&sql, &[&tenant, &d.person]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
            let prows = c
                .query(
                    "SELECT profile, room_id, profile_rooms FROM room_grant WHERE tenant_id=$1 AND holder = ANY($2)",
                    &[&tenant, &person_carriers],
                )
                .await
                .map_err(db)?;
            let mut blocks: Vec<EffRight> = vec![];
            for r in prows {
                let profile: String = r.get(0);
                let lies: Uuid = r.get(1);
                let at: Option<Uuid> = if r.get::<_, bool>(2) { None } else { Some(lies) };
                for x in expand(&profile) {
                    for e in profile_rights.get(&x).into_iter().flatten().filter(|e| e.sign == Sign::Block) {
                        blocks.extend(placed(e.clone(), at));
                    }
                }
            }
            if !blocks.is_empty() {
                subject.rights.entry(account).or_default().extend(blocks);
            }
        }

        // an agent account of a module never grants and is never a guardian
        if module_agent {
            subject.guardian = false;
            for rs in subject.rights.values_mut() {
                for r in rs.iter_mut() {
                    r.arts.retain(|a| *a != Art::Grant);
                }
            }
        }

        // a drone acts with the abilities of its profiles, never with the right to grant rights
        if self.is_drone(c, tenant, account).await? {
            subject.drone = true;
            // a guardian profile would allow everything, granting included
            subject.guardian = false;
            for rs in subject.rights.values_mut() {
                for r in rs.iter_mut() {
                    r.arts.retain(|a| *a != Art::Grant);
                }
            }
        }
        // whether the tenant hides anything (one index lookup) and the rooms it protects against
        // writing, in the same round trip
        let row = c
            .query_opt(
                "SELECT development, time_zone, search_configs, operator, EXISTS (SELECT 1 FROM object_hidden h WHERE h.tenant_id=$1), \
                 ARRAY(SELECT p.room_id FROM room_protect p WHERE p.tenant_id=$1 ORDER BY p.room_id) FROM tenant WHERE id=$1",
                &[&tenant],
            )
            .await
            .map_err(db)?;
        let (development, time_zone, configs, operator, hides): (bool, Option<String>, Option<Vec<String>>, bool, bool) =
            row.as_ref().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4))).unwrap_or((false, None, None, false, false));
        subject.protected = row.map(|r| r.get(5)).unwrap_or_default();
        let inactive = self.inactive_modules_in(c, tenant, development).await?;
        let search_configs = Some(configs.unwrap_or_else(crate::search::default_configs));
        Ok(Ctx {
            tenant,
            subject,
            root,
            inactive,
            development,
            operator,
            time_zone,
            search_configs,
            hides,
            show_hidden: false,
            hide_limit: None,
            order: Default::default(),
            requested: false,
            session: false,
            personal_tool: false,
            pane_op: None,
            module_code: None,
            delegated,
            token: None,
        })
    }

    /// Whether `account` is a delegated account (an agent a person invited: a `base:Delegation`
    /// names it, in any state): its sponsor and mode. A record without the mode `own`, or whose
    /// rows are incomplete, counts as read only (fail closed); without a person the sponsor is nil.
    pub(crate) async fn delegation_of<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<Option<Delegated>> {
        let m = &self.model;
        let (Some(agent_ref), Some(person_ref), Some(dt)) = (
            m.ref_def(crate::agents::DELEGATION_AGENT),
            m.ref_def(crate::agents::DELEGATION_PERSON),
            m.type_def(crate::agents::DELEGATION),
        ) else {
            return Ok(None);
        };
        let (agent_ref, person_ref, dt) = (ref_table(agent_ref), ref_table(person_ref), crate::schema::type_table(dt));
        let row = c
            .query_opt(
                &format!(
                    "SELECT p.b_id, d.\"mode\" FROM {agent_ref} a LEFT JOIN {dt} d ON d.tenant_id=a.tenant_id AND d.object_id=a.a_id AND d.valid_to IS NULL \
                     LEFT JOIN {person_ref} p ON p.tenant_id=a.tenant_id AND p.a_id=a.a_id \
                     WHERE a.tenant_id=$1 AND a.b_id=$2 ORDER BY a.valid_to DESC NULLS FIRST, p.valid_to DESC NULLS FIRST, a.valid_from DESC LIMIT 1"
                ),
                &[&tenant, &account],
            )
            .await
            .map_err(db)?;
        Ok(row.map(|r| Delegated {
            agent: account,
            person: r.get::<_, Option<Uuid>>(0).unwrap_or_default(),
            read_only: r.get::<_, Option<String>>(1).as_deref() != Some(crate::agents::MODE_OWN),
        }))
    }

    /// Modules of the catalog that are neither default (in this tenant) nor activated in the tenant.
    pub(crate) async fn inactive_modules<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<std::collections::BTreeSet<String>> {
        let development = self.development_on(c, tenant).await?;
        self.inactive_modules_in(c, tenant, development).await
    }

    /// Like [`Self::inactive_modules`], for a tenant whose kind (`development`) is known. A module
    /// only for development tenants (`developmentOnly`, or mandatory there only) is inactive in any
    /// other tenant, also when an earlier version of it was activated there.
    pub(crate) async fn inactive_modules_in<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        development: bool,
    ) -> Result<std::collections::BTreeSet<String>> {
        let active: std::collections::BTreeSet<String> =
            c.query("SELECT name FROM module_active WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        let defaults = self.model.default_modules_in(development);
        Ok(self
            .model
            .catalog
            .modules
            .iter()
            .filter(|m| {
                let only_development = m.development_only || m.mandatory == i3cm_core::catalog::Mandatory::Development;
                !defaults.contains(&m.name) && (!active.contains(&m.name) || (only_development && !development))
            })
            .map(|m| m.name.clone())
            .collect())
    }

    /// Whether the kernel keeps a module active in the tenant by itself: `base`, a module
    /// mandatory everywhere, one mandatory in development tenants when the tenant is one, or a
    /// module one of those requires.
    pub(crate) async fn default_module_on<C: GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<bool> {
        if self.model.is_default_module(module) {
            return Ok(true);
        }
        Ok(self.model.is_default_module_in(module, true) && self.development_on(c, tenant).await?)
    }

    /// Whether the tenant is a development tenant; asked only when the catalog has a module only
    /// for development tenants (otherwise the answer changes nothing).
    pub(crate) async fn development_on<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<bool> {
        if !self.model.has_development_modules() {
            return Ok(false);
        }
        Ok(c.query_opt("SELECT development FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.map(|r| r.get(0)).unwrap_or(false))
    }
}

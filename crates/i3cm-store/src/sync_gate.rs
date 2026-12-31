//! The tenant sync gate: a tenant answers only once the module sync of the running catalog ran
//! in it (profiles, rights, carriers, lifecycle hooks). Until then every tenant request is
//! `tenant.syncing` (503 with `Retry-After`), and the first such request queues a sync of that
//! tenant ahead of the background sync of all tenants.
//!
//! **One entry point.** Every sync runs through `Store::sync_modules_with`: it takes one of the
//! process's slots, then the tenant's sync lock (a PostgreSQL advisory lock held for the whole
//! sync, record included, waited for at most `I3CM_MODULE_SYNC_LOCK_TIMEOUT`), reads the tenant's
//! rooms, modules and sync records after the lock, syncs module by module and records the result
//! before it lets go of the lock. Two containers never interleave their syncs of one tenant,
//! whatever their catalogs.
//!
//! **One queue.** The syncs a process starts (the start pass, a request, the scheduler, the
//! operator, a new tenant) go through one queue with two lanes: requested tenants first, then the
//! background pass, which gets at least every `BACKGROUND_EVERY`-th turn. As many workers as slots
//! take from it. A tenant is queued once; a request moves it to the front. A caller that waits for
//! a tenant whose sync is already under way gets the result of a fresh sync after it.
//!
//! **Serving instances.** A process that serves requests registers as an instance
//! (`server_instance`): it draws a `generation` from a database sequence (strictly increasing,
//! unique, independent of any clock) and keeps a heartbeat. An instance counts as live while its
//! heartbeat is younger than `I3CM_INSTANCE_ALIVE` seconds. Tools and the command line do not
//! register: what they record carries no generation and counts as oldest.
//!
//! **What "synced" means** is stored per tenant and catalog (`tenant_sync`): a `state`
//! (`complete`; `held_modules`: open, failed modules held in `module_held`; `stale`: a sync of
//! another catalog came since) and the `generation` of the latest instance that recorded a sync
//! for the catalog. **The live instance started last decides**: an instance finds a tenant open
//! when its own row is `complete` or `held_modules`, or when the latest record is of another
//! catalog by a later generation and an instance of that catalog with a later generation is
//! still live (it is the older version of a rolling deploy: it serves the tenant as the newer
//! version left it and does not sync it back). An instance that stopped its heartbeat still
//! supersedes for `I3CM_INSTANCE_GRACE` seconds after it stopped counting as live, so that a
//! later version crashing and restarting does not make the older instances sync back on every
//! crash. Once no such instance is live or within its grace, the tenant is no longer superseded:
//! the instance keeps serving it as it is and syncs it to its own catalog in the background (at
//! the next request, by the scheduler, or by the heartbeat, which looks again at the tenants it
//! served as superseded when the live instances changed and when a grace ended); the tenant
//! switches with the record and never answers `tenant.syncing` in between. An
//! instance started after the latest record (a newer version, or a rollback) brings the tenant to
//! its own catalog first. What a process saw open is remembered for at most `OPEN_TTL`.
//!
//! **What fails a sync as a whole** is a fault of the database or the connection, which another
//! try may not meet: no connection in time, a lost connection, SQLSTATE classes 08, 40, 53, 58,
//! XX and 57P (shutdown, not a cancelled statement), the tenant's lock not got in time. Nothing
//! is recorded, the tenant stays closed and is tried again. Everything else (module code,
//! definitions, any other database error, a cancelled statement, an order to repeat) fails only
//! the module it happened in. Only faults a module's own statements can cause (classes 40, 58
//! and XX) count as strikes against the module: one named by `STRIKES` whole failures in a row is
//! held, so that the tenant opens. A full pool, a lost connection (08), missing resources (53)
//! and waiting for another instance's sync of the tenant never strike a module.

use crate::Store;
use crate::context::db;
use crate::tenant::ModuleSync;
use chrono::{DateTime, Utc};
use i3cm_core::{BaseError, ErrorKind, Model, Result};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Seconds a caller is asked to wait before it repeats a request to a tenant still syncing.
pub const RETRY_AFTER_SECS: u64 = 5;

/// How long a process trusts that a tenant it saw open is still open.
pub const OPEN_TTL: Duration = Duration::from_secs(5);

/// A tenant whose sync failed as a whole is not queued again by a request for this long, counted
/// from the end of the failed sync.
const RETRY_PAUSE: Duration = Duration::from_secs(5);

/// The scheduler queues a tenant still closed, or one with held modules, at most this often.
const NUDGE_PAUSE: Duration = Duration::from_secs(300);

/// After this many syncs of a tenant failed as a whole in a row, the failure is an alarm.
const ALARM_AFTER: u32 = 3;

/// After this many whole failures in a row in the same module, that module is held instead.
pub const STRIKES: u32 = 3;

/// The background lane gets at least every this many turns of the queue.
pub const BACKGROUND_EVERY: u32 = 4;

/// Rows of catalogs not synced for this long are removed when the tenant is synced.
const KEEP_DAYS: i32 = 30;

/// Connections of the pool a sync never takes (requests and the gate check keep these).
pub const SYNC_POOL_RESERVE: usize = 3;

/// Default seconds a sync waits for the tenant's lock (`I3CM_MODULE_SYNC_LOCK_TIMEOUT`).
pub const LOCK_TIMEOUT_SECS: u64 = 30;

/// The error of a sync that did not get the tenant's lock in time.
pub const LOCK_TIMEOUT_ID: &str = "module_sync.lock_timeout";

/// Default seconds between heartbeats of a serving instance (`I3CM_INSTANCE_HEARTBEAT`).
pub const HEARTBEAT_SECS: u64 = 10;

/// Default seconds an instance counts as live after its last heartbeat (`I3CM_INSTANCE_ALIVE`).
pub const ALIVE_SECS: u64 = 60;

/// Default seconds an instance that stopped its heartbeat still counts as superseding, after it
/// stopped counting as live (`I3CM_INSTANCE_GRACE`): a later version that crashes and restarts
/// does not make the older instances sync tenants back on every crash.
pub const GRACE_SECS: u64 = 300;

/// A heartbeat that takes longer than this is logged as a warning.
const SLOW_HEARTBEAT: Duration = Duration::from_secs(10);

/// How often `register_instance` draws a new generation when the drawn one is taken (a database
/// restored with an older sequence).
const REGISTER_TRIES: usize = 5;

/// Instances not seen for this long are removed from `server_instance`.
const INSTANCE_KEEP_HOURS: i32 = 24;

/// The advisory lock of a tenant's sync (also taken by tests to hold a sync).
pub const SYNC_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(hashtextextended('i3cm-sync:' || ($1::uuid)::text, 0))";

type Waiter = tokio::sync::oneshot::Sender<Result<ModuleSync>>;

#[derive(Default)]
struct Queue {
    priority: VecDeque<Uuid>,
    background: VecDeque<Uuid>,
    queued: HashSet<Uuid>,
    running: HashSet<Uuid>,
    /// Tenants an operator asked for: synced even when a later container recorded another catalog.
    forced: HashSet<Uuid>,
    /// Callers waiting for the next sync of a tenant (taken when it starts).
    waiters: HashMap<Uuid, Vec<Waiter>>,
    /// Turns given to the requested lane since the background lane had one.
    since_background: u32,
}

impl Queue {
    /// The next tenant: requested ones first, but the background lane at least every
    /// `BACKGROUND_EVERY`-th turn.
    fn pop(&mut self) -> Option<Uuid> {
        let background = !self.background.is_empty() && (self.priority.is_empty() || self.since_background + 1 >= BACKGROUND_EVERY);
        let t = if background {
            self.since_background = 0;
            self.background.pop_front()
        } else {
            self.since_background += 1;
            self.priority.pop_front()
        }?;
        self.queued.remove(&t);
        self.running.insert(t);
        Some(t)
    }
}

/// A tenant whose last syncs failed as a whole: when the last one ended, how many in a row, why,
/// and in which module (with how many in a row there).
#[derive(Clone)]
struct Failing {
    at: Instant,
    since: DateTime<Utc>,
    /// Failures in a row (waiting for another instance's lock not counted).
    count: u32,
    /// Lock timeouts in a row: waiting for another instance's sync of the tenant.
    waits: u32,
    /// Whether the tenant was open when the last sync failed (a retry of held modules).
    open: bool,
    module: Option<String>,
    module_count: u32,
    error: BaseError,
}

/// The pass that syncs every tenant not yet synced for the running catalog (`GET /health` names
/// it while it runs): the tenants still waiting, those done, those failed (the sync failed as a
/// whole, or a module of it failed and is held).
#[derive(Default)]
struct Pass {
    waiting: HashSet<Uuid>,
    done: usize,
    failed: usize,
}

/// Per process: the catalog's fingerprint, its start, what was seen open, the queue, the slots.
pub(crate) struct SyncGate {
    pub(crate) catalog: String,
    /// This process's generation, once it registered as a serving instance.
    generation: OnceLock<i64>,
    lock_timeout_secs: AtomicU64,
    heartbeat_secs: AtomicU64,
    alive_secs: AtomicU64,
    grace_secs: AtomicU64,
    /// Set when the instance retires: the heartbeat stops.
    retired: AtomicBool,
    /// Live instances per catalog, as of the last heartbeat.
    live: Mutex<HashMap<String, usize>>,
    /// When the heartbeat looks at the superseded tenants again although the live instances did
    /// not change (the grace of an instance that went ends then).
    recheck_at: Mutex<Option<Instant>>,
    /// Tenants found no longer superseded since the last heartbeat (logged there).
    newly_reclaimed: AtomicUsize,
    /// Tenants being taken back to this instance's catalog (no longer superseded, not yet
    /// synced); a take-back that keeps failing stays here and in `failing`.
    reclaiming: Mutex<HashSet<Uuid>>,
    /// Tenants this instance serves as left by a later-started live instance of another catalog.
    superseded: Mutex<HashSet<Uuid>>,
    /// Tenants found superseded since the last heartbeat (logged there, once per heartbeat).
    newly_superseded: AtomicUsize,
    /// Tenants seen open: when, and whether modules were held.
    open: Mutex<HashMap<Uuid, (Instant, bool)>>,
    /// When the scheduler last queued a tenant with held modules.
    held_nudged: Mutex<HashMap<Uuid, Instant>>,
    failing: Mutex<HashMap<Uuid, Failing>>,
    queue: Mutex<Queue>,
    /// One permit per queued tenant: a worker takes one before it takes a tenant (no lost wake-up).
    items: Arc<tokio::sync::Semaphore>,
    workers: AtomicBool,
    background_done: AtomicBool,
    /// The start pass under way: the tenants it still waits for, and how many it finished.
    pass: Mutex<Option<Pass>>,
    /// Tenants whose last sync in this process failed as a whole or left a module held
    /// (`GET /health?format=json` counts them until a later sync of the tenant succeeds).
    troubled: Mutex<HashSet<Uuid>>,
    slots: Arc<tokio::sync::Semaphore>,
    pub(crate) slot_count: usize,
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl SyncGate {
    /// `slots`: how many syncs run at a time in this process.
    pub(crate) fn new(model: &Model, slots: usize, lock_timeout_secs: u64) -> Self {
        let slots = slots.max(1);
        SyncGate {
            catalog: fingerprint(model),
            generation: OnceLock::new(),
            lock_timeout_secs: AtomicU64::new(lock_timeout_secs.max(1)),
            heartbeat_secs: AtomicU64::new(env_secs("I3CM_INSTANCE_HEARTBEAT", HEARTBEAT_SECS)),
            alive_secs: AtomicU64::new(env_secs("I3CM_INSTANCE_ALIVE", ALIVE_SECS)),
            grace_secs: AtomicU64::new(env_secs("I3CM_INSTANCE_GRACE", GRACE_SECS)),
            retired: AtomicBool::new(false),
            live: Default::default(),
            recheck_at: Mutex::new(None),
            newly_reclaimed: AtomicUsize::new(0),
            reclaiming: Default::default(),
            superseded: Default::default(),
            newly_superseded: AtomicUsize::new(0),
            open: Default::default(),
            held_nudged: Default::default(),
            failing: Default::default(),
            queue: Default::default(),
            items: Arc::new(tokio::sync::Semaphore::new(0)),
            workers: AtomicBool::new(false),
            background_done: AtomicBool::new(false),
            pass: Mutex::new(None),
            troubled: Default::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(slots)),
            slot_count: slots,
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }
    }

    /// This process's generation: `None` for a process that does not serve (tools, the CLI).
    pub(crate) fn generation(&self) -> Option<i64> {
        self.generation.get().copied()
    }

    fn alive(&self) -> f64 {
        self.alive_secs.load(Ordering::SeqCst) as f64
    }

    /// Seconds after its last heartbeat an instance still supersedes: live, then the grace.
    fn superseding(&self) -> f64 {
        (self.alive_secs.load(Ordering::SeqCst) + self.grace_secs.load(Ordering::SeqCst)) as f64
    }

    /// The tenant is synced to this catalog (or gone): its take-back is over.
    fn reclaimed(&self, tenant: Uuid) {
        self.reclaiming.lock().unwrap_or_else(|e| e.into_inner()).remove(&tenant);
    }
}

pub(crate) fn env_secs(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|v| *v > 0).unwrap_or(default)
}

/// How many syncs may run at a time with a pool of `pool_size` connections: a sync holds up to
/// three, and `SYNC_POOL_RESERVE` stay for requests. Without a configured number as many as the
/// pool allows; a configured number is capped to that.
pub(crate) fn slots_for(pool_size: usize, configured: Option<usize>) -> usize {
    let most = (pool_size.saturating_sub(SYNC_POOL_RESERVE) / 3).max(1);
    configured.unwrap_or(most).clamp(1, most)
}

/// The configured number of syncs at a time: `I3CM_SYNC_PARALLEL`, or the older name
/// `I3CM_MODULE_SYNC_SLOTS` when only that is set (an empty value counts as not set). A value
/// that is not a whole number of at least 1 stops the start.
pub(crate) fn configured_parallel() -> Result<Option<usize>> {
    let new = std::env::var("I3CM_SYNC_PARALLEL").ok();
    let old = std::env::var("I3CM_MODULE_SYNC_SLOTS").ok();
    let set = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.trim().is_empty());
    if set(&new) && set(&old) {
        tracing::warn!("I3CM_SYNC_PARALLEL and I3CM_MODULE_SYNC_SLOTS are both set: I3CM_SYNC_PARALLEL counts, remove the older name");
    }
    parse_parallel(new.as_deref(), old.as_deref())
}

fn parse_parallel(new: Option<&str>, old: Option<&str>) -> Result<Option<usize>> {
    for (name, v) in [("I3CM_SYNC_PARALLEL", new), ("I3CM_MODULE_SYNC_SLOTS", old)] {
        let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else { continue };
        return match v.parse::<usize>() {
            Ok(n) if n >= 1 => Ok(Some(n)),
            _ => Err(BaseError::new(
                ErrorKind::Invalid,
                "config.bad_value",
                format!("{name}={v:?}: expected a whole number of at least 1 (syncs at a time)"),
            )
            .with("setting", name)
            .with("value", v)),
        };
    }
    Ok(None)
}

/// The running catalog: kernel version and build revision (when the build names one), every
/// definition of the catalog and the checked module code. A changed revision or module code
/// syncs again, also under the same version.
pub(crate) fn fingerprint(model: &Model) -> String {
    use sha2::Digest;
    let cat = serde_json::to_value(&model.catalog).map(|v| v.to_string()).unwrap_or_default();
    // the module code (the browser files do not take part in a sync)
    let code: String = model.code.iter().map(|(m, c)| format!("{m}={};", c.wasm.as_deref().unwrap_or("-"))).collect();
    let mut h = sha2::Sha256::new();
    h.update(env!("CARGO_PKG_VERSION").as_bytes());
    h.update([0]);
    h.update(option_env!("I3CM_REV").unwrap_or("").as_bytes());
    h.update([0]);
    h.update(cat.as_bytes());
    h.update([0]);
    h.update(code.as_bytes());
    hex::encode(h.finalize())
}

/// `tenant.syncing`: the tenant waits for the module sync of the running catalog.
pub fn syncing(tenant: Uuid) -> BaseError {
    BaseError::new(ErrorKind::Unavailable, "tenant.syncing", "the tenant is being brought to the installed module versions")
        .with("tenant", tenant.to_string())
        .with("retryAfter", RETRY_AFTER_SECS)
}

fn lock_timeout(tenant: Uuid, secs: u64) -> BaseError {
    BaseError::new(ErrorKind::Unavailable, "module_sync.lock_timeout", "another sync held the tenant's sync lock too long")
        .with("tenant", tenant.to_string())
        .with("seconds", secs)
}

/// Whether an error ends a sync as a whole rather than one module's part of it: no connection in
/// time, a connection lost, the tenant's lock not got in time, or a database fault another try
/// may not meet (SQLSTATE classes 08 connection, 40 transaction rollback, 53 insufficient
/// resources, 58 system error, XX internal error, and 57P shutdown). Every other error, a
/// cancelled statement (57014) and an order to repeat (`order.retry`) included, is the module's.
pub(crate) fn whole_sync_failure(e: &BaseError) -> bool {
    if e.error_id == LOCK_TIMEOUT_ID {
        return true;
    }
    if e.kind != ErrorKind::Internal || e.error_id != "internal" {
        return false;
    }
    if e.description.starts_with("pool:") {
        return true;
    }
    if !e.description.starts_with("database:") {
        return false;
    }
    match e.params.get("sqlstate").and_then(Value::as_str) {
        // no SQLSTATE: the connection itself failed
        None => true,
        Some(s) => ["08", "40", "53", "58", "XX", "57P"].iter().any(|c| s.starts_with(c)),
    }
}

/// Whether a sync failed as a whole counts as a strike against the module it failed in: only
/// faults the module's own statements can cause (SQLSTATE classes 40, 58 and XX), not a full
/// pool, a lost connection, missing resources or waiting for another instance's lock.
pub(crate) fn strikes_module(e: &BaseError) -> bool {
    whole_sync_failure(e)
        && e.params.get("sqlstate").and_then(Value::as_str).is_some_and(|s| ["40", "58", "XX"].iter().any(|c| s.starts_with(c)))
}

/// One row of `tenant_sync` of a tenant, with whether an instance of its catalog with a
/// generation after the reader's is live or within its grace (`live_later`).
#[derive(Clone, Debug)]
pub(crate) struct SyncRow {
    pub(crate) catalog: String,
    pub(crate) state: String,
    pub(crate) generation: Option<i64>,
    pub(crate) live_later: bool,
}

/// The latest record of a tenant when it is of another catalog, by an instance of a later
/// generation than `mine`. Rows without a generation count as oldest; a process without a
/// generation (not serving) never meets one. Generations are unique; rows without one tie,
/// broken by the catalog.
fn later_record<'a>(rows: &'a [SyncRow], mine: &str, generation: Option<i64>) -> Option<&'a SyncRow> {
    let g = generation?;
    rows.iter()
        .max_by(|a, b| a.generation.cmp(&b.generation).then_with(|| a.catalog.cmp(&b.catalog)))
        .filter(|r| r.catalog != mine && r.generation.is_some_and(|e| e > g))
}

/// Whether the latest record of a tenant is of another catalog, by an instance of a later
/// generation than `mine`, while an instance of that catalog with a later generation is live
/// or within its grace.
pub(crate) fn superseded(rows: &[SyncRow], mine: &str, generation: Option<i64>) -> bool {
    later_record(rows, mine, generation).is_some_and(|r| r.live_later)
}

/// How a tenant stands for an instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    /// Its own record is complete.
    Open,
    /// Its own record left modules held.
    Held,
    /// Served as a later-started live instance of another catalog left it.
    Superseded,
    /// Was superseded, but no instance of the later catalog is live any more and their grace
    /// ended: served as it is, and synced to this instance's catalog in the background (it
    /// switches with the record, no answer `tenant.syncing` in between).
    Reclaim,
    /// It has to be synced first.
    Closed,
}

impl Standing {
    fn open(self) -> bool {
        self != Standing::Closed
    }
}

/// How a tenant stands for an instance.
pub(crate) fn open_for(rows: &[SyncRow], mine: &str, generation: Option<i64>) -> Standing {
    match rows.iter().find(|r| r.catalog == mine).map(|r| r.state.as_str()) {
        Some("complete") => Standing::Open,
        Some("held_modules") => Standing::Held,
        _ => match later_record(rows, mine, generation) {
            Some(r) if r.live_later => Standing::Superseded,
            Some(_) => Standing::Reclaim,
            None => Standing::Closed,
        },
    }
}

/// A slot taken by a running sync; given back on drop.
struct Slot<'a> {
    gate: &'a SyncGate,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.gate.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Store {
    /// Whether a tenant is open for requests. A tenant not yet open is queued for a sync ahead
    /// of the background pass (unless its last sync failed as a whole a moment ago).
    pub async fn tenant_open(&self, tenant: Uuid) -> Result<bool> {
        if self.seen_open(tenant).is_some() {
            return Ok(true);
        }
        let c = self.client().await?;
        self.tenant_open_on(&**c, tenant).await
    }

    /// `tenant_open` on a given connection (inside an open transaction: no second connection).
    pub async fn tenant_open_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid) -> Result<bool> {
        let open = self.tenant_synced_on(c, tenant).await?;
        if !open {
            self.request_sync(tenant);
        }
        Ok(open)
    }

    /// Whether a tenant is open, without queueing a sync.
    pub async fn tenant_synced(&self, tenant: Uuid) -> Result<bool> {
        if self.seen_open(tenant).is_some() {
            return Ok(true);
        }
        let c = self.client().await?;
        self.tenant_synced_on(&**c, tenant).await
    }

    /// Whether the tenant was seen open within `OPEN_TTL` (and whether modules were held).
    fn seen_open(&self, tenant: Uuid) -> Option<bool> {
        self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).get(&tenant).filter(|(t, _)| t.elapsed() < OPEN_TTL).map(|(_, h)| *h)
    }

    pub(crate) async fn sync_rows<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid) -> Result<Vec<SyncRow>> {
        Ok(self.sync_rows_of(c, &[tenant]).await?.remove(&tenant).unwrap_or_default())
    }

    /// The `tenant_sync` rows of several tenants in one query (`live_later`: an instance of the
    /// row's catalog with a generation after this process's is live or within its grace).
    async fn sync_rows_of<C: tokio_postgres::GenericClient>(&self, c: &C, tenants: &[Uuid]) -> Result<HashMap<Uuid, Vec<SyncRow>>> {
        let generation = self.gate.generation();
        let mut out: HashMap<Uuid, Vec<SyncRow>> = HashMap::new();
        for r in c
            .query(
                "SELECT s.tenant_id, s.catalog, s.state, s.generation, EXISTS (SELECT 1 FROM server_instance i WHERE i.catalog = s.catalog \
                 AND i.last_seen > clock_timestamp() - make_interval(secs => $2) AND ($3::bigint IS NULL OR i.generation > $3)) \
                 FROM tenant_sync s WHERE s.tenant_id = ANY($1)",
                &[&tenants, &self.gate.superseding(), &generation],
            )
            .await
            .map_err(db)?
        {
            out.entry(r.get(0)).or_default().push(SyncRow {
                catalog: r.get(1),
                state: r.get(2),
                generation: r.get(3),
                live_later: r.get(4),
            });
        }
        Ok(out)
    }

    /// `tenant_synced` on a given connection.
    pub async fn tenant_synced_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid) -> Result<bool> {
        if self.seen_open(tenant).is_some() {
            return Ok(true);
        }
        let rows = self.sync_rows(c, tenant).await?;
        let standing = open_for(&rows, &self.gate.catalog, self.gate.generation());
        match standing {
            Standing::Superseded => self.note_superseded(tenant),
            Standing::Reclaim => self.reclaim(tenant),
            Standing::Open | Standing::Held => self.gate.reclaimed(tenant),
            _ => {}
        }
        if standing.open() {
            self.note_open(tenant, standing == Standing::Held);
        } else {
            self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&tenant);
        }
        Ok(standing.open())
    }

    /// Whether this process serves the tenant with an older module state than a live container
    /// started later: it serves the tenant as that one left it and writes no profiles
    /// (`module.stale` in the control panel).
    pub fn serves_superseded(&self, tenant: Uuid) -> bool {
        self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).contains(&tenant)
    }

    /// The tenant is served as a later-started live instance of another catalog left it.
    pub(crate) fn note_superseded(&self, tenant: Uuid) {
        if self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant) {
            self.gate.newly_superseded.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// No instance of the catalog that superseded the tenant is live any more, and their grace
    /// ended: the tenant is served as it is and queued (background lane) to be synced to this
    /// instance's catalog. It stays open meanwhile and switches with the record.
    fn reclaim(&self, tenant: Uuid) {
        if self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).remove(&tenant) {
            self.gate.newly_reclaimed.fetch_add(1, Ordering::SeqCst);
        }
        self.gate.reclaiming.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant);
        if !self.failed_within(tenant, RETRY_PAUSE) {
            self.enqueue(tenant, false, false, None);
        }
    }

    /// Register this process as a serving instance: draw its generation, record it as live and
    /// keep a heartbeat. Only processes that serve requests call it, once, before they serve. A
    /// generation already taken (a database restored with an older sequence) is drawn again.
    pub async fn register_instance(&self) -> Result<i64> {
        if let Some(g) = self.gate.generation() {
            return Ok(g);
        }
        let c = self.client().await?;
        let host = std::env::var("HOSTNAME").unwrap_or_default();
        let mut drawn = None;
        for _ in 0..REGISTER_TRIES {
            let g: i64 = c.query_one("SELECT nextval('server_generation')", &[]).await.map_err(db)?.get(0);
            let n = c
                .execute("INSERT INTO server_instance (generation, catalog, host, alive_secs) VALUES ($1,$2,$3,$4) ON CONFLICT (generation) DO NOTHING", &[&g, &self.gate.catalog, &host, &(self.gate.alive() as i32)])
                .await
                .map_err(db)?;
            if n == 1 {
                drawn = Some(g);
                break;
            }
            tracing::warn!(
                generation = g,
                "generation taken by another instance (database restored with an older sequence?); drawing again"
            );
        }
        if let Some(g) = drawn {
            return self.registered(c, g).await;
        }
        // the sequence lags far behind the instances recorded: move it past them, one instance at
        // a time (an advisory lock for the move and the insert), drawing again if an instance
        // that does not take the lock got the number meanwhile
        let mut c = c;
        for _ in 0..REGISTER_TRIES {
            let tx = c.transaction().await.map_err(db)?;
            tx.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-server-generation', 0))", &[]).await.map_err(db)?;
            tx.execute("SELECT setval('server_generation', GREATEST((SELECT coalesce(max(generation), 0) FROM server_instance), (SELECT last_value FROM server_generation), 1))", &[])
                .await
                .map_err(db)?;
            let g: i64 = tx.query_one("SELECT nextval('server_generation')", &[]).await.map_err(db)?.get(0);
            let n = tx
                .execute("INSERT INTO server_instance (generation, catalog, host, alive_secs) VALUES ($1,$2,$3,$4) ON CONFLICT (generation) DO NOTHING", &[&g, &self.gate.catalog, &host, &(self.gate.alive() as i32)])
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)?;
            if n == 1 {
                tracing::warn!(generation = g, "the generation sequence lagged behind the recorded instances; moved it on");
                return self.registered(c, g).await;
            }
        }
        Err(BaseError::new(ErrorKind::Unavailable, "instance.no_generation", "no free generation could be drawn for this instance")
            .hint("start the instance again"))
    }

    /// The instance's generation is drawn and recorded: keep it and start the heartbeat, one
    /// every `I3CM_INSTANCE_HEARTBEAT` seconds counted from the start of the previous one.
    async fn registered(&self, c: deadpool_postgres::Object, g: i64) -> Result<i64> {
        // recorded first, then the upgrade lock: a run of `upgrade-012` that took the lock before
        // sees this row, one that takes it later refuses (it looks for live servers after locking)
        if crate::upgrade::running(&**c).await? {
            c.execute("DELETE FROM server_instance WHERE generation=$1", &[&g]).await.map_err(db)?;
            return Err(crate::upgrade::upgrade_running_error());
        }
        drop(c);
        let _ = self.gate.generation.set(g);
        self.heartbeat_once().await;
        let store = self.clone();
        tokio::spawn(async move {
            let mut took = Duration::ZERO;
            loop {
                let every = Duration::from_secs(store.gate.heartbeat_secs.load(Ordering::SeqCst));
                tokio::time::sleep(every.saturating_sub(took)).await;
                if store.gate.retired.load(Ordering::SeqCst) {
                    return;
                }
                let start = Instant::now();
                store.heartbeat_once().await;
                took = start.elapsed();
                if took > SLOW_HEARTBEAT {
                    tracing::warn!(seconds = took.as_secs(), "instance heartbeat was slow; other instances may count this one as gone");
                }
            }
        });
        tracing::info!(generation = g, catalog = %self.gate.catalog, "registered as a serving instance");
        Ok(g)
    }

    /// Retire this instance (shutdown, tests): the heartbeat stops and its row goes, so that other
    /// instances no longer count it as live.
    pub async fn retire_instance(&self) -> Result<()> {
        self.gate.retired.store(true, Ordering::SeqCst);
        if let Some(g) = self.gate.generation() {
            let c = self.client().await?;
            c.execute("DELETE FROM server_instance WHERE generation=$1", &[&g]).await.map_err(db)?;
        }
        Ok(())
    }

    /// Set the heartbeat interval and how long an instance counts as live (seconds; tests).
    pub fn set_instance_timing(&self, heartbeat_secs: u64, alive_secs: u64) {
        self.gate.heartbeat_secs.store(heartbeat_secs.max(1), Ordering::SeqCst);
        self.gate.alive_secs.store(alive_secs.max(1), Ordering::SeqCst);
    }

    /// One heartbeat: mark this instance live, drop long-gone instances, count the live ones per
    /// catalog, and look again at the tenants served as superseded: one no longer superseded (no
    /// live instance of the superseding catalog left) is queued to be synced to this catalog.
    pub async fn heartbeat_once(&self) {
        if let Err(e) = self.heartbeat_inner().await {
            tracing::warn!(error = %e.error_id, description = %e.description, "instance heartbeat failed");
        }
    }

    async fn heartbeat_inner(&self) -> Result<()> {
        let Some(g) = self.gate.generation() else { return Ok(()) };
        if self.gate.retired.load(Ordering::SeqCst) {
            return Ok(());
        }
        let c = self.client().await?;
        let n = c.execute("UPDATE server_instance SET last_seen=clock_timestamp() WHERE generation=$1", &[&g]).await.map_err(db)?;
        if n == 0 {
            let host = std::env::var("HOSTNAME").unwrap_or_default();
            c.execute(
                "INSERT INTO server_instance (generation, catalog, host, alive_secs) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                &[&g, &self.gate.catalog, &host, &(self.gate.alive() as i32)],
            )
            .await
            .map_err(db)?;
        }
        c.execute("DELETE FROM server_instance WHERE last_seen < now() - make_interval(hours => $1)", &[&INSTANCE_KEEP_HOURS])
            .await
            .map_err(db)?;
        let live: HashMap<String, usize> = c
            .query("SELECT catalog, count(*) FROM server_instance WHERE last_seen > clock_timestamp() - make_interval(secs => $1) GROUP BY catalog", &[&self.gate.alive()])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get::<_, String>(0), r.get::<_, i64>(1) as usize))
            .collect();
        let changed = {
            let mut l = self.gate.live.lock().unwrap_or_else(|e| e.into_inner());
            let changed = *l != live;
            *l = live;
            changed
        };
        let newly = self.gate.newly_superseded.swap(0, Ordering::SeqCst);
        if newly > 0 {
            tracing::warn!(
                tenants = newly,
                "tenants served as a later-started live instance of another catalog left them; this instance does not sync them while that instance is live"
            );
        }
        // the superseded tenants are looked at again only when the live instances changed, and
        // once more when the grace of an instance that went ends: `I3CM_INSTANCE_GRACE` seconds
        // after it stopped counting as live (its last heartbeat plus live and grace), not that
        // long after this instance noticed
        let (changed_or_passed, was_due) = {
            let r = self.gate.recheck_at.lock().unwrap_or_else(|e| e.into_inner());
            let passed = r.is_some_and(|at| Instant::now() >= at);
            (changed || passed, passed)
        };
        if changed_or_passed {
            let next: Option<f64> = c
                .query_one(
                    "SELECT extract(epoch FROM min(last_seen) + make_interval(secs => $2) - clock_timestamp())::float8 FROM server_instance \
                     WHERE last_seen <= clock_timestamp() - make_interval(secs => $1) AND last_seen > clock_timestamp() - make_interval(secs => $2)",
                    &[&self.gate.alive(), &self.gate.superseding()],
                )
                .await
                .map_err(db)?
                .get(0);
            *self.gate.recheck_at.lock().unwrap_or_else(|e| e.into_inner()) =
                next.map(|s| Instant::now() + Duration::from_secs_f64(s.max(0.0)));
        }
        let due = changed || was_due;
        let watched: Vec<Uuid> = self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().collect();
        if !due || watched.is_empty() {
            self.log_reclaimed();
            return Ok(());
        }
        let rows = self.sync_rows_of(&**c, &watched).await?;
        let existing: HashSet<Uuid> =
            c.query("SELECT id FROM tenant WHERE id = ANY($1)", &[&watched]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        let mut gone = 0usize;
        for t in watched {
            if !existing.contains(&t) {
                // deleted meanwhile: nothing to sync
                self.gate.reclaimed(t);
                self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).remove(&t);
                self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&t);
                gone += 1;
                continue;
            }
            match open_for(rows.get(&t).map(Vec::as_slice).unwrap_or_default(), &self.gate.catalog, Some(g)) {
                Standing::Superseded => {}
                Standing::Reclaim => {
                    // stays open as it is, synced in the background
                    self.reclaim(t);
                }
                Standing::Closed => {
                    self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).remove(&t);
                    self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&t);
                    self.enqueue(t, false, false, None);
                    self.gate.newly_reclaimed.fetch_add(1, Ordering::SeqCst);
                }
                Standing::Open | Standing::Held => {
                    self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).remove(&t);
                    self.gate.reclaimed(t);
                }
            }
        }
        self.log_reclaimed();
        if gone > 0 {
            tracing::info!(tenants = gone, "superseded tenants deleted meanwhile; dropped");
        }
        Ok(())
    }

    /// Log the tenants found no longer superseded since the last heartbeat.
    fn log_reclaimed(&self) {
        let n = self.gate.newly_reclaimed.swap(0, Ordering::SeqCst);
        if n > 0 {
            tracing::warn!(
                tenants = n,
                "tenants no longer superseded (no instance of the later catalog live or within its grace); syncing them to this instance's catalog in the background, served as they are meanwhile"
            );
        }
    }

    /// Set how long an instance that stopped its heartbeat still supersedes after it stopped
    /// counting as live (seconds; 0 allowed; tests).
    pub fn set_instance_grace(&self, grace_secs: u64) {
        self.gate.grace_secs.store(grace_secs, Ordering::SeqCst);
    }

    /// Stop the heartbeat without retiring the instance's row (tests: an instance that crashed).
    pub fn stop_heartbeat(&self) {
        self.gate.retired.store(true, Ordering::SeqCst);
    }

    /// `Ok` for an open tenant, else `tenant.syncing` (and the tenant is queued first).
    pub async fn tenant_gate(&self, tenant: Uuid) -> Result<()> {
        if self.tenant_open(tenant).await? { Ok(()) } else { Err(syncing(tenant)) }
    }

    /// A request met the tenant closed: queue it at the front, unless it is queued there or
    /// running already, or its last sync failed as a whole less than `RETRY_PAUSE` ago.
    fn request_sync(&self, tenant: Uuid) {
        if self.failed_within(tenant, RETRY_PAUSE) {
            return;
        }
        self.enqueue(tenant, true, false, None);
    }

    /// The scheduler found a tenant still closed. Once the background pass of this process is
    /// over, it is queued (behind requested tenants), at most every `NUDGE_PAUSE` after a sync of
    /// it failed as a whole; before that, the background pass will reach it.
    pub fn nudge_sync(&self, tenant: Uuid) {
        if !self.gate.background_done.load(Ordering::SeqCst) || self.failed_within(tenant, NUDGE_PAUSE) {
            return;
        }
        self.enqueue(tenant, false, false, None);
    }

    /// The scheduler found a tenant open: one with held modules is queued again (background
    /// lane) at most every `NUDGE_PAUSE`, so that a module held after a passing fault is
    /// released without a restart.
    pub fn nudge_held(&self, tenant: Uuid) {
        if !self.gate.background_done.load(Ordering::SeqCst) || self.seen_open(tenant) != Some(true) {
            return;
        }
        {
            let mut n = self.gate.held_nudged.lock().unwrap_or_else(|e| e.into_inner());
            if n.get(&tenant).is_some_and(|t| t.elapsed() < NUDGE_PAUSE) {
                return;
            }
            n.insert(tenant, Instant::now());
        }
        self.enqueue(tenant, false, false, None);
    }

    fn failed_within(&self, tenant: Uuid, pause: Duration) -> bool {
        self.gate.failing.lock().unwrap_or_else(|e| e.into_inner()).get(&tenant).is_some_and(|f| f.at.elapsed() < pause)
    }

    /// Queue a tenant (once); `front`: the lane of requested tenants; `force`: sync it even when
    /// a later container recorded another catalog (operator). A waiter gets the result of the
    /// next sync that starts for the tenant: when one is under way, a fresh one follows it.
    fn enqueue(&self, tenant: Uuid, front: bool, force: bool, waiter: Option<Waiter>) {
        self.start_workers();
        let mut q = self.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
        if force {
            q.forced.insert(tenant);
        }
        if let Some(w) = waiter {
            q.waiters.entry(tenant).or_default().push(w);
        }
        if q.running.contains(&tenant) {
            // the worker queues it again when the running sync ends and someone waits
            return;
        }
        if q.queued.contains(&tenant) {
            if front && !q.priority.contains(&tenant) {
                q.background.retain(|t| *t != tenant);
                q.priority.push_back(tenant);
            }
            return;
        }
        q.queued.insert(tenant);
        if front {
            q.priority.push_back(tenant);
        } else {
            q.background.push_back(tenant);
        }
        drop(q);
        self.gate.items.add_permits(1);
    }

    /// Queue a tenant and wait for the result of its next sync.
    async fn sync_queued(&self, tenant: Uuid, front: bool, force: bool) -> Result<ModuleSync> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.enqueue(tenant, front, force, Some(tx));
        rx.await.unwrap_or_else(|_| Err(BaseError::internal("the sync worker stopped")))
    }

    /// The workers of the queue, one per slot, started at the first use.
    fn start_workers(&self) {
        if self.gate.workers.swap(true, Ordering::SeqCst) {
            return;
        }
        for _ in 0..self.gate.slot_count {
            let store = self.clone();
            tokio::spawn(async move {
                loop {
                    // one permit per queued tenant: none is missed, however many arrive at once
                    match store.gate.items.acquire().await {
                        Ok(p) => p.forget(),
                        Err(_) => return,
                    }
                    let (tenant, force, waiters) = {
                        let mut q = store.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(t) = q.pop() else { continue };
                        let force = q.forced.remove(&t);
                        (t, force, q.waiters.remove(&t).unwrap_or_default())
                    };
                    // a stopping process starts no sync: the tenant stays as it is and the next
                    // start syncs it (each module in one transaction, the record at the end)
                    let Some(pass) = store.background_pass() else {
                        store.gate.queue.lock().unwrap_or_else(|e| e.into_inner()).running.remove(&tenant);
                        for w in waiters {
                            let _ = w.send(Err(syncing(tenant)));
                        }
                        continue;
                    };
                    let res = store.sync_modules_with(tenant, force).await;
                    drop(pass);
                    store.count_in_pass(tenant, &res);
                    match &res {
                        Err(e) => {
                            tracing::error!(%tenant, error = %e.error_id, description = %e.description, "module sync failed as a whole; the tenant stays closed and is tried again")
                        }
                        Ok(s) => {
                            for e in &s.failed {
                                tracing::error!(%tenant, error = %e.error_id, params = %serde_json::Value::Object(e.params.clone()), "module sync failed for a module; it stays held until a later sync succeeds (`POST /v1/operator/modules/sync`)");
                            }
                        }
                    }
                    let again = {
                        let mut q = store.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
                        q.running.remove(&tenant);
                        // someone asked while it ran: a fresh sync follows, at the front
                        let again = q.waiters.get(&tenant).is_some_and(|w| !w.is_empty()) && !q.queued.contains(&tenant);
                        if again {
                            q.queued.insert(tenant);
                            q.priority.push_back(tenant);
                        }
                        again
                    };
                    if again {
                        store.gate.items.add_permits(1);
                    }
                    for w in waiters {
                        let _ = w.send(res.clone());
                    }
                }
            });
        }
    }

    /// Queue every tenant whose sync for the running catalog is not complete (`force`: every
    /// tenant, also one a later container recorded for another catalog) and wait for all of
    /// them. Marks the background pass of this process as over.
    pub async fn sync_modules_all_with(&self, force: bool) -> Result<Vec<ModuleSync>> {
        let res = async {
            let tenants = self.tenant_ids().await?;
            let done: HashSet<Uuid> = if force {
                HashSet::new()
            } else {
                let c = self.client().await?;
                c.query("SELECT tenant_id FROM tenant_sync WHERE catalog=$1 AND state='complete'", &[&self.gate.catalog])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect()
            };
            let todo: Vec<Uuid> = tenants.into_iter().filter(|t| !done.contains(t)).collect();
            *self.gate.pass.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(Pass { waiting: todo.iter().copied().collect(), ..Default::default() });
            let mut waits = vec![];
            for t in todo {
                let (tx, rx) = tokio::sync::oneshot::channel();
                self.enqueue(t, false, force, Some(tx));
                waits.push((t, rx));
            }
            let mut out = vec![];
            for (t, rx) in waits {
                out.push(match rx.await {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => ModuleSync { tenant: t, failed: vec![e], ..Default::default() },
                    Err(_) => ModuleSync { tenant: t, failed: vec![BaseError::internal("the sync worker stopped")], ..Default::default() },
                });
            }
            // the deployments of drone forms of active modules (mandatory ones, or a package that
            // gained a drone form): requested once per tenant, module and form
            for t in self.tenant_ids().await? {
                if let Err(e) = self.ensure_deployments(t).await {
                    tracing::warn!(tenant = %t, error_id = %e.error_id, "deployments of drone forms not requested");
                }
            }
            // installs whose package arrived with this start become active
            if let Err(e) = self.settle_installs().await {
                tracing::warn!(error_id = %e.error_id, "installs not carried out");
            }
            Ok(out)
        }
        .await;
        *self.gate.pass.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.gate.background_done.store(true, Ordering::SeqCst);
        res
    }

    /// A tenant of the start pass finished its sync: done, or failed (as a whole, or with a
    /// module held).
    fn count_in_pass(&self, tenant: Uuid, res: &Result<ModuleSync>) {
        let mut p = self.gate.pass.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pass) = p.as_mut() else { return };
        if !pass.waiting.remove(&tenant) {
            return;
        }
        match res {
            Ok(s) if s.failed.is_empty() => pass.done += 1,
            _ => pass.failed += 1,
        }
    }

    /// While the start pass runs: how many of its tenants are synced (`done`), still waiting
    /// (`waiting`, the running ones included) and failed (`failed`); `None` once it is over.
    /// Read from this process's memory only (`GET /health` never touches the database).
    pub fn sync_progress(&self) -> Option<Value> {
        let p = self.gate.pass.lock().unwrap_or_else(|e| e.into_inner());
        p.as_ref().map(|p| json!({ "done": p.done, "waiting": p.waiting.len(), "failed": p.failed }))
    }

    /// How many tenants' last sync in this process failed as a whole or left a module held; a
    /// later sync of the tenant that succeeds takes it out again. From memory only.
    pub fn sync_failing(&self) -> usize {
        self.gate.troubled.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// A new tenant's first sync: through the queue, at the front.
    pub(crate) async fn sync_new_tenant(&self, tenant: Uuid) -> Result<ModuleSync> {
        self.sync_queued(tenant, true, false).await
    }

    /// An operator's sync of one tenant: through the queue, at the front, forced.
    pub async fn sync_modules_forced(&self, tenant: Uuid) -> Result<ModuleSync> {
        self.sync_queued(tenant, true, true).await
    }

    /// What a sync reported beyond its changes (frozen objects its hooks left out, objects missing
    /// what one of their types requires, parts whose whole's rights now reach them), kept with the tenant's record for the running catalog so
    /// that `upgrade-012` names it after the start synced the tenant. A sync that reported
    /// none of them leaves the kept report as it was. A failure to keep it is logged, the sync stays.
    async fn keep_sync_report(&self, tenant: Uuid, s: &ModuleSync) {
        if s.frozen_skipped.is_empty() && s.requires_unmet.is_empty() && s.parts_widened.is_empty() {
            return;
        }
        let report = serde_json::json!({"frozenSkipped": s.frozen_skipped, "requiresUnmet": s.requires_unmet, "partsWidened": s.parts_widened, "at": Utc::now().to_rfc3339()});
        let res = async {
            let c = self.client().await?;
            c.execute("UPDATE tenant_sync SET report=$3 WHERE tenant_id=$1 AND catalog=$2", &[&tenant, &self.gate.catalog, &report])
                .await
                .map_err(db)?;
            Ok::<_, BaseError>(())
        }
        .await;
        if let Err(e) = res {
            tracing::warn!(%tenant, error = %e.description, "the report of a module sync (frozenSkipped, requiresUnmet, partsWidened) could not be kept");
        }
    }

    /// A tenant's sync right here (tests, tools): `sync_modules_with` without force.
    pub async fn sync_modules(&self, tenant: Uuid) -> Result<ModuleSync> {
        self.sync_modules_with(tenant, false).await
    }

    /// The one way into a tenant's sync: a slot of this process, then the tenant's sync lock for
    /// the whole sync (`sync_tenant_locked`). A failure as a whole is counted for the tenant
    /// (retry pauses, alarm, strikes of a module), a success clears it.
    pub async fn sync_modules_with(&self, tenant: Uuid, force: bool) -> Result<ModuleSync> {
        let permit = self.gate.slots.clone().acquire_owned().await.expect("the sync slots are never closed");
        let now = self.gate.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.gate.peak.fetch_max(now, Ordering::SeqCst);
        let slot = Slot { gate: &self.gate, _permit: permit };
        let res = self.sync_tenant_locked(tenant, force).await;
        drop(slot);
        {
            let mut t = self.gate.troubled.lock().unwrap_or_else(|e| e.into_inner());
            match &res {
                Ok(s) if s.failed.is_empty() => {
                    t.remove(&tenant);
                }
                // waiting for another instance's sync of the tenant says nothing about it
                Err(e) if e.error_id == LOCK_TIMEOUT_ID => {}
                _ => {
                    t.insert(tenant);
                }
            }
        }
        let Err(e) = &res else {
            self.gate.failing.lock().unwrap_or_else(|e| e.into_inner()).remove(&tenant);
            self.gate.reclaimed(tenant);
            if let Ok(s) = &res {
                self.keep_sync_report(tenant, s).await;
            }
            return res;
        };
        // waiting for another instance's sync of the tenant is not a failure of this one
        let waiting = e.error_id == LOCK_TIMEOUT_ID;
        // a failed retry of held modules leaves an open tenant open
        let open = !waiting && self.tenant_synced(tenant).await.unwrap_or(false);
        let mut f = self.gate.failing.lock().unwrap_or_else(|e| e.into_inner());
        let prev = f.get(&tenant).cloned();
        let (count, waits) = match &prev {
            Some(p) if waiting => (p.count, p.waits + 1),
            Some(p) => (p.count + 1, 0),
            None if waiting => (0, 1),
            None => (1, 0),
        };
        let module = e.params.get("module").and_then(Value::as_str).map(str::to_string);
        let module_count = match &prev {
            _ if module.is_none() => prev.as_ref().map(|p| p.module_count).unwrap_or(0),
            Some(p) if p.module == module => p.module_count + 1,
            _ => 1,
        };
        let module = module.or_else(|| prev.as_ref().and_then(|p| p.module.clone()));
        let since = prev.map(|p| p.since).unwrap_or_else(Utc::now);
        f.insert(tenant, Failing { at: Instant::now(), since, count, waits, open, module, module_count, error: e.clone() });
        drop(f);
        if waiting && waits >= ALARM_AFTER {
            tracing::warn!(alarm = "module_sync.waiting", %tenant, waits, "the module sync of a tenant keeps waiting for another instance's sync of it (its lock is held longer than I3CM_MODULE_SYNC_LOCK_TIMEOUT); the tenant stays closed until that sync ends");
        } else if !waiting && open && count >= ALARM_AFTER {
            tracing::warn!(%tenant, failures = count, error = %e.error_id, description = %e.description, "the retry of a tenant's held modules keeps failing as a whole; the tenant stays open, its held modules stay held");
        } else if !waiting && count >= ALARM_AFTER {
            tracing::error!(alarm = "module_sync.failing", %tenant, failures = count, error = %e.error_id, description = %e.description, "the module sync of a tenant keeps failing as a whole; the tenant stays closed (`GET /v1/operator/modules/sync`)");
        }
        res
    }

    /// Whether a whole failure in this module has come `STRIKES` times in a row: the next one
    /// holds the module instead, so that the tenant opens.
    pub(crate) fn struck_out(&self, tenant: Uuid, module: &str) -> bool {
        self.gate
            .failing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&tenant)
            .is_some_and(|f| f.module.as_deref() == Some(module) && f.module_count >= STRIKES)
    }

    /// Take the tenant's sync lock in the lock transaction, waiting at most the lock timeout.
    pub(crate) async fn take_sync_lock(&self, lock: &tokio_postgres::Transaction<'_>, tenant: Uuid) -> Result<()> {
        let secs = self.gate.lock_timeout_secs.load(Ordering::SeqCst);
        lock.batch_execute(&format!("SET LOCAL lock_timeout = '{secs}s'")).await.map_err(db)?;
        match lock.execute(SYNC_LOCK_SQL, &[&tenant]).await {
            Ok(_) => {}
            Err(e) => {
                let e = db(e);
                // a lock timeout is `order.retry` for orders; here it is the sync's own
                return Err(if e.error_id == "order.retry" { lock_timeout(tenant, secs) } else { e });
            }
        }
        lock.batch_execute("SET LOCAL lock_timeout = DEFAULT").await.map_err(db)?;
        Ok(())
    }

    /// Set how long a sync waits for a tenant's lock (seconds, at least 1; tests, tools).
    pub fn set_sync_lock_timeout(&self, secs: u64) {
        self.gate.lock_timeout_secs.store(secs.max(1), Ordering::SeqCst);
    }

    /// Whether the tenant is superseded for this instance (read under the tenant's lock).
    pub(crate) fn is_superseded(&self, rows: &[SyncRow]) -> bool {
        superseded(rows, &self.gate.catalog, self.gate.generation())
    }

    /// How many syncs may run at a time in this process, and the most that ran at once so far
    /// (operators and tests).
    pub fn sync_slots(&self) -> (usize, usize) {
        (self.gate.slot_count, self.gate.peak.load(Ordering::SeqCst))
    }

    /// The sync state of this process (`GET /v1/operator/modules/sync`): slots, the queue, and
    /// the tenants whose syncs fail as a whole (`alarm` from the third failure in a row).
    pub fn sync_status(&self) -> Value {
        let q = self.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
        let (queued_first, queued, running) = (q.priority.len(), q.background.len(), q.running.len());
        drop(q);
        let reclaiming = self.gate.reclaiming.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let failing: Vec<Value> = self
            .gate
            .failing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(t, f)| {
                json!({ "tenant": t, "failures": f.count, "waits": f.waits, "tenantOpen": f.open, "since": f.since, "module": f.module, "error": f.error,
                        "alarm": !f.open && (f.count >= ALARM_AFTER || f.waits >= ALARM_AFTER), "reclaiming": reclaiming.contains(t) })
            })
            .collect();
        let live: serde_json::Map<String, Value> =
            self.gate.live.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        json!({
            "catalog": self.gate.catalog,
            "generation": self.gate.generation(),
            "liveInstances": live,
            "supersededTenants": self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).len(),
            // this container runs an older module state than a live one for some tenants
            "stale": !self.gate.superseded.lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
            "graceSeconds": self.gate.grace_secs.load(Ordering::SeqCst),
            "reclaiming": reclaiming.len(),
            "slots": self.gate.slot_count,
            "peak": self.gate.peak.load(Ordering::SeqCst),
            "running": running,
            "queuedRequested": queued_first,
            "queuedBackground": queued,
            "backgroundDone": self.gate.background_done.load(Ordering::SeqCst),
            "failing": failing,
        })
    }

    /// Record a tenant's sync for the running catalog inside the transaction that holds the
    /// tenant's sync lock: its state, this process's generation (never lowered; none for a tool), the
    /// modules it left failed (held until a later sync succeeds). The rows of other catalogs
    /// become `stale`; rows of catalogs not synced for `KEEP_DAYS` go.
    pub(crate) async fn record_sync_on<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        failed: &[(String, String)],
        complete: bool,
    ) -> Result<()> {
        let state = if complete { "complete" } else { "held_modules" };
        let generation = self.gate.generation();
        c.execute(
            "INSERT INTO tenant_sync (tenant_id, catalog, complete, state, generation) VALUES ($1,$2,$3,$4,$5) \
             ON CONFLICT (tenant_id, catalog) DO UPDATE SET complete=EXCLUDED.complete, state=EXCLUDED.state, synced_at=now(), \
             generation=GREATEST(tenant_sync.generation, EXCLUDED.generation)",
            &[&tenant, &self.gate.catalog, &complete, &state, &generation],
        )
        .await
        .map_err(db)?;
        c.execute(
            "UPDATE tenant_sync SET state='stale', complete=false WHERE tenant_id=$1 AND catalog<>$2 AND state<>'stale'",
            &[&tenant, &self.gate.catalog],
        )
        .await
        .map_err(db)?;
        c.execute(
            "DELETE FROM tenant_sync WHERE tenant_id=$1 AND catalog<>$2 AND synced_at < now() - make_interval(days => $3)",
            &[&tenant, &self.gate.catalog, &KEEP_DAYS],
        )
        .await
        .map_err(db)?;
        c.execute(
            "DELETE FROM module_held h WHERE h.tenant_id=$1 AND (h.catalog=$2 OR NOT EXISTS (SELECT 1 FROM tenant_sync s WHERE s.tenant_id=h.tenant_id AND s.catalog=h.catalog))",
            &[&tenant, &self.gate.catalog],
        )
        .await
        .map_err(db)?;
        for (module, error) in failed {
            c.execute(
                "INSERT INTO module_held (tenant_id, catalog, module, error_id) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                &[&tenant, &self.gate.catalog, module, error],
            )
            .await
            .map_err(db)?;
        }
        Ok(())
    }

    /// This process sees the tenant open (after its record committed, or found so).
    pub(crate) fn note_open(&self, tenant: Uuid, held: bool) {
        self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant, (Instant::now(), held));
    }

    /// Release a module held for the running catalog, inside that module's own sync transaction
    /// (rolled back with it when the module fails again); whether it was held.
    pub(crate) async fn release_held_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<bool> {
        Ok(c.execute("DELETE FROM module_held WHERE tenant_id=$1 AND catalog=$2 AND module=$3", &[&tenant, &self.gate.catalog, &module])
            .await
            .map_err(db)?
            > 0)
    }

    /// Whether the last sync of the running catalog left a module failed in a tenant.
    pub async fn module_held_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<bool> {
        Ok(c.query_opt(
            "SELECT 1 FROM module_held WHERE tenant_id=$1 AND catalog=$2 AND module=$3",
            &[&tenant, &self.gate.catalog, &module],
        )
        .await
        .map_err(db)?
        .is_some())
    }

    /// Whether a module cannot run in a tenant (`module.upgrade_pending`): its lifecycle hooks did
    /// not run for its installed version, or the last sync left it failed. The second value says
    /// whether a `false` may be remembered: only for a module active in the tenant with its
    /// version recorded (a module not active yet may be activated by another container).
    pub async fn module_blocked_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<(bool, bool)> {
        if self.module_held_on(c, tenant, module).await? {
            return Ok((true, false));
        }
        if self.lifecycle_pending_on(c, tenant, module).await? {
            return Ok((true, false));
        }
        let active = self.default_module_on(c, tenant, module).await?
            || c.query_opt("SELECT 1 FROM module_active WHERE tenant_id=$1 AND name=$2", &[&tenant, &module]).await.map_err(db)?.is_some();
        Ok((false, active))
    }

    /// Whether a module in a tenant cannot run: the tenant is not open yet, or the module is
    /// blocked there (scheduler: skip, not fail).
    pub async fn module_held(&self, tenant: Uuid, module: &str) -> Result<bool> {
        if !self.tenant_synced(tenant).await? {
            return Ok(true);
        }
        let c = self.client().await?;
        Ok(self.module_blocked_on(&**c, tenant, module).await?.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dbe(sqlstate: Option<&str>) -> BaseError {
        let e = BaseError::internal("database: x");
        match sqlstate {
            Some(s) => e.with("sqlstate", s),
            None => e,
        }
    }

    #[test]
    fn only_faults_of_the_database_or_connection_fail_a_sync_as_a_whole() {
        for s in ["08006", "40001", "53300", "57P01", "57P03", "58030", "XX000"] {
            assert!(whole_sync_failure(&dbe(Some(s))), "{s}");
        }
        assert!(whole_sync_failure(&dbe(None)), "connection lost");
        assert!(whole_sync_failure(&BaseError::internal("pool: Timeout")));
        assert!(whole_sync_failure(&lock_timeout(Uuid::nil(), 30)));
        for s in ["23514", "23503", "22P02", "P0001", "42P01", "57014"] {
            assert!(!whole_sync_failure(&dbe(Some(s))), "{s}: the module's own");
        }
        assert!(!whole_sync_failure(&BaseError::invalid("profile.foreign_room", "x")));
        assert!(!whole_sync_failure(&BaseError::conflict("order.retry", "x")), "an order to repeat is the module's");
        assert!(!whole_sync_failure(&syncing(Uuid::nil())), "unavailable from a module path is the module's");
    }

    fn row(catalog: &str, state: &str, generation: Option<i64>, live_later: bool) -> SyncRow {
        SyncRow { catalog: catalog.into(), state: state.into(), generation, live_later }
    }

    #[test]
    fn only_faults_a_module_can_cause_strike_it() {
        for s in ["40001", "40P02", "58030", "XX000"] {
            assert!(strikes_module(&dbe(Some(s))), "{s}");
        }
        for s in ["08006", "53300", "57P01"] {
            assert!(!strikes_module(&dbe(Some(s))), "{s}: not the module's");
        }
        assert!(!strikes_module(&dbe(None)), "connection lost");
        assert!(!strikes_module(&BaseError::internal("pool: Timeout")), "a full pool");
        assert!(!strikes_module(&lock_timeout(Uuid::nil(), 30)), "waiting for another instance");
        assert!(!strikes_module(&dbe(Some("23514"))), "not a whole failure at all");
    }

    #[test]
    fn the_live_instance_started_last_decides() {
        use Standing::*;
        // X (g=1) synced, Y (g=3) synced after and is live: X's row stale
        let rows = vec![row("x", "stale", Some(1), false), row("y", "held_modules", Some(3), true)];
        assert_eq!(open_for(&rows, "x", Some(2)), Superseded, "X2, started before Y: serves as Y left it");
        assert_eq!(open_for(&rows, "x", Some(4)), Closed, "X3, started after Y (a rollback): brings it back");
        assert_eq!(open_for(&rows, "y", Some(3)), Held);
        // Y is gone and its grace ended: X2 serves the tenant as it is and brings it back to X in
        // the background (no answer `tenant.syncing` in between)
        let rows = vec![row("x", "stale", Some(1), false), row("y", "complete", Some(3), false)];
        assert_eq!(open_for(&rows, "x", Some(2)), Reclaim, "no instance of the later catalog live or within its grace");
        assert!(Reclaim.open());
        // a process that does not serve is never superseded, and rows without a generation are oldest
        let rows = vec![row("x", "stale", Some(1), false), row("y", "complete", Some(3), true)];
        assert_eq!(open_for(&rows, "x", None), Closed);
        let rows = vec![row("x", "stale", None, false), row("y", "complete", None, true)];
        assert_eq!(open_for(&rows, "x", Some(1)), Closed);
        // a new tenant recorded by the command line (no generation): a serving instance syncs it
        assert_eq!(open_for(&[row("cli", "complete", None, false)], "y", Some(5)), Closed);
        assert_eq!(open_for(&[], "y", Some(5)), Closed);
        // a tenant created by a later live instance: an older one serves it
        assert_eq!(open_for(&[row("y", "complete", Some(7), true)], "x", Some(5)), Superseded);
        // ties among rows without a generation are broken the same way everywhere
        let a = vec![row("a", "stale", None, false), row("b", "stale", None, false)];
        let b = vec![row("b", "stale", None, false), row("a", "stale", None, false)];
        assert_eq!(superseded(&a, "c", Some(1)), superseded(&b, "c", Some(1)));
    }

    #[test]
    fn the_background_lane_gets_every_fourth_turn() {
        let mut q = Queue::default();
        let p: Vec<Uuid> = (0..8).map(|_| Uuid::new_v4()).collect();
        let b: Vec<Uuid> = (0..2).map(|_| Uuid::new_v4()).collect();
        for t in &p {
            q.queued.insert(*t);
            q.priority.push_back(*t);
        }
        for t in &b {
            q.queued.insert(*t);
            q.background.push_back(*t);
        }
        let order: Vec<Uuid> = std::iter::from_fn(|| q.pop()).collect();
        assert_eq!(order.len(), 10);
        assert_eq!(order[3], b[0], "{order:?}");
        assert_eq!(order[7], b[1], "{order:?}");
        assert_eq!(&order[..3], &p[..3]);
    }

    #[test]
    fn slots_leave_a_reserve_of_the_pool() {
        assert_eq!(slots_for(16, None), 4);
        assert_eq!(slots_for(9, None), 2);
        assert_eq!(slots_for(4, None), 1);
        assert_eq!(slots_for(16, Some(10)), 4, "capped");
        assert_eq!(slots_for(16, Some(2)), 2);
        // without a setting as many as the pool allows: (32 - 3) / 3 with the default pool
        assert_eq!(slots_for(32, None), 9);
        assert_eq!(slots_for(64, Some(8)), 8);
    }

    #[test]
    fn an_unreadable_sync_setting_stops_the_start() {
        assert_eq!(parse_parallel(None, None).unwrap(), None);
        assert_eq!(parse_parallel(Some(""), Some(" ")).unwrap(), None, "empty counts as not set");
        assert_eq!(parse_parallel(Some(" 6 "), None).unwrap(), Some(6));
        assert_eq!(parse_parallel(Some("6"), Some("12")).unwrap(), Some(6), "the new name counts");
        assert_eq!(parse_parallel(None, Some("12")).unwrap(), Some(12));
        for bad in ["eight", "0", "-1", "4.5"] {
            let e = parse_parallel(Some(bad), Some("12")).unwrap_err();
            assert_eq!(e.error_id, "config.bad_value", "{bad}");
            assert_eq!(e.params["setting"], "I3CM_SYNC_PARALLEL");
        }
        assert_eq!(parse_parallel(None, Some("x")).unwrap_err().params["setting"], "I3CM_MODULE_SYNC_SLOTS");
    }
}

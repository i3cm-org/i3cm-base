//! The tenant sync gate: a tenant answers only once the module sync of the running catalog ran
//! in it (profiles, rights, carriers, lifecycle hooks). Until then every tenant request is
//! `tenant.syncing` (503 with `Retry-After`), and the first such request queues a sync of that
//! tenant ahead of the background sync of all tenants.
//!
//! **One entry point.** Every sync, whoever asks for it (the start pass, a request, the
//! scheduler, the operator, a new tenant), runs through `Store::sync_modules`: it takes one of
//! the process's slots, then the tenant's sync lock (a PostgreSQL advisory lock held for the
//! whole sync, record included), reads the tenant's rooms and modules after the lock, syncs
//! module by module and records the result before it lets go of the lock. Two containers never
//! interleave their syncs of one tenant, whatever their catalogs.
//!
//! **One queue.** The syncs a process starts by itself go through one queue with two lanes:
//! requested tenants first, then the background pass. As many workers as slots take from it;
//! nothing waits in line for a slot but the workers themselves (and direct calls). A tenant is
//! queued once; a request moves it from the background lane to the front.
//!
//! **What "synced" means** is stored per tenant and catalog (`tenant_sync.state`):
//! - `complete`: every module synced;
//! - `held_modules`: the tenant is open, but modules that failed are held (`module_held`) and
//!   answer `module.upgrade_pending` until a later sync succeeds;
//! - `stale`: a container of another catalog synced the tenant since.
//!
//! A tenant is open for a container when its own row is `complete` or `held_modules`, or when
//! it is `stale` but this process itself synced the tenant since it started: a container that
//! already serves a tenant keeps serving it through a rolling deploy (no back and forth between
//! two catalogs), while a container that starts later (a rollback) brings it back to its own
//! catalog first. What a process saw open is remembered for at most `OPEN_TTL`, so it sees a
//! row changed by another container within that time.
//!
//! **What fails a sync as a whole** is a fault of the database or the connection, which another
//! try may not meet (SQLSTATE classes 08, 40, 53, 57, a pool timeout): nothing is recorded, the
//! tenant stays closed and is tried again. Everything else (module code, definitions, any other
//! database error) fails only the module it happened in.

use crate::context::db;
use crate::tenant::ModuleSync;
use crate::Store;
use i3cm_core::{BaseError, ErrorKind, Model, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Seconds a caller is asked to wait before it repeats a request to a tenant still syncing.
pub const RETRY_AFTER_SECS: u64 = 5;

/// How long a process trusts that a tenant it saw open is still open.
pub const OPEN_TTL: Duration = Duration::from_secs(5);

/// A tenant whose sync failed as a whole is not queued again by a request for this long, counted
/// from the end of the failed sync.
const RETRY_PAUSE: Duration = Duration::from_secs(5);

/// The scheduler queues a tenant still closed at most this often, counted from the end of its
/// last failed sync.
const NUDGE_PAUSE: Duration = Duration::from_secs(300);

/// After this many syncs of a tenant failed as a whole in a row, the failure is an alarm.
const ALARM_AFTER: u32 = 3;

/// Rows of catalogs not synced for this long are removed when the tenant is synced.
const KEEP_DAYS: i32 = 30;

/// The advisory lock of a tenant's sync (also taken by tests to hold a sync).
pub const SYNC_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(hashtextextended('i3cm-sync:' || ($1::uuid)::text, 0))";

#[derive(Default)]
struct Queue {
    priority: VecDeque<Uuid>,
    background: VecDeque<Uuid>,
    queued: HashSet<Uuid>,
    running: HashSet<Uuid>,
    /// Callers waiting for a queued tenant's result (the background pass, the operator).
    waiters: HashMap<Uuid, Vec<tokio::sync::oneshot::Sender<Result<ModuleSync>>>>,
}

/// A tenant whose last syncs failed as a whole: when the last one ended, how many in a row, why.
#[derive(Clone)]
struct Failing {
    at: Instant,
    since: chrono::DateTime<chrono::Utc>,
    count: u32,
    error: BaseError,
}

/// Per process: the catalog's fingerprint, what was seen open, the queue, the slots.
pub(crate) struct SyncGate {
    pub(crate) catalog: String,
    open: Mutex<HashMap<Uuid, Instant>>,
    /// Tenants this process synced itself since it started.
    synced_here: Mutex<HashSet<Uuid>>,
    failing: Mutex<HashMap<Uuid, Failing>>,
    queue: Mutex<Queue>,
    wake: tokio::sync::Notify,
    workers: AtomicBool,
    background_done: AtomicBool,
    slots: Arc<tokio::sync::Semaphore>,
    pub(crate) slot_count: usize,
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl SyncGate {
    /// `slots`: how many syncs run at a time in this process.
    pub(crate) fn new(model: &Model, slots: usize) -> Self {
        let slots = slots.max(1);
        SyncGate {
            catalog: fingerprint(model),
            open: Default::default(),
            synced_here: Default::default(),
            failing: Default::default(),
            queue: Default::default(),
            wake: tokio::sync::Notify::new(),
            workers: AtomicBool::new(false),
            background_done: AtomicBool::new(false),
            slots: Arc::new(tokio::sync::Semaphore::new(slots)),
            slot_count: slots,
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }
    }
}

/// The running catalog: kernel version and build revision (when the build names one), every
/// definition of the catalog and the checked module code. A changed revision or module code
/// syncs again, also under the same version.
fn fingerprint(model: &Model) -> String {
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

/// Whether an error ends a sync as a whole rather than one module's part of it: no connection in
/// time, a connection lost, or a database fault another try may not meet (SQLSTATE classes 08
/// connection, 40 transaction rollback, 53 insufficient resources, 57 operator intervention).
/// Every other error, also any other database error, is the module's own.
pub(crate) fn whole_sync_failure(e: &BaseError) -> bool {
    if e.kind == ErrorKind::Unavailable || e.error_id == "order.retry" {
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
        Some(s) => ["08", "40", "53", "57"].iter().any(|c| s.starts_with(c)),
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

/// How a tenant stands for the running catalog, as stored.
fn open_state(state: Option<&str>, synced_here: bool) -> bool {
    match state {
        Some("complete" | "held_modules") => true,
        Some("stale") => synced_here,
        _ => false,
    }
}

impl Store {
    /// Whether a tenant is open for requests. A tenant not yet open is queued for a sync ahead
    /// of the background pass (unless its last sync failed as a whole a moment ago).
    pub async fn tenant_open(&self, tenant: Uuid) -> Result<bool> {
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
        if self.seen_open(tenant) {
            return Ok(true);
        }
        let c = self.client().await?;
        self.tenant_synced_on(&**c, tenant).await
    }

    fn seen_open(&self, tenant: Uuid) -> bool {
        self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).get(&tenant).is_some_and(|t| t.elapsed() < OPEN_TTL)
    }

    /// `tenant_synced` on a given connection.
    pub async fn tenant_synced_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid) -> Result<bool> {
        if self.seen_open(tenant) {
            return Ok(true);
        }
        let state: Option<String> =
            c.query_opt("SELECT state FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2", &[&tenant, &self.gate.catalog]).await.map_err(db)?.map(|r| r.get(0));
        let here = self.gate.synced_here.lock().unwrap_or_else(|e| e.into_inner()).contains(&tenant);
        let open = open_state(state.as_deref(), here);
        let mut seen = self.gate.open.lock().unwrap_or_else(|e| e.into_inner());
        if open {
            seen.insert(tenant, Instant::now());
        } else {
            seen.remove(&tenant);
        }
        Ok(open)
    }

    /// `Ok` for an open tenant, else `tenant.syncing` (and the tenant is queued first).
    pub async fn tenant_gate(&self, tenant: Uuid) -> Result<()> {
        if self.tenant_open(tenant).await? {
            Ok(())
        } else {
            Err(syncing(tenant))
        }
    }

    /// A request met the tenant closed: queue it at the front, unless it is queued there or
    /// running already, or its last sync failed as a whole less than `RETRY_PAUSE` ago.
    fn request_sync(&self, tenant: Uuid) {
        if self.failed_within(tenant, RETRY_PAUSE) {
            return;
        }
        self.enqueue(tenant, true, None);
    }

    /// The scheduler found a tenant still closed. Once the background pass of this process is
    /// over, it is queued (behind requested tenants), at most every `NUDGE_PAUSE` after a sync of
    /// it failed as a whole; before that, the background pass will reach it.
    pub fn nudge_sync(&self, tenant: Uuid) {
        if !self.gate.background_done.load(Ordering::SeqCst) || self.failed_within(tenant, NUDGE_PAUSE) {
            return;
        }
        self.enqueue(tenant, false, None);
    }

    fn failed_within(&self, tenant: Uuid, pause: Duration) -> bool {
        self.gate.failing.lock().unwrap_or_else(|e| e.into_inner()).get(&tenant).is_some_and(|f| f.at.elapsed() < pause)
    }

    /// Queue a tenant (once); `front`: the lane of requested tenants. A waiter gets the result
    /// of the sync that runs next for the tenant (also one running already).
    fn enqueue(&self, tenant: Uuid, front: bool, waiter: Option<tokio::sync::oneshot::Sender<Result<ModuleSync>>>) {
        self.start_workers();
        let mut q = self.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = waiter {
            q.waiters.entry(tenant).or_default().push(w);
        }
        if q.running.contains(&tenant) {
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
        self.gate.wake.notify_one();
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
                    let next = {
                        let mut q = store.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
                        let t = q.priority.pop_front().or_else(|| q.background.pop_front());
                        if let Some(t) = t {
                            q.queued.remove(&t);
                            q.running.insert(t);
                        }
                        t
                    };
                    let Some(tenant) = next else {
                        store.gate.wake.notified().await;
                        continue;
                    };
                    let res = store.sync_modules(tenant).await;
                    match &res {
                        Err(e) => tracing::error!(%tenant, error = %e.error_id, description = %e.description, "module sync failed as a whole; the tenant stays closed and is tried again"),
                        Ok(s) => {
                            for e in &s.failed {
                                tracing::error!(%tenant, error = %e.error_id, params = %serde_json::Value::Object(e.params.clone()), "module sync failed for a module; it stays held until a later sync succeeds (`POST /v1/operator/modules/sync`)");
                            }
                        }
                    }
                    let waiters = {
                        let mut q = store.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
                        q.running.remove(&tenant);
                        q.waiters.remove(&tenant).unwrap_or_default()
                    };
                    for w in waiters {
                        let _ = w.send(res.clone());
                    }
                }
            });
        }
    }

    /// Queue every tenant whose sync for the running catalog is not complete (`force`: every
    /// tenant) in the background lane and wait for all of them. Marks the background pass of
    /// this process as over.
    pub async fn sync_modules_all_with(&self, force: bool) -> Result<Vec<ModuleSync>> {
        let res = async {
            let tenants = self.tenant_ids().await?;
            let done: HashSet<Uuid> = if force {
                HashSet::new()
            } else {
                let c = self.client().await?;
                c.query("SELECT tenant_id FROM tenant_sync WHERE catalog=$1 AND state='complete'", &[&self.gate.catalog]).await.map_err(db)?.iter().map(|r| r.get(0)).collect()
            };
            let mut waits = vec![];
            for t in tenants.into_iter().filter(|t| !done.contains(t)) {
                let (tx, rx) = tokio::sync::oneshot::channel();
                self.enqueue(t, false, Some(tx));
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
            Ok(out)
        }
        .await;
        self.gate.background_done.store(true, Ordering::SeqCst);
        res
    }

    /// The one way into a tenant's sync: a slot of this process, then the tenant's sync lock for
    /// the whole sync (`sync_tenant_locked`). A failure as a whole is counted for the tenant
    /// (retry pauses, alarm), a success clears it.
    pub async fn sync_modules(&self, tenant: Uuid) -> Result<ModuleSync> {
        let permit = self.gate.slots.clone().acquire_owned().await.expect("the sync slots are never closed");
        let now = self.gate.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.gate.peak.fetch_max(now, Ordering::SeqCst);
        let slot = Slot { gate: &self.gate, _permit: permit };
        let res = self.sync_tenant_locked(tenant).await;
        drop(slot);
        let mut f = self.gate.failing.lock().unwrap_or_else(|e| e.into_inner());
        match &res {
            Ok(_) => {
                f.remove(&tenant);
            }
            Err(e) => {
                let prev = f.get(&tenant).cloned();
                let count = prev.as_ref().map(|p| p.count).unwrap_or(0) + 1;
                let since = prev.map(|p| p.since).unwrap_or_else(chrono::Utc::now);
                f.insert(tenant, Failing { at: Instant::now(), since, count, error: e.clone() });
                if count >= ALARM_AFTER {
                    tracing::error!(alarm = "module_sync.failing", %tenant, failures = count, error = %e.error_id, description = %e.description, "the module sync of a tenant keeps failing as a whole; the tenant stays closed (`GET /v1/operator/modules/sync`)");
                }
            }
        }
        res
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
        let failing: Vec<Value> = self
            .gate
            .failing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(t, f)| json!({ "tenant": t, "failures": f.count, "since": f.since, "error": f.error, "alarm": f.count >= ALARM_AFTER }))
            .collect();
        json!({
            "catalog": self.gate.catalog,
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
    /// tenant's sync lock: its state, the modules it left failed (held until a later sync
    /// succeeds). The rows of other catalogs become `stale`; rows of catalogs not synced for
    /// `KEEP_DAYS` go.
    pub(crate) async fn record_sync_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, failed: &[(String, String)], complete: bool) -> Result<()> {
        let state = if complete { "complete" } else { "held_modules" };
        c.execute(
            "INSERT INTO tenant_sync (tenant_id, catalog, complete, state) VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id, catalog) DO UPDATE SET complete=EXCLUDED.complete, state=EXCLUDED.state, synced_at=now()",
            &[&tenant, &self.gate.catalog, &complete, &state],
        )
        .await
        .map_err(db)?;
        c.execute("UPDATE tenant_sync SET state='stale', complete=false WHERE tenant_id=$1 AND catalog<>$2 AND state<>'stale'", &[&tenant, &self.gate.catalog]).await.map_err(db)?;
        c.execute("DELETE FROM tenant_sync WHERE tenant_id=$1 AND catalog<>$2 AND synced_at < now() - make_interval(days => $3)", &[&tenant, &self.gate.catalog, &KEEP_DAYS]).await.map_err(db)?;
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

    /// After the record committed: this process synced the tenant and sees it open.
    pub(crate) fn note_synced(&self, tenant: Uuid) {
        self.gate.synced_here.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant);
        self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant, Instant::now());
    }

    /// Release a module held for the running catalog, inside that module's own sync transaction
    /// (rolled back with it when the module fails again); whether it was held.
    pub(crate) async fn release_held_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<bool> {
        Ok(c.execute("DELETE FROM module_held WHERE tenant_id=$1 AND catalog=$2 AND module=$3", &[&tenant, &self.gate.catalog, &module]).await.map_err(db)? > 0)
    }

    /// Whether the last sync of the running catalog left a module failed in a tenant.
    pub async fn module_held_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<bool> {
        Ok(c.query_opt("SELECT 1 FROM module_held WHERE tenant_id=$1 AND catalog=$2 AND module=$3", &[&tenant, &self.gate.catalog, &module])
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
        let active = self.model.is_default_module(module)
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
        for s in ["08006", "40001", "53300", "57P01"] {
            assert!(whole_sync_failure(&dbe(Some(s))), "{s}");
        }
        assert!(whole_sync_failure(&dbe(None)), "connection lost");
        assert!(whole_sync_failure(&BaseError::internal("pool: Timeout")));
        for s in ["23514", "23503", "22P02", "P0001", "42P01"] {
            assert!(!whole_sync_failure(&dbe(Some(s))), "{s}: the module's own");
        }
        assert!(!whole_sync_failure(&BaseError::invalid("profile.foreign_room", "x")));
    }

    #[test]
    fn a_stale_row_opens_only_for_the_process_that_synced_the_tenant() {
        assert!(open_state(Some("complete"), false));
        assert!(open_state(Some("held_modules"), false));
        assert!(!open_state(Some("stale"), false));
        assert!(open_state(Some("stale"), true));
        assert!(!open_state(None, true));
    }
}

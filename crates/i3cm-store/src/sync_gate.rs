//! The tenant sync gate: a tenant answers only once the module sync of the running catalog ran
//! in it (profiles, rights, carriers, lifecycle hooks). Until then every tenant request is
//! `tenant.syncing` (503 with `Retry-After`), and the first such request starts a sync of that
//! tenant at once, ahead of the background sync of all tenants.
//!
//! What counts as "synced" is stored per tenant and catalog (`tenant_sync`): several containers
//! of a rolling deploy each find their own catalog there, so an older container does not close a
//! tenant again that a newer one opened. A sync marks the rows of the other catalogs incomplete,
//! so a container of another catalog that starts later syncs the tenant back to its own.
//!
//! A tenant whose sync left a module failed (a refusing lifecycle hook, a profile naming a room
//! that does not exist) opens all the same; that module is recorded as held for the catalog
//! (`module_held`) and stays blocked (`module.upgrade_pending`), its operations, hooks and calls
//! alike, until a later sync succeeds. A sync that failed as a whole (no database connection in
//! time, a database error) records nothing: the tenant stays closed and is tried again.
//!
//! All syncs of a process, priority and background alike, share a fixed number of slots, each
//! holding a connection or two while it runs; the others wait in line for one.

use crate::context::db;
use crate::Store;
use i3cm_core::{BaseError, ErrorKind, Model, Result};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Seconds a caller is asked to wait before it repeats a request to a tenant still syncing.
pub const RETRY_AFTER_SECS: u64 = 5;

/// A priority sync that failed as a whole is not started again for this long.
const RETRY_PAUSE: Duration = Duration::from_secs(5);

/// The scheduler asks for the sync of a tenant still closed at most this often.
const NUDGE_PAUSE: Duration = Duration::from_secs(300);

/// Per process: the catalog's fingerprint, the tenants seen open, the syncs running here, the
/// slots they share.
pub(crate) struct SyncGate {
    pub(crate) catalog: String,
    open: Mutex<HashSet<Uuid>>,
    running: Mutex<HashSet<Uuid>>,
    tried: Mutex<HashMap<Uuid, Instant>>,
    nudged: Mutex<HashMap<Uuid, Instant>>,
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
            running: Default::default(),
            tried: Default::default(),
            nudged: Default::default(),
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

/// Whether an error ends a sync as a whole rather than one module's part of it: the database
/// could not be reached in time, or failed (another try may succeed). Errors of module code and
/// of the definitions are a module's own.
pub(crate) fn whole_sync_failure(e: &BaseError) -> bool {
    (e.kind == ErrorKind::Internal && e.error_id == "internal" && (e.description.starts_with("pool:") || e.description.starts_with("database:")))
        || e.kind == ErrorKind::Unavailable
        || e.error_id == "order.retry"
}

/// Marks a tenant as running a sync in this process; removed on drop.
pub(crate) struct Running<'a> {
    gate: &'a SyncGate,
    tenant: Uuid,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.gate.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.tenant);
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
    /// Whether a tenant is open for requests: its module sync ran for the running catalog (here
    /// or in another container). A tenant not yet open starts a priority sync of its own.
    pub async fn tenant_open(&self, tenant: Uuid) -> Result<bool> {
        let open = self.tenant_synced(tenant).await?;
        if !open {
            self.start_priority_sync(tenant);
        }
        Ok(open)
    }

    /// Whether a tenant is open, without starting a sync (scheduler: a pass over all tenants
    /// must not start a sync for each; the background sync and requests do that).
    pub async fn tenant_synced(&self, tenant: Uuid) -> Result<bool> {
        if self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).contains(&tenant) {
            return Ok(true);
        }
        let c = self.client().await?;
        let synced = c
            .query_opt("SELECT 1 FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2", &[&tenant, &self.gate.catalog])
            .await
            .map_err(db)?
            .is_some();
        drop(c);
        if synced {
            self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant);
        }
        Ok(synced)
    }

    /// `Ok` for an open tenant, else `tenant.syncing` (and a priority sync is under way).
    pub async fn tenant_gate(&self, tenant: Uuid) -> Result<()> {
        if self.tenant_open(tenant).await? {
            Ok(())
        } else {
            Err(syncing(tenant))
        }
    }

    /// The scheduler found a tenant still closed: its sync failed as a whole and no request
    /// came since. Start one, at most every five minutes per tenant.
    pub fn nudge_sync(&self, tenant: Uuid) {
        {
            let mut n = self.gate.nudged.lock().unwrap_or_else(|e| e.into_inner());
            if n.get(&tenant).is_some_and(|t| t.elapsed() < NUDGE_PAUSE) {
                return;
            }
            n.insert(tenant, Instant::now());
        }
        self.start_priority_sync(tenant);
    }

    /// Start the sync of one tenant in the background unless it runs here already or failed a
    /// moment ago. It waits in line for a slot like every other sync.
    fn start_priority_sync(&self, tenant: Uuid) {
        {
            let mut tried = self.gate.tried.lock().unwrap_or_else(|e| e.into_inner());
            if tried.get(&tenant).is_some_and(|t| t.elapsed() < RETRY_PAUSE) {
                return;
            }
            tried.insert(tenant, Instant::now());
        }
        if self.gate.running.lock().unwrap_or_else(|e| e.into_inner()).contains(&tenant) {
            return;
        }
        let store = self.clone();
        tokio::spawn(async move {
            match store.sync_tenant_once(tenant).await {
                Some(Err(e)) => tracing::error!(%tenant, error = %e.error_id, description = %e.description, "priority module sync failed as a whole; the tenant stays closed and is tried again"),
                Some(Ok(s)) => {
                    for e in &s.failed {
                        tracing::error!(%tenant, error = %e.error_id, params = %serde_json::Value::Object(e.params.clone()), "module sync failed for a module; it stays blocked until a later sync succeeds (`POST /v1/operator/modules/sync`)");
                    }
                }
                None => {}
            }
        });
    }

    /// `sync_modules` unless a sync of the tenant runs in this process already (`None`); waits
    /// for a free slot first.
    pub(crate) async fn sync_tenant_once(&self, tenant: Uuid) -> Option<Result<crate::tenant::ModuleSync>> {
        let _running = {
            let mut r = self.gate.running.lock().unwrap_or_else(|e| e.into_inner());
            if !r.insert(tenant) {
                return None;
            }
            Running { gate: &self.gate, tenant }
        };
        let permit = self.gate.slots.clone().acquire_owned().await.expect("the sync slots are never closed");
        let now = self.gate.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.gate.peak.fetch_max(now, Ordering::SeqCst);
        let _slot = Slot { gate: &self.gate, _permit: permit };
        Some(self.sync_modules(tenant).await)
    }

    /// How many syncs may run at a time in this process, and the most that ran at once so far
    /// (operators and tests).
    pub fn sync_slots(&self) -> (usize, usize) {
        (self.gate.slot_count, self.gate.peak.load(Ordering::SeqCst))
    }

    /// Record that a tenant's sync ran for the running catalog, with the modules it left failed
    /// (held until a later sync succeeds). The rows of other catalogs become incomplete: their
    /// containers sync the tenant again at their next start.
    pub(crate) async fn record_sync(&self, tenant: Uuid, failed: &[(String, String)], complete: bool) -> Result<()> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        tx.execute(
            "INSERT INTO tenant_sync (tenant_id, catalog, complete) VALUES ($1,$2,$3) ON CONFLICT (tenant_id, catalog) DO UPDATE SET complete=EXCLUDED.complete, synced_at=now()",
            &[&tenant, &self.gate.catalog, &complete],
        )
        .await
        .map_err(db)?;
        tx.execute("UPDATE tenant_sync SET complete=false WHERE tenant_id=$1 AND catalog<>$2 AND complete", &[&tenant, &self.gate.catalog]).await.map_err(db)?;
        tx.execute("DELETE FROM module_held WHERE tenant_id=$1 AND catalog=$2", &[&tenant, &self.gate.catalog]).await.map_err(db)?;
        for (module, error) in failed {
            tx.execute(
                "INSERT INTO module_held (tenant_id, catalog, module, error_id) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                &[&tenant, &self.gate.catalog, module, error],
            )
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant);
        Ok(())
    }

    /// Whether a tenant's sync for the running catalog ran completely and no other catalog synced
    /// it since (the start sync skips it).
    pub(crate) async fn sync_complete(&self, tenant: Uuid) -> Result<bool> {
        let c = self.client().await?;
        Ok(c.query_opt("SELECT complete FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2", &[&tenant, &self.gate.catalog])
            .await
            .map_err(db)?
            .is_some_and(|r| r.get::<_, bool>(0)))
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

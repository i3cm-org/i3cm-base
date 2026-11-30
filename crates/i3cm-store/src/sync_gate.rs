//! The tenant sync gate: a tenant answers only once the module sync of the running catalog ran
//! in it (profiles, rights, carriers, lifecycle hooks). Until then every tenant request is
//! `tenant.syncing` (503 with `Retry-After`), and the first such request starts a sync of that
//! tenant at once, ahead of the background sync of all tenants.
//!
//! What counts as "synced" is stored per tenant and catalog (`tenant_sync`): several containers
//! of a rolling deploy each find their own catalog there, so an older container does not close a
//! tenant again that a newer one opened. A tenant whose sync left a module failed (a refusing
//! lifecycle hook) or waiting for module code opens all the same; that module stays blocked
//! (`module.upgrade_pending`), and the start sync and the operator repeat it.

use crate::context::db;
use crate::Store;
use i3cm_core::{BaseError, ErrorKind, Model, Result};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Seconds a caller is asked to wait before it repeats a request to a tenant still syncing.
pub const RETRY_AFTER_SECS: u64 = 5;

/// A priority sync that failed as a whole is not started again for this long.
const RETRY_PAUSE: Duration = Duration::from_secs(5);

/// Per process: the catalog's fingerprint, the tenants seen open, the syncs running here.
pub(crate) struct SyncGate {
    pub(crate) catalog: String,
    open: Mutex<HashSet<Uuid>>,
    running: Mutex<HashSet<Uuid>>,
    tried: Mutex<HashMap<Uuid, Instant>>,
}

impl SyncGate {
    pub(crate) fn new(model: &Model) -> Self {
        SyncGate { catalog: fingerprint(model), open: Default::default(), running: Default::default(), tried: Default::default() }
    }
}

/// The running catalog: kernel version and every definition of the catalog.
fn fingerprint(model: &Model) -> String {
    use sha2::Digest;
    let cat = serde_json::to_value(&model.catalog).map(|v| v.to_string()).unwrap_or_default();
    let mut h = sha2::Sha256::new();
    h.update(env!("CARGO_PKG_VERSION").as_bytes());
    h.update([0]);
    h.update(cat.as_bytes());
    hex::encode(h.finalize())
}

/// `tenant.syncing`: the tenant waits for the module sync of the running catalog.
pub fn syncing(tenant: Uuid) -> BaseError {
    BaseError::new(ErrorKind::Unavailable, "tenant.syncing", "the tenant is being brought to the installed module versions")
        .with("tenant", tenant.to_string())
        .with("retryAfter", RETRY_AFTER_SECS)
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

    /// Start the sync of one tenant in the background unless it runs here already or failed a
    /// moment ago.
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
                Some(Err(e)) => tracing::error!(%tenant, error = %e.error_id, "priority module sync failed"),
                Some(Ok(s)) => {
                    for e in &s.failed {
                        tracing::error!(%tenant, error = %e.error_id, params = %serde_json::Value::Object(e.params.clone()), "module sync failed for a module; it stays blocked until `POST /v1/operator/modules/sync`");
                    }
                }
                None => {}
            }
        });
    }

    /// `sync_modules` unless a sync of the tenant runs in this process already (`None`).
    pub(crate) async fn sync_tenant_once(&self, tenant: Uuid) -> Option<Result<crate::tenant::ModuleSync>> {
        let _running = {
            let mut r = self.gate.running.lock().unwrap_or_else(|e| e.into_inner());
            if !r.insert(tenant) {
                return None;
            }
            Running { gate: &self.gate, tenant }
        };
        Some(self.sync_modules(tenant).await)
    }

    /// Record that a tenant's sync ran for the running catalog; `complete`: no module failed or
    /// waits for module code (the start sync repeats an incomplete one).
    pub(crate) async fn record_sync(&self, tenant: Uuid, complete: bool) -> Result<()> {
        let c = self.client().await?;
        c.execute(
            "INSERT INTO tenant_sync (tenant_id, catalog, complete) VALUES ($1,$2,$3) ON CONFLICT (tenant_id, catalog) DO UPDATE SET complete=EXCLUDED.complete, synced_at=now()",
            &[&tenant, &self.gate.catalog, &complete],
        )
        .await
        .map_err(db)?;
        self.gate.open.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant);
        Ok(())
    }

    /// Whether a tenant's sync for the running catalog ran completely (the start sync skips it).
    pub(crate) async fn sync_complete(&self, tenant: Uuid) -> Result<bool> {
        let c = self.client().await?;
        Ok(c.query_opt("SELECT complete FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2", &[&tenant, &self.gate.catalog])
            .await
            .map_err(db)?
            .is_some_and(|r| r.get::<_, bool>(0)))
    }

    /// Whether a module in a tenant cannot run: the tenant is not open yet, or the module's
    /// lifecycle hooks did not run for its installed version there (scheduler: skip, not fail).
    pub async fn module_held(&self, tenant: Uuid, module: &str) -> Result<bool> {
        if !self.tenant_synced(tenant).await? {
            return Ok(true);
        }
        let c = self.client().await?;
        self.lifecycle_pending_on(&**c, tenant, module).await
    }
}

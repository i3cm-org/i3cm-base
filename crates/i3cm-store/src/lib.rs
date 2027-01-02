//! i3cm-store: PostgreSQL storage of the base: object core plus one table per type.
//!
//! * one core table `object` plus `object_state` (room, deletion) and `object_type`;
//! * one table per type holding only the attributes that type defines;
//! * one table per reference;
//! * every row carries a validity range `valid_from`/`valid_to` (transaction marks).

pub mod admin;
pub mod agents;
pub mod aspect;
pub mod backup;
pub mod blobs;
pub mod context;
pub mod credentials;
pub mod defaultview;
pub mod development;
pub mod drones;
pub mod failures;
pub mod files;
pub mod folder_move;
pub mod folders;
pub mod fs;
pub mod generators;
pub mod hosts;
pub mod installs;
pub mod invitations;
pub mod leases;
pub mod module_agents;
pub(crate) mod open_work;
pub mod operator;
pub mod order;
pub mod pages;
pub mod pane;
pub mod park;
pub(crate) mod parts;
pub mod protect;
pub mod purge;
pub mod read;
pub mod redact;
pub mod registry;
pub mod restore;
pub mod rights;
pub mod rules_run;
pub mod save_conflicts;
pub mod schema;
pub mod schema_ensure;
pub mod search;
pub mod seats;
pub mod session;
pub mod settings;
pub mod sql;
pub mod sync_gate;
pub mod tenant;
pub mod tenant_settings;
pub mod transactions;
pub mod upgrade;
pub mod uploads;
pub mod wopi;
pub mod write;

use context::db;
use deadpool_postgres::{Config, Pool, Runtime};
use i3cm_core::i18n::I18n;
use i3cm_core::{BaseError, Model, Result};
use std::sync::Arc;
use tokio_postgres::NoTls;

pub use context::Ctx;
pub use drones::{CreateOn, May};
pub use order::{Op, Order, OrderResult};

/// The `report` of each lifecycle hook's last answer that carried one, as kept (see
/// [`tenant::HookReport`]), in the order the hooks ran.
pub type HookReports = Vec<tenant::HookReport>;

/// What [`OrderRunner::lifecycle`] comes back with: the open session and the hooks' reports.
pub type Lifecycle = (session::Session, HookReports);

/// Runs a generic order with the hooks of module code. Registered by the module runtime, so that
/// every write path of the base (single-operation shortcuts, files of aspects, tools) runs the same
/// hooks as `POST /v1/orders`.
pub trait OrderRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        store: &'a Store,
        ctx: &'a mut Ctx,
        order: &'a Order,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<OrderResult>> + Send + 'a>>;

    /// Run an order with the hooks of module code inside an already open session (which it
    /// commits or aborts).
    fn run_in<'a>(
        &'a self,
        store: &'a Store,
        session: session::Session,
        ctx: &'a mut Ctx,
        order: &'a Order,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<OrderResult>> + Send + 'a>> {
        Box::pin(store.execute_plain_in(session, ctx, order))
    }

    /// End an explicit transaction (`endTransaction`) inside its open session: the session has
    /// checked the expected versions but not yet applied the pending work, so the runner can take
    /// the state before the transaction of `objects` (filter transitions), then apply it
    /// (`Session::tx_apply`), run what an order runs at its end and finish.
    fn end_transaction<'a>(
        &'a self,
        store: &'a Store,
        session: session::Session,
        ctx: &'a mut Ctx,
        objects: Vec<uuid::Uuid>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<OrderResult>> + Send + 'a>> {
        let _ = objects;
        Box::pin(transactions::end_plain(store, session, ctx))
    }

    /// Run the lifecycle hooks (`on: "activate"` or `"upgrade"`) of a module inside the open order
    /// of its activation or sync, as the module's carrier. The session comes back still open,
    /// with the `report` of each hook's last answer (the one without `more`) that carried one,
    /// already cut to [`tenant::MAX_HOOK_REPORT`], in the order the hooks ran (a run resumed in
    /// sections starts from the reports its marker carries, `params.reports`); on an error it is
    /// aborted and the activation or sync fails as a whole.
    fn lifecycle<'a>(
        &'a self,
        store: &'a Store,
        session: session::Session,
        tenant: uuid::Uuid,
        module: &'a str,
        on: &'a str,
        params: serde_json::Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Lifecycle>> + Send + 'a>> {
        let _ = (store, tenant, module, on, params);
        Box::pin(async move { Ok((session, vec![])) })
    }

    /// Run the view provider `op` (`ns:op`, a data source) of a default view in the caller's
    /// identity, read only, within `budget`; nothing it does is committed. The answer is the
    /// module's own JSON (checked by the caller).
    fn provide_view<'a>(
        &'a self,
        store: &'a Store,
        ctx: &'a Ctx,
        op: &'a str,
        params: serde_json::Value,
        budget: std::time::Duration,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<serde_json::Value>> + Send + 'a>> {
        let _ = (store, ctx, params, budget);
        Box::pin(async move { Err(BaseError::conflict("module.no_runtime", "no module code runs on this server").with("op", op)) })
    }
}

/// Seconds a request waits for a database connection before it fails.
pub const POOL_WAIT_SECS: u64 = 30;

/// Milliseconds the count of objects with more than one whole may take at the start before it
/// gives up (it runs in the background; see `Store::log_several_wholes`).
pub const SEVERAL_WHOLES_TIMEOUT_MS: u64 = 60_000;

/// The advisory lock of that count: one instance counts at a time.
pub const SEVERAL_WHOLES_LOCK: i64 = 0x6933_636d_7768_6f6c;

/// Seconds module code waits for a slot of side requests before `server.busy`.
pub const SIDE_SLOT_WAIT_SECS: u64 = 2;

/// Side requests of module code that may run at once: a quarter of the database pool, at least
/// one (each holds a connection of its own beside the one of the order it runs in).
pub fn side_slots(pool_size: usize) -> usize {
    (pool_size / 4).max(1)
}

/// Queue counts per (tenant, drone, filter) with the time they were taken.
type QueueCache =
    std::collections::HashMap<(uuid::Uuid, uuid::Uuid, String), (std::time::Instant, std::result::Result<i64, (String, String)>)>;

#[derive(Clone)]
pub struct Store {
    pub pool: Pool,
    pub model: Arc<Model>,
    pub i18n: Arc<I18n>,
    /// The trigram index for the search prefilter exists.
    pub trigram: bool,
    /// The index of the full-text search exists (extension btree_gin).
    pub search_ok: bool,
    /// The configuration `german_compound` exists (its dictionary is installed).
    pub compound: bool,
    /// The text search configurations PostgreSQL knows (read at the start; empty: unknown, every
    /// name is taken as it is).
    pub ts_configs: Arc<std::collections::BTreeSet<String>>,
    /// Attributes some display name uses (a change of one rewrites the object's index rows).
    pub(crate) name_vars: Arc<std::collections::BTreeSet<String>>,
    /// Hooks of module code for every order, when a module runtime is loaded.
    runner: Arc<std::sync::RwLock<Option<Arc<dyn OrderRunner>>>>,
    /// File store for content and uploads (`I3CM_DATA_DIR`); without one, content stays in the
    /// database and uploads are unavailable.
    pub files: Option<Arc<files::FileStore>>,
    /// One write turn per tenant inside this process: a writing transaction waits here before it
    /// takes a database connection, so writers of one tenant queue without holding connections.
    turns: Arc<std::sync::Mutex<std::collections::HashMap<uuid::Uuid, Arc<tokio::sync::Mutex<()>>>>>,
    /// Open event streams and long polls per tenant in this process.
    pub(crate) streams: Arc<std::sync::Mutex<std::collections::HashMap<uuid::Uuid, usize>>>,
    /// Queue counts of the control panel per (tenant, drone, filter), kept for a short while.
    /// Installed workers as the runtime loaded them (for the control panel).
    pub(crate) workers_info: Arc<std::sync::RwLock<Vec<serde_json::Value>>>,
    pub(crate) queue_cache: Arc<std::sync::Mutex<QueueCache>>,
    /// A clock set for tests (`today()` is computed from it); `None`: the real time.
    clock: Arc<std::sync::RwLock<Option<chrono::DateTime<chrono::Utc>>>>,
    /// Smaller bounds of a clone (parts, links) set for tests; `None`: the kernel's.
    clone_caps: Arc<std::sync::RwLock<Option<(usize, usize)>>>,
    /// The server's time zone from `I3CM_TIMEZONE`, checked when connecting.
    zone: Arc<std::sync::RwLock<Zone>>,
    /// The tenant sync gate of this process (see [`sync_gate`]).
    pub(crate) gate: Arc<sync_gate::SyncGate>,
    /// The instance's key for precompiled module code and workers (`instance_secret`
    /// `wasm_cache`), loaded when connecting.
    wasm_cache_key: [u8; 32],
    /// Committed orders since the planner statistics were last refreshed, and when that was.
    stats: Arc<std::sync::Mutex<(u64, u64, std::time::Instant)>>,
    /// Seed of the Ed25519 key upload tokens are signed with (`instance_secret` `upload_signing`).
    pub(crate) upload_seed: [u8; 32],
    /// Limits of uploads, tickets and the blob collector.
    pub(crate) blob_limits: Arc<std::sync::RwLock<blobs::BlobLimits>>,
    /// Uploads running per upload token in this process.
    pub(crate) upload_slots: Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>,
    /// What view providers answered, per caller, rights and number of the tenant's sequence (see `defaultview`).
    pub(crate) view_cache: Arc<defaultview::ViewCache>,
    /// View providers running at once in this process (see `defaultview::provider_slots`).
    pub(crate) provider_slots: Arc<tokio::sync::Semaphore>,
    /// Side requests of module code running at once in this process (see [`Store::side_slot`]).
    side_slots: Arc<tokio::sync::Semaphore>,
    /// The instance allows development tenants (`I3CM_ALLOW_DEVELOPMENT`; see `development`).
    pub(crate) allow_development: Arc<std::sync::atomic::AtomicBool>,
    /// The process is stopping (see [`Store::stop`]): background work starts no new pass.
    stop: Arc<Stop>,
}

/// The stop of a process and the background passes still running (see [`Store::stop`]).
struct Stop {
    flag: tokio::sync::watch::Sender<bool>,
    running: std::sync::atomic::AtomicUsize,
    idle: tokio::sync::Notify,
}

impl Default for Stop {
    fn default() -> Self {
        Stop { flag: tokio::sync::watch::channel(false).0, running: Default::default(), idle: Default::default() }
    }
}

/// A background pass running (see [`Store::background_pass`]); counted until dropped.
pub struct BackgroundPass(Arc<Stop>);

impl Drop for BackgroundPass {
    fn drop(&mut self) {
        if self.0.running.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

/// An authenticated request: tenant, account and the token used.
#[derive(Debug, Clone)]
pub struct Auth {
    pub tenant: uuid::Uuid,
    pub account: uuid::Uuid,
    pub token: uuid::Uuid,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
    /// `bearer` (a token), `device` (the cookie of a signed-in browser) or `operator` (an
    /// operator session, valid only at operator routes).
    pub kind: String,
    /// The token was issued by a request signed in through a browser session, or by a token
    /// that was (never valid at operator routes).
    pub from_session: bool,
    /// The purpose the token was issued for (`personal-tool`), if any.
    pub purpose: Option<String>,
}

impl Auth {
    /// Whether the request came with a personal tool's token (it issues no tokens, devices or
    /// invitations).
    pub fn is_personal_tool(&self) -> bool {
        self.purpose.as_deref() == Some(credentials::PURPOSE_PERSONAL_TOOL)
    }

    /// Whether tokens issued by this request count as made in a browser session.
    pub fn taints(&self) -> bool {
        self.kind == "device" || self.from_session
    }
}

/// The zone `today()` is the calendar day of (see [`i3cm_core::i18n::Zone`]).
pub use i3cm_core::i18n::Zone;

/// The planner statistics of the core tables are refreshed after at least this many orders and
/// at least half as many as this process committed before (growth, as autovacuum counts it),
/// with this least time between two refreshes.
const STATS_EVERY: u64 = 500;
const STATS_MIN_GAP: std::time::Duration = std::time::Duration::from_secs(2);

impl Store {
    /// Count a committed order; after many, refresh the planner statistics of the tables every
    /// order reads (in the background). A tenant that grows fast (an import, a new instance) gets
    /// plans for a table of a few rows until autovacuum catches up a minute later, and those plans
    /// scan the whole tenant for each lookup.
    pub(crate) fn note_commit(&self) {
        let due = {
            let mut s = self.stats.lock().unwrap_or_else(|e| e.into_inner());
            s.0 += 1;
            if s.0 >= STATS_EVERY.max(s.1 / 2) && s.2.elapsed() >= STATS_MIN_GAP {
                *s = (0, s.1 + s.0, std::time::Instant::now());
                true
            } else {
                false
            }
        };
        if !due {
            return;
        }
        let pool = self.pool.clone();
        let mut tables: Vec<String> = ["object", "object_state", "object_type", "object_room", "room_anc", "object_change", "txn"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        tables.extend(self.model.catalog.references.iter().map(schema::ref_table));
        tokio::spawn(async move {
            let Ok(c) = pool.get().await else { return };
            for t in tables {
                // a table of a module not installed in this database is skipped
                let _ = c.batch_execute(&format!("ANALYZE {t}")).await;
            }
        });
    }

    /// Stop the process's background work (SIGTERM): the scheduler, the sweeps, the search index
    /// rebuilds and the module syncs start no new pass, and long polls of the store answer at once.
    /// A pass under way runs on; [`Store::background_idle`] waits for the passes. Each pass is one
    /// database transaction or picks up again where it was cut off at the next start.
    pub fn stop(&self) {
        self.stop.flag.send_replace(true);
    }

    /// Whether [`Store::stop`] was called.
    pub fn is_stopping(&self) -> bool {
        *self.stop.flag.borrow()
    }

    /// Ends once [`Store::stop`] is called.
    pub async fn stopping(&self) {
        let mut rx = self.stop.flag.subscribe();
        let _ = rx.wait_for(|s| *s).await;
    }

    /// A background pass about to start, counted while it runs; `None` once the process stops.
    pub fn background_pass(&self) -> Option<BackgroundPass> {
        self.stop.running.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let pass = BackgroundPass(self.stop.clone());
        if self.is_stopping() {
            return None;
        }
        Some(pass)
    }

    /// Ends when no background pass runs.
    pub async fn background_idle(&self) {
        loop {
            let idle = self.stop.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if self.stop.running.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return;
            }
            idle.await;
        }
    }

    /// Sleep for `d`, or less when the process stops; whether it stops.
    pub async fn pause(&self, d: std::time::Duration) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(d) => self.is_stopping(),
            _ = self.stopping() => true,
        }
    }

    /// The zone of `today()` for a tenant: its `timeZone`; else `I3CM_TIMEZONE` (a zone name, or a
    /// fixed offset such as `+01:00`); else UTC. The zone of the database session plays no part.
    pub fn zone_of(&self, ctx: &Ctx) -> Zone {
        ctx.time_zone.as_deref().and_then(Zone::parse).unwrap_or_else(|| self.default_zone())
    }

    /// The server's zone (`I3CM_TIMEZONE`, checked at start; UTC when unset).
    pub fn default_zone(&self) -> Zone {
        self.zone.read().map(|z| z.clone()).unwrap_or(Zone::Offset(0))
    }

    /// Now, or the clock set for a test.
    pub fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.clock.read().ok().and_then(|c| *c).unwrap_or_else(chrono::Utc::now)
    }

    /// Set the clock `today()` is computed from (tests only, feature `test-hooks`); `None` goes
    /// back to the real time.
    #[cfg(feature = "test-hooks")]
    pub fn set_test_clock(&self, t: Option<chrono::DateTime<chrono::Utc>>) {
        if let Ok(mut c) = self.clock.write() {
            *c = t;
        }
    }

    /// The most parts and links one clone takes along.
    pub(crate) fn clone_caps(&self) -> (usize, usize) {
        self.clone_caps.read().ok().and_then(|c| *c).unwrap_or((order::MAX_CLONE_PARTS, order::MAX_CLONE_LINKS))
    }

    /// Set smaller bounds for a clone, (parts, links) (tests only, feature `test-hooks`); `None`
    /// goes back to the kernel's.
    #[cfg(feature = "test-hooks")]
    pub fn set_test_clone_caps(&self, caps: Option<(usize, usize)>) {
        if let Ok(mut c) = self.clone_caps.write() {
            *c = caps;
        }
    }

    /// Set the server's zone as if `I3CM_TIMEZONE` said so (tests only, feature `test-hooks`).
    #[cfg(feature = "test-hooks")]
    pub fn set_test_default_zone(&self, z: Zone) {
        if let Ok(mut c) = self.zone.write() {
            *c = z;
        }
    }

    /// Register the runner that adds the hooks of module code to every order (module runtime).
    /// Tell the store which workers are installed (the runtime does at start).
    pub fn set_workers_info(&self, list: Vec<serde_json::Value>) {
        *self.workers_info.write().unwrap_or_else(|e| e.into_inner()) = list;
    }

    pub fn set_order_runner(&self, runner: Arc<dyn OrderRunner>) {
        *self.runner.write().unwrap_or_else(|e| e.into_inner()) = Some(runner);
    }

    /// A copy of this store over the same database that works with `model` (a catalog this
    /// server has not loaded) and without module code: for dry runs whose transactions are
    /// rolled back. It shares the pool and the write turns of the tenants.
    pub(crate) fn for_dry_run(&self, model: Model) -> Result<Store> {
        let i18n = I18n::new(&model)?;
        let mut s = self.clone();
        s.name_vars = Arc::new(i18n.name_vars());
        s.i18n = Arc::new(i18n);
        s.model = Arc::new(model);
        s.runner = Default::default();
        Ok(s)
    }

    pub(crate) fn order_runner(&self) -> Option<Arc<dyn OrderRunner>> {
        self.runner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Connect and create or extend the schema for the catalog.
    pub async fn connect(url: &str, model: Model, pool_size: usize) -> Result<Store> {
        let mut cfg = Config::new();
        cfg.url = Some(url.to_string());
        let mut pc = deadpool_postgres::PoolConfig::new(pool_size);
        // a request that cannot get a connection in time fails instead of waiting forever
        pc.timeouts.wait = Some(std::time::Duration::from_secs(POOL_WAIT_SECS));
        cfg.pool = Some(pc);
        let pool = cfg.create_pool(Some(Runtime::Tokio1), NoTls).map_err(|e| BaseError::internal(format!("pool: {e}")))?;
        let i18n = I18n::new(&model)?;
        let name_vars = Arc::new(i18n.name_vars());
        // module syncs share slots; each holds up to three connections while it runs (the
        // tenant's sync lock, the module's transaction, one for module code), and a reserve of
        // the pool stays for requests
        let slots = sync_gate::slots_for(pool_size, sync_gate::configured_parallel()?);
        let lock_secs =
            std::env::var("I3CM_MODULE_SYNC_LOCK_TIMEOUT").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(sync_gate::LOCK_TIMEOUT_SECS);
        let gate = Arc::new(sync_gate::SyncGate::new(&model, slots, lock_secs));
        let mut store = Store {
            pool,
            model: Arc::new(model),
            i18n: Arc::new(i18n),
            trigram: false,
            search_ok: false,
            compound: false,
            ts_configs: Default::default(),
            name_vars,
            runner: Default::default(),
            files: None,
            turns: Default::default(),
            streams: Default::default(),
            queue_cache: Default::default(),
            workers_info: Default::default(),
            clock: Default::default(),
            clone_caps: Default::default(),
            zone: Arc::new(std::sync::RwLock::new(Zone::Offset(0))),
            gate,
            wasm_cache_key: [0; 32],
            stats: Arc::new(std::sync::Mutex::new((0, 0, std::time::Instant::now()))),
            upload_seed: [0; 32],
            blob_limits: Arc::new(std::sync::RwLock::new(blobs::BlobLimits::from_env()?)),
            upload_slots: Default::default(),
            view_cache: Default::default(),
            provider_slots: Arc::new(tokio::sync::Semaphore::new(defaultview::provider_slots(pool_size))),
            side_slots: Arc::new(tokio::sync::Semaphore::new(side_slots(pool_size))),
            allow_development: Arc::new(std::sync::atomic::AtomicBool::new(development::env_on("I3CM_ALLOW_DEVELOPMENT"))),
            stop: Default::default(),
        };
        let zone = Zone::from_env().map_err(|m| {
            BaseError::invalid("config.bad_value", "I3CM_TIMEZONE is not a valid time zone")
                .with("detail", m)
                .hint("set an IANA name such as Europe/Berlin or a fixed offset such as +01:00")
        })?;
        (store.trigram, store.search_ok, store.compound) = store.migrate().await?;
        store.ts_configs = Arc::new(store.known_ts_configs().await);
        store.wasm_cache_key = store.instance_secret("wasm_cache").await?;
        store.upload_seed = store.instance_secret("upload_signing").await?;
        if let Zone::Named(n) = &zone {
            store.check_zone_known(n).await.map_err(|e| e.with("setting", "I3CM_TIMEZONE"))?;
        }
        *store.zone.write().unwrap_or_else(|e| e.into_inner()) = zone;
        store.revoke_foreign_guardians().await?;
        Ok(store)
    }

    /// A random 32-byte secret of the instance (all containers on the database share it), created
    /// on first use.
    async fn instance_secret(&self, name: &str) -> Result<[u8; 32]> {
        let mut fresh = [0u8; 32];
        getrandom::fill(&mut fresh).map_err(|e| BaseError::internal(format!("random source unavailable: {e}")))?;
        let c = self.client().await?;
        c.execute("INSERT INTO instance_secret (name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING", &[&name, &fresh.as_slice()])
            .await
            .map_err(db)?;
        let v: Vec<u8> = c.query_one("SELECT value FROM instance_secret WHERE name=$1", &[&name]).await.map_err(db)?.get(0);
        v.try_into().map_err(|_| BaseError::internal("instance secret has the wrong length").with("name", name.to_string()))
    }

    /// The HMAC key the runtime signs and checks precompiled module code and workers with.
    pub fn wasm_cache_key(&self) -> [u8; 32] {
        self.wasm_cache_key
    }

    /// Guardian profiles come only from `base`: rows of an earlier version marking a module's
    /// profile as guardian are switched off at every start, each change logged.
    async fn revoke_foreign_guardians(&self) -> Result<()> {
        let c = self.client().await?;
        let rows = c
            .query("UPDATE profile SET guardian=false WHERE guardian AND split_part(name, ':', 1) <> 'base' RETURNING tenant_id, name", &[])
            .await
            .map_err(db)?;
        for r in rows {
            tracing::warn!(tenant = %r.get::<_, uuid::Uuid>(0), profile = %r.get::<_, String>(1), "guardian flag removed from a module profile: only the module base brings guardian profiles");
        }
        Ok(())
    }

    /// Objects that are parts of more than one live whole, from before the kernel kept an object to
    /// one whole or from a module update that made an existing reference a part reference: counted
    /// in a background task when a server starts serving (the start does not wait for it), one
    /// warning per tenant with their number and a few ids. They stay as they are; a count that
    /// fails or runs past [`SEVERAL_WHOLES_TIMEOUT_MS`] is logged and does not stop the server.
    /// Only one count runs on a database at a time: an instance that starts while another one
    /// counts leaves it to that one. Not part of [`Store::connect`]: commands and tests that open
    /// the store would each scan the whole database.
    pub fn log_several_wholes(&self) {
        let store = self.clone();
        tokio::spawn(async move {
            match store.count_several_wholes().await {
                Ok(None) => tracing::debug!("objects with more than one whole: another instance counts them"),
                Ok(Some(rows)) => {
                    for (tenant, objects, examples) in rows {
                        let examples: Vec<String> = examples.iter().map(|x| x.to_string()).collect();
                        tracing::warn!(%tenant, objects, examples = %examples.join(", "),
                            "objects that are parts of more than one whole: they stay so; an order that links one of them to a whole is refused while it keeps more than one (object.second_whole)");
                    }
                }
                Err(e) if e.params.get("sqlstate").and_then(serde_json::Value::as_str) == Some("57014") => {
                    tracing::warn!(
                        timeout_ms = SEVERAL_WHOLES_TIMEOUT_MS,
                        "objects with more than one whole were not counted: the count gave up"
                    )
                }
                Err(e) => {
                    tracing::warn!(error_id = %e.error_id, error = %e.description, "objects with more than one whole could not be counted")
                }
            }
        });
    }

    /// The count of [`Store::log_several_wholes`]: per tenant the number of such objects and the
    /// lowest five ids, or `None` when another instance counts (it holds [`SEVERAL_WHOLES_LOCK`]).
    pub async fn count_several_wholes(&self) -> Result<Option<Vec<(uuid::Uuid, i64, Vec<uuid::Uuid>)>>> {
        let c = self.pool.get().await.map_err(|e| BaseError::internal(format!("pool: {e}")).with("fault", "pool"))?;
        let res = async {
            c.batch_execute(&format!("BEGIN READ ONLY; SET LOCAL statement_timeout = {SEVERAL_WHOLES_TIMEOUT_MS}")).await.map_err(db)?;
            let mine: bool = c.query_one("SELECT pg_try_advisory_xact_lock($1)", &[&SEVERAL_WHOLES_LOCK]).await.map_err(db)?.get(0);
            if !mine {
                return Ok(None);
            }
            order::several_wholes(&**c, &self.model, 5).await.map(Some)
        }
        .await;
        // also after a failed BEGIN batch: the connection goes back to the pool without a
        // transaction (a ROLLBACK outside one only warns)
        let _ = c.batch_execute("ROLLBACK").await;
        res
    }

    /// A zone name the database knows as well (every IANA name is checked against
    /// `pg_timezone_names`, so that SQL can convert with it): `tenant.bad_time_zone` otherwise.
    pub(crate) async fn check_zone_known(&self, name: &str) -> Result<()> {
        let bad = || {
            BaseError::invalid("tenant.bad_time_zone", "not a known time zone name")
                .with("timeZone", name.to_string())
                .hint("use an IANA name such as Europe/Berlin")
        };
        if i3cm_core::i18n::iana_zone(name).is_none() {
            return Err(bad());
        }
        let c = self.client().await?;
        let known: bool =
            c.query_one("SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)", &[&name]).await.map_err(db)?.get(0);
        if known { Ok(()) } else { Err(bad()) }
    }

    /// Wait for the write turn of a tenant in this process (see `turns`); held until dropped.
    pub(crate) async fn write_turn(&self, tenant: uuid::Uuid) -> tokio::sync::OwnedMutexGuard<()> {
        let m = self.turns.lock().unwrap_or_else(|e| e.into_inner()).entry(tenant).or_default().clone();
        m.lock_owned().await
    }

    pub async fn client(&self) -> Result<deadpool_postgres::Object> {
        self.pool.get().await.map_err(|e| BaseError::internal(format!("pool: {e}")).with("fault", "pool"))
    }

    /// Makes a missing index that keeps one live configuration per tenant; where a tenant holds two
    /// live configurations of a type, the index cannot be made: each such tenant is logged as a
    /// warning with the type, at every start until one of them is deleted.
    async fn check_config_indexes<C: tokio_postgres::GenericClient>(&self, c: &C) -> Result<()> {
        for (ty, tb, ix) in schema::config_indexes(&self.model) {
            let have: bool = c.query_one("SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE indexname=$1)", &[&ix]).await.map_err(db)?.get(0);
            if have {
                continue;
            }
            let made = c
                .batch_execute(&format!(
                    "CREATE UNIQUE INDEX IF NOT EXISTS {ix} ON {tb} (tenant_id) WHERE valid_to IS NULL AND deleted_at IS NULL"
                ))
                .await;
            if made.is_ok() {
                continue;
            }
            let rows = c
                .query(&format!("SELECT tenant_id, count(*) FROM {tb} WHERE valid_to IS NULL AND deleted_at IS NULL GROUP BY tenant_id HAVING count(*) > 1"), &[])
                .await
                .map_err(db)?;
            for r in &rows {
                tracing::warn!(tenant = %r.get::<_, uuid::Uuid>(0), r#type = %ty, live = r.get::<_, i64>(1),
                    "two or more live configurations of one type in a tenant: one per tenant is not enforced for this type until all but one are deleted");
            }
            if rows.is_empty()
                && let Err(e) = made
            {
                tracing::warn!(r#type = %ty, error = %e, "the index keeping one live configuration per tenant could not be made");
            }
        }
        Ok(())
    }

    /// Create or extend the schema; returns whether the trigram index, the full-text index and
    /// the configuration `german_compound` are available.
    async fn migrate(&self) -> Result<(bool, bool, bool)> {
        // the advisory lock of migrations is a session lock (the one-time migrations below run
        // transactions of their own); the guard closes the connection instead of returning it to
        // the pool on any exit that did not release it, cancellation included
        let mut guard = SessionGuard(Some(self.client().await?));
        let c = guard.0.as_deref().expect("connection");
        schema_ensure::lock_session(&**c).await?;
        let res = async {
            // only the statements not applied before run (see `schema_ensure`): DDL takes table
            // locks even when it changes nothing, which deadlocks with a running server's orders
            // and index builds
            let ddl = schema::catalog_ddl(&self.model);
            let mut stmts = schema::statements(schema::SYSTEM);
            stmts.extend(ddl.iter().cloned());
            // boxed: keeps the future of `connect` small (callers run it on test threads)
            if Box::pin(schema_ensure::due(&**c, &stmts)).await? {
                // a database set up by an earlier version recorded the whole schema under one
                // fingerprint: when that is this very schema, its statements count as applied
                Box::pin(schema_ensure::adopt(&**c, &schema_ensure::whole_hash(schema::SYSTEM, &ddl), &stmts)).await?;
                Box::pin(schema_ensure::ensure(&**c, &stmts, schema_ensure::Mode::Locked)).await?;
            }
            // backfills, at every start: a server of an earlier version may still write rows
            // without the values they fill in
            c.batch_execute(schema::BACKFILLS).await.map_err(db)?;
            // the configuration indexes, at every start: one left out because a tenant held two
            // live configurations is made once that is resolved
            self.check_config_indexes(&**c).await?;
            // assignments of an earlier version become objects (once)
            self.migrate_assignments(&**c).await?;
            // tokens and invitations of an earlier version become objects
            self.migrate_credentials(&**c).await?;
            // the index of the hashes, derived from the tokens and invitations (after a restore it
            // is rebuilt here)
            self.rebuild_token_hash_on(&**c, None).await?;
            // a module's carrier has no token: any made before this rule ends now
            let revoked = self.revoke_carrier_tokens_on(&**c, None).await?;
            tracing::info!(revoked, "tokens of modules' carriers revoked at start");
            // an office session is a person's: one of another account (an agent, a drone, a
            // module's carrier) made before this rule ends now
            let ended = self.end_wopi_sessions_of_non_persons_on(&**c).await?;
            tracing::info!(ended, "office sessions of accounts that are not persons ended at start");
            // generators with their templates and runs, and the settings of the tenants, of an
            // earlier version become objects; the settings columns are derived from the objects
            self.migrate_generators(&**c).await?;
            self.migrate_tenant_settings(&**c).await?;
            // placements through wholes in the form of an earlier version, at every start (cheap
            // when there are none)
            c.batch_execute(&schema::whole_origin_conversion(&self.model)).await.map_err(db)?;
            // failures attached anew by an earlier version with the resolution of the failure
            // before them, at every start (cheap when there are none)
            self.repair_reattached_failures(&**c).await?;
            // the extension indexes: made only when missing (`CREATE INDEX IF NOT EXISTS` locks
            // its table against writes even when the index exists)
            let have = extension_index(&**c, "pg_trgm", "text_part_trgm").await;
            let made = if have { Ok(()) } else { c.batch_execute(schema::TRIGRAM).await };
            let trigram = match made {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "pg_trgm unavailable: the grep prefilter scans texts without index");
                    false
                }
            };
            let have = extension_index(&**c, "btree_gin", "search_doc_tsv").await;
            let made = if have { Ok(()) } else { c.batch_execute(schema::SEARCH_INDEX).await };
            let search = match made {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "btree_gin unavailable: the full-text search answers search.unavailable until CREATE EXTENSION btree_gin is run");
                    false
                }
            };
            let compound = match c.batch_execute(schema::GERMAN_COMPOUND).await {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "the German dictionary for compound words (de_de.dict, de_de.affix in tsearch_data) is missing: the configuration german is used instead of german_compound, and searches say so (config.fallback)");
                    false
                }
            };
            Ok::<_, BaseError>((trigram, search, compound))
        }
        .await;
        if c.execute("SELECT pg_advisory_unlock($1)", &[&schema_ensure::MIGRATION_LOCK]).await.is_ok() {
            // released: the connection goes back to the pool
            guard.0 = None;
        }
        drop(guard);
        let trgm = res?;
        self.stamp_unnumbered().await?;
        Ok(trgm)
    }

    /// Rows of module tables that name no transaction (written before
    /// they did, or by an older process during an upgrade) never reach a backup. At every start
    /// they get a transaction of the kernel of their tenant, the next one in its order, so a
    /// backup reader finds them after what it read already. Cheap when there are none.
    pub async fn stamp_unnumbered(&self) -> Result<u64> {
        const TABLES: [&str; 4] = ["module_room", "module_carrier", "module_version", "module_active"];
        let tenants: Vec<uuid::Uuid> = {
            let c = self.client().await?;
            let union = TABLES.iter().map(|t| format!("SELECT tenant_id FROM {t} WHERE txn IS NULL")).collect::<Vec<_>>().join(" UNION ");
            c.query(&format!("SELECT x.tenant_id FROM ({union}) x JOIN tenant t ON t.id=x.tenant_id"), &[])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect()
        };
        let mut stamped = 0;
        for tenant in tenants {
            let _turn = self.write_turn(tenant).await;
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            let txn = backup::kernel_txn(&*tx, tenant, None, "stamp").await?;
            for t in TABLES {
                stamped +=
                    tx.execute(&format!("UPDATE {t} SET txn=$2 WHERE tenant_id=$1 AND txn IS NULL"), &[&tenant, &txn]).await.map_err(db)?;
            }
            tx.commit().await.map_err(db)?;
        }
        if stamped > 0 {
            tracing::info!(rows = stamped, "rows without their transaction stamped for the backup");
        }
        Ok(stamped)
    }
}

/// A pooled connection holding the session lock of migrations: dropped while it still holds it
/// (an error, a cancelled future), it is closed rather than returned to the pool, which releases
/// the lock and drops every session setting. A statement in flight at that moment runs to its end
/// (or its lock timeout) on the server, inside a transaction that is never committed.
struct SessionGuard(Option<deadpool_postgres::Object>);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() {
            drop(deadpool_postgres::Object::take(c));
        }
    }
}

/// Whether an extension is installed and its index exists.
async fn extension_index<C: tokio_postgres::GenericClient>(c: &C, ext: &str, ix: &str) -> bool {
    c.query_one("SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname=$1) AND to_regclass($2) IS NOT NULL", &[&ext, &ix])
        .await
        .map(|r| r.get::<_, bool>(0))
        .unwrap_or_else(|e| {
            tracing::warn!(extension = ext, index = ix, error = %e, "could not check whether the extension index exists; making it");
            false
        })
}

/// The error for a deactivated or deleted account.
fn inactive() -> BaseError {
    BaseError::new(
        i3cm_core::ErrorKind::Unauthenticated,
        "auth.account_inactive",
        "the account of this token is deactivated or deleted; ask a tenant administrator to reactivate it (set `deactivated` to false) or to issue a token for another account",
    )
}

/// In builds with the test hooks, the tokens of `Store::test_token_unguarded` let a carrier in
/// (tests that act as one the way only module code can).
#[cfg(feature = "test-hooks")]
const CARRIER_EXCEPT: &str = " AND token.purpose IS DISTINCT FROM 'test-unguarded'";
#[cfg(not(feature = "test-hooks"))]
const CARRIER_EXCEPT: &str = "";

impl Store {
    /// Resolve a bearer token; expired, revoked and long unused tokens are rejected, and every
    /// token of a module's carrier.
    pub async fn authenticate(&self, token: &str) -> Result<Auth> {
        use credentials::TOKENS;
        let hash = tenant::hash_token(token);
        let c = self.client().await?;
        let unauth = |id: &str, d: &str| BaseError::new(i3cm_core::ErrorKind::Unauthenticated, id, d);
        let row = c
            .query_opt(
                &format!(
                    "SELECT token.tenant_id, token.account, token.id, token.expires_at, token.revoked_at IS NOT NULL, token.expires_at IS NOT NULL AND token.expires_at <= now(), \
                     token.last_used IS NULL OR token.last_used < now() - interval '1 minute', \
                     coalesce(token.last_used, token.created_at) < now() - interval '90 days', token.kind, token.from_session, \
                     token.parent IS NOT NULL AND NOT EXISTS (SELECT 1 FROM {TOKENS} p WHERE p.tenant_id=token.tenant_id AND p.id=token.parent AND p.revoked_at IS NULL AND (p.expires_at IS NULL OR p.expires_at > now())), \
                     token.provisional, token.purpose, \
                     EXISTS (SELECT 1 FROM module_carrier m WHERE m.tenant_id=token.tenant_id AND m.account=token.account){CARRIER_EXCEPT} \
                     FROM token_hash h JOIN {TOKENS} token ON token.tenant_id=h.tenant_id AND token.id=h.object_id AND token.hash=h.hash WHERE h.hash=$1 AND h.kind='token'"
                ),
                &[&hash],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| unauth("auth.invalid_token", "unknown token"))?;
        if row.get::<_, bool>(13) {
            // a module's carrier never signs in, whatever token it holds (one the revocation at
            // start missed, or one an older server issued during an upgrade); answered as an
            // unknown token, so the answer tells nothing about the account
            tracing::warn!(token = %row.get::<_, uuid::Uuid>(2), "a token of a module's carrier was refused");
            return Err(unauth("auth.invalid_token", "unknown token"));
        }
        if row.get::<_, bool>(4) {
            return Err(unauth("auth.revoked_token", "the token was revoked"));
        }
        if row.get::<_, bool>(5) {
            return Err(unauth("auth.expired_token", "the token has expired"));
        }
        if row.get::<_, bool>(10) {
            // an operator session ends with the token it was opened with
            return Err(unauth("auth.revoked_token", "the token this session was opened with was revoked or has expired"));
        }
        if row.get::<_, bool>(7) {
            // unused for 90 days: the token lapses
            return Err(unauth("auth.unused_token", "the token was not used for 90 days"));
        }
        let id: uuid::Uuid = row.get(2);
        let (tenant_id, account): (uuid::Uuid, uuid::Uuid) = (row.get(0), row.get(1));
        // a deleted or deactivated account cannot act, whatever its tokens say
        if !self.account_active(&**c, tenant_id, account).await? {
            return Err(inactive());
        }
        if row.get::<_, bool>(6) {
            credentials::note_use(&**c, tenant_id, id).await?;
        }
        // the first sign-in with a provisional token (of the bridge, or a controller's renewal)
        // acknowledges it: the other tokens end now (a failure leaves it provisional; the next sign-in tries again)
        if row.get::<_, bool>(11) {
            drop(c);
            match self.ack_provisional(id).await {
                Ok(()) => {}
                // two requests with the same new token at once: the other one acknowledged it
                Err(e) if e.error_id == "bridge.not_provisional" => tracing::debug!(token = %id, "provisional token acknowledged already"),
                Err(e) => tracing::warn!(token = %id, error_id = %e.error_id, "provisional token not acknowledged at sign-in"),
            }
            let c = self.client().await?;
            let expires = c
                .query_one(&format!("SELECT expires_at FROM {TOKENS} t WHERE tenant_id=$1 AND id=$2"), &[&tenant_id, &id])
                .await
                .map_err(db)?
                .get(0);
            return Ok(Auth {
                tenant: tenant_id,
                account,
                token: id,
                expires_at: expires,
                kind: row.get(8),
                from_session: row.get(9),
                purpose: row.get(12),
            });
        }
        Ok(Auth {
            tenant: tenant_id,
            account,
            token: id,
            expires_at: row.get(3),
            kind: row.get(8),
            from_session: row.get(9),
            purpose: row.get(12),
        })
    }

    /// Load the request context for an account; a deactivated or deleted account cannot act
    /// (also not through module code: impersonation, schedules).
    pub async fn ctx(&self, tenant: uuid::Uuid, account: uuid::Uuid) -> Result<Ctx> {
        let c = self.client().await?;
        self.ctx_on(&**c, tenant, account).await
    }

    /// Like `ctx`, on a given connection (inside an open order: no second connection).
    pub async fn ctx_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: uuid::Uuid, account: uuid::Uuid) -> Result<Ctx> {
        if !self.account_active(c, tenant, account).await? {
            return Err(inactive());
        }
        self.load_ctx(c, tenant, account).await
    }

    /// Whether the account exists, is not deleted and not deactivated.
    pub(crate) async fn account_active<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        tenant: uuid::Uuid,
        account: uuid::Uuid,
    ) -> Result<bool> {
        let acc = schema::type_table(self.model.require_type("base:Account")?);
        Ok(c.query_opt(
            &format!(
                "SELECT coalesce(a.\"deactivated\", false) = false FROM {acc} a JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.object_id \
                 AND s.valid_to IS NULL AND s.deleted_at IS NULL WHERE a.tenant_id=$1 AND a.object_id=$2 AND a.valid_to IS NULL AND a.deleted_at IS NULL"
            ),
            &[&tenant, &account],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0))
        .unwrap_or(false))
    }
}

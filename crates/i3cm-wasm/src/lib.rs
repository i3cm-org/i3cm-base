//! Module code as WebAssembly components inside the server.
//!
//! One order is one database transaction (a [`Session`]); every call into module code is a
//! frame with a fresh store and instance and its own `connection` handle. Writes go straight
//! into the transaction; any error or trap aborts the whole order (no savepoints): a failed
//! `order` or `call` aborts it even when the module code catches the error and goes on. `call` runs
//! through the kernel with the identity of the calling handle; `impersonate` hands out a new
//! handle for a carrier of the same module, only for operations marked for it. Hooks of the
//! phase `before` get read-only handles; hooks of the phase `after` write in the same order with
//! the identity of the order (their writes run hooks again, up to the depth limit).

use i3cm_core::catalog::{HookDef, Model};
use i3cm_core::{BaseError, Result as IResult};
use i3cm_store::Store;
use i3cm_store::context::Ctx;
use i3cm_store::order::{Op, Order, OrderResult, SameRooms};
use i3cm_store::session::{Audit, Session};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;
use wasmtime::component::{Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../../wit",
    world: "module",
    imports: { default: async | trappable },
    exports: { default: async },
    with: { "i3cm:module/host.connection": ConnRep },
});

use i3cm::module::host::{Host, HostConnection, WorkerInput};

/// The world `i3cm:module@0.12.0` (`wit/compat`): components built against 0.12 keep running.
/// Their `connection` is the same host resource; every function goes to the 0.13 implementation.
mod v12 {
    wasmtime::component::bindgen!({
        path: "../../wit/compat/module-0.12.0.wit",
        world: "module",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "i3cm:module/host.connection": super::ConnRep },
    });
}

/// The world `i3cm:module@0.11.0` (`wit/compat`): components built against 0.11 keep running.
/// Their `connection` is the same host resource; every function goes to the 0.13 implementation.
mod transaction;

mod v11 {
    wasmtime::component::bindgen!({
        path: "../../wit/compat/module-0.11.0.wit",
        world: "module",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "i3cm:module/host.connection": super::ConnRep },
    });
}

/// The world `i3cm:module@0.10.0` (`wit/compat`): components built against 0.10 keep running.
/// Their `connection` is the same host resource; every function goes to the 0.13 implementation.
mod v10 {
    wasmtime::component::bindgen!({
        path: "../../wit/compat/module-0.10.0.wit",
        world: "module",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "i3cm:module/host.connection": super::ConnRep },
    });
}

/// The world `i3cm:module@0.9.0` (`wit/compat`): components built against 0.9 keep running.
/// Their `connection` is the same host resource; every function goes to the 0.13 implementation.
mod v09 {
    wasmtime::component::bindgen!({
        path: "../../wit/compat/module-0.9.0.wit",
        world: "module",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "i3cm:module/host.connection": super::ConnRep },
    });
}

/// The world `i3cm:module@0.8.0` (`wit/compat`): components built against 0.8 keep running.
/// Their `connection` is the same host resource; every function goes to the 0.13 implementation.
mod v08 {
    wasmtime::component::bindgen!({
        path: "../../wit/compat/module-0.8.0.wit",
        world: "module",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "i3cm:module/host.connection": super::ConnRep },
    });
}

/// The world `i3cm:module@0.7.0` (`wit/compat`): components built against 0.7 keep running.
/// Their `connection` is the same host resource; every function goes to the 0.13 implementation
/// (the strings `put-upload` and `run-worker` answer are tickets there too).
mod v07 {
    wasmtime::component::bindgen!({
        path: "../../wit/compat/module-0.7.0.wit",
        world: "module",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "i3cm:module/host.connection": super::ConnRep },
    });
}

/// The world `i3cm:module@0.6.6` (`wit/compat`): components built against 0.6 keep running.
/// Their `connection` is the same host resource; every function goes to the 0.13 implementation.
mod v06 {
    wasmtime::component::bindgen!({
        path: "../../wit/compat/module-0.6.6.wit",
        world: "module",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "i3cm:module/host.connection": super::ConnRep },
    });
}

pub mod cache;
pub mod schedule;
pub mod worker;

/// Milliseconds per epoch tick; the order deadline is counted in ticks.
const TICK_MS: u64 = 10;
/// Hard deadline of an order.
pub const ORDER_TIMEOUT: Duration = Duration::from_secs(10);

/// Default of `I3CM_MODULE_CALL_LOG_MS`: a call of module code taking at least this many
/// milliseconds is logged at `info`, a faster one at `debug`.
pub const CALL_LOG_MS: u64 = 1000;

/// The threshold of the call log from `I3CM_MODULE_CALL_LOG_MS` ([`CALL_LOG_MS`] when unset or
/// empty); see [`parse_call_log_ms`].
pub fn call_log_ms() -> IResult<u64> {
    parse_call_log_ms(std::env::var("I3CM_MODULE_CALL_LOG_MS").ok().as_deref())
}

/// A whole number of milliseconds, 0 or more (0: every call at `info`); unset or empty:
/// [`CALL_LOG_MS`]; anything else is `config.bad_value` and stops the start.
pub fn parse_call_log_ms(v: Option<&str>) -> IResult<u64> {
    match v.map(str::trim) {
        None | Some("") => Ok(CALL_LOG_MS),
        Some(s) => s.parse::<u64>().map_err(|_| {
            BaseError::invalid("config.bad_value", "I3CM_MODULE_CALL_LOG_MS must be a whole number of milliseconds (0 or more)")
                .with("setting", "I3CM_MODULE_CALL_LOG_MS")
                .with("value", s.to_string())
        }),
    }
}

/// The end of an explicit transaction gives each hook the whole [`ORDER_TIMEOUT`] from its start,
/// and its module code at most this many of them in all (5 min, counted only while module code
/// runs): `module.timeout` after that. The kernel's own work of the end is bounded by the
/// transaction's deadline instead (see [`EndClock`]).
pub const END_BUDGET_FACTOR: u64 = 30;

/// The whole time of module code at the end of an explicit transaction (`END_BUDGET_FACTOR` ×
/// `ORDER_TIMEOUT`).
pub const END_TIMEOUT: Duration = Duration::from_secs(300);

/// The clocks of the end of an explicit transaction: the time of module code (its hooks), which
/// the budget of module code bounds, and the time of the kernel's own work (everything else),
/// which the transaction's deadline bounds.
struct EndClock {
    tx: Uuid,
    tenant: Uuid,
    /// A dry run of the end (the transaction stays open whatever happens).
    dry: bool,
    started: std::time::Instant,
    /// How long the kernel's own work may take: until the transaction's deadline, as it stood at
    /// the start of the end.
    kernel_until: Duration,
    /// Module code in all ([`END_BUDGET_FACTOR`] budgets).
    module_total: Duration,
    /// Module code of the hooks that returned.
    module_done: Duration,
    /// The start of the outermost hook running, and how many hooks run (hooks within hooks).
    running: Option<std::time::Instant>,
    depth: u32,
}

impl EndClock {
    /// Module code so far.
    fn module(&self) -> Duration {
        self.module_done + self.running.map(|s| s.elapsed()).unwrap_or_default()
    }

    /// The kernel's own work so far.
    fn kernel(&self) -> Duration {
        self.started.elapsed().saturating_sub(self.module())
    }
}

tokio::task_local! {
    /// While module code ends a transaction (`end-transaction`): the tick of that code's own
    /// deadline, which the end does not go past; an end inside it is refused (`tx.nested_end`).
    static END_CALLER: u64;
}
const MAX_DEPTH: u32 = 16;
/// Targets per reference end reported by `get`; more are read with `ends`.
const REFS_PER_END: i64 = 100;
/// Most linear memory of a view provider's frame.
pub const PROVIDER_MEMORY: usize = 64 << 20;
/// Uploads module code may create with `put-upload` in one order.
pub const MAX_ORDER_PUT_UPLOADS: u32 = 200;

/// A `connection` handle: identity (its context), the frame it belongs to, read or write.
#[derive(Clone)]
pub struct ConnRep {
    ctx: Ctx,
    module: String,
    op: String,
    depth: u32,
    writable: bool,
    /// Why the handle may only read: a hook before the write, or a data source (or a frame it
    /// called).
    read_only: &'static str,
    /// What the request the frame runs in brings (the person who made it, and whether its
    /// operation keeps no answer), for the agent accounts of the module.
    asked: Asked,
}

/// What the request a frame runs in brings to module code: the person who made it (only for the
/// operation the request started and what it calls of its own module, as itself or as its
/// carriers; never for hooks, schedules, generators or other modules), and whether that operation
/// is marked `secretResult`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Asked {
    requester: Option<i3cm_store::module_agents::Requester>,
    secret: bool,
}

/// The order shared by all frames.
struct Shared {
    store: Store,
    session: Mutex<Option<Session>>,
    /// The tick at which module code of the order is interrupted (`module.timeout`); the end of
    /// an explicit transaction sets it anew for each hook (see [`Shared::hook_starts`]).
    deadline_tick: Arc<AtomicU64>,
    /// The budget of module code in ticks.
    budget_ticks: u64,
    /// The bound on statements of the running frame of module code in milliseconds (0: none,
    /// kernel work), restored when a frame returns.
    statement_ms: AtomicU64,
    /// The end of an explicit transaction: each hook gets the whole budget, counted from its
    /// start, as long as module code has not used up [`END_BUDGET_FACTOR`] budgets in all;
    /// applying the transaction is the kernel's work and does not count (see [`EndClock`]).
    end: std::sync::Mutex<Option<EndClock>>,
    /// The tick no deadline of the order goes past (the end of an explicit transaction that
    /// module code called: not past that code's own deadline).
    cap_tick: AtomicU64,
    /// Bound filters an object written in this order belonged to when the order first touched
    /// it (empty for objects created in it), later the state last reported to filter hooks.
    trans: std::sync::Mutex<BTreeMap<Uuid, BTreeSet<usize>>>,
    /// Uploads module code created in this order with `put-upload` (and `run-worker`).
    puts: std::sync::atomic::AtomicU32,
    /// A worker runs for this order (`run-worker`): one at a time.
    worker_running: std::sync::atomic::AtomicBool,
    /// Hooks in phase `commit` that the order's operations called for: (module, operation,
    /// object, parameters), each (module, operation, object) once, run at the end of the order.
    commit: std::sync::Mutex<Vec<CommitHook>>,
    /// What the order changed, per object, for transaction hooks (recorded only when an active
    /// module declares one).
    changes: std::sync::Mutex<transaction::Changes>,
    /// The tenant's protected rooms as the `protect` and `unprotect` of this order left them so
    /// far, from the request, module code or hooks (`None`: none ran, so every loaded list is
    /// current): set where operations are applied, undone with a skipped operation, and taken by
    /// every handle and every operation of the order, also handles made before.
    protected: std::sync::Mutex<Option<Vec<Uuid>>>,
    /// State of objects before the order deleted them (for `leave` hooks fired by the delete).
    old: std::sync::Mutex<BTreeMap<Uuid, Value>>,
    /// The types of objects when the order first changed them (whose hooks a `leave` reaches).
    types_before: std::sync::Mutex<BTreeMap<Uuid, Vec<String>>>,
    /// Most linear memory per frame (view providers); `None`: as wasmtime allows.
    memory: Option<usize>,
    /// The first `order` or `call` of module code that failed. What it did before failing stays
    /// in the open transaction, so the whole order is aborted with this error even if the module
    /// goes on and returns a result (an order is never committed half done).
    failed: std::sync::Mutex<Option<BaseError>>,
    /// Wholes the kernel linked new objects to for the caller (`sameWholeAs`, a clone) that an
    /// answer never names: also not the errors of link hooks fired for those links, nor a failure
    /// of module code. Each with the generic error that replaces a link hook's refusal when the
    /// caller cannot read the whole (`create.link_refused`, `clone.link_refused`).
    unnamed: std::sync::Mutex<BTreeMap<Uuid, &'static str>>,
}

/// A hook in phase `commit` to run: module, operation, object, parameters.
type CommitHook = (String, String, Option<Uuid>, Value);

/// The kernel's own work at the end of a transaction is still within the transaction's deadline;
/// past it, the end stops with `tx.expired` (the transaction is aborted as expired) and an error
/// is logged with the transaction, the tenant, the phase and the times.
fn kernel_within(clock: &EndClock, phase: &str) -> IResult<()> {
    let kernel = clock.kernel();
    if kernel <= clock.kernel_until {
        return Ok(());
    }
    let elapsed = clock.started.elapsed();
    tracing::error!(
        tx = %clock.tx,
        tenant = %clock.tenant,
        phase,
        elapsed_ms = elapsed.as_millis() as u64,
        kernel_ms = kernel.as_millis() as u64,
        module_ms = clock.module().as_millis() as u64,
        allowed_ms = clock.kernel_until.as_millis() as u64,
        dry_run = clock.dry,
        "the kernel's own work at the end of a transaction passed the transaction's deadline; the end stops and the transaction is aborted (a dry run only answers)"
    );
    Err(BaseError::conflict("tx.expired", "the kernel's own work at the end of the transaction passed the transaction's deadline")
        .with("transaction", clock.tx.to_string())
        .with("phase", phase.to_string())
        .with("kernelMs", kernel.as_millis() as u64)
        .with("elapsedMs", elapsed.as_millis() as u64)
        .hint("end the transaction well before its deadline, or open it with a longer `ttl`"))
}

impl Shared {
    /// At the end of an explicit transaction, before a hook: the kernel's work so far must be
    /// within the transaction's deadline (`tx.expired` otherwise, logged), and the hook gets its
    /// whole budget from now on, as far as the budget of module code in all reaches (the kernel's
    /// work before a hook does not count against it). Nothing outside such an end.
    fn hook_starts(&self, rt: &Inner) -> IResult<()> {
        let mut g = self.end.lock().unwrap_or_else(|e| e.into_inner());
        let Some(clock) = g.as_mut() else { return Ok(()) };
        if clock.depth == 0 {
            kernel_within(clock, "hooks")?;
            clock.running = Some(std::time::Instant::now());
        }
        clock.depth += 1;
        let left = clock.module_total.saturating_sub(clock.module());
        let left_ticks = left.as_millis() as u64 / TICK_MS;
        let next = (rt.ticks.load(Ordering::SeqCst) + self.budget_ticks.min(left_ticks)).min(self.cap_tick.load(Ordering::SeqCst));
        self.deadline_tick.store(next, Ordering::SeqCst);
        Ok(())
    }

    /// After a hook at the end of an explicit transaction: its time counts as module code.
    fn hook_ended(&self) {
        let mut g = self.end.lock().unwrap_or_else(|e| e.into_inner());
        let Some(clock) = g.as_mut() else { return };
        clock.depth = clock.depth.saturating_sub(1);
        if clock.depth == 0
            && let Some(s) = clock.running.take()
        {
            clock.module_done += s.elapsed();
        }
    }

    /// At the end of an explicit transaction, after a phase of the kernel's own work: within the
    /// transaction's deadline, or `tx.expired` (logged).
    fn kernel_check(&self, phase: &str) -> IResult<()> {
        match self.end.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(clock) => kernel_within(clock, phase),
            None => Ok(()),
        }
    }

    /// Remember the first failed `order` or `call` of module code (see `failed`).
    fn fail(&self, e: &BaseError) {
        let mut g = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            *g = Some(e.clone());
        }
    }

    /// The failure that aborts the order, if module code went on after one (naming no whole of
    /// `unnamed`: module code may have failed on one in a nested `call` or `order`).
    fn failure(&self) -> Option<BaseError> {
        let f = self.failed.lock().unwrap_or_else(|e| e.into_inner()).clone();
        f.map(|e| self.scrub(e))
    }

    /// A refusal that stands for the first failure as well: module code that failed in a nested
    /// `call` or `order` and refused with it is answered with `e` (see [`hook_refusal`]).
    fn replace_failure(&self, e: &BaseError) {
        let mut g = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_some() {
            *g = Some(e.clone());
        }
    }

    /// The wholes no answer of the order names (see `unnamed`).
    fn unnamed_ids(&self) -> Vec<Uuid> {
        self.unnamed.lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect()
    }

    /// `e` naming none of the wholes of `unnamed`.
    fn scrub(&self, e: BaseError) -> BaseError {
        unnamed_in(e, &self.unnamed_ids())
    }

    /// Note a hook in phase `commit` for the end of the order (once per module, op and object).
    /// A commit hook runs once per (hook, object); every event that triggered it is listed in
    /// `triggers`, in the order's sequence, the same event twice when it happened twice (the first
    /// one also stands at the top level, as before).
    fn note_commit(&self, module: &str, op: &str, id: Option<Uuid>, params: Value) {
        let mut g = self.commit.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, _, p)) = g.iter_mut().find(|(m, o, i, _)| m == module && o == op && *i == id) {
            // every event, in the order's sequence (the same event twice counts twice)
            if let Some(t) = p.get_mut("triggers").and_then(Value::as_array_mut) {
                t.push(params);
            }
            return;
        }
        let mut p = params.clone();
        if let Some(o) = p.as_object_mut() {
            o.insert("triggers".into(), json!([params]));
        }
        g.push((module.to_string(), op.to_string(), id, p));
    }
}

struct HostState {
    /// Memory limits of the frame (only a view provider's frames have any).
    limits: wasmtime::StoreLimits,
    table: ResourceTable,
    wasi: WasiCtx,
    rt: Arc<Inner>,
    order: Arc<Shared>,
    /// The raw rows `get`, `ends` and `query` of this frame read, kept while no other host call
    /// came in between (see [`i3cm_store::read::RawCache`]): every other host call may write and
    /// clears them ([`HostState::conn`]), and a new frame starts with none.
    raw: Arc<i3cm_store::read::RawCache>,
    /// The last answer of `blockers` in this frame while no other host call came in between (its
    /// trial deletes are undone, so asking again finds the same), for the handle that asked.
    blockers_memo: std::sync::Mutex<Option<BlockersMemo>>,
}

/// An answer of `blockers`: (the handle, its module, its account, ids asked, answer). Another
/// handle (another identity or other rights, also of the same account) asks anew.
type BlockersMemo = (u32, String, Uuid, Vec<String>, String);

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

struct Inner {
    engine: Engine,
    pres: HashMap<String, ModulePre<HostState>>,
    /// Modules whose code changed after the start check: not compiled; their operations and hooks
    /// answer `module.code_changed`, the other modules run.
    changed: std::collections::BTreeSet<String>,
    model: Arc<Model>,
    ticks: Arc<AtomicU64>,
    /// Named filters that hooks are bound to, with those hooks.
    bound: Vec<Bound>,
    /// Tenants and modules whose lifecycle hooks have run for the installed version (installed
    /// versions change only with a restart, so a pair once found here stays).
    synced: std::sync::Mutex<HashMap<(Uuid, String), std::time::Instant>>,
    /// The installed workers (`run-worker`).
    workers: Arc<worker::Workers>,
    /// Modules whose code was compiled at the start (the others came from the precompile cache).
    compiled: u64,
    /// The deadline of module code in an order, in milliseconds ([`ORDER_TIMEOUT`]; tests set
    /// a shorter one with [`Runtime::set_order_timeout`]).
    order_timeout_ms: AtomicU64,
    /// Tests ([`Runtime::set_end_kernel`]): the kernel's own work at the end of a transaction
    /// may take at most this many milliseconds (`u64::MAX`: until the transaction's deadline),
    /// and it pauses this long after applying the transaction (slow kernel work).
    end_kernel_ms: AtomicU64,
    end_pause_ms: AtomicU64,
    /// Calls of module code taking at least this many milliseconds are logged at `info`, the
    /// others at `debug` ([`call_log_ms`]).
    call_log_ms: AtomicU64,
}

/// A named filter bound to filter hooks (`on: enter | leave`).
struct Bound {
    name: String,
    type_name: String,
    filter: i3cm_core::paths::Filter,
    hooks: Vec<(String, HookDef)>,
    /// Transitions are recorded as events for subscribers (every bindable named filter).
    events: bool,
}

/// The named filters of all filter hooks of the catalog, parsed once.
fn bound_filters(model: &Model) -> IResult<Vec<Bound>> {
    let mut out: Vec<Bound> = vec![];
    for m in &model.catalog.modules {
        for h in &m.hooks {
            let Some(name) = &h.filter else { continue };
            let n = name.strip_prefix('@').unwrap_or(name);
            let def = model
                .named_filter(n, &m.name)
                .ok_or_else(|| BaseError::internal("hook names an unknown filter").with("filter", name.clone()))?;
            if let Some(b) = out.iter_mut().find(|b| b.name == def.name) {
                b.hooks.push((m.name.clone(), h.clone()));
                continue;
            }
            let ns = def.name.split(':').next().unwrap_or(&m.name);
            let filter =
                i3cm_core::paths::filter_in(model, &def.type_name, &def.filter, i3cm_core::paths::Origin::Catalog, ns, &BTreeSet::new())?;
            out.push(Bound {
                name: def.name.clone(),
                type_name: def.type_name.clone(),
                filter,
                hooks: vec![(m.name.clone(), h.clone())],
                events: true,
            });
        }
    }
    // every other bindable named filter carries events for subscribers (drones)
    for m in &model.catalog.modules {
        for def in &m.filters {
            if out.iter().any(|b| b.name == def.name) {
                continue;
            }
            let ns = def.name.split(':').next().unwrap_or(&m.name);
            let Ok(filter) =
                i3cm_core::paths::filter_in(model, &def.type_name, &def.filter, i3cm_core::paths::Origin::Catalog, ns, &BTreeSet::new())
            else {
                continue;
            };
            if def.first.is_some() || filter.not_bindable().is_some() {
                continue;
            }
            out.push(Bound { name: def.name.clone(), type_name: def.type_name.clone(), filter, hooks: vec![], events: true });
        }
    }
    Ok(out)
}

/// The runtime: compiled components of all modules that have operations.
#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
    store: Store,
    workers: Arc<worker::Workers>,
}

/// An account id given to a host function.
fn account_id(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s.trim()).ok()
}

fn bad_account(s: &str) -> BaseError {
    BaseError::invalid("object.bad_id", "not a UUID").with("id", s.to_string())
}

/// The end of a writing function for the agent accounts of a module: an audit line `action`
/// naming its target (an account, never a secret); a failure aborts the whole order, as a failed
/// `order` does (what was written stays in the open transaction).
async fn agent_done<T>(
    order: &Shared,
    sess: &mut Session,
    c: &ConnRep,
    action: &str,
    res: IResult<(T, Option<String>)>,
) -> std::result::Result<T, String> {
    let res = match res {
        Ok((out, target)) => {
            sess.audit(&c.ctx, c.depth as i32, Some(&c.module), Some(&c.op), action, target.as_deref()).await.map(|()| out)
        }
        Err(e) => Err(e),
    };
    res.map_err(|e| {
        order.fail(&e);
        err(e)
    })
}

/// A kernel error handed to module code, with the status it answers with (so it keeps it when
/// the module passes it on unchanged).
fn err(e: BaseError) -> String {
    let status = match e.kind {
        i3cm_core::ErrorKind::Invalid => 400,
        i3cm_core::ErrorKind::Unauthenticated => 401,
        i3cm_core::ErrorKind::NotFound => 404,
        i3cm_core::ErrorKind::Conflict => 409,
        i3cm_core::ErrorKind::Unprocessable => 422,
        i3cm_core::ErrorKind::Internal => 500,
        i3cm_core::ErrorKind::Unavailable => 503,
        i3cm_core::ErrorKind::TooMany => 429,
        i3cm_core::ErrorKind::Forbidden => 403,
    };
    let mut v = serde_json::to_value(&e).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("status".into(), json!(status));
    }
    v.to_string()
}

/// The engine and linker module code runs on: every WIT version the kernel keeps (the current
/// one and the compatible earlier ones) and WASI.
fn engine_and_linker() -> IResult<(Engine, Linker<HostState>)> {
    let mut cfg = Config::new();
    cfg.epoch_interruption(true);
    // the host functions of module code run on the fiber's stack: an order with hooks that
    // write (a seat taken back runs the delete of its membership, then the `seat` hook) goes
    // deeper than the default 2 MiB in a debug build
    cfg.async_stack_size(8 << 20);
    let engine = Engine::new(&cfg).map_err(|e| BaseError::internal(format!("wasm engine: {e}")))?;
    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|e| BaseError::internal(format!("wasi: {e}")))?;
    Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker: {e}")))?;
    v12::Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker (0.12): {e}")))?;
    v11::Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker (0.11): {e}")))?;
    v10::Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker (0.10): {e}")))?;
    v09::Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker (0.9): {e}")))?;
    v08::Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker (0.8): {e}")))?;
    v07::Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker (0.7): {e}")))?;
    v06::Module::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
        .map_err(|e| BaseError::internal(format!("linker (0.6): {e}")))?;
    Ok((engine, linker))
}

fn code_missing(e: std::io::Error, module: &str, path: &Path) -> BaseError {
    BaseError::internal(format!("module code missing: {e}")).with("module", module.to_string()).with("path", path.display().to_string())
}

fn code_invalid(e: impl std::fmt::Display, module: &str) -> BaseError {
    BaseError::internal(format!("module code invalid: {e}")).with("module", module.to_string())
}

/// Link a compiled component against the kernel's interfaces: its imports must be ones the
/// kernel offers and its exports those of a module.
fn link(linker: &Linker<HostState>, comp: &wasmtime::component::Component, module: &str) -> IResult<ModulePre<HostState>> {
    linker.instantiate_pre(comp).and_then(ModulePre::new).map_err(|e| code_mismatch(&e, module))
}

/// The error of module code that does not link against the kernel's interfaces.
fn code_mismatch(e: &wasmtime::Error, module: &str) -> BaseError {
    BaseError::invalid(CODE_MISMATCH, format!("module code does not fit the kernel: {e:#}"))
        .with("module", module.to_string())
        .with("import", first_import(e))
        .with("kernel", env!("CARGO_PKG_VERSION"))
        .hint(i3cm_core::hints::hint_for(CODE_MISMATCH).unwrap_or_default())
}

/// Error id of module code that does not link against the kernel's interfaces (an import the
/// kernel does not offer, or offers with another type).
pub const CODE_MISMATCH: &str = "module.code_mismatch";

/// Error id of module code that is no component this kernel can compile.
pub const CODE_INVALID: &str = "module.code_invalid";

/// The import a link error of wasmtime names (`` component imports instance `x` ... ``),
/// looked for along the whole chain of the error (a context wrapped around it included).
fn first_import(e: &wasmtime::Error) -> String {
    let quoted = |s: &str| s.split('`').nth(1).filter(|x| !x.is_empty()).map(str::to_string);
    e.chain()
        .map(|c| c.to_string())
        .find_map(|s| if s.contains("imports") { quoted(&s) } else { None })
        .or_else(|| e.chain().find_map(|c| quoted(&c.to_string())))
        .unwrap_or_default()
}

/// Code the start check compiled without a precompile cache (a database never served, or
/// `I3CM_WASM_CACHE=off`), by its sha256: precompiled bytes of an engine made by
/// [`engine_and_linker`] in this process, taken once by [`Runtime::new`] instead of compiling
/// the code a second time.
static FITTED: std::sync::Mutex<BTreeMap<String, Vec<u8>>> = std::sync::Mutex::new(BTreeMap::new());

fn fitted_take(engine: &Engine, sha: &str) -> Option<wasmtime::component::Component> {
    let bytes = FITTED.lock().ok()?.remove(sha)?;
    // SAFETY: made by `precompile_component` of an engine with the same configuration in this
    // process (`CodeFit::check`); a mismatch is refused by `deserialize`, then the code compiles
    unsafe { wasmtime::component::Component::deserialize(engine, &bytes) }.ok()
}

/// Whether module code fits this kernel, checked as the start loads it: compiled on the same
/// engine and linked against the same linker as [`Runtime::new`] (every WIT version the kernel
/// keeps, and WASI). Used by an installation before anything is written and by the start before
/// a module is loaded, so that code that would not link leaves only its own module out.
pub struct CodeFit {
    engine: Engine,
    linker: Linker<HostState>,
    cache: Option<cache::Cache>,
    /// Hand the compiled code to the runtime of this process (the start without a cache).
    keep: bool,
}

impl CodeFit {
    /// A check without precompiled code (an installation): every component is compiled, nothing
    /// is kept.
    pub fn new() -> IResult<CodeFit> {
        let (engine, linker) = engine_and_linker()?;
        Ok(CodeFit { engine, linker, cache: None, keep: false })
    }

    /// The check of the start. With the instance's HMAC key `key` (and `I3CM_WASM_CACHE` not
    /// `off`) it compiles through the precompiled module code of `dir` (`<dir>/.cache`), as
    /// [`Runtime::new`] does, which then takes the code from there; without, the code compiled
    /// here is kept in this process for [`Runtime::new`]. Either way nothing compiles twice.
    pub fn for_start(dir: &Path, key: Option<[u8; 32]>) -> IResult<CodeFit> {
        let (engine, linker) = engine_and_linker()?;
        match key.filter(|_| !cache::off(false)) {
            Some(key) => {
                let cache = cache::Cache::new(dir.join(".cache"), &engine, Some(key), env!("CARGO_PKG_VERSION"), "module");
                Ok(CodeFit { engine, linker, cache: Some(cache), keep: false })
            }
            None => Ok(CodeFit { engine, linker, cache: None, keep: true }),
        }
    }

    /// `Ok` when `wasm` compiles and links as module code; otherwise `module.code_invalid` or
    /// `module.code_mismatch` with the params `module` and `import` (the first import the kernel
    /// does not offer as the code expects it).
    pub fn check(&self, module: &str, wasm: &[u8]) -> IResult<()> {
        let sha = || hex::encode(<sha2::Sha256 as sha2::Digest>::digest(wasm));
        let mut kept = None;
        let comp = match &self.cache {
            Some(c) => c.component(&sha(), wasm).map(|(c, _)| c),
            None if self.keep => self.engine.precompile_component(wasm).and_then(|b| {
                // SAFETY: just made by this engine
                let c = unsafe { wasmtime::component::Component::deserialize(&self.engine, &b) };
                kept = Some(b);
                c
            }),
            None => wasmtime::component::Component::new(&self.engine, wasm),
        };
        let comp = comp.map_err(|e| {
            BaseError::invalid(CODE_INVALID, format!("module code invalid: {e:#}"))
                .with("module", module.to_string())
                .hint(i3cm_core::hints::hint_for(CODE_INVALID).unwrap_or_default())
        })?;
        link(&self.linker, &comp, module)?;
        if let (Some(b), Ok(mut f)) = (kept, FITTED.lock()) {
            f.insert(sha(), b);
        }
        Ok(())
    }
}

/// The checks [`Runtime::new`] makes on module code, without a database: for every module of
/// `model` that declares operations, `<dir>/<module>.wasm` must exist, compile and link against
/// the kernel's interfaces; the named filters that hooks are bound to must resolve. Modules in
/// `skip` are left out of the code check (their code is not at hand, only their catalog part).
/// Returns every error found, none when all passed.
pub fn check_code(model: &Model, dir: &Path, skip: &BTreeSet<String>) -> Vec<BaseError> {
    let (engine, linker) = match engine_and_linker() {
        Ok(x) => x,
        Err(e) => return vec![e],
    };
    let mut out = vec![];
    for m in &model.catalog.modules {
        if m.operations.is_empty() || skip.contains(&m.name) {
            continue;
        }
        let path = dir.join(format!("{}.wasm", m.name));
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                out.push(code_missing(e, &m.name, &path));
                continue;
            }
        };
        match wasmtime::component::Component::new(&engine, &bytes) {
            Ok(comp) => {
                if let Err(e) = link(&linker, &comp, &m.name) {
                    out.push(e);
                }
            }
            Err(e) => out.push(code_invalid(e, &m.name)),
        }
    }
    if let Err(e) = bound_filters(model) {
        out.push(e);
    }
    out
}

impl Runtime {
    /// Load `<dir>/<module>.wasm` for every module of the catalog that declares operations, and
    /// the workers in `<dir>/workers`, their signatures checked against `trust`.
    pub fn new(store: Store, dir: &Path, trust: &worker::WorkerTrust) -> IResult<Runtime> {
        let call_log = call_log_ms()?;
        let (engine, linker) = engine_and_linker()?;
        let mut pres = HashMap::new();
        let mut changed = std::collections::BTreeSet::new();
        // precompiled module code (`<dir>/.cache`), kept under the instance's HMAC key and named
        // after the code's sha256 and the engine and kernel version (`I3CM_WASM_CACHE=off`: none)
        let key = if cache::off(false) { None } else { Some(store.wasm_cache_key()) };
        let code_cache = cache::Cache::new(dir.join(".cache"), &engine, key, env!("CARGO_PKG_VERSION"), "module");
        let mut keep = BTreeSet::new();
        let mut compiled = 0u64;
        for m in &store.model.catalog.modules {
            if m.operations.is_empty() {
                continue;
            }
            let path = dir.join(format!("{}.wasm", m.name));
            let bytes = std::fs::read(&path).map_err(|e| code_missing(e, &m.name, &path))?;
            // the code checked at the start (kept package or image bundle): the bytes compiled
            // are those read here, and they must be the checked ones
            let got = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes));
            if let Some(code) = store.model.code.get(&m.name)
                && code.wasm.as_deref() != Some(got.as_str())
            {
                // only this module is left without code; the start goes on (partial failure)
                tracing::error!(module = %m.name, "module code differs from the checked package or bundle; the file changed after the start check; its operations and hooks are refused");
                changed.insert(m.name.clone());
                continue;
            }
            // compiled once per code, wasmtime and kernel version; later starts take the
            // precompiled code (a damaged or foreign file is compiled again, never a start error)
            let started = std::time::Instant::now();
            let (comp, fresh) = match fitted_take(&engine, &got) {
                // compiled by the start check of this process (no precompile cache)
                Some(c) => (c, false),
                None => code_cache.component(&got, &bytes).map_err(|e| code_invalid(e, &m.name))?,
            };
            tracing::info!(module = %m.name, ms = started.elapsed().as_millis() as u64, precompiled = !fresh, "module loaded");
            compiled += u64::from(fresh);
            keep.insert(code_cache.file_name(&got));
            let pre = link(&linker, &comp, &m.name)?;
            pres.insert(m.name.clone(), pre);
        }
        code_cache.prune(&keep);
        let ticks = Arc::new(AtomicU64::new(0));
        {
            let engine = engine.clone();
            let ticks = ticks.clone();
            // a weak handle: the thread ends once the runtime (and with it the engine) is gone
            let engine = engine.weak();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(TICK_MS));
                    let Some(engine) = engine.upgrade() else { return };
                    ticks.fetch_add(1, Ordering::SeqCst);
                    engine.increment_epoch();
                }
            });
        }
        let bound = bound_filters(&store.model)?;
        // workers installed next to the modules (`<dir>/workers/<name>/`)
        // precompiled workers are kept under the instance's HMAC key (`I3CM_WORKER_CACHE=off` or
        // `I3CM_WASM_CACHE=off`: none)
        let mut trust = trust.clone();
        trust.cache_key = if cache::off(true) { None } else { Some(store.wasm_cache_key()) };
        let workers = Arc::new(worker::Workers::load(&dir.join("workers"), &trust)?);
        store.set_workers_info(workers.list());
        let inner = Arc::new(Inner {
            engine,
            pres,
            changed,
            compiled,
            model: store.model.clone(),
            ticks,
            bound,
            synced: Default::default(),
            workers: workers.clone(),
            order_timeout_ms: AtomicU64::new(ORDER_TIMEOUT.as_millis() as u64),
            end_kernel_ms: AtomicU64::new(u64::MAX),
            end_pause_ms: AtomicU64::new(0),
            call_log_ms: AtomicU64::new(call_log),
        });
        // every order of the base (shortcuts, files of aspects, tools) runs the hooks as well
        store.set_order_runner(Arc::new(HookRunner { inner: inner.clone() }));
        Ok(Runtime { inner, store, workers })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The deadline of module code in an order (10 s, [`ORDER_TIMEOUT`]); tests shorten it.
    pub fn set_order_timeout(&self, d: Duration) {
        self.inner.order_timeout_ms.store(d.as_millis().max(1) as u64, Ordering::SeqCst);
    }

    /// The threshold of the call log in milliseconds (`I3CM_MODULE_CALL_LOG_MS` at the start;
    /// 0: every call of module code at `info`).
    pub fn set_call_log_ms(&self, ms: u64) {
        self.inner.call_log_ms.store(ms, Ordering::Relaxed);
    }

    /// Tests: the kernel's own work at the end of a transaction may take at most `limit` (as if
    /// the transaction's deadline came then; `None`: the deadline itself), and it takes `pause`
    /// longer after applying the transaction (as a large transaction would).
    #[doc(hidden)]
    pub fn set_end_kernel(&self, limit: Option<Duration>, pause: Duration) {
        self.inner.end_kernel_ms.store(limit.map(|d| d.as_millis() as u64).unwrap_or(u64::MAX), Ordering::SeqCst);
        self.inner.end_pause_ms.store(pause.as_millis() as u64, Ordering::SeqCst);
    }

    /// The installed workers.
    pub fn workers(&self) -> &worker::Workers {
        &self.workers
    }

    /// How many modules' code this runtime compiled at the start (the others came from the
    /// precompile cache).
    pub fn modules_compiled(&self) -> u64 {
        self.inner.compiled
    }

    /// Whether operation `op` of `module` is marked `secretResult`: its answer is never kept
    /// (idempotency store, generator runs).
    pub fn secret_result(&self, module: &str, op: &str) -> bool {
        op_def(&self.inner.model, module, op).is_some_and(|d| d.secret_result)
    }

    fn declared(&self, module: &str, op: &str) -> bool {
        self.inner.model.catalog.modules.iter().any(|m| m.name == module && m.operations.iter().any(|o| o.name == op))
    }

    /// Modules whose code changed after the start check (not compiled, refused).
    pub fn code_changed(&self) -> Vec<String> {
        self.inner.changed.iter().cloned().collect()
    }

    /// Run an operation of a module as one order in the caller's identity.
    pub async fn run_op(&self, ctx: &Ctx, module: &str, op: &str, params: &Value, tool: Option<&str>) -> IResult<Value> {
        self.run_op_lined(ctx, module, op, params, tool, None, None).await
    }

    /// As [`Self::run_op`], with a line of the audit trail written in the operation's own order
    /// (gone with it when the operation fails), and, for the pane routes, the pane of the agent
    /// looked up again inside that order: the same object, and `write` on it for input.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_op_lined(
        &self,
        ctx: &Ctx,
        module: &str,
        op: &str,
        params: &Value,
        tool: Option<&str>,
        line: Option<AuditLine<'_>>,
        pane: Option<PaneCheck>,
    ) -> IResult<Value> {
        if self.inner.changed.contains(module) {
            return Err(code_changed(module));
        }
        if !self.declared(module, op) || !self.inner.pres.contains_key(module) {
            return Err(BaseError::not_found("module.unknown_operation", "no such operation").with("module", module).with("op", op));
        }
        let audit = Audit { module: Some(module.into()), function: Some(op.into()), tool: tool.map(Into::into) };
        let mut session = self.store.begin(ctx, &audit).await?;
        if let Some(p) = pane {
            let checked = async {
                let t = self.store.pane_target_on(session.client(), ctx, p.agent).await?;
                if t.object != p.object || t.module != module {
                    return Err(i3cm_store::pane::no_provider(p.agent));
                }
                if p.write && !self.store.pane_writable_on(session.client(), ctx, p.object, &t.type_name).await? {
                    return Err(i3cm_store::pane::no_write(p.object));
                }
                Ok(())
            }
            .await;
            if let Err(e) = checked {
                session.abort().await;
                return Err(e);
            }
        }
        if let Some(l) = line {
            session.mark_wrote();
            if let Err(e) = session.audit(ctx, 0, Some(module), Some(op), l.action, Some(l.target)).await {
                session.abort().await;
                return Err(e);
            }
        }
        let (mut v, written) = self.run_in_reporting(session, ctx, module, op, params).await?;
        // over REST the answer also says what the operation wrote (the kernel's account, not the
        // module's); an object answer gets `_written`, other answers stay as they are
        if let Value::Object(o) = &mut v {
            match (tool, written) {
                (Some("api"), Some(w)) => {
                    o.insert("_written".into(), serde_json::to_value(w).unwrap_or_default());
                }
                // the key is the kernel's: a module's own `_written` never reaches a caller
                _ => {
                    o.remove("_written");
                }
            }
        }
        Ok(v)
    }

    /// Run an operation inside an already open session (scheduler: the claim is part of it).
    /// The answer is the module's own; what the order wrote stays out of it.
    pub(crate) async fn run_in(&self, session: Session, ctx: &Ctx, module: &str, op: &str, params: &Value) -> IResult<Value> {
        let v = self.run_in_reporting(session, ctx, module, op, params).await?.0;
        // a schedule or generator keeps no secret: nobody asked for it
        Ok(if self.secret_result(module, op) { i3cm_store::uploads::secret_result_answer() } else { v })
    }

    /// Run an operation inside an already open session; also returns what the order wrote.
    async fn run_in_reporting(
        &self,
        session: Session,
        ctx: &Ctx,
        module: &str,
        op: &str,
        params: &Value,
    ) -> IResult<(Value, Option<i3cm_store::order::Written>)> {
        // an operation for hooks only: no request, schedule or user function runs it
        if hook_only(&self.inner.model, module, op) {
            session.abort().await;
            return Err(hook_only_error(module, op));
        }
        // an operation only the kernel starts (folder operations, uploads) runs from no request,
        // schedule or user function either
        // TODO(folder operations, uploads): the kernel's own start of these operations comes with
        // the folder routes on coincident structures and uploads into folders
        if op_def(&self.inner.model, module, op).is_some_and(|d| d.kernel_only) {
            session.abort().await;
            return Err(kernel_only_error(module, op));
        }
        // an agent a person invited read only runs data sources only
        if ctx.delegated.as_ref().is_some_and(|d| d.read_only) && !op_def(&self.inner.model, module, op).is_some_and(|d| d.data_source) {
            session.abort().await;
            return Err(BaseError::not_found("rights.denied", "not allowed or not found")
                .with("module", module)
                .with("op", op)
                .with("reason", "readOnlyAgent")
                .hint("an agent invited read only runs only operations declared as data sources"));
        }
        // an operation only a request starts: not a schedule or generator; for `humanOnly` the
        // account is a person's
        if let Some(d) = op_def(&self.inner.model, module, op).filter(|d| d.direct()) {
            if !ctx.requested {
                session.abort().await;
                return Err(direct_only_error(module, op));
            }
            if d.human_only {
                match self.store.is_person_on(session.client(), ctx.tenant, ctx.me()).await {
                    Ok(true) => {}
                    Ok(false) => {
                        session.abort().await;
                        return Err(human_only_error(module, op));
                    }
                    Err(e) => {
                        session.abort().await;
                        return Err(e);
                    }
                }
            }
        }
        // the operations behind a module's pane: only from the pane routes, which resolved them
        if is_pane_op(&self.inner.model, module, op) && ctx.pane_op.as_ref().is_none_or(|(m, o)| m != module || o != op) {
            session.abort().await;
            return Err(pane_only_error(module, op));
        }
        // a module whose lifecycle hooks have not run for the installed version (a failed
        // upgrade) answers nothing until they have
        if let Err(e) = module_gate(&self.inner, &self.store, session.client(), ctx.tenant, module).await {
            session.abort().await;
            return Err(e.with("op", op));
        }
        let (mut session, v) = run_open(&self.inner, &self.store, session, ctx, module, op, params, "operation", "").await?;
        let mut c = ctx.clone();
        // the answer is recorded with the data: a repeat after a crash finds it; an answer with a
        // secret only as the marker (a repeat answers `idempotency.secret_result`)
        session.set_answer(if self.secret_result(module, op) { i3cm_store::uploads::secret_result_answer() } else { v.clone() });
        let done = session.finish(&self.store, &mut c, true).await?;
        Ok((v, done.written))
    }

    /// A generic order with hooks: before hooks may reject, after hooks run in the same order.
    pub async fn execute(&self, ctx: &mut Ctx, order: &Order) -> IResult<OrderResult> {
        execute_with(&self.inner, &self.store, ctx, order).await
    }

    /// A generic order with hooks inside an already open session (generators: the claim of the
    /// run is part of it).
    pub(crate) async fn execute_in(&self, session: Session, ctx: &mut Ctx, order: &Order) -> IResult<OrderResult> {
        if order.ops.is_empty() {
            session.abort().await;
            return Err(BaseError::invalid("order.empty", "order without operations"));
        }
        execute_session(&self.inner, &self.store, session, ctx, order).await
    }
}

/// How long a module seen able to run in a tenant is taken as such without asking again (a sync
/// of another container may hold it meanwhile).
const GATE_MEMO: Duration = Duration::from_secs(30);

fn gate_memo(inner: &Inner, tenant: Uuid, module: &str) -> bool {
    inner.synced.lock().unwrap_or_else(|e| e.into_inner()).get(&(tenant, module.to_string())).is_some_and(|t| t.elapsed() < GATE_MEMO)
}

fn gate_remember(inner: &Inner, tenant: Uuid, module: &str) {
    let mut m = inner.synced.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 100_000 {
        m.retain(|_, t| t.elapsed() < GATE_MEMO);
    }
    m.insert((tenant, module.to_string()), std::time::Instant::now());
}

fn upgrade_pending(module: &str) -> BaseError {
    BaseError::conflict(
        "module.upgrade_pending",
        "the module's lifecycle hooks have not run for its installed version in this tenant, or its last sync failed",
    )
    .with("module", module)
}

/// `module.upgrade_pending` for a module that cannot run in the tenant: its lifecycle hooks did
/// not run for its installed version (failed, or waiting for module code), or the last module
/// sync left it failed. Its operations, its hooks in orders of others and calls to it are refused
/// alike. A module seen able to run (active, version recorded) is remembered for a short while.
async fn module_gate<C: tokio_postgres::GenericClient>(inner: &Inner, store: &Store, c: &C, tenant: Uuid, module: &str) -> IResult<()> {
    if gate_memo(inner, tenant, module) {
        return Ok(());
    }
    let (blocked, memo) = store.module_blocked_on(c, tenant, module).await?;
    // placement rules that changed wait for their run in the tenant
    if blocked || store.rules_pending_on(c, tenant, module).await? {
        return Err(upgrade_pending(module));
    }
    if memo {
        gate_remember(inner, tenant, module);
    }
    Ok(())
}

/// `module_gate` inside an open order, on the order's own connection (no second connection while
/// the order holds one). An order running lifecycle hooks may have recorded the module's version
/// itself (its own hooks seeing the objects they write): it decides by what it sees, and that
/// answer is not remembered (the order may still be aborted).
async fn module_gate_in(inner: &Inner, shared: &Shared, tenant: Uuid, module: &str) -> IResult<()> {
    if gate_memo(inner, tenant, module) {
        return Ok(());
    }
    let g = shared.session.lock().await;
    let Some(sess) = g.as_ref() else {
        drop(g);
        let c = shared.store.client().await?;
        return module_gate(inner, &shared.store, &**c, tenant, module).await;
    };
    let (blocked, memo) = shared.store.module_blocked_on(sess.client(), tenant, module).await?;
    let lifecycle = sess.is_lifecycle();
    let blocked = blocked || (!lifecycle && shared.store.rules_pending_on(sess.client(), tenant, module).await?);
    drop(g);
    if blocked {
        return Err(upgrade_pending(module));
    }
    if memo && !lifecycle {
        gate_remember(inner, tenant, module);
    }
    Ok(())
}

/// Run an operation inside an open session and hand the session back, still open (the caller
/// commits or aborts it); on an error the session is aborted.
/// `grant`: the frame is the operation a request started (not a hook); kept for callers, tickets
/// need no grant.
#[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
async fn run_open(
    inner: &Arc<Inner>,
    store: &Store,
    session: Session,
    ctx: &Ctx,
    module: &str,
    op: &str,
    params: &Value,
    kind: &'static str,
    on: &str,
) -> IResult<(Session, Value)> {
    let order = shared_with(inner, store, session);
    // the person who made the request (not an agent a person invited, not the kernel)
    let requester = (ctx.requested && ctx.delegated.is_none() && !ctx.me().is_nil()).then(|| i3cm_store::module_agents::Requester {
        account: ctx.me(),
        guardian: ctx.subject.guardian,
        session: ctx.session,
        personal_tool: ctx.personal_tool,
    });
    let asked = Asked { requester, secret: op_def(&inner.model, module, op).is_some_and(|d| d.secret_result) };
    let res = run_frame(
        inner.clone(),
        order.clone(),
        ctx.clone(),
        module.to_string(),
        op.to_string(),
        0,
        true,
        "",
        (kind, "", on),
        params.to_string(),
        asked,
    )
    .await;
    // a kernel error keeps its kind (status): it is not passed through the module's error text
    let mut kernel: Option<BaseError> = None;
    match &res {
        Ok(Ok(_)) => {
            if let Some(e) = order.failure() {
                kernel = Some(e);
            } else {
                let mut c = ctx.clone();
                // an operation called by route inside an explicit transaction is a request of it:
                // its filter hooks and transaction hooks wait for the end, as for an order
                let step = ctx.order.transaction.is_some() && !ctx.order.tx_end;
                let end = async {
                    if !step {
                        settle(inner, &order, &mut c).await?;
                    }
                    settle_rules(&order, &mut c).await?;
                    if step {
                        transaction::step_phase(inner, &order, &mut c).await
                    } else {
                        transaction::transaction_phase(inner, &order, &mut c).await
                    }
                };
                // the first failed order or call of the module comes first: a later error
                // may only be its consequence (an aborted transaction)
                if let Err(e) = end.await {
                    kernel = Some(order.failure().unwrap_or(e));
                } else if let Some(e) = order.failure() {
                    kernel = Some(e);
                }
            }
        }
        // the module passed on the error of a failed order or call: the kernel's own error
        // keeps its status
        Ok(Err(e)) => {
            if let Some(f) = order.failure()
                && module_error(e).error_id == f.error_id
            {
                kernel = Some(f);
            }
        }
        Err(_) => {}
    }
    let session = order.session.lock().await.take();
    let Some(session) = session else { return Err(BaseError::internal("order lost its session")) };
    if let Some(e) = kernel {
        session.discard_staged(store);
        session.abort().await;
        return Err(order.scrub(e).with("module", module).with("op", op));
    }
    match res {
        Ok(Ok(out)) => {
            let v: Value = serde_json::from_str(&out).unwrap_or(Value::String(out));
            Ok((session, v))
        }
        Ok(Err(e)) => {
            session.discard_staged(store);
            session.abort().await;
            // the module may pass on the error of a nested order naming a whole it may not
            Err(order.scrub(module_error(&e)).with("module", module).with("op", op))
        }
        Err(trap) => {
            session.discard_staged(store);
            session.abort().await;
            let timeout = is_timeout(&trap);
            tracing::warn!(module = %module, op = %op, timeout, "module code failed, order aborted: {trap:#}");
            Err(BaseError::invalid(if timeout { "module.timeout" } else { "module.trap" }, "module code failed, order aborted")
                .with("module", module)
                .with("op", op)
                .with("detail", format!("{trap:#}")))
        }
    }
}

fn shared_with(inner: &Inner, store: &Store, session: Session) -> Arc<Shared> {
    shared_within(inner, store, session, Duration::from_millis(inner.order_timeout_ms.load(Ordering::SeqCst)), None)
}

/// The shared state of an order whose module code has `budget` (the order deadline, or the
/// shorter time of a view provider).
fn shared_within(inner: &Inner, store: &Store, session: Session, budget: Duration, memory: Option<usize>) -> Arc<Shared> {
    let now = inner.ticks.load(Ordering::SeqCst);
    // a run of several module calls in one order (lifecycle hooks): the protection an earlier
    // call left
    let protected = session.protected().cloned();
    Arc::new(Shared {
        store: store.clone(),
        session: Mutex::new(Some(session)),
        deadline_tick: Arc::new(AtomicU64::new(now + (budget.as_millis() as u64 / TICK_MS).max(1))),
        budget_ticks: (budget.as_millis() as u64 / TICK_MS).max(1),
        statement_ms: AtomicU64::new(0),
        end: std::sync::Mutex::new(None),
        cap_tick: AtomicU64::new(u64::MAX),
        trans: std::sync::Mutex::new(BTreeMap::new()),
        puts: std::sync::atomic::AtomicU32::new(0),
        worker_running: std::sync::atomic::AtomicBool::new(false),
        commit: std::sync::Mutex::new(vec![]),
        changes: std::sync::Mutex::new(BTreeMap::new()),
        protected: std::sync::Mutex::new(protected),
        old: std::sync::Mutex::new(BTreeMap::new()),
        types_before: std::sync::Mutex::new(BTreeMap::new()),
        memory,
        failed: std::sync::Mutex::new(None),
        unnamed: std::sync::Mutex::new(BTreeMap::new()),
    })
}

async fn execute_with(inner: &Arc<Inner>, store: &Store, ctx: &mut Ctx, order: &Order) -> IResult<OrderResult> {
    if order.ops.is_empty() {
        return Err(BaseError::invalid("order.empty", "order without operations"));
    }
    let session = store.begin(ctx, &Audit::default()).await?;
    execute_session(inner, store, session, ctx, order).await
}

/// A generic order with hooks inside an already open session.
async fn execute_session(inner: &Arc<Inner>, store: &Store, session: Session, ctx: &mut Ctx, order: &Order) -> IResult<OrderResult> {
    let shared = shared_with(inner, store, session);
    let res = async {
        // the first failed order or call of a hook comes first, and nothing runs on after it: a
        // later error may only be its consequence (an aborted transaction)
        let first = |e: BaseError| shared.failure().unwrap_or(e);
        for (i, op) in order.ops.iter().enumerate() {
            apply_with_hooks(inner, &shared, ctx, op, 0).await.map_err(|e| first(e).with("op_index", i))?;
            if let Some(e) = shared.failure() {
                return Err(e.with("op_index", i));
            }
        }
        protected_into(&shared, ctx);
        // a request of an explicit transaction leaves the filter hooks to its end: a drone must not
        // find work in a state that is still pending
        if !(ctx.order.transaction.is_some() && !ctx.order.tx_end) {
            settle(inner, &shared, ctx).await.map_err(first)?;
        }
        protected_into(&shared, ctx);
        if let Some(e) = shared.failure() {
            return Err(e);
        }
        // placement rules and assurances: after the hooks, before the transaction hooks
        settle_rules(&shared, ctx).await.map_err(first)?;
        // a request of a long transaction: its transaction hooks run once, at its end
        if ctx.order.transaction.is_some() && !ctx.order.tx_end {
            transaction::step_phase(inner, &shared, ctx).await.map_err(first)?;
        } else {
            transaction::transaction_phase(inner, &shared, ctx).await.map_err(first)?;
        }
        // a hook that went on after a failed order or call does not get half of it committed
        match shared.failure() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    .await;
    let session = shared.session.lock().await.take().ok_or_else(|| BaseError::internal("order lost its session"))?;
    match res {
        Ok(()) => session.finish(store, ctx, !order.dry_run).await,
        Err(e) => {
            session.discard_staged(store);
            session.abort().await;
            // no answer names a whole the kernel linked a new object to (`unnamed`)
            Err(shared.scrub(e))
        }
    }
}

/// The end of an explicit transaction with the hooks of module code: the filter memberships of
/// its objects before the transaction, then the transaction applied, the filter hooks and
/// placement rules on its end state (transitions against the state before it), the transaction
/// hooks, and the kernel's end checks in `finish`.
async fn end_transaction(inner: &Arc<Inner>, store: &Store, session: Session, ctx: &mut Ctx, objects: Vec<Uuid>) -> IResult<OrderResult> {
    let shared = shared_with(inner, store, session);
    // the wholes the requests of the transaction linked new objects to: named by no answer
    transaction::take_unnamed(&shared).await?;
    // applying a large transaction takes the kernel a while: each hook of the end gets the whole
    // budget of module code from its own start, the time of module code in all at most
    // END_BUDGET_FACTOR budgets (the kernel's work does not count), and an end that module code
    // called not past that code's own deadline; the kernel's own work is bounded by the
    // transaction's deadline
    let started = std::time::Instant::now();
    let tx = ctx.order.transaction.unwrap_or_default();
    let kernel_until = {
        let g = shared.session.lock().await;
        let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
        store.tx_time_left(s.client(), ctx.tenant, tx).await?
    };
    let kernel_until = match inner.end_kernel_ms.load(Ordering::SeqCst) {
        u64::MAX => kernel_until,
        ms => kernel_until.min(Duration::from_millis(ms)),
    };
    *shared.end.lock().unwrap_or_else(|e| e.into_inner()) = Some(EndClock {
        tx,
        tenant: ctx.tenant,
        dry: ctx.order.tx_dry,
        started,
        kernel_until,
        module_total: Duration::from_millis(shared.budget_ticks * TICK_MS * END_BUDGET_FACTOR),
        module_done: Duration::ZERO,
        running: None,
        depth: 0,
    });
    let cap = END_CALLER.try_with(|t| *t).unwrap_or(u64::MAX);
    shared.cap_tick.store(cap, Ordering::SeqCst);
    shared.deadline_tick.fetch_min(cap, Ordering::SeqCst);
    // module code inside the end cannot end a transaction again (`tx.nested_end`)
    let res = END_CALLER
        .scope(cap, async {
            let first = |e: BaseError| shared.failure().unwrap_or(e);
            if !inner.bound.is_empty() {
                for id in &objects {
                    let m = membership(inner, &shared, ctx, *id).await?;
                    shared.trans.lock().unwrap_or_else(|e| e.into_inner()).insert(*id, m);
                }
                // what a request deleted leaves the filters it was in before that request
                transaction::take_gone(inner, &shared).await?;
                shared.kernel_check("memberships")?;
            }
            {
                let mut g = shared.session.lock().await;
                let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
                s.tx_apply(store).await?;
            }
            let pause = inner.end_pause_ms.load(Ordering::SeqCst);
            if pause > 0 {
                tokio::time::sleep(Duration::from_millis(pause)).await;
            }
            shared.kernel_check("apply")?;
            settle(inner, &shared, ctx).await.map_err(first)?;
            protected_into(&shared, ctx);
            if let Some(e) = shared.failure() {
                return Err(e);
            }
            shared.kernel_check("settle")?;
            settle_rules(&shared, ctx).await.map_err(first)?;
            shared.kernel_check("placement rules")?;
            // the transaction hooks: once per type, on the end state, over all its requests
            transaction::end_phase(inner, &shared, ctx).await.map_err(first)?;
            match shared.failure() {
                Some(e) => Err(e),
                None => shared.kernel_check("transaction hooks"),
            }
        })
        .await;
    let session = shared.session.lock().await.take().ok_or_else(|| BaseError::internal("order lost its session"))?;
    match res {
        Ok(()) => {
            let commit = !ctx.order.tx_dry;
            session.finish(store, ctx, commit).await
        }
        Err(e) => {
            session.discard_staged(store);
            session.abort().await;
            Err(shared.scrub(e))
        }
    }
}

/// Sections a lifecycle hook may ask for (`{"more": true, "state": …}`), per hook and run.
const MAX_SECTIONS: u64 = 10_000;

/// Bytes of `state` (as JSON) a lifecycle hook may hand on to its next section.
const MAX_SECTION_STATE: usize = 1 << 20;

/// The hooks of module code for orders that reach the base by other ways than `POST /v1/orders`.
struct HookRunner {
    inner: Arc<Inner>,
}

/// Run the view provider `op` (`ns:op`) of a default view: a data source of its module, in the
/// caller's identity, on a transaction of its own that is rolled back (it only reads, and nothing
/// of it is audited or committed), with `budget` as its deadline.
async fn provide_view(inner: &Arc<Inner>, store: &Store, ctx: &Ctx, op: &str, params: Value, budget: Duration) -> IResult<Value> {
    let (module, name) = op
        .split_once(':')
        .ok_or_else(|| BaseError::invalid("defaultView.provider_unknown", "the view provider is no ns:op").with("provider", op))?;
    if inner.changed.contains(module) {
        return Err(code_changed(module));
    }
    let source = inner
        .model
        .catalog
        .modules
        .iter()
        .any(|m| m.name == module && m.operations.iter().any(|o| o.name == name && o.data_source && !o.hook_only));
    if !source {
        return Err(BaseError::invalid("defaultView.provider_not_data_source", "a view provider is an operation marked dataSource")
            .with("provider", op));
    }
    if ctx.inactive.contains(module) {
        return Err(
            BaseError::not_found("module.inactive", "the module of the view provider is not active in this tenant").with("module", module)
        );
    }
    if !inner.pres.contains_key(module) {
        return Err(BaseError::conflict("module.no_runtime", "the module's code is not loaded on this server").with("module", module));
    }
    let audit = Audit { module: Some(module.into()), function: Some(name.into()), tool: Some("defaultView".into()) };
    let session = store.begin(ctx, &audit).await?;
    if let Err(e) = module_gate(inner, store, session.client(), ctx.tenant, module).await {
        session.abort().await;
        return Err(e.with("op", name));
    }
    let order = shared_within(inner, store, session, budget, Some(PROVIDER_MEMORY));
    let res = run_frame(
        inner.clone(),
        order.clone(),
        ctx.clone(),
        module.to_string(),
        name.to_string(),
        0,
        false,
        "data source",
        ("view provider", "", ""),
        params.to_string(),
        Asked::default(),
    )
    .await;
    if let Some(session) = order.session.lock().await.take() {
        session.discard_staged(store);
        session.abort().await;
    }
    // a failed call the module caught still fails the provider (a trap, the time above all, says
    // more)
    if let (Some(e), Ok(_)) = (order.failure(), &res) {
        return Err(e.with("module", module).with("op", name));
    }
    match res {
        Ok(Ok(out)) if out.len() > i3cm_store::defaultview::MAX_PROVIDER_ANSWER => {
            Err(BaseError::invalid("defaultView.provider_bad_answer", "the view provider's answer is too large")
                .with("module", module)
                .with("op", name)
                .with("limit", i3cm_store::defaultview::MAX_PROVIDER_ANSWER as u64))
        }
        Ok(Ok(out)) => serde_json::from_str(&out).map_err(|_| {
            BaseError::invalid("defaultView.provider_bad_answer", "the view provider answered no JSON")
                .with("module", module)
                .with("op", name)
        }),
        // the module's own error: under a kernel id, its id apart (it must not pose as a kernel error)
        Ok(Err(e)) => Err(BaseError::invalid("defaultView.provider_failed", "the view provider returned an error")
            .with("module", module)
            .with("op", name)
            .with("moduleError", i3cm_store::defaultview::module_error_id(&module_error(&e).error_id))),
        Err(trap) => {
            let timeout = is_timeout(&trap);
            tracing::warn!(module = %module, op = %name, timeout, "the view provider failed: {trap:#}");
            Err(BaseError::invalid(if timeout { "module.timeout" } else { "module.trap" }, "the view provider failed")
                .with("module", module)
                .with("op", name)
                .with("detail", format!("{trap:#}")))
        }
    }
}

impl i3cm_store::OrderRunner for HookRunner {
    fn provide_view<'a>(
        &'a self,
        store: &'a Store,
        ctx: &'a Ctx,
        op: &'a str,
        params: Value,
        budget: Duration,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = IResult<Value>> + Send + 'a>> {
        Box::pin(provide_view(&self.inner, store, ctx, op, params, budget))
    }

    fn run<'a>(
        &'a self,
        store: &'a Store,
        ctx: &'a mut Ctx,
        order: &'a Order,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = IResult<OrderResult>> + Send + 'a>> {
        Box::pin(execute_with(&self.inner, store, ctx, order))
    }

    fn run_in<'a>(
        &'a self,
        store: &'a Store,
        session: Session,
        ctx: &'a mut Ctx,
        order: &'a Order,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = IResult<OrderResult>> + Send + 'a>> {
        Box::pin(async move {
            if order.ops.is_empty() {
                session.abort().await;
                return Err(BaseError::invalid("order.empty", "order without operations"));
            }
            execute_session(&self.inner, store, session, ctx, order).await
        })
    }

    fn end_transaction<'a>(
        &'a self,
        store: &'a Store,
        session: Session,
        ctx: &'a mut Ctx,
        objects: Vec<Uuid>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = IResult<OrderResult>> + Send + 'a>> {
        Box::pin(end_transaction(&self.inner, store, session, ctx, objects))
    }

    fn lifecycle<'a>(
        &'a self,
        store: &'a Store,
        session: Session,
        tenant: Uuid,
        module: &'a str,
        on: &'a str,
        params: Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = IResult<i3cm_store::Lifecycle>> + Send + 'a>> {
        Box::pin(async move {
            let Some(m) = self.inner.model.catalog.modules.iter().find(|m| m.name == module) else { return Ok((session, vec![])) };
            let hooks: Vec<&HookDef> = m.hooks.iter().filter(|h| h.on == on).collect();
            if hooks.is_empty() {
                return Ok((session, vec![]));
            }
            if self.inner.changed.contains(module) || !self.inner.pres.contains_key(module) {
                session.abort().await;
                return Err(code_changed(module));
            }
            // as the module's carrier (the first one), on the order's own connection: the carrier
            // an activation creates is visible there before the commit
            let Some(carrier) = m.carriers.first() else {
                session.abort().await;
                return Err(BaseError::invalid(
                    "module.no_carrier",
                    "a lifecycle hook runs as a carrier of its module, and the module has none",
                )
                .with("module", module));
            };
            let ctx = async {
                let account = store.module_carrier_on(session.client(), tenant, module, &carrier.name).await?;
                store.ctx_on(session.client(), tenant, account).await
            }
            .await;
            let mut ctx = match ctx {
                Ok(c) => c,
                Err(e) => {
                    session.abort().await;
                    return Err(e);
                }
            };
            ctx.order.as_module = true;
            let mut session = session;
            session.mark_lifecycle();
            // what would fail at a frozen object is left out and counted (`frozenSkipped`)
            session.skip_frozen();
            // resumed after a restart: from the hook that answered `more` last, with its state;
            // the hooks after it start afresh
            let mut given = params;
            let resume = given.get("resume").and_then(Value::as_str).map(str::to_string);
            // the reports of hooks that ended before a run in sections stopped: kept in its marker,
            // never handed to module code
            let mut reports: i3cm_store::HookReports =
                given.as_object_mut().and_then(|o| o.remove("reports")).and_then(|r| serde_json::from_value(r).ok()).unwrap_or_default();
            let mut fresh = given.clone();
            if let Some(o) = fresh.as_object_mut() {
                o.remove("state");
                o.remove("section");
                o.remove("resume");
            }
            let mut skipping = resume.is_some();
            for h in hooks {
                // the answer of an operation marked `secretResult` is never kept: no report
                let secret = op_def(&self.inner.model, module, &h.op).is_some_and(|d| d.secret_result);
                let mut params = fresh.clone();
                if skipping {
                    if Some(&h.op) != resume.as_ref() {
                        continue;
                    }
                    skipping = false;
                    params = given.clone();
                }
                let mut section: u64 = params.get("section").and_then(Value::as_u64).unwrap_or(0);
                loop {
                    // the audit names the carrier the hook runs as, beside the order's own identity
                    if let Err(e) = session.audit(&ctx, 0, Some(module), Some(&h.op), "lifecycle", Some(on)).await {
                        session.abort().await;
                        return Err(e);
                    }
                    let (s, mut answer) = run_open(&self.inner, store, session, &ctx, module, &h.op, &params, "lifecycle", on).await?;
                    session = s;
                    if answer.get("more").and_then(Value::as_bool) != Some(true) {
                        // only the last answer's report counts (earlier sections' are ignored),
                        // taken out of the answer and cut to its limit right here
                        if !secret && let Some(r) = answer.as_object_mut().and_then(|o| o.remove("report")).filter(|r| !r.is_null()) {
                            reports.push(i3cm_store::tenant::HookReport::new(&h.op, r));
                        }
                        break;
                    }
                    // a section: what the hook did so far commits, with the state it hands on;
                    // the next call continues in an order of its own
                    section += 1;
                    if section >= MAX_SECTIONS {
                        session.abort().await;
                        return Err(BaseError::invalid(
                            "module.too_many_sections",
                            "a lifecycle hook asked for more sections than allowed",
                        )
                        .with("module", module)
                        .with("op", h.op.clone())
                        .with("max", MAX_SECTIONS));
                    }
                    let state = answer.as_object_mut().and_then(|o| o.remove("state")).unwrap_or(Value::Null);
                    let size = i3cm_store::tenant::json_size(&state);
                    if size > MAX_SECTION_STATE {
                        session.abort().await;
                        return Err(BaseError::invalid(
                            "module.section_state_too_large",
                            "a lifecycle hook handed on more state than a section may carry",
                        )
                        .with("module", module)
                        .with("op", h.op.clone())
                        .with("bytes", size)
                        .with("max", MAX_SECTION_STATE)
                        .hint("hand on a cursor (the last id done), not the data"));
                    }
                    let mut base = params.clone();
                    if let Some(o) = base.as_object_mut() {
                        o.remove("state");
                        o.remove("section");
                        o.remove("resume");
                    }
                    // with the reports of the hooks that ended before, for a run resumed after a restart
                    let marker =
                        serde_json::json!({ "op": h.op, "on": on, "state": state, "section": section, "params": base, "reports": reports });
                    let next = async {
                        store.mark_sections(session.client(), tenant, module, Some(&marker)).await?;
                        session.mark_wrote();
                        let mut c = ctx.clone();
                        let skipped = session.frozen_skipped().clone();
                        let protected = session.protected().cloned();
                        session.finish(store, &mut c, true).await?;
                        let mut s = store
                            .begin(
                                &ctx,
                                &i3cm_store::session::Audit {
                                    module: Some(module.to_string()),
                                    function: Some("lifecycle".into()),
                                    tool: None,
                                },
                            )
                            .await?;
                        s.mark_lifecycle();
                        s.skip_frozen();
                        s.add_frozen_skipped(skipped);
                        s.carry_protected(protected);
                        if let Err(e) = store.mark_sections(s.client(), tenant, module, None).await {
                            s.abort().await;
                            return Err(e);
                        }
                        Ok(s)
                    };
                    session = next.await?;
                    if let Some(o) = params.as_object_mut() {
                        o.insert("state".into(), state);
                        o.insert("section".into(), Value::from(section));
                        o.remove("resume");
                    }
                }
            }
            if skipping {
                // the hook that asked for more sections is gone from the module's new code
                session.abort().await;
                return Err(BaseError::invalid(
                    "module.section_hook_gone",
                    "the lifecycle hook to continue in sections is no longer declared",
                )
                .with("module", module)
                .with("op", resume.unwrap_or_default())
                .with("on", on));
            }
            Ok((session, reports))
        })
    }
}

/// An error string returned by module code: a JSON error object or plain text.
fn module_error(e: &str) -> BaseError {
    // the status a module asks for (0.6.5): 400, 404, 409 or 422; anything else stays 400
    let status = serde_json::from_str::<Value>(e).ok().and_then(|v| v.get("status").and_then(Value::as_u64));
    match serde_json::from_str::<BaseError>(e) {
        Ok(mut b) => {
            b.kind = match status {
                Some(404) => i3cm_core::ErrorKind::NotFound,
                Some(409) => i3cm_core::ErrorKind::Conflict,
                Some(422) => i3cm_core::ErrorKind::Unprocessable,
                // only kernel errors carry these; a module cannot claim them for its own ids
                Some(401) if !b.error_id.contains(':') && b.error_id.starts_with("auth.") => i3cm_core::ErrorKind::Unauthenticated,
                _ => b.kind,
            };
            // kernel errors passed through module code keep their kind (status)
            b.kind = match b.error_id.as_str() {
                "lock.held"
                | "lock.expired"
                | "lock.too_many"
                | "version.changed"
                | "order.retry"
                | "tenant.busy"
                | "upload.consumed"
                | "upload.too_many_open"
                | "upload.staging_full"
                | "ticket.invalid"
                | "ticket.too_many"
                | "value.not_unique"
                | "integrity.not_unique"
                | "type.already_attached"
                | "tenant.last_admin"
                | "events.too_many"
                | "idempotency.conflict"
                | "idempotency.in_progress" => i3cm_core::ErrorKind::Conflict,
                "rights.denied"
                | "object.not_found"
                | "upload.not_found"
                | "content.none"
                | "text.none"
                | "reference.not_found"
                | "module.inactive"
                | "module.unknown_operation"
                | "module.unknown_carrier"
                | "lock.unknown"
                | "filter.unknown"
                | "tenant.unknown" => i3cm_core::ErrorKind::NotFound,
                "auth.account_inactive" => i3cm_core::ErrorKind::Unauthenticated,
                "room.protected" => i3cm_core::ErrorKind::Forbidden,
                _ => b.kind,
            };
            b
        }
        Err(_) => BaseError::invalid("module.error", "module code rejected the order").with("detail", e.to_string()),
    }
}

fn is_timeout(e: &wasmtime::Error) -> bool {
    matches!(e.downcast_ref::<wasmtime::Trap>(), Some(wasmtime::Trap::Interrupt))
}

/// What a hook learns about an operation: event, types of the object, object, text type.
type HookEvent = (&'static str, Vec<String>, Option<Uuid>, Option<String>);

/// Which (event, types) an operation touches, for hooks.
async fn hook_event(shared: &Shared, ctx: &Ctx, op: &Op) -> IResult<Option<HookEvent>> {
    let types_of = |uid: Uuid| async move {
        let g = shared.session.lock().await;
        let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
        shared.store.types_in(s.client(), ctx.tenant, uid).await
    };
    // objects created earlier in the order count as well
    let resolve = |id: String| async move { shared.session.lock().await.as_ref().and_then(|s| s.resolve_id(&id)) };
    Ok(match op {
        Op::Create { types, .. } => Some(("create", types.keys().cloned().collect(), None, None)),
        // each object of a clone is created as by `create`, with the types taken over
        Op::CloneOne { step } => Some(("create", step.types.keys().cloned().collect(), None, None)),
        Op::Update { id, .. } | Op::Delete { id } => {
            let Some(uid) = resolve(id.clone()).await else { return Ok(None) };
            Some((if matches!(op, Op::Delete { .. }) { "delete" } else { "update" }, types_of(uid).await?, Some(uid), None))
        }
        Op::Content { id, .. } | Op::SetContent { id, .. } => {
            let Some(uid) = resolve(id.clone()).await else { return Ok(None) };
            Some(("content", types_of(uid).await?, Some(uid), None))
        }
        Op::Freeze { id } => {
            let Some(uid) = resolve(id.clone()).await else { return Ok(None) };
            // a before hook may write: it runs only for a caller who may freeze the object (the
            // operation refuses everyone else, without hooks)
            let may = {
                let g = shared.session.lock().await;
                let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
                shared.store.may_on(s.client(), ctx, uid, i3cm_core::catalog::Art::Freeze, None).await?
            };
            if !may {
                return Ok(None);
            }
            Some(("freeze", types_of(uid).await?, Some(uid), None))
        }
        Op::Text { id, text_type, .. } | Op::SetText { id, text_type, .. } => {
            let Some(uid) = resolve(id.clone()).await else { return Ok(None) };
            Some(("text", types_of(uid).await?, Some(uid), Some(text_type.clone())))
        }
        // hiding and showing again: hooks of the object's types (before hooks only read)
        Op::Hide { id, .. } | Op::Unhide { id } => {
            let Some(uid) = resolve(id.clone()).await else { return Ok(None) };
            Some((if matches!(op, Op::Hide { .. }) { "hide" } else { "unhide" }, types_of(uid).await?, Some(uid), None))
        }
        // attaching a type is creating that type on an existing object: its create hooks run
        Op::Attach { id, type_name, .. } => {
            let Some(uid) = resolve(id.clone()).await else { return Ok(None) };
            Some(("create", vec![type_name.clone()], Some(uid), None))
        }
        // detaching a type deletes that type's part; hooks of the other types do not run
        Op::Detach { id, type_name } => {
            let Some(uid) = resolve(id.clone()).await else { return Ok(None) };
            Some(("delete", vec![type_name.clone()], Some(uid), None))
        }
        // move sets no values (checked by the rights remove and place); link and unlink have
        // their own events (link_events)
        _ => None,
    })
}

/// A part a delete takes along whose modules' delete hooks run for it: the part, its types, and
/// the modules whose hooks run (see `i3cm_store::order::cascade_fires`).
pub(crate) type PartEvent = i3cm_store::order::CascadePart;

/// The parts of a `delete` (event `ev`) that fire delete hooks: a part deleted with its whole
/// fires the delete hooks of every module whose type it carries, unless it hangs at the wholes
/// the delete takes along over part references of that module only (the module's own whole-part
/// structure, guarded by its own link hooks; a folder of a module with thousands of documents
/// filed over the module's own reference reads their types not even). The kernel's references
/// and those of other modules count as foreign, whatever types the object deleted carries. Read
/// only when an active module has a delete hook (or a transaction hook on deletes); then the
/// session lays out the parts in one read per level and the types of the parts reached over a
/// foreign reference in one more, and the delete refuses if they change meanwhile. Kernel types
/// have no module hooks.
async fn cascade_events(rt: &Inner, shared: &Shared, ctx: &mut Ctx, op: &Op, ev: &Option<HookEvent>) -> IResult<Vec<PartEvent>> {
    let (Op::Delete { .. }, Some(("delete", _, Some(_), _))) = (op, ev) else { return Ok(vec![]) };
    let watching: BTreeSet<String> = rt
        .model
        .catalog
        .modules
        .iter()
        .filter(|m| !ctx.inactive.contains(&m.name) && m.name != "base")
        .filter(|m| {
            m.hooks.iter().any(|h| {
                h.filter.is_none()
                    && if h.phase == i3cm_core::catalog::TRANSACTION_PHASE { h.wants_any(["delete"]) } else { h.on == "delete" }
            })
        })
        .map(|m| m.name.clone())
        .collect();
    if watching.is_empty() {
        return Ok(vec![]);
    }
    let mut g = shared.session.lock().await;
    let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
    let parts = s.cascade_parts(&shared.store, ctx, op, &watching).await?;
    // transaction hooks see these parts as deleted: those the caller cannot read are named by
    // no answer, and a transaction hook refusing over them is the generic `delete.part_refused`
    if !parts.is_empty() && transaction::record(&rt.model, &ctx.inactive) != transaction::Record::Nothing {
        let ids: Vec<Uuid> = parts.iter().map(|p| p.id).collect();
        let hidden = s.unreadable(&shared.store, ctx, &ids).await?;
        let mut u = shared.unnamed.lock().unwrap_or_else(|e| e.into_inner());
        for x in hidden {
            u.entry(x).or_insert(PART_REFUSED);
        }
    }
    Ok(parts)
}

/// The generic refusals that stand for errors over objects no answer names (`Shared::unnamed`).
const PART_REFUSED: &str = "delete.part_refused";
const GENERIC_REFUSALS: [&str; 5] = ["create.link_refused", "clone.link_refused", "link.replace_refused", "unlink.refused", PART_REFUSED];

/// The generic refusal `id` (one of [`GENERIC_REFUSALS`]).
fn generic_refusal(id: &str) -> BaseError {
    match id {
        "clone.link_refused" => BaseError::conflict("clone.link_refused", "a module refused a link of an object of the clone to a whole"),
        "link.replace_refused" => i3cm_store::order::replace_refused(),
        "unlink.refused" => i3cm_store::order::unlink_refused(),
        PART_REFUSED => BaseError::conflict(PART_REFUSED, "a module refused the delete of a part of the object"),
        _ => BaseError::conflict("create.link_refused", "a module refused a link of the new object to a whole"),
    }
}

/// The answer to a delete hook that failed with `e` for `part`, a part deleted with the object
/// named: for a part the caller cannot read, one generic error (`delete.part_refused`) naming
/// nothing of the part or the hook's error (it also stands for a failed `call` or `order` of the
/// hook); otherwise the hook's own error.
async fn part_refusal(shared: &Shared, ctx: &Ctx, e: BaseError, part: Uuid) -> BaseError {
    let known = shared.unnamed.lock().unwrap_or_else(|e| e.into_inner()).get(&part) == Some(&PART_REFUSED);
    let unreadable = if known {
        vec![part]
    } else {
        let mut g = shared.session.lock().await;
        match g.as_mut() {
            Some(s) => s.unreadable(&shared.store, &mut ctx.clone(), &[part]).await.unwrap_or_else(|_| vec![part]),
            None => vec![part],
        }
    };
    if unreadable.is_empty() {
        return shared.scrub(e);
    }
    let generic = retry_or(e, PART_REFUSED);
    shared.replace_failure(&generic);
    generic
}

/// The generic refusal `id` for a hook's error `e` over an object the caller cannot read; a
/// refusal that only asks to repeat the request stays that, without its parameters (so a client
/// still repeats it).
fn retry_or(e: BaseError, id: &str) -> BaseError {
    if i3cm_store::transactions::is_transient(&e) {
        let mut e = e;
        e.params.clear();
        return e;
    }
    generic_refusal(id)
}

/// The answer to a transaction hook that failed with `e` (`params`: its page of changes): over a
/// part a delete took along that the caller cannot read (in `Shared::unnamed` as
/// `delete.part_refused`), the generic refusal; otherwise `e` naming nothing of `unnamed`.
pub(crate) fn tx_hook_refusal(shared: &Shared, e: BaseError, params: &Value) -> BaseError {
    let text = params.to_string();
    let over_part =
        shared.unnamed.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(w, id)| *id == PART_REFUSED && text.contains(&w.to_string()));
    if !over_part {
        return shared.scrub(e);
    }
    let generic = retry_or(e, PART_REFUSED);
    shared.replace_failure(&generic);
    generic
}

/// Attaching or detaching a type as the object's own hooks see it (`on: "attach" | "detach"`):
/// event, every type of the object (those it carries before the operation and the type named),
/// object, the type attached or detached. Hooks on any of these types run, so a module sees a type
/// of another module attached to an object that carries its own type, and may refuse it.
type TypingEvent = (&'static str, Vec<String>, Uuid, String);

async fn typing_event(model: &Model, shared: &Shared, ctx: &Ctx, op: &Op) -> IResult<Option<TypingEvent>> {
    let (on, id, t) = match op {
        Op::Attach { id, type_name, .. } => ("attach", id, type_name),
        Op::Detach { id, type_name } => ("detach", id, type_name),
        _ => return Ok(None),
    };
    // nothing to read while no active module hooks attach or detach (object hooks)
    let hooked = model
        .catalog
        .modules
        .iter()
        .filter(|m| !ctx.inactive.contains(&m.name))
        .any(|m| m.hooks.iter().any(|h| h.on == on && h.phase != i3cm_core::catalog::TRANSACTION_PHASE));
    if !hooked {
        return Ok(None);
    }
    let g = shared.session.lock().await;
    let Some(s) = g.as_ref() else { return Ok(None) };
    let Some(uid) = s.resolve_id(id) else { return Ok(None) };
    let mut types = shared.store.types_in(s.client(), ctx.tenant, uid).await?;
    if !types.contains(t) {
        types.push(t.clone());
    }
    Ok(Some((on, types, uid, t.clone())))
}

/// A link or unlink as hooks see it: event, types of the object at the end, that object, the
/// end's name, the object at the other end, the reference.
type LinkEvent = (&'static str, Vec<String>, Uuid, String, Uuid, String);

/// The link events of an operation and what goes with them (see [`link_events`]).
#[derive(Default)]
struct LinkPlan {
    /// Both ends of every link the operation makes or ends.
    events: Vec<LinkEvent>,
    /// The wholes among their ends no answer names, each with the generic error that replaces a
    /// link hook's refusal when the caller cannot read the whole.
    unnamed: Vec<(Uuid, &'static str)>,
    /// The object a `create` with `sameWholeAs` or a clone step makes: in phase `before` it does
    /// not exist yet (hook parameter `new`).
    new: Option<Uuid>,
    /// The other ends (not named by the operation) of the links a `link` with `replace` or an
    /// `unlink` at an end ends, where a hook watches them, each with the generic error that
    /// replaces a refusal naming it when the caller cannot read it.
    others: Vec<(Uuid, &'static str)>,
}

/// Whether an active module watches the links of `reference` at end `end`: a link hook (any
/// phase) on that end, meant for that reference (as [`hooks_for_link`] matches it, before the
/// types of the object are known).
fn end_watched(model: &Model, inactive: &BTreeSet<String>, reference: &str, end: &str) -> bool {
    model.catalog.modules.iter().filter(|m| !inactive.contains(&m.name)).any(|m| {
        m.hooks.iter().any(|h| {
            h.filter.is_none()
                && h.on == "link"
                && h.end.as_deref() == Some(end)
                && !i3cm_core::paths::step_for(model, &h.type_name, end, Some(&m.name)).is_ok_and(|s| s.reference != reference)
        })
    })
}

/// The link events of an operation (both ends of every link it makes or ends), read before it
/// runs. Besides `link` and `unlink`: the links the kernel makes for a new object, which module
/// code sees like explicit links (a module guarding its wholes is asked for them as well): to the
/// wholes of a `create` with `sameWholeAs` (`planned`: the new object's id and those links, see
/// `Session::reserve_create`), and the wholes, links and incoming links of an object of a clone
/// (not `base:clonedFrom`, the kernel's). The new object does not exist yet: its types come from
/// the operation. Of a clone step only the ends some hook watches are laid out (a link hook on
/// that end, or a transaction hook that sees links), their types read in one batch.
async fn link_events(
    shared: &Shared,
    ctx: &Ctx,
    model: &Model,
    op: &Op,
    planned: Option<(Uuid, Vec<(String, Uuid)>)>,
    replaced: Vec<(String, Uuid, Uuid, Uuid)>,
) -> IResult<LinkPlan> {
    let g = shared.session.lock().await;
    let Some(s) = g.as_ref() else { return Ok(LinkPlan::default()) };
    let c = s.client();
    // the object a create or clone makes, with its types (as it will carry them)
    let mut new_object: Option<(Uuid, Vec<String>)> = None;
    let mut unnamed = vec![];
    let (on, links): (&'static str, Vec<(String, Uuid, Uuid)>) = match op {
        Op::Link { reference, from, to, .. } => {
            let (Some(a), Some(b)) = (s.resolve_id(from), s.resolve_id(to)) else { return Ok(LinkPlan::default()) };
            ("link", vec![(reference.clone(), a, b)])
        }
        Op::Unlink { reference: Some(r), id, end: None, .. } => {
            let Ok(lid) = Uuid::parse_str(id) else { return Ok(LinkPlan::default()) };
            ("unlink", shared.store.link_ends(c, ctx.tenant, r, lid).await?.map(|(a, b)| vec![(r.clone(), a, b)]).unwrap_or_default())
        }
        Op::Unlink { reference, id, end: Some(end), target } => {
            let Some(obj) = s.resolve_id(id) else { return Ok(LinkPlan::default()) };
            let tgt = target.as_deref().and_then(|t| s.resolve_id(t));
            // a target the caller cannot see: the kernel answers as for one not linked, so no
            // hook hears of a link to it (nor is it locked here); the caller's own account and
            // groups need no read right
            if let Some(t) = tgt
                && !s.is_new(t)
                && !ctx.subject.carriers.contains(&t)
                && !shared.store.sees(c, ctx, t).await?
            {
                return Ok(LinkPlan::default());
            }
            ("unlink", shared.store.links_at_end(c, ctx.tenant, obj, end, reference.as_deref(), tgt, ctx.module_code.as_deref()).await?)
        }
        Op::Create { types, same_whole_as: Some(_), .. } => {
            let Some((id, wholes)) = planned else { return Ok(LinkPlan::default()) };
            let explicit: BTreeSet<String> = types.keys().filter(|t| model.type_def(t).is_some()).cloned().collect();
            new_object = Some((id, model.implied_closure_in(&explicit, &ctx.inactive).into_iter().collect()));
            // the wholes of a model object: never named in an answer
            unnamed.extend(wholes.iter().map(|(_, w)| (*w, "create.link_refused")));
            ("link", wholes.into_iter().map(|(r, w)| (r, id, w)).collect())
        }
        Op::CloneOne { step } => {
            if !links_watched(model, &ctx.inactive) {
                return Ok(LinkPlan::default());
            }
            let id = step.id;
            new_object = Some((id, model.implied_closure_in(&step.explicit, &ctx.inactive).into_iter().collect()));
            unnamed.extend(step.wholes.iter().map(|(_, w, _)| *w).filter(|w| step.hidden.contains(w)).map(|w| (w, "clone.link_refused")));
            let mut l: Vec<(String, Uuid, Uuid)> = vec![];
            l.extend(step.wholes.iter().map(|(r, w, _)| (r.clone(), id, *w)));
            l.extend(step.links.iter().map(|(r, b, _)| (r.clone(), id, *b)));
            l.extend(step.incoming.iter().map(|(r, h, _)| (r.clone(), *h, id)));
            // `base:clonedFrom` is the kernel's (an explicit link over it is refused): no hooks
            ("link", l)
        }
        _ => return Ok(LinkPlan::default()),
    };
    let new = new_object.as_ref().map(|(n, _)| *n);
    // the objects the operation names: every other end of a link it ends may be one the caller
    // cannot read
    let (named, generic): (Vec<Uuid>, &'static str) = match op {
        Op::Link { replace: true, .. } => (links.iter().flat_map(|(_, a, b)| [*a, *b]).collect(), "link.replace_refused"),
        Op::Unlink { id, end: Some(_), .. } => (s.resolve_id(id).into_iter().collect(), "unlink.refused"),
        _ => (vec![], ""),
    };
    // a `link` with `replace`: the links it ends first (laid out by `Session::reserve_replace`)
    // get unlink events before the link's own
    let links: Vec<(&'static str, String, Uuid, Uuid)> =
        replaced.into_iter().map(|(r, _, a, b)| ("unlink", r, a, b)).chain(links.into_iter().map(|(r, a, b)| (on, r, a, b))).collect();
    // the ends to lay out: of an explicit link or unlink both; of a link the kernel makes for a
    // new object only those a hook watches (a clone may take over thousands of links)
    let all = new.is_none() || transaction::hooks(model, &ctx.inactive).iter().any(|(_, h)| h.wants_any(["link", "part"]));
    let mut ends: Vec<(&'static str, String, Uuid, String, Uuid)> = vec![];
    for (on, r, a, b) in links {
        let Some(def) = model.ref_def(&r) else { continue };
        for (x, end, other) in [(a, &def.holder.end, b), (b, &def.target.end, a)] {
            if all || end_watched(model, &ctx.inactive, &r, end) {
                ends.push((on, r.clone(), x, end.clone(), other));
            }
        }
    }
    // a deleted end gets no unlink hook: only the live object lets go (and is written)
    let deleted = |on: &'static str, x: Uuid| async move {
        if on != "unlink" {
            return Ok::<bool, BaseError>(false);
        }
        let r = c
            .query_opt(
                "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NOT NULL",
                &[&ctx.tenant, &x],
            )
            .await
            .map_err(|e| BaseError::internal(e.to_string()))?;
        Ok(r.is_some())
    };
    let mut types: std::collections::HashMap<Uuid, Vec<String>> = std::collections::HashMap::new();
    if let Some((n, t)) = &new_object {
        // the other ends of a new object's links: one read
        let mut ids: Vec<Uuid> = ends.iter().map(|(_, _, x, _, _)| *x).filter(|x| x != n).collect();
        ids.sort();
        ids.dedup();
        types = shared.store.types_in_many(c, ctx.tenant, &ids).await?;
        types.insert(*n, t.clone());
    }
    let mut events = vec![];
    for (on, r, x, end, other) in ends {
        if deleted(on, x).await? {
            continue;
        }
        let t = match types.get(&x) {
            Some(t) => t.clone(),
            None if new_object.is_some() => vec![],
            None => shared.store.types_in(c, ctx.tenant, x).await?,
        };
        events.push((on, t, x, end, other, r));
    }
    let mut others: Vec<(Uuid, &'static str)> = vec![];
    if !named.is_empty() {
        for (_, _, x, _, o, _) in &events {
            for y in [*x, *o] {
                if !named.contains(&y) && !others.iter().any(|(z, _)| *z == y) {
                    others.push((y, generic));
                }
            }
        }
    }
    Ok(LinkPlan { events, unnamed, new, others })
}

/// Whether module code watches links in the tenant at all: a hook on `link` of an active module,
/// or a transaction hook (which sees the objects linked). The kernel's own links of a new object
/// are laid out for hooks only then.
fn links_watched(model: &Model, inactive: &BTreeSet<String>) -> bool {
    transaction::record(model, inactive) != transaction::Record::Nothing
        || model.catalog.modules.iter().filter(|m| !inactive.contains(&m.name)).any(|m| m.hooks.iter().any(|h| h.on == "link"))
}

/// `e` without the ids of `unnamed` (wholes taken from a model object or a clone's source):
/// parameters that mention one are left out, the description and hint name none.
fn unnamed_in(mut e: BaseError, unnamed: &[Uuid]) -> BaseError {
    if unnamed.is_empty() {
        return e;
    }
    let ids: Vec<String> = unnamed.iter().map(Uuid::to_string).collect();
    e.params.retain(|_, v| {
        let t = v.to_string();
        !ids.iter().any(|i| t.contains(i.as_str()))
    });
    for i in &ids {
        e.description = e.description.replace(i.as_str(), "(a whole)");
        if let Some(h) = &mut e.hint {
            *h = h.replace(i.as_str(), "(a whole)");
        }
    }
    e
}

/// The answer to a link hook that failed with `e` (`params`: what the hook was given). When the
/// link has a whole of `unnamed` at one end that the caller cannot read, one generic error
/// (`create.link_refused`, `clone.link_refused`) without anything of the hook's, which also stands
/// for a failure of a nested `call` or `order` of the hook: a refusal must not tell the caller how
/// a module sees a whole it cannot read. Otherwise the hook's own error, naming no whole of
/// `unnamed`.
async fn hook_refusal(shared: &Shared, ctx: &Ctx, e: BaseError, params: &Value) -> BaseError {
    let named: Vec<(Uuid, &'static str)> = {
        let text = params.to_string();
        let g = shared.unnamed.lock().unwrap_or_else(|e| e.into_inner());
        g.iter().filter(|(w, _)| text.contains(&w.to_string())).map(|(w, id)| (*w, *id)).collect()
    };
    if !named.is_empty() {
        let ids: Vec<Uuid> = named.iter().map(|(w, _)| *w).collect();
        let unreadable = {
            let mut g = shared.session.lock().await;
            match g.as_mut() {
                Some(s) => s.unreadable(&shared.store, &mut ctx.clone(), &ids).await,
                None => Ok(ids.clone()),
            }
        };
        // a failed read: as if unreadable (the generic error says least)
        let unreadable = unreadable.unwrap_or(ids);
        if let Some((_, id)) = named.iter().find(|(w, _)| unreadable.contains(w)) {
            let generic = retry_or(e, id);
            shared.replace_failure(&generic);
            return generic;
        }
    }
    shared.scrub(e)
}

/// Hooks on link or unlink at end `end` of objects of these types, in this phase.
fn hooks_for_link<'a>(
    model: &'a Model,
    inactive: &BTreeSet<String>,
    on: &str,
    phase: &str,
    types: &[String],
    end: &str,
    reference: &str,
) -> Vec<(&'a str, &'a HookDef)> {
    let mut out = vec![];
    for m in model.catalog.modules.iter().filter(|m| !inactive.contains(&m.name)) {
        for h in &m.hooks {
            if h.filter.is_some() || h.on != on || h.phase != phase || h.end.as_deref() != Some(end) {
                continue;
            }
            // the end as the hook's module means it (its own types first): a link of a reference
            // of another module with an end of the same name is not the hook's
            if i3cm_core::paths::step_for(model, &h.type_name, end, Some(&m.name)).is_ok_and(|s| s.reference != reference) {
                continue;
            }
            if hook_sees(model, types, &m.name, &h.type_name) {
                out.push((m.name.as_str(), h));
            }
        }
    }
    out
}

/// The placement rules and assurances of the order (see `Session::settle_rules`).
async fn settle_rules(shared: &Shared, ctx: &mut Ctx) -> IResult<()> {
    let mut g = shared.session.lock().await;
    let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
    s.settle_rules(&shared.store, ctx).await
}

/// Run the hooks in phase `commit` the order called for: read-only, on the end state of the
/// order (all operations and filter hooks done); any of them may still refuse the order.
async fn run_commit_hooks(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx) -> IResult<()> {
    let todo: Vec<CommitHook> = shared.commit.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for (module, op, _, params) in todo {
        if let Err(e) = hook_frame(rt, shared, ctx, &module, &op, 0, false, params.clone()).await {
            // a part a delete took along (see `cascade_events`), by any event the hook ran for
            let cascaded =
                std::iter::once(&params).chain(params["triggers"].as_array().into_iter().flatten()).any(|t| !t["deletedWith"].is_null());
            if cascaded && let Some(part) = params["id"].as_str().and_then(|x| Uuid::parse_str(x).ok()) {
                return Err(part_refusal(shared, ctx, e, part).await);
            }
            return Err(hook_refusal(shared, ctx, e, &params).await);
        }
    }
    Ok(())
}

fn hooks_for<'a>(
    model: &'a Model,
    inactive: &BTreeSet<String>,
    on: &str,
    phase: &str,
    types: &[String],
    text_type: Option<&str>,
) -> Vec<(&'a str, &'a HookDef)> {
    let mut out = vec![];
    // modules not active in the tenant run no hooks there
    for m in model.catalog.modules.iter().filter(|m| !inactive.contains(&m.name)) {
        for h in &m.hooks {
            if h.filter.is_some() || h.on != on || h.phase != phase {
                continue;
            }
            if let (Some(want), Some(tt)) = (&h.text_type, text_type)
                && want != tt
            {
                continue;
            }
            if hook_sees(model, types, &m.name, &h.type_name) {
                out.push((m.name.as_str(), h));
            }
        }
    }
    out
}

/// Whether type `t` is the settings of a person of a module other than `module`.
fn foreign_settings(model: &Model, t: &str, module: &str) -> bool {
    model.is_settings(t) && t != i3cm_core::catalog::PERSON_SETTINGS && Model::module_of(t) != module
}

/// Whether a hook of `module` on `hook_type` sees an object of `types`: one of its types is or
/// extends `hook_type`, not counting the settings of other modules (a person's settings reach
/// module code only of their own module). Only that facet is left out: the object's other types
/// keep the hooks of their modules, whatever else the object carries.
///
/// A hook on a type of a save conflict never runs (the module check refuses one as well).
fn hook_sees<'a>(model: &Model, types: impl IntoIterator<Item = &'a String>, module: &str, hook_type: &str) -> bool {
    !i3cm_core::checker::is_save_conflict_type(hook_type)
        && types.into_iter().any(|t| !foreign_settings(model, t, module) && (t == hook_type || model.is_a(t, hook_type)))
}

/// Whether a hook of `module` on a filter over `filter_type` sees an object of `types` (as it is
/// now, and for a `leave` also as it was before the order changed it). Not when the filter is over
/// the settings of another module, nor when the object is of the filter's type only through such
/// settings; an object without a type of the filter's (its state before is unknown: a delete in
/// a long transaction) is left out only when all that is known of it are such settings.
fn filter_hook_sees(model: &Model, types: &[String], module: &str, filter_type: &str) -> bool {
    if foreign_settings(model, filter_type, module) || i3cm_core::checker::is_save_conflict_type(filter_type) {
        return false;
    }
    let matching: Vec<&String> = types.iter().filter(|t| *t == filter_type || model.is_a(t, filter_type)).collect();
    if matching.is_empty() {
        return types.is_empty() || !types.iter().all(|t| foreign_settings(model, t, module));
    }
    !matching.iter().all(|t| foreign_settings(model, t, module))
}

/// The state of a deleted object as `old` of a hook of `module`: without the settings of other
/// modules.
fn without_foreign_settings(model: &Model, old: &Value, module: &str) -> Value {
    let mut out = old.clone();
    for key in ["types", "parts"] {
        if let Some(list) = out.get_mut(key).and_then(Value::as_array_mut) {
            list.retain(|p| !p["type"].as_str().is_some_and(|t| foreign_settings(model, t, module)));
        }
    }
    out
}

/// The object an operation changes, if it already exists (for filter transitions).
fn target_of(op: &Op) -> Option<&str> {
    match op {
        Op::Update { id, .. }
        | Op::Attach { id, .. }
        | Op::Detach { id, .. }
        | Op::Delete { id }
        | Op::Move { id, .. }
        | Op::Content { id, .. }
        | Op::SetContent { id, .. }
        | Op::Text { id, .. }
        | Op::SetText { id, .. } => Some(id),
        _ => None,
    }
}

/// A bound filter counts in a tenant if its module is active there and so is a module hooked on it.
fn bound_active(b: &Bound, inactive: &BTreeSet<String>) -> bool {
    !inactive.contains(Model::module_of(&b.name))
        && !inactive.contains(Model::module_of(&b.type_name))
        && (b.events || b.hooks.iter().any(|(m, _)| !inactive.contains(m)))
}

/// The bound filters object `id` belongs to now, as the open transaction sees it.
async fn membership(rt: &Inner, shared: &Shared, ctx: &Ctx, id: Uuid) -> IResult<BTreeSet<usize>> {
    let g = shared.session.lock().await;
    let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
    let mut out = BTreeSet::new();
    // the object's types (implied ones included) first, in one statement: a filter over a type
    // it is not (itself, implied or through `extends`) is not asked
    let types: BTreeSet<String> =
        if rt.bound.len() > 1 { shared.store.types_in(s.client(), ctx.tenant, id).await?.into_iter().collect() } else { BTreeSet::new() };
    for (i, b) in rt.bound.iter().enumerate() {
        if !bound_active(b, &ctx.inactive) {
            continue;
        }
        if rt.bound.len() > 1 && !shared.store.model.set_is_a(&types, &b.type_name) {
            continue;
        }
        if shared.store.object_matches(s.client(), ctx, &b.type_name, &b.filter, id).await? {
            out.insert(i);
        }
    }
    Ok(out)
}

/// Before `unhide`: the object and its parts that are hidden now (only when a bound filter
/// carries events).
async fn hidden_before(rt: &Inner, shared: &Shared, ctx: &Ctx, id: &str) -> IResult<Vec<Uuid>> {
    if !ctx.hides || !rt.bound.iter().any(|b| b.events && bound_active(b, &ctx.inactive)) {
        return Ok(vec![]);
    }
    let g = shared.session.lock().await;
    let Some(s) = g.as_ref() else { return Ok(vec![]) };
    let Some(uid) = s.resolve_id(id) else { return Ok(vec![]) };
    let mut out = vec![];
    for o in std::iter::once(uid).chain(shared.store.parts_deep(s.client(), ctx.tenant, uid).await?) {
        if shared.store.hidden_of(s.client(), ctx, o).await?.is_some() {
            out.push(o);
        }
    }
    Ok(out)
}

/// After `unhide`: an object (or part) visible again enters the event-carrying filters it
/// belongs to, so that event-driven workers see it (its earlier events were left out while it
/// was hidden). Hiding writes no `leave`: who may not see hidden objects would not get it.
async fn shown_again(rt: &Inner, shared: &Shared, ctx: &Ctx, ids: &[Uuid]) -> IResult<()> {
    let mut g = shared.session.lock().await;
    let Some(sess) = g.as_mut() else { return Ok(()) };
    for id in ids {
        if shared.store.hidden_of(sess.client(), ctx, *id).await?.is_some() {
            continue;
        }
        for b in rt.bound.iter().filter(|b| b.events && bound_active(b, &ctx.inactive)) {
            if shared.store.object_matches(sess.client(), ctx, &b.type_name, &b.filter, *id).await? {
                let e = shared.store.pending_filter_event(sess.client(), ctx.tenant, &b.name, *id, "enter", &b.type_name).await?;
                sess.push_event(e);
            }
        }
    }
    Ok(())
}

/// Before an operation changes an existing object for the first time in the order: remember
/// which bound filters it belongs to.
async fn note_before(rt: &Inner, shared: &Shared, ctx: &Ctx, op: &Op) -> IResult<()> {
    if rt.bound.is_empty() {
        return Ok(());
    }
    let Some(id) = target_of(op) else { return Ok(()) };
    let Some(uid) = shared.session.lock().await.as_ref().and_then(|s| s.resolve_id(id)) else { return Ok(()) };
    if shared.trans.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&uid) && !matches!(op, Op::Delete { .. }) {
        return Ok(());
    }
    let mut ids = vec![uid];
    if matches!(op, Op::Delete { .. }) {
        // deleting a whole deletes its parts: they may leave filters as well
        let g = shared.session.lock().await;
        let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
        ids.extend(shared.store.parts_deep(s.client(), ctx.tenant, uid).await?);
    }
    {
        // the types before the change decide whose hooks a `leave` reaches
        let g = shared.session.lock().await;
        if let Some(s) = g.as_ref() {
            for id in &ids {
                if shared.types_before.lock().unwrap_or_else(|e| e.into_inner()).contains_key(id) {
                    continue;
                }
                let types = shared.store.types_in(s.client(), ctx.tenant, *id).await?;
                shared.types_before.lock().unwrap_or_else(|e| e.into_inner()).insert(*id, types);
            }
        }
    }
    for id in &ids {
        if shared.trans.lock().unwrap_or_else(|e| e.into_inner()).contains_key(id) {
            continue;
        }
        let m = membership(rt, shared, ctx, *id).await?;
        shared.trans.lock().unwrap_or_else(|e| e.into_inner()).entry(*id).or_insert(m);
    }
    if matches!(op, Op::Delete { .. }) {
        // `leave` hooks fired by the delete learn the state before it (what the caller may read)
        let g = shared.session.lock().await;
        if let Some(s) = g.as_ref() {
            // the states kept so far: at most OLD_MAX per order (the rest leave with `old: null`)
            let mut kept = shared.old.lock().unwrap_or_else(|e| e.into_inner()).values().filter(|v| !v.is_null()).count();
            for id in &ids {
                if shared.old.lock().unwrap_or_else(|e| e.into_inner()).contains_key(id) {
                    continue;
                }
                // only an object in a bound filter can leave one: no state for the others
                let member = shared.trans.lock().unwrap_or_else(|e| e.into_inner()).get(id).is_some_and(|m| !m.is_empty());
                if !member || kept >= OLD_MAX {
                    shared.old.lock().unwrap_or_else(|e| e.into_inner()).insert(*id, Value::Null);
                    continue;
                }
                // the state as `get` shows it, references included; null if the caller cannot
                // read it (the hook still learns that the object was deleted)
                let old = match shared.store.view_in(s.client(), ctx, *id, "en").await {
                    Ok(v) => {
                        let mut out = serde_json::to_value(&v).unwrap_or(Value::Null);
                        if let (Some(o), Ok(refs)) =
                            (out.as_object_mut(), shared.store.references_in(s.client(), ctx, *id, REFS_PER_END).await)
                        {
                            refs.put(o);
                        }
                        out
                    }
                    Err(_) => Value::Null,
                };
                kept += usize::from(!old.is_null());
                shared.old.lock().unwrap_or_else(|e| e.into_inner()).entry(*id).or_insert(old);
            }
        }
    }
    Ok(())
}

/// The most states before a delete (`old` of a `leave` hook) one order or request keeps, as many
/// as `_written` names one by one; the hooks of further deleted objects get `deleted` without
/// `old`.
pub(crate) const OLD_MAX: usize = i3cm_store::order::WRITTEN_MAX;

/// At the end of an order: run the filter hooks of every object written in it that entered or
/// left a bound filter (state at first touch against now); what they write is evaluated again,
/// up to the depth limit.
async fn settle(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx) -> IResult<()> {
    if rt.bound.is_empty() {
        return Ok(());
    }
    for round in 0..MAX_DEPTH {
        let ids: Vec<(Uuid, BTreeSet<usize>)> =
            shared.trans.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (*k, v.clone())).collect();
        let mut fired = false;
        for (id, before) in ids {
            let now = membership(rt, shared, ctx, id).await?;
            if now == before {
                continue;
            }
            let steps: Vec<(&str, usize)> =
                now.difference(&before).map(|i| ("enter", *i)).chain(before.difference(&now).map(|i| ("leave", *i))).collect();
            let mut ran = false;
            for (on, i) in steps {
                // a hook run for this object may have changed it: report only what still holds
                if ran {
                    let cur = membership(rt, shared, ctx, id).await?;
                    if cur.contains(&i) != (on == "enter") {
                        continue;
                    }
                }
                {
                    let mut t = shared.trans.lock().unwrap_or_else(|e| e.into_inner());
                    let e = t.entry(id).or_default();
                    if on == "enter" {
                        e.insert(i);
                    } else {
                        e.remove(&i);
                    }
                }
                let b = &rt.bound[i];
                if b.events {
                    let mut g = shared.session.lock().await;
                    if let Some(sess) = g.as_mut() {
                        let e = shared.store.pending_filter_event(sess.client(), ctx.tenant, &b.name, id, on, &b.type_name).await?;
                        sess.push_event(e);
                    }
                }
                let mut types: Vec<String> = {
                    let g = shared.session.lock().await;
                    match g.as_ref() {
                        Some(sess) => shared.store.types_in(sess.client(), ctx.tenant, id).await?,
                        None => vec![],
                    }
                };
                // an object leaves as it was: with the types it had before the order changed it
                if on == "leave"
                    && let Some(before) = shared.types_before.lock().unwrap_or_else(|e| e.into_inner()).get(&id)
                {
                    types.extend(before.iter().filter(|t| !types.contains(t)).cloned().collect::<Vec<_>>());
                }
                let run: Vec<&(String, HookDef)> = b
                    .hooks
                    .iter()
                    .filter(|(m, h)| h.on == on && !ctx.inactive.contains(m) && filter_hook_sees(&rt.model, &types, m, &b.type_name))
                    .collect();
                for (module, h) in run {
                    fired = true;
                    ran = true;
                    let mut params = json!({ "phase": "after", "on": on, "filter": b.name, "type": b.type_name, "id": id });
                    if on == "leave"
                        && let Some(old) = shared.old.lock().unwrap_or_else(|e| e.into_inner()).get(&id)
                    {
                        params["deleted"] = json!(true);
                        if !old.is_null() {
                            params["old"] = without_foreign_settings(&rt.model, old, module);
                        }
                    }
                    hook_frame(rt, shared, ctx, module, &h.op, round, true, params).await?;
                }
            }
        }
        if !fired {
            return Ok(());
        }
    }
    Err(BaseError::invalid("module.depth", "filter hooks keep changing objects (depth limit)"))
}

/// The operation as hooks see it. An attach comes in the shape of a create, so a hook reading
/// `op.types[T]` sees the values given: `{"op": "attach", "id", "types": {T: values}}`.
fn hook_op_json(op: &Op) -> Value {
    match op {
        Op::Attach { id, type_name, values } => json!({ "op": "attach", "id": id, "types": { type_name.clone(): values } }),
        // an object of a clone: as a `create` of the types and values taken over, in its first
        // room (`null` for a room of the source the caller cannot read)
        Op::CloneOne { step } => {
            let mut o = json!({ "op": "create", "room": step.hook_room, "types": step.types });
            if let Some(l) = &step.local {
                o["ref"] = json!(l);
            }
            o
        }
        _ => serde_json::to_value(op).unwrap_or(Value::Null),
    }
}

/// The protected rooms as this order left them so far, into `ctx` (see [`Shared::protected`]).
fn protected_into(shared: &Shared, ctx: &mut Ctx) {
    if let Some(p) = shared.protected.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        ctx.subject.protected = p.clone();
    }
}

/// Apply one operation of an order, with the hooks around it, in the identity of the order.
/// Before hooks get read-only handles and may reject the order; after hooks may write in the
/// same order. Any failing hook aborts the order. In an order of an `activate` or `upgrade` hook
/// an operation that fails at a frozen object is left out with its hooks: what its `before`
/// hooks wrote and noted is undone as well, and it counts as skipped.
async fn apply_with_hooks(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx, op: &Op, depth: u32) -> IResult<Option<Uuid>> {
    protected_into(shared, ctx);
    let g = {
        let mut gs = shared.session.lock().await;
        let s = gs.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
        s.frozen_guard(ctx, op).await?
    };
    // what the order noted in memory, undone with the operation
    let mem = if g.active() {
        Some((
            shared.trans.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            shared.old.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            shared.commit.lock().unwrap_or_else(|e| e.into_inner()).len(),
            shared.changes.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            shared.protected.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            ctx.subject.protected.clone(),
        ))
    } else {
        None
    };
    let r = apply_hooked(rt, shared, ctx, op, depth).await;
    let skipped = {
        let mut gs = shared.session.lock().await;
        let s = gs.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
        s.drop_reserved(op);
        s.frozen_guard_end(g, ctx, op, r.as_ref().err()).await?
    };
    if skipped {
        if let Some((trans, old, commits, changes, protected, own)) = mem {
            *shared.trans.lock().unwrap_or_else(|e| e.into_inner()) = trans;
            *shared.old.lock().unwrap_or_else(|e| e.into_inner()) = old;
            shared.commit.lock().unwrap_or_else(|e| e.into_inner()).truncate(commits);
            *shared.changes.lock().unwrap_or_else(|e| e.into_inner()) = changes;
            *shared.protected.lock().unwrap_or_else(|e| e.into_inner()) = protected;
            ctx.subject.protected = own;
        }
        return Ok(None);
    }
    r
}

async fn apply_hooked(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx, op: &Op, depth: u32) -> IResult<Option<Uuid>> {
    // a clone: laid out first (read, `object.no_clone`, the rights to create), then each of its
    // objects is created with the create hooks of its types
    if matches!(op, Op::Clone { .. }) {
        let steps = {
            let mut g = shared.session.lock().await;
            let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
            s.check_before_hooks(&shared.store, ctx, op).await?;
            s.clone_plan(&shared.store, ctx, op).await?
        };
        let mut root = None;
        for step in &steps {
            let c = Box::pin(apply_hooked(rt, shared, ctx, step, depth)).await?;
            root = root.or(c);
        }
        return Ok(root);
    }
    // the source of an object of a clone (hook parameter `clonedFrom`)
    let cloned_from = match op {
        Op::CloneOne { step } => Some(step.from),
        _ => None,
    };
    let with_source = |mut p: Value| {
        if let (Some(f), Some(o)) = (cloned_from, p.as_object_mut()) {
            o.insert("clonedFrom".into(), json!(f));
        }
        p
    };
    // an object the caller cannot read does not exist for it: no hook sees the operation, which
    // is refused as without hooks (after the guards for invited agents), and nothing is written
    {
        let mut g = shared.session.lock().await;
        let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
        s.check_before_hooks(&shared.store, ctx, op).await?;
    }
    let ev = hook_event(shared, ctx, op).await?;
    // a `create` with `sameWholeAs`: its id and links to the wholes laid out now, so the link
    // hooks see them like explicit links (only when module code watches links)
    let planned = match op {
        Op::Create { same_whole_as: Some(_), .. } if links_watched(&rt.model, &ctx.inactive) => {
            let mut g = shared.session.lock().await;
            let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
            s.reserve_create(&shared.store, ctx, op).await?
        }
        _ => None,
    };
    // a `link` with `replace`: the links it ends laid out now, so their unlink hooks run as for
    // an explicit unlink (the link refuses if they change before it runs)
    let replaced = match op {
        Op::Link { replace: true, .. } => {
            let mut g = shared.session.lock().await;
            let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
            s.reserve_replace(&shared.store, ctx, op).await?
        }
        _ => vec![],
    };
    let LinkPlan { events: links, unnamed, new, others } = link_events(shared, ctx, &rt.model, op, planned, replaced).await?;
    if !unnamed.is_empty() {
        shared.unnamed.lock().unwrap_or_else(|e| e.into_inner()).extend(unnamed.iter().copied());
    }
    // the other ends of links a replacing link or an unlink at an end ends, where hooks hear of
    // them: those the caller cannot read are named by no answer, and a hook refusing over one is
    // the generic `link.replace_refused` or `unlink.refused`
    if !others.is_empty() {
        let ids: Vec<Uuid> = others.iter().map(|(x, _)| *x).collect();
        let hidden = {
            let mut g = shared.session.lock().await;
            let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
            s.unreadable(&shared.store, ctx, &ids).await?
        };
        let mut u = shared.unnamed.lock().unwrap_or_else(|e| e.into_inner());
        for (x, id) in others.into_iter().filter(|(x, _)| hidden.contains(x)) {
            u.entry(x).or_insert(id);
        }
    }
    let op_json = hook_op_json(op);
    let typed = Box::pin(typing_event(&rt.model, shared, ctx, op)).await?;
    if let Some((on, types, id, t)) = &typed {
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, on, "before", types, None) {
            let params = json!({ "phase": "before", "on": on, "type": h.type_name, "id": id, "typeName": t, "op": op_json });
            hook_frame(rt, shared, ctx, module, &h.op, depth, false, params).await?;
        }
    }
    if let Some((on, types, id, tt)) = &ev {
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, on, "before", types, tt.as_deref()) {
            let params = with_source(
                json!({ "phase": "before", "on": on, "type": h.type_name, "id": id, "textType": tt, "deleted": matches!(op, Op::Text { content: None, .. }), "op": op_json }),
            );
            // before freezing the hook may still write (render, complete the object)
            hook_frame(rt, shared, ctx, module, &h.op, depth, *on == "freeze", params).await?;
        }
    }
    // a delete takes its parts along: the delete hooks of the parts' other modules run for them
    // (a refusal refuses the delete), before anything is deleted
    let cascade = Box::pin(cascade_events(rt, shared, ctx, op, &ev)).await?;
    let named = ev.as_ref().and_then(|(_, _, id, _)| *id);
    let part_params = |phase: &str, h: &HookDef, p: &PartEvent| {
        let mut v = json!({ "phase": phase, "on": "delete", "type": h.type_name, "id": p.id, "textType": null, "deleted": false, "deletedWith": named });
        if phase != "commit" {
            v["op"] = op_json.clone();
        }
        v
    };
    for p in &cascade {
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, "delete", "before", &p.types, None) {
            if !p.modules.contains(module) {
                continue;
            }
            if let Err(e) = hook_frame(rt, shared, ctx, module, &h.op, depth, false, part_params("before", h, p)).await {
                return Err(part_refusal(shared, ctx, e, p.id).await);
            }
        }
    }
    let link_params = |phase: &str, h: &HookDef, (on, _, id, end, other, reference): &LinkEvent| json!({ "phase": phase, "on": on, "type": h.type_name, "id": id, "end": end, "other": other, "reference": reference, "op": op_json });
    for le in &links {
        for (module, h) in hooks_for_link(&rt.model, &ctx.inactive, le.0, "before", &le.1, &le.3, &le.5) {
            let mut params = link_params("before", h, le);
            // a link the kernel makes for a new object: which end does not exist yet
            match new {
                Some(n) if n == le.2 => params["new"] = json!("id"),
                Some(n) if n == le.4 => params["new"] = json!("other"),
                _ => {}
            }
            if let Err(e) = hook_frame(rt, shared, ctx, module, &h.op, depth, false, params.clone()).await {
                return Err(hook_refusal(shared, ctx, e, &params).await);
            }
        }
    }
    note_before(rt, shared, ctx, op).await?;
    // for transaction hooks: the types and wholes before the operation
    let pre = Box::pin(transaction::before(rt, shared, ctx, op, &links)).await?;
    // showing an object again: which objects were hidden before (for the events afterwards)
    let was_hidden = match op {
        Op::Unhide { id } => hidden_before(rt, shared, ctx, id).await?,
        _ => vec![],
    };
    let (created, seated) = {
        let mut g = shared.session.lock().await;
        let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
        // also after a failed operation: what it did stays in the open transaction (or, at a
        // frozen object in a lifecycle hook, is undone with the guard in `apply_with_hooks`)
        protected_into(shared, ctx);
        let created = s.apply(&shared.store, ctx, op).await?;
        // a protection set or lifted acts at once for the whole order: every handle and hook
        // after it reads and writes with the new state
        if matches!(op, Op::Protect { .. } | Op::Unprotect { .. }) {
            *shared.protected.lock().unwrap_or_else(|e| e.into_inner()) = Some(ctx.subject.protected.clone());
        }
        (created, s.take_seat_changes())
    };
    if let Some(c) = created {
        shared.trans.lock().unwrap_or_else(|e| e.into_inner()).entry(c).or_default();
    }
    // a freeze goes through (the caller may freeze), or an `@autoFreeze` type is created (not
    // by a clone: it is frozen only by an explicit `freeze`)
    let auto_frozen = |types: &Vec<String>| cloned_from.is_none() && created.is_some() && rt.model.auto_freezes(types.iter());
    let freezes = match &ev {
        Some((on, types, _, _)) => *on == "freeze" || (*on == "create" && auto_frozen(types)),
        None => false,
    };
    Box::pin(transaction::note_op(rt, shared, ctx, op, created, &links, pre, freezes)).await?;
    transaction::note_parts_deleted(rt, shared, ctx, &cascade);
    if !was_hidden.is_empty() {
        shown_again(rt, shared, ctx, &was_hidden).await?;
    }
    if let Some((on, types, id, tt)) = &ev {
        let id = id.or(created);
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, on, "after", types, tt.as_deref()) {
            let params = with_source(
                json!({ "phase": "after", "on": on, "type": h.type_name, "id": id, "textType": tt, "deleted": matches!(op, Op::Text { content: None, .. }), "op": op_json }),
            );
            hook_frame(rt, shared, ctx, module, &h.op, depth, true, params).await?;
        }
        // one event counts once per hook operation and type, however many of its hooks match it
        let mut noted: Vec<(&str, &str, Value)> = vec![];
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, on, "commit", types, tt.as_deref()) {
            let p = with_source(json!({ "phase": "commit", "on": on, "type": h.type_name, "id": id, "textType": tt }));
            if noted.iter().any(|(m, o, q)| *m == module && *o == h.op && *q == p) {
                continue;
            }
            noted.push((module, &h.op, p.clone()));
            shared.note_commit(module, &h.op, id, p);
        }
        // created with an `@autoFreeze` type: it is frozen at the end of the order, so the freeze
        // hooks run as for the operation `freeze`
        if *on == "create" && auto_frozen(types) {
            for (module, h) in hooks_for(&rt.model, &ctx.inactive, "freeze", "before", types, None) {
                let params = json!({ "phase": "before", "on": "freeze", "type": h.type_name, "id": id, "textType": null, "deleted": false, "op": op_json });
                hook_frame(rt, shared, ctx, module, &h.op, depth, true, params).await?;
            }
            let mut noted: Vec<(&str, &str, Value)> = vec![];
            for (module, h) in hooks_for(&rt.model, &ctx.inactive, "freeze", "commit", types, None) {
                let p = json!({ "phase": "commit", "on": "freeze", "type": h.type_name, "id": id, "textType": null });
                if noted.iter().any(|(m, o, q)| *m == module && *o == h.op && *q == p) {
                    continue;
                }
                noted.push((module, &h.op, p.clone()));
                shared.note_commit(module, &h.op, id, p);
            }
        }
    }
    if let Some((on, types, id, t)) = &typed {
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, on, "after", types, None) {
            let params = json!({ "phase": "after", "on": on, "type": h.type_name, "id": id, "typeName": t, "op": op_json });
            hook_frame(rt, shared, ctx, module, &h.op, depth, true, params).await?;
        }
        let mut noted: Vec<(&str, &str, Value)> = vec![];
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, on, "commit", types, None) {
            let p = json!({ "phase": "commit", "on": on, "type": h.type_name, "id": id, "typeName": t });
            if noted.iter().any(|(m, o, q)| *m == module && *o == h.op && *q == p) {
                continue;
            }
            noted.push((module, &h.op, p.clone()));
            shared.note_commit(module, &h.op, Some(*id), p);
        }
    }
    // the parts a delete took along: their other modules' after hooks, and commit hooks noted
    for p in &cascade {
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, "delete", "after", &p.types, None) {
            if !p.modules.contains(module) {
                continue;
            }
            if let Err(e) = hook_frame(rt, shared, ctx, module, &h.op, depth, true, part_params("after", h, p)).await {
                return Err(part_refusal(shared, ctx, e, p.id).await);
            }
        }
        let mut noted: Vec<(&str, &str)> = vec![];
        for (module, h) in hooks_for(&rt.model, &ctx.inactive, "delete", "commit", &p.types, None) {
            if !p.modules.contains(module) || noted.contains(&(module, h.op.as_str())) {
                continue;
            }
            noted.push((module, &h.op));
            shared.note_commit(module, &h.op, Some(p.id), part_params("commit", h, p));
        }
    }
    // each change of seating, for the `seat` hooks of the room kind (phase after)
    for c in &seated {
        for m in rt.model.catalog.modules.iter().filter(|m| !ctx.inactive.contains(&m.name)) {
            for h in m.hooks.iter().filter(|h| h.on == "seat" && h.kind.as_deref() == Some(c.kind.as_str())) {
                let params = json!({ "phase": "after", "on": "seat", "room": c.room, "kind": c.kind, "seat": c.seat, "holder": c.holder, "change": if c.add { "add" } else { "remove" } });
                hook_frame(rt, shared, ctx, &m.name, &h.op, depth, true, params).await?;
            }
        }
    }
    for le in &links {
        for (module, h) in hooks_for_link(&rt.model, &ctx.inactive, le.0, "after", &le.1, &le.3, &le.5) {
            let params = link_params("after", h, le);
            if let Err(e) = hook_frame(rt, shared, ctx, module, &h.op, depth, true, params.clone()).await {
                return Err(hook_refusal(shared, ctx, e, &params).await);
            }
        }
        let mut noted: Vec<(&str, &str, Value)> = vec![];
        for (module, h) in hooks_for_link(&rt.model, &ctx.inactive, le.0, "commit", &le.1, &le.3, &le.5) {
            let mut p = link_params("commit", h, le);
            p.as_object_mut().map(|o| o.remove("op"));
            if noted.iter().any(|(m, o, q)| *m == module && *o == h.op && *q == p) {
                continue;
            }
            noted.push((module, &h.op, p.clone()));
            shared.note_commit(module, &h.op, Some(le.2), p);
        }
    }
    Ok(created)
}

/// A line of the audit trail an operation's order writes for the kernel route that started it:
/// `action` and `target`; the caller is the identity of the line.
#[derive(Debug, Clone, Copy)]
pub struct AuditLine<'a> {
    pub action: &'a str,
    pub target: &'a str,
}

/// For the pane routes: the agent and the pane object they resolved, looked up again inside the
/// operation's order; `write`: input, which needs `write` on the object.
#[derive(Debug, Clone, Copy)]
pub struct PaneCheck {
    pub agent: Uuid,
    pub object: Uuid,
    pub write: bool,
}

/// The fields of an operation that name a room: by id, or by the name of a room of the module
/// whose code sends the order.
fn room_fields(op: &Op) -> Vec<&str> {
    match op {
        Op::Create { room, same_rooms_as, .. } => {
            let fallback = match same_rooms_as {
                Some(SameRooms::WithFallback(w)) => w.fallback.as_deref(),
                _ => None,
            };
            room.as_deref().into_iter().chain(fallback).collect()
        }
        Op::Clone { room, same_rooms_as, .. } => {
            let fallback = match same_rooms_as {
                Some(SameRooms::WithFallback(w)) => w.fallback.as_deref(),
                _ => None,
            };
            room.as_deref().into_iter().chain(fallback).collect()
        }
        Op::Move { room, from, .. } => std::iter::once(room.as_str()).chain(from.as_deref()).collect(),
        Op::Place { room, .. } | Op::Remove { room, .. } => vec![room.as_str()],
        _ => vec![],
    }
}

/// Is the operation one its module names in its `pane` declaration (`show` or `keys`)?
fn is_pane_op(model: &Model, module: &str, op: &str) -> bool {
    model.catalog.modules.iter().any(|m| m.name == module && m.pane.as_ref().is_some_and(|p| p.show == op || p.keys == op))
}

fn pane_only_error(module: &str, op: &str) -> BaseError {
    BaseError::conflict("operation.pane_only", "the operation runs only from the pane routes of the kernel")
        .with("op", format!("{module}:{op}"))
}

/// The declaration of an operation.
fn op_def<'a>(model: &'a Model, module: &str, op: &str) -> Option<&'a i3cm_core::catalog::OperationDef> {
    model.catalog.modules.iter().find(|m| m.name == module).and_then(|m| m.operations.iter().find(|o| o.name == op))
}

/// Is the operation one only a request starts (`directOnly` or `humanOnly`)?
fn direct_only(model: &Model, module: &str, op: &str) -> bool {
    op_def(model, module, op).is_some_and(|d| d.direct())
}

fn direct_only_error(module: &str, op: &str) -> BaseError {
    BaseError::conflict("operation.direct_only", "the operation runs only when an account starts it with a request of its own")
        .with("op", format!("{module}:{op}"))
}

fn human_only_error(module: &str, op: &str) -> BaseError {
    BaseError::conflict("operation.human_only", "the operation runs only for a person who starts it with a request of their own")
        .with("op", format!("{module}:{op}"))
}

/// Is the operation declared `hookOnly`?
fn hook_only(model: &Model, module: &str, op: &str) -> bool {
    model.catalog.modules.iter().any(|m| m.name == module && m.operations.iter().any(|o| o.name == op && o.hook_only))
}

fn hook_only_error(module: &str, op: &str) -> BaseError {
    BaseError::invalid("module.hook_only", "the operation runs only as a hook of its module")
        .with("op", format!("{module}:{op}"))
        .hint("the operation runs only as a hook of its module; call the operation the module offers for this instead")
}

fn kernel_only_error(module: &str, op: &str) -> BaseError {
    BaseError::conflict("operation.kernel_only", "the operation runs only when the kernel starts it for a caller")
        .with("op", format!("{module}:{op}"))
}

/// The error of a module whose code changed after the start check.
pub fn code_changed(module: &str) -> BaseError {
    BaseError::invalid(
        "module.code_changed",
        "module code differs from the checked package or bundle; the file changed after the start check",
    )
    .with("module", module.to_string())
    .hint("make the modules directory writable only by the server, then restart")
}

#[allow(clippy::too_many_arguments)]
async fn hook_frame(
    rt: &Arc<Inner>,
    shared: &Arc<Shared>,
    ctx: &Ctx,
    module: &str,
    op: &str,
    depth: u32,
    writable: bool,
    params: Value,
) -> IResult<()> {
    // a hook of a module without its checked code fails closed: the order is refused
    if rt.changed.contains(module) {
        return Err(code_changed(module).with("hook", format!("{module}:{op}")));
    }
    if depth + 1 >= MAX_DEPTH {
        return Err(BaseError::invalid("module.depth", "call depth limit").with("hook", format!("{module}:{op}")));
    }
    // the catalog check keeps operations only a request starts out of hooks; refused all the same
    if direct_only(&rt.model, module, op) {
        return Err(direct_only_error(module, op).with("hook", format!("{module}:{op}")));
    }
    // a module still waiting for its lifecycle hooks refuses the order its hooks are called in
    module_gate_in(rt, shared, ctx.tenant, module).await.map_err(|e| e.with("hook", format!("{module}:{op}")))?;
    // a hook never writes for the person of the order that fired it (its own `order` sets the
    // requester anew as well), nor with what that order confirmed
    let mut hctx = ctx.clone();
    hctx.order.requester = None;
    hctx.order.asker = None;
    hctx.order.confirm.clear();
    shared.hook_starts(rt)?;
    let ran = Box::pin(run_frame(
        rt.clone(),
        shared.clone(),
        hctx,
        module.into(),
        op.into(),
        depth + 1,
        writable,
        "hook",
        ("hook", params["phase"].as_str().unwrap_or_default(), params["on"].as_str().unwrap_or_default()),
        params.to_string(),
        Asked::default(),
    ))
    .await;
    shared.hook_ended();
    match ran {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(module_error(&e).with("hook", format!("{module}:{op}"))),
        // the deadline ran out inside the hook: a timeout, as for an operation
        Err(trap) => {
            tracing::warn!(hook = %format!("{module}:{op}"), timeout = is_timeout(&trap), "hook failed, order aborted: {trap:#}");
            Err(BaseError::invalid(if is_timeout(&trap) { "module.timeout" } else { "module.trap" }, "hook failed, order aborted")
                .with("hook", format!("{module}:{op}"))
                .with("detail", format!("{trap:#}")))
        }
    }
}

/// One frame (see [`frame`]), timed: a line of the log per call of module code, at `info` from
/// the threshold of [`call_log_ms`] on, else at `debug`. `call` is the kind (`operation`,
/// `lifecycle`, `hook`, `view provider` or `call` from other module code) with the phase and
/// event of a hook (empty for the others). A nested call has its own line; its time counts in
/// its caller's as well.
#[allow(clippy::too_many_arguments)]
async fn run_frame(
    rt: Arc<Inner>,
    order: Arc<Shared>,
    ctx: Ctx,
    module: String,
    op: String,
    depth: u32,
    writable: bool,
    reason: &'static str,
    call: (&'static str, &str, &str),
    params: String,
    asked: Asked,
) -> wasmtime::Result<std::result::Result<String, String>> {
    let started = std::time::Instant::now();
    let tenant = ctx.tenant;
    let r = frame(&rt, order, ctx, &module, &op, depth, writable, reason, params, asked).await;
    log_call(&rt, &module, &op, call, tenant, started.elapsed(), &r);
    r
}

/// An error id as a module returned it, if it looks like one (`[a-z0-9_.:-]`, at most 100
/// characters, case ignored); anything else is logged as `invalid_id` (no data of the module's
/// in the log).
fn id_shaped(id: &str) -> &str {
    let ok = !id.is_empty() && id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b));
    if ok { id } else { "invalid_id" }
}

/// The line of [`run_frame`]: module and its version, kind, operation, a hook's phase and event,
/// tenant, `duration_ms` and `outcome` (`ok`, the error id the code returned, `trap`, `timeout`,
/// or `error` when the code did not start or a host call failed); never arguments, answers or
/// other data. Fields are only computed for a line that is written.
fn log_call(
    rt: &Inner,
    module: &str,
    op: &str,
    (kind, phase, on): (&'static str, &str, &str),
    tenant: Uuid,
    took: Duration,
    r: &wasmtime::Result<std::result::Result<String, String>>,
) {
    let ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
    let version = || rt.model.catalog.modules.iter().find(|m| m.name == module).and_then(|m| m.version.clone()).unwrap_or_default();
    let outcome = || match r {
        Ok(Ok(_)) => "ok".to_string(),
        Ok(Err(e)) => id_shaped(&module_error(e).error_id).to_string(),
        Err(trap) if is_timeout(trap) => "timeout".to_string(),
        Err(e) if e.downcast_ref::<wasmtime::Trap>().is_some() => "trap".to_string(),
        Err(_) => "error".to_string(),
    };
    macro_rules! line {
        ($level:ident) => {
            tracing::$level!(module, version = ?version(), kind, op, phase, on, tenant = %tenant, duration_ms = ms, outcome = ?outcome(), "module call")
        };
    }
    if ms >= rt.call_log_ms.load(Ordering::Relaxed) {
        line!(info);
    } else {
        line!(debug);
    }
}

/// One frame: fresh store and instance of the module, a new handle, call `run`.
#[allow(clippy::too_many_arguments)]
async fn frame(
    rt: &Arc<Inner>,
    order: Arc<Shared>,
    ctx: Ctx,
    module: &str,
    op: &str,
    depth: u32,
    writable: bool,
    reason: &'static str,
    params: String,
    asked: Asked,
) -> wasmtime::Result<std::result::Result<String, String>> {
    let pre = rt.pres.get(module).ok_or_else(|| wasmtime::format_err!("no code for module {module}"))?.clone();
    let limits = match order.memory {
        Some(m) => wasmtime::StoreLimitsBuilder::new().memory_size(m).build(),
        None => wasmtime::StoreLimits::default(),
    };
    let mut store = wasmtime::Store::new(
        &rt.engine,
        HostState {
            limits,
            table: ResourceTable::new(),
            wasi: WasiCtx::builder().build(),
            rt: rt.clone(),
            order: order.clone(),
            raw: Default::default(),
            blockers_memo: Default::default(),
        },
    );
    if order.memory.is_some() {
        store.limiter(|s| &mut s.limits);
    }
    // every tick the code gives the thread back to the other requests, until the order's deadline
    // ends it (a loop without host calls must not hold a thread that serves requests)
    let (ticks, end) = (rt.ticks.clone(), order.deadline_tick.clone());
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |_| {
        Ok(if ticks.load(Ordering::SeqCst) >= end.load(Ordering::SeqCst) {
            wasmtime::UpdateDeadline::Interrupt
        } else {
            wasmtime::UpdateDeadline::Yield(1)
        })
    });
    let inst = pre.instantiate_async(&mut store).await?;
    {
        let mut g = order.session.lock().await;
        if let Some(s) = g.as_mut() {
            let _ = s.audit(&ctx, depth as i32, Some(module), Some(op), "run", None).await;
        }
    }
    // a data source only reads, whoever called it; what it calls inherits that
    let source = rt.model.catalog.modules.iter().any(|m| m.name == module && m.operations.iter().any(|o| o.name == op && o.data_source));
    let read_only = if source { "data source" } else { reason };
    let writable = writable && !source;
    // the person's settings reach module code only for its own module
    let mut ctx = ctx;
    ctx.subject = ctx.subject.for_module(module);
    // bare end names this code reads mean the ends of its module's own types
    ctx.module_code = Some(module.to_string());
    let conn =
        store.data_mut().table.push(ConnRep { ctx, module: module.to_string(), op: op.to_string(), depth, writable, read_only, asked })?;
    // local names (`ref`) belong to the frame: it starts with none, and the caller's come back
    // when it returns (a module called twice may name its objects the same)
    // what this code makes the database do ends with its deadline too: a statement still
    // running then is cancelled (`module.timeout`) instead of holding the connection and its
    // locks long after; the caller's bound comes back when it returns
    let left_ms = order.deadline_tick.load(Ordering::SeqCst).saturating_sub(rt.ticks.load(Ordering::SeqCst)).max(1) * TICK_MS;
    let prev_ms = order.statement_ms.swap(left_ms, Ordering::SeqCst);
    let outer = {
        let mut g = order.session.lock().await;
        match g.as_mut() {
            Some(s) => {
                let _ = s.limit_statements(Some(left_ms)).await;
                Some(s.swap_local(Default::default()))
            }
            None => None,
        }
    };
    let r = i3cm_store::context::MODULE_FRAME.scope(true, inst.call_run(&mut store, conn, op, &params)).await;
    // back in the caller's frame: what is left of its time now (never more than it had), none
    // for the kernel's own work
    let back = (prev_ms > 0).then(|| {
        let left = order.deadline_tick.load(Ordering::SeqCst).saturating_sub(rt.ticks.load(Ordering::SeqCst)).max(1) * TICK_MS;
        left.min(prev_ms)
    });
    order.statement_ms.store(back.unwrap_or(0), Ordering::SeqCst);
    if let Some(s) = order.session.lock().await.as_mut() {
        // an aborted transaction refuses this as well; it is rolled back anyway
        let _ = s.limit_statements(back).await;
        if let Some(names) = outer {
            s.swap_local(names);
        }
    }
    r
}

impl Host for HostState {}

impl HostState {
    /// The deadline of the running module code as a point in time (side requests end with it).
    fn until(&self) -> std::time::Instant {
        let left = self.order.deadline_tick.load(Ordering::SeqCst).saturating_sub(self.rt.ticks.load(Ordering::SeqCst)) * TICK_MS;
        let now = std::time::Instant::now();
        now.checked_add(Duration::from_millis(left)).unwrap_or(now + ORDER_TIMEOUT * END_BUDGET_FACTOR as u32)
    }

    /// `may` of every WIT version: `on` says what `create@ns:Type` on an object that is not a
    /// room asks (0.10.0: as a create like that object, with `fallback`; older: in its rooms).
    async fn may_as(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        art: String,
        on: i3cm_store::CreateOn,
        fallback: Option<String>,
        except_own: bool,
    ) -> wasmtime::Result<std::result::Result<bool, String>> {
        self.may_for(s, id, art, on, fallback, except_own, false).await
    }

    /// `may` for the handle's identity, or (`caller`) for the person whose request started the
    /// operation, asked only of objects the handle's identity reads (`false` for others, and
    /// without such a person).
    #[allow(clippy::too_many_arguments)]
    async fn may_for(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        art: String,
        on: i3cm_store::CreateOn,
        fallback: Option<String>,
        except_own: bool,
        caller: bool,
    ) -> wasmtime::Result<std::result::Result<bool, String>> {
        let c = self.conn(&s)?;
        // "write" or "write@ns:Type": the right on the whole object or on one of its types
        let (art, only): (String, Option<String>) = match art.split_once('@') {
            Some((a, t)) => (a.to_string(), Some(t.to_string())),
            None => (art, None),
        };
        use i3cm_core::catalog::Art;
        let Some(art) = Art::parse(&art).filter(|a| {
            matches!(
                a,
                Art::Read | Art::Write | Art::Remove | Art::Delete | Art::Create | Art::Freeze | Art::Derive | Art::History | Art::Hide
            )
        }) else {
            return Ok(Err(err(BaseError::invalid(
                "module.bad_art",
                "may asks for read, write, remove, delete, freeze, derive, history, hide or create@ns:Type",
            )
            .with("art", art))));
        };
        // create names the type: create@ns:Type
        if art == Art::Create && only.is_none() {
            return Ok(Err(err(
                BaseError::invalid("module.bad_art", "may asks for create with a type: create@ns:Type").with("art", "create")
            )));
        }
        // `exceptOwn` (0.13.0): the whole object, for write, delete or freeze
        if except_own && (only.is_some() || !matches!(art, Art::Write | Art::Delete | Art::Freeze)) {
            return Ok(Err(err(BaseError::invalid("module.bad_art", "exceptOwn asks for write, delete or freeze on the whole object")
                .with("art", art.as_str()))));
        }
        let Ok(uid) = Uuid::parse_str(&id) else { return Ok(Ok(false)) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        // the fallback room: an id, or the path of a room of this module (as in `order`); it
        // counts for create only
        let fallback = match fallback.as_deref().map(str::trim).filter(|f| !f.is_empty() && art == Art::Create) {
            None => None,
            Some(f) => match Uuid::parse_str(f) {
                Ok(u) => Some(u),
                Err(_) => match self.order.store.module_rooms_on(sess.client(), c.ctx.tenant, &c.module).await {
                    Ok(rooms) => match rooms.get(f) {
                        Some(u) => Some(*u),
                        None => {
                            return Ok(Err(err(BaseError::invalid(
                                "room.unknown",
                                "the fallback room is neither a room id nor a room of this module",
                            )
                            .with("room", f))));
                        }
                    },
                    Err(e) => return Ok(Err(err(e))),
                },
            },
        };
        let on = match on {
            i3cm_store::CreateOn::Like(_) => i3cm_store::CreateOn::Like(fallback),
            places => places,
        };
        let own = except_own.then_some(c.module.as_str());
        if caller {
            let Some(req) = c.asked.requester else { return Ok(Ok(false)) };
            match self.order.store.readable_on(sess.client(), &c.ctx, uid).await {
                Ok(true) => {}
                Ok(false) => return Ok(Ok(false)),
                Err(e) => return Ok(Err(err(e))),
            }
            let ctx = match self.order.store.ctx_on(sess.client(), c.ctx.tenant, req.account).await {
                Ok(x) => x,
                Err(e) => return Ok(Err(err(e))),
            };
            return Ok(self.order.store.may_on_except(sess.client(), &ctx, uid, art, only.as_deref(), on, own).await.map_err(err));
        }
        Ok(self.order.store.may_on_except(sess.client(), &c.ctx, uid, art, only.as_deref(), on, own).await.map_err(err))
    }

    /// `order`; the flag says the operations ran as a request of a transaction outside the open
    /// order.
    async fn order_inner(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<(std::result::Result<String, String>, bool)> {
        // an order naming a transaction the open order is not part of is a unit of its own: none
        // of its errors, a malformed order included, touches the open order
        let named = serde_json::from_str::<Value>(&ops).ok().and_then(|v| v.get("transaction").and_then(Value::as_str).map(str::to_string));
        let joined = self.order.session.lock().await.as_ref().and_then(|sess| sess.tx_call()).map(|(t, _)| t.to_string());
        let apart = named.is_some() && named != joined;
        Ok(match self.order_open(s, ops).await? {
            Ok(Ordered::Done(v)) => (Ok(v), apart),
            Ok(Ordered::Outside(ctx, t, ops)) => (self.order_in_transaction(*ctx, t, ops).await.map_err(err), true),
            Err(e) => (Err(e), apart),
        })
    }

    /// The operations of `order` in the open order, or what runs outside it in a transaction.
    async fn order_open(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<Ordered, String>> {
        let c = self.conn(&s)?;
        if let Some(e) = read_only(&c) {
            return Ok(Err(err(e)));
        }
        let (mut ctx, depth, module, op_name) = (c.ctx.clone(), c.depth, c.module.clone(), c.op.clone());
        // what this order creates is made by this module's code (`origin` of assignments)
        ctx.order.module = Some(module.clone());
        // the person whose own request started this module's operation, never one a browser
        // session carries; always set anew, so a frame without a requester (a hook, a call from
        // another module) never writes with one it inherited
        ctx.order.requester = c.asked.requester.filter(|r| !r.session).map(|r| r.account);
        // the same person for seating, browser sessions included (it issues no credential)
        ctx.order.asker = c.asked.requester.map(|r| r.account);
        // a list of operations, or {"ops": [...], "expectVersions": {"<id>": n}} (0.6.5)
        let bad = |detail: String| {
            BaseError::invalid("order.bad_ops", "ops must be a JSON array of operations, or an object with ops and expectVersions")
                .with("detail", detail)
                .hint("pass [{\"op\": ...}] or {\"ops\": [...], \"expectVersions\": {\"<id>\": <version>}}")
        };
        let arg: Value = match serde_json::from_str(&ops) {
            Ok(v) => v,
            Err(e) => return Ok(Err(err(bad(e.to_string())))),
        };
        let mut named: Option<String> = None;
        let (ops_v, expect): (Value, Map<String, Value>) = match arg {
            Value::Array(_) => (arg, Map::new()),
            Value::Object(mut o) => {
                // a transaction of this module and the handle's account (0.13.0)
                match o.remove("transaction") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(t)) => named = Some(t),
                    Some(other) => {
                        return Ok(Err(err(i3cm_store::transactions::parse_id(&other.to_string())
                            .err()
                            .unwrap_or_else(|| bad("transaction".into())))));
                    }
                }
                let expect = match o.remove("expectVersions") {
                    None | Some(Value::Null) => Map::new(),
                    Some(Value::Object(m)) => m,
                    Some(_) => {
                        return Ok(Err(err(BaseError::invalid("order.bad_expect", "expectVersions maps object ids to versions")
                            .hint("pass {\"<id>\": <version>} with the id and _version of objects read earlier"))));
                    }
                };
                (o.remove("ops").unwrap_or(Value::Null), expect)
            }
            _ => return Ok(Err(err(bad("neither a list nor an object".into())))),
        };
        let ops: Vec<Op> = match serde_json::from_value(ops_v) {
            Ok(o) => o,
            Err(e) => return Ok(Err(err(bad(e.to_string())))),
        };
        // the transaction the open order runs in (an operation called by route inside one): its
        // orders are part of it, whether they name it or not; another one named runs outside
        let joined = self.order.session.lock().await.as_ref().and_then(|sess| sess.tx_call()).map(|(t, _)| t);
        let outside = match named.as_deref().map(i3cm_store::transactions::parse_id) {
            Some(Err(e)) => return Ok(Err(err(e))),
            Some(Ok(t)) if Some(t) != joined => Some(t),
            _ => None,
        };
        if outside.is_none() && joined.is_some() {
            ctx.order.transaction = joined;
        }
        let mut expected = std::collections::BTreeMap::new();
        for (k, v) in &expect {
            match (Uuid::parse_str(k), v.as_i64()) {
                (Ok(id), Some(v)) => {
                    ctx.order.expect.insert(id, v);
                    expected.insert(id, v);
                }
                _ => {
                    return Ok(Err(err(BaseError::invalid("order.bad_expect", "expectVersions maps object ids to versions")
                        .with("id", k.clone())
                        .hint("use the id and _version of an object read earlier"))));
                }
            }
        }
        if outside.is_some() {
            // a request of that transaction: it brings only the versions this order expects
            ctx.order.expect = expected.clone();
        } else if !expected.is_empty() {
            let g = self.order.session.lock().await;
            let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
            let res = if joined.is_some() {
                // part of the caller's transaction: checked at its end against the valid versions,
                // like those of its requests
                sess.tx_expect(&self.order.store, &ctx, &expected).await
            } else {
                // objects this order locked before are not checked again when the operations lock them
                sess.check_expected_locked(&self.order.store, &ctx, &expected).await
            };
            if let Err(e) = res {
                return Ok(Err(err(e)));
            }
        }
        // `conflicts` is the key of the look ahead in the answer: no object may be named so
        let local_of = |o: &Op| match o {
            Op::Create { local: Some(l), .. } | Op::Clone { local: l, .. } => Some(l.clone()),
            _ => None,
        };
        if ops.iter().any(|o| local_of(o).as_deref() == Some("conflicts")) {
            return Ok(Err(err(BaseError::invalid("order.bad_local", "`conflicts` is reserved in the answer of order()")
                .with("ref", "conflicts")
                .hint("name the object differently"))));
        }
        // `cloned` is the key of what the clones report, in an order with a clone
        let cloning = ops.iter().any(|o| matches!(o, Op::Clone { .. }));
        if cloning && ops.iter().any(|o| local_of(o).as_deref() == Some("cloned")) {
            return Ok(Err(err(BaseError::invalid("order.bad_local", "`cloned` is reserved in the answer of an order() with a clone")
                .with("ref", "cloned")
                .hint("name the object differently"))));
        }
        let mut cloned = Map::new();
        let mut created = Map::new();
        // every room-valued field (`room`, the fallback of `sameRoomsAs`, `from` of a move) may
        // name a room of this module
        let named = ops.iter().flat_map(room_fields).any(|r| Uuid::parse_str(r).is_err());
        let ops: Vec<Op> = if named {
            let rooms = {
                let g = self.order.session.lock().await;
                let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
                match self.order.store.module_rooms_on(sess.client(), ctx.tenant, &module).await {
                    Ok(r) => r,
                    Err(e) => return Ok(Err(err(e))),
                }
            };
            ops.into_iter()
                .map(|o| match o {
                    Op::Create { local, room: Some(r), types, same_rooms_as, same_whole_as } if rooms.contains_key(&r) => {
                        Op::Create { local, room: Some(rooms[&r].to_string()), types, same_rooms_as, same_whole_as }
                    }
                    // the fallback room of `sameRoomsAs` may be named like `room`
                    Op::Create {
                        local,
                        room,
                        types,
                        same_rooms_as: Some(SameRooms::WithFallback(i3cm_store::order::SameRoomsOf { of, fallback: Some(f) })),
                        same_whole_as,
                    } if rooms.contains_key(&f) => Op::Create {
                        local,
                        room,
                        types,
                        same_rooms_as: Some(SameRooms::WithFallback(i3cm_store::order::SameRoomsOf {
                            of,
                            fallback: Some(rooms[&f].to_string()),
                        })),
                        same_whole_as,
                    },
                    Op::Move { id, room, from } if rooms.contains_key(&room) || from.as_ref().is_some_and(|f| rooms.contains_key(f)) => {
                        let named = |r: String| rooms.get(&r).map(|u| u.to_string()).unwrap_or(r);
                        Op::Move { id, room: named(room), from: from.map(named) }
                    }
                    Op::Clone { id, local, room, same_rooms_as, types } => {
                        let named = |r: String| rooms.get(&r).map(|u| u.to_string()).unwrap_or(r);
                        let same_rooms_as = match same_rooms_as {
                            Some(SameRooms::WithFallback(i3cm_store::order::SameRoomsOf { of, fallback })) => {
                                Some(SameRooms::WithFallback(i3cm_store::order::SameRoomsOf { of, fallback: fallback.map(named) }))
                            }
                            other => other,
                        };
                        Op::Clone { id, local, room: room.map(named), same_rooms_as, types }
                    }
                    Op::Place { id, room } if rooms.contains_key(&room) => Op::Place { id, room: rooms[&room].to_string() },
                    Op::Remove { id, room } if rooms.contains_key(&room) => Op::Remove { id, room: rooms[&room].to_string() },
                    o => o,
                })
                .collect()
        } else {
            ops
        };
        if let Some(t) = outside {
            return Ok(Ok(Ordered::Outside(Box::new(ctx), t, ops)));
        }
        let written_before = {
            let g = self.order.session.lock().await;
            g.as_ref().map(|sess| sess.written()).unwrap_or_default()
        };
        for (i, op) in ops.iter().enumerate() {
            match apply_with_hooks(&self.rt, &self.order, &mut ctx, op, depth).await {
                Ok(Some(id)) => {
                    let key = local_of(op).unwrap_or_else(|| i.to_string());
                    if matches!(op, Op::Clone { .. }) {
                        let g = self.order.session.lock().await;
                        if let Some(r) = g.as_ref().and_then(|sess| sess.clone_report(id)) {
                            cloned.insert(key.clone(), r);
                        }
                    }
                    created.insert(key, Value::String(id.to_string()));
                }
                Ok(None) => {}
                Err(e) => {
                    return Ok(Err(err(e.with("op_index", i))));
                }
            }
            let mut g = self.order.session.lock().await;
            if let Some(sess) = g.as_mut() {
                let target = serde_json::to_value(op).ok().and_then(|v| v.get("op").and_then(|x| x.as_str()).map(String::from));
                let _ = sess.audit(&ctx, depth as i32, Some(&module), Some(&op_name), "order", target.as_deref()).await;
            }
        }
        // a look ahead without judgement: values unique per room (`@uniqueIn`) the objects of this
        // call share with an existing object now; the check at the end of the order decides
        // without any attribute unique per room in the catalog there is nothing to look for
        let any_unique = self
            .rt
            .model
            .catalog
            .types
            .iter()
            .any(|d| !d.unique_in_room.is_empty() || d.attributes.iter().any(|a| a.unique_in.as_deref() == Some("room")));
        let conflicts = if !any_unique {
            vec![]
        } else {
            let g = self.order.session.lock().await;
            let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
            let mut ids: std::collections::BTreeSet<Uuid> = sess.written().difference(&written_before).copied().collect();
            for op in &ops {
                if let Some(id) = serde_json::to_value(op)
                    .ok()
                    .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(String::from))
                    .and_then(|x| sess.resolve_id(&x))
                {
                    ids.insert(id);
                }
            }
            match i3cm_store::order::unique_conflicts(&self.order.store, sess.client(), &ctx, &ids).await {
                Ok(c) => c,
                Err(e) => return Ok(Err(err(e))),
            }
        };
        created.insert("conflicts".into(), Value::Array(conflicts));
        if cloning {
            created.insert("cloned".into(), Value::Object(cloned));
        }
        Ok(Ok(Ordered::Done(Value::Object(created).to_string())))
    }

    /// Operations of module code as a request of transaction `t`, in a database transaction of
    /// their own beside the open order (`order` with `"transaction"`, 0.13.0), with the hooks they
    /// set off. An error that is not a temporary conflict aborts the transaction.
    async fn order_in_transaction(&mut self, mut ctx: Ctx, t: Uuid, ops: Vec<Op>) -> IResult<String> {
        if ops.is_empty() {
            return Err(BaseError::invalid("order.empty", "order without operations"));
        }
        ctx.order.transaction = Some(t);
        ctx.order.tx_end = false;
        ctx.order.tx_dry = false;
        ctx.order.tx_entered = Default::default();
        ctx.order.locks.clear();
        // objects the open order wrote: their rows stay locked by it until it ends
        let mut named = BTreeSet::new();
        uuids_in(&serde_json::to_value(&ops).unwrap_or_default(), &mut named);
        self.refuse_written(named).await?;
        let audit = Audit { module: ctx.order.module.clone(), function: Some("order".into()), tool: None };
        let order = Order { ops, ..Default::default() };
        let (inner, store) = (self.rt.clone(), self.order.store.clone());
        let until = Some(self.until());
        let res = Box::pin(side(&store, until, async {
            let session = store.begin(&ctx, &audit).await?;
            execute_session(&inner, &store, session, &mut ctx, &order).await
        }))
        .await;
        match res {
            Ok(r) => {
                let cloning = order.ops.iter().any(|o| matches!(o, Op::Clone { .. }));
                let mut m: Map<String, Value> = r.created.into_iter().map(|(k, v)| (k, Value::String(v.to_string()))).collect();
                m.insert("conflicts".into(), Value::Array(vec![]));
                if cloning {
                    m.insert("cloned".into(), Value::Object(r.cloned.into_iter().collect()));
                }
                Ok(Value::Object(m).to_string())
            }
            Err(e) => {
                store.after_tx_error(&ctx, t, &e).await;
                Err(e)
            }
        }
    }

    async fn call_inner(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let Some((module, name)) = op.split_once(':') else {
            return Ok(Err(err(BaseError::invalid("module.bad_op", "operation must be ns:op"))));
        };
        if self.rt.changed.contains(module) {
            return Ok(Err(err(code_changed(module))));
        }
        if !self.rt.pres.contains_key(module)
            || !self.rt.model.catalog.modules.iter().any(|m| m.name == module && m.operations.iter().any(|o| o.name == name))
        {
            return Ok(Err(err(BaseError::not_found("module.unknown_operation", "no such operation").with("op", op.clone()))));
        }
        if c.depth + 1 >= MAX_DEPTH {
            return Ok(Err(err(BaseError::invalid("module.depth", "call depth limit"))));
        }
        if hook_only(&self.rt.model, module, name) {
            return Ok(Err(err(hook_only_error(module, name))));
        }
        if op_def(&self.rt.model, module, name).is_some_and(|d| d.kernel_only) {
            return Ok(Err(err(kernel_only_error(module, name))));
        }
        // an operation only a request starts: no module code calls it, not even its own module's
        if direct_only(&self.rt.model, module, name) {
            return Ok(Err(err(direct_only_error(module, name))));
        }
        if let Err(e) = module_gate_in(&self.rt, &self.order, c.ctx.tenant, module).await {
            return Ok(Err(err(e.with("op", op.clone()))));
        }
        let (ctx, depth, writable, reason) = (c.ctx.clone(), c.depth + 1, c.writable, c.read_only);
        // the request's person reaches only operations of the same module
        let asked = if module == c.module { c.asked } else { Asked::default() };
        // a trap in the callee aborts the whole order (no savepoints); an error it returns does
        // too, even if the caller goes on (what the callee wrote stays in the transaction)
        Box::pin(run_frame(
            self.rt.clone(),
            self.order.clone(),
            ctx,
            module.to_string(),
            name.to_string(),
            depth,
            writable,
            reason,
            ("call", "", ""),
            params,
            asked,
        ))
        .await
    }

    async fn call_data_inner(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let Some((module, name)) = op.split_once(':') else {
            return Ok(Err(err(BaseError::invalid("module.bad_op", "operation must be ns:op"))));
        };
        let def =
            self.rt.model.catalog.modules.iter().find(|m| m.name == module).and_then(|m| m.operations.iter().find(|o| o.name == name));
        match def {
            None => return Ok(Err(err(BaseError::not_found("module.unknown_operation", "no such operation").with("op", op.clone())))),
            Some(d) if !d.data_source => {
                return Ok(Err(err(BaseError::invalid(
                    "module.not_data_source",
                    "the operation is not a data source; call-data runs only operations marked dataSource",
                )
                .with("op", op.clone())
                .hint("mark the operation `dataSource: true` in its module, or call it with call()"))));
            }
            Some(_) => {}
        }
        // a data source runs read only whoever calls it (`run_frame`)
        self.call_inner(s, op, params).await
    }

    /// The inputs of `run-worker`, read in the open order with the handle's rights.
    async fn worker_inputs(order: &Shared, ctx: &Ctx, roles: &[String], inputs: Vec<WorkerInput>) -> IResult<Vec<worker::Input>> {
        use worker::{Input, MAX_INPUT_BYTES, MAX_INPUTS};
        if inputs.len() > MAX_INPUTS {
            return Err(BaseError::invalid("worker.too_large", "too many inputs").with("what", "inputs").with("max", MAX_INPUTS));
        }
        let bad = |d: &str| BaseError::invalid("worker.bad_input", d.to_string());
        let g = order.session.lock().await;
        let sess = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
        let mut out = vec![];
        let mut total = 0usize;
        for i in inputs {
            if !roles.is_empty() && !roles.contains(&i.name) {
                return Err(bad("the worker does not read an input of that name")
                    .with("input", i.name.clone())
                    .with("inputs", roles.to_vec()));
            }
            let (bytes, media) = match (i.object, i.ticket) {
                (Some(id), None) => {
                    let uid = Uuid::parse_str(&id).map_err(|_| BaseError::invalid("object.bad_id", "not a UUID").with("id", id.clone()))?;
                    // by role: `content` is the object's content, any other declared name a text
                    if !roles.is_empty() && i.name != "content" {
                        let (t, media) = order.store.text_by_name_on(sess.client(), ctx, uid, &i.name).await?;
                        (t.into_bytes(), media)
                    } else {
                        let (b, media, _) = order.store.content_on(sess.client(), ctx, uid, sess.pending_content()).await?;
                        (b, media)
                    }
                }
                (None, Some(h)) => (
                    order.store.upload_bytes_on(sess.client(), ctx, &h).await?,
                    i.media_type.unwrap_or_else(|| "application/octet-stream".into()),
                ),
                _ => return Err(bad("an input names exactly one of `object` and `ticket`")),
            };
            total += bytes.len();
            if total > MAX_INPUT_BYTES {
                return Err(BaseError::invalid("worker.too_large", "the inputs exceed the limits")
                    .with("what", "inputs")
                    .with("maxBytes", MAX_INPUT_BYTES));
            }
            out.push(Input { name: i.name, media_type: media, bytes });
        }
        Ok(out)
    }

    async fn run_worker_inner(
        rt: Arc<Inner>,
        order: Arc<Shared>,
        c: ConnRep,
        name: String,
        task: String,
        inputs: Vec<WorkerInput>,
    ) -> IResult<String> {
        let (name, task) = (name.as_str(), task.as_str());
        if !c.writable {
            return Err(BaseError::invalid("module.read_only", format!("this handle may only read ({})", c.read_only))
                .with("module", c.module.clone())
                .with("op", c.op.clone())
                .with("reason", c.read_only));
        }
        // before any input is read: the worker exists and needs no tools
        let roles = rt.workers.check_previewable(name)?;
        let ins = Self::worker_inputs(&order, &c.ctx, &roles, inputs).await?;
        let left_ms = order.deadline_tick.load(Ordering::SeqCst).saturating_sub(rt.ticks.load(Ordering::SeqCst)) * TICK_MS;
        let out = rt.workers.run_for_module(name, task, ins, Duration::from_millis(left_ms)).await?;
        // each file becomes a ticket, attached like one from `put-upload`
        let mut files = vec![];
        for (fname, media, bytes) in &out.files {
            if order.puts.fetch_add(1, Ordering::SeqCst) >= MAX_ORDER_PUT_UPLOADS {
                return Err(BaseError::invalid("module.too_many_uploads", "too many uploads from module code in one order")
                    .with("limit", MAX_ORDER_PUT_UPLOADS.to_string()));
            }
            let mut g = order.session.lock().await;
            let sess = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
            let ticket = order.store.put_upload_on(sess.client(), &c.ctx, bytes).await?;
            drop(g);
            files.push(json!({"name": fname, "mediaType": media, "size": bytes.len(), "sha256": worker::sha256_hex(bytes), "ticket": ticket, "upload": ticket, "declared": out.declared.contains(fname)}));
        }
        let mut v = out.value;
        v["files"] = Value::Array(files);
        Ok(v.to_string())
    }

    /// A failure of one of the writing functions for the agent accounts of the module: it aborts
    /// the whole order, as a failed `order` does, also when module code catches it.
    fn abort(&self, e: BaseError) -> String {
        self.order.fail(&e);
        err(e)
    }

    /// The handle for one of the writing functions for the agent accounts of the module: it may
    /// write (`module.read_only` otherwise, which aborts the order).
    fn writer(&self, s: &Resource<ConnRep>) -> wasmtime::Result<std::result::Result<ConnRep, String>> {
        let c = self.conn(s)?;
        if !c.writable {
            let e = BaseError::invalid("module.read_only", format!("this handle may only read ({})", c.read_only))
                .with("module", c.module.clone())
                .with("op", c.op.clone())
                .with("reason", c.read_only);
            return Ok(Err(self.abort(e)));
        }
        Ok(Ok(c))
    }

    /// An account id given to a writing function (`object.bad_id` otherwise, which aborts the
    /// order).
    fn account_arg(&self, s: &str) -> std::result::Result<Uuid, String> {
        account_id(s).ok_or_else(|| self.abort(bad_account(s)))
    }

    /// `deactivate-account` and `activate-account`.
    async fn set_agent_active(
        &mut self,
        s: Resource<ConnRep>,
        account: String,
        active: bool,
    ) -> wasmtime::Result<std::result::Result<(), String>> {
        let c = match self.writer(&s)? {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        let account = match self.account_arg(&account) {
            Ok(a) => a,
            Err(e) => return Ok(Err(e)),
        };
        let order = self.order.clone();
        let mut g = order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        let res = order
            .store
            .module_set_agent_active(sess, &c.ctx, &c.module, c.asked.requester, account, active)
            .await
            .map(|_| ((), Some(account.to_string())));
        Ok(agent_done(&order, sess, &c, if active { "agent.activate" } else { "agent.deactivate" }, res).await)
    }

    /// The handle, for a host call that may write: what the frame's reads kept is forgotten
    /// (every host function but the plain reads takes its handle here).
    fn conn(&self, r: &Resource<ConnRep>) -> wasmtime::Result<ConnRep> {
        self.raw.clear();
        *self.blockers_memo.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.read_conn(r)
    }

    /// The handle, for `get`, `ends`, `query` and `blockers`, which change nothing: what the
    /// frame's reads kept stays. Either way with the protections as this order's module code
    /// left them.
    fn read_conn(&self, r: &Resource<ConnRep>) -> wasmtime::Result<ConnRep> {
        let mut c = self.table.get(r)?.clone();
        if let Some(p) = self.order.protected.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            c.ctx.subject.protected = p.clone();
        }
        Ok(c)
    }

    /// `blockers` asked anew (see [`HostConnection::blockers`]).
    async fn blockers_asked(&mut self, c: ConnRep, ids: &[String]) -> std::result::Result<String, String> {
        let mut g = self.order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Err(err(BaseError::internal("order lost its session"))) };
        let mut want = vec![];
        for id in ids {
            match sess.resolve_id(id) {
                Some(u) => want.push(u),
                None => return Err(err(BaseError::not_found("object.not_found", "object not found").with("id", id.clone()))),
            }
        }
        let store = self.order.store.clone();
        // asked by this module's code: a refusal reads as that of an order it would make
        let mut ctx = c.ctx.clone();
        ctx.order.module = Some(c.module.clone());
        // in a request or at the end of an explicit transaction: asked against its state (its own
        // links and locks are not someone else's)
        if let Some((t, end)) = sess.tx_call() {
            ctx.order.transaction = Some(t);
            ctx.order.tx_end = end;
        }
        sess.blockers_if_deleted(&store, &ctx, &want, i3cm_store::order::REFERENCED_NAMED_MAX).await.map(|v| v.to_string()).map_err(err)
    }

    /// `get` and `get-with`: the object, with `references` for the ends named in `only` (all
    /// filled ends without it; none, and no `references`, for an empty set).
    async fn get_ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        only: Option<BTreeSet<String>>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.read_conn(&s)?;
        let reads_deleted = reads_deleted(&self.order.store, &c.module);
        let mut ctx = c.ctx;
        let Ok(uid) = Uuid::parse_str(&id) else { return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID")))) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        let store = &self.order.store;
        Ok(i3cm_store::read::with_raw_cache(self.raw.clone(), async {
            let v = match store.view_in(sess.client(), &ctx, uid, "en").await {
                Ok(v) => v,
                // an object this order deleted: as it was before the order, marked `deleted`, with
                // its links as they are now
                Err(e) if e.error_id == "object.not_found" && reads_deleted => match deleted_here(store, sess, &mut ctx, uid).await {
                    Ok(Some(at)) => match store.view_at_in(sess.client(), &ctx, uid, at, "en").await {
                        // marked: the state is from before the order, the object is gone
                        Ok(v) => i3cm_store::read::ObjectView { deleted: true, ..v },
                        Err(e) => return Err(err(e)),
                    },
                    Ok(None) => return Err(err(e)),
                    Err(e) => return Err(err(e)),
                },
                Err(e) => return Err(err(e)),
            };
            let mut out = serde_json::to_value(&v).unwrap_or(Value::Null);
            // an empty choice of ends: no `references` at all
            if only.as_ref().is_none_or(|o| !o.is_empty()) {
                let refs = store.references_of(sess.client(), &ctx, uid, REFS_PER_END, only.as_ref()).await.map_err(err)?;
                if let Some(o) = out.as_object_mut() {
                    refs.put(o);
                }
            }
            Ok(out.to_string())
        })
        .await)
    }
}

/// The first kernel version whose module code reads an object its own order deleted.
const READS_DELETED_SINCE: &str = "0.13.0-beta.2";

/// Whether the code of `module` reads an object its own order deleted: only a module that names
/// `minKernel` 0.13.0-beta.2 or later (ordered as SemVer); for any other such an object stays
/// `object.not_found`, as older kernels answered.
fn reads_deleted(store: &Store, module: &str) -> bool {
    store
        .model
        .catalog
        .modules
        .iter()
        .find(|m| m.name == module)
        .and_then(|m| m.min_kernel.as_deref())
        .and_then(|v| i3cm_store::tenant::version_order(Some(v), Some(READS_DELETED_SINCE)))
        .is_some_and(|o| o != std::cmp::Ordering::Less)
}

/// Whether module code reads object `id` that its own order deleted (and could read just
/// before): then `ctx` reads its ends with the types of the version before the delete, which is
/// returned.
async fn deleted_here(store: &Store, sess: &Session, ctx: &mut Ctx, id: Uuid) -> IResult<Option<i64>> {
    let at = store.deleted_in_order(sess.client(), ctx, id, sess.txn).await?;
    if let Some(at) = at {
        ctx.order.read_deleted = Some((id, at));
    }
    Ok(at)
}

impl HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        Ok(self.read_conn(&s)?.ctx.me().to_string())
    }

    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        self.get_ends(s, id, None).await
    }

    async fn get_with(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        options: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        #[derive(Default, serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct GetOptions {
            #[serde(default)]
            ends: Option<BTreeSet<String>>,
        }
        let o: GetOptions = if options.trim().is_empty() {
            GetOptions::default()
        } else {
            match serde_json::from_str(&options) {
                Ok(o) => o,
                Err(e) => {
                    return Ok(Err(err(BaseError::invalid(
                        "module.bad_get_options",
                        "the options of get-with are JSON {\"ends\": [\"<end>\", ...]}",
                    )
                    .with("detail", e.to_string()))));
                }
            }
        };
        self.get_ends(s, id, o.ends).await
    }

    async fn room_protection(&mut self, s: Resource<ConnRep>, room: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.conn(&s)?.ctx;
        let Ok(rid) = Uuid::parse_str(&room) else {
            return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID").with("id", room))));
        };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        // in the order's transaction: what this order protected or lifted so far counts
        Ok(self.order.store.room_protection_on(sess.client(), &ctx, rid).await.map(|v| v.to_string()).map_err(err))
    }

    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.read_conn(&s)?;
        let reads_deleted = reads_deleted(&self.order.store, &c.module);
        let mut ctx = c.ctx;
        let Ok(uid) = Uuid::parse_str(&id) else { return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID")))) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        let store = &self.order.store;
        Ok(i3cm_store::read::with_raw_cache(self.raw.clone(), async {
            // an object this order deleted: its links as they are now, with the rights from before
            if reads_deleted && let Err(e) = deleted_here(store, sess, &mut ctx, uid).await {
                return Err(err(e));
            }
            match store.end_ids_in(sess.client(), &ctx, uid, &end, offset as i64, limit.clamp(1, 500) as i64).await {
                Ok(ids) => Ok(json!(ids).to_string()),
                Err(e) => Err(err(e)),
            }
        })
        .await)
    }

    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.read_conn(&s)?.ctx.clone();
        let f: Map<String, Value> = match serde_json::from_str(&filter) {
            Ok(Value::Object(m)) => m,
            _ if filter.trim().is_empty() => Map::new(),
            _ => return Ok(Err(err(BaseError::invalid("query.bad_filter", "filter must be a JSON object")))),
        };
        // reserved keys page through a filter expression (no `where`: all readable objects;
        // `room`: only those placed in that room); `equals` is equality over attributes (no
        // paging, at most 200); a map of attributes only is the older form of `equals`
        const PAGED: [&str; 5] = ["where", "after", "limit", "references", "room"];
        let paged = f.keys().any(|k| PAGED.contains(&k.as_str()));
        let unknown: Vec<String> = f.keys().filter(|k| !PAGED.contains(&k.as_str()) && k.as_str() != "equals").cloned().collect();
        let equals: Option<Map<String, Value>> = match f.get("equals") {
            None => None,
            Some(Value::Object(m)) => Some(m.clone()),
            Some(_) => return Ok(Err(err(BaseError::invalid("query.bad_filter", "equals must be an object of attribute values")))),
        };
        if equals.is_some() && (paged || !unknown.is_empty()) {
            return Ok(Err(err(BaseError::invalid(
                "query.bad_filter",
                "equals takes no other keys (no limit, after, where, room or references)",
            )
            .with("keys", f.keys().cloned().collect::<Vec<_>>()))));
        }
        if paged && !unknown.is_empty() {
            return Ok(Err(err(BaseError::invalid("query.bad_filter", "unknown key in a query").with("keys", unknown))));
        }
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        let store = &self.order.store;
        Ok(i3cm_store::read::with_raw_cache(self.raw.clone(), async {
            if paged {
                let w = match f.get("where") {
                    None | Some(Value::Null) => "",
                    Some(Value::String(w)) => w.as_str(),
                    Some(_) => return Err(err(BaseError::invalid("query.bad_filter", "where must be a string"))),
                };
                let after = match f.get("after") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(a)) => match Uuid::parse_str(a) {
                        Ok(u) => Some(u),
                        Err(_) => return Err(err(BaseError::invalid("query.bad_after", "after must be an object id"))),
                    },
                    Some(_) => return Err(err(BaseError::invalid("query.bad_after", "after must be an object id"))),
                };
                let limit = match f.get("limit") {
                    None | Some(Value::Null) => 100,
                    Some(l) => match l.as_i64() {
                        Some(n) => n,
                        None => {
                            return Err(err(
                                BaseError::invalid("query.bad_filter", "limit must be a whole number").with("limit", l.to_string())
                            ));
                        }
                    },
                };
                let room = match f.get("room") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(r)) => match Uuid::parse_str(r) {
                        Ok(u) => Some(u),
                        Err(_) => {
                            return Err(err(BaseError::invalid("query.bad_filter", "room must be a room id").with("room", r.clone())));
                        }
                    },
                    Some(r) => {
                        return Err(err(BaseError::invalid("query.bad_filter", "room must be a room id").with("room", r.to_string())));
                    }
                };
                let (items, next) = match room {
                    Some(r) => store.query_in_room(sess.client(), &ctx, &t, w, r, after, limit, "en").await.map_err(err)?,
                    None => store.query_in(sess.client(), &ctx, &t, w, after, limit, "en").await.map_err(err)?,
                };
                let mut out = vec![];
                for v in items {
                    let mut o = serde_json::to_value(&v).unwrap_or(Value::Null);
                    if f.get("references").and_then(|r| r.as_bool()).unwrap_or(false) {
                        let refs = store.references_in(sess.client(), &ctx, v.id, REFS_PER_END).await.map_err(err)?;
                        if let Some(m) = o.as_object_mut() {
                            refs.put(m);
                        }
                    }
                    out.push(o);
                }
                return Ok(json!({ "items": out, "next": next }).to_string());
            }
            let eq = equals.unwrap_or(f);
            match store.find_in(sess.client(), &ctx, &t, &eq, 200, "en").await {
                Ok(v) => Ok(serde_json::to_string(&v).unwrap_or_default()),
                Err(e) => Err(err(e)),
            }
        })
        .await)
    }

    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        // any failure of an order, also one refused before its operations run, aborts the whole
        // order at its end (see `Shared::failed`), even if the module goes on; the operations of
        // a transaction that ran outside the open order leave it alone
        let (out, outside) = self.order_inner(s, ops).await?;
        if let (Err(e), false) = (&out, outside) {
            self.order.fail(&module_error(e));
        }
        Ok(out)
    }

    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let out = self.call_inner(s, op, params).await;
        if let Ok(Err(e)) = &out {
            self.order.fail(&module_error(e));
        }
        out
    }

    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        let c = self.conn(&s)?;
        // the frame's own operation (a hook frame runs its handler operation), and the carrier,
        // both named with or without the module's namespace
        let prefix = format!("{}:", c.module);
        let own_op = c.op.strip_prefix(&prefix).unwrap_or(&c.op).to_string();
        let carrier = if carrier.contains(':') { carrier } else { format!("{prefix}{carrier}") };
        let declared = self
            .rt
            .model
            .catalog
            .modules
            .iter()
            .find(|m| m.name == c.module)
            .and_then(|m| m.operations.iter().find(|o| o.name == own_op))
            .map(|o| o.impersonates.iter().any(|x| *x == carrier || format!("{prefix}{x}") == carrier))
            .unwrap_or(false);
        if !declared {
            return Ok(Err(err(BaseError::not_found("module.impersonate_denied", "operation is not marked for this carrier")
                .with("op", format!("{}:{}", c.module, c.op))
                .with("carrier", carrier))));
        }
        let (tenant, module, op, depth, writable, from) =
            (c.ctx.tenant, c.module.clone(), c.op.clone(), c.depth, c.writable, c.ctx.clone());
        let store = self.order.store.clone();
        // on the order's own connection: the order holds its tenant's write turn, and a second
        // connection could wait behind writers that wait for that turn
        let mut g = self.order.session.lock().await;
        let looked_up = match g.as_ref() {
            Some(sess) => match store.module_carrier_on(sess.client(), tenant, &module, &carrier).await {
                Ok(a) => store.ctx_on(sess.client(), tenant, a).await,
                Err(e) => Err(e),
            },
            None => match store.module_carrier(tenant, &module, &carrier).await {
                Ok(a) => store.ctx(tenant, a).await,
                Err(e) => Err(e),
            },
        };
        let mut ctx = match looked_up {
            Ok(c) => c,
            Err(e) => return Ok(Err(err(e))),
        };
        // the carrier writes in the caller's order: with the locks the caller presented
        ctx.order.locks = from.order.locks.clone();
        ctx.order.holder = Some(from.order.holder.unwrap_or(from.me()));
        ctx.order.as_module = true;
        ctx.order.expect = from.order.expect.clone();
        // lists of the carrier take in hidden objects as the caller's request asked, but only
        // when the caller holds `hide` and only of the types it may hide; whether the tenant
        // hides anything may have changed in this order
        ctx.show_hidden = from.show_hidden && from.subject.holds_anywhere(i3cm_core::catalog::Art::Hide);
        ctx.hide_limit = match &from.hide_limit {
            Some(l) => Some(l.clone()),
            None if from.subject.guardian => None,
            None => Some(from.subject.types_with(i3cm_core::catalog::Art::Hide)),
        };
        ctx.hides |= from.hides;
        // an order of an agent a person invited stays one under the carrier: it creates no
        // assignment, membership or token
        ctx.delegated = from.delegated.clone();
        // as does a request with a personal tool's token: it issues and ends no credential
        ctx.personal_tool = from.personal_tool;
        if let Some(sess) = g.as_mut() {
            let _ = sess.audit(&from, depth as i32, Some(&module), Some(&op), "impersonate", Some(&carrier)).await;
        }
        drop(g);
        let (read_only, asked) = (c.read_only, c.asked);
        ctx.module_code = Some(module.clone());
        Ok(Ok(self.table.push(ConnRep { ctx, module, op, depth, writable, read_only, asked })?))
    }

    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(match self.order.store.module_rooms_on(sess.client(), c.ctx.tenant, &c.module).await {
            Ok(r) => Ok(json!(r).to_string()),
            Err(e) => Err(err(e)),
        })
    }

    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        let ctx = self.conn(&s)?.ctx;
        let Ok(uid) = Uuid::parse_str(&id) else { return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID")))) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(self.order.store.content_on(sess.client(), &ctx, uid, sess.pending_content()).await.map(|(b, _, _)| b).map_err(err))
    }

    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.conn(&s)?.ctx;
        let Ok(uid) = Uuid::parse_str(&id) else { return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID")))) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(self.order.store.text_on(sess.client(), &ctx, uid, &text_type).await.map(|(t, _)| t).map_err(err))
    }

    async fn upload(&mut self, s: Resource<ConnRep>, ticket: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        let ctx = self.conn(&s)?.ctx;
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(self.order.store.upload_bytes_on(sess.client(), &ctx, &ticket).await.map_err(err))
    }

    async fn content_ticket(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        if !c.writable {
            return Ok(Err(err(BaseError::invalid("module.read_only", format!("this handle may only read ({})", c.read_only))
                .with("module", c.module.clone())
                .with("op", c.op.clone())
                .with("reason", c.read_only))));
        }
        let Ok(uid) = Uuid::parse_str(&id) else { return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID").with("id", id)))) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(self.order.store.content_ticket_on(sess.client(), &c.ctx, uid).await.map_err(err))
    }

    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        if !c.writable {
            return Ok(Err(err(BaseError::invalid("module.read_only", format!("this handle may only read ({})", c.read_only))
                .with("module", c.module.clone())
                .with("op", c.op.clone())
                .with("reason", c.read_only))));
        }
        if self.order.puts.fetch_add(1, Ordering::SeqCst) >= MAX_ORDER_PUT_UPLOADS {
            return Ok(Err(err(BaseError::invalid("module.too_many_uploads", "too many uploads from module code in one order")
                .with("limit", MAX_ORDER_PUT_UPLOADS.to_string())
                .hint("split the work into several orders or let a drone upload the files"))));
        }
        let mut g = self.order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Ok(Err("order lost its session".into())) };
        // a rolled back order takes the ticket with it
        Ok(self.order.store.put_upload_on(sess.client(), &c.ctx, &data).await.map_err(err))
    }

    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let req: Value = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(_) => return Ok(Err(err(BaseError::invalid("generator.bad_request", "the request is a JSON object")))),
        };
        let reads = req.get("action").and_then(Value::as_str) == Some("list");
        if !c.writable && !reads {
            return Ok(Err(err(BaseError::invalid("module.read_only", format!("this handle may only read ({})", c.read_only))
                .with("module", c.module.clone())
                .with("op", c.op.clone())
                .with("reason", c.read_only))));
        }
        let mut g = self.order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Ok(Err("order lost its session".into())) };
        // generators are objects the kernel writes under this order's transaction
        let res = self.order.store.module_generator(sess, &c.ctx, &c.module, &req).await;
        Ok(res.map(|v| v.to_string()).map_err(err))
    }

    async fn may(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        art: String,
        fallback: Option<String>,
    ) -> wasmtime::Result<std::result::Result<bool, String>> {
        self.may_as(s, id, art, i3cm_store::CreateOn::Like(None), fallback, false).await
    }

    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.conn(&s)?.ctx;
        let Ok(rid) = Uuid::parse_str(&room) else {
            return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID").with("id", room))));
        };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(self.order.store.room_children_on(sess.client(), &ctx, rid, limit, &cursor).await.map(|v| v.to_string()).map_err(err))
    }

    async fn call_data(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        // nothing ran or could write when it is refused; a write the data source tries is
        // refused and aborts the order like any failed `order`
        self.call_data_inner(s, op, params).await
    }

    async fn run_worker(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        task: String,
        inputs: Vec<WorkerInput>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        if self.order.worker_running.swap(true, Ordering::SeqCst) {
            return Ok(Err(err(BaseError::new(i3cm_core::ErrorKind::Unavailable, "worker.busy", "a worker already runs for this order")
                .with("worker", name))));
        }
        let res = Self::run_worker_inner(self.rt.clone(), self.order.clone(), c, name, task, inputs).await;
        self.order.worker_running.store(false, Ordering::SeqCst);
        Ok(res.map_err(err))
    }

    async fn aspect_data(
        &mut self,
        s: Resource<ConnRep>,
        aspect: String,
        node: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.conn(&s)?.ctx;
        let order = self.order.clone();
        // on the order's connection: no second connection of the pool, and the order's own
        // writes are seen
        let g = order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(order.store.aspect_data_on(sess.client(), &ctx, &aspect, &node).await.map(|v| v.to_string()).map_err(err))
    }

    async fn search(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.conn(&s)?.ctx;
        let q = match i3cm_store::search::SearchQuery::from_json(&request) {
            Ok(q) => q,
            Err(e) => return Ok(Err(err(e))),
        };
        let order = self.order.clone();
        // on the order's connection; the index holds committed writes only
        let g = order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(order
            .store
            .search_on(sess.client(), &ctx, &q, "en")
            .await
            .map(|r| {
                let mut b = r.body;
                b["next"] = r.next.map(Value::String).unwrap_or(Value::Null);
                b.to_string()
            })
            .map_err(err))
    }

    async fn qr(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        self.conn(&s)?;
        // no order, no rights: the code is computed from the request alone
        Ok(i3cm_core::qr::parse_request(&request).and_then(|r| i3cm_core::qr::render(&r)).map(|q| q.svg).map_err(err))
    }

    async fn person_settings(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let order = self.order.clone();
        // on the order's connection: what the open order wrote is seen
        let g = order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        Ok(order.store.settings_for_code(sess.client(), &c.ctx, &c.module).await.map(|v| v.to_string()).map_err(err))
    }

    async fn create_agent_account(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        room: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = match self.writer(&s)? {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        let order = self.order.clone();
        let mut g = order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        let res = order
            .store
            .module_create_agent_account(sess, &c.ctx, &c.module, c.asked.requester, &name, &room)
            .await
            .map(|id| (id.to_string(), Some(id.to_string())));
        Ok(agent_done(&order, sess, &c, "agent.create", res).await)
    }

    async fn issue_redeem_code(
        &mut self,
        s: Resource<ConnRep>,
        account: String,
        ttl_minutes: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = match self.writer(&s)? {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        if !c.asked.secret {
            let e = BaseError::invalid(
                "module.secret_result_needed",
                "a redemption code is issued only in an operation marked secretResult, whose answer the kernel never keeps",
            )
            .with("op", format!("{}:{}", c.module, c.op))
            .hint("mark the operation the request starts `secretResult: true`");
            return Ok(Err(self.abort(e)));
        }
        let account = match self.account_arg(&account) {
            Ok(a) => a,
            Err(e) => return Ok(Err(e)),
        };
        let order = self.order.clone();
        let mut g = order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        // the audit line names the account, never the secret
        let res = order
            .store
            .module_issue_redeem_code(sess, &c.ctx, &c.module, c.asked.requester, account, i64::from(ttl_minutes))
            .await
            .map(|v| (v.to_string(), Some(account.to_string())));
        Ok(agent_done(&order, sess, &c, "agent.code", res).await)
    }

    async fn deactivate_account(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<(), String>> {
        self.set_agent_active(s, account, false).await
    }

    async fn activate_account(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<(), String>> {
        self.set_agent_active(s, account, true).await
    }

    async fn revoke_tokens(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<u32, String>> {
        let c = match self.writer(&s)? {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        let account = match self.account_arg(&account) {
            Ok(a) => a,
            Err(e) => return Ok(Err(e)),
        };
        let order = self.order.clone();
        let mut g = order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        let res = order
            .store
            .module_revoke_agent_tokens(sess, &c.ctx, &c.module, account)
            .await
            .map(|n| (u32::try_from(n).unwrap_or(u32::MAX), Some(account.to_string())));
        Ok(agent_done(&order, sess, &c, "agent.revoke_tokens", res).await)
    }

    async fn account_info(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let Some(account) = account_id(&account) else { return Ok(Err(err(bad_account(&account)))) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        Ok(self.order.store.module_agent_info(sess.client(), &c.ctx, &c.module, account).await.map(|v| v.to_string()).map_err(err))
    }

    async fn sponsor_of(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<Option<String>, String>> {
        let c = self.conn(&s)?;
        let Some(account) = account_id(&account) else { return Ok(Err(err(bad_account(&account)))) };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        Ok(self
            .order
            .store
            .module_sponsor_of(sess.client(), &c.ctx, &c.module, account)
            .await
            .map(|o| o.map(|u| u.to_string()))
            .map_err(err))
    }

    async fn set_sponsor(
        &mut self,
        s: Resource<ConnRep>,
        account: String,
        sponsor: String,
    ) -> wasmtime::Result<std::result::Result<(), String>> {
        let c = match self.writer(&s)? {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        let (account, sponsor) = match (self.account_arg(&account), self.account_arg(&sponsor)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => return Ok(Err(e)),
        };
        let order = self.order.clone();
        let mut g = order.session.lock().await;
        let Some(sess) = g.as_mut() else { return Ok(Err(err(BaseError::internal("order lost its session")))) };
        let res = order
            .store
            .module_set_sponsor(sess, &c.ctx, &c.module, c.asked.requester, account, sponsor)
            .await
            .map(|_| ((), Some(format!("{account} -> {sponsor}"))));
        Ok(agent_done(&order, sess, &c, "agent.set_sponsor", res).await)
    }

    async fn modules(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        Ok(Ok(module_list(&self.rt.model, &c.ctx.inactive).to_string()))
    }

    async fn tenant_time(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let store = &self.order.store;
        Ok(tenant_time(&store.zone_of(&c.ctx), store.now(), &request).map(|v| v.to_string()).map_err(err))
    }

    async fn may_caller(&mut self, s: Resource<ConnRep>, id: String, art: String) -> wasmtime::Result<std::result::Result<bool, String>> {
        self.may_for(s, id, art, i3cm_store::CreateOn::Like(None), None, false, true).await
    }

    async fn seat_holders(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        seat: Option<String>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.conn(&s)?.ctx;
        let Ok(rid) = Uuid::parse_str(&room) else {
            return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID").with("id", room))));
        };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(self.order.store.seat_holders_on(sess.client(), &ctx, rid, seat.as_deref()).await.map(|v| v.to_string()).map_err(err))
    }

    async fn seats_of(&mut self, s: Resource<ConnRep>, carrier: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let ctx = self.conn(&s)?.ctx;
        let Ok(x) = Uuid::parse_str(&carrier) else {
            return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID").with("id", carrier))));
        };
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(Err("order lost its session".into())) };
        Ok(self.order.store.seats_of_on(sess.client(), &ctx, x).await.map(|v| v.to_string()).map_err(err))
    }

    async fn may_with(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        art: String,
        options: String,
    ) -> wasmtime::Result<std::result::Result<bool, String>> {
        #[derive(Default, serde::Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct MayOptions {
            #[serde(default)]
            fallback: Option<String>,
            #[serde(default)]
            except_own: bool,
        }
        let o: MayOptions = if options.trim().is_empty() {
            MayOptions::default()
        } else {
            match serde_json::from_str(&options) {
                Ok(o) => o,
                Err(e) => {
                    return Ok(Err(err(BaseError::invalid(
                        "module.bad_may_options",
                        "the options of may-with are JSON {\"fallback\", \"exceptOwn\"}",
                    )
                    .with("detail", e.to_string()))));
                }
            }
        };
        self.may_as(s, id, art, i3cm_store::CreateOn::Like(None), o.fallback, o.except_own).await
    }

    async fn blockers(&mut self, s: Resource<ConnRep>, ids: Vec<String>) -> wasmtime::Result<std::result::Result<String, String>> {
        // asked again with nothing in between: the same answer (the trial deletes are undone)
        let rep = s.rep();
        let c = self.read_conn(&s)?;
        let me = c.ctx.me();
        if let Some((h, m, a, i, answer)) = self.blockers_memo.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
            && *h == rep
            && *m == c.module
            && *a == me
            && *i == ids
        {
            return Ok(Ok(answer.clone()));
        }
        let module = c.module.clone();
        let out = self.blockers_asked(c, &ids).await;
        if let Ok(answer) = &out {
            *self.blockers_memo.lock().unwrap_or_else(|e| e.into_inner()) = Some((rep, module, me, ids, answer.clone()));
        }
        Ok(out)
    }

    async fn begin_transaction(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        if let Some(e) = read_only(&c) {
            return Ok(Err(err(e)));
        }
        let req: i3cm_store::transactions::BeginRequest = match tx_request(&request, "begin-transaction") {
            Ok(r) => r,
            Err(e) => return Ok(Err(err(e))),
        };
        let store = self.order.store.clone();
        Ok(side(&store, Some(self.until()), store.begin_transaction(&tx_ctx(&c), &req)).await.map(|v| v.to_string()).map_err(err))
    }

    async fn end_transaction(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        request: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let t = match self.tx_of_call(&c, &id).await {
            Ok(t) => t,
            Err(e) => return Ok(Err(err(e))),
        };
        let req: i3cm_store::transactions::EndRequest = match tx_request(&request, "end-transaction") {
            Ok(r) => r,
            Err(e) => return Ok(Err(err(e))),
        };
        // an end inside an end would get a budget of its own again
        if END_CALLER.try_with(|_| ()).is_ok() {
            return Ok(Err(err(BaseError::conflict("tx.nested_end", "module code cannot end a transaction while a transaction ends")
                .with("transaction", t.to_string()))));
        }
        let (store, ctx) = (self.order.store.clone(), tx_ctx(&c));
        if let Err(e) = self.refuse_written(store.pending_objects(ctx.tenant, t).await.unwrap_or_default()).await {
            return Ok(Err(err(e)));
        }
        // the end runs the hooks it sets off in module code of its own, not past the deadline of
        // the code that ends it
        let caller = self.order.deadline_tick.load(Ordering::SeqCst);
        // the kernel's own work of the end (applying, checks, lock waits) is not bound by the
        // deadline of the code that ends it; the hooks it sets off still are (END_CALLER)
        let res = Box::pin(END_CALLER.scope(caller, async move { side(&store, None, store.end_transaction(&ctx, t, &req)).await })).await;
        Ok(res.map(|r| serde_json::to_value(r).unwrap_or_default().to_string()).map_err(err))
    }

    async fn rollback_transaction(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let t = match self.tx_of_call(&c, &id).await {
            Ok(t) => t,
            Err(e) => return Ok(Err(err(e))),
        };
        let (store, ctx) = (self.order.store.clone(), tx_ctx(&c));
        if let Err(e) = self.refuse_written(store.pending_objects(ctx.tenant, t).await.unwrap_or_default()).await {
            return Ok(Err(err(e)));
        }
        // a rollback is clean-up: it always finishes, not bound by the deadline
        Ok(side(&store, None, store.rollback_transaction(&ctx, t)).await.map(|v| v.to_string()).map_err(err))
    }

    async fn transaction_lock(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        request: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let t = match self.tx_of_call(&c, &id).await {
            Ok(t) => t,
            Err(e) => return Ok(Err(err(e))),
        };
        let req: i3cm_store::leases::LockRequest = match tx_request(&request, "transaction-lock") {
            Ok(r) => r,
            Err(e) => return Ok(Err(err(e))),
        };
        if let Err(e) = self.refuse_written(req.objects.iter().copied()).await {
            return Ok(Err(err(e)));
        }
        let store = self.order.store.clone();
        Ok(side(&store, Some(self.until()), store.lock_for_transaction(&tx_ctx(&c), t, &req))
            .await
            .map(|g| serde_json::to_value(g).unwrap_or_default().to_string())
            .map_err(err))
    }

    async fn transactions(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        let req: TxListRequest = match tx_request(&request, "transactions") {
            Ok(r) => r,
            Err(e) => return Ok(Err(err(e))),
        };
        let store = self.order.store.clone();
        Ok(side(&store, Some(self.until()), store.transactions(&tx_ctx(&c), false, req.state.as_deref()))
            .await
            .map(|items| json!({ "items": items }).to_string())
            .map_err(err))
    }

    async fn fail(&mut self, s: Resource<ConnRep>, id: String, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        let c = self.conn(&s)?;
        if let Some(e) = read_only(&c) {
            return Ok(Err(err(e)));
        }
        let Ok(uid) = Uuid::parse_str(&id) else { return Ok(Err(err(BaseError::invalid("object.bad_id", "not a UUID").with("id", id)))) };
        let req: i3cm_store::failures::FailRequest = match serde_json::from_str(&request) {
            Ok(r) => r,
            Err(e) => {
                return Ok(Err(err(BaseError::invalid("failure.bad_message", "the request of fail is JSON with type and message")
                    .with("detail", e.to_string()))));
            }
        };
        // the attempt is counted in a database transaction of its own, which would wait for the
        // rows this order holds of the object
        let wrote = self.order.session.lock().await.as_ref().is_some_and(|sess| sess.written().contains(&uid));
        if wrote {
            return Ok(Err(err(BaseError::conflict(
                "failure.written_in_order",
                "this order wrote the object; its failure is reported outside it",
            )
            .with("id", uid.to_string()))));
        }
        let store = self.order.store.clone();
        Ok(side(&store, Some(self.until()), store.fail(&tx_ctx(&c), uid, &req))
            .await
            .map(|a| serde_json::to_value(a).unwrap_or_default().to_string())
            .map_err(err))
    }

    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        self.table.delete(rep)?;
        Ok(())
    }
}

/// What `order` did: ran in the open order (its answer), or is to run outside it as a request of
/// a transaction (the handle's context, the transaction, the operations).
enum Ordered {
    Done(String),
    Outside(Box<Ctx>, Uuid, Vec<Op>),
}

/// The request of `transactions` (0.13.0).
#[derive(Default, serde::Deserialize)]
struct TxListRequest {
    #[serde(default)]
    state: Option<String>,
}

/// The JSON request of a transaction function: an object (an empty string is `{}`).
fn tx_request<T: serde::de::DeserializeOwned + Default>(request: &str, function: &str) -> IResult<T> {
    if request.trim().is_empty() {
        return Ok(T::default());
    }
    let bad = |detail: String| {
        BaseError::invalid("tx.bad_request", "the request is a JSON object with the fields of the route")
            .with("function", function)
            .with("detail", detail)
    };
    let v: Value = serde_json::from_str(request).map_err(|e| bad(e.to_string()))?;
    if !v.is_object() {
        return Err(bad("not an object".into()));
    }
    serde_json::from_value(v).map_err(|e| bad(e.to_string()))
}

/// Who module code's transactions belong to: the handle's account (the person, or the carrier
/// after `impersonate`) with this module. Outside the open order: no transaction it runs in, no
/// locks its request presented.
fn tx_ctx(c: &ConnRep) -> Ctx {
    let mut ctx = c.ctx.clone();
    ctx.order.module = Some(c.module.clone());
    ctx.order.transaction = None;
    ctx.order.tx_end = false;
    ctx.order.tx_dry = false;
    ctx.order.tx_entered = Default::default();
    ctx.order.expect.clear();
    ctx.order.locks.clear();
    ctx
}

/// `module.read_only` for a handle that may only read.
fn read_only(c: &ConnRep) -> Option<BaseError> {
    (!c.writable).then(|| {
        BaseError::invalid("module.read_only", format!("this handle may only read ({})", c.read_only))
            .with("module", c.module.clone())
            .with("op", c.op.clone())
            .with("reason", c.read_only)
    })
}

/// Run a side request of module code (see [`i3cm_store::context::side_request`]) in a slot of
/// its own (`server.busy` when none comes free in time); the statements of its database
/// transactions end with `until`, the deadline of the module code that started it (`None`: the
/// kernel's own work, an end or a rollback, which is not bound by that deadline).
async fn side<T, F: std::future::Future<Output = IResult<T>>>(store: &Store, until: Option<std::time::Instant>, f: F) -> IResult<T> {
    let _slot = store.side_slot().await?;
    i3cm_store::context::side_request(until, f).await
}

/// Every string in `v` that is an object id.
fn uuids_in(v: &Value, out: &mut BTreeSet<Uuid>) {
    match v {
        Value::String(s) => {
            if let Ok(u) = Uuid::parse_str(s) {
                out.insert(u);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| uuids_in(x, out)),
        Value::Object(m) => m.values().for_each(|x| uuids_in(x, out)),
        _ => {}
    }
}

impl HostState {
    /// `tx.written_in_order` when a side request would touch an object the open order created or
    /// changed: its row stays locked by the order, which waits for the side request.
    async fn refuse_written(&mut self, ids: impl IntoIterator<Item = Uuid>) -> IResult<()> {
        let g = self.order.session.lock().await;
        let Some(sess) = g.as_ref() else { return Ok(()) };
        let written = sess.written();
        if let Some(id) = ids.into_iter().find(|i| written.contains(i)) {
            return Err(BaseError::conflict(
                "tx.written_in_order",
                "the open order wrote this object; the transaction cannot use it before that order ends",
            )
            .with("id", id.to_string()));
        }
        Ok(())
    }

    /// The transaction `id` that `end-transaction`, `rollback-transaction` or `transaction-lock`
    /// acts on: a writable
    /// handle, and not the transaction the open order runs in (its row stays locked by the order).
    async fn tx_of_call(&mut self, c: &ConnRep, id: &str) -> IResult<Uuid> {
        if let Some(e) = read_only(c) {
            return Err(e);
        }
        let t = i3cm_store::transactions::parse_id(id)?;
        if self.order.session.lock().await.as_ref().and_then(|s| s.tx_call()).is_some_and(|(x, _)| x == t) {
            return Err(BaseError::conflict("tx.in_use", "the open order runs inside this transaction").with("transaction", t.to_string()));
        }
        Ok(t)
    }
}

/// `tenant-time` (0.12.0): `{}` answers the zone, now in UTC and the calendar day in the zone;
/// `{"local": "YYYY-MM-DDTHH:MM[:SS]"}` answers the instant of that wall-clock time in the zone
/// (see [`i3cm_core::i18n::Zone::instant_of`] for summer time gaps and overlaps).
fn tenant_time(zone: &i3cm_core::i18n::Zone, now: chrono::DateTime<chrono::Utc>, request: &str) -> IResult<Value> {
    let bad = || {
        BaseError::invalid("time.bad_request", "the request is {} or {\"local\": \"YYYY-MM-DDTHH:MM[:SS]\"}")
            .hint("send {} for now and today in the tenant's zone, or {\"local\": …} for a wall-clock time there")
    };
    let req: Value = if request.trim().is_empty() { json!({}) } else { serde_json::from_str(request).map_err(|_| bad())? };
    let Some(o) = req.as_object() else { return Err(bad()) };
    let utc = |t: chrono::DateTime<chrono::Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    match (o.len(), o.get("local")) {
        (0, _) => Ok(json!({ "zone": zone.label(), "now": utc(now), "today": zone.day_at(now).format("%Y-%m-%d").to_string() })),
        (1, Some(Value::String(l))) => {
            let local = chrono::NaiveDateTime::parse_from_str(l, "%Y-%m-%dT%H:%M:%S")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(l, "%Y-%m-%dT%H:%M"))
                .ok()
                // years 1 to 9999 only: RFC 3339 has no others, and the offset never overflows
                .filter(|t| (1..=9999).contains(&chrono::Datelike::year(t)))
                .ok_or_else(|| {
                    BaseError::invalid("time.bad_local", "local is not a wall-clock time YYYY-MM-DDTHH:MM[:SS]")
                        .with("local", l.clone())
                        .hint("write the time without zone or offset, e.g. 2026-03-29T23:59:59")
                })?;
            Ok(json!({ "utc": utc(zone.instant_of(local)) }))
        }
        _ => Err(bad()),
    }
}

/// The installed modules for module code (`modules`, 0.12.0), as `GET /v1/modules` names them:
/// name, active in the tenant (not in `inactive`), `mandatory`, and `color` (`{"start": n}` when
/// the module declares one, else null). Needs no right.
fn module_list(model: &Model, inactive: &BTreeSet<String>) -> Value {
    Value::Array(
        model
            .catalog
            .modules
            .iter()
            .map(|m| json!({ "name": m.name, "active": !inactive.contains(&m.name), "mandatory": m.listed_mandatory(), "color": m.color }))
            .collect(),
    )
}

impl v06::i3cm::module::host::Host for HostState {}

/// 0.6 components: the same functions as 0.7.
impl v06::i3cm::module::host::HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        HostConnection::me(self, s).await
    }
    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::get(self, s, id).await
    }
    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::query(self, s, t, filter).await
    }
    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::ends(self, s, id, end, offset, limit).await
    }
    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::order(self, s, ops).await
    }
    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call(self, s, op, params).await
    }
    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        HostConnection::impersonate(self, s, carrier).await
    }
    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::rooms(self, s).await
    }
    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::content(self, s, id).await
    }
    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::text(self, s, id, text_type).await
    }
    async fn upload(&mut self, s: Resource<ConnRep>, handle: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::upload(self, s, handle).await
    }
    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::put_upload(self, s, data).await
    }
    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::generator(self, s, request).await
    }
    async fn may(&mut self, s: Resource<ConnRep>, id: String, art: String) -> wasmtime::Result<std::result::Result<bool, String>> {
        self.may_as(s, id, art, i3cm_store::CreateOn::Places, None, false).await
    }
    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::room_children(self, s, room, limit, cursor).await
    }
    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        HostConnection::drop(self, rep).await
    }
}

impl v07::i3cm::module::host::Host for HostState {}

/// 0.7 components: the same functions as 0.8; a worker input names its ticket as `upload`.
impl v07::i3cm::module::host::HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        HostConnection::me(self, s).await
    }
    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::get(self, s, id).await
    }
    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::query(self, s, t, filter).await
    }
    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::ends(self, s, id, end, offset, limit).await
    }
    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::order(self, s, ops).await
    }
    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call(self, s, op, params).await
    }
    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        HostConnection::impersonate(self, s, carrier).await
    }
    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::rooms(self, s).await
    }
    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::content(self, s, id).await
    }
    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::text(self, s, id, text_type).await
    }
    async fn upload(&mut self, s: Resource<ConnRep>, handle: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::upload(self, s, handle).await
    }
    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::put_upload(self, s, data).await
    }
    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::generator(self, s, request).await
    }
    async fn may(&mut self, s: Resource<ConnRep>, id: String, art: String) -> wasmtime::Result<std::result::Result<bool, String>> {
        self.may_as(s, id, art, i3cm_store::CreateOn::Places, None, false).await
    }
    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::room_children(self, s, room, limit, cursor).await
    }
    async fn call_data(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call_data(self, s, op, params).await
    }
    async fn run_worker(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        task: String,
        inputs: Vec<v07::i3cm::module::host::WorkerInput>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let inputs = inputs
            .into_iter()
            .map(|i| WorkerInput { name: i.name, object: i.object, ticket: i.upload, media_type: i.media_type })
            .collect();
        HostConnection::run_worker(self, s, name, task, inputs).await
    }
    async fn aspect_data(
        &mut self,
        s: Resource<ConnRep>,
        aspect: String,
        node: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::aspect_data(self, s, aspect, node).await
    }
    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        HostConnection::drop(self, rep).await
    }
}

impl v08::i3cm::module::host::Host for HostState {}

/// 0.8 components: the same functions as 0.9, without `search`.
impl v08::i3cm::module::host::HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        HostConnection::me(self, s).await
    }
    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::get(self, s, id).await
    }
    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::query(self, s, t, filter).await
    }
    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::ends(self, s, id, end, offset, limit).await
    }
    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::order(self, s, ops).await
    }
    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call(self, s, op, params).await
    }
    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        HostConnection::impersonate(self, s, carrier).await
    }
    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::rooms(self, s).await
    }
    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::content(self, s, id).await
    }
    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::text(self, s, id, text_type).await
    }
    async fn upload(&mut self, s: Resource<ConnRep>, handle: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::upload(self, s, handle).await
    }
    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::put_upload(self, s, data).await
    }
    async fn content_ticket(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::content_ticket(self, s, id).await
    }
    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::generator(self, s, request).await
    }
    async fn may(&mut self, s: Resource<ConnRep>, id: String, art: String) -> wasmtime::Result<std::result::Result<bool, String>> {
        self.may_as(s, id, art, i3cm_store::CreateOn::Places, None, false).await
    }
    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::room_children(self, s, room, limit, cursor).await
    }
    async fn call_data(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call_data(self, s, op, params).await
    }
    async fn run_worker(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        task: String,
        inputs: Vec<v08::i3cm::module::host::WorkerInput>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let inputs = inputs
            .into_iter()
            .map(|i| WorkerInput { name: i.name, object: i.object, ticket: i.ticket, media_type: i.media_type })
            .collect();
        HostConnection::run_worker(self, s, name, task, inputs).await
    }
    async fn aspect_data(
        &mut self,
        s: Resource<ConnRep>,
        aspect: String,
        node: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::aspect_data(self, s, aspect, node).await
    }
    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        HostConnection::drop(self, rep).await
    }
}

impl v09::i3cm::module::host::Host for HostState {}

/// 0.9 components: the same functions as 0.10, without `qr`; `may` with the meaning of 0.9.
impl v09::i3cm::module::host::HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        HostConnection::me(self, s).await
    }
    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::get(self, s, id).await
    }
    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::query(self, s, t, filter).await
    }
    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::ends(self, s, id, end, offset, limit).await
    }
    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::order(self, s, ops).await
    }
    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call(self, s, op, params).await
    }
    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        HostConnection::impersonate(self, s, carrier).await
    }
    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::rooms(self, s).await
    }
    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::content(self, s, id).await
    }
    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::text(self, s, id, text_type).await
    }
    async fn upload(&mut self, s: Resource<ConnRep>, handle: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::upload(self, s, handle).await
    }
    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::put_upload(self, s, data).await
    }
    async fn content_ticket(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::content_ticket(self, s, id).await
    }
    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::generator(self, s, request).await
    }
    async fn may(&mut self, s: Resource<ConnRep>, id: String, art: String) -> wasmtime::Result<std::result::Result<bool, String>> {
        self.may_as(s, id, art, i3cm_store::CreateOn::Places, None, false).await
    }
    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::room_children(self, s, room, limit, cursor).await
    }
    async fn call_data(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call_data(self, s, op, params).await
    }
    async fn run_worker(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        task: String,
        inputs: Vec<v09::i3cm::module::host::WorkerInput>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let inputs = inputs
            .into_iter()
            .map(|i| WorkerInput { name: i.name, object: i.object, ticket: i.ticket, media_type: i.media_type })
            .collect();
        HostConnection::run_worker(self, s, name, task, inputs).await
    }
    async fn aspect_data(
        &mut self,
        s: Resource<ConnRep>,
        aspect: String,
        node: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::aspect_data(self, s, aspect, node).await
    }
    async fn search(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::search(self, s, request).await
    }
    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        HostConnection::drop(self, rep).await
    }
}

impl v10::i3cm::module::host::Host for HostState {}

/// 0.10 components: the same functions as 0.11, without the agent accounts of the module.
impl v10::i3cm::module::host::HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        HostConnection::me(self, s).await
    }
    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::get(self, s, id).await
    }
    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::query(self, s, t, filter).await
    }
    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::ends(self, s, id, end, offset, limit).await
    }
    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::order(self, s, ops).await
    }
    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call(self, s, op, params).await
    }
    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        HostConnection::impersonate(self, s, carrier).await
    }
    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::rooms(self, s).await
    }
    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::content(self, s, id).await
    }
    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::text(self, s, id, text_type).await
    }
    async fn upload(&mut self, s: Resource<ConnRep>, handle: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::upload(self, s, handle).await
    }
    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::put_upload(self, s, data).await
    }
    async fn content_ticket(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::content_ticket(self, s, id).await
    }
    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::generator(self, s, request).await
    }
    async fn may(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        art: String,
        fallback: Option<String>,
    ) -> wasmtime::Result<std::result::Result<bool, String>> {
        HostConnection::may(self, s, id, art, fallback).await
    }
    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::room_children(self, s, room, limit, cursor).await
    }
    async fn call_data(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call_data(self, s, op, params).await
    }
    async fn run_worker(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        task: String,
        inputs: Vec<v10::i3cm::module::host::WorkerInput>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let inputs = inputs
            .into_iter()
            .map(|i| WorkerInput { name: i.name, object: i.object, ticket: i.ticket, media_type: i.media_type })
            .collect();
        HostConnection::run_worker(self, s, name, task, inputs).await
    }
    async fn aspect_data(
        &mut self,
        s: Resource<ConnRep>,
        aspect: String,
        node: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::aspect_data(self, s, aspect, node).await
    }
    async fn search(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::search(self, s, request).await
    }
    async fn qr(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::qr(self, s, request).await
    }
    async fn person_settings(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::person_settings(self, s).await
    }
    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        HostConnection::drop(self, rep).await
    }
}

impl v11::i3cm::module::host::Host for HostState {}

/// 0.11 components: the same functions as 0.12, without `modules` and `tenant-time`.
impl v11::i3cm::module::host::HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        HostConnection::me(self, s).await
    }
    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::get(self, s, id).await
    }
    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::query(self, s, t, filter).await
    }
    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::ends(self, s, id, end, offset, limit).await
    }
    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::order(self, s, ops).await
    }
    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call(self, s, op, params).await
    }
    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        HostConnection::impersonate(self, s, carrier).await
    }
    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::rooms(self, s).await
    }
    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::content(self, s, id).await
    }
    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::text(self, s, id, text_type).await
    }
    async fn upload(&mut self, s: Resource<ConnRep>, handle: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::upload(self, s, handle).await
    }
    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::put_upload(self, s, data).await
    }
    async fn content_ticket(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::content_ticket(self, s, id).await
    }
    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::generator(self, s, request).await
    }
    async fn may(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        art: String,
        fallback: Option<String>,
    ) -> wasmtime::Result<std::result::Result<bool, String>> {
        HostConnection::may(self, s, id, art, fallback).await
    }
    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::room_children(self, s, room, limit, cursor).await
    }
    async fn call_data(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call_data(self, s, op, params).await
    }
    async fn run_worker(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        task: String,
        inputs: Vec<v11::i3cm::module::host::WorkerInput>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let inputs = inputs
            .into_iter()
            .map(|i| WorkerInput { name: i.name, object: i.object, ticket: i.ticket, media_type: i.media_type })
            .collect();
        HostConnection::run_worker(self, s, name, task, inputs).await
    }
    async fn aspect_data(
        &mut self,
        s: Resource<ConnRep>,
        aspect: String,
        node: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::aspect_data(self, s, aspect, node).await
    }
    async fn search(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::search(self, s, request).await
    }
    async fn qr(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::qr(self, s, request).await
    }
    async fn person_settings(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::person_settings(self, s).await
    }
    async fn create_agent_account(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        room: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::create_agent_account(self, s, name, room).await
    }
    async fn issue_redeem_code(
        &mut self,
        s: Resource<ConnRep>,
        account: String,
        ttl_minutes: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::issue_redeem_code(self, s, account, ttl_minutes).await
    }
    async fn deactivate_account(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<(), String>> {
        HostConnection::deactivate_account(self, s, account).await
    }
    async fn activate_account(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<(), String>> {
        HostConnection::activate_account(self, s, account).await
    }
    async fn revoke_tokens(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<u32, String>> {
        HostConnection::revoke_tokens(self, s, account).await
    }
    async fn account_info(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::account_info(self, s, account).await
    }
    async fn sponsor_of(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<Option<String>, String>> {
        HostConnection::sponsor_of(self, s, account).await
    }
    async fn set_sponsor(
        &mut self,
        s: Resource<ConnRep>,
        account: String,
        sponsor: String,
    ) -> wasmtime::Result<std::result::Result<(), String>> {
        HostConnection::set_sponsor(self, s, account, sponsor).await
    }
    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        HostConnection::drop(self, rep).await
    }
}

impl v12::i3cm::module::host::Host for HostState {}

/// 0.12 components: the same functions as 0.13, without the transactions and `fail`.
impl v12::i3cm::module::host::HostConnection for HostState {
    async fn me(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<String> {
        HostConnection::me(self, s).await
    }
    async fn get(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::get(self, s, id).await
    }
    async fn query(&mut self, s: Resource<ConnRep>, t: String, filter: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::query(self, s, t, filter).await
    }
    async fn ends(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        end: String,
        offset: u32,
        limit: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::ends(self, s, id, end, offset, limit).await
    }
    async fn order(&mut self, s: Resource<ConnRep>, ops: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::order(self, s, ops).await
    }
    async fn call(&mut self, s: Resource<ConnRep>, op: String, params: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call(self, s, op, params).await
    }
    async fn impersonate(
        &mut self,
        s: Resource<ConnRep>,
        carrier: String,
    ) -> wasmtime::Result<std::result::Result<Resource<ConnRep>, String>> {
        HostConnection::impersonate(self, s, carrier).await
    }
    async fn rooms(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::rooms(self, s).await
    }
    async fn content(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::content(self, s, id).await
    }
    async fn text(&mut self, s: Resource<ConnRep>, id: String, text_type: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::text(self, s, id, text_type).await
    }
    async fn upload(&mut self, s: Resource<ConnRep>, handle: String) -> wasmtime::Result<std::result::Result<Vec<u8>, String>> {
        HostConnection::upload(self, s, handle).await
    }
    async fn put_upload(&mut self, s: Resource<ConnRep>, data: Vec<u8>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::put_upload(self, s, data).await
    }
    async fn content_ticket(&mut self, s: Resource<ConnRep>, id: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::content_ticket(self, s, id).await
    }
    async fn generator(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::generator(self, s, request).await
    }
    async fn may(
        &mut self,
        s: Resource<ConnRep>,
        id: String,
        art: String,
        fallback: Option<String>,
    ) -> wasmtime::Result<std::result::Result<bool, String>> {
        HostConnection::may(self, s, id, art, fallback).await
    }
    async fn room_children(
        &mut self,
        s: Resource<ConnRep>,
        room: String,
        limit: u32,
        cursor: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::room_children(self, s, room, limit, cursor).await
    }
    async fn call_data(
        &mut self,
        s: Resource<ConnRep>,
        op: String,
        params: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::call_data(self, s, op, params).await
    }
    async fn run_worker(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        task: String,
        inputs: Vec<v12::i3cm::module::host::WorkerInput>,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        let inputs = inputs
            .into_iter()
            .map(|i| WorkerInput { name: i.name, object: i.object, ticket: i.ticket, media_type: i.media_type })
            .collect();
        HostConnection::run_worker(self, s, name, task, inputs).await
    }
    async fn aspect_data(
        &mut self,
        s: Resource<ConnRep>,
        aspect: String,
        node: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::aspect_data(self, s, aspect, node).await
    }
    async fn search(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::search(self, s, request).await
    }
    async fn qr(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::qr(self, s, request).await
    }
    async fn person_settings(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::person_settings(self, s).await
    }
    async fn create_agent_account(
        &mut self,
        s: Resource<ConnRep>,
        name: String,
        room: String,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::create_agent_account(self, s, name, room).await
    }
    async fn issue_redeem_code(
        &mut self,
        s: Resource<ConnRep>,
        account: String,
        ttl_minutes: u32,
    ) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::issue_redeem_code(self, s, account, ttl_minutes).await
    }
    async fn deactivate_account(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<(), String>> {
        HostConnection::deactivate_account(self, s, account).await
    }
    async fn activate_account(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<(), String>> {
        HostConnection::activate_account(self, s, account).await
    }
    async fn revoke_tokens(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<u32, String>> {
        HostConnection::revoke_tokens(self, s, account).await
    }
    async fn account_info(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::account_info(self, s, account).await
    }
    async fn sponsor_of(&mut self, s: Resource<ConnRep>, account: String) -> wasmtime::Result<std::result::Result<Option<String>, String>> {
        HostConnection::sponsor_of(self, s, account).await
    }
    async fn set_sponsor(
        &mut self,
        s: Resource<ConnRep>,
        account: String,
        sponsor: String,
    ) -> wasmtime::Result<std::result::Result<(), String>> {
        HostConnection::set_sponsor(self, s, account, sponsor).await
    }
    async fn modules(&mut self, s: Resource<ConnRep>) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::modules(self, s).await
    }
    async fn tenant_time(&mut self, s: Resource<ConnRep>, request: String) -> wasmtime::Result<std::result::Result<String, String>> {
        HostConnection::tenant_time(self, s, request).await
    }
    async fn drop(&mut self, rep: Resource<ConnRep>) -> wasmtime::Result<()> {
        HostConnection::drop(self, rep).await
    }
}

#[cfg(test)]
mod module_error_tests {
    use super::module_error;

    /// A kernel error that module code passes on keeps the kernel's status: a write into a
    /// protected room stays 403, also when an operation of a module made it.
    #[test]
    fn a_protected_room_stays_forbidden_through_module_code() {
        let e =
            module_error(r#"{"error_id":"room.protected","description":"the room is protected against writing","params":{"art":"write"}}"#);
        assert_eq!((e.error_id.as_str(), e.kind), ("room.protected", i3cm_core::ErrorKind::Forbidden));
        // a status the module asks for does not change it
        let e = module_error(r#"{"error_id":"room.protected","description":"x","status":409}"#);
        assert_eq!(e.kind, i3cm_core::ErrorKind::Forbidden);
    }
}

#[cfg(test)]
mod call_log_tests {
    use super::{CALL_LOG_MS, id_shaped, parse_call_log_ms};

    /// Only an id reaches the log: nothing a module could hide data or a line break in.
    #[test]
    fn only_id_shaped_errors_are_logged() {
        assert_eq!(id_shaped("example.forbidden_title"), "example.forbidden_title");
        assert_eq!(id_shaped("acme:Bad-Thing_2"), "acme:Bad-Thing_2");
        for bad in ["", "a b", "x\nINFO forged", "x=\"y\"", &"a".repeat(101)] {
            assert_eq!(id_shaped(bad), "invalid_id", "{bad}");
        }
    }

    /// Unset or empty: the default; a whole number (0 included): that; anything else stops the
    /// start with `config.bad_value` naming the setting.
    #[test]
    fn the_call_log_threshold_is_read_strictly() {
        assert_eq!(parse_call_log_ms(None).unwrap(), CALL_LOG_MS);
        assert_eq!(parse_call_log_ms(Some("")).unwrap(), CALL_LOG_MS);
        assert_eq!(parse_call_log_ms(Some(" 250 ")).unwrap(), 250);
        assert_eq!(parse_call_log_ms(Some("0")).unwrap(), 0);
        for bad in ["-1", "1.5", "1s", "many"] {
            let e = parse_call_log_ms(Some(bad)).unwrap_err();
            assert_eq!(e.error_id, "config.bad_value", "{bad}");
            assert!(e.description.contains("I3CM_MODULE_CALL_LOG_MS"), "{bad}");
        }
    }
}

#[cfg(test)]
mod settings_hook_tests {
    use super::{filter_hook_sees, hook_sees, without_foreign_settings};
    use i3cm_core::catalog::{Catalog, Model};
    use serde_json::json;

    fn ty(name: &str, extends: Option<&str>, is_abstract: bool) -> serde_json::Value {
        let (ns, local) = name.split_once(':').unwrap();
        json!({"name": name, "ns": ns, "local": local, "abstract": is_abstract, "extends": extends, "attributes": [],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
    }

    /// Module `a` with a note and settings, module `b` with settings.
    fn model() -> Model {
        let modules: Vec<serde_json::Value> =
            ["base", "a", "b"].iter().map(|n| json!({"name": n, "requires": [], "rooms": [], "profiles": [], "i18n": {}})).collect();
        let types = vec![
            ty("base:PersonSettings", None, true),
            ty("a:Note", None, false),
            ty("a:Settings", Some("base:PersonSettings"), false),
            ty("b:Settings", Some("base:PersonSettings"), false),
        ];
        let c: Catalog =
            serde_json::from_value(json!({"format": 1, "modules": modules, "types": types, "references": [], "textTypes": []})).unwrap();
        Model::new(c).unwrap()
    }

    fn v(ts: &[&str]) -> Vec<String> {
        ts.iter().map(|t| t.to_string()).collect()
    }

    /// Hooks leave out the settings of other modules, and only them: a note that carries the
    /// settings of `b` keeps the hooks of `a` on notes.
    #[test]
    fn hooks_skip_only_the_settings_of_other_modules() {
        let m = model();
        let both = v(&["a:Note", "b:Settings"]);
        assert!(hook_sees(&m, &both, "a", "a:Note"));
        assert!(!hook_sees(&m, &both, "a", "base:PersonSettings"));
        assert!(hook_sees(&m, &both, "b", "base:PersonSettings"));
        assert!(hook_sees(&m, &v(&["a:Settings"]), "a", "base:PersonSettings"));
        assert!(!hook_sees(&m, &v(&["b:Settings"]), "a", "b:Settings"));
    }

    /// A filter hook decides on what the object was for a `leave`: deleted settings of `b`
    /// (no types now, theirs before) reach no filter hook of `a`; a note that lost its note type
    /// still leaves a filter on notes.
    #[test]
    fn filter_hooks_decide_on_the_types_before_the_change() {
        let m = model();
        assert!(!filter_hook_sees(&m, &v(&["b:Settings"]), "a", "base:PersonSettings"));
        assert!(filter_hook_sees(&m, &v(&["b:Settings"]), "b", "base:PersonSettings"));
        assert!(!filter_hook_sees(&m, &v(&["a:Note"]), "a", "b:Settings"), "a filter over another module's settings");
        assert!(filter_hook_sees(&m, &v(&["b:Settings", "a:Note"]), "a", "a:Note"));
        // nothing known (a delete in a long transaction): as before
        assert!(filter_hook_sees(&m, &[], "a", "a:Note"));
        // the state before a delete leaves out the settings of other modules
        let old = json!({"types": [{"type": "a:Note"}, {"type": "b:Settings"}],
            "parts": [{"type": "a:Note", "attributes": {"title": "t"}}, {"type": "b:Settings", "attributes": {"flag": true}}]});
        let seen = without_foreign_settings(&m, &old, "a");
        assert_eq!(seen["parts"], json!([{"type": "a:Note", "attributes": {"title": "t"}}]));
        assert_eq!(seen["types"], json!([{"type": "a:Note"}]));
        assert_eq!(without_foreign_settings(&m, &old, "b"), old);
    }
}

#[cfg(test)]
mod folder_hook_tests {
    use super::{hooks_for, hooks_for_link};
    use i3cm_core::catalog::{Catalog, Model};
    use serde_json::json;
    use std::collections::BTreeSet;

    fn ty(name: &str, extends: Option<&str>, is_abstract: bool, attrs: serde_json::Value) -> serde_json::Value {
        let (ns, local) = name.split_once(':').unwrap();
        json!({"name": name, "ns": ns, "local": local, "abstract": is_abstract, "extends": extends, "attributes": attrs,
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
    }

    /// `base:Structure` with its name, `base:Folder` with `parent`, and a module folder type
    /// `fx:Binder` with an update hook and a link hook on the inherited end `parent`.
    fn model() -> Model {
        let name = json!([{"name": "name", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": false}]);
        let types = vec![
            ty("base:Structure", None, true, name),
            ty("base:Folder", Some("base:Structure"), false, json!([])),
            ty("fx:Binder", Some("base:Folder"), false, json!([])),
        ];
        let refs = vec![json!({"name": "base:Folder.parent", "holder": {"type": "base:Folder", "end": "parent", "min": 0, "max": 1},
            "target": {"type": "base:Folder", "end": "children", "min": 0, "max": null}, "partOf": true, "ordered": false})];
        let modules = vec![
            json!({"name": "base", "requires": [], "rooms": [], "profiles": [], "i18n": {}}),
            json!({"name": "fx", "requires": ["base"], "rooms": [], "profiles": [], "i18n": {},
                "operations": [{"name": "onUpdate"}, {"name": "onLink"}],
                "hooks": [{"type": "fx:Binder", "on": "update", "phase": "before", "op": "onUpdate"},
                          {"type": "fx:Binder", "on": "link", "end": "parent", "phase": "before", "op": "onLink"}]}),
        ];
        let c: Catalog =
            serde_json::from_value(json!({"format": 1, "modules": modules, "types": types, "references": refs, "textTypes": []})).unwrap();
        Model::new(c).unwrap()
    }

    /// A module folder type is the object's type: its update hook fires for any update of the
    /// object, a change of `base:Structure.name` included (the hook sees the object's types, not
    /// the part written), and its link hook on the inherited end `parent` fires for a link of
    /// `base:Folder.parent`.
    #[test]
    fn hooks_of_a_folder_type_fire_for_inherited_parts_and_ends() {
        let m = model();
        let none = BTreeSet::new();
        let types: Vec<String> = ["fx:Binder", "base:Folder", "base:Structure"].iter().map(|t| t.to_string()).collect();
        let upd = hooks_for(&m, &none, "update", "before", &types, None);
        assert_eq!(upd.iter().map(|(_, h)| h.op.as_str()).collect::<Vec<_>>(), vec!["onUpdate"]);
        let link = hooks_for_link(&m, &none, "link", "before", &types, "parent", "base:Folder.parent");
        assert_eq!(link.iter().map(|(_, h)| h.op.as_str()).collect::<Vec<_>>(), vec!["onLink"]);
        // a plain folder has no hook of the folder type
        let plain: Vec<String> = ["base:Folder", "base:Structure"].iter().map(|t| t.to_string()).collect();
        assert!(hooks_for(&m, &none, "update", "before", &plain, None).is_empty());
        assert!(hooks_for_link(&m, &none, "link", "before", &plain, "parent", "base:Folder.parent").is_empty());
    }
}

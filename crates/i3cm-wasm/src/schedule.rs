//! Scheduler: runs the generators of all tenants. The `schedules` of modules are module
//! generators (reconciled on every pass). Every due occurrence is a row; claiming it
//! (`FOR UPDATE SKIP LOCKED`), running the operation or cloning the templates, and marking it
//! done happen in one order in the generator's identity, so an occurrence runs exactly once even
//! with several main containers at one database. Each run uses the identity's current rights.

use crate::Runtime;
use i3cm_core::{BaseError, Result};
use i3cm_store::generators::{Generator, Origin};
use i3cm_store::order::Order;
use i3cm_store::session::Audit;
use serde_json::{Value, json};

/// Runs taken per pass (the rest follows on the next pass).
const RUNS_PER_PASS: i64 = 200;

impl Runtime {
    /// One scheduler pass: reconcile module schedules, create the due runs, then execute every
    /// open one this container can claim. Returns the number of runs executed here.
    pub async fn tick(&self, worker: &str) -> Result<usize> {
        let store = self.store();
        for tenant in store.tenant_ids().await? {
            // a tenant still syncing keeps its module schedules as they are until it is open; once
            // the background pass of this process is over, a tenant still closed is queued behind
            // the requested ones (after a failed sync, at most every five minutes)
            if store.tenant_synced(tenant).await? {
                store.reconcile_module_generators(tenant).await?;
                // held modules are tried again (at most every five minutes)
                store.nudge_held(tenant);
            } else {
                store.nudge_sync(tenant);
            }
        }
        store.plan_generator_runs(chrono::Utc::now()).await?;
        let mut ran = 0;
        for (g, due) in store.open_generator_runs(RUNS_PER_PASS).await? {
            if self.run_generator(&g, due, worker).await {
                ran += 1;
            }
        }
        Ok(ran)
    }

    /// Execute one occurrence; true if it ran successfully here.
    async fn run_generator(
        &self,
        g: &Generator,
        due: chrono::DateTime<chrono::Utc>,
        worker: &str,
    ) -> bool {
        let store = self.store();
        // a tenant still syncing, or a module waiting for its lifecycle hooks: skipped like a run
        // claimed elsewhere, without a failure counted and without resting; a later pass runs it
        match held(store, g).await {
            Ok(Gate::Run) => {}
            Ok(Gate::Wait) => return false,
            // a module not installed (its package left out at start) or not active in the
            // tenant: the occurrence is closed as skipped, not counted; later ones run once the
            // module is back (closed, so that skipped occurrences do not pile up)
            Ok(Gate::Skip(e)) => {
                if let Err(e2) = store
                    .note_generator_passed(g, due, worker, "skipped", &e)
                    .await
                {
                    tracing::warn!(error = %e2.description, "noting a skipped generator run failed");
                }
                return false;
            }
            Err(e) => {
                tracing::warn!(error = %e.description, "generator sync check failed");
                return false;
            }
        }
        // an identity that can no longer act: user generators rest silently, others with a notice
        match store.identity_active(g.tenant, g.identity).await {
            Ok(true) => {}
            Ok(false) => {
                let e = BaseError::invalid(
                    "generator.identity_inactive",
                    "the account this generator runs as is deactivated or deleted",
                )
                .with("identity", g.identity.to_string())
                .hint("reactivate the account, or delete the generator");
                let notify = g.origin != Origin::User;
                if let Err(e2) = store
                    .note_generator_failure(g, due, worker, &e, notify, true)
                    .await
                {
                    tracing::warn!(error = %e2.description, "noting a generator failure failed");
                }
                return false;
            }
            Err(e) => {
                tracing::warn!(error = %e.description, "generator identity check failed");
                return false;
            }
        }
        // a conflict between parallel orders is retried once at once, like the client libraries do
        let mut res = self.run_generator_order(g, due, worker).await;
        if matches!(&res, Err(e) if e.error_id == "order.retry") {
            res = self.run_generator_order(g, due, worker).await;
        }
        match res {
            Ok(None) => false,
            Ok(Some(created)) => {
                if let Err(e) = store.note_generator_success(g, due, created).await {
                    tracing::warn!(error = %e.description, "noting a generator run failed");
                }
                true
            }
            Err(e)
                if e.error_id == "generator.identity_inactive"
                    || e.error_id == "auth.account_inactive" =>
            {
                // deactivated between the check above and the claim
                if let Err(e2) = store
                    .note_generator_failure(g, due, worker, &e, g.origin != Origin::User, true)
                    .await
                {
                    tracing::warn!(error = %e2.description, "noting a generator failure failed");
                }
                false
            }
            // held between the check above and the run (a hook of a module waiting for its
            // lifecycle hooks, say): skipped as above
            Err(e) if e.error_id == "module.upgrade_pending" || e.error_id == "tenant.syncing" => {
                false
            }
            Err(e) if e.error_id == "module.inactive" || e.error_id == "module.not_installed" => {
                if let Err(e2) = store
                    .note_generator_passed(g, due, worker, "skipped", &e)
                    .await
                {
                    tracing::warn!(error = %e2.description, "noting a skipped generator run failed");
                }
                false
            }
            // a passing conflict (a lock on one object, a newer version, a busy tenant): logged,
            // not counted toward rest; the next occurrence tries again
            Err(e) if PASSING.contains(&e.error_id.as_str()) => {
                if let Err(e2) = store
                    .note_generator_passed(g, due, worker, "conflict", &e)
                    .await
                {
                    tracing::warn!(error = %e2.description, "noting a generator conflict failed");
                }
                false
            }
            Err(e) => {
                tracing::warn!(generator = %g.id, error = %e.description, "generator run failed");
                // a few attempts; if the database stays away, the run is retried on a later pass
                for _ in 0..3 {
                    if store
                        .note_generator_failure(g, due, worker, &e, true, false)
                        .await
                        .is_ok()
                    {
                        break;
                    }
                }
                false
            }
        }
    }

    /// The order of one run: claim, then operation or clones. `Ok(None)`: claimed elsewhere.
    async fn run_generator_order(
        &self,
        g: &Generator,
        due: chrono::DateTime<chrono::Utc>,
        worker: &str,
    ) -> Result<Option<Value>> {
        let store = self.store();
        let mut ctx = store.ctx(g.tenant, g.identity).await?;
        let op = g
            .target
            .get("op")
            .and_then(Value::as_str)
            .map(str::to_string);
        // a module's operation run by the generator is module code
        ctx.order.as_module = op.is_some();
        let (module, function) = match &op {
            Some(op) => {
                let (m, f) = op.split_once(':').unwrap_or((op.as_str(), ""));
                (Some(m.to_string()), Some(f.to_string()))
            }
            None => (g.module.clone(), Some("clone".to_string())),
        };
        let audit = Audit {
            module,
            function,
            tool: Some("generator".into()),
        };
        let session = store.begin(&ctx, &audit).await?;
        let run = match store
            .claim_generator_run(session.client(), g, due, worker)
            .await
        {
            Ok(Some(n)) => n,
            Ok(None) => {
                session.abort().await;
                return Ok(None);
            }
            Err(e) => {
                session.abort().await;
                return Err(e);
            }
        };
        // the identity is checked again inside this order: no gap to a deactivation
        match store
            .identity_active_on(session.client(), g.tenant, g.identity)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                session.abort().await;
                return Err(BaseError::invalid(
                    "generator.identity_inactive",
                    "the account this generator runs as is deactivated or deleted",
                )
                .with("identity", g.identity.to_string())
                .hint("reactivate the account, or delete the generator"));
            }
            Err(e) => {
                session.abort().await;
                return Err(e);
            }
        }
        // the templates as they are when the occurrence is claimed, in the same order
        let clone_ops = match op {
            Some(_) => None,
            None => match store.clone_ops(session.client(), &ctx, g, due, run).await {
                Ok(o) => Some(o),
                Err(e) => {
                    session.abort().await;
                    return Err(e);
                }
            },
        };
        match (op, clone_ops) {
            (Some(op), _) => {
                let (m, f) = op.split_once(':').unwrap_or((op.as_str(), ""));
                let mut params = g.target.get("params").cloned().unwrap_or(json!({}));
                if let Some(o) = params.as_object_mut() {
                    o.insert("scheduled".into(), json!(due.to_rfc3339()));
                }
                let out = self.run_in(session, &ctx, m, f, &params).await?;
                Ok(Some(json!({"result": out})))
            }
            (None, Some(ops)) => {
                let order = Order {
                    ops,
                    ..Default::default()
                };
                let res = self.execute_in(session, &mut ctx, &order).await?;
                Ok(Some(json!(res.created)))
            }
            (None, None) => Err(BaseError::internal("generator without target")),
        }
    }
}

/// Errors of a generator run that pass by themselves: they do not count toward rest.
const PASSING: &[&str] = &[
    "lock.held",
    "lock.expired",
    "version.changed",
    "order.retry",
    "tenant.busy",
];

/// Whether an occurrence runs now.
enum Gate {
    Run,
    /// the tenant is still syncing or the module waits for its lifecycle hooks: left open, a
    /// later pass runs it (briefly)
    Wait,
    /// the module is not installed or not active in the tenant: closed as skipped
    Skip(BaseError),
}

/// Whether a generator's tenant or the module of its operation can run.
async fn held(store: &i3cm_store::Store, g: &Generator) -> Result<Gate> {
    let module = match g.target.get("op").and_then(Value::as_str) {
        Some(op) => Some(op.split_once(':').map(|(m, _)| m).unwrap_or(op).to_string()),
        None => g.module.clone(),
    };
    match module {
        Some(m) => {
            // a tenant still syncing first: what is installed and active is not settled yet
            if !store.tenant_synced(g.tenant).await? {
                return Ok(Gate::Wait);
            }
            // then a missing or inactive module (before the hook check, which a module never
            // activated would never pass: it would stay open for good)
            if !store.model.catalog.modules.iter().any(|x| x.name == m) {
                return Ok(Gate::Skip(
                    BaseError::not_found("module.not_installed", "module is not installed")
                        .with("module", m),
                ));
            }
            if !store.module_active(g.tenant, &m).await? {
                return Ok(Gate::Skip(
                    BaseError::not_found("module.inactive", "module is not active in the tenant")
                        .with("module", m),
                ));
            }
            Ok(if store.module_held(g.tenant, &m).await? {
                Gate::Wait
            } else {
                Gate::Run
            })
        }
        None => Ok(if store.tenant_synced(g.tenant).await? {
            Gate::Run
        } else {
            Gate::Wait
        }),
    }
}

impl Runtime {
    /// Run a module's schedule once now (`POST /v1/modules/{m}/schedules/{op}/run`): for the
    /// tenant administrator, in development tenants only. It runs as the scheduler would, as the
    /// module's carrier, with no parameters but the time; the audit names who asked.
    pub async fn run_schedule_now(
        &self,
        caller: &i3cm_store::context::Ctx,
        module: &str,
        op: &str,
    ) -> Result<Value> {
        if !caller.subject.guardian {
            return Err(
                BaseError::not_found("rights.denied", "not allowed or not found")
                    .with("art", "grant"),
            );
        }
        if !caller.development {
            return Err(BaseError::invalid(
                "module.development_only",
                "running a schedule on demand is only possible in a development tenant",
            )
            .with("module", module));
        }
        if caller.inactive.contains(module) {
            return Err(BaseError::not_found(
                "module.inactive",
                "module is not active in the tenant",
            )
            .with("module", module));
        }
        let store = self.store();
        let m = store
            .model
            .catalog
            .modules
            .iter()
            .find(|x| x.name == module)
            .ok_or_else(|| {
                BaseError::not_found("module.not_installed", "module is not installed")
                    .with("module", module)
            })?;
        if !m.schedules.iter().any(|s| s.op == op) {
            return Err(BaseError::not_found(
                "module.unknown_schedule",
                "the module declares no schedule for this operation",
            )
            .with("module", module)
            .with("op", op));
        }
        let carrier = m.carriers.first().ok_or_else(|| {
            BaseError::invalid(
                "module.no_carrier",
                "a schedule runs as a carrier of its module, and the module has none",
            )
            .with("module", module)
        })?;
        let identity = store
            .module_carrier(caller.tenant, module, &carrier.name)
            .await?;
        let mut ctx = store.ctx(caller.tenant, identity).await?;
        ctx.order.as_module = true;
        let audit = Audit {
            module: Some(module.into()),
            function: Some(op.into()),
            tool: Some(format!("schedule run by {}", caller.me())),
        };
        let mut session = store.begin(&ctx, &audit).await?;
        // as the scheduler: the carrier must still be active, checked inside this order
        match store
            .identity_active_on(session.client(), caller.tenant, identity)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                session.abort().await;
                return Err(BaseError::invalid(
                    "generator.identity_inactive",
                    "the account this generator runs as is deactivated or deleted",
                )
                .with("identity", identity.to_string())
                .hint("reactivate the account, or delete the generator"));
            }
            Err(e) => {
                session.abort().await;
                return Err(e);
            }
        }
        // the schedule's generator row is held for the run: a scheduler pass claiming an occurrence
        // (or a second request) waits or is refused instead of running it twice at once
        let name = format!("schedule:{op}");
        let held = session
            .client()
            .query_opt("SELECT 1 FROM generator WHERE tenant_id=$1 AND origin='module' AND module=$2 AND name=$3 FOR UPDATE SKIP LOCKED", &[&caller.tenant, &module, &name])
            .await;
        let exists = session.client().query_opt("SELECT 1 FROM generator WHERE tenant_id=$1 AND origin='module' AND module=$2 AND name=$3", &[&caller.tenant, &module, &name]).await;
        match (held, exists) {
            (Ok(None), Ok(Some(_))) => {
                session.abort().await;
                return Err(BaseError::conflict(
                    "module.schedule_running",
                    "the schedule is running right now",
                )
                .with("module", module)
                .with("op", op));
            }
            (Err(e), _) | (_, Err(e)) => {
                session.abort().await;
                return Err(BaseError::internal(e.to_string()));
            }
            _ => {}
        }
        // who asked, as a line of the audit trail (the account, not only a text)
        if let Err(e) = session
            .audit(
                caller,
                0,
                Some(module),
                Some(op),
                "schedule_run",
                Some(&identity.to_string()),
            )
            .await
        {
            session.abort().await;
            return Err(e);
        }
        let params = json!({ "scheduled": chrono::Utc::now().to_rfc3339(), "onDemand": true });
        let out = self.run_in(session, &ctx, module, op, &params).await?;
        Ok(json!({ "result": out, "identity": identity }))
    }
}

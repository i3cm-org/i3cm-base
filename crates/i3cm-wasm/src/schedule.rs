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
use serde_json::{json, Value};

/// Runs taken per pass (the rest follows on the next pass).
const RUNS_PER_PASS: i64 = 200;

impl Runtime {
    /// One scheduler pass: reconcile module schedules, create the due runs, then execute every
    /// open one this container can claim. Returns the number of runs executed here.
    pub async fn tick(&self, worker: &str) -> Result<usize> {
        let store = self.store();
        for tenant in store.tenant_ids().await? {
            store.reconcile_module_generators(tenant).await?;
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
    async fn run_generator(&self, g: &Generator, due: chrono::DateTime<chrono::Utc>, worker: &str) -> bool {
        let store = self.store();
        // an identity that can no longer act: user generators rest silently, others with a notice
        match store.identity_active(g.tenant, g.identity).await {
            Ok(true) => {}
            Ok(false) => {
                let e = BaseError::invalid("generator.identity_inactive", "the account this generator runs as is deactivated or deleted")
                    .with("identity", g.identity.to_string())
                    .hint("reactivate the account, or delete the generator");
                let notify = g.origin != Origin::User;
                if let Err(e2) = store.note_generator_failure(g, due, worker, &e, notify, true).await {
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
            Err(e) if e.error_id == "generator.identity_inactive" || e.error_id == "auth.account_inactive" => {
                // deactivated between the check above and the claim
                if let Err(e2) = store.note_generator_failure(g, due, worker, &e, g.origin != Origin::User, true).await {
                    tracing::warn!(error = %e2.description, "noting a generator failure failed");
                }
                false
            }
            Err(e) => {
                tracing::warn!(generator = %g.id, error = %e.description, "generator run failed");
                // a few attempts; if the database stays away, the run is retried on a later pass
                for _ in 0..3 {
                    if store.note_generator_failure(g, due, worker, &e, true, false).await.is_ok() {
                        break;
                    }
                }
                false
            }
        }
    }

    /// The order of one run: claim, then operation or clones. `Ok(None)`: claimed elsewhere.
    async fn run_generator_order(&self, g: &Generator, due: chrono::DateTime<chrono::Utc>, worker: &str) -> Result<Option<Value>> {
        let store = self.store();
        let mut ctx = store.ctx(g.tenant, g.identity).await?;
        let op = g.target.get("op").and_then(Value::as_str).map(str::to_string);
        let (module, function) = match &op {
            Some(op) => {
                let (m, f) = op.split_once(':').unwrap_or((op.as_str(), ""));
                (Some(m.to_string()), Some(f.to_string()))
            }
            None => (g.module.clone(), Some("clone".to_string())),
        };
        let audit = Audit { module, function, tool: Some("generator".into()) };
        let session = store.begin(&ctx, &audit).await?;
        let run = match store.claim_generator_run(session.client(), g, due, worker).await {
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
        match store.identity_active_on(session.client(), g.tenant, g.identity).await {
            Ok(true) => {}
            Ok(false) => {
                session.abort().await;
                return Err(BaseError::invalid("generator.identity_inactive", "the account this generator runs as is deactivated or deleted")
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
                let order = Order { ops, ..Default::default() };
                let res = self.execute_in(session, &mut ctx, &order).await?;
                Ok(Some(json!(res.created)))
            }
            (None, None) => Err(BaseError::internal("generator without target")),
        }
    }
}

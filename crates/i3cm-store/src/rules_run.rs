//! The rules run of a module in a tenant: once its placement rules or assurances changed (on
//! activation, after an update), the kernel applies them to the existing stock before the module
//! takes part in orders again.
//!
//! The run goes in batches of [`BATCH`] objects, each its own order as the module's first carrier
//! (`function` `rules` in the history): first it takes back placements of rules the module no
//! longer has, or that no longer hold, then it applies every rule to the objects of the rule's
//! type, then it checks the assurances. Until it ends, the module's operations and writers of its
//! types answer `module.upgrade_pending`. A failed batch or a broken assurance holds the module
//! (`module.assurance_failed` for an assurance); the next sync runs the rules again.
//!
//! The rules hash a tenant follows is recorded in `module_version.rules_hash` for now; it moves to
//! the module's object (`base:Module.rulesHash`) once modules are objects (see [`record_hash`]).

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::RulesMode;
use crate::session::Audit;
use i3cm_core::{BaseError, Result};
use std::collections::BTreeSet;
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Objects per order of a rules run.
pub const BATCH: i64 = 1000;

/// Record the rules hash a tenant follows for a module. The single place that writes it: when
/// modules become objects, this moves to `base:Module.rulesHash`.
pub(crate) async fn record_hash<C: GenericClient>(
    c: &C,
    tenant: Uuid,
    module: &str,
    hash: &str,
) -> Result<()> {
    c.execute(
        "UPDATE module_version SET rules_hash=$3 WHERE tenant_id=$1 AND name=$2",
        &[&tenant, &module, &hash],
    )
    .await
    .map_err(db)?;
    Ok(())
}

/// The rules hash a tenant recorded for a module (`None`: none recorded). Read with
/// [`record_hash`].
pub(crate) async fn recorded_hash<C: GenericClient>(
    c: &C,
    tenant: Uuid,
    module: &str,
) -> Result<Option<Option<String>>> {
    Ok(c.query_opt(
        "SELECT rules_hash FROM module_version WHERE tenant_id=$1 AND name=$2",
        &[&tenant, &module],
    )
    .await
    .map_err(db)?
    .map(|r| r.get(0)))
}

impl Store {
    /// Whether a module's placement rules wait for their run in a tenant (active there, rules
    /// recorded for another hash).
    pub async fn rules_pending_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        module: &str,
    ) -> Result<bool> {
        let Some(m) = self.model.catalog.modules.iter().find(|m| m.name == module) else {
            return Ok(false);
        };
        if m.placements.is_empty() && m.assurances.is_empty() {
            return Ok(false);
        }
        match recorded_hash(c, tenant, module).await? {
            Some(h) => Ok(!crate::order::recorded_is_current(m, h.as_deref())),
            // nothing recorded: the module's activation or first sync runs the rules
            None => Ok(false),
        }
    }

    /// The modules active in a tenant whose rules wait for their run.
    pub async fn pending_rules(&self, tenant: Uuid) -> Result<Vec<String>> {
        let c = self.client().await?;
        let inactive = self.inactive_modules(&**c, tenant).await?;
        let mut out = vec![];
        for m in self.model.rules().modules() {
            if !inactive.contains(m) && self.rules_pending_on(&**c, tenant, m).await? {
                out.push(m.to_string());
            }
        }
        Ok(out)
    }

    /// Run the rules of every module of the tenant that waits for its run; the changes as for a
    /// module sync, failures with their module.
    pub async fn run_pending_rules(
        &self,
        tenant: Uuid,
        skip: &[String],
    ) -> (Vec<String>, Vec<BaseError>) {
        let (mut changes, mut failed) = (vec![], vec![]);
        let pending = match self.pending_rules(tenant).await {
            Ok(p) => p,
            Err(e) => return (changes, vec![e]),
        };
        for m in pending.into_iter().filter(|m| !skip.contains(m)) {
            match self.run_rules(tenant, &m).await {
                Ok(n) => changes.push(format!("{m}: placement rules applied ({n} objects)")),
                Err(e) => failed.push(e.with("module", m.clone())),
            }
        }
        (changes, failed)
    }

    /// The rules run of `module` in `tenant` (see the module documentation); the objects it
    /// went over.
    pub async fn run_rules(&self, tenant: Uuid, module: &str) -> Result<u64> {
        let m = self
            .model
            .catalog
            .modules
            .iter()
            .find(|m| m.name == module)
            .ok_or_else(|| {
                BaseError::not_found("module.not_found", "no such module").with("module", module)
            })?;
        let hash = crate::order::rules_hash(m);
        let mut ctx = self.carrier_of(tenant, module).await?;
        let rules: Vec<_> = self
            .model
            .rules()
            .rules
            .iter()
            .filter(|r| r.module == module)
            .collect();
        let mut seen = 0u64;
        // 1. placements of the module's rules: those that no longer hold are taken back
        let like = format!("rule:{module}:%");
        seen += self
            .rules_sweep(&mut ctx, module, "SELECT DISTINCT object_id FROM object_room WHERE tenant_id=$1 AND origin LIKE $2 AND valid_to IS NULL AND object_id > $3 ORDER BY object_id LIMIT $4", Some(&like), RulesMode::Withdraw)
            .await?;
        // 2. every object of a rule's type
        let types: Vec<String> = self
            .model
            .catalog
            .types
            .iter()
            .filter(|t| {
                rules
                    .iter()
                    .any(|r| self.model.set_is_a([&t.name], &r.def.type_name))
            })
            .map(|t| t.name.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !types.is_empty() {
            seen += self
                .rules_sweep_types(&mut ctx, module, &types, RulesMode::Full)
                .await?;
        }
        // 3. the assurances, over every object of their types
        let per: Vec<String> = self
            .model
            .catalog
            .types
            .iter()
            .filter(|t| {
                self.model
                    .rules()
                    .assurances
                    .iter()
                    .any(|a| a.module == module && self.model.set_is_a([&t.name], &a.def.per))
            })
            .map(|t| t.name.clone())
            .collect();
        if !per.is_empty() {
            if let Err(e) = self.assure_sweep(&mut ctx, module, &per).await {
                let c = self.client().await?;
                if e.error_id == "assurance.violated" {
                    c.execute(
                        "INSERT INTO module_held (tenant_id, catalog, module, error_id) VALUES ($1,$2,$3,'module.assurance_failed') ON CONFLICT DO NOTHING",
                        &[&tenant, &self.gate.catalog, &module],
                    )
                    .await
                    .map_err(db)?;
                    return Err(BaseError::conflict("module.assurance_failed", "the tenant's stock breaks an assurance of the module; it stays held until a sync finds it kept")
                        .with("module", module)
                        .with("cause", serde_json::to_value(&e).unwrap_or_default()));
                }
                return Err(e);
            }
        }
        let c = self.client().await?;
        record_hash(&**c, tenant, module, &hash).await?;
        Ok(seen)
    }

    /// The context of the first carrier of a module in a tenant.
    async fn carrier_of(&self, tenant: Uuid, module: &str) -> Result<Ctx> {
        let m = self
            .model
            .catalog
            .modules
            .iter()
            .find(|m| m.name == module)
            .ok_or_else(|| {
                BaseError::not_found("module.not_found", "no such module").with("module", module)
            })?;
        let c = m.carriers.first().ok_or_else(|| {
            BaseError::invalid(
                "module.no_carrier",
                "placement rules act as a carrier of their module, and the module has none",
            )
            .with("module", module)
        })?;
        let account = self.module_carrier(tenant, module, &c.name).await?;
        let client = self.client().await?;
        self.ctx_on(&**client, tenant, account).await
    }

    /// Objects of `types` in batches, each batch one order applying the module's rules.
    async fn rules_sweep_types(
        &self,
        ctx: &mut Ctx,
        module: &str,
        types: &[String],
        mode: RulesMode,
    ) -> Result<u64> {
        let mut last = Uuid::nil();
        let mut n = 0u64;
        loop {
            let ids = self.batch_of_types(ctx.tenant, types, last).await?;
            let Some(&end) = ids.last() else { return Ok(n) };
            self.rules_order(ctx, module, &ids, mode).await?;
            n += ids.len() as u64;
            last = end;
        }
    }

    async fn batch_of_types(
        &self,
        tenant: Uuid,
        types: &[String],
        after: Uuid,
    ) -> Result<Vec<Uuid>> {
        let c = self.client().await?;
        Ok(c.query(
            "SELECT DISTINCT t.object_id FROM object_type t JOIN object_state s ON s.tenant_id=t.tenant_id AND s.object_id=t.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE t.tenant_id=$1 AND t.type_name = ANY($2) AND t.valid_to IS NULL AND t.deleted_at IS NULL AND t.object_id > $3 ORDER BY t.object_id LIMIT $4",
            &[&tenant, &types, &after, &BATCH],
        )
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
    }

    /// Objects found by `sql` (`$1` tenant, `$2` the argument, `$3` the last id, `$4` the batch
    /// size) in batches, each one order applying the module's rules.
    async fn rules_sweep(
        &self,
        ctx: &mut Ctx,
        module: &str,
        sql: &str,
        arg: Option<&String>,
        mode: RulesMode,
    ) -> Result<u64> {
        let mut last = Uuid::nil();
        let mut n = 0u64;
        loop {
            let ids: Vec<Uuid> = {
                let c = self.client().await?;
                c.query(sql, &[&ctx.tenant, &arg, &last, &BATCH])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect()
            };
            let Some(&end) = ids.last() else { return Ok(n) };
            self.rules_order(ctx, module, &ids, mode).await?;
            n += ids.len() as u64;
            last = end;
        }
    }

    /// One order of a rules run, under the tenant's sync lock (taken per batch: a waiting sync
    /// gets its turn between two batches).
    async fn rules_order(
        &self,
        ctx: &mut Ctx,
        module: &str,
        ids: &[Uuid],
        mode: RulesMode,
    ) -> Result<()> {
        let mut lc = self.client().await?;
        let lock = lc.transaction().await.map_err(db)?;
        self.take_sync_lock(&lock, ctx.tenant).await?;
        let r = self.rules_order_locked(ctx, module, ids, mode).await;
        drop(lock);
        r
    }

    async fn rules_order_locked(
        &self,
        ctx: &mut Ctx,
        module: &str,
        ids: &[Uuid],
        mode: RulesMode,
    ) -> Result<()> {
        let mut sess = self
            .begin(
                ctx,
                &Audit {
                    module: Some(module.to_string()),
                    function: Some("rules".into()),
                    tool: None,
                },
            )
            .await?;
        sess.mark_lifecycle();
        if let Err(e) = sess.rules_batch(self, ctx, module, ids, mode).await {
            sess.abort().await;
            return Err(e);
        }
        if sess.written().is_empty() {
            sess.abort().await;
            return Ok(());
        }
        sess.finish(self, ctx, true).await?;
        Ok(())
    }

    /// The assurances of a module over the objects of `per`, in batches (read only).
    async fn assure_sweep(&self, ctx: &mut Ctx, module: &str, per: &[String]) -> Result<()> {
        let mut last = Uuid::nil();
        loop {
            let ids = self.batch_of_types(ctx.tenant, per, last).await?;
            let Some(&end) = ids.last() else {
                return Ok(());
            };
            let mut sess = self
                .begin(
                    ctx,
                    &Audit {
                        module: Some(module.to_string()),
                        function: Some("rules".into()),
                        tool: None,
                    },
                )
                .await?;
            sess.mark_lifecycle();
            let r = sess.assure_batch(self, ctx, module, &ids).await;
            sess.abort().await;
            r?;
            last = end;
        }
    }
}

/// What `repair room-end` did.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RoomEndRepair {
    pub txn: i64,
    pub object: Uuid,
    pub end: String,
    /// The rooms the end pointed at before.
    pub before: Vec<Uuid>,
    /// The room it points at now (none: cleared).
    pub room: Option<Uuid>,
    pub movements: u64,
}

impl Store {
    /// An operator sets (or clears) a room end of a placement rule or assurance outside the
    /// module: one order of its own (`function` `repair`, a history line with who and why). The
    /// room tree and the park boundary are checked as for any link, and the rules are evaluated
    /// again at its end.
    pub async fn repair_room_end(
        &self,
        tenant: &str,
        object: Uuid,
        end: &str,
        room: Option<Uuid>,
        who: &str,
        reason: &str,
    ) -> Result<RoomEndRepair> {
        if who.trim().is_empty() || reason.trim().is_empty() {
            return Err(BaseError::invalid(
                "repair.reason_required",
                "a repair names who does it and why",
            )
            .hint("give --who and --reason"));
        }
        let tenant = self.tenant_by_name(tenant).await?;
        let c = self.client().await?;
        let root: Uuid = c
            .query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        let inactive = self.inactive_modules(&**c, tenant).await?;
        let development: bool = c
            .query_opt("SELECT development FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .unwrap_or(false);
        drop(c);
        let mut ctx = Ctx {
            tenant,
            subject: i3cm_core::rights::Subject {
                account: Uuid::nil(),
                carriers: vec![],
                rights: Default::default(),
                assigned_rooms: vec![],
                profiles: Default::default(),
                guardian: true,
                drone: false,
                root: Uuid::nil(),
            },
            root,
            inactive,
            development,
            time_zone: None,
            search_configs: None,
            order: Default::default(),
        };
        let mut sess = self
            .begin(
                &ctx,
                &Audit {
                    module: None,
                    function: Some("repair".into()),
                    tool: Some("i3cm-server".into()),
                },
            )
            .await?;
        let res = async {
            let types = crate::read::types_of(sess.client(), tenant, object, None).await?;
            if types.is_empty() {
                return Err(BaseError::not_found("object.not_found", "object not found").with("id", object.to_string()));
            }
            let st = crate::read::end_step(&self.model, types.keys(), end, None)?;
            if !self.model.rules().reserved.contains_key(&st.reference) {
                return Err(BaseError::invalid("repair.not_a_room_end", "the end is not a room end of a placement rule or assurance").with("end", end));
            }
            let def = self.model.ref_def(&st.reference).ok_or_else(|| BaseError::internal("checked reference"))?;
            let (this, other) = if st.from_holder { ("a_id", "b_id") } else { ("b_id", "a_id") };
            let before: Vec<Uuid> = sess
                .client()
                .query(&format!("SELECT {other} FROM {} WHERE tenant_id=$1 AND {this}=$2 AND valid_to IS NULL", crate::schema::ref_table(def)), &[&tenant, &object])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            let detail = serde_json::json!({ "object": object, "end": end, "before": before, "room": room, "who": who, "reason": reason }).to_string();
            sess.audit(&ctx, 0, None, Some("repair"), "repair.room_end", Some(&detail)).await?;
            if !before.is_empty() {
                sess.apply(self, &mut ctx, &crate::order::Op::Unlink { reference: Some(st.reference.clone()), id: object.to_string(), end: Some(end.to_string()), target: None }).await?;
            }
            if let Some(r) = room {
                let (from, to) = if st.from_holder { (object, r) } else { (r, object) };
                sess.apply(self, &mut ctx, &crate::order::Op::Link { reference: st.reference.clone(), from: from.to_string(), to: to.to_string(), rank: None }).await?;
            }
            Ok(before)
        }
        .await;
        let before = match res {
            Ok(b) => b,
            Err(e) => {
                sess.abort().await;
                return Err(e);
            }
        };
        let txn = sess.txn;
        let r = sess.finish(self, &mut ctx, true).await?;
        Ok(RoomEndRepair {
            txn: r.txn.max(txn),
            object,
            end: end.to_string(),
            before,
            room,
            movements: r.movements,
        })
    }
}

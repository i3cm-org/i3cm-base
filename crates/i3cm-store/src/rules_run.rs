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
//! The rules hash a tenant follows is recorded on the module's object (`base:Module.rulesHash`),
//! only once a run is done (see [`Store::record_hash`]).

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

/// The `rulesHash` a tenant recorded per module (`base:Module`): name and hash (`None`: none, the
/// same as no rules), for the modules `names` or every one. A module without its record was never
/// synced into the tenant. Written only by [`Store::record_hash`].
pub(crate) async fn recorded_hashes<C: GenericClient>(
    c: &C,
    m: &i3cm_core::catalog::Model,
    tenant: Uuid,
    names: Option<&[String]>,
) -> Result<Vec<(String, Option<String>)>> {
    let tb = crate::schema::type_table(m.require_type(crate::registry::MODULE)?);
    let sql = format!(
        "SELECT x.name, x.{} FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
         WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND ($2::text[] IS NULL OR x.name = ANY($2))",
        crate::schema::col("rulesHash")
    );
    Ok(c.query(&sql, &[&tenant, &names])
        .await
        .map_err(db)?
        .iter()
        .map(|r| {
            (
                r.get(0),
                r.get::<_, Option<String>>(1).filter(|h| !h.is_empty()),
            )
        })
        .collect())
}

/// The rules hash a tenant recorded for a module (`None`: the module has no record there).
pub(crate) async fn recorded_hash<C: GenericClient>(
    c: &C,
    m: &i3cm_core::catalog::Model,
    tenant: Uuid,
    module: &str,
) -> Result<Option<Option<String>>> {
    let names = [module.to_string()];
    Ok(recorded_hashes(c, m, tenant, Some(&names))
        .await?
        .into_iter()
        .next()
        .map(|(_, h)| h))
}

impl Store {
    /// Record the rules hash a tenant follows for a module on its `base:Module`: the one place
    /// that writes `rulesHash`, once a rules run is done (the module sync leaves it alone). An
    /// order of the kernel of its own (`function` `rules`).
    pub(crate) async fn record_hash(&self, tenant: Uuid, module: &str, hash: &str) -> Result<()> {
        let mut ctx = self.kernel_ctx(tenant).await?;
        let mut sess = self
            .begin(
                &ctx,
                &Audit {
                    module: Some(module.to_string()),
                    function: Some("rules".into()),
                    tool: None,
                },
            )
            .await?;
        let res = async {
            let tb = crate::schema::type_table(self.model.require_type(crate::registry::MODULE)?);
            let row = sess
                .client()
                .query_opt(
                    &format!(
                        "SELECT x.object_id, x.{} FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                         WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND x.name=$2",
                        crate::schema::col("rulesHash")
                    ),
                    &[&tenant, &module],
                )
                .await
                .map_err(db)?;
            let Some(row) = row else {
                return Err(BaseError::internal("the module has no record in the tenant").with("module", module));
            };
            let (id, now): (Uuid, Option<String>) = (row.get(0), row.get(1));
            if now.as_deref().unwrap_or_default() == hash {
                return Ok(false);
            }
            let value = if hash.is_empty() { serde_json::Value::Null } else { serde_json::json!(hash) };
            let mut attrs = serde_json::Map::new();
            attrs.insert("rulesHash".into(), value);
            sess.apply(
                self,
                &mut ctx,
                &crate::order::Op::Update {
                    id: id.to_string(),
                    types: [(crate::registry::MODULE.to_string(), attrs)].into(),
                },
            )
            .await?;
            Ok(true)
        }
        .await;
        match res {
            Ok(true) => {
                sess.finish(self, &mut ctx, true).await?;
                Ok(())
            }
            Ok(false) => {
                sess.abort().await;
                Ok(())
            }
            Err(e) => {
                sess.abort().await;
                Err(e)
            }
        }
    }
}

impl Store {
    /// Whether a module's placement rules wait for their run in a tenant: the tenant has synced
    /// the module and recorded the hash of other rules (none recorded counts as no rules). A
    /// module whose new version has no rules left waits too, until its rules' placements are
    /// taken back.
    pub async fn rules_pending_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        module: &str,
    ) -> Result<bool> {
        let Some(m) = self.model.catalog.modules.iter().find(|m| m.name == module) else {
            return Ok(false);
        };
        match recorded_hash(c, &self.model, tenant, module).await? {
            Some(h) => Ok(!crate::order::recorded_is_current(m, h.as_deref())),
            // the module was never synced into the tenant
            None => Ok(false),
        }
    }

    /// The modules active in a tenant whose rules wait for their run.
    pub async fn pending_rules(&self, tenant: Uuid) -> Result<Vec<String>> {
        let c = self.client().await?;
        self.pending_rules_on(&**c, tenant).await
    }

    /// [`Store::pending_rules`] on a given connection.
    pub(crate) async fn pending_rules_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
    ) -> Result<Vec<String>> {
        let inactive = self.inactive_modules(c, tenant).await?;
        let mut out = vec![];
        for (name, hash) in recorded_hashes(c, &self.model, tenant, None).await? {
            let Some(m) = self.model.catalog.modules.iter().find(|m| m.name == name) else {
                continue;
            };
            if !inactive.contains(&name) && !crate::order::recorded_is_current(m, hash.as_deref()) {
                out.push(name);
            }
        }
        out.sort();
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
        // a version without rules only takes back what its rules placed: as the kernel (the
        // module may have no carrier left)
        let mut ctx = if hash.is_empty() {
            self.kernel_ctx(tenant).await?
        } else {
            self.carrier_of(tenant, module).await?
        };
        let rules: Vec<_> = self
            .model
            .rules()
            .rules
            .iter()
            .filter(|r| r.module == module)
            .collect();
        let mut seen = 0u64;
        // 1. placements of the module's rules: those that no longer hold are taken back
        let prefix = format!("rule:{module}:");
        seen += self
            .rules_sweep(&mut ctx, module, "SELECT DISTINCT object_id FROM object_room WHERE tenant_id=$1 AND starts_with(origin, $2) AND valid_to IS NULL AND object_id > $3 ORDER BY object_id LIMIT $4", Some(&prefix), RulesMode::Withdraw)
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
        self.record_hash(tenant, module, &hash).await?;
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
        let mut ctx = self.ctx_on(&**client, tenant, account).await?;
        ctx.order.as_module = true;
        Ok(ctx)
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

impl Store {
    /// The room a repair links: a live room, not the root, on the object's side of the park
    /// boundary, and not above the target or the fallback of a `reparent` rule that hangs it
    /// (the rule would hang a room under itself).
    async fn repair_target_ok<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        object: Uuid,
        reference: &str,
        from_holder: bool,
        room: Uuid,
    ) -> Result<()> {
        let bad = |why: &str| {
            BaseError::invalid("repair.bad_room", "the room cannot be this room end")
                .with("room", room.to_string())
                .with("reason", why.to_string())
        };
        let live = c
            .query_opt(
                "SELECT 1 FROM object_state s JOIN object_type t ON t.tenant_id=s.tenant_id AND t.object_id=s.object_id AND t.type_name='base:Room' AND t.valid_to IS NULL AND t.deleted_at IS NULL \
                 WHERE s.tenant_id=$1 AND s.object_id=$2 AND s.valid_to IS NULL AND s.deleted_at IS NULL",
                &[&tenant, &room],
            )
            .await
            .map_err(db)?
            .is_some();
        if !live {
            return Err(bad("not a room"));
        }
        let root: Uuid = c
            .query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        if room == root {
            return Err(bad("root"));
        }
        let parks = |sql: &'static str, id: Uuid| async move {
            let mut v: Vec<String> = c
                .query(sql, &[&tenant, &id])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            v.sort();
            Ok::<_, BaseError>(v)
        };
        let of_room = parks("SELECT DISTINCT r.name FROM room_anc a JOIN module_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id AND r.name LIKE '%:park' WHERE a.tenant_id=$1 AND a.room_id=$2", room).await?;
        let of_object = parks("SELECT DISTINCT r.name FROM room_anc a JOIN module_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id AND r.name LIKE '%:park' \
             WHERE a.tenant_id=$1 AND a.room_id IN (SELECT p.room_id FROM object_room p WHERE p.tenant_id=$1 AND p.object_id=$2 AND p.valid_to IS NULL UNION SELECT $2)", object).await?;
        if of_room != of_object {
            return Err(BaseError::conflict(
                "room.park_boundary",
                "an object does not cross between the tree and a park room",
            )
            .with("id", object.to_string())
            .with("room", room.to_string()));
        }
        for rule in self.model.rules().rules.iter().filter(|r| {
            r.reparent
                && r.room.as_ref().is_some_and(|e| {
                    e.reference == reference
                        && (e.side == i3cm_core::catalog::Side::Holder) == from_holder
                })
        }) {
            let mut paths: Vec<&String> = rule.fallback.iter().collect();
            if let i3cm_core::placement::RoomExpr::Room(p) = &rule.target {
                paths.push(p);
            }
            for p in paths {
                let key = crate::tenant::room_key(&rule.module, p);
                let above = c
                    .query_opt(
                        "SELECT 1 FROM module_room m JOIN room_anc x ON x.tenant_id=m.tenant_id AND x.room_id=m.room_id AND x.anc_id=$3 WHERE m.tenant_id=$1 AND m.name=$2",
                        &[&tenant, &key, &room],
                    )
                    .await
                    .map_err(db)?
                    .is_some();
                if above {
                    return Err(BaseError::invalid("room.cycle", "rooms must form a tree")
                        .with("room", room.to_string())
                        .with("rule", rule.qualified()));
                }
            }
        }
        Ok(())
    }

    /// The kernel's own context in a tenant (rules runs without rules, repairs).
    pub(crate) async fn kernel_ctx(&self, tenant: Uuid) -> Result<Ctx> {
        let c = self.client().await?;
        let root: Uuid = c
            .query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        let inactive = self.inactive_modules(&**c, tenant).await?;
        let (development, operator): (bool, bool) = c
            .query_opt(
                "SELECT development, operator FROM tenant WHERE id=$1",
                &[&tenant],
            )
            .await
            .map_err(db)?
            .map(|r| (r.get(0), r.get(1)))
            .unwrap_or((false, false));
        Ok(Ctx {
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
                personal: Uuid::nil(),
            },
            root,
            inactive,
            development,
            operator,
            time_zone: None,
            search_configs: None,
            hides: false,
            show_hidden: false,
            hide_limit: None,
            order: Default::default(),
            requested: false,
            delegated: None,
            pane_op: None,
        })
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
        let mut ctx = self.kernel_ctx(tenant).await?;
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
            if let Some(r) = room {
                self.repair_target_ok(sess.client(), tenant, object, &st.reference, st.from_holder, r).await?;
            }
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

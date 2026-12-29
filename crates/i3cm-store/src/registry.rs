//! The modules of a tenant as objects: `base:Module` per active module (`base` and the mandatory
//! ones included), `base:Profile` per profile, both in the park room of `base`, and
//! `base:Registered` on the rooms the module declares and on its carriers. The park room carries
//! none: `base:Module.park` names it, and it lies outside the tree, where nothing could read the
//! mark.
//!
//! The kernel tables (`module_active`, `module_version`, `module_room`, `module_carrier`,
//! `profile`) stay what the kernel works from; the objects mirror them in the same transaction:
//! activation, module sync (an upgrade updates the objects it finds by name and by
//! `base:Registered.key`) and the setup of a tenant. A sync of a tenant that has no objects yet
//! writes them (idempotent: a second sync writes nothing). Only the module sync writes these types
//! (`base.managed` in every other order).

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::Op;
use crate::schema::{col, ref_table, type_table};
use crate::session::Session;
use crate::tenant::{guardian_of, room_key, sign_str};
use i3cm_core::catalog::{Module, ProfileDef};
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use tokio_postgres::GenericClient;
use uuid::Uuid;

pub(crate) const MODULE: &str = "base:Module";
pub(crate) const PROFILE: &str = "base:Profile";
pub(crate) const REGISTERED: &str = "base:Registered";
const MODULE_PARK: &str = "base:Module.park";
const PROFILE_MODULE: &str = "base:Profile.module";
const REGISTERED_MODULE: &str = "base:Registered.module";

/// The key of `base:Registered` on the drone account of module `module`'s drone form `form`.
pub(crate) fn drone_key(module: &str, form: &str) -> String {
    format!("{module}:drone:{form}")
}

/// The values of `base:Profile` for a profile as the package declares it.
fn profile_values(p: &ProfileDef) -> Map<String, Value> {
    let mut includes = p.includes.clone();
    includes.sort();
    let rights: Vec<Value> = p
        .rights
        .iter()
        .map(|r| {
            let mut o = json!({
                "sign": sign_str(r.sign),
                "arts": r.art.iter().map(|a| a.as_str()).collect::<Vec<_>>().join(","),
                "types": r.types.join(","),
            });
            if !r.room.is_empty() {
                o["room"] = json!(r.room);
            }
            o
        })
        .collect();
    let mut v = Map::new();
    v.insert("name".into(), json!(p.name));
    v.insert("guardian".into(), json!(guardian_of(p)));
    v.insert("includes".into(), json!(includes));
    v.insert("rights".into(), Value::Array(rights));
    v
}

/// The values of `want` that differ from the stored row `have` (a column per attribute).
fn differing(have: &Value, want: &Map<String, Value>) -> Map<String, Value> {
    want.iter().filter(|(k, v)| have.get(k.as_str()).unwrap_or(&Value::Null) != *v).map(|(k, v)| (k.clone(), v.clone())).collect()
}

impl Store {
    /// Live objects of type `t` whose attribute `attr` equals `value` (or, with `prefix`, starts
    /// with it): value → (object, stored row as JSON).
    async fn live_by<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        t: &str,
        attr: &str,
        value: &str,
        prefix: bool,
    ) -> Result<BTreeMap<String, (Uuid, Value)>> {
        let tb = type_table(self.model.require_type(t)?);
        let a = col(attr);
        let cond = if prefix { format!("left(x.{a}, length($2)) = $2") } else { format!("x.{a} = $2") };
        let rows = c
            .query(
                &format!(
                    "SELECT x.object_id, x.{a}, to_jsonb(x) FROM {tb} x \
                     JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {cond}"
                ),
                &[&tenant, &value],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| (r.get::<_, String>(1), (r.get::<_, Uuid>(0), r.get::<_, Value>(2)))).collect())
    }

    /// The live links of `reference` held by `holders`: holder → targets.
    async fn links_of<C: GenericClient>(&self, c: &C, tenant: Uuid, reference: &str, holders: &[Uuid]) -> Result<HashMap<Uuid, Vec<Uuid>>> {
        let def = self
            .model
            .ref_def(reference)
            .ok_or_else(|| BaseError::internal("catalog lacks a reference of base").with("reference", reference))?;
        let rows = c
            .query(
                &format!("SELECT a_id, b_id FROM {} WHERE tenant_id=$1 AND a_id = ANY($2) AND valid_to IS NULL", ref_table(def)),
                &[&tenant, &holders],
            )
            .await
            .map_err(db)?;
        let mut out: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for r in rows {
            out.entry(r.get(0)).or_default().push(r.get(1));
        }
        Ok(out)
    }

    /// Link `holder` at `end` of `reference` to `target` alone; `true` when it changed.
    #[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
    async fn link_alone(
        &self,
        sess: &mut Session,
        kctx: &mut Ctx,
        reference: &str,
        end: &str,
        holder: Uuid,
        target: Uuid,
        now: Option<&Vec<Uuid>>,
    ) -> Result<bool> {
        if now.is_some_and(|n| n.as_slice() == [target]) {
            return Ok(false);
        }
        if now.is_some_and(|n| !n.is_empty()) {
            sess.apply(
                self,
                kctx,
                &Op::Unlink { reference: Some(reference.into()), id: holder.to_string(), end: Some(end.into()), target: None },
            )
            .await?;
        }
        sess.apply(
            self,
            kctx,
            &Op::Link { reference: reference.into(), from: holder.to_string(), to: target.to_string(), rank: None, replace: false },
        )
        .await?;
        Ok(true)
    }

    /// Bring the objects of module `m` in line with the kernel tables, inside the open order of
    /// `sess` (the kernel's context `kctx`). Returns whether anything was written, and warnings
    /// (a key taken by another object).
    pub(crate) async fn mirror_module(&self, sess: &mut Session, kctx: &mut Ctx, m: &Module) -> Result<(bool, Vec<String>)> {
        let tenant = kctx.tenant;
        let name = m.name.as_str();
        let mut warnings = vec![];
        let mut changed = false;
        let mut rooms: HashMap<String, Uuid> = sess
            .client()
            .query("SELECT name, room_id FROM module_room WHERE tenant_id=$1", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        // the records lie in the park room of base, which comes first
        if !rooms.contains_key("base:park") {
            let base = self
                .model
                .catalog
                .modules
                .iter()
                .find(|x| x.name == "base")
                .cloned()
                .ok_or_else(|| BaseError::internal("catalog lacks the module base"))?;
            let root = kctx.root;
            self.ensure_module_rooms(sess, kctx, &base, root, &mut rooms).await?;
        }
        let base_park = rooms["base:park"];

        // base:Module
        let (version, sha): (Option<String>, Option<String>) = {
            let c = sess.client();
            let version = c
                .query_opt("SELECT version FROM module_version WHERE tenant_id=$1 AND name=$2", &[&tenant, &name])
                .await
                .map_err(db)?
                .and_then(|r| r.get::<_, Option<String>>(0));
            let installed: bool = c.query_one("SELECT to_regclass('module_install') IS NOT NULL", &[]).await.map_err(db)?.get(0);
            let sha = if installed {
                c.query_opt("SELECT sha256 FROM module_install WHERE name=$1", &[&name]).await.map_err(db)?.map(|r| r.get::<_, String>(0))
            } else {
                None
            };
            (version, sha)
        };
        let mut want = Map::new();
        want.insert("name".into(), json!(name));
        want.insert("version".into(), json!(version));
        want.insert("packageSha256".into(), json!(sha));
        want.insert("mandatory".into(), json!(self.model.is_default_module(name)));
        // `rulesHash` is the rules run's: it records what the tenant applied, not what the
        // package declares (see `rules_run`)
        let have = self.live_by(sess.client(), tenant, MODULE, "name", name, false).await?;
        let module = match have.get(name) {
            Some((id, row)) => {
                let diff = differing(row, &want);
                if !diff.is_empty() {
                    sess.apply(self, kctx, &Op::Update { id: id.to_string(), types: [(MODULE.to_string(), diff)].into() }).await?;
                    changed = true;
                }
                *id
            }
            None => {
                changed = true;
                sess.apply(
                    self,
                    kctx,
                    &Op::Create {
                        local: None,
                        room: Some(base_park.to_string()),
                        types: [(MODULE.to_string(), want)].into(),
                        same_rooms_as: None,
                        same_whole_as: None,
                    },
                )
                .await?
                .ok_or_else(|| BaseError::internal("module record not created"))?
            }
        };
        if let Some(park) = rooms.get(&room_key(name, "park")).copied() {
            let now = self.links_of(sess.client(), tenant, MODULE_PARK, &[module]).await?;
            changed |= self.link_alone(sess, kctx, MODULE_PARK, "park", module, park, now.get(&module)).await?;
        }

        // base:Profile, also of profiles the module no longer defines (kept, like the profile)
        let have = self.live_by(sess.client(), tenant, PROFILE, "name", &format!("{name}:"), true).await?;
        let mut profiles: Vec<Uuid> = have.values().map(|(id, _)| *id).collect();
        for p in &m.profiles {
            let want = profile_values(p);
            match have.get(&p.name) {
                Some((id, row)) => {
                    let diff = differing(row, &want);
                    if !diff.is_empty() {
                        sess.apply(self, kctx, &Op::Update { id: id.to_string(), types: [(PROFILE.to_string(), diff)].into() }).await?;
                        changed = true;
                    }
                }
                None => {
                    let id = sess
                        .apply(
                            self,
                            kctx,
                            &Op::Create {
                                local: None,
                                room: Some(base_park.to_string()),
                                types: [(PROFILE.to_string(), want)].into(),
                                same_rooms_as: None,
                                same_whole_as: None,
                            },
                        )
                        .await?
                        .ok_or_else(|| BaseError::internal("profile record not created"))?;
                    profiles.push(id);
                    changed = true;
                }
            }
        }
        let now = self.links_of(sess.client(), tenant, PROFILE_MODULE, &profiles).await?;
        for id in profiles {
            changed |= self.link_alone(sess, kctx, PROFILE_MODULE, "module", id, module, now.get(&id)).await?;
        }

        // base:Registered on the declared rooms and the carriers
        let mut wanted: Vec<(String, Uuid)> = vec![];
        for path in m.rooms.iter().filter(|p| p.as_str() != "park") {
            if let Some(id) = rooms.get(&room_key(name, path)) {
                wanted.push((format!("{name}:{path}"), *id));
            }
        }
        // a carrier's name is `<module>:<name>` already
        for r in sess
            .client()
            .query("SELECT name, account FROM module_carrier WHERE tenant_id=$1 AND module=$2 ORDER BY name", &[&tenant, &name])
            .await
            .map_err(db)?
        {
            wanted.push((r.get(0), r.get(1)));
        }
        // the drone accounts the kernel made for the module's drone forms act for the module too
        for (form, acc) in self.form_drones(sess.client(), tenant, m).await? {
            wanted.push((drone_key(name, &form), acc));
        }
        let have = self.live_by(sess.client(), tenant, REGISTERED, "key", &format!("{name}:"), true).await?;
        let objects: Vec<Uuid> = wanted.iter().map(|(_, id)| *id).collect();
        let rt = type_table(self.model.require_type(REGISTERED)?);
        let carrying: HashMap<Uuid, String> = sess
            .client()
            .query(&format!("SELECT object_id, \"key\" FROM {rt} WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NULL"), &[&tenant, &objects])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let mut registered: Vec<Uuid> = vec![];
        for (key, id) in wanted {
            match carrying.get(&id) {
                Some(k) if *k == key => {}
                // a room path two modules declare is one room; the module that created it registered
                // it, and the other leaves it so (no warning: nothing to do about it)
                Some(_) => continue,
                None => {
                    if have.get(&key).is_some_and(|(other, _)| *other != id) {
                        warnings.push(format!("{name}: {key} is registered on another object"));
                        continue;
                    }
                    let mut values = Map::new();
                    values.insert("key".into(), json!(key));
                    sess.apply(self, kctx, &Op::Attach { id: id.to_string(), type_name: REGISTERED.into(), values }).await?;
                    changed = true;
                }
            }
            registered.push(id);
        }
        let now = self.links_of(sess.client(), tenant, REGISTERED_MODULE, &registered).await?;
        for id in registered {
            changed |= self.link_alone(sess, kctx, REGISTERED_MODULE, "module", id, module, now.get(&id)).await?;
        }
        Ok((changed, warnings))
    }
    /// Register the drone accounts of the drone forms of `modules` in `tenant` at once, as the
    /// module sync does (`base:Registered`, key `<module>:drone:<form>`, linked to the module's
    /// record): an order of the kernel's that writes only what is missing. Returns warnings (a key
    /// another object carries).
    pub(crate) async fn register_form_drones(&self, tenant: Uuid, root: Uuid, is_op: bool, modules: &[String]) -> Result<Vec<String>> {
        let mut warnings = vec![];
        let mut ops = vec![];
        {
            let c = self.client().await?;
            let rt = type_table(self.model.require_type(REGISTERED)?);
            for name in modules {
                let Some(m) = self.model.catalog.modules.iter().find(|x| &x.name == name) else { continue };
                let drones = self.form_drones(&**c, tenant, m).await?;
                if drones.is_empty() {
                    continue;
                }
                let module = self.live_by(&**c, tenant, MODULE, "name", name, false).await?.get(name.as_str()).map(|(id, _)| *id);
                let have = self.live_by(&**c, tenant, REGISTERED, "key", &format!("{name}:drone:"), true).await?;
                for (form, acc) in drones {
                    let key = drone_key(name, &form);
                    let carries: Option<String> = c
                        .query_opt(
                            &format!(
                                "SELECT \"key\" FROM {rt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL"
                            ),
                            &[&tenant, &acc],
                        )
                        .await
                        .map_err(db)?
                        .map(|r| r.get(0));
                    match carries {
                        Some(_) => continue,
                        None if have.get(&key).is_some_and(|(other, _)| *other != acc) => {
                            warnings.push(format!("{name}: {key} is registered on another object"));
                            continue;
                        }
                        None => {}
                    }
                    let mut values = Map::new();
                    values.insert("key".into(), json!(key));
                    ops.push(Op::Attach { id: acc.to_string(), type_name: REGISTERED.into(), values });
                    if let Some(module) = module {
                        ops.push(Op::Link {
                            reference: REGISTERED_MODULE.into(),
                            from: acc.to_string(),
                            to: module.to_string(),
                            rank: None,
                            replace: false,
                        });
                    }
                }
            }
        }
        if !ops.is_empty() {
            let mut kctx = crate::operator::kernel_ctx(tenant, root, is_op);
            self.execute(&mut kctx, &crate::order::Order { ops, ..Default::default() }).await?;
        }
        Ok(warnings)
    }
}

//! Settings of a person per module and the configuration of a module per tenant.
//!
//! Settings are ordinary objects of a module's subtype of `base:PersonSettings`. They lie in the
//! person's own room: a room outside the tree under the root (like a park room), created at its
//! first use and recorded in `person_room`, where the kernel assigns the person `base:self`. So
//! the rights to them come from an assignment at a room like every other right; the guardian
//! role, rights and blocks at the root and the park routes do not reach that room. An order may
//! put only settings there, one object per module (`personal.type_not_allowed`,
//! `settings.exists`); assignments there are the kernel's (`grant.reserved`); nothing crosses
//! between that room and any other (`room.park_boundary`). The room and what lies there end
//! with the account.
//!
//! The configuration of a module is an object of its subtype of `base:ModuleConfig`, at most one
//! live object per tenant (`config.exists`, a unique index on the subtype's table).

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::Op;
use crate::read::types_of;
use crate::schema::type_table;
use i3cm_core::catalog::{PERSON_SETTINGS, SELF_PROFILE};
use i3cm_core::rights::Subject;
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// The reference from settings to their person.
pub const SETTINGS_PERSON: &str = "base:PersonSettings.person";

fn not_person() -> BaseError {
    BaseError::conflict("settings.not_person", "settings belong to person accounts")
}

fn no_type(module: &str) -> BaseError {
    BaseError::not_found(
        "settings.no_type",
        "the module is unknown, not active or declares no settings",
    )
    .with("module", module.to_string())
}

impl Store {
    /// Whether `account` is a person's account (not an agent's or a drone's).
    pub async fn is_person_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        account: Uuid,
    ) -> Result<bool> {
        let set = types_of(c, tenant, account, None).await?;
        Ok(self.model.set_is_a(set.keys(), "base:PersonAccount")
            && !self.model.set_is_a(set.keys(), "base:AgentAccount"))
    }

    /// The person's own room, if it was made.
    pub async fn personal_room_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        account: Uuid,
    ) -> Result<Option<Uuid>> {
        Ok(c.query_opt(
            "SELECT room_id FROM person_room WHERE tenant_id=$1 AND account=$2",
            &[&tenant, &account],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0)))
    }

    /// The modules whose settings the caller can have: active, with a subtype of
    /// `base:PersonSettings`, by name; (module, type).
    pub fn settings_modules(&self, ctx: &Ctx) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .model
            .catalog
            .modules
            .iter()
            .filter(|m| !ctx.inactive.contains(&m.name))
            .filter_map(|m| {
                self.model
                    .settings_type(&m.name)
                    .map(|t| (m.name.clone(), t.to_string()))
            })
            .collect();
        out.sort();
        out
    }

    /// The type of the settings of `module`, for the caller (`settings.no_type` otherwise).
    fn settings_type_for(&self, ctx: &Ctx, module: &str) -> Result<String> {
        if ctx.inactive.contains(module)
            || !self.model.catalog.modules.iter().any(|m| m.name == module)
        {
            return Err(no_type(module));
        }
        self.model
            .settings_type(module)
            .map(str::to_string)
            .ok_or_else(|| no_type(module))
    }

    /// The live object of type `t` in room `room`, if any.
    async fn settings_object_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        room: Uuid,
        t: &str,
    ) -> Result<Option<Uuid>> {
        Ok(c.query_opt(
            "SELECT p.object_id FROM object_room p JOIN object_type y ON y.tenant_id=p.tenant_id AND y.object_id=p.object_id AND y.type_name=$3 AND y.valid_to IS NULL AND y.deleted_at IS NULL \
             JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL ORDER BY p.object_id LIMIT 1",
            &[&tenant, &room, &t],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0)))
    }

    /// The settings of the caller for `module` of type `t`: `{module, type, id, version, values}`;
    /// without an object `id: null`, `version: 0` and the type's defaults (types declare none, so
    /// an empty object).
    async fn settings_entry_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        module: &str,
        t: &str,
        lang: &str,
    ) -> Result<Value> {
        let mut entry =
            json!({ "module": module, "type": t, "id": null, "version": 0, "values": {} });
        let Some(room) = self.personal_room_on(c, ctx.tenant, ctx.me()).await? else {
            return Ok(entry);
        };
        entry["room"] = json!(room);
        let Some(id) = self.settings_object_on(c, ctx.tenant, room, t).await? else {
            return Ok(entry);
        };
        let view = self.view(c, ctx, id, None, lang).await?;
        // the attributes of the module's subtype and of its supertypes below base:PersonSettings
        let mut values = Map::new();
        for part in view
            .parts
            .iter()
            .filter(|p| p.type_name != PERSON_SETTINGS && self.model.is_a(t, &p.type_name))
        {
            values.extend(part.attributes.clone());
        }
        entry["id"] = json!(id);
        entry["version"] = json!(view.version);
        entry["values"] = Value::Object(values);
        Ok(entry)
    }

    /// `GET /v1/settings`: the caller's settings of every module that has some.
    pub async fn settings_all(&self, ctx: &Ctx, lang: &str) -> Result<Vec<Value>> {
        let c = self.client().await?;
        if !self.is_person_on(&**c, ctx.tenant, ctx.me()).await? {
            return Err(not_person());
        }
        let mut out = vec![];
        for (module, t) in self.settings_modules(ctx) {
            out.push(self.settings_entry_on(&**c, ctx, &module, &t, lang).await?);
        }
        Ok(out)
    }

    /// `GET /v1/settings/{module}`: the caller's settings of one module.
    pub async fn settings_one(&self, ctx: &Ctx, module: &str, lang: &str) -> Result<Value> {
        let c = self.client().await?;
        if !self.is_person_on(&**c, ctx.tenant, ctx.me()).await? {
            return Err(not_person());
        }
        let t = self.settings_type_for(ctx, module)?;
        self.settings_entry_on(&**c, ctx, module, &t, lang).await
    }

    /// `person-settings` of module code of `module`: the settings of the handle's account for
    /// that module only, read on the order's connection with the handle's rights. Only for a
    /// person (`settings.not_person`) in a request the person made (`settings.not_requested`:
    /// schedules, generators), and a module with settings (`settings.no_type`).
    pub async fn settings_for_code<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        module: &str,
    ) -> Result<Value> {
        let t = self.settings_type_for(ctx, module)?;
        if ctx.subject.account.is_nil() || !self.is_person_on(c, ctx.tenant, ctx.me()).await? {
            return Err(not_person());
        }
        if !ctx.requested {
            return Err(BaseError::conflict(
                "settings.not_requested",
                "a person's settings are read only in a request the person made",
            ));
        }
        let mut v = self.settings_entry_on(c, ctx, module, &t, "en").await?;
        if let Some(o) = v.as_object_mut() {
            o.remove("room");
        }
        Ok(v)
    }

    /// `PUT /v1/settings/{module}`: one order of the caller, with the module's hooks. In the same
    /// transaction it makes the caller's own room (with the assignment of `base:self` there) when
    /// it is missing, so a refused order leaves nothing behind. The writes of one person's
    /// settings take turns: of two first writes at once, the second updates the object the first
    /// made (or answers `version.changed` when it expected version 0).
    pub async fn put_settings(
        &self,
        ctx: &Ctx,
        module: &str,
        values: Map<String, Value>,
        expect: Option<i64>,
    ) -> Result<()> {
        let t = self.settings_type_for(ctx, module)?;
        {
            let c = self.client().await?;
            if !self.is_person_on(&**c, ctx.tenant, ctx.me()).await? {
                return Err(not_person());
            }
        }
        let mut tries = 0;
        loop {
            match self
                .put_settings_once(ctx, &t, values.clone(), expect)
                .await
            {
                Err(e) if e.error_id == "order.retry" && tries == 0 => tries += 1,
                other => return other,
            }
        }
    }

    async fn put_settings_once(
        &self,
        ctx: &Ctx,
        t: &str,
        values: Map<String, Value>,
        expect: Option<i64>,
    ) -> Result<()> {
        let (tenant, account) = (ctx.tenant, ctx.me());
        let mut sess = self
            .begin(
                ctx,
                &crate::session::Audit {
                    module: None,
                    function: Some("settings".into()),
                    tool: None,
                },
            )
            .await?;
        let prepared: Result<(Ctx, crate::order::Order)> = async {
            sess.client().execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&format!("person_room|{tenant}|{account}")]).await.map_err(db)?;
            let room = match self.personal_room_on(sess.client(), tenant, account).await? {
                Some(r) => r,
                None => {
                    let mut kctx = Ctx {
                        tenant,
                        subject: Subject { guardian: true, ..Default::default() },
                        root: ctx.root,
                        inactive: ctx.inactive.clone(),
                        development: ctx.development,
                        operator: ctx.operator,
                        time_zone: ctx.time_zone.clone(),
                        search_configs: None,
                        hides: ctx.hides,
                        show_hidden: false,
                        hide_limit: None,
                        order: Default::default(),
                        requested: false,
                        delegated: None,
                        pane_op: None,
                    };
                    let room = self.create_outside_room(&mut sess, tenant, "self").await?;
                    sess.client().execute("INSERT INTO person_room (tenant_id, account, room_id) VALUES ($1,$2,$3)", &[&tenant, &account, &room]).await.map_err(db)?;
                    for op in crate::order::assignment_ops("self", SELF_PROFILE, account, Some(room)) {
                        sess.apply(self, &mut kctx, &op).await?;
                    }
                    room
                }
            };
            // the caller's rights as they stand in this transaction (with the room made now)
            let mut pctx = ctx.clone();
            pctx.subject = self.ctx_on(sess.client(), tenant, account).await?.subject;
            let mut order = crate::order::Order { ops: vec![], ..Default::default() };
            match self.settings_object_on(sess.client(), tenant, room, t).await? {
                Some(id) => {
                    if let Some(v) = expect {
                        pctx.order.expect.insert(id, v);
                    }
                    order.ops.push(Op::Update { id: id.to_string(), types: BTreeMap::from([(t.to_string(), values)]) });
                }
                None => {
                    if let Some(v) = expect.filter(|v| *v != 0) {
                        return Err(BaseError::conflict("version.changed", "the object was changed since it was read").with("expected", v.to_string()).with("current", "0"));
                    }
                    order.ops.push(Op::Create { local: Some("settings".into()), room: Some(room.to_string()), same_rooms_as: None, same_whole_as: None, types: BTreeMap::from([(t.to_string(), values)]) });
                    order.ops.push(Op::Link { reference: SETTINGS_PERSON.into(), from: "settings".into(), to: account.to_string(), rank: None });
                }
            }
            Ok((pctx, order))
        }
        .await;
        match prepared {
            Ok((mut pctx, order)) => self
                .execute_in_session(sess, &mut pctx, &order)
                .await
                .map(|_| ()),
            Err(e) => {
                sess.abort().await;
                Err(e)
            }
        }
    }

    /// A room that lies nowhere (its own only ancestor), like the root and the park rooms.
    async fn create_outside_room(
        &self,
        sess: &mut crate::session::Session,
        tenant: Uuid,
        name: &str,
    ) -> Result<Uuid> {
        let id = Uuid::new_v4();
        let txn = sess.txn;
        let c = sess.client();
        c.execute(
            "INSERT INTO object (tenant_id, id, created_txn) VALUES ($1,$2,$3)",
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        c.execute(
            "INSERT INTO object_state (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)",
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        c.execute(
            "INSERT INTO room_anc (tenant_id, room_id, anc_id, depth) VALUES ($1,$2,$2,0)",
            &[&tenant, &id],
        )
        .await
        .map_err(db)?;
        c.execute("INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) VALUES ($1,$2,'base:Room',false,$3)", &[&tenant, &id, &txn]).await.map_err(db)?;
        let rt = type_table(self.model.require_type("base:Room")?);
        c.execute(
            &format!(
                "INSERT INTO {rt} (tenant_id, object_id, valid_from, \"name\") VALUES ($1,$2,$3,$4)"
            ),
            &[&tenant, &id, &txn, &name],
        )
        .await
        .map_err(db)?;
        c.execute("INSERT INTO object_change (tenant_id, object_id, txn, kind) VALUES ($1,$2,$3,0) ON CONFLICT DO NOTHING", &[&tenant, &id, &txn]).await.map_err(db)?;
        sess.mark_wrote();
        Ok(id)
    }

    /// `GET /v1/modules/{module}/config`: the module's configuration in the tenant, if the
    /// caller may read it (`object.not_found` otherwise, also when there is none);
    /// `config.no_type` for a module that is unknown, not active or declares none.
    pub async fn module_config(
        &self,
        ctx: &Ctx,
        module: &str,
        lang: &str,
    ) -> Result<crate::read::ObjectView> {
        let Some(t) = self
            .model
            .config_type(module)
            .filter(|_| !ctx.inactive.contains(module))
        else {
            return Err(BaseError::not_found(
                "config.no_type",
                "the module is unknown, not active or declares no configuration",
            )
            .with("module", module.to_string()));
        };
        let c = self.client().await?;
        let tb = type_table(self.model.require_type(t)?);
        // one live object per tenant; where an earlier state left several, the first readable
        let found: Vec<Uuid> = c
            .query(
                &format!(
                    "SELECT x.object_id FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL ORDER BY x.object_id LIMIT 20"
                ),
                &[&ctx.tenant],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut readable = None;
        for id in found {
            if self.readable_on(&**c, ctx, id).await? {
                readable = Some(id);
                break;
            }
        }
        let Some(id) = readable else {
            return Err(BaseError::not_found("object.not_found", "object not found")
                .with("module", module.to_string()));
        };
        self.view(&**c, ctx, id, None, lang).await
    }
}

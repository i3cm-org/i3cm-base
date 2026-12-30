//! Placement rules and assurances at the end of an order (see [`i3cm_core::placement`]).
//!
//! After the operations and the hooks of an order, the kernel evaluates the placement rules of the
//! active modules for the objects the order wrote, and for the objects that reach, over the first
//! end of a rule's step (`end.end2`), an object whose second end the order linked or unlinked. It acts as the first carrier of the rule's
//! module: that carrier needs `place` in the target room for the object's types and read on the
//! object (`placement.denied` otherwise). Then it checks the assurances of the objects the order
//! touched, under the tenant's room tree lock, so that two orders that only together break an
//! assurance never both commit.
//!
//! A module whose rules changed (its recorded rules hash differs from the catalog's) does not take
//! part until its rules run is done: its types answer `module.upgrade_pending` to writers then.

use super::{ASSIGNMENT, Exec, GROUP_MEMBERSHIP, MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER, ROOM};
use crate::context::{Ctx, db};
use crate::read::{anc_path, state_of, types_of};
use crate::schema::{col, ref_table, type_table};
use i3cm_core::catalog::{Art, Model, Module};
use i3cm_core::placement::{Assurance, EndRef, RoomExpr, Rule, Trigger};
use i3cm_core::rights::{Decision, one};
use i3cm_core::{BaseError, Result};
use serde_json::Value;
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Placements written by rules and by parts following their wholes, since the start
/// (`GET /v1/metrics`: `placementMovements`).
static MOVEMENTS: AtomicU64 = AtomicU64::new(0);

/// The placement movements counted since the process started.
pub fn movements_total() -> u64 {
    MOVEMENTS.load(Ordering::Relaxed)
}

pub(crate) fn count_movements(n: u64) {
    MOVEMENTS.fetch_add(n, Ordering::Relaxed);
}

/// The hash of a module's placement rules and assurances: empty without any. A tenant's
/// placements follow the rules whose hash it recorded (`base:Module.rulesHash`).
pub fn rules_hash(m: &Module) -> String {
    if m.placements.is_empty() && m.assurances.is_empty() {
        return String::new();
    }
    // the rooms too: a rule's `@path` and the circle of an `excludes` depend on them
    let v = serde_json::json!({ "placements": m.placements, "assurances": m.assurances, "rooms": m.rooms });
    hex::encode(sha2::Sha256::digest(v.to_string().as_bytes()))
}

/// What a rule does with an object in a rules run: take back what it no longer holds (as far as
/// the object keeps a room), or everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Withdraw,
    Full,
}

fn upgrade_pending(module: &str) -> BaseError {
    BaseError::conflict(
        "module.upgrade_pending",
        "the module's placement rules changed and are being applied in this tenant, or one of its assurances failed",
    )
    .with("module", module.to_string())
    .hint("retry later; the operator sees the state of the rules run in the module sync")
}

fn placement_denied(rule: &Rule, art: Art, room: Uuid) -> BaseError {
    BaseError::conflict("placement.denied", "the module's carrier lacks a right a placement rule needs")
        .with("rule", rule.qualified())
        .with("art", art.as_str())
        .with("room", room.to_string())
        .hint("the module's carrier profiles need this right; tell the module's maintainer")
}

fn no_target(rule: &Rule, id: Uuid) -> BaseError {
    BaseError::conflict("placement.no_target", "a placement rule holds, but its target names no room")
        .with("rule", rule.qualified())
        .with("id", id.to_string())
}

/// The modules of rules and assurances that take part in orders of the tenant, and those whose
/// rules are pending (changed, not yet applied).
pub(crate) struct RuleState {
    pub ready: BTreeSet<String>,
    pub pending: BTreeSet<String>,
}

/// What the `excludes` check of an assurance reads once per order or batch.
#[derive(Debug, Default)]
pub(crate) struct Scope {
    /// The rooms the assurance's module declares (in the tree).
    module_rooms: BTreeSet<Uuid>,
    /// Profiles of the module assigned with `profileRooms`, with the rooms their rights act at.
    fixed: Vec<(String, Vec<Uuid>)>,
}

/// Whether module `m`'s rules recorded in a tenant (`recorded`) are the catalog's.
pub(crate) fn recorded_is_current(m: &Module, recorded: Option<&str>) -> bool {
    rules_hash(m) == recorded.unwrap_or_default()
}

impl Exec<'_> {
    /// Which modules' rules take part (active in the tenant, rules applied) and which wait.
    pub(crate) async fn rule_state(&self) -> Result<RuleState> {
        let ix = self.m.rules();
        let mut out = RuleState { ready: BTreeSet::new(), pending: BTreeSet::new() };
        let names: Vec<String> = ix.modules().into_iter().filter(|m| !self.ctx.inactive.contains(*m)).map(str::to_string).collect();
        if names.is_empty() {
            return Ok(out);
        }
        let recorded: HashMap<String, Option<String>> =
            crate::rules_run::recorded_hashes(self.tx, self.m, self.tenant(), Some(&names)).await?.into_iter().collect();
        for n in names {
            let Some(m) = self.m.catalog.modules.iter().find(|m| m.name == n) else {
                continue;
            };
            // no record: the module was never synced into the tenant (its types are not in use)
            match recorded.get(&n) {
                Some(h) if recorded_is_current(m, h.as_deref()) => {
                    out.ready.insert(n);
                }
                Some(_) => {
                    out.pending.insert(n);
                }
                None => {}
            }
        }
        Ok(out)
    }

    /// The current types of objects (deleted ones included, by their last types).
    async fn types_of_many(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, BTreeSet<String>>> {
        let mut out: HashMap<Uuid, BTreeSet<String>> = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        for r in self
            .tx
            .query(
                "SELECT object_id, type_name FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL",
                &[&self.tenant(), &ids],
            )
            .await
            .map_err(db)?
        {
            out.entry(r.get(0)).or_default().insert(r.get(1));
        }
        Ok(out)
    }

    /// The live objects at end `e` of object `id`.
    pub(crate) async fn at_end(&self, e: &EndRef, id: Uuid) -> Result<Vec<Uuid>> {
        let def = self.m.ref_def(&e.reference).ok_or_else(|| BaseError::internal("unknown reference of a rule"))?;
        let (this, other) = e.columns();
        let sql = format!(
            "SELECT x.{other} FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{other} AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.{this}=$2 AND x.valid_to IS NULL ORDER BY x.{other}",
            ref_table(def)
        );
        let mut out: Vec<Uuid> = self.tx.query(&sql, &[&self.tenant(), &id]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        out.dedup();
        Ok(out)
    }

    /// The objects holding end `e` that link (or linked until this order) to `id` at its other side.
    async fn holders_towards(&self, e: &EndRef, id: Uuid) -> Result<Vec<Uuid>> {
        let def = self.m.ref_def(&e.reference).ok_or_else(|| BaseError::internal("unknown reference of a rule"))?;
        let (this, other) = e.columns();
        let sql = format!(
            "SELECT DISTINCT {this} FROM {} WHERE tenant_id=$1 AND {other}=$2 AND (valid_to IS NULL OR valid_to=$3)",
            ref_table(def)
        );
        Ok(self.tx.query(&sql, &[&self.tenant(), &id, &self.txn]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// The room of module `module` declared with `path`.
    async fn module_room(&self, module: &str, path: &str) -> Result<Uuid> {
        let key = crate::tenant::room_key(module, path);
        self.tx
            .query_opt("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name=$2", &[&self.tenant(), &key])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| {
                BaseError::not_found("room.unknown", "a room the module declares does not exist in this tenant")
                    .with("module", module.to_string())
                    .with("room", path.to_string())
            })
    }

    /// The rooms an expression of `rule` names for object `id`.
    async fn rooms_of(&self, rule: &Rule, e: &RoomExpr, id: Uuid) -> Result<BTreeSet<Uuid>> {
        Ok(self.reached_rooms(rule, e, id).await?.unwrap_or_default())
    }

    /// Like [`Self::rooms_of`], but `None` for a step whose first end reaches objects of which
    /// none carries the type of the second end (an attached type declaring it, say): the rule
    /// then counts as not holding, as without the link.
    async fn reached_rooms(&self, rule: &Rule, e: &RoomExpr, id: Uuid) -> Result<Option<BTreeSet<Uuid>>> {
        Ok(Some(match e {
            RoomExpr::Room(p) => [self.module_room(&rule.module, p).await?].into(),
            RoomExpr::End(x) => self.at_end(x, id).await?.into_iter().collect(),
            RoomExpr::Step(a, via, b) => {
                let mut out = BTreeSet::new();
                let mut carried = false;
                let reached = self.at_end(a, id).await?;
                for &x in &reached {
                    // a reached object without the type of the second end is passed over; one
                    // with it but without a room there stops the order
                    let ts = types_of(self.tx, self.tenant(), x, None).await?;
                    if !self.m.set_is_a(ts.keys(), via) {
                        continue;
                    }
                    carried = true;
                    let rooms = self.at_end(b, x).await?;
                    if rooms.is_empty() {
                        return Err(no_target(rule, id).with("via", x.to_string()));
                    }
                    out.extend(rooms);
                }
                if !carried && !reached.is_empty() {
                    return Ok(None);
                }
                out
            }
        }))
    }

    /// Does the rule's trigger hold for object `id`?
    async fn rule_holds(&self, rule: &Rule, id: Uuid) -> Result<bool> {
        match &rule.trigger {
            Trigger::End(e) => Ok(!self.at_end(e, id).await?.is_empty()),
            Trigger::Attr { table_type, attr } => {
                let def = self.m.require_type(table_type)?;
                let sql = format!(
                    "SELECT to_jsonb({}) FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                    col(attr),
                    type_table(def)
                );
                let v: Option<Value> = self.tx.query_opt(&sql, &[&self.tenant(), &id]).await.map_err(db)?.and_then(|r| r.get(0));
                let Some(v) = v.filter(|v| !v.is_null()) else {
                    return Ok(false);
                };
                if rule.def.is.is_empty() {
                    return Ok(true);
                }
                Ok(rule
                    .def
                    .is
                    .iter()
                    .any(|w| w == &v || (w.as_f64().is_some() && w.as_f64() == v.as_f64()) || (w.is_string() && w.as_str() == v.as_str())))
            }
        }
    }

    /// The placements of `id` with origin `origin`.
    async fn placed_by(&self, id: Uuid, origin: &str) -> Result<BTreeSet<Uuid>> {
        Ok(self.placements(id).await?.into_iter().filter(|(_, o)| o == origin).map(|(r, _)| r).collect())
    }

    /// The carrier of a rule's module (its first) may put object `id` with types `types` into
    /// `room`: the room exists, lies on the object's side of the boundary of park and personal
    /// rooms (settings never leave the person's own room), and the carrier
    /// has `place` there on `*` or on one original type of the object it reads (as
    /// [`crate::Store::placing_right`] decides it), without a block on any type.
    async fn rule_may_place(&self, rule: &Rule, id: Uuid, room: Uuid, carrier: &Ctx, types: &BTreeMap<String, bool>) -> Result<()> {
        let tenant = self.tenant();
        self.tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR SHARE", &[&tenant, &room]).await.map_err(db)?;
        let alive = self
            .tx
            .query_opt(
                "SELECT 1 FROM object_state s JOIN object_type t ON t.tenant_id=s.tenant_id AND t.object_id=s.object_id AND t.type_name='base:Room' AND t.valid_to IS NULL AND t.deleted_at IS NULL \
                 WHERE s.tenant_id=$1 AND s.object_id=$2 AND s.valid_to IS NULL AND s.deleted_at IS NULL",
                &[&tenant, &room],
            )
            .await
            .map_err(db)?
            .is_some();
        if !alive {
            return Err(no_target(rule, id).with("room", room.to_string()));
        }
        self.rule_keeps_boundary(rule, id, room).await?;
        self.check_settings_personal(&[room], types.keys()).await?;
        let to = self.parks_of_rooms(&[room]).await?;
        for module in &to {
            if let Some(t) = types.keys().find(|t| !self.m.allowed_in_park(module, t)) {
                return Err(BaseError::conflict("park.type_not_allowed", "the module does not keep this type in its park room")
                    .with("module", module.clone())
                    .with("type", t.clone()));
            }
        }
        let path = anc_path(self.tx, tenant, room).await?;
        let places = one(&path);
        for t in types.keys() {
            for a in self.m.ancestors(t) {
                if matches!(carrier.subject.decide(Art::Place, &a.name, &places), Decision::Blocked { .. }) {
                    return Err(placement_denied(rule, Art::Place, room));
                }
            }
        }
        // `place` there on `*` or on one original type of the object the carrier reads; types
        // attached later (by other modules) and facets go along
        if self.placing_right(carrier, Art::Place, id, &places, types, self.fresh_for_rule(id)).await?.is_some() {
            return Err(placement_denied(rule, Art::Place, room));
        }
        Ok(())
    }

    /// A rule does not put object `id` into `room` across the boundary of park and personal
    /// rooms (`room.park_boundary`). An object in a person's own room never gets here: the rule
    /// passes it over (see [`Self::apply_rule`]).
    async fn rule_keeps_boundary(&self, rule: &Rule, id: Uuid, room: Uuid) -> Result<()> {
        let (from, to) = (self.zones_of_objects(&[id]).await?, self.zones_of_rooms(&[room]).await?);
        if from != to {
            return Err(BaseError::conflict("room.park_boundary", "an object does not cross between the tree and a park room")
                .with("id", id.to_string())
                .with("rule", rule.qualified()));
        }
        Ok(())
    }

    /// How an object stands to this order when a rule's carrier moves it: one created in it
    /// carries only types of its first version, but `create` never serves the carrier as `place`.
    fn fresh_for_rule(&self, id: Uuid) -> crate::drones::Fresh {
        if self.new_objects.contains(&id) { crate::drones::Fresh::Created } else { crate::drones::Fresh::No }
    }

    /// Bring the placements of rule `rule` for object `id` to what it asks for now.
    pub(crate) async fn apply_rule(&mut self, rule: &Rule, id: Uuid, carrier: &Ctx, mode: Mode) -> Result<()> {
        match state_of(self.tx, self.tenant(), id, None).await? {
            Some(st) if st.deleted.is_none() => {}
            _ => return Ok(()),
        }
        // an object in a person's own room stays private: no rule places or moves it (nor the
        // room at its end), and the order goes on
        if !self.personal_of_objects(&[id]).await?.is_empty() {
            return Ok(());
        }
        let types = types_of(self.tx, self.tenant(), id, None).await?;
        let carries = self.m.set_is_a(types.keys(), &rule.def.type_name);
        let mut holds = carries && self.rule_holds(rule, id).await?;
        if rule.reparent {
            if mode == Mode::Withdraw || !carries {
                return Ok(());
            }
            return self.apply_reparent(rule, id, holds, carrier).await;
        }
        let want: BTreeSet<Uuid> = if holds {
            match self.reached_rooms(rule, &rule.target, id).await {
                // the step reaches no object of the second end's type: as without the link
                Ok(None) => {
                    holds = false;
                    BTreeSet::new()
                }
                Ok(Some(w)) if !w.is_empty() => w,
                Ok(_) | Err(_) if mode == Mode::Withdraw => return Ok(()),
                Ok(_) => return Err(no_target(rule, id)),
                Err(e) => return Err(e),
            }
        } else {
            BTreeSet::new()
        };
        let have = self.placed_by(id, &rule.origin).await?;
        let leave: BTreeSet<Uuid> = match (&rule.leave, holds, mode) {
            (Some(l), true, Mode::Full) => {
                let mine: BTreeSet<Uuid> = self.placements(id).await?.into_iter().filter(|(_, o)| o.is_empty()).map(|(r, _)| r).collect();
                self.rooms_of(rule, l, id).await?.into_iter().filter(|r| mine.contains(r) && !want.contains(r)).collect()
            }
            _ => BTreeSet::new(),
        };
        let add: Vec<Uuid> = if mode == Mode::Full { want.difference(&have).copied().collect() } else { vec![] };
        let drop: Vec<Uuid> = have.difference(&want).copied().collect();
        if add.is_empty() && drop.is_empty() && leave.is_empty() {
            return Ok(());
        }
        // a rule takes no object into a protected area and none out of one: it passes the object
        // over until the protection is lifted (the fallback room counts where it may be needed)
        let mut rooms: Vec<Uuid> = add.iter().chain(&drop).chain(&leave).copied().collect();
        if !drop.is_empty()
            && let Some(fb) = &rule.fallback
            && let Ok(fb) = self.module_room(&rule.module, fb).await
        {
            rooms.push(fb);
        }
        if let Some(p) = self.rule_protected(carrier, &rooms).await? {
            return self.defer_rule(rule, id, p).await;
        }
        self.lock_placing(&[id]).await?;
        if !add.is_empty() && !self.store.readable_on(self.tx, carrier, id).await? {
            return Err(placement_denied(rule, Art::Read, add[0]));
        }
        let mut moved = 0u64;
        for room in &add {
            self.rule_may_place(rule, id, *room, carrier, &types).await?;
            self.add_placement(id, *room, &rule.origin).await?;
        }
        for room in &drop {
            let rest = self.placements(id).await?.into_iter().filter(|(r, o)| !(*r == *room && *o == rule.origin)).count();
            if rest == 0 {
                if mode == Mode::Withdraw {
                    // the object would lie nowhere: the full pass decides (fallback)
                    continue;
                }
                let Some(fb) = &rule.fallback else {
                    return Err(BaseError::conflict(
                        "placement.last_room",
                        "the rule's placement would be the object's last one, and the rule names no fallback room",
                    )
                    .with("rule", rule.qualified())
                    .with("id", id.to_string()));
                };
                let fb = self.module_room(&rule.module, fb).await?;
                self.rule_may_place(rule, id, fb, carrier, &types).await?;
                if self.add_placement(id, fb, "").await? {
                    moved += 1;
                }
            }
            self.close_placement(id, *room, &rule.origin).await?;
        }
        for room in &leave {
            let path = anc_path(self.tx, self.tenant(), *room).await?;
            let places = one(&path);
            // `remove` there on `*` or on one original type of the object the carrier reads (types
            // attached later and facets go along); a block on any type of the object still stops it
            for t in types.keys() {
                for a in self.m.ancestors(t) {
                    if matches!(carrier.subject.decide(Art::Remove, &a.name, &places), Decision::Blocked { .. }) {
                        return Err(placement_denied(rule, Art::Remove, *room));
                    }
                }
            }
            if self.placing_right(carrier, Art::Remove, id, &places, &types, self.fresh_for_rule(id)).await?.is_some() {
                return Err(placement_denied(rule, Art::Remove, *room));
            }
            if self.close_placement(id, *room, "").await? {
                moved += 1;
            }
        }
        self.bump_moved(moved);
        self.touched.insert(id);
        for p in self.parts_of(id).await? {
            self.sync_whole(p).await?;
        }
        Ok(())
    }

    /// Count placements of ordinary origin a rule made or ended (those of rule and whole origins
    /// count where they are written).
    fn bump_moved(&self, n: u64) {
        if n > 0 {
            self.moved.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// A rule `reparent` for object `id`: while it holds, the room at the end `room` hangs under
    /// the target; once it no longer holds, a room still hanging there goes to the fallback.
    async fn apply_reparent(&mut self, rule: &Rule, id: Uuid, mut holds: bool, carrier: &Ctx) -> Result<()> {
        let Some(end) = &rule.room else { return Ok(()) };
        let Some(room) = self.at_end(end, id).await?.into_iter().next() else {
            return Ok(());
        };
        // a room in a person's own room stays there: passed over, as the object itself
        if !self.personal_of_rooms(&[room]).await?.is_empty() {
            return Ok(());
        }
        let targets = match self.reached_rooms(rule, &rule.target, id).await {
            Ok(Some(t)) => t,
            // the step reaches no object of the second end's type: as without the link
            Ok(None) => {
                holds = false;
                BTreeSet::new()
            }
            Err(e) if holds => return Err(e),
            Err(_) => BTreeSet::new(),
        };
        let fallback = match (&rule.fallback, holds) {
            (Some(fb), false) => Some(self.module_room(&rule.module, fb).await?),
            _ => None,
        };
        // where the room goes, given its parent now (`None`: it stays)
        let decide = |parent: Option<Uuid>| -> Result<Option<Uuid>> {
            if holds {
                let Some(t) = targets.iter().next().copied() else {
                    return Err(no_target(rule, id));
                };
                Ok((parent != Some(t)).then_some(t))
            } else {
                Ok(match parent {
                    Some(p) if targets.contains(&p) => fallback,
                    _ => None,
                })
            }
        };
        if decide(self.parent_of_room(room).await?)?.is_none() {
            return Ok(());
        }
        // the tree lock before the room's row, then the parent again: a move that committed
        // meanwhile counts
        self.lock_room_tree().await?;
        let parent = self.parent_of_room(room).await?;
        let Some(to) = decide(parent)? else {
            return Ok(());
        };
        if room == self.ctx.root || room == to {
            return Err(BaseError::invalid("room.cycle", "rooms must form a tree")
                .with("room", room.to_string())
                .with("rule", rule.qualified()));
        }
        // a protected room (itself or below one) is never moved by a rule, and no room is moved
        // into a protected one: passed over until the protection is lifted
        let from = anc_path(self.tx, self.tenant(), room).await?;
        let into = anc_path(self.tx, self.tenant(), to).await?;
        if let Some(p) = self.rule_protected_paths(carrier, &[from, into]) {
            return self.defer_rule(rule, id, p).await;
        }
        if !self.store.readable_on(self.tx, carrier, id).await? {
            return Err(placement_denied(rule, Art::Read, room));
        }
        self.lock_placing(&[room]).await?;
        let tenant = self.tenant();
        let alive = self
            .tx
            .query_opt(
                "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                &[&tenant, &to],
            )
            .await
            .map_err(db)?
            .is_some();
        if !alive {
            return Err(no_target(rule, id).with("room", to.to_string()));
        }
        let (from, into) = (self.parks_of_rooms(&[room]).await?, self.parks_of_rooms(&[to]).await?);
        if from != into {
            return Err(BaseError::conflict("room.park_boundary", "a room does not cross between the tree and a park room")
                .with("id", room.to_string())
                .with("rule", rule.qualified()));
        }
        let (_, places) = self.live(room).await?;
        if !carrier.subject.may(Art::Remove, ROOM, &places) {
            return Err(placement_denied(rule, Art::Remove, parent.unwrap_or_default()));
        }
        let path = anc_path(self.tx, tenant, to).await?;
        if !carrier.subject.may(Art::Place, ROOM, &one(&path)) {
            return Err(placement_denied(rule, Art::Place, to));
        }
        if path.contains(&room) {
            return Err(BaseError::invalid("room.cycle", "rooms must form a tree")
                .with("room", room.to_string())
                .with("rule", rule.qualified()));
        }
        self.reparent(room, to).await?;
        self.bump_moved(1);
        Ok(())
    }

    /// The protected room that one of `rooms` (or a room above it) is, for the rule's carrier.
    async fn rule_protected(&self, carrier: &Ctx, rooms: &[Uuid]) -> Result<Option<Uuid>> {
        if carrier.subject.protected.is_empty() {
            return Ok(None);
        }
        let mut paths = vec![];
        for r in rooms {
            paths.push(anc_path(self.tx, self.tenant(), *r).await?);
        }
        Ok(self.rule_protected_paths(carrier, &paths))
    }

    /// The protected room on one of `paths` (rooms with their ancestors), for the rule's carrier.
    fn rule_protected_paths(&self, carrier: &Ctx, paths: &[Vec<Uuid>]) -> Option<Uuid> {
        paths.iter().find_map(|p| carrier.subject.protecting(Art::Place, &one(p)))
    }

    /// Pass object `id` over for rule `rule`: a move would go into or out of the protected area
    /// of `room`. Noted in `rules_deferred`; the order that lifts the protection of `room` applies
    /// the rules to the object again.
    async fn defer_rule(&self, rule: &Rule, id: Uuid, room: Uuid) -> Result<()> {
        self.defer_origin(&rule.qualified(), id, room).await
    }

    /// Like [`Self::defer_rule`] for the rule named `rule` (also one its module no longer has).
    async fn defer_origin(&self, rule: &str, id: Uuid, room: Uuid) -> Result<()> {
        tracing::info!(rule = %rule, room = %room, object = %id, "a placement rule passed over an object at a protected room");
        self.tx
            .execute(
                "INSERT INTO rules_deferred (tenant_id, room_id, object_id) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
                &[&self.tenant(), &room, &id],
            )
            .await
            .map_err(db)?;
        Ok(())
    }

    /// The parent of a room (its ordinary placement).
    async fn parent_of_room(&self, room: Uuid) -> Result<Option<Uuid>> {
        Ok(self.placements(room).await?.into_iter().find(|(_, o)| o.is_empty()).map(|(r, _)| r))
    }

    /// The context of the first carrier of `module` (rules act as it).
    pub(crate) async fn carrier_ctx(&self, module: &str) -> Result<Ctx> {
        let m = self.m.catalog.modules.iter().find(|m| m.name == module).ok_or_else(|| BaseError::internal("unknown module of a rule"))?;
        let Some(c) = m.carriers.first() else {
            return Err(BaseError::invalid(
                "module.no_carrier",
                "placement rules act as a carrier of their module, and the module has none",
            )
            .with("module", module.to_string()));
        };
        let account = self.store.module_carrier_on(self.tx, self.tenant(), module, &c.name).await?;
        let mut ctx = self.store.ctx_on(self.tx, self.tenant(), account).await?;
        ctx.order = self.ctx.order.clone();
        ctx.order.holder = Some(self.ctx.order.holder.unwrap_or(self.ctx.me()));
        ctx.order.as_module = true;
        Ok(ctx)
    }

    /// The end of an order: evaluate the rules for what it wrote, then check the assurances.
    /// `lifecycle`: the order runs lifecycle hooks or a rules run (no gate for waiting modules).
    /// Room and object ids in an error that the caller may not read are left out of it.
    pub(crate) async fn settle_rules(&mut self, lifecycle: bool) -> Result<()> {
        match self.settle_rules_inner(lifecycle).await {
            Ok(()) => Ok(()),
            Err(e) => Err(self.hide_unreadable(e).await),
        }
    }

    /// Leave out the ids an error of the rules names (`room`, `id`, `via`) that the caller may
    /// not read.
    async fn hide_unreadable(&self, mut e: BaseError) -> BaseError {
        if self.ctx.subject.kernel() {
            return e;
        }
        for key in ["room", "id", "via"] {
            let Some(id) = e.params.get(key).and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()) else {
                continue;
            };
            let shown = self.new_objects.contains(&id) || matches!(self.store.readable_on(self.tx, &*self.ctx, id).await, Ok(true));
            if !shown {
                e.params.remove(key);
            }
        }
        e
    }

    /// The objects the rules and assurances look at: those the order wrote or created, and those
    /// at a lookup end of a link it made or ended.
    fn rule_candidates(&self) -> Vec<Uuid> {
        self.touched.iter().chain(self.new_objects.iter()).chain(self.ends.iter()).copied().collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// Whether a rule or an assurance looks at an object with types `ts`.
    fn rules_look_at(&self, ts: &BTreeSet<String>) -> bool {
        let ix = self.m.rules();
        ix.rules
            .iter()
            .any(|r| self.m.set_is_a(ts, &r.def.type_name) || r.remote_steps().iter().any(|(_, via, _)| self.m.set_is_a(ts, via)))
            || (!ix.assurances.is_empty()
                && (ix.assurances.iter().any(|a| self.m.set_is_a(ts, &a.def.per))
                    || [ROOM, ASSIGNMENT, GROUP_MEMBERSHIP, super::grants::GROUP].iter().any(|t| ts.contains(*t))))
    }

    async fn settle_rules_inner(&mut self, lifecycle: bool) -> Result<()> {
        let m: &Model = self.m;
        let ix = m.rules();
        if ix.is_empty() {
            return Ok(());
        }
        let cand = self.rule_candidates();
        if cand.is_empty() {
            return Ok(());
        }
        let types = self.types_of_many(&cand).await?;
        // an order that writes nothing a rule or an assurance looks at is done here
        if self.detached.is_empty() && !types.values().any(|ts| self.rules_look_at(ts)) {
            return Ok(());
        }
        let state = self.rule_state().await?;
        if state.ready.is_empty() && state.pending.is_empty() {
            return Ok(());
        }
        // writers of a module whose rules wait for their run are turned away, and so are writers
        // of objects its rules look at (also of another module's types): the run does not go
        // back over what it already passed
        if !lifecycle && !self.ctx.subject.kernel() && !state.pending.is_empty() {
            for ts in types.values() {
                if let Some(t) = ts.iter().find(|t| state.pending.contains(Model::module_of(t))) {
                    return Err(upgrade_pending(Model::module_of(t)));
                }
                if let Some(r) = ix.rules.iter().find(|r| {
                    state.pending.contains(&r.module)
                        && (m.set_is_a(ts, &r.def.type_name) || r.remote_steps().iter().any(|(_, via, _)| m.set_is_a(ts, via)))
                }) {
                    return Err(upgrade_pending(&r.module));
                }
            }
        }
        let rules: Vec<&Rule> = ix.rules.iter().filter(|r| state.ready.contains(&r.module)).collect();
        let mut work: BTreeSet<(usize, Uuid)> = BTreeSet::new();
        if !rules.is_empty() {
            // objects holding placements of a rule (they may have lost the rule's type)
            let held: Vec<(Uuid, String)> = self
                .tx
                .query("SELECT DISTINCT object_id, origin FROM object_room WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND origin LIKE 'rule:%'", &[&self.tenant(), &cand])
                .await
                .map_err(db)?
                .iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect();
            for (i, r) in rules.iter().enumerate() {
                for (id, ts) in &types {
                    if m.set_is_a(ts, &r.def.type_name) {
                        work.insert((i, *id));
                    }
                }
                // a far object of a step whose second end the order linked or unlinked (or that
                // it deleted): the objects reaching it
                for (a, via, b) in r.remote_steps() {
                    let far: Vec<Uuid> = types.iter().filter(|(_, ts)| m.set_is_a(*ts, via)).map(|(id, _)| *id).collect();
                    for x in self.end_changed(b, &far).await? {
                        for o in self.holders_towards(a, x).await? {
                            work.insert((i, o));
                        }
                    }
                }
                for (id, origin) in &held {
                    if *origin == r.origin {
                        work.insert((i, *id));
                    }
                }
            }
        }
        let mut carriers: HashMap<String, Ctx> = HashMap::new();
        for (i, id) in work {
            let r = rules[i];
            if !carriers.contains_key(&r.module) {
                let c = self.carrier_ctx(&r.module).await?;
                carriers.insert(r.module.clone(), c);
            }
            let c = carriers.get(&r.module).cloned().expect("just loaded");
            self.apply_rule(r, id, &c, Mode::Full).await?;
        }
        // the assurances see the state after the rules: a room a rule hung elsewhere counts
        let after = self.rule_candidates();
        let types = if after.len() == cand.len() { types } else { self.types_of_many(&after).await? };
        self.check_assurances(&state, &types).await
    }

    /// Of the objects `ids`, those whose end `e` the order linked or unlinked, or that it deleted.
    async fn end_changed(&self, e: &EndRef, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let def = self.m.ref_def(&e.reference).ok_or_else(|| BaseError::internal("unknown reference of a rule"))?;
        let (this, _) = e.columns();
        let sql = format!(
            "SELECT {this} FROM {} WHERE tenant_id=$1 AND {this} = ANY($2) AND (valid_from=$3 OR valid_to=$3) \
             UNION SELECT object_id FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_from=$3 AND deleted_at IS NOT NULL",
            ref_table(def)
        );
        Ok(self.tx.query(&sql, &[&self.tenant(), &ids, &self.txn]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// The rooms whose subtree or ancestors an order's change of rights or rooms reaches: rooms
    /// it hung elsewhere (or into the tree), the rooms of assignments it wrote, and the rooms of
    /// the assignments of a group whose members it changed (and of the groups above it). A room
    /// whose attributes alone changed reaches nothing.
    async fn changed_rooms(&self, types: &HashMap<Uuid, BTreeSet<String>>) -> Result<BTreeSet<Uuid>> {
        let tenant = self.tenant();
        let mut rooms = BTreeSet::new();
        let mut groups: Vec<Uuid> = vec![];
        let written: Vec<Uuid> =
            types.iter().filter(|(id, ts)| ts.contains(ROOM) && !self.new_objects.contains(*id)).map(|(id, _)| *id).collect();
        if !written.is_empty()
            && let Some(def) = self.m.ref_def(super::ROOM_PARENT)
        {
            for r in self
                .tx
                .query(
                    &format!(
                        "SELECT DISTINCT a_id FROM {} WHERE tenant_id=$1 AND a_id = ANY($2) AND (valid_from=$3 OR valid_to=$3)",
                        ref_table(def)
                    ),
                    &[&tenant, &written, &self.txn],
                )
                .await
                .map_err(db)?
            {
                rooms.insert(r.get(0));
            }
        }
        for (id, ts) in types {
            if ts.contains(ASSIGNMENT) {
                for r in self.tx.query("SELECT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND origin='' AND (valid_to IS NULL OR valid_to=$3)", &[&tenant, id, &self.txn]).await.map_err(db)? {
                    rooms.insert(r.get(0));
                }
            }
            if ts.contains(GROUP_MEMBERSHIP) {
                let def = self.m.ref_def(MEMBERSHIP_GROUP).ok_or_else(|| BaseError::internal("catalog lacks the membership's group"))?;
                for r in self
                    .tx
                    .query(
                        &format!(
                            "SELECT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND (valid_to IS NULL OR valid_to=$3)",
                            ref_table(def)
                        ),
                        &[&tenant, id, &self.txn],
                    )
                    .await
                    .map_err(db)?
                {
                    groups.push(r.get(0));
                }
            }
            if ts.contains(super::grants::GROUP) {
                groups.push(*id);
            }
        }
        if !groups.is_empty() {
            let up = self.groups_up(&groups).await?;
            for r in self
                .tx
                .query("SELECT room_id FROM room_grant WHERE tenant_id=$1 AND holder = ANY($2)", &[&tenant, &up])
                .await
                .map_err(db)?
            {
                rooms.insert(r.get(0));
            }
        }
        Ok(rooms)
    }

    /// The groups and the groups they are members of, transitively.
    async fn groups_up(&self, start: &[Uuid]) -> Result<Vec<Uuid>> {
        let member =
            ref_table(self.m.ref_def(MEMBERSHIP_MEMBER).ok_or_else(|| BaseError::internal("catalog lacks the membership's member"))?);
        let group = ref_table(self.m.ref_def(MEMBERSHIP_GROUP).ok_or_else(|| BaseError::internal("catalog lacks the membership's group"))?);
        let sql = format!(
            "WITH RECURSIVE c(id) AS (SELECT unnest($2::uuid[]) UNION \
             SELECT g.b_id FROM c JOIN {member} mm ON mm.tenant_id=$1 AND mm.b_id=c.id AND mm.valid_to IS NULL \
             JOIN {group} g ON g.tenant_id=$1 AND g.a_id=mm.a_id AND g.valid_to IS NULL \
             JOIN object_state s ON s.tenant_id=$1 AND s.object_id=mm.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL) SELECT id FROM c"
        );
        Ok(self.tx.query(&sql, &[&self.tenant(), &start]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// The holders and everyone in them: members of groups, transitively.
    async fn members_down(&self, start: &[Uuid]) -> Result<BTreeSet<Uuid>> {
        if start.is_empty() {
            return Ok(BTreeSet::new());
        }
        let member =
            ref_table(self.m.ref_def(MEMBERSHIP_MEMBER).ok_or_else(|| BaseError::internal("catalog lacks the membership's member"))?);
        let group = ref_table(self.m.ref_def(MEMBERSHIP_GROUP).ok_or_else(|| BaseError::internal("catalog lacks the membership's group"))?);
        let sql = format!(
            "WITH RECURSIVE c(id) AS (SELECT unnest($2::uuid[]) UNION \
             SELECT mm.b_id FROM c JOIN {group} g ON g.tenant_id=$1 AND g.b_id=c.id AND g.valid_to IS NULL \
             JOIN {member} mm ON mm.tenant_id=$1 AND mm.a_id=g.a_id AND mm.valid_to IS NULL \
             JOIN object_state s ON s.tenant_id=$1 AND s.object_id=g.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL) SELECT id FROM c"
        );
        Ok(self.tx.query(&sql, &[&self.tenant(), &start]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// Check the assurances for the objects of their types the order created or whose ends of
    /// the assurance it linked or unlinked, and for those whose rooms its changes of rooms and
    /// rights reach. Assurances of a module whose rules run is still to come or going on count
    /// too (so that the run does not miss what orders change meanwhile), unless the module is
    /// held for a broken assurance (then the next run checks the whole stock again).
    async fn check_assurances(&mut self, state: &RuleState, types: &HashMap<Uuid, BTreeSet<String>>) -> Result<()> {
        let m: &Model = self.m;
        let list: Vec<&Assurance> =
            m.rules().assurances.iter().filter(|a| state.ready.contains(&a.module) || state.pending.contains(&a.module)).collect();
        if list.is_empty() {
            return Ok(());
        }
        let changed = self.changed_rooms(types).await?;
        let mut todo: BTreeSet<(usize, Uuid)> = BTreeSet::new();
        for (i, a) in list.iter().enumerate() {
            let ids: Vec<Uuid> = types.iter().filter(|(_, ts)| m.set_is_a(*ts, &a.def.per)).map(|(id, _)| *id).collect();
            if ids.is_empty() {
                continue;
            }
            for id in ids.iter().filter(|id| self.new_objects.contains(*id)) {
                todo.insert((i, *id));
            }
            for e in [Some(&a.room), a.requires.as_ref(), a.excludes.as_ref()].into_iter().flatten() {
                for id in self.end_changed(e, &ids).await? {
                    todo.insert((i, id));
                }
            }
        }
        if changed.is_empty() && todo.is_empty() {
            return Ok(());
        }
        // one change of rooms and rights at a time per tenant: the checks below see what an order
        // that committed meanwhile changed
        self.lock_room_tree().await?;
        let waiting: Vec<String> = list
            .iter()
            .filter(|a| state.pending.contains(&a.module))
            .map(|a| a.module.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let held: BTreeSet<String> = if waiting.is_empty() {
            BTreeSet::new()
        } else {
            self.tx
                .query(
                    "SELECT module FROM module_held WHERE tenant_id=$1 AND catalog=$2 AND module = ANY($3)",
                    &[&self.tenant(), &self.store.gate.catalog, &waiting],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect()
        };
        // the rights of assignments this order placed or moved
        self.settle_room_grant().await?;
        if !changed.is_empty() {
            let rooms: Vec<Uuid> = changed.into_iter().collect();
            for (i, a) in list.iter().enumerate() {
                if held.contains(&a.module) {
                    continue;
                }
                let def = self.m.ref_def(&a.room.reference).ok_or_else(|| BaseError::internal("unknown reference of an assurance"))?;
                let (this, other) = a.room.columns();
                let sql = format!(
                    "SELECT l.{this} FROM {t} l JOIN room_anc x ON x.tenant_id=l.tenant_id AND x.room_id=l.{other} AND x.anc_id = ANY($2) WHERE l.tenant_id=$1 AND l.valid_to IS NULL \
                     UNION SELECT l.{this} FROM {t} l JOIN room_anc x ON x.tenant_id=l.tenant_id AND x.anc_id=l.{other} AND x.room_id = ANY($2) WHERE l.tenant_id=$1 AND l.valid_to IS NULL",
                    t = ref_table(def)
                );
                for r in self.tx.query(&sql, &[&self.tenant(), &rooms]).await.map_err(db)? {
                    todo.insert((i, r.get(0)));
                }
            }
        }
        let mut scopes: HashMap<usize, Scope> = HashMap::new();
        for (i, v) in todo {
            let a = list[i];
            if held.contains(&a.module) {
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(e) = scopes.entry(i) {
                let s = self.assurance_scope(a).await?;
                e.insert(s);
            }
            self.check_assurance(a, v, &scopes[&i]).await?;
        }
        Ok(())
    }

    /// The assurances of `module` over the objects `ids` (a rules run; under the room tree lock,
    /// like the check at the end of an order).
    pub(crate) async fn assure_batch(&mut self, module: &str, ids: &[Uuid]) -> Result<()> {
        self.lock_room_tree().await?;
        let m: &Model = self.m;
        let types = self.types_of_many(ids).await?;
        for a in m.rules().assurances.iter().filter(|a| a.module == module) {
            let scope = self.assurance_scope(a).await?;
            for id in ids {
                if types.get(id).is_some_and(|ts| m.set_is_a(ts, &a.def.per)) {
                    self.check_assurance(a, *id, &scope).await?;
                }
            }
        }
        Ok(())
    }

    /// What the `excludes` check of assurance `a` reads once: the rooms its module declares, and
    /// the profiles of the module assigned with `profileRooms` with the rooms their rights act at.
    async fn assurance_scope(&self, a: &Assurance) -> Result<Scope> {
        if a.excludes.is_none() {
            return Ok(Scope::default());
        }
        let tenant = self.tenant();
        let paths: Vec<String> =
            self.m.catalog.modules.iter().find(|m| m.name == a.module).map(|m| m.tree_rooms().cloned().collect()).unwrap_or_default();
        let module_rooms: BTreeSet<Uuid> = self
            .tx
            .query("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name = ANY($2)", &[&tenant, &paths])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let profiles: Vec<String> = self
            .tx
            .query(
                "SELECT DISTINCT profile FROM room_grant WHERE tenant_id=$1 AND profile_rooms AND starts_with(profile, $2)",
                &[&tenant, &format!("{}:", a.module)],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut fixed = vec![];
        for p in profiles {
            if let Some(info) = super::grants::profile_info(self.tx, tenant, &p).await? {
                let rooms: Vec<Uuid> = info
                    .rights
                    .iter()
                    .filter(|r| r.sign == i3cm_core::catalog::Sign::Plus)
                    .filter_map(|r| r.room)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                if !rooms.is_empty() {
                    fixed.push((p, rooms));
                }
            }
        }
        Ok(Scope { module_rooms, fixed })
    }

    /// The holders of a profile of the module (`profile`: that one, else any of `prefix`) whose
    /// assignment lies in `rooms`, or that holds it with `profileRooms` and a right of it acts at
    /// one of `rooms`.
    async fn assigned_in(&self, scope: &Scope, profile: Option<&str>, prefix: &str, rooms: &[Uuid]) -> Result<Vec<Uuid>> {
        let tenant = self.tenant();
        let mut out: Vec<Uuid> = self
            .tx
            .query(
                "SELECT DISTINCT holder FROM room_grant WHERE tenant_id=$1 AND room_id = ANY($2) AND NOT profile_rooms \
                 AND CASE WHEN $3::text IS NULL THEN starts_with(profile, $4) ELSE profile=$3 END",
                &[&tenant, &rooms, &profile, &prefix],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let fixed: Vec<String> = scope
            .fixed
            .iter()
            .filter(|(p, at)| profile.is_none_or(|q| q == p.as_str()) && at.iter().any(|r| rooms.contains(r)))
            .map(|(p, _)| p.clone())
            .collect();
        if !fixed.is_empty() {
            for r in self
                .tx
                .query(
                    "SELECT DISTINCT holder FROM room_grant WHERE tenant_id=$1 AND profile_rooms AND profile = ANY($2)",
                    &[&tenant, &fixed],
                )
                .await
                .map_err(db)?
            {
                out.push(r.get(0));
            }
        }
        Ok(out)
    }

    /// Check assurance `a` for object `v` (a live object of its type with a room).
    pub(crate) async fn check_assurance(&self, a: &Assurance, v: Uuid, scope: &Scope) -> Result<()> {
        let tenant = self.tenant();
        match state_of(self.tx, tenant, v, None).await? {
            Some(st) if st.deleted.is_none() => {}
            _ => return Ok(()),
        }
        let Some(room) = self.at_end(&a.room, v).await?.into_iter().next() else {
            return Ok(());
        };
        let violated = |why: &str| {
            BaseError::conflict("assurance.violated", "the order breaks an assurance of a module")
                .with("assurance", a.qualified())
                .with("room", room.to_string())
                .with("id", v.to_string())
                .with("reason", why.to_string())
        };
        if let Some(req) = &a.requires {
            for q in self.at_end(req, v).await? {
                let below = self
                    .tx
                    .query_opt("SELECT 1 FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND anc_id=$3", &[&tenant, &q, &room])
                    .await
                    .map_err(db)?
                    .is_some();
                if !below {
                    return Err(violated("requires"));
                }
            }
        }
        if let (Some(ex), Some(profile)) = (&a.excludes, &a.profile) {
            let prefix = format!("{}:", a.module);
            // holding: an assignment of the profile at the object's room or below it
            let subtree: Vec<Uuid> = self
                .tx
                .query("SELECT room_id FROM room_anc WHERE tenant_id=$1 AND anc_id=$2", &[&tenant, &room])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            let holders = self.assigned_in(scope, Some(profile), &prefix, &subtree).await?;
            if holders.is_empty() {
                return Ok(());
            }
            let holding = self.members_down(&holders).await?;
            for e in self.at_end(ex, v).await? {
                // the circle of the excluded room: the room, everything below it, and its
                // ancestors up to the topmost room the module declares on the way (the root never)
                let mut circle: Vec<Uuid> = self
                    .tx
                    .query("SELECT room_id FROM room_anc WHERE tenant_id=$1 AND anc_id=$2", &[&tenant, &e])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect();
                let ups: Vec<Uuid> = self
                    .tx
                    .query("SELECT anc_id FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND depth > 0 ORDER BY depth", &[&tenant, &e])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get::<_, Uuid>(0))
                    .take_while(|r| *r != self.ctx.root)
                    .collect();
                match ups.iter().rposition(|r| scope.module_rooms.contains(r)) {
                    Some(top) => circle.extend_from_slice(&ups[..=top]),
                    None => circle.extend(ups),
                }
                let reach = self.assigned_in(scope, None, &prefix, &circle).await?;
                let reaching = self.members_down(&reach).await?;
                for x in holding.intersection(&reaching) {
                    if !types_of(self.tx, tenant, *x, None).await?.contains_key(super::grants::GROUP) {
                        return Err(violated("excludes"));
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether the writer is the kernel, or module code acting as a carrier of `module` (an
    /// operation that impersonates it, a schedule, a rule). A token of the carrier's account is
    /// not module code.
    async fn acts_for(&self, module: &str) -> Result<bool> {
        if self.ctx.subject.kernel() {
            return Ok(true);
        }
        if !self.ctx.order.as_module {
            return Ok(false);
        }
        Ok(self
            .tx
            .query_opt(
                "SELECT 1 FROM module_carrier WHERE tenant_id=$1 AND module=$2 AND account=$3",
                &[&self.tenant(), &module, &self.ctx.me()],
            )
            .await
            .map_err(db)?
            .is_some())
    }

    /// Linking or unlinking a room end of a rule or assurance: only the declaring module's carrier
    /// (`placement.end_reserved`).
    pub(crate) async fn check_room_end(&self, reference: &str) -> Result<()> {
        let Some(list) = self.m.rules().reserved.get(reference) else {
            return Ok(());
        };
        for r in list {
            if self.ctx.inactive.contains(&r.module) {
                continue;
            }
            if !self.acts_for(&r.module).await? {
                let mut e = BaseError::conflict("placement.end_reserved", "only the module's carrier sets this room end")
                    .with(if r.kind == "rule" { "rule" } else { "assurance" }, r.name.clone())
                    .with("end", r.end.clone());
                e = e.hint("use the module's operation for this");
                return Err(e);
            }
        }
        Ok(())
    }

    /// Deleting room `room` unlinks the room ends of rules and assurances pointing at it: only
    /// the declaring module's carrier.
    pub(crate) async fn check_room_end_delete(&self, room: Uuid) -> Result<()> {
        for (reference, list) in &self.m.rules().reserved {
            let Some(def) = self.m.ref_def(reference) else {
                continue;
            };
            // the room is at the side of the reference that points at rooms
            let (col_room, col_other) = if def.target.type_name == ROOM { ("b_id", "a_id") } else { ("a_id", "b_id") };
            // only links whose other end still lives: a deleted holder keeps its links for its
            // history, but no longer sets the end
            let linked = self
                .tx
                .query_opt(
                    &format!(
                        "SELECT 1 FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{col_other} AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                         WHERE x.tenant_id=$1 AND x.{col_room}=$2 AND x.valid_to IS NULL LIMIT 1",
                        ref_table(def)
                    ),
                    &[&self.tenant(), &room],
                )
                .await
                .map_err(db)?
                .is_some();
            if !linked {
                continue;
            }
            for r in list {
                if !self.ctx.inactive.contains(&r.module) && !self.acts_for(&r.module).await? {
                    return Err(BaseError::conflict(
                        "placement.end_reserved",
                        "the room is the target of a room end only the module's carrier sets",
                    )
                    .with(if r.kind == "rule" { "rule" } else { "assurance" }, r.name.clone())
                    .with("end", r.end.clone())
                    .with("room", room.to_string()));
                }
            }
        }
        Ok(())
    }

    /// A rules run over objects `ids` for the rules of `module` (see [`crate::rules_run`]). The
    /// context is the module's carrier.
    pub(crate) async fn rules_batch(&mut self, module: &str, ids: &[Uuid], mode: Mode) -> Result<()> {
        let carrier = self.ctx.clone();
        let rules: Vec<Rule> = self.m.rules().rules.iter().filter(|r| r.module == module).cloned().collect();
        let known: BTreeSet<String> = rules.iter().map(|r| r.origin.clone()).collect();
        let prefix = format!("rule:{module}:");
        for id in ids {
            // placements of rules the module no longer has: they end; the last one of an object
            // stays as an ordinary placement
            if mode == Mode::Withdraw {
                self.withdraw_gone(*id, &prefix, &known, &carrier).await?;
            }
            for r in &rules {
                self.apply_rule(r, *id, &carrier, mode).await?;
            }
        }
        Ok(())
    }

    /// End the placements of object `id` by rules the module (origins with `prefix`) no longer
    /// has (`known`: the origins of those it has); the last one of the object stays as an
    /// ordinary placement. One in a protected area (for the module's carrier) is passed over and
    /// noted, as a rule passes over an object there.
    async fn withdraw_gone(&mut self, id: Uuid, prefix: &str, known: &BTreeSet<String>, carrier: &Ctx) -> Result<()> {
        let gone: Vec<(Uuid, String)> =
            self.placements(id).await?.into_iter().filter(|(_, o)| o.starts_with(prefix) && !known.contains(o)).collect();
        for (room, origin) in gone {
            if let Some(p) = self.rule_protected(carrier, &[room]).await? {
                self.defer_origin(origin.strip_prefix("rule:").unwrap_or(&origin), id, p).await?;
                continue;
            }
            let rest = self.placements(id).await?.into_iter().filter(|(r, o)| !(*r == room && *o == origin)).count();
            self.lock_placing(&[id]).await?;
            if rest == 0 {
                self.add_placement(id, room, "").await?;
            }
            self.close_placement(id, room, &origin).await?;
            self.touched.insert(id);
        }
        Ok(())
    }

    /// Object `id`, which placement rules passed over at room `room`, after this order lifted
    /// the protection of the room: its note goes, and the rules of the modules whose rules are
    /// in effect look at it again (also ending the placements of rules a module no longer has),
    /// then the assurances. Runs in a savepoint of its own (see `Session::settle_released`): an
    /// error undoes only this, and the note with it.
    pub(crate) async fn settle_released(&mut self, room: Uuid, id: Uuid) -> Result<()> {
        let tenant = self.tenant();
        self.tx
            .execute("DELETE FROM rules_deferred WHERE tenant_id=$1 AND room_id=$2 AND object_id=$3", &[&tenant, &room, &id])
            .await
            .map_err(db)?;
        match state_of(self.tx, tenant, id, None).await? {
            Some(st) if st.deleted.is_none() => {}
            _ => return Ok(()),
        }
        let m: &Model = self.m;
        let ix = m.rules();
        if ix.is_empty() {
            return Ok(());
        }
        let state = self.rule_state().await?;
        if state.ready.is_empty() {
            return Ok(());
        }
        let before = self.touched.clone();
        let types = types_of(self.tx, tenant, id, None).await?;
        let held: BTreeSet<String> = self.placements(id).await?.into_iter().map(|(_, o)| o).filter(|o| o.starts_with("rule:")).collect();
        let mut carriers: HashMap<String, Ctx> = HashMap::new();
        for module in &state.ready {
            let rules: Vec<&Rule> = ix.rules.iter().filter(|r| r.module == *module).collect();
            let prefix = format!("rule:{module}:");
            let known: BTreeSet<String> = rules.iter().map(|r| r.origin.clone()).collect();
            let gone = held.iter().any(|o| o.starts_with(&prefix) && !known.contains(o));
            let mine: Vec<&Rule> =
                rules.into_iter().filter(|r| m.set_is_a(types.keys(), &r.def.type_name) || held.contains(&r.origin)).collect();
            if !gone && mine.is_empty() {
                continue;
            }
            if !carriers.contains_key(module) {
                let c = self.carrier_ctx(module).await?;
                carriers.insert(module.clone(), c);
            }
            let c = carriers.get(module).cloned().expect("just loaded");
            if gone {
                self.withdraw_gone(id, &prefix, &known, &c).await?;
            }
            for r in mine {
                self.apply_rule(r, id, &c, Mode::Full).await?;
            }
        }
        // the assurances for the object and what the rules changed with it
        let mut after: BTreeSet<Uuid> = self.touched.difference(&before).copied().collect();
        after.insert(id);
        let after: Vec<Uuid> = after.into_iter().collect();
        let types = self.types_of_many(&after).await?;
        self.check_assurances(&state, &types).await
    }
}

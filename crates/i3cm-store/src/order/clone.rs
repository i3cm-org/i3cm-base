//! Cloning (`{"op": "clone"}`): a new object like an existing one, with its parts.
//!
//! The kernel lays the clone out first ([`Exec::clone_plan`]): it reads the source as the caller
//! sees it (a frozen source as it was frozen), refuses a source that cannot be cloned
//! (`object.no_clone`) and walks its parts; links between objects of the source become links
//! between their clones. Each object of the clone is then one internal operation
//! (`Op::CloneOne`), so the hooks of module code see a `create` per object and the rights to
//! create are checked after its `before` hooks, as for `create` ([`Exec::clone_one`]). Required
//! values and references a clone leaves empty are checked on the end state of the order
//! ([`Exec::check_cloned`]), so a later operation of the same order (or a hook) can still set
//! them.

use super::{Exec, Op, hide_ids, not_found};
use crate::context::db;
use crate::read::{state_of, states_of, types_of};
use crate::schema::{col, ref_table, type_table};
use i3cm_core::catalog::{ANY, CLONED_FROM, Model, Side};
use i3cm_core::{BaseError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

/// A link end held by an object: (reference, other end, ordinal).
type HeldEnd = (String, Uuid, Option<i32>);

/// The most parts one clone takes along (as many as a whole may be frozen with).
pub const MAX_CLONE_PARTS: usize = 10_000;

/// The most links one clone takes over, of all its objects together.
pub const MAX_CLONE_LINKS: usize = 10_000;

/// How often a clone reads its source: the first read, the read under the hold, and one more
/// when that one met objects the first did not.
const CLONE_READS: usize = 3;

/// One object of a clone, as [`Exec::clone_plan`] laid it out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloneStep {
    /// The id of the new object.
    pub id: Uuid,
    /// The object it is cloned from.
    pub from: Uuid,
    /// The `ref` of the clone (the object named by the operation only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
    /// The rooms it is created in.
    pub rooms: Vec<Uuid>,
    /// Rooms and wholes taken from the source that errors do not name.
    #[serde(default)]
    pub hidden: Vec<Uuid>,
    /// The room hooks see as `op.room`: the first of `rooms`, `None` when it is one of `hidden`
    /// the caller cannot read (hooks learn nothing the caller cannot read).
    #[serde(default)]
    pub hook_room: Option<Uuid>,
    /// Its explicit types.
    pub explicit: BTreeSet<String>,
    /// The values taken over, per type part.
    pub values: BTreeMap<String, Map<String, Value>>,
    /// The values per type taken over (supertype parts merged in), as hooks see them in
    /// `op.types`.
    pub types: BTreeMap<String, Map<String, Value>>,
    /// The wholes it hangs at: (part reference, whole, rank).
    #[serde(default)]
    pub wholes: Vec<HeldEnd>,
    /// The content taken over: (sha256, media type, size, filename).
    #[serde(default)]
    pub content: Option<(String, String, i64, Option<String>)>,
    /// The text types taken over.
    #[serde(default)]
    pub texts: Vec<String>,
    /// The version that froze the source: its texts are taken over as they were then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_at: Option<i64>,
    /// The links taken over: (reference, target, rank). A target inside the clone is its clone
    /// when that is created before this object; otherwise the link is in `incoming` there.
    #[serde(default)]
    pub links: Vec<HeldEnd>,
    /// Links taken over that end at this object, held by an object of the clone created before
    /// it: (reference, holder, rank).
    #[serde(default)]
    pub incoming: Vec<HeldEnd>,
    /// The operation named its room: a refusal for want of rights there reads as for `create`.
    #[serde(default)]
    pub at_room: bool,
    /// What the clone reports (the object named by the operation only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<Value>,
}

/// `object.no_clone`: object `id` carries type `t` (named only when the caller reads it), which
/// cannot be cloned.
pub(crate) fn no_clone_error(id: Uuid, t: Option<&str>) -> BaseError {
    let description = match t {
        Some(t) => format!("object {id} has type {t}, which cannot be cloned"),
        None => format!("object {id} carries a type that cannot be cloned"),
    };
    let mut e = BaseError::conflict("object.no_clone", description).with("id", id.to_string());
    if let Some(t) = t {
        e = e.with("type", t);
    }
    e.hint("objects of this type are not cloned; create a new object instead")
}

/// What a clone leaves out, as its answer reports it.
#[derive(Default)]
struct Omitted {
    unreadable: u64,
    deleted_links: BTreeSet<String>,
    no_clone: BTreeSet<String>,
    prerequisite: BTreeSet<String>,
}

/// Why a clone left out an explicit type of an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gone {
    /// The caller cannot read it.
    Unreadable,
    /// `@noClone` or a default that leaves it out.
    NoClone,
    /// A type it requires was left out.
    Prerequisite,
}

/// The types of a source object a clone left out: each type of the source the clone does not
/// carry, with the explicit type that took it away and why.
type Lost = BTreeMap<String, (String, Gone)>;

/// The types of the source set `set` that the clone with types `closure` does not carry, each with
/// the explicit type of `gone` that took it away.
fn lost_types(
    m: &Model,
    inactive: &BTreeSet<String>,
    set: &BTreeMap<String, bool>,
    closure: &BTreeSet<String>,
    gone: &BTreeMap<String, Gone>,
) -> Lost {
    let mut lost = Lost::new();
    for (e, why) in gone {
        for t in m.implied_closure_in(&BTreeSet::from([e.clone()]), inactive) {
            if set.contains_key(&t) && !closure.contains(&t) {
                lost.entry(t).or_insert((e.clone(), *why));
            }
        }
    }
    lost
}

/// Why the clone no longer counts as type `of`: the explicit type it left out that did, and why.
/// `None` when the source did not count as `of` either.
fn why_lost(m: &Model, lost: &Lost, of: &str) -> Option<(String, Gone)> {
    lost.iter().find(|(t, _)| m.is_a(t, of)).map(|(_, v)| v.clone())
}

impl Omitted {
    /// Report what went with type `t`, left out for `why`: by the name of `t` in its bucket, or
    /// `n` more in `unreadable`.
    fn report(&mut self, t: &str, why: Gone, n: u64) {
        match why {
            Gone::Unreadable => self.unreadable += n,
            Gone::NoClone => {
                self.no_clone.insert(t.to_string());
            }
            Gone::Prerequisite => {
                self.prerequisite.insert(t.to_string());
            }
        }
    }
}

impl Exec<'_> {
    /// The live wholes of object `x`: (part reference, whole, rank).
    async fn wholes_of(&self, x: Uuid) -> Result<Vec<HeldEnd>> {
        use crate::parts::{By, Other, Valid};
        let refs = crate::parts::part_refs(self.m);
        Ok(crate::parts::links(self.tx, self.m, self.tenant(), By::Part, &[x], Other::Live, Valid::Current)
            .await?
            .into_iter()
            .map(|l| (refs[l.r].name.clone(), l.whole, l.rank))
            .collect())
    }

    /// May the caller have read object `b`, deleted since, before it was deleted?
    async fn read_before_delete(&self, b: Uuid) -> Result<bool> {
        let Some(row) = self
            .tx
            .query_opt(
                "SELECT valid_from FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&self.tenant(), &b],
            )
            .await
            .map_err(db)?
        else {
            return Ok(false);
        };
        let at: i64 = row.get(0);
        Ok(self.store.view(self.tx, self.ctx, b, Some(at - 1), "en").await.is_ok())
    }

    /// Lay out the clone of operation `op` (`Op::Clone`): the objects to create, parents first.
    /// Checks in this order: the source is readable (`object.not_found`), it can be cloned
    /// (`object.no_clone`), where the clone lies (`clone.room_at_part`,
    /// `create.room_and_same_rooms`), something of the source is left to clone
    /// (`object.no_clone` with `reason`), the values given are of types the clone carries
    /// (`clone.unknown_type`), the bounds as the walk meets them (`clone.too_many_links`,
    /// `clone.too_many_parts`), the wholes of a cloned part are not frozen (`object.frozen`),
    /// the source held still (`order.retry`). The rights to create are checked per object as for
    /// `create`, after its `before` hooks ([`Exec::clone_one`]).
    ///
    /// The objects read, and the wholes a part's clone hangs at, are then held shared until the
    /// order ends (in id order, as `hold` takes them), and the source is read again under the
    /// hold: every change of what the clone reads (values, types, placements, freezing, texts,
    /// content, the links an object holds, the parts hanging at it, deleting) locks the object
    /// for update, so nothing read under the hold changes until the order ends, also changes
    /// that give no new version (placing, freezing, a derived text). That read is taken when it
    /// read only held objects; one that met new ones (a part added before the hold) holds them
    /// and reads again (`order.retry` after [`CLONE_READS`] reads). Objects the links point to
    /// out of the source are not held.
    pub(crate) async fn clone_plan(&mut self, op: &Op) -> Result<Vec<CloneStep>> {
        let mut held: BTreeSet<Uuid> = BTreeSet::new();
        for _ in 0..CLONE_READS {
            let (steps, read) = self.clone_read(op).await?;
            // objects of this order (made or locked for update by it) hold already
            let new: Vec<Uuid> =
                read.into_iter().filter(|i| !held.contains(i) && !self.new_objects.contains(i) && !self.locked.contains(i)).collect();
            if new.is_empty() {
                return Ok(steps);
            }
            self.hold(&new, false).await?;
            held.extend(new);
        }
        let id = match op {
            Op::Clone { id, .. } => self.resolve(id)?,
            _ => return Err(BaseError::internal("not a clone")),
        };
        Err(BaseError::conflict("order.retry", "the source changed while it was cloned")
            .with("id", id.to_string())
            .hint("repeat the order (with the same Idempotency-Key)"))
    }

    /// One read of the source for [`Exec::clone_plan`]: the steps, and every object whose state
    /// they rest on (the objects read and the wholes a part's clone hangs at).
    async fn clone_read(&mut self, op: &Op) -> Result<(Vec<CloneStep>, BTreeSet<Uuid>)> {
        let Op::Clone { id, local, room, same_rooms_as, types: given } = op else {
            return Err(BaseError::internal("not a clone"));
        };
        let tenant = self.tenant();
        let src = self.resolve(id)?;
        // whoever cannot read the source (or it is deleted): as for an unknown id
        let Ok(view) = self.store.view(self.tx, self.ctx, src, None, "en").await else { return Err(not_found(src)) };
        let set = types_of(self.tx, tenant, src, None).await?;
        let shown: BTreeSet<String> = view.types.iter().map(|s| s.type_name.clone()).collect();
        if set.keys().any(|t| self.m.not_clonable(t)) {
            // a type the caller cannot read at the source is not named
            let named = set.keys().find(|t| self.m.not_clonable(t) && shown.contains(*t));
            return Err(no_clone_error(src, named.map(String::as_str)));
        }
        // where the clone lies: a part hangs at the same wholes and lies in their rooms
        let wholes = self.wholes_of(src).await?;
        let (rooms, hidden) = if let Some((_, w, _)) = wholes.first() {
            if room.is_some() || same_rooms_as.is_some() {
                return Err(BaseError::invalid("clone.room_at_part", "the clone of a part hangs at the same whole and lies in its rooms")
                    .with("id", src.to_string())
                    .hint("leave out `room` and `sameRoomsAs`, or clone the whole"));
            }
            let (mut rooms, _) = self.live(*w).await?;
            let mut once = BTreeSet::new();
            rooms.retain(|r| once.insert(*r));
            let mut hidden = rooms.clone();
            hidden.extend(wholes.iter().map(|(_, w, _)| *w));
            (rooms, hidden)
        } else {
            match (room, same_rooms_as) {
                (Some(_), Some(_)) => {
                    return Err(BaseError::invalid("create.room_and_same_rooms", "give either `room` or `sameRoomsAs`, not both"));
                }
                (_, Some(sr)) => self.same_rooms(sr).await?,
                (Some(r), None) => (vec![self.resolve(r)?], vec![]),
                (None, None) => (vec![self.ctx.root], vec![]),
            }
        };
        // the room hooks see: not one taken from the source that the caller cannot read
        let hook_room = match rooms.first() {
            Some(r) if !hidden.contains(r) || self.store.readable_on(self.tx, self.ctx, *r).await? => Some(*r),
            _ => None,
        };
        let mut omitted = Omitted::default();
        let mut steps: Vec<CloneStep> = vec![];
        let mut queue: VecDeque<(Uuid, Vec<HeldEnd>)> = VecDeque::new();
        queue.push_back((src, wholes.clone()));
        let mut first = Some(view);
        let (max_parts, max_links) = self.store.clone_caps();
        let (mut parts_seen, mut links_seen) = (0usize, 0usize);
        // the objects read (the wholes of a part: their rooms and whether they are frozen), and
        // where each object of the source went: the index of its step, `None` when it is left out
        let mut read: BTreeSet<Uuid> = wholes.iter().map(|(_, w, _)| *w).collect();
        let mut placed: BTreeMap<Uuid, Option<usize>> = BTreeMap::new();
        let mut step_of: BTreeMap<Uuid, usize> = BTreeMap::new();
        // per step: the types of its clone, and the types of its source it does not carry
        let mut kept: Vec<(BTreeSet<String>, Lost)> = vec![];
        while let Some((x, at)) = queue.pop_front() {
            // a part reached again over another whole of the source: cloned once, its clone hangs
            // at the clone of that whole too (the link made with the later of the two)
            if let Some(done) = placed.get(&x) {
                if let Some(j) = *done {
                    for (reference, w, rank) in at {
                        // only over a reference the part's clone may hold
                        if let Some(r) = self.m.ref_def(&reference)
                            && !self.m.set_is_a(kept[j].0.iter(), &r.holder.type_name)
                            && let Some((t, why)) = why_lost(self.m, &kept[j].1, &r.holder.type_name)
                        {
                            omitted.report(&t, why, 1);
                            continue;
                        }
                        match step_of.get(&w) {
                            Some(&k) if k > j => {
                                let part = steps[j].id;
                                steps[k].incoming.push((reference, part, rank));
                            }
                            _ => steps[j].wholes.push((reference, w, rank)),
                        }
                    }
                }
                continue;
            }
            placed.insert(x, None);
            let root = x == src && steps.is_empty();
            let view = match first.take() {
                Some(v) => v,
                None => match self.store.view(self.tx, self.ctx, x, None, "en").await {
                    Ok(v) => v,
                    Err(_) => {
                        omitted.unreadable += 1;
                        continue;
                    }
                },
            };
            read.insert(x);
            // a frozen object: everything as it was frozen (a derived text may have changed since)
            let fv = view.frozen_version;
            let view = match fv {
                None => view,
                Some(v) => match self.store.view(self.tx, self.ctx, x, Some(v), "en").await {
                    Ok(v) => v,
                    Err(_) if root => return Err(not_found(src)),
                    Err(_) => {
                        omitted.unreadable += 1;
                        continue;
                    }
                },
            };
            let mut set = types_of(self.tx, tenant, x, fv).await?;
            set.retain(|t, _| !self.ctx.inactive.contains(i3cm_core::Model::module_of(t)));
            let shown: BTreeSet<String> = view.types.iter().map(|s| s.type_name.clone()).collect();
            // a part that cannot be cloned is left out with what hangs at it
            if !root && set.keys().any(|t| self.m.not_clonable(t)) {
                match set.keys().find(|t| self.m.not_clonable(t) && shown.contains(*t)) {
                    Some(named) => {
                        omitted.no_clone.insert(named.clone());
                    }
                    None => omitted.unreadable += 1,
                }
                continue;
            }
            let readable: BTreeMap<&str, &Map<String, Value>> = view.parts.iter().map(|p| (p.type_name.as_str(), &p.attributes)).collect();
            let all_readable = |t: &str| self.m.ancestors(t).iter().all(|d| readable.contains_key(d.name.as_str()));
            // the explicit types the caller reads: whether a type marked `@noClone` that is no
            // facet stays with the original depends on them
            let seen: Vec<String> = set.iter().filter(|(t, implied)| !**implied && all_readable(t)).map(|(t, _)| t.clone()).collect();
            let mut explicit = BTreeSet::new();
            // the explicit types left out, and why
            let mut gone: BTreeMap<String, Gone> = BTreeMap::new();
            for (t, implied) in &set {
                if !all_readable(t) {
                    if !*implied {
                        omitted.unreadable += 1;
                        gone.insert(t.clone(), Gone::Unreadable);
                    }
                    continue;
                }
                if *implied {
                    continue;
                }
                if self.m.drops_on_clone_in(t, &seen) {
                    omitted.no_clone.insert(t.clone());
                    gone.insert(t.clone(), Gone::NoClone);
                    continue;
                }
                explicit.insert(t.clone());
            }
            // a type whose prerequisite the clone leaves out goes as well, and so on (a facet left
            // without its host too): the clone would fail on `type.precondition` otherwise. A type
            // whose prerequisite the source already misses stays and fails as before.
            let source: BTreeSet<String> = set.keys().cloned().collect();
            loop {
                let closure = self.m.implied_closure_in(&explicit, &self.ctx.inactive);
                let unmet: Vec<&String> =
                    closure.iter().filter(|t| self.m.requires_met(t, &source) && !self.m.requires_met(t, &closure)).collect();
                if unmet.is_empty() {
                    break;
                }
                let left: Vec<String> = explicit
                    .iter()
                    .filter(|e| {
                        let one = self.m.implied_closure_in(&BTreeSet::from([(*e).clone()]), &self.ctx.inactive);
                        unmet.iter().any(|u| one.contains(*u))
                    })
                    .cloned()
                    .collect();
                if left.is_empty() {
                    break;
                }
                for t in left {
                    explicit.remove(&t);
                    omitted.prerequisite.insert(t.clone());
                    gone.insert(t, Gone::Prerequisite);
                }
            }
            if explicit.is_empty() {
                if root {
                    return Err(no_clone_error(src, None).with("reason", "nothing of the object is left to clone"));
                }
                // a part with nothing left: reported by the types that went (counted once more
                // when the caller reads none of them)
                if gone.values().all(|g| *g == Gone::Unreadable) {
                    omitted.unreadable += 1;
                }
                continue;
            }
            let closure = self.m.implied_closure_in(&explicit, &self.ctx.inactive);
            let lost = lost_types(self.m, &self.ctx.inactive, &set, &closure, &gone);
            // the wholes a part's clone hangs at: only over references its clone may still hold
            let mut at = at;
            at.retain(|(reference, _, _)| match self.m.ref_def(reference) {
                Some(r) if !self.m.set_is_a(closure.iter(), &r.holder.type_name) => match why_lost(self.m, &lost, &r.holder.type_name) {
                    Some((t, why)) => {
                        omitted.report(&t, why, 1);
                        false
                    }
                    None => true,
                },
                _ => true,
            });
            if !root && at.is_empty() {
                // a part that cannot hang at its whole any more: left out with what hangs at it
                // (reached over another whole of the source, it is tried again)
                placed.remove(&x);
                continue;
            }
            // an implied type the caller cannot read (`@imprintsOn`, `brings`) comes along with
            // the types that imply it, without its values and the links it holds: counted as
            // left out in part
            omitted.unreadable += set.iter().filter(|(t, implied)| **implied && closure.contains(*t) && !all_readable(t)).count() as u64;
            let tables = self.m.table_types(&closure);
            // values: what the caller reads, without values unique per attribute and those
            // marked `@noClone` (values unique per room of a class come along: their type decides)
            let mut values: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
            for t in &tables {
                let (Some(attrs), Some(def)) = (readable.get(t.as_str()), self.m.type_def(t)) else { continue };
                let mut m = Map::new();
                for a in &def.attributes {
                    if a.no_clone || a.unique || a.unique_in.is_some() {
                        continue;
                    }
                    if let Some(v) = attrs.get(&a.name).filter(|v| !v.is_null()) {
                        m.insert(a.name.clone(), v.clone());
                    }
                }
                if !m.is_empty() {
                    values.insert(t.clone(), m);
                }
            }
            // the values the operation gives, over those taken over (the object it names only)
            if root && !given.is_empty() {
                if let Some(t) = given.keys().find(|t| !closure.contains(*t)) {
                    return Err(BaseError::invalid("clone.unknown_type", "the clone does not carry this type")
                        .with("type", t.clone())
                        .hint("give values only for types the clone carries; attach further types in a later operation"));
                }
                let given = self.distribute(given, &tables)?;
                // `compartment` is the kernel's: taken over from the source, never given
                self.check_folder_values(src, &given, true).await?;
                for (t, m) in given {
                    values.entry(t).or_default().extend(m);
                }
            }
            let mut hook_types: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
            for t in closure.iter().filter(|t| set.contains_key(*t)) {
                let mut merged = Map::new();
                for d in self.m.ancestors(t) {
                    if let Some(v) = values.get(&d.name) {
                        merged.extend(v.clone());
                    }
                }
                hook_types.insert(t.clone(), merged);
            }
            let content = match &view.content {
                Some(c) if tables.iter().any(|t| self.m.type_def(t).is_some_and(|d| d.content.is_some())) => {
                    let s = |k: &str| c.get(k).and_then(Value::as_str).map(str::to_string);
                    match (s("sha256"), s("mediaType"), c.get("size").and_then(Value::as_i64)) {
                        (Some(sha), Some(mt), Some(size)) => Some((sha, mt, size, s("filename"))),
                        _ => None,
                    }
                }
                _ => None,
            };
            let texts: Vec<String> =
                view.texts.iter().filter(|tt| self.m.text_type(tt).is_some_and(|d| tables.contains(&d.owner))).cloned().collect();
            // the links the object holds: of the frozen state for a frozen object
            let mut links = vec![];
            let too_many_links = || {
                BaseError::conflict("clone.too_many_links", "the object and its parts hold more links than one clone takes over")
                    .with("id", src.to_string())
                    .with("max", max_links)
            };
            for r in &self.m.catalog.references {
                // a reference derived from seats is the kernel's: the clone gets it from the
                // seats of the room it is linked to
                if r.part_of
                    || r.no_clone
                    || r.seat.is_some()
                    || r.name == CLONED_FROM
                    || !self.m.set_is_a(closure.iter(), &r.holder.type_name)
                {
                    continue;
                }
                if r.holder.type_name != ANY && !readable.contains_key(r.holder.type_name.as_str()) {
                    continue;
                }
                let cond = if fv.is_some() { "valid_from <= $3 AND (valid_to IS NULL OR valid_to > $3)" } else { "valid_to IS NULL" };
                let sql = format!("SELECT b_id, rank FROM {} WHERE tenant_id=$1 AND a_id=$2 AND {cond} ORDER BY seq", ref_table(r));
                let rows = match fv {
                    Some(v) => self.tx.query(&sql, &[&tenant, &x, &v]).await,
                    None => self.tx.query(&sql, &[&tenant, &x]).await,
                }
                .map_err(db)?;
                if rows.is_empty() {
                    continue;
                }
                links_seen += rows.len();
                if links_seen > max_links {
                    return Err(too_many_links());
                }
                // the targets' states at once
                let targets: Vec<Uuid> = rows.iter().map(|row| row.get(0)).collect();
                let states = states_of(self.tx, tenant, &targets).await?;
                for row in rows {
                    let (b, rank): (Uuid, Option<i32>) = (row.get(0), row.get(1));
                    let Some(st) = states.get(&b).filter(|s| s.deleted.is_none()) else {
                        if self.read_before_delete(b).await? {
                            omitted.deleted_links.insert(r.holder.end.clone());
                        } else {
                            omitted.unreadable += 1;
                        }
                        continue;
                    };
                    if !self.new_objects.contains(&b) && !self.store.readable_at(self.tx, self.ctx, b, &st.places).await? {
                        omitted.unreadable += 1;
                        continue;
                    }
                    links.push((r.name.clone(), b, rank));
                }
            }
            let id = Uuid::new_v4();
            // the parts, cloned along to hang at this clone
            // the live parts over every part reference in one statement, by reference in catalog order
            let refs = crate::parts::part_refs(self.m);
            let found = crate::parts::links(
                self.tx,
                self.m,
                tenant,
                crate::parts::By::Whole,
                &[x],
                crate::parts::Other::Live,
                crate::parts::Valid::Current,
            )
            .await?;
            for (k, r) in refs.iter().enumerate() {
                if r.target.type_name != ANY && !self.m.set_is_a(set.keys(), &r.target.type_name) {
                    continue;
                }
                // the clone left out the type the parts hang at: they are left out with it
                let away =
                    if self.m.set_is_a(closure.iter(), &r.target.type_name) { None } else { why_lost(self.m, &lost, &r.target.type_name) };
                for row in found.iter().filter(|l| l.r == k).map(|l| (l.part, l.rank)) {
                    if let Some((t, why)) = &away {
                        omitted.report(t, *why, 1);
                        continue;
                    }
                    parts_seen += 1;
                    if parts_seen > max_parts {
                        return Err(BaseError::conflict("clone.too_many_parts", "the object has more parts than one clone takes along")
                            .with("id", src.to_string())
                            .with("max", max_parts));
                    }
                    queue.push_back((row.0, vec![(r.name.clone(), id, row.1)]));
                }
            }
            placed.insert(x, Some(steps.len()));
            step_of.insert(id, steps.len());
            kept.push((closure, lost));
            steps.push(CloneStep {
                id,
                from: x,
                local: root.then(|| local.clone()),
                rooms: rooms.clone(),
                hidden: hidden.clone(),
                hook_room,
                explicit,
                values,
                types: hook_types,
                wholes: at,
                content,
                texts,
                frozen_at: fv,
                links,
                incoming: vec![],
                at_room: room.is_some(),
                report: None,
            });
        }
        // links between objects of the source point between their clones: to a clone made
        // before the holder's directly, to a later one from there (the holder exists by then)
        let index: BTreeMap<Uuid, usize> = steps.iter().enumerate().map(|(i, s)| (s.from, i)).collect();
        for i in 0..steps.len() {
            let links = std::mem::take(&mut steps[i].links);
            for (reference, b, rank) in links {
                // a link to an object of the clone whose clone left out the type the reference
                // targets: left out with that type
                if let Some(&j) = index.get(&b)
                    && let Some(r) = self.m.ref_def(&reference)
                    && !self.m.set_is_a(kept[j].0.iter(), &r.target.type_name)
                    && let Some((t, why)) = why_lost(self.m, &kept[j].1, &r.target.type_name)
                {
                    omitted.report(&t, why, 1);
                    continue;
                }
                match index.get(&b) {
                    Some(&j) if j > i => {
                        let holder = steps[i].id;
                        steps[j].incoming.push((reference, holder, rank));
                    }
                    Some(&j) => {
                        let target = steps[j].id;
                        steps[i].links.push((reference, target, rank));
                    }
                    None => steps[i].links.push((reference, b, rank)),
                }
            }
        }
        // a clone of a part hangs at its whole: not at a frozen one
        for (_, w, _) in &wholes {
            self.not_frozen(*w, None).await?;
        }
        let report = json!({
            "from": src,
            "parts": steps.len() - 1,
            "omitted": {
                "unreadable": omitted.unreadable,
                "deletedLinks": omitted.deleted_links,
                "noClone": omitted.no_clone,
                "prerequisite": omitted.prerequisite,
            },
        });
        if let Some(s) = steps.first_mut() {
            s.report = Some(report);
        }
        Ok((steps, read))
    }

    /// Create one object of a clone: the object with its values (the rights to create checked as
    /// for `create`), its wholes, content, texts, the links taken over and, for the object the
    /// operation names, `base:clonedFrom` to its source.
    pub(super) async fn clone_one(&mut self, step: &CloneStep) -> Result<()> {
        let tenant = self.tenant();
        let id = step.id;
        if let Some(l) = &step.local
            && self.local.insert(l.clone(), id).is_some()
        {
            return Err(BaseError::invalid("order.duplicate_ref", "local reference used twice").with("ref", l.clone()));
        }
        self.unnamed.extend(step.hidden.iter().copied());
        let mut r = self.create_as(id, &step.rooms, &step.values, Some(&step.explicit)).await;
        if step.at_room
            && let Some(room) = step.rooms.first()
        {
            r = self.at_room(*room, r).await;
        }
        hide_ids(r, &step.hidden)?;
        for (reference, w, rank) in &step.wholes {
            let r = self.link(reference, &id.to_string(), &w.to_string(), rank).await;
            hide_ids(r, &step.hidden)?;
        }
        if let Some((sha, mt, size, filename)) = &step.content {
            self.insert_content(id, sha, mt, *size, filename, None).await?;
        }
        if !step.texts.is_empty() {
            // of a frozen source as it was frozen (`$6` null: as it is now)
            self.tx
                .execute(
                    "INSERT INTO text_part (tenant_id, object_id, text_type, content, media_type, valid_from) \
                     SELECT tenant_id, $3, text_type, content, media_type, $4 FROM text_part \
                     WHERE tenant_id=$1 AND object_id=$2 AND text_type = ANY($5) \
                     AND CASE WHEN $6::bigint IS NULL THEN valid_to IS NULL ELSE valid_from <= $6 AND (valid_to IS NULL OR valid_to > $6) END",
                    &[&tenant, &step.from, &id, &self.txn, &step.texts, &step.frozen_at],
                )
                .await
                .map_err(db)?;
        }
        for (reference, b, rank) in &step.links {
            self.link(reference, &id.to_string(), &b.to_string(), rank).await?;
        }
        for (reference, holder, rank) in &step.incoming {
            let r = self.link(reference, &holder.to_string(), &id.to_string(), rank).await;
            hide_ids(r, &step.hidden)?;
        }
        // only the clone itself links to its source: a link per part would keep every part of
        // the source alive as long as any copy of it lives
        if step.local.is_some() && self.m.ref_def(CLONED_FROM).is_some() {
            self.link(CLONED_FROM, &id.to_string(), &step.from.to_string(), &None).await?;
        }
        self.cloned.insert(id);
        if let Some(rep) = &step.report {
            self.clones.insert(id, rep.clone());
        }
        Ok(())
    }

    /// On the end state: every object a clone made holds its required values and references
    /// (`value.required`, whatever left them empty).
    pub(super) async fn check_cloned(&self) -> Result<()> {
        let tenant = self.tenant();
        for id in &self.cloned {
            match state_of(self.tx, tenant, *id, None).await? {
                Some(st) if st.deleted.is_none() => {}
                _ => continue,
            }
            let set: BTreeSet<String> = types_of(self.tx, tenant, *id, None).await?.into_keys().collect();
            for t in self.m.table_types(&set) {
                let def = self.m.require_type(&t)?;
                let required: Vec<&str> = def.attributes.iter().filter(|a| a.required).map(|a| a.name.as_str()).collect();
                if required.is_empty() {
                    continue;
                }
                let checks: Vec<String> = required.iter().map(|a| format!("{} IS NULL", col(a))).collect();
                let sql = format!(
                    "SELECT ARRAY[{}] FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                    checks.join(","),
                    type_table(def)
                );
                let Some(row) = self.tx.query_opt(&sql, &[&tenant, id]).await.map_err(db)? else { continue };
                let empty: Vec<bool> = row.get(0);
                if let Some(i) = empty.iter().position(|e| *e) {
                    return Err(BaseError::invalid("value.required", "required attribute without value")
                        .with("attribute", required[i])
                        .with("type", t.clone())
                        .with("id", id.to_string()));
                }
            }
            for (r, side) in self.m.ends_for(&set) {
                if side != Side::Holder || r.holder.min == 0 || r.part_of {
                    continue;
                }
                if self.count_end(r, Side::Holder, *id).await? < r.holder.min as i64 {
                    return Err(BaseError::invalid("value.required", "required reference without a target")
                        .with("attribute", r.holder.end.clone())
                        .with("reference", r.name.clone())
                        .with("id", id.to_string()));
                }
            }
        }
        Ok(())
    }
}

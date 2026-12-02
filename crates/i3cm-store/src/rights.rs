//! Rights in SQL: rooms plus rights paths.
//!
//! Unconditional rights become a room filter. A rights path becomes an uncorrelated
//! subquery that starts at `me` (its carriers) and walks the references back to the objects
//! (`x.object_id IN (…)`), which the planner drives from `me`. Paged lists combine the room
//! part and each path as separate branches of a `UNION` (no `OR`); aggregates
//! use [`Store::rights_clause`], where the subqueries are evaluated once as hashed sets.

use crate::context::{db, Ctx};
use crate::schema::ref_table;
use crate::sql::Param;
use crate::Store;
use i3cm_core::catalog::Art;
use i3cm_core::paths::{rights_cond_in, RightsCond, RightsPath};
use i3cm_core::Result;
use std::collections::BTreeMap;
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// What `me` may see of a type: rooms without condition, and per rights path the rooms where
/// it applies.
#[derive(Debug, Clone, Default)]
pub struct Access {
    /// The type part the access is for (the table `x` of the queries).
    pub t: String,
    pub rooms: Vec<Uuid>,
    pub paths: Vec<(RightsCond, Vec<Uuid>)>,
    /// Blocks with a condition and the rooms where they apply: objects they hold for are left
    /// out of every branch.
    pub blocks: Vec<(RightsCond, Vec<Uuid>)>,
    /// Rooms where a block without condition stops `art` on the type: no inherited right reaches
    /// parts there.
    pub blocked_rooms: Vec<Uuid>,
    /// Parts that take the rights of their whole (`@inheritsRights`): per reference, the access
    /// to the whole's type.
    pub inherited: Vec<(String, Access)>,
}

impl Access {
    pub fn is_empty(&self) -> bool {
        self.rooms.is_empty() && self.paths.is_empty() && self.inherited.is_empty()
    }
}

/// How deep rights are inherited from wholes (part of a part of …).
const INHERIT_DEPTH: usize = 4;

/// Outcome of the rights of `me` on one object, before inheritance from its whole.
enum Direct {
    Yes,
    No,
    /// A block stops it here; no inherited right helps.
    Blocked,
}

/// What a time operand is in SQL (see `Store::time_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeKind {
    /// A calendar day (`date`).
    Day,
    /// A day plus a quantity (`timestamp` without zone).
    Wall,
    /// A point in time (`timestamptz`).
    Instant,
}

/// The table of a step and its two columns (from the current object, to the next): a reference
/// table, or for `_room` the object's state with its room.
pub(crate) fn step_table(m: &i3cm_core::Model, s: &Step) -> (String, &'static str, &'static str) {
    if s.is_room() {
        return ("object_state".to_string(), "object_id", "room_id");
    }
    let (a, b) = if s.from_holder { ("a_id", "b_id") } else { ("b_id", "a_id") };
    (ref_table(m.ref_def(&s.reference).expect("checked reference")), a, b)
}

/// `SELECT <object id> FROM …` for the objects a rights path reaches from `me`. `$1` is the
/// tenant, `$me` the parameter number of the carrier array.
pub fn path_ids_sql(rp: &RightsPath, m: &i3cm_core::Model, me: usize) -> String {
    let n = rp.steps.len();
    let tab = |i: usize| step_table(m, &rp.steps[i]).0;
    let ends = |i: usize| -> (&'static str, &'static str) {
        let (_, a, b) = step_table(m, &rp.steps[i]);
        (a, b)
    };
    let cur = |i: usize| ends(i).0;
    let next = |i: usize| ends(i).1;
    // r0 is the first step from the object; the last step must reach one of me's carriers
    let mut sql = format!("SELECT r0.{} FROM {} r0", cur(0), tab(0));
    for i in 1..n {
        sql.push_str(&format!(
            " JOIN {t} r{i} ON r{i}.tenant_id=r0.tenant_id AND r{i}.{c}=r{p}.{nx} AND r{i}.valid_to IS NULL",
            t = tab(i),
            c = cur(i),
            p = i - 1,
            nx = next(i - 1)
        ));
    }
    sql.push_str(&format!(" WHERE r0.tenant_id=$1 AND r0.valid_to IS NULL AND r{}.{} = ANY(${me})", n - 1, next(n - 1)));
    sql
}

/// Creation time of the entry object `x`.
const CREATED_AT: &str = "(SELECT ob.created_at FROM object ob WHERE ob.tenant_id=x.tenant_id AND ob.id=x.object_id)";

impl Store {
    /// Rooms and rights paths under which `me` may perform `art` on type `t`.
    pub fn access(&self, ctx: &Ctx, art: Art, t: &str) -> Result<Access> {
        self.access_at(ctx, art, t, 0)
    }

    /// References over which a part of type `t` takes the rights of its whole (read and write).
    /// A reference held by a subtype of `t` counts too: the supertype part of such a part (its
    /// attributes, content and texts) follows the whole as well; only objects that hold the
    /// reference have a link, so other objects of `t` gain nothing.
    pub(crate) fn inherit_refs(&self, art: Art, t: &str) -> Vec<&i3cm_core::catalog::RefDef> {
        if !matches!(art, Art::Read | Art::Write) {
            return vec![];
        }
        self.model
            .catalog
            .references
            .iter()
            .filter(|r| r.part_of && r.inherit_rights && r.target.type_name != i3cm_core::catalog::ANY && (r.holder.type_name == t || self.model.is_a(t, &r.holder.type_name) || self.model.is_a(&r.holder.type_name, t)))
            .collect()
    }

    fn access_at(&self, ctx: &Ctx, art: Art, t: &str, depth: usize) -> Result<Access> {
        let mut a = Access { t: t.to_string(), ..Access::default() };
        // types of modules not active in the tenant do not exist for it
        if ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
            return Ok(a);
        }
        let mut by_cond: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        let mut by_block: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for r in ctx.rooms.rooms() {
            let path = match ctx.rooms.path(*r) {
                Ok(p) => p,
                Err(_) => continue,
            };
            match ctx.subject.decide(art, t, &path) {
                i3cm_core::rights::Decision::Allowed { .. } => a.rooms.push(*r),
                i3cm_core::rights::Decision::Blocked { .. } => a.blocked_rooms.push(*r),
                i3cm_core::rights::Decision::Denied => {
                    for c in ctx.subject.conds(art, t, &path) {
                        by_cond.entry(c).or_default().push(*r);
                    }
                }
            }
            for c in ctx.subject.block_conds(art, t, &path) {
                by_block.entry(c).or_default().push(*r);
            }
        }
        for (c, rooms) in by_cond {
            a.paths.push((rights_cond_in(&self.model, t, &c, i3cm_core::Model::module_of(t), &ctx.inactive)?, rooms));
        }
        for (c, rooms) in by_block {
            a.blocks.push((rights_cond_in(&self.model, t, &c, i3cm_core::Model::module_of(t), &ctx.inactive)?, rooms));
        }
        if depth < INHERIT_DEPTH {
            for r in self.inherit_refs(art, t) {
                let w = self.access_at(ctx, art, &r.target.type_name, depth + 1)?;
                if !w.is_empty() {
                    a.inherited.push((r.name.clone(), w));
                }
            }
        }
        Ok(a)
    }

    /// ` AND NOT …` for the blocks with a condition of an access (none: empty).
    fn block_sql(&self, a: &Access, me: &mut Option<usize>, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        let mut out = String::new();
        for (rc, rooms) in &a.blocks {
            params.push(Box::new(rooms.clone()));
            let r = params.len();
            out.push_str(&format!(" AND NOT COALESCE(s.room_id = ANY(${r}) AND {}, false)", self.cond_sql(rc, &a.t, me, ctx, params)?));
        }
        Ok(out)
    }

    /// Condition on the part `x` for the rights inherited from its whole over reference `r`: the
    /// whole is reached with its own access (inner `s` and `x` are the whole's).
    fn inherited_sql(&self, reference: &str, w: &Access, blocked_rooms: &[Uuid], ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        let def = self.model.ref_def(reference).ok_or_else(|| i3cm_core::BaseError::internal("inherited reference missing"))?;
        let wtb = crate::schema::type_table(self.model.require_type(&w.t)?);
        let mut not_blocked = String::new();
        if !blocked_rooms.is_empty() {
            params.push(Box::new(blocked_rooms.to_vec()));
            not_blocked = format!(" AND NOT s.room_id = ANY(${})", params.len());
        }
        let whole = self.rights_clause(w, ctx, params)?;
        Ok(format!(
            "x.object_id IN (SELECT r0.a_id FROM {rt} r0 JOIN object_state s ON s.tenant_id=r0.tenant_id AND s.object_id=r0.b_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             JOIN {wtb} x ON x.tenant_id=r0.tenant_id AND x.object_id=r0.b_id AND x.valid_to IS NULL AND x.deleted_at IS NULL \
             WHERE r0.tenant_id=$1 AND r0.valid_to IS NULL AND {whole}){not_blocked}",
            rt = ref_table(def)
        ))
    }

    /// SQL for one rights condition on the entry object `x` of type `t`. The carrier array is
    /// pushed once, when the first path condition needs it (`me` keeps its parameter number).
    fn cond_sql(&self, rc: &RightsCond, t: &str, me: &mut Option<usize>, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        Ok(match rc {
            RightsCond::Path(rp) => {
                let n = match *me {
                    Some(n) => n,
                    None => {
                        params.push(Box::new(ctx.subject.carriers.clone()));
                        *me = Some(params.len());
                        params.len()
                    }
                };
                // `_room.…`: the object's room (the outer state `s`, already joined) is one of the
                // rooms the rest of the path reaches from `me`; the planner starts from the few
                // rooms instead of probing every object's state
                if rp.steps.len() > 1 && rp.steps[0].is_room() {
                    let rest = RightsPath {
                        type_name: "base:Room".into(),
                        steps: rp.steps[1..].to_vec(),
                    };
                    format!("s.room_id IN ({})", path_ids_sql(&rest, &self.model, n))
                } else {
                    format!("x.object_id IN ({})", path_ids_sql(rp, &self.model, n))
                }
            }
            RightsCond::Filter(f) => self.filter_sql(f, t, ctx, params)?,
        })
    }

    /// One boolean SQL condition on `s.room_id` (object state) and `x.object_id` for aggregate
    /// queries. Pushes its parameters; `$1` must be the tenant.
    pub fn rights_clause(&self, a: &Access, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        let mut parts = vec![];
        if !a.rooms.is_empty() {
            params.push(Box::new(a.rooms.clone()));
            parts.push(format!("s.room_id = ANY(${})", params.len()));
        }
        let mut me = None;
        for (rc, rooms) in &a.paths {
            params.push(Box::new(rooms.clone()));
            let r = params.len();
            parts.push(format!("(s.room_id = ANY(${r}) AND {})", self.cond_sql(rc, &a.t, &mut me, ctx, params)?));
        }
        for (reference, w) in &a.inherited {
            let s = self.inherited_sql(reference, w, &a.blocked_rooms, ctx, params)?;
            // the part's room (outer `s`) is tested in the subquery's own scope for blocks
            parts.push(format!("({s})"));
        }
        let any = match parts.len() {
            0 => "false".to_string(),
            1 => parts.pop().unwrap(),
            _ => format!("({})", parts.join(" OR ")),
        };
        let blocks = self.block_sql(a, &mut me, ctx, params)?;
        Ok(if blocks.is_empty() { any } else { format!("({any}{blocks})") })
    }

    /// Branch conditions for a paged `UNION`: one per part of the access, each a condition on
    /// `s` and `x` without `OR`. Pushes the parameters.
    pub fn rights_branches(&self, a: &Access, ctx: &Ctx, params: &mut Vec<Param>) -> Result<Vec<String>> {
        let mut out = vec![];
        if !a.rooms.is_empty() {
            params.push(Box::new(a.rooms.clone()));
            out.push(format!("s.room_id = ANY(${})", params.len()));
        }
        let mut me = None;
        for (rc, rooms) in &a.paths {
            params.push(Box::new(rooms.clone()));
            let r = params.len();
            out.push(format!("s.room_id = ANY(${r}) AND {}", self.cond_sql(rc, &a.t, &mut me, ctx, params)?));
        }
        for (reference, w) in &a.inherited {
            out.push(self.inherited_sql(reference, w, &a.blocked_rooms, ctx, params)?);
        }
        // blocks with a condition leave their objects out of every branch
        let blocks = self.block_sql(a, &mut me, ctx, params)?;
        if !blocks.is_empty() {
            for b in &mut out {
                b.push_str(&blocks);
            }
        }
        Ok(out)
    }

    /// May `me` perform `art` on type part `t` of object `id` in a room with this path?
    /// Unconditional rights first, then the rights paths for this object.
    pub async fn may_obj<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, t: &str, path: &[Uuid], id: Uuid) -> Result<bool> {
        // the object itself, then (parts with `@inheritsRights`) its wholes, a few levels up
        let mut todo: Vec<(String, Vec<Uuid>, Uuid, usize)> = vec![(t.to_string(), path.to_vec(), id, 0)];
        while let Some((t, path, id, depth)) = todo.pop() {
            match self.may_obj_direct(c, ctx, art, &t, &path, id).await? {
                Direct::Yes => return Ok(true),
                Direct::Blocked => continue,
                Direct::No => {}
            }
            if depth >= INHERIT_DEPTH {
                continue;
            }
            for r in self.inherit_refs(art, &t) {
                crate::read::trip();
                let sql = format!("SELECT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", ref_table(r));
                for row in c.query(&sql, &[&ctx.tenant, &id]).await.map_err(db)? {
                    let w: Uuid = row.get(0);
                    let Some((room, None)) = crate::read::state_of(c, ctx.tenant, w, None).await? else { continue };
                    let Ok(wp) = ctx.rooms.path(room) else { continue };
                    todo.push((r.target.type_name.clone(), wp, w, depth + 1));
                }
            }
        }
        Ok(false)
    }

    /// Does one rights condition hold for object `id` (type part `t`)?
    pub(crate) async fn cond_holds<C: GenericClient>(&self, c: &C, ctx: &Ctx, t: &str, cond: &str, id: Uuid) -> Result<bool> {
        crate::read::trip();
        Ok(match rights_cond_in(&self.model, t, cond, i3cm_core::Model::module_of(t), &ctx.inactive)? {
            RightsCond::Path(rp) => {
                let sql = format!("SELECT EXISTS (SELECT 1 WHERE $2::uuid IN ({}))", path_ids_sql(&rp, &self.model, 3));
                c.query_one(&sql, &[&ctx.tenant, &id, &ctx.subject.carriers]).await.map_err(db)?.get(0)
            }
            RightsCond::Filter(f) => {
                let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(id)];
                let cond_sql = self.filter_sql(&f, t, ctx, &mut params)?;
                let tb = crate::schema::type_table(self.model.require_type(t)?);
                let sql = format!("SELECT EXISTS (SELECT 1 FROM {tb} x WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {cond_sql})");
                c.query_one(&sql, &crate::sql::refs(&params)).await.map_err(db)?.get(0)
            }
        })
    }

    /// The rights of `me` on this object's type part alone (no inheritance).
    async fn may_obj_direct<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, t: &str, path: &[Uuid], id: Uuid) -> Result<Direct> {
        if matches!(ctx.subject.decide(art, t, path), i3cm_core::rights::Decision::Blocked { .. }) {
            return Ok(Direct::Blocked);
        }
        // a block with a condition stops the objects it holds for
        for cond in ctx.subject.block_conds(art, t, path) {
            if self.cond_holds(c, ctx, t, &cond, id).await? {
                return Ok(Direct::Blocked);
            }
        }
        if ctx.subject.may(art, t, path) {
            return Ok(Direct::Yes);
        }
        for cond in ctx.subject.conds(art, t, path) {
            if self.cond_holds(c, ctx, t, &cond, id).await? {
                return Ok(Direct::Yes);
            }
        }
        Ok(Direct::No)
    }
}

impl Store {
    /// The live parts of `whole`, transitively (what deleting it deletes as well).
    pub async fn parts_deep<C: GenericClient>(&self, c: &C, tenant: Uuid, whole: Uuid) -> Result<Vec<Uuid>> {
        let mut out: Vec<Uuid> = vec![];
        let mut todo = vec![whole];
        while let Some(w) = todo.pop() {
            for r in self.model.catalog.references.iter().filter(|r| r.part_of) {
                let sql = format!(
                    "SELECT x.a_id FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE x.tenant_id=$1 AND x.b_id=$2 AND x.valid_to IS NULL",
                    ref_table(r)
                );
                for row in c.query(&sql, &[&tenant, &w]).await.map_err(db)? {
                    let p: Uuid = row.get(0);
                    if p != whole && !out.contains(&p) && out.len() < 10_000 {
                        out.push(p);
                        todo.push(p);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Does object `id` match filter `f` on entry type `t`, in the state the transaction of `c`
    /// sees (false when the object lacks the type or is deleted)? For bindable filters (hooks,
    /// events): no caller, time or paths involved.
    pub async fn object_matches<C: GenericClient>(&self, c: &C, ctx: &Ctx, t: &str, f: &Filter, id: Uuid) -> Result<bool> {
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(id)];
        let cond_sql = self.filter_sql(f, t, ctx, &mut params)?;
        let tb = crate::schema::type_table(self.model.require_type(t)?);
        let sql = format!(
            "SELECT EXISTS (SELECT 1 FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {cond_sql})"
        );
        Ok(c.query_one(&sql, &crate::sql::refs(&params)).await.map_err(db)?.get(0))
    }
}

/* ---------------------------------------------------------- filters in SQL */

use crate::schema::{col, type_table};
use crate::sql::param;
use i3cm_core::paths::{AttrRef, Filter, MeField, Operand, Step};
use i3cm_core::values::{to_val, Col};
use i3cm_core::BaseError;

/// State of one filter translation: entry type, request, whether other type parts are guarded
/// by read rights (free queries), and the guards built so far.
pub(crate) struct FilterSql<'a> {
    pub t: &'a str,
    pub ctx: &'a Ctx,
    pub guard: bool,
    pub readable: BTreeMap<String, String>,
}

impl Store {
    /// Joins over the reference tables of `steps`, starting at the entry object `x`. Returns
    /// the `FROM … WHERE …` part and the column of the object reached.
    fn path_sql(&self, steps: &[Step]) -> (String, String) {
        // the parser never yields an empty path; an empty one would match nothing
        if steps.is_empty() {
            return ("FROM (SELECT 1) r0 WHERE false".to_string(), "NULL".to_string());
        }
        let ends = |s: &Step| -> (&'static str, &'static str) {
            let (_, a, b) = step_table(&self.model, s);
            (a, b)
        };
        let tab = |s: &Step| step_table(&self.model, s).0;
        let mut from = format!("FROM {} r0", tab(&steps[0]));
        for (i, s) in steps.iter().enumerate().skip(1) {
            from.push_str(&format!(
                " JOIN {t} r{i} ON r{i}.tenant_id=r0.tenant_id AND r{i}.{c}=r{p}.{nx} AND r{i}.valid_to IS NULL",
                t = tab(s),
                c = ends(s).0,
                p = i - 1,
                nx = ends(&steps[i - 1]).1
            ));
        }
        let last = format!("r{}.{}", steps.len() - 1, ends(&steps[steps.len() - 1]).1);
        (format!("{from} WHERE r0.tenant_id=x.tenant_id AND r0.{}=x.object_id AND r0.valid_to IS NULL", ends(&steps[0]).0), last)
    }

    /// The tenant's zone ([`Store::zone_of`]) as an SQL operand of `AT TIME ZONE`, bound as a
    /// parameter: a zone name, or a fixed offset as an interval. The zone of the database session
    /// never plays a part.
    fn zone_sql(&self, q: &FilterSql, params: &mut Vec<Param>) -> String {
        match self.zone_of(q.ctx) {
            crate::Zone::Named(z) => {
                params.push(Box::new(z));
                format!("${}::text", params.len())
            }
            crate::Zone::Offset(secs) => {
                params.push(Box::new(secs as f64));
                format!("make_interval(secs => ${}::float8)", params.len())
            }
        }
    }

    /// `today()`: the calendar day in the tenant's zone at the store's clock.
    fn today_sql(&self, q: &FilterSql, params: &mut Vec<Param>) -> String {
        params.push(Box::new(self.now()));
        let now = params.len();
        let z = self.zone_sql(q, params);
        format!("((${now}::timestamptz AT TIME ZONE {z})::date)")
    }

    /// What a time operand is in SQL: a calendar day, a wall-clock time without zone (a day plus
    /// a quantity), or a point in time. Dates and wall-clock times are read in the tenant's zone
    /// when compared with a point in time.
    fn time_kind(&self, o: &Operand) -> Option<TimeKind> {
        use i3cm_core::values::Col;
        match o {
            Operand::Now | Operand::CreatedAt => Some(TimeKind::Instant),
            Operand::Today => Some(TimeKind::Day),
            Operand::Attr(a) => match self.attr_def_of(a).ok().map(|d| Col::of(&d.vt)) {
                Some(Col::Date) => Some(TimeKind::Day),
                Some(Col::Ts) => Some(TimeKind::Instant),
                _ => None,
            },
            Operand::Shifted(base, ..) => match self.time_kind(base)? {
                TimeKind::Instant => Some(TimeKind::Instant),
                _ => Some(TimeKind::Wall),
            },
            _ => None,
        }
    }

    /// A literal compared with a calendar day (`today()`, a shifted date) stays a day when written
    /// as one (`2026-01-31`); otherwise it is a point in time.
    fn lit_is_day(&self, other: Option<&Operand>, v: &serde_json::Value) -> bool {
        let day = v
            .as_str()
            .is_some_and(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok());
        day && matches!(other, Some(o @ (Operand::Today | Operand::Shifted(..))) if matches!(self.time_kind(o), Some(TimeKind::Day | TimeKind::Wall)))
    }

    /// The kind of either side of a comparison, literals included.
    fn side_kind(&self, o: &Operand, other: &Operand) -> Option<TimeKind> {
        match o {
            Operand::Lit(v)
                if matches!(
                    other,
                    Operand::Now | Operand::Today | Operand::CreatedAt | Operand::Shifted(..)
                ) =>
            {
                Some(if self.lit_is_day(Some(other), v) {
                    TimeKind::Day
                } else {
                    TimeKind::Instant
                })
            }
            _ => self.time_kind(o),
        }
    }

    fn attr_def_of(&self, a: &AttrRef) -> Result<i3cm_core::catalog::AttrDef> {
        let d = self.model.require_type(&a.owner)?;
        d.attributes.iter().find(|x| x.name == a.name).cloned().ok_or_else(|| BaseError::invalid("path.unknown_attribute", "no attribute with this name").with("name", a.name.clone()))
    }

    /// Wrap `cond` (on alias `o`, the object reached over `a.steps`) as an existence test.
    fn over_path(&self, a: &AttrRef, cond: &str) -> Result<String> {
        let (from, last) = self.path_sql(&a.steps);
        let ot = type_table(self.model.require_type(&a.owner)?);
        Ok(format!("EXISTS (SELECT 1 {from} AND EXISTS (SELECT 1 FROM {ot} o WHERE o.tenant_id=x.tenant_id AND o.object_id={last} AND o.valid_to IS NULL AND o.deleted_at IS NULL AND {cond}))"))
    }

    fn content_sql(field: &str) -> String {
        let c = match field {
            "mediaType" => "media_type",
            "size" => "size",
            _ => "sha256",
        };
        format!("(SELECT cn.{c} FROM content cn WHERE cn.tenant_id=x.tenant_id AND cn.object_id=x.object_id AND cn.valid_to IS NULL)")
    }

    /// A literal as a parameter typed like the operand it is compared with.
    fn lit_param(&self, other: Option<&Operand>, v: &serde_json::Value, params: &mut Vec<Param>) -> Result<String> {
        match other {
            // a day compared with a calendar day stays a day
            Some(o @ (Operand::Today | Operand::Shifted(..))) if self.lit_is_day(Some(o), v) => {
                let d =
                    chrono::NaiveDate::parse_from_str(v.as_str().unwrap_or_default(), "%Y-%m-%d")
                        .map_err(|_| BaseError::invalid("path.bad_filter", "not a date"))?;
                params.push(Box::new(d));
                return Ok(format!("${}::date", params.len()));
            }
            // a date compared with a shifted operand: as a point in time
            Some(Operand::Now | Operand::Today | Operand::CreatedAt | Operand::Shifted(..)) => {
                let s = i3cm_core::paths::point_in_time(v)
                    .ok_or_else(|| BaseError::invalid("path.bad_filter", "a point in time is compared with a date (YYYY-MM-DD) or a date-time with offset (RFC 3339)").with("value", v.to_string()))?;
                let t = chrono::DateTime::parse_from_rfc3339(&s).map_err(|_| BaseError::invalid("path.bad_filter", "not a point in time"))?.with_timezone(&chrono::Utc);
                params.push(Box::new(t));
                return Ok(format!("${}::timestamptz", params.len()));
            }
            Some(Operand::Attr(a)) => {
                let mut ad = self.attr_def_of(a)?;
                ad.required = false;
                // a list is compared with one value of its elements
                ad.list = false;
                params.push(param(&to_val(&ad, v)?, Col::of(&ad.vt), false));
            }
            Some(Operand::Count(_)) => {
                let n = v.as_i64().ok_or_else(|| BaseError::invalid("path.bad_filter", "count() is compared with a whole number"))?;
                params.push(Box::new(n));
            }
            Some(Operand::Content("size")) => {
                let n = v.as_i64().ok_or_else(|| BaseError::invalid("path.bad_filter", "the content size is compared with a whole number"))?;
                params.push(Box::new(n));
            }
            Some(Operand::Content(_)) => {
                let s = v.as_str().ok_or_else(|| BaseError::invalid("path.bad_filter", "this content field is compared with a text"))?;
                params.push(Box::new(s.to_string()));
            }
            _ => return Err(BaseError::invalid("path.bad_filter", "a comparison needs an attribute or a content field")),
        }
        Ok(format!("${}", params.len()))
    }

    /// SQL of an operand; attributes over a path appear as `o.<col>` (the caller wraps them).
    fn operand_sql(&self, q: &mut FilterSql, o: &Operand, other: Option<&Operand>, params: &mut Vec<Param>) -> Result<String> {
        Ok(match o {
            Operand::Attr(a) if a.steps.is_empty() => self.entry_attr(q, a, params)?,
            Operand::Attr(a) => format!("o.{}", col(&a.name)),
            Operand::Content(f) => match self.content_guard(q, params)? {
                Some(r) => format!("(CASE WHEN {r} THEN {} END)", Self::content_sql(f)),
                None => Self::content_sql(f),
            },
            Operand::Now => "now()".into(),
            Operand::Today => self.today_sql(q, params),
            Operand::CreatedAt => CREATED_AT.into(),
            Operand::Shifted(base, op, n, unit) => {
                let b = match base.as_ref() {
                    Operand::Now => "now()".to_string(),
                    Operand::CreatedAt => CREATED_AT.to_string(),
                    Operand::Today => self.today_sql(q, params),
                    Operand::Attr(a) if a.steps.is_empty() => self.entry_attr(q, a, params)?,
                    Operand::Attr(a) => format!("o.{}", col(&a.name)),
                    _ => return Err(BaseError::invalid("path.bad_filter", "a quantity is added to now(), today() or a date attribute")),
                };
                // numbers and units come from the parser (closed list), not from input text
                format!("({b} {op} interval '{n} {unit}')")
            }
            Operand::Lit(v) => self.lit_param(other, v, params)?,
            Operand::Count(a) => {
                let c = if a.steps.is_empty() { self.entry_attr(q, a, params)? } else { format!("o.{}", col(&a.name)) };
                format!("COALESCE(cardinality({c}), 0)::bigint")
            }
        })
    }

    /// Is the operand a list attribute?
    fn list_attr<'b>(&self, o: &'b Operand) -> Option<&'b AttrRef> {
        match o {
            Operand::Attr(a) if self.attr_def_of(a).is_ok_and(|d| d.list) => Some(a),
            _ => None,
        }
    }

    /// SQL for a filter of the catalog on the entry object `x` of type `t`; `$1` is the tenant.
    pub fn filter_sql(&self, f: &Filter, t: &str, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        self.fsql(&mut FilterSql { t, ctx, guard: false, readable: BTreeMap::new() }, f, params)
    }

    /// SQL for a free query's filter on `x` of type `t`: values of other type parts of the
    /// object (supertypes, hosts, attached types, their texts) count only where the caller may
    /// read that part; elsewhere they are absent, so the result reveals nothing about them.
    pub fn query_filter_sql(&self, f: &Filter, t: &str, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        self.fsql(&mut FilterSql { t, ctx, guard: true, readable: BTreeMap::new() }, f, params)
    }

    /// Condition: the caller may read type part `owner` of the entry object `x` (built once per
    /// filter and owner).
    pub(crate) fn readable_part(&self, q: &mut FilterSql, owner: &str, params: &mut Vec<Param>) -> Result<String> {
        if let Some(c) = q.readable.get(owner) {
            return Ok(c.clone());
        }
        let a = self.access(q.ctx, Art::Read, owner)?;
        let c = if a.is_empty() {
            "false".to_string()
        } else {
            let clause = self.rights_clause(&a, q.ctx, params)?;
            let tb = type_table(self.model.require_type(owner)?);
            format!(
                "x.object_id IN (SELECT x.object_id FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {clause})"
            )
        };
        q.readable.insert(owner.to_string(), c.clone());
        Ok(c)
    }

    /// Condition that the caller may read a type part that can carry the content of the entry
    /// object (supertypes, required hosts, attachable types of active modules), for free queries
    /// when the entry type itself carries none (else none).
    fn content_guard(&self, q: &mut FilterSql, params: &mut Vec<Param>) -> Result<Option<String>> {
        if !q.guard {
            return Ok(None);
        }
        let mut owners: Vec<String> = vec![];
        for d in self.model.path_types(q.t).into_iter().chain(self.model.attachable_types(q.t)) {
            if d.content.is_some() && !q.ctx.inactive.contains(i3cm_core::Model::module_of(&d.name)) && !owners.contains(&d.name) {
                owners.push(d.name.clone());
            }
        }
        if owners.iter().any(|o| o == q.t) {
            return Ok(None);
        }
        if owners.is_empty() {
            return Ok(Some("false".into()));
        }
        let mut parts = vec![];
        for o in owners {
            parts.push(self.readable_part(q, &o, params)?);
        }
        Ok(Some(format!("({})", parts.join(" OR "))))
    }

    /// An attribute of the entry object (own, inherited, host or attached), guarded if asked.
    fn entry_attr(&self, q: &mut FilterSql, a: &AttrRef, params: &mut Vec<Param>) -> Result<String> {
        let v = self.attr_col(q.t, &a.owner, &a.name);
        if !q.guard || a.owner == q.t {
            return Ok(v);
        }
        let r = self.readable_part(q, &a.owner, params)?;
        Ok(format!("(CASE WHEN {r} THEN {v} END)"))
    }

    fn fsql(&self, q: &mut FilterSql, f: &Filter, params: &mut Vec<Param>) -> Result<String> {
        let path_attr = |o: &Operand| -> Option<AttrRef> { o.path_attr().cloned() };
        Ok(match f {
            Filter::And(a, b) => format!("({} AND {})", self.fsql(q, a, params)?, self.fsql(q, b, params)?),
            Filter::Or(a, b) => format!("({} OR {})", self.fsql(q, a, params)?, self.fsql(q, b, params)?),
            // two-valued: an absent value makes a comparison false, so its negation true
            Filter::Not(a) => format!("(({}) IS NOT TRUE)", self.fsql(q, a, params)?),
            Filter::RefMe(steps) => {
                // in a free query, the first end must belong to a type part the caller may read
                let guard = match (q.guard, steps.first()) {
                    (true, Some(s0)) => {
                        let owner = self.model.ref_def(&s0.reference).map(|d| if s0.from_holder { d.holder.type_name.clone() } else { d.target.type_name.clone() });
                        match owner {
                            Some(o) if o != q.t && o != i3cm_core::catalog::ANY => format!("{} AND ", self.readable_part(q, &o, params)?),
                            _ => String::new(),
                        }
                    }
                    _ => String::new(),
                };
                params.push(Box::new(q.ctx.subject.carriers.clone()));
                let me = params.len();
                let (from, last) = self.path_sql(steps);
                format!("({guard}EXISTS (SELECT 1 {from} AND {last} = ANY(${me})))")
            }
            Filter::Me(field) => {
                params.push(Box::new(q.ctx.subject.carriers.clone()));
                let me = params.len();
                match field {
                    MeField::Id => format!("(x.object_id = ANY(${me}))"),
                    MeField::CreatedBy => format!(
                        "EXISTS (SELECT 1 FROM object ob WHERE ob.tenant_id=x.tenant_id AND ob.id=x.object_id AND ob.created_by = ANY(${me}))"
                    ),
                }
            }
            Filter::CreatedByOver(steps) => {
                params.push(Box::new(q.ctx.subject.carriers.clone()));
                let me = params.len();
                let (from, last) = self.path_sql(steps);
                format!("(EXISTS (SELECT 1 {from} AND EXISTS (SELECT 1 FROM object ob WHERE ob.tenant_id=x.tenant_id AND ob.id={last} AND ob.created_by = ANY(${me}))))")
            }
            Filter::RefExists(steps, yes) => {
                let (from, _) = self.path_sql(steps);
                format!("{}EXISTS (SELECT 1 {from})", if *yes { "" } else { "NOT " })
            }
            Filter::AttrExists(a, yes) if self.attr_def_of(a).is_ok_and(|d| d.list) => {
                // a list exists when it has a value; an empty list counts as absent
                let c = if a.steps.is_empty() { self.entry_attr(q, a, params)? } else { format!("o.{}", col(&a.name)) };
                let has = format!("COALESCE(cardinality({c}), 0) > 0");
                let e = if a.steps.is_empty() { format!("({has})") } else { self.over_path(a, &has)? };
                if *yes { e } else { format!("(NOT {e})") }
            }
            Filter::AttrExists(a, yes) => {
                if a.steps.is_empty() {
                    format!("{} IS {}NULL", self.entry_attr(q, a, params)?, if *yes { "NOT " } else { "" })
                } else {
                    let e = self.over_path(a, &format!("o.{} IS NOT NULL", col(&a.name)))?;
                    if *yes { e } else { format!("NOT {e}") }
                }
            }
            Filter::Text(tt, yes) => {
                let owner = self.model.catalog.text_types.iter().find(|x| &x.name == tt).map(|x| x.owner.clone()).unwrap_or_default();
                let guard = if q.guard && owner != q.t { format!("{} AND ", self.readable_part(q, &owner, params)?) } else { String::new() };
                params.push(Box::new(tt.clone()));
                format!(
                    "{}({guard}EXISTS (SELECT 1 FROM text_part tp WHERE tp.tenant_id=x.tenant_id AND tp.object_id=x.object_id AND tp.text_type=${} AND tp.valid_to IS NULL))",
                    if *yes { "" } else { "NOT " },
                    params.len()
                )
            }
            Filter::HasContent(yes) => {
                let guard = self.content_guard(q, params)?.map(|r| format!("{r} AND ")).unwrap_or_default();
                format!(
                    "{}({guard}EXISTS (SELECT 1 FROM content cn WHERE cn.tenant_id=x.tenant_id AND cn.object_id=x.object_id AND cn.valid_to IS NULL))",
                    if *yes { "" } else { "NOT " }
                )
            }
            Filter::In(o, vals) => {
                let lhs = self.operand_sql(q, o, None, params)?;
                let mut items = vec![];
                for v in vals {
                    items.push(self.lit_param(Some(o), v, params)?);
                }
                // a list contains one of the values: `= ANY` per value takes the element type of
                // the column (an ARRAY[...] of untyped parameters would be text[])
                let cond = if self.list_attr(o).is_some() {
                    format!("({})", items.iter().map(|i| format!("{i} = ANY({lhs})")).collect::<Vec<_>>().join(" OR "))
                } else {
                    format!("{lhs} IN ({})", items.join(", "))
                };
                match path_attr(o) {
                    Some(a) => self.over_path(&a, &cond)?,
                    None => format!("({cond})"),
                }
            }
            Filter::Cmp(a, op, b) => {
                let l = self.operand_sql(q, a, Some(b), params)?;
                let r = self.operand_sql(q, b, Some(a), params)?;
                let cond = match (self.list_attr(a), self.list_attr(b)) {
                    // `list = v`: the list contains v; `list != v`: it does not
                    (Some(_), _) => {
                        if *op == "=" {
                            format!("({r} = ANY({l}))")
                        } else {
                            format!("(({r} = ANY({l})) IS NOT TRUE)")
                        }
                    }
                    (_, Some(_)) => {
                        if *op == "=" {
                            format!("({l} = ANY({r}))")
                        } else {
                            format!("(({l} = ANY({r})) IS NOT TRUE)")
                        }
                    }
                    _ => {
                        // a day or wall-clock time against a point in time: read in the tenant's
                        // zone (midnight local), never in the zone of the database session
                        let local = |x: String, params: &mut Vec<Param>| {
                            format!(
                                "(({x})::timestamp AT TIME ZONE {})",
                                self.zone_sql(q, params)
                            )
                        };
                        let (l, r) = match (self.side_kind(a, b), self.side_kind(b, a)) {
                            (Some(TimeKind::Instant), Some(TimeKind::Day | TimeKind::Wall)) => {
                                (l, local(r, params))
                            }
                            (Some(TimeKind::Day | TimeKind::Wall), Some(TimeKind::Instant)) => {
                                (local(l, params), r)
                            }
                            _ => (l, r),
                        };
                        format!("({l} {} {r})", if *op == "!=" { "<>" } else { op })
                    }
                };
                match path_attr(a).or_else(|| path_attr(b)) {
                    Some(p) => self.over_path(&p, &cond)?,
                    None => cond,
                }
            }
        })
    }

    /// Column of attribute `n` (defined on `owner`) for the entry object `x` of type `t`: the
    /// entry table itself, or a subquery on the owner's table for inherited, host or attached
    /// attributes (absent, so NULL, when the owner type is not attached).
    pub(crate) fn attr_col(&self, t: &str, owner: &str, n: &str) -> String {
        if owner == t {
            format!("x.{}", col(n))
        } else {
            let tb = type_table(self.model.require_type(owner).expect("checked type"));
            format!("(SELECT o.{} FROM {tb} o WHERE o.tenant_id=x.tenant_id AND o.object_id=x.object_id AND o.valid_to IS NULL AND o.deleted_at IS NULL)", col(n))
        }
    }
}

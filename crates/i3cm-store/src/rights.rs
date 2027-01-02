//! Rights in SQL: rooms and their ancestors.
//!
//! The rights of `me` for one art and type are the rooms where a plus right acts (`grant`) and the
//! rooms where a block acts (`block`, see [`i3cm_core::rights::RoomSets`]). An object is allowed
//! when one of its placements lies in a room below (or at) a `grant` room and none lies below a
//! `block` room: one `EXISTS` over `object_room` and `room_anc` each, no room tree in memory.

use crate::Store;
use crate::context::{Ctx, db};
use crate::schema::ref_table;
use crate::sql::Param;
use i3cm_core::Result;
use i3cm_core::catalog::Art;
use i3cm_core::rights::{Places, RoomSets};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// What `me` may do with a type part: the rooms where rights act, rooms readable as objects
/// through an assignment there, and the rights that reach a part through its wholes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    /// The type part the access is for (the table `x` of the queries).
    pub t: String,
    pub sets: RoomSets,
    /// Rooms whose room object may be read because a carrier of `me` holds an assignment there
    /// (only for reading `base:Room`).
    pub own_rooms: Vec<Uuid>,
    /// The tenant's root: a grant there covers every placed object without asking for its rooms.
    pub root: Uuid,
    /// Objects of the type may lie in a park room, which neither the guardian role nor a right at
    /// the root reaches: "everything" then means "everything under the root" (not for the kernel).
    pub parks: bool,
    /// The caller's own room when objects of the type may lie there (nil otherwise): a block at
    /// the root does not reach it.
    pub personal: Uuid,
    /// Parts take the rights on their wholes: per group of placement origins
    /// (`whole:<reference>:<level>`), the rooms where a right on a whole type up the chain acts.
    pub wholes: Vec<WholeAccess>,
    /// The access is for reading: hidden objects count as not readable (see
    /// [`Store::hidden_sql`]).
    pub read: bool,
    /// Rights on other types that cover the part in objects carrying (or not carrying) a type:
    /// for `base:Structure` those on the room part of rooms and on the folder part of the rest,
    /// for `base:Folder` those on each folder type (see [`i3cm_core::Model::rights_types`]). A
    /// plus right of a variant allows its objects, a block of one stops them.
    pub variants: Vec<Variant>,
    /// For `base:Folder`: rights on a folder type that reach the folder part of the sub-folders
    /// (and compartments) of folders of that type, one level down, as rights on a whole do;
    /// only where the parent folder carries the type.
    pub parents: Vec<ParentGrant>,
    /// The tenant's protected rooms, for an access that counts only placements outside them
    /// (writing: a path through a protected room grants only the arts free under protection);
    /// empty for every other access.
    pub unprotected: Vec<Uuid>,
}

/// A right on folder type `ft` at the rooms `grant` (minus `block`), reaching the folder part of
/// an object whose parent folder carries `ft` and lies there. `link` is the table of
/// `base:Folder.parent`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParentGrant {
    pub link: String,
    pub ft: String,
    pub all: bool,
    pub grant: Vec<Uuid>,
    pub block: Vec<Uuid>,
}

/// The rights of another type part, for the objects that carry type `has` (`negate`: that do
/// not carry it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Variant {
    pub has: String,
    pub negate: bool,
    pub access: Access,
}

/// The rights reaching a part through the placements it has from its wholes: a placement whose
/// origin is one of `origins` allows the part when it lies below a `grant` room (or `all`), unless
/// one of those placements lies below a `block` room.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WholeAccess {
    pub origins: Vec<String>,
    pub all: bool,
    pub grant: Vec<Uuid>,
    pub block: Vec<Uuid>,
}

impl Access {
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
            && self.own_rooms.is_empty()
            && self.wholes.is_empty()
            && self.variants.iter().all(|v| v.access.is_empty())
            && self.parents.is_empty()
    }

    /// Whether two accesses give the same rights (whatever type part each is for).
    pub fn same_rights(&self, o: &Access) -> bool {
        self.sets == o.sets
            && self.own_rooms == o.own_rooms
            && self.wholes == o.wholes
            && self.variants == o.variants
            && self.parents == o.parents
    }
}

/// Outcome of the rights of `me` on one object, before the rights through its wholes.
enum Direct {
    Yes,
    No,
    /// A block stops it here; no right through a whole helps.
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
/// table, or for `_room` the object's placements.
pub(crate) fn step_table(m: &i3cm_core::Model, s: &Step) -> (String, &'static str, &'static str) {
    if s.is_room() {
        return ("object_room".to_string(), "object_id", "room_id");
    }
    let (a, b) = if s.from_holder { ("a_id", "b_id") } else { ("b_id", "a_id") };
    (ref_table(m.ref_def(&s.reference).expect("checked reference")), a, b)
}

/// `EXISTS`: object `x` has a current placement in a room below (or at) one of the rooms in
/// parameter `$n`.
pub(crate) fn placed_below(n: usize) -> String {
    format!(
        // the rooms below are expanded once per query (an InitPlan; room ids are unique across
        // tenants), each row then only looks up its placements
        "EXISTS (SELECT 1 FROM object_room p WHERE p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.valid_to IS NULL \
         AND p.room_id = ANY(ARRAY(SELECT a.room_id FROM room_anc a WHERE a.anc_id = ANY(${n}))))"
    )
}

/// [`placed_below`], counting only placements outside the protected areas in parameter `$k`.
fn placed_below_free(n: usize, k: Option<usize>) -> String {
    let Some(k) = k else { return placed_below(n) };
    format!(
        "EXISTS (SELECT 1 FROM object_room p WHERE p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.valid_to IS NULL \
         AND p.room_id = ANY(ARRAY(SELECT a.room_id FROM room_anc a WHERE a.anc_id = ANY(${n}))) \
         AND NOT p.room_id = ANY(ARRAY(SELECT a.room_id FROM room_anc a WHERE a.anc_id = ANY(${k}))))"
    )
}

/// `EXISTS`: object `x` has a current placement with an origin in parameter `$o`, in a room below
/// one of the rooms in parameter `$n` (any room when `n` is none).
fn placed_by(o: usize, n: Option<usize>) -> String {
    placed_by_free(o, n, None)
}

/// [`placed_by`], counting only placements outside the protected areas in parameter `$k`.
fn placed_by_free(o: usize, n: Option<usize>, k: Option<usize>) -> String {
    let rooms =
        n.map(|n| format!(" AND p.room_id = ANY(ARRAY(SELECT a.room_id FROM room_anc a WHERE a.anc_id = ANY(${n})))")).unwrap_or_default();
    let free = k
        .map(|k| format!(" AND NOT p.room_id = ANY(ARRAY(SELECT a.room_id FROM room_anc a WHERE a.anc_id = ANY(${k})))"))
        .unwrap_or_default();
    format!(
        "EXISTS (SELECT 1 FROM object_room p WHERE p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.valid_to IS NULL AND p.origin = ANY(${o}){rooms}{free})"
    )
}

/// The parameter of the protected areas an access leaves out (`None`: it counts every placement).
fn unprotected_param(a: &Access, params: &mut Vec<Param>) -> Option<usize> {
    if a.unprotected.is_empty() {
        return None;
    }
    params.push(Box::new(a.unprotected.clone()));
    Some(params.len())
}

/// A text for `LIKE` that matches only itself: `\`, `%` and `_` escaped with `\` (the default
/// escape character of `LIKE`).
pub(crate) fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Creation time of the entry object `x`.
const CREATED_AT: &str = "(SELECT ob.created_at FROM object ob WHERE ob.tenant_id=x.tenant_id AND ob.id=x.object_id)";

/// Most wholes above the objects of one change (all levels): a change of a part versions each.
pub const MAX_WHOLES: usize = 10_000;

impl Store {
    /// The rooms under which `me` may perform `art` on type `t`.
    pub fn access(&self, ctx: &Ctx, art: Art, t: &str) -> Result<Access> {
        let mut a = Access { t: t.to_string(), root: ctx.root, read: art == Art::Read, ..Access::default() };
        // types of modules not active in the tenant do not exist for it
        if ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
            return Ok(a);
        }
        // the name (`base:Structure`) of a room is covered as its room part, of a folder as its
        // folder part; a right on `*` covers either
        if t == STRUCTURE {
            let room = self.access(ctx, art, ROOM)?;
            let folder = self.access(ctx, art, FOLDER)?;
            a.variants = vec![
                Variant { has: ROOM.to_string(), negate: false, access: room },
                Variant { has: ROOM.to_string(), negate: true, access: folder },
            ];
            return Ok(a);
        }
        a.sets = ctx.subject.room_sets(art, t);
        a.parks = !ctx.subject.root.is_nil() && !ctx.subject.account.is_nil() && self.model.parkable(t);
        if a.parks && (t == i3cm_core::catalog::ANY || self.model.is_settings(t) || t == ROOM) {
            a.personal = ctx.subject.personal;
        }
        if art == Art::Read && t == ROOM {
            a.own_rooms = ctx.subject.assigned_rooms.clone();
        }
        // rights on a folder type cover the folder part of its objects
        if t == FOLDER {
            let link = self.model.ref_def(i3cm_core::catalog::FOLDER_PARENT).map(crate::schema::ref_table);
            for ft in self.model.folder_subtypes() {
                let v = self.access(ctx, art, &ft)?;
                if art.on_object()
                    && let Some(link) = &link
                    && !v.sets.is_empty()
                {
                    a.parents.push(ParentGrant {
                        link: link.clone(),
                        ft: ft.clone(),
                        all: v.sets.all,
                        grant: v.sets.grant.clone(),
                        block: v.sets.block.clone(),
                    });
                }
                if !v.is_empty() || !v.sets.block.is_empty() {
                    a.variants.push(Variant { has: ft, negate: false, access: v });
                }
            }
        }
        if art.on_object() && !a.sets.all {
            // a branch through wholes whose rooms the direct right covers adds nothing: such a
            // placement lies below a room of the direct right already
            let direct = &a.sets.grant;
            a.wholes = self
                .whole_access(ctx, art, t)
                .into_iter()
                .filter(|w| !((!a.parks && direct.contains(&a.root)) || (!w.all && w.grant.iter().all(|r| direct.contains(r)))))
                .collect();
        }
        Ok(a)
    }

    /// The rights reaching a part of type `t` through its wholes, grouped by equal room sets (in
    /// most tenants one group per part type).
    fn whole_access(&self, ctx: &Ctx, art: Art, t: &str) -> Vec<WholeAccess> {
        let mut out: Vec<WholeAccess> = vec![];
        for o in self.model.whole_plan(t).iter() {
            let mut w = WholeAccess::default();
            for wt in o.types.iter().filter(|wt| !ctx.inactive.contains(i3cm_core::Model::module_of(wt))) {
                let s = ctx.subject.room_sets(art, wt);
                w.all |= s.all;
                w.grant.extend(s.grant);
                w.block.extend(s.block);
            }
            if !w.all && w.grant.is_empty() {
                continue;
            }
            w.grant.sort();
            w.grant.dedup();
            w.block.sort();
            w.block.dedup();
            if w.all {
                w.grant.clear();
            }
            match out.iter_mut().find(|x| x.all == w.all && x.grant == w.grant && x.block == w.block) {
                Some(x) => x.origins.push(o.origin.clone()),
                None => out.push(WholeAccess { origins: vec![o.origin.clone()], ..w }),
            }
        }
        out
    }

    /// ` AND …` for the blocks of an access and of its variants (none: empty).
    fn block_sql(a: &Access, params: &mut Vec<Param>) -> String {
        let mut s = Self::own_block_sql(a, params);
        for v in &a.variants {
            let inner = Self::block_sql(&v.access, params);
            if let Some(inner) = inner.strip_prefix(" AND ") {
                let cond = Self::variant_cond(v, params);
                s.push_str(&format!(" AND (NOT {cond} OR ({inner}))"));
            }
        }
        s
    }

    /// Condition on `x`: it carries (or does not carry) the type of variant `v`.
    fn variant_cond(v: &Variant, params: &mut Vec<Param>) -> String {
        params.push(Box::new(v.has.clone()));
        format!(
            "{}EXISTS (SELECT 1 FROM object_type vt WHERE vt.tenant_id=x.tenant_id AND vt.object_id=x.object_id AND vt.type_name=${} AND vt.valid_to IS NULL AND vt.deleted_at IS NULL)",
            if v.negate { "NOT " } else { "" },
            params.len()
        )
    }

    /// Condition on `x`: its parent folder carries the folder type of `p` and lies below a room
    /// where the right on that type acts (anywhere under the root for `all`), and below none of
    /// its blocks.
    fn parent_sql(a: &Access, p: &ParentGrant, params: &mut Vec<Param>) -> String {
        params.push(Box::new(p.ft.clone()));
        let t = params.len();
        let below = |n: usize, free: &str| {
            format!(
                "EXISTS (SELECT 1 FROM object_room pr WHERE pr.tenant_id=pl.tenant_id AND pr.object_id=pl.b_id AND pr.valid_to IS NULL \
                 AND pr.room_id = ANY(ARRAY(SELECT ra.room_id FROM room_anc ra WHERE ra.anc_id = ANY(${n}))){free})"
            )
        };
        params.push(Box::new(if p.all { vec![a.root] } else { p.grant.clone() }));
        let g = params.len();
        // a parent placement in a protected room passes no write on (as [`placed_below_free`]):
        // the grant counts through a placement outside them
        let free = unprotected_param(a, params)
            .map(|k| format!(" AND NOT pr.room_id = ANY(ARRAY(SELECT ra.room_id FROM room_anc ra WHERE ra.anc_id = ANY(${k})))"))
            .unwrap_or_default();
        let mut cond = below(g, &free);
        if !p.block.is_empty() {
            params.push(Box::new(p.block.clone()));
            cond = format!("{cond} AND NOT {}", below(params.len(), ""));
        }
        format!(
            "EXISTS (SELECT 1 FROM {} pl JOIN object_type pt ON pt.tenant_id=pl.tenant_id AND pt.object_id=pl.b_id AND pt.type_name=${t} \
             AND pt.valid_to IS NULL AND pt.deleted_at IS NULL WHERE pl.tenant_id=x.tenant_id AND pl.a_id=x.object_id AND pl.valid_to IS NULL AND {cond})",
            p.link
        )
    }

    /// The plus branches of an access: direct, through wholes, and those of its variants (each
    /// limited to the variant's objects).
    fn grant_branches(a: &Access, params: &mut Vec<Param>) -> Vec<String> {
        let mut out = Self::direct_branches(a, params);
        if out.iter().any(|p| p == "true") {
            return out;
        }
        for w in &a.wholes {
            out.push(Self::whole_sql(a, w, params));
        }
        for p in &a.parents {
            out.push(Self::parent_sql(a, p, params));
        }
        for v in &a.variants {
            if v.access.is_empty() {
                continue;
            }
            let cond = Self::variant_cond(v, params);
            for b in Self::grant_branches(&v.access, params) {
                out.push(if b == "true" { cond.clone() } else { format!("{cond} AND {b}") });
            }
        }
        out
    }

    /// ` AND NOT …` for the blocks of an access itself (none: empty).
    fn own_block_sql(a: &Access, params: &mut Vec<Param>) -> String {
        if a.sets.block.is_empty() {
            return String::new();
        }
        // a block at the root covers everything, the park rooms outside it included, but not the
        // caller's own room
        if a.sets.block.contains(&a.root) {
            if a.personal.is_nil() {
                return " AND false".to_string();
            }
            params.push(Box::new(vec![a.personal]));
            let mut s = format!(" AND {}", placed_below(params.len()));
            let rest: Vec<Uuid> = a.sets.block.iter().copied().filter(|r| *r != a.root).collect();
            if !rest.is_empty() {
                params.push(Box::new(rest));
                s.push_str(&format!(" AND NOT {}", placed_below(params.len())));
            }
            return s;
        }
        params.push(Box::new(a.sets.block.clone()));
        format!(" AND NOT {}", placed_below(params.len()))
    }

    /// Condition on the part `x` for the rights reaching it through its wholes: a placement it
    /// has from them, below a room where a right on a whole type acts, and none below a block.
    fn whole_sql(a: &Access, w: &WholeAccess, params: &mut Vec<Param>) -> String {
        // before any parameter: an untyped statement refuses one it does not use
        if w.block.contains(&a.root) {
            return "false".to_string();
        }
        params.push(Box::new(w.origins.clone()));
        let o = params.len();
        let grant = if !a.parks && (w.all || w.grant.contains(&a.root)) {
            None
        } else if w.all {
            params.push(Box::new(vec![a.root]));
            Some(params.len())
        } else {
            params.push(Box::new(w.grant.clone()));
            Some(params.len())
        };
        let k = unprotected_param(a, params);
        let mut s = placed_by_free(o, grant, k);
        if !w.block.is_empty() {
            params.push(Box::new(w.block.clone()));
            s = format!("{s} AND NOT {}", placed_by(o, Some(params.len())));
        }
        s
    }

    /// The direct (not through wholes) branches of an access, each a condition on `x`.
    fn direct_branches(a: &Access, params: &mut Vec<Param>) -> Vec<String> {
        let mut out = vec![];
        if !a.parks && (a.sets.all || a.sets.grant.contains(&a.root)) && a.unprotected.is_empty() {
            // everything placed lies below the root (or, for a type that never lies in a park
            // room, may be taken as if)
            out.push("true".to_string());
        } else if a.sets.all || (!a.parks && a.sets.grant.contains(&a.root)) {
            // under the root, and at the rooms outside it where a right of the guardian acts (a park
            // room, the person's own room)
            let mut rooms = vec![a.root];
            rooms.extend(a.sets.grant.iter().copied());
            params.push(Box::new(rooms));
            let n = params.len();
            let k = unprotected_param(a, params);
            out.push(placed_below_free(n, k));
        } else if !a.sets.grant.is_empty() {
            params.push(Box::new(a.sets.grant.clone()));
            let n = params.len();
            let k = unprotected_param(a, params);
            out.push(placed_below_free(n, k));
        }
        if !a.own_rooms.is_empty() {
            params.push(Box::new(a.own_rooms.clone()));
            out.push(format!("x.object_id = ANY(${})", params.len()));
        }
        out
    }

    /// One boolean SQL condition on `x.object_id` (the object's state `s` joined as well, for
    /// callers that need it). Pushes its parameters; `$1` must be the tenant.
    pub fn rights_clause(&self, a: &Access, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        let mut parts: Vec<String> = Self::grant_branches(a, params).into_iter().map(|b| format!("({b})")).collect();
        let any = match parts.len() {
            0 => "false".to_string(),
            1 => parts.pop().unwrap(),
            _ => format!("({})", parts.join(" OR ")),
        };
        let mut blocks = Self::block_sql(a, params);
        blocks.push_str(&self.hidden_sql(a, ctx, params)?);
        Ok(if blocks.is_empty() { any } else { format!("({any}{blocks})") })
    }

    /// Branch conditions for a paged `UNION`: one per part of the access, each a condition on
    /// `x` without `OR`. Pushes the parameters.
    ///
    /// TODO: each branch carries its own copy of the hidden-object condition, so the set of
    /// hidden objects is built and hashed once per branch (and, in a search, per configuration).
    /// Measured with 100,000 hidden objects: three branches 132 ms and about 90 MB at the peak, one
    /// branch 39 ms and 31 MB. One set per statement (a CTE at the top, or an array passed as a
    /// parameter) needs the callers that assemble the branches to share it.
    pub fn rights_branches(&self, a: &Access, ctx: &Ctx, params: &mut Vec<Param>) -> Result<Vec<String>> {
        let mut out = Self::grant_branches(a, params);
        let mut blocks = Self::block_sql(a, params);
        blocks.push_str(&self.hidden_sql(a, ctx, params)?);
        if !blocks.is_empty() {
            for b in &mut out {
                b.push_str(&blocks);
            }
        }
        Ok(out)
    }

    /// May `me` perform `art` on type part `t` of object `id`, which lies at `places`? The same
    /// answer as the list queries give with [`Store::rights_clause`]. A hidden object exists only
    /// for a caller who may hide it (whatever `show_hidden` says: this is about one object), for
    /// every art: who may not hide it can neither read nor write it.
    pub async fn may_obj<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, t: &str, places: &Places, id: Uuid) -> Result<bool> {
        let scope = ctx.subject.check_scope(art);
        let may = self.may_obj_raw(c, ctx, art, t, places, id).await?
            && (art == Art::Hide || !ctx.hides || self.hidden_seen(c, ctx, id, places).await?);
        Ok(scope.map_or(may, |s| s.done(may)))
    }

    /// Whether object `id` (lying at `places`) is not hidden, or the caller may see it hidden.
    pub(crate) async fn hidden_seen<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, places: &Places) -> Result<bool> {
        if !ctx.hides || self.hidden_of(c, ctx, id).await?.is_none() {
            return Ok(true);
        }
        let types = crate::read::types_of(c, ctx.tenant, id, None).await?;
        self.may_hide(c, ctx, id, places, &types).await
    }

    /// May `me` hide object `id` (and see it hidden)? `hide` on one of the types the object
    /// carries (or a supertype of one) in one of its rooms, as rights through its wholes give it
    /// too; reading is asked separately.
    pub(crate) async fn may_hide<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        places: &Places,
        types: &BTreeMap<String, bool>,
    ) -> Result<bool> {
        if ctx.subject.may(Art::Hide, i3cm_core::catalog::ANY, places) {
            return Ok(true);
        }
        for t in self.model.table_types(&types.keys().cloned().collect()) {
            if !ctx.inactive.contains(i3cm_core::Model::module_of(&t)) && self.may_obj_raw(c, ctx, Art::Hide, &t, places, id).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// [`Store::may_obj`] without asking whether the object is hidden.
    pub(crate) async fn may_obj_raw<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        art: Art,
        t: &str,
        places: &Places,
        id: Uuid,
    ) -> Result<bool> {
        // one check: what a protection refused in it is noted for this refusal alone
        let scope = ctx.subject.check_scope(art);
        let may = self.may_obj_raw_in(c, ctx, art, t, places, id).await?;
        Ok(scope.map_or(may, |s| s.done(may)))
    }

    async fn may_obj_raw_in<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, t: &str, places: &Places, id: Uuid) -> Result<bool> {
        // a protected room is written by nobody but the kernel: its own name and attributes, its
        // placement and its delete (what lies in it is protected through its path)
        if let Some(room) = self.protected_itself(ctx, art, id) {
            if self.may_obj_unprotected(c, ctx, art, t, places, id).await? {
                ctx.subject.note_protect_hit(room, art);
            }
            return Ok(false);
        }
        // an object none of whose own placements lies outside a protection is written by nobody
        // but the kernel, whatever rule or whole placements it has elsewhere
        if let Some(room) = self.object_protection(c, ctx, art, id).await? {
            if self.may_obj_unprotected(c, ctx, art, t, places, id).await? {
                ctx.subject.note_protect_hit(room, art);
            }
            return Ok(false);
        }
        // the part `base:Structure` (`name`) follows the right on the room part of the object,
        // else on its folder part; rights on a folder type cover the folder part
        let cands = if t == STRUCTURE || t == FOLDER {
            let types = crate::read::types_of(c, ctx.tenant, id, None).await?;
            self.model.rights_types(t, types.keys())
        } else {
            vec![t.to_string()]
        };
        let mut yes = false;
        for t in &cands {
            match self.may_obj_direct(ctx, art, t, places, id) {
                Direct::Yes => yes = true,
                Direct::Blocked => return Ok(false),
                Direct::No => {}
            }
        }
        if yes {
            return Ok(true);
        }
        if !art.on_object() {
            return Ok(false);
        }
        // a right on the folder type of the parent folder reaches the folder part one level down
        if cands.first().is_some_and(|t| t == FOLDER)
            && let Some(def) = self.model.ref_def(i3cm_core::catalog::FOLDER_PARENT)
        {
            let sql = format!("SELECT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", crate::schema::ref_table(def));
            if let Some(row) = c.query_opt(&sql, &[&ctx.tenant, &id]).await.map_err(db)? {
                let parent: Uuid = row.get(0);
                let ptypes = crate::read::types_of(c, ctx.tenant, parent, None).await?;
                let fts: Vec<&String> = ptypes.keys().filter(|t| *t != FOLDER && self.model.is_a(t, FOLDER)).collect();
                if !fts.is_empty()
                    && let Some(st) = crate::read::state_of(c, ctx.tenant, parent, None).await?
                {
                    for ft in fts {
                        if !ctx.inactive.contains(i3cm_core::Model::module_of(ft)) && ctx.subject.may(art, ft, &st.places) {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        let wholes: Vec<WholeAccess> = cands
            .iter()
            .filter(|t| !ctx.inactive.contains(i3cm_core::Model::module_of(t)))
            .flat_map(|t| self.whole_access(ctx, art, t))
            .collect();
        if wholes.is_empty() {
            return Ok(false);
        }
        // the placements the part has from its wholes, each with the room's ancestors (from the
        // state a stretch of reads of module code holds, else asked)
        let rows: Vec<(String, Vec<Uuid>)> = match crate::read::whole_places_cached(ctx.tenant, id) {
            Some(rows) => rows,
            None => {
                crate::read::trip();
                c.query(
                    "SELECT p.origin, array_agg(a.anc_id) FROM object_room p JOIN room_anc a ON a.tenant_id=p.tenant_id AND a.room_id=p.room_id \
                     WHERE p.tenant_id=$1 AND p.object_id=$2 AND p.valid_to IS NULL AND p.origin LIKE 'whole:%' GROUP BY p.room_id, p.origin",
                    &[&ctx.tenant, &id],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect()
            }
        };
        // a placement through a protected room grants only the arts free under protection; its
        // blocks still act
        let protecting = |path: &Vec<Uuid>| ctx.subject.protecting(art, std::slice::from_ref(path)).is_some();
        let decide = |free: bool| {
            wholes.iter().any(|w| {
                let mine = || rows.iter().filter(|(o, _)| w.origins.contains(o));
                let all = |path: &Vec<Uuid>| w.all && ctx.subject.reaches_as_guardian(std::slice::from_ref(path));
                mine().filter(|(_, path)| !free || !protecting(path)).any(|(_, path)| all(path) || path.iter().any(|r| w.grant.contains(r)))
                    && !w.block.contains(&ctx.root)
                    && !mine().any(|(_, path)| path.iter().any(|r| w.block.contains(r)))
            })
        };
        if decide(true) {
            return Ok(true);
        }
        if decide(false)
            && let Some(room) = rows.iter().find_map(|(_, path)| ctx.subject.protecting(art, std::slice::from_ref(path)))
        {
            ctx.subject.note_protect_hit(room, art);
        }
        Ok(false)
    }

    /// The protected room `id` itself, when `art` does not count on it (see
    /// [`i3cm_core::catalog::Art::free_under_protection`]): nobody but the kernel changes it.
    pub(crate) fn protected_itself(&self, ctx: &Ctx, art: Art, id: Uuid) -> Option<Uuid> {
        ctx.subject.protecting(art, &[vec![id]])
    }

    /// [`Store::may_obj_raw`] as it would answer without any protection (to tell a refusal for
    /// the protection from one for want of a right).
    async fn may_obj_unprotected<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, t: &str, places: &Places, id: Uuid) -> Result<bool> {
        let mut free = ctx.clone();
        free.subject.protected.clear();
        Box::pin(self.may_obj_raw(c, &free, art, t, places, id)).await
    }

    /// The rights of `me` on this object's type part alone (none through wholes).
    fn may_obj_direct(&self, ctx: &Ctx, art: Art, t: &str, places: &Places, id: Uuid) -> Direct {
        match ctx.subject.decide(art, t, places) {
            i3cm_core::rights::Decision::Blocked { .. } => Direct::Blocked,
            i3cm_core::rights::Decision::Allowed { .. } => Direct::Yes,
            // an assignment in a room lets its holders read the room
            i3cm_core::rights::Decision::Denied if art == Art::Read && t == ROOM && ctx.subject.assigned_rooms.contains(&id) => Direct::Yes,
            i3cm_core::rights::Decision::Denied => Direct::No,
        }
    }
}

const ROOM: &str = i3cm_core::catalog::ROOM;
const FOLDER: &str = i3cm_core::catalog::FOLDER;
const STRUCTURE: &str = i3cm_core::catalog::STRUCTURE;

/// How far down parts take the hidden state of their whole (see the constant in the catalog).
const HIDDEN_DEPTH: usize = i3cm_core::catalog::HIDDEN_DEPTH;

/// The hidden state of an object: who hid it, when, for whom and why; `from` names the whole it
/// is hidden through (a part's own state is never stored).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Hidden {
    pub at: chrono::DateTime<chrono::Utc>,
    pub by: Uuid,
    #[serde(rename = "onBehalfOf")]
    pub on_behalf_of: Option<Uuid>,
    pub reason: Option<String>,
    /// The whole the object is hidden through; none when it is hidden itself.
    #[serde(rename = "inheritedFrom", default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Uuid>,
}

impl Store {
    /// The links from parts to their wholes over every `@partOf` reference, as
    /// `SELECT a_id, b_id …` (part, whole) of tenant `$1`; none without such references.
    fn part_links_sql(&self) -> Option<String> {
        let parts: Vec<String> = self
            .model
            .catalog
            .references
            .iter()
            .filter(|r| r.part_of)
            .map(|r| format!("SELECT a_id, b_id FROM {} WHERE tenant_id=$1 AND valid_to IS NULL", ref_table(r)))
            .collect();
        if parts.is_empty() { None } else { Some(parts.join(" UNION ALL ")) }
    }

    /// The set of hidden objects of tenant `$1` (the parts below hidden wholes included) as a
    /// query of one column; an id may come more than once.
    fn hidden_set_sql(&self) -> String {
        match self.part_links_sql() {
            None => "SELECT h.object_id FROM object_hidden h WHERE h.tenant_id=$1".to_string(),
            Some(links) => format!(
                "WITH RECURSIVE hd(id, d) AS (SELECT h.object_id, 0 FROM object_hidden h WHERE h.tenant_id=$1 \
                 UNION SELECT l.a_id, hd.d + 1 FROM hd JOIN ({links}) l ON l.b_id = hd.id WHERE hd.d < {HIDDEN_DEPTH}) SELECT id FROM hd"
            ),
        }
    }

    /// Condition: object `x` of tenant `$1` is hidden, itself or through a whole.
    ///
    /// Each copy of the condition builds the set once (an InitPlan into an array) and probes every
    /// row in a hash of it, whatever Postgres expects of the set's size and whatever `work_mem` is.
    /// Postgres hashes an uncorrelated `IN` only if it expects the set to fit in `work_mem`, and it
    /// guesses a recursive union at ten rounds of the first (a third of a million rows for ten
    /// thousand hidden objects): over the set itself it may then read the whole set again for
    /// every row (seconds instead of milliseconds). Over `unnest` of an array it always guesses 10
    /// rows, which fit in the smallest `work_mem`. The array and the hash hold the real set in
    /// memory, not bounded by `work_mem`: measured at roughly 300 bytes per hidden object and copy
    /// at the backend's peak (a query with several branches, such as a search, has a copy per
    /// branch; see [`Store::rights_branches`]).
    ///
    /// An anti join (`NOT EXISTS`) is no remedy: with the same guess Postgres expects it to keep
    /// few rows and, below a `LIMIT`, runs it again for every row of another table (measured: 10 s
    /// for a list of a thousand parts, 5 ms with this form). The ids are never `NULL`, so
    /// `NOT (… IN …)` is a plain negation, as before. Under `NOT` (or `OR`) the `IN` stays a
    /// subplan; a positive use must not stand alone among `AND`s (see `Filter::Hidden`).
    pub(crate) fn is_hidden_sql(&self) -> String {
        format!("x.object_id IN (SELECT unnest(ARRAY({})))", self.hidden_set_sql())
    }

    /// ` AND …` on object `x` for a read access: not hidden, or (lists asked with
    /// `hidden=true`) hidden and the caller may hide it. Empty when the access is not for
    /// reading or the tenant hides nothing.
    pub(crate) fn hidden_sql(&self, a: &Access, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        if !a.read || !ctx.hides {
            return Ok(String::new());
        }
        let not_hidden = format!("NOT ({})", self.is_hidden_sql());
        if !ctx.show_hidden || !ctx.subject.holds_anywhere(Art::Hide) {
            return Ok(format!(" AND {not_hidden}"));
        }
        let mut may = self.may_hide_sql(ctx, &a.t, params)?;
        // a carrier lists hidden objects only of the types its caller may hide
        if let Some(limit) = &ctx.hide_limit
            && !limit.iter().any(|t| t == i3cm_core::catalog::ANY)
        {
            let mut names: Vec<String> =
                limit.iter().filter(|t| self.model.type_def(t).is_some()).flat_map(|t| self.model.subtypes_closure(t)).collect();
            names.sort();
            names.dedup();
            params.push(Box::new(names));
            may = format!(
                "({may} AND EXISTS (SELECT 1 FROM object_type lt WHERE lt.tenant_id=x.tenant_id AND lt.object_id=x.object_id AND lt.type_name = ANY(${}) AND lt.valid_to IS NULL AND lt.deleted_at IS NULL))",
                params.len()
            );
        }
        Ok(format!(" AND ({not_hidden} OR {may})"))
    }

    /// Condition on object `x`: the caller may hide it (`hide` on one of its types or a supertype
    /// of one, in one of its rooms or through its whole). One branch per type a right names.
    pub(crate) fn may_hide_sql(&self, ctx: &Ctx, table: &str, params: &mut Vec<Param>) -> Result<String> {
        let named = if ctx.subject.guardian { vec![i3cm_core::catalog::ANY.to_string()] } else { ctx.subject.types_with(Art::Hide) };
        let mut out = vec![];
        // the type part the query reads: a right on it, a supertype or (for parts) a whole
        if !ctx.subject.guardian && self.model.type_def(table).is_some() {
            let a = self.access(ctx, Art::Hide, table)?;
            if !a.is_empty() {
                out.push(self.rights_clause(&a, ctx, params)?);
            }
        }
        for t in named {
            let any = t == i3cm_core::catalog::ANY;
            if !any && self.model.type_def(&t).is_none() {
                continue;
            }
            let a = self.access(ctx, Art::Hide, &t)?;
            if a.is_empty() {
                continue;
            }
            let clause = self.rights_clause(&a, ctx, params)?;
            if any {
                out.push(clause);
            } else {
                // the object carries the type or a subtype of it (a right on a supertype hides
                // the objects of its subtypes)
                params.push(Box::new(self.model.subtypes_closure(&t)));
                out.push(format!(
                    "(EXISTS (SELECT 1 FROM object_type ht WHERE ht.tenant_id=x.tenant_id AND ht.object_id=x.object_id AND ht.type_name = ANY(${}) AND ht.valid_to IS NULL AND ht.deleted_at IS NULL) AND {clause})",
                    params.len()
                ));
            }
        }
        Ok(match out.len() {
            0 => "false".to_string(),
            1 => out.pop().unwrap(),
            _ => format!("({})", out.join(" OR ")),
        })
    }

    /// Whether a list of the caller takes in a hidden object carrying `types` (whether the caller
    /// may see it is asked by the read): with `hidden=true`, and for a carrier only of the types
    /// its caller may hide.
    pub(crate) fn lists_hidden<'t>(&self, ctx: &Ctx, mut types: impl Iterator<Item = &'t str>) -> bool {
        if !ctx.show_hidden {
            return false;
        }
        match &ctx.hide_limit {
            None => true,
            Some(l) if l.iter().any(|t| t == i3cm_core::catalog::ANY) => true,
            Some(l) => types.any(|t| l.iter().any(|w| self.model.is_a(t, w))),
        }
    }

    /// Whether tenant `tenant` has hidden objects now (one index probe).
    pub async fn tenant_hides<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<bool> {
        Ok(c.query_one("SELECT EXISTS (SELECT 1 FROM object_hidden WHERE tenant_id=$1)", &[&tenant]).await.map_err(db)?.get(0))
    }

    /// Whether object `id` is hidden, itself or through a whole (the nearest one counts), and
    /// how. Asks the database, or inside a stretch of reads of module code takes what that
    /// stretch read already (see [`crate::read::RawCache`]); callers skip it while `ctx.hides` is off.
    pub async fn hidden_of<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<Option<Hidden>> {
        if let Some(h) = crate::read::hidden_cached(ctx.tenant, id) {
            return Ok(h);
        }
        let h = self.hidden_from(c, ctx.tenant, id, 0).await?;
        crate::read::hidden_keep(ctx.tenant, id, &h);
        Ok(h)
    }

    /// The nearest whole that hides object `id` (the object's own state left aside).
    pub(crate) async fn hidden_whole<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<Uuid>> {
        Ok(self.hidden_from(c, tenant, id, 1).await?.and_then(|h| h.from))
    }

    /// The hidden state of `id` from its wholes `min` or more levels up (0: the object itself).
    async fn hidden_from<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, min: i32) -> Result<Option<Hidden>> {
        crate::read::trip();
        let sql = match self.part_links_sql() {
            None if min > 0 => return Ok(None),
            None => "SELECT h.object_id, h.at, h.by_account, h.on_behalf_of, h.reason FROM object_hidden h WHERE h.tenant_id=$1 AND h.object_id=$2 AND $3::int = 0".to_string(),
            Some(links) => format!(
                "WITH RECURSIVE up(id, d) AS (SELECT $2::uuid, 0 UNION SELECT l.b_id, up.d + 1 FROM up JOIN ({links}) l ON l.a_id = up.id WHERE up.d < {HIDDEN_DEPTH}) \
                 SELECT h.object_id, h.at, h.by_account, h.on_behalf_of, h.reason FROM up JOIN object_hidden h ON h.tenant_id=$1 AND h.object_id=up.id WHERE up.d >= $3 ORDER BY up.d LIMIT 1"
            ),
        };
        let row = c.query_opt(&sql, &[&tenant, &id, &min]).await.map_err(db)?;
        Ok(row.map(|r| {
            let whole: Uuid = r.get(0);
            Hidden { at: r.get(1), by: r.get(2), on_behalf_of: r.get(3), reason: r.get(4), from: (whole != id).then_some(whole) }
        }))
    }
}

impl Store {
    /// The live parts of `whole`, transitively (what deleting it deletes as well).
    pub async fn parts_deep<C: GenericClient>(&self, c: &C, tenant: Uuid, whole: Uuid) -> Result<Vec<Uuid>> {
        let mut out: Vec<Uuid> = vec![];
        let mut todo = vec![whole];
        while let Some(w) = todo.pop() {
            for p in crate::parts::live_parts(c, &self.model, tenant, w).await? {
                if p != whole && !out.contains(&p) && out.len() < 10_000 {
                    out.push(p);
                    todo.push(p);
                }
            }
        }
        Ok(out)
    }

    /// The live wholes `ids` are parts of, one level up ("part of", current links), without
    /// frozen ones (they never change), in id order.
    pub async fn wholes_of<C: GenericClient>(&self, c: &C, tenant: Uuid, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        let mut out = BTreeSet::new();
        if ids.is_empty() {
            return Ok(vec![]);
        }
        use crate::parts::{By, Other, Valid};
        for l in crate::parts::links(c, &self.model, tenant, By::Part, ids, Other::LiveNotFrozen, Valid::Current).await? {
            out.insert(l.whole);
        }
        Ok(out.into_iter().collect())
    }

    /// The live, not frozen wholes of `ids` over all levels, each once, without `ids` themselves.
    /// More than [`MAX_WHOLES`] refuse with `partOf.too_many_wholes`.
    pub async fn wholes_deep<C: GenericClient>(&self, c: &C, tenant: Uuid, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        self.wholes_walk(c, tenant, ids, ids.iter().copied().collect(), MAX_WHOLES).await
    }

    /// The wholes of each of `ids` over all levels, together (as [`Store::wholes_deep`] of each
    /// one alone, joined): one of `ids` that is a whole of another counts too. One statement per
    /// level for all of them; at most [`MAX_WHOLES`] per object of `ids`.
    pub async fn wholes_deep_each<C: GenericClient>(&self, c: &C, tenant: Uuid, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        self.wholes_walk(c, tenant, ids, BTreeSet::new(), MAX_WHOLES.saturating_mul(ids.len().max(1))).await
    }

    async fn wholes_walk<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        ids: &[Uuid],
        mut seen: BTreeSet<Uuid>,
        max: usize,
    ) -> Result<Vec<Uuid>> {
        let mut out = vec![];
        let mut level = ids.to_vec();
        while !level.is_empty() {
            level = self.wholes_of(c, tenant, &level).await?.into_iter().filter(|w| seen.insert(*w)).collect();
            out.extend(level.iter().copied());
            if out.len() > max {
                return Err(i3cm_core::BaseError::conflict("partOf.too_many_wholes", "the changed objects are parts of too many wholes")
                    .with("max", MAX_WHOLES)
                    .hint("a change of a part versions every whole above it; split the order, or link fewer wholes over @partOf"));
            }
        }
        Ok(out)
    }

    /// Would linking `part` (`None`: an object created in this order, with no parts yet) as a
    /// part of `whole` over `def` keep parts of the same type within [`INHERIT_DEPTH`] levels
    /// below the topmost whole of that type? Only references from a type to itself count (a task
    /// as part of a task); chains through other types are limited by the catalog check.
    ///
    /// [`INHERIT_DEPTH`]: i3cm_core::catalog::INHERIT_DEPTH
    pub(crate) async fn part_depth_ok<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        def: &i3cm_core::catalog::RefDef,
        part: Option<Uuid>,
        whole: Uuid,
    ) -> Result<bool> {
        // folders nest without a depth limit (only a cycle is refused, `folder.cycle`)
        if !def.part_of || def.holder.type_name != def.target.type_name || def.name == i3cm_core::catalog::FOLDER_PARENT {
            return Ok(true);
        }
        let t = &def.holder.type_name;
        let tables: Vec<String> = self
            .model
            .catalog
            .references
            .iter()
            .filter(|r| r.part_of && &r.holder.type_name == t && &r.target.type_name == t)
            .map(ref_table)
            .collect();
        let max = i3cm_core::catalog::INHERIT_DEPTH as i32;
        // levels above the whole, and below the part; one past the limit is enough to know
        let step = |from: &str, to: &str, at: &str| {
            tables
                .iter()
                .map(|tb| format!("SELECT {to} AS nxt FROM {tb} WHERE tenant_id=$1 AND {from}={at} AND valid_to IS NULL"))
                .collect::<Vec<_>>()
                .join(" UNION ALL ")
        };
        let up = format!(
            "WITH RECURSIVE w(id, d) AS (SELECT $2::uuid, 0 UNION ALL SELECT l.nxt, w.d + 1 FROM w CROSS JOIN LATERAL ({}) l WHERE w.d <= $3) SELECT max(d) FROM w",
            step("a_id", "b_id", "w.id")
        );
        let above: i32 = c.query_one(&up, &[&tenant, &whole, &max]).await.map_err(db)?.get::<_, Option<i32>>(0).unwrap_or(0);
        let below: i32 = match part {
            None => 0,
            Some(p) => {
                let down = format!(
                    "WITH RECURSIVE w(id, d) AS (SELECT $2::uuid, 0 UNION ALL SELECT l.nxt, w.d + 1 FROM w CROSS JOIN LATERAL ({}) l WHERE w.d <= $3) SELECT max(d) FROM w",
                    step("b_id", "a_id", "w.id")
                );
                c.query_one(&down, &[&tenant, &p, &max]).await.map_err(db)?.get::<_, Option<i32>>(0).unwrap_or(0)
            }
        };
        Ok(above + 1 + below <= max)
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
use i3cm_core::BaseError;
use i3cm_core::paths::{AttrRef, Filter, MeField, Operand, Step, Window, WindowKey};
use i3cm_core::values::{Col, to_val};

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
        // each object a step reaches is live: the links of a deleted object stay, a path does not
        // lead through it
        let alive = |i: usize, s: &Step| {
            format!(
                " JOIN object_state l{i} ON l{i}.tenant_id=r0.tenant_id AND l{i}.object_id=r{i}.{nx} AND l{i}.valid_to IS NULL AND l{i}.deleted_at IS NULL",
                nx = ends(s).1
            )
        };
        let mut from = format!("FROM {} r0", tab(&steps[0]));
        from.push_str(&alive(0, &steps[0]));
        for (i, s) in steps.iter().enumerate().skip(1) {
            from.push_str(&format!(
                " JOIN {t} r{i} ON r{i}.tenant_id=r0.tenant_id AND r{i}.{c}=r{p}.{nx} AND r{i}.valid_to IS NULL",
                t = tab(s),
                c = ends(s).0,
                p = i - 1,
                nx = ends(&steps[i - 1]).1
            ));
            from.push_str(&alive(i, s));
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
        let day = v.as_str().is_some_and(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok());
        day && matches!(other, Some(o @ (Operand::Today | Operand::Shifted(..))) if matches!(self.time_kind(o), Some(TimeKind::Day | TimeKind::Wall)))
    }

    /// The kind of either side of a comparison, literals included.
    fn side_kind(&self, o: &Operand, other: &Operand) -> Option<TimeKind> {
        match o {
            Operand::Lit(v) if matches!(other, Operand::Now | Operand::Today | Operand::CreatedAt | Operand::Shifted(..)) => {
                Some(if self.lit_is_day(Some(other), v) { TimeKind::Day } else { TimeKind::Instant })
            }
            _ => self.time_kind(o),
        }
    }

    fn attr_def_of(&self, a: &AttrRef) -> Result<i3cm_core::catalog::AttrDef> {
        let d = self.model.require_type(&a.owner)?;
        d.attributes
            .iter()
            .find(|x| x.name == a.name)
            .cloned()
            .ok_or_else(|| BaseError::invalid("path.unknown_attribute", "no attribute with this name").with("name", a.name.clone()))
    }

    /// Wrap `cond` (on alias `o`, the object reached over `a.steps`) as an existence test.
    fn over_path(&self, a: &AttrRef, cond: &str) -> Result<String> {
        let (from, last) = self.path_sql(&a.steps);
        let ot = type_table(self.model.require_type(&a.owner)?);
        Ok(format!(
            "EXISTS (SELECT 1 {from} AND EXISTS (SELECT 1 FROM {ot} o WHERE o.tenant_id=x.tenant_id AND o.object_id={last} AND o.valid_to IS NULL AND o.deleted_at IS NULL AND {cond}))"
        ))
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
                let d = chrono::NaiveDate::parse_from_str(v.as_str().unwrap_or_default(), "%Y-%m-%d")
                    .map_err(|_| BaseError::invalid("path.bad_filter", "not a date"))?;
                params.push(Box::new(d));
                return Ok(format!("${}::date", params.len()));
            }
            // a date compared with a shifted operand: as a point in time
            Some(Operand::Now | Operand::Today | Operand::CreatedAt | Operand::Shifted(..)) => {
                let s = i3cm_core::paths::point_in_time(v).ok_or_else(|| {
                    BaseError::invalid(
                        "path.bad_filter",
                        "a point in time is compared with a date (YYYY-MM-DD) or a date-time with offset (RFC 3339)",
                    )
                    .with("value", v.to_string())
                })?;
                let t = chrono::DateTime::parse_from_rfc3339(&s)
                    .map_err(|_| BaseError::invalid("path.bad_filter", "not a point in time"))?
                    .with_timezone(&chrono::Utc);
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
                let n =
                    v.as_i64().ok_or_else(|| BaseError::invalid("path.bad_filter", "the content size is compared with a whole number"))?;
                params.push(Box::new(n));
            }
            Some(Operand::Content(f)) => {
                let s = v.as_str().ok_or_else(|| BaseError::invalid("path.bad_filter", "this content field is compared with a text"))?;
                // hashes are stored as lowercase hex digits
                params.push(Box::new(if *f == "sha256" { s.to_ascii_lowercase() } else { s.to_string() }));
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
    /// `$1` is the tenant, and the caller must restrict `x` to its current, not deleted state
    /// (see `readable_part`).
    pub fn query_filter_sql(&self, f: &Filter, t: &str, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        self.fsql(&mut FilterSql { t, ctx, guard: true, readable: BTreeMap::new() }, f, params)
    }

    /// A catalog filter as the kernel evaluates it (`ctx` the kernel's view): paths run over all
    /// objects, no rights guard the first step (filters of open work).
    pub(crate) fn kernel_filter_sql(&self, f: &Filter, t: &str, ctx: &Ctx, params: &mut Vec<Param>) -> Result<String> {
        self.fsql(&mut FilterSql { t, ctx, guard: false, readable: BTreeMap::new() }, f, params)
    }

    /// Condition: the caller may read type part `owner` of the entry object `x` (built once per
    /// filter and owner).
    ///
    /// A test of this one row, not a set: the object carries a current part of that type, and
    /// the rights clause of the part holds for `x`. The clause looks only at the object's
    /// placements and hidden state, which all its type parts share, so it is checked on `x`
    /// itself. A set of all readable objects of the other type (`x.object_id IN (…)`) would be
    /// built in full before a query's limit could stop it: seconds on a tenant with a hundred
    /// thousand such objects.
    ///
    /// Callers must restrict `x` to a current, not deleted state (a join of `object_state`, or
    /// `CURRENT_STATE` in read.rs): the test does not look at it, so a caller without that
    /// restriction would count deleted objects as readable.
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
            // `OFFSET 0` keeps the test a lookup per row: without it Postgres may turn an
            // `EXISTS` into a hashed set of all objects of the type, or of all placements in the
            // rooms of the rights clause, whenever it expects to test many rows, and build that
            // set before the limit. The rights clause stays inside the fence for that reason:
            // outside it, its placement test was hashed so (measured).
            format!(
                "EXISTS (SELECT 1 FROM {tb} rp WHERE rp.tenant_id=x.tenant_id AND rp.object_id=x.object_id AND rp.valid_to IS NULL AND rp.deleted_at IS NULL AND {clause} OFFSET 0)"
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

    /// `_content.sha256 = '…'` or `_content.sha256 in (…)`: the objects whose current content has
    /// one of these hashes. The set is looked up from the hashes (index `content_blob` on
    /// `(tenant_id, sha256)`), not tested per object, so finding the duplicates of a content
    /// reads only the few objects that carry it, however many objects the type has.
    fn content_hash_sql(&self, q: &mut FilterSql, vals: &[serde_json::Value], params: &mut Vec<Param>) -> Result<String> {
        let guard = self.content_guard(q, params)?;
        let mut items = vec![];
        for v in vals {
            items.push(self.lit_param(Some(&Operand::Content("sha256")), v, params)?);
        }
        params.push(Box::new(q.ctx.tenant));
        let cond = format!(
            "x.object_id IN (SELECT cn.object_id FROM content cn WHERE cn.tenant_id=${} AND cn.valid_to IS NULL AND cn.sha256 IN ({}))",
            params.len(),
            items.join(", ")
        );
        Ok(match guard {
            Some(g) => format!("({g} AND {cond})"),
            None => format!("({cond})"),
        })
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
                        let owner = self
                            .model
                            .ref_def(&s0.reference)
                            .map(|d| if s0.from_holder { d.holder.type_name.clone() } else { d.target.type_name.clone() });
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
                format!(
                    "(EXISTS (SELECT 1 {from} AND EXISTS (SELECT 1 FROM object ob WHERE ob.tenant_id=x.tenant_id AND ob.id={last} AND ob.created_by = ANY(${me}))))"
                )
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
                let guard =
                    if q.guard && owner != q.t { format!("{} AND ", self.readable_part(q, &owner, params)?) } else { String::new() };
                params.push(Box::new(tt.clone()));
                format!(
                    "{}({guard}EXISTS (SELECT 1 FROM text_part tp WHERE tp.tenant_id=x.tenant_id AND tp.object_id=x.object_id AND tp.text_type=${} AND tp.valid_to IS NULL))",
                    if *yes { "" } else { "NOT " },
                    params.len()
                )
            }
            Filter::Frozen(yes) => format!(
                "{}EXISTS (SELECT 1 FROM object_state fz WHERE fz.tenant_id=x.tenant_id AND fz.object_id=x.object_id AND fz.valid_to IS NULL AND fz.frozen)",
                if *yes { "" } else { "NOT " }
            ),
            Filter::Freezable(yes) => {
                // the types marked `@noFreeze`, themselves or through a supertype; a failure type
                // holds the object open only until its failure is resolved
                let marked: Vec<String> = self
                    .model
                    .catalog
                    .types
                    .iter()
                    .filter(|t| {
                        t.name != i3cm_core::catalog::FAILURE
                            && !self.model.is_failure_type(&t.name)
                            && self.model.no_freeze(std::iter::once(&t.name)).is_some()
                    })
                    .map(|t| t.name.clone())
                    .collect();
                let failures: Vec<&i3cm_core::catalog::TypeDef> =
                    self.model.catalog.types.iter().filter(|t| self.model.is_failure_type(&t.name)).collect();
                if marked.is_empty() && failures.is_empty() {
                    return Ok(if *yes { "true".to_string() } else { "false".to_string() });
                }
                params.push(Box::new(marked));
                let n = params.len();
                let mut open = String::new();
                for f in failures {
                    params.push(Box::new(f.name.clone()));
                    open.push_str(&format!(
                        " OR (fz_t.type_name = ${} AND NOT EXISTS (SELECT 1 FROM {} fz_f WHERE fz_f.tenant_id=x.tenant_id \
                         AND fz_f.object_id=fz_p.id AND fz_f.valid_to IS NULL AND fz_f.deleted_at IS NULL AND fz_f.\"resolution\" IS NOT NULL))",
                        params.len(),
                        type_table(f)
                    ));
                }
                // the object and its parts at any depth (parts not deleted), as freezing takes them
                let parts: Vec<String> = self
                    .model
                    .catalog
                    .references
                    .iter()
                    .filter(|r| r.part_of)
                    .map(|r| format!("SELECT a_id, b_id FROM {} WHERE tenant_id=x.tenant_id AND valid_to IS NULL", ref_table(r)))
                    .collect();
                let step = if parts.is_empty() {
                    String::new()
                } else {
                    format!(
                        " UNION SELECT pr.a_id FROM fz_p JOIN ({}) pr ON pr.b_id=fz_p.id \
                         JOIN object_state ps ON ps.tenant_id=x.tenant_id AND ps.object_id=pr.a_id AND ps.valid_to IS NULL AND ps.deleted_at IS NULL",
                        parts.join(" UNION ALL ")
                    )
                };
                format!(
                    "{}EXISTS (WITH RECURSIVE fz_p(id) AS (SELECT x.object_id{step}) SELECT 1 FROM fz_p JOIN object_type fz_t \
                     ON fz_t.tenant_id=x.tenant_id AND fz_t.object_id=fz_p.id AND fz_t.valid_to IS NULL AND fz_t.deleted_at IS NULL \
                     WHERE fz_t.type_name = ANY(${n}){open})",
                    if *yes { "NOT " } else { "" }
                )
            }
            Filter::Hidden(yes) => {
                if !q.ctx.subject.holds_anywhere(Art::Hide) {
                    return Err(BaseError::invalid("query.hidden_needs_right", "only a caller with the right `hide` filters on `_hidden`"));
                }
                if !q.ctx.hides {
                    // nothing is hidden in the tenant
                    return Ok(if *yes { "false".to_string() } else { "true".to_string() });
                }
                // the positive form under a double `NOT`: an `IN` among the `AND`s of a `WHERE` would
                // become a semi join, which Postgres may run as a nested loop over the set (it
                // expects 10 rows); under `NOT` it stays the hashed subplan (`NOT NOT` is folded
                // only after that decision)
                format!("{}({})", if *yes { "NOT NOT " } else { "NOT " }, self.is_hidden_sql())
            }
            Filter::First(w) => self.window_sql(q.ctx, w, params)?,
            Filter::Writable(tn) => self.writable_sql(q.ctx, tn, params)?,
            Filter::HasContent(yes) => {
                let guard = self.content_guard(q, params)?.map(|r| format!("{r} AND ")).unwrap_or_default();
                format!(
                    "{}({guard}EXISTS (SELECT 1 FROM content cn WHERE cn.tenant_id=x.tenant_id AND cn.object_id=x.object_id AND cn.valid_to IS NULL))",
                    if *yes { "" } else { "NOT " }
                )
            }
            Filter::In(Operand::Content("sha256"), vals) => self.content_hash_sql(q, vals, params)?,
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
            Filter::Cmp(Operand::Content("sha256"), "=", Operand::Lit(v))
            | Filter::Cmp(Operand::Lit(v), "=", Operand::Content("sha256")) => self.content_hash_sql(q, std::slice::from_ref(v), params)?,
            Filter::Prefix(o, p) => {
                // `lower(col) LIKE 'ab%'`: the pattern is a parameter, so a custom plan sees it
                // and the index on `lower(col)` (`text_pattern_ops`) of an indexed attribute serves
                // it; `%`, `_` and `\` in the text are matched as themselves
                let lhs = self.operand_sql(q, o, None, params)?;
                params.push(Box::new(like_escape(p)));
                let cond = format!("lower({lhs}) LIKE (lower(${}::text) || '%')", params.len());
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
                        let local =
                            |x: String, params: &mut Vec<Param>| format!("(({x})::timestamp AT TIME ZONE {})", self.zone_sql(q, params));
                        let (l, r) = match (self.side_kind(a, b), self.side_kind(b, a)) {
                            (Some(TimeKind::Instant), Some(TimeKind::Day | TimeKind::Wall)) => (l, local(r, params)),
                            (Some(TimeKind::Day | TimeKind::Wall), Some(TimeKind::Instant)) => (local(l, params), r),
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

    /// The entry object `x` is among the first `n` of its group (`first` of a named filter). The
    /// window is formed over all current objects of the filter's type that match its `where`,
    /// whatever the caller may read: the caller's query restricts the result to readable objects,
    /// so `n` bounds the group for every caller alike. An uncorrelated subquery, built once per
    /// query; its own entry alias `x` shadows the outer one.
    fn window_sql(&self, ctx: &Ctx, w: &Window, params: &mut Vec<Param>) -> Result<String> {
        let mut inner = FilterSql { t: &w.type_name, ctx, guard: false, readable: BTreeMap::new() };
        let base = self.fsql(&mut inner, &w.base, params)?;
        let key = |k: &WindowKey| -> String {
            match k {
                WindowKey::Attr(a) => self.attr_col(&w.type_name, &a.owner, &a.name),
                WindowKey::End(s) => {
                    let (tab, from, to) = step_table(&self.model, s);
                    format!(
                        "(SELECT r.{to} FROM {tab} r WHERE r.tenant_id=x.tenant_id AND r.{from}=x.object_id AND r.valid_to IS NULL ORDER BY r.{to} LIMIT 1)"
                    )
                }
                // its first own placement, as `room` of the object's view
                WindowKey::Room => "(SELECT p.room_id FROM object_room p WHERE p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.origin='' AND p.valid_to IS NULL ORDER BY p.valid_from, p.room_id LIMIT 1)".to_string(),
                WindowKey::CreatedAt => CREATED_AT.to_string(),
            }
        };
        let per = if w.per.is_empty() {
            String::new()
        } else {
            format!("PARTITION BY {} ", w.per.iter().map(key).collect::<Vec<_>>().join(", "))
        };
        let mut order: Vec<String> =
            w.order.iter().map(|(k, desc)| format!("{} {} NULLS LAST", key(k), if *desc { "DESC" } else { "ASC" })).collect();
        if w.order.is_empty() {
            order.push(format!("{CREATED_AT} ASC"));
        }
        order.push("x.object_id".to_string());
        let tb = type_table(self.model.require_type(&w.type_name)?);
        Ok(format!(
            "(x.object_id IN (SELECT fw.object_id FROM (SELECT x.object_id, row_number() OVER ({per}ORDER BY {}) AS rn FROM {tb} x \
             JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {base}) fw WHERE fw.rn <= {}))",
            order.join(", "),
            w.n
        ))
    }

    /// `_writable('<type>')` on `x`: the caller may write type `tn` there as an order would, where
    /// it (or a subtype) is attached `write` on it, where not the right to attach it (`create`;
    /// `grant` for the types that decide rights; `write` is `grant` for them as well) where an
    /// attach would take it (not abstract, no room or assignment, its hosts there). Not managed
    /// by the module sync, not frozen, and, for a caller the protection binds, not
    /// write-protected: the right counts only through placements outside the protected areas,
    /// the object is no protected room, and it has an own placement outside them or none in them
    /// ([`crate::protect::protected_by`]).
    fn writable_sql(&self, ctx: &Ctx, tn: &str, params: &mut Vec<Param>) -> Result<String> {
        if ctx.inactive.contains(i3cm_core::Model::module_of(tn)) {
            return Ok("false".to_string());
        }
        let s = &ctx.subject;
        let m = &self.model;
        let def = m.require_type(tn)?;
        // written and attached by the module sync alone, or by the kernel alone
        let implied = m.implied_closure_in(&[tn.to_string()].into(), &ctx.inactive);
        // written and attached by the kernel alone: failure types, save-conflict cases
        let kernel_only = |t: &String| {
            i3cm_core::rights::MANAGED.contains(&t.as_str())
                || t.as_str() == i3cm_core::catalog::FAILURE
                || m.is_failure_type(t)
                || crate::save_conflicts::is_case_type(t)
        };
        if !s.kernel() && implied.iter().any(kernel_only) {
            return Ok("false".to_string());
        }
        let protected = (!s.protected.is_empty() && !s.account.is_nil()).then(|| s.protected.clone());
        let clause = |art: Art, params: &mut Vec<Param>| -> Result<String> {
            let mut a = self.access(ctx, art, tn)?;
            if let Some(p) = &protected {
                set_unprotected(&mut a, p);
            }
            if a.is_empty() { Ok("false".to_string()) } else { self.rights_clause(&a, ctx, params) }
        };
        let write = clause(crate::order::write_art(tn), params)?;
        // the object carries the type or a subtype of it
        let carries = |t: &str, params: &mut Vec<Param>| {
            params.push(Box::new(m.subtypes_closure(t)));
            format!(
                "EXISTS (SELECT 1 FROM object_type wt WHERE wt.tenant_id=x.tenant_id AND wt.object_id=x.object_id AND wt.type_name = ANY(${}) \
                 AND wt.valid_to IS NULL AND wt.deleted_at IS NULL)",
                params.len()
            )
        };
        // attaching: what an attach refuses whatever the rights (abstract types, rooms and
        // assignments only at their creation), and the hosts the type requires
        let no_attach = def.is_abstract || implied.iter().any(|t| m.is_a(t, ROOM) || m.is_a(t, crate::order::ASSIGNMENT));
        let attach = if no_attach {
            "false".to_string()
        } else {
            let mut attach = clause(crate::order::create_art(tn), params)?;
            if !def.requires.types.is_empty() {
                let hosts: Vec<String> = def.requires.types.iter().map(|h| carries(h, params)).collect();
                let join = if def.requires.mode == i3cm_core::catalog::RequireMode::All { " AND " } else { " OR " };
                attach = format!("{attach} AND ({})", hosts.join(join));
            }
            attach
        };
        let attached = carries(tn, params);
        let mut out = format!(
            "(NOT EXISTS (SELECT 1 FROM object_state wf WHERE wf.tenant_id=x.tenant_id AND wf.object_id=x.object_id AND wf.valid_to IS NULL AND wf.frozen) \
             AND (({attached} AND {write}) OR (NOT {attached} AND {attach})))"
        );
        if let Some(p) = protected {
            params.push(Box::new(p));
            let n = params.len();
            let inside = format!("wp.room_id = ANY(ARRAY(SELECT a.room_id FROM room_anc a WHERE a.anc_id = ANY(${n})))");
            let own = "wp.origin NOT LIKE 'whole%' AND wp.origin NOT LIKE 'rule:%'";
            out = format!(
                "({out} AND NOT x.object_id = ANY(${n}) \
                 AND (EXISTS (SELECT 1 FROM object_room wp WHERE wp.tenant_id=x.tenant_id AND wp.object_id=x.object_id AND wp.valid_to IS NULL AND {own} AND NOT {inside}) \
                 OR NOT EXISTS (SELECT 1 FROM object_room wp WHERE wp.tenant_id=x.tenant_id AND wp.object_id=x.object_id AND wp.valid_to IS NULL AND {inside})))"
            );
        }
        Ok(out)
    }

    /// Column of attribute `n` (defined on `owner`) for the entry object `x` of type `t`: the
    /// entry table itself, or a subquery on the owner's table for inherited, host or attached
    /// attributes (absent, so NULL, when the owner type is not attached).
    pub(crate) fn attr_col(&self, t: &str, owner: &str, n: &str) -> String {
        if owner == t {
            format!("x.{}", col(n))
        } else {
            let tb = type_table(self.model.require_type(owner).expect("checked type"));
            format!(
                "(SELECT o.{} FROM {tb} o WHERE o.tenant_id=x.tenant_id AND o.object_id=x.object_id AND o.valid_to IS NULL AND o.deleted_at IS NULL)",
                col(n)
            )
        }
    }
}

/// Count only placements outside the protected rooms `p` in `a` and in its variants.
fn set_unprotected(a: &mut Access, p: &[Uuid]) {
    a.unprotected = p.to_vec();
    for v in &mut a.variants {
        set_unprotected(&mut v.access, p);
    }
}

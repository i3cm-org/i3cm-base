//! Rights evaluation (pure). The store supplies carriers, rights and where an object lies.
//!
//! Rights come only from assignments of profiles at rooms and act downwards: a right at room R
//! covers every object with a placement in R or in a room below R. An object may lie in several
//! rooms (placements); a room itself lies in its parent room.
//!
//! Order of evaluation:
//! 1. A matching block of any carrier of `me` at a room above (or at) any placement of the
//!    object denies (guardians excepted).
//! 2. A matching plus right of any carrier at a room above (or at) any placement allows.
//! 3. Otherwise denied.
//!
//! There are no conditions and no minus rights. A right covers the art itself; `write` also
//! covers `read`. A right on type `*` covers every type. A right on a type covers the part of
//! that type in objects of its subtypes (the attributes, texts and content declared there),
//! never the subtypes' own parts; callers check each type part separately.

use crate::catalog::{ANY, Art, STRUCTURE, Sign};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffRight {
    pub sign: Sign,
    pub arts: Vec<Art>,
    pub types: Vec<String>,
    /// The room the right acts at: the room of the assignment, or the profile's fixed room.
    pub room: Uuid,
    pub profile: String,
}

impl EffRight {
    pub fn covers(&self, art: Art, type_name: &str) -> bool {
        // write includes read for a granted right only: a block names exactly what it stops (a
        // sealed object stays readable under `block write`)
        let art_ok = self.arts.contains(&art)
            || (self.arts.contains(&Art::All) && art != Art::Backup)
            || (self.sign == Sign::Plus && art == Art::Read && self.arts.contains(&Art::Write));
        // the part `base:Structure` (`name`) follows the right on the room or folder part of the
        // same object: callers ask for those parts (`Model::rights_types`); a right never names
        // `base:Structure` itself, only `*` covers it here
        if type_name == STRUCTURE {
            return art_ok && self.types.iter().any(|t| t == ANY);
        }
        let type_ok = self.types.iter().any(|t| t == type_name || t == ANY);
        art_ok && type_ok
    }
}

/// Types that shape rights and rooms, the types the kernel keeps about its modules, and the save
/// conflicts it keeps for persons. Modules cannot derive from these types (checker): only the base
/// defines what a room, a group, a membership, an assignment, an account, a module record or a
/// save conflict is.
pub const STRUCTURAL: &[&str] = &[
    "base:Room",
    "base:Group",
    "base:GroupMembership",
    "base:Assignment",
    "base:Carrier",
    "base:Account",
    "base:PersonAccount",
    "base:AgentAccount",
    "base:DroneAccount",
    "base:DroneConfig",
    "base:Module",
    "base:Profile",
    "base:Registered",
    "base:Host",
    "base:Deployment",
    "base:RegistryEntry",
    "base:Install",
    "base:Token",
    "base:Invitation",
    "base:BackupScope",
    "base:Generator",
    "base:GeneratorTemplate",
    "base:TemplateContent",
    "base:TenantSettings",
    "base:SavedDocument",
    "base:SaveConflict",
];

/// Types only the module sync, or the kernel, writes (their content comes from the module packages;
/// hosts, deployments, catalog entries and installs from their routes; the record of an invited
/// agent from the invitation route; tokens and invitations from their routes; generators, their
/// templates and the settings of the tenant from their routes, module code and the scheduler; the
/// scopes of backup readers from the operator routes): any other write is `base.managed`.
pub const MANAGED: &[&str] = &[
    "base:Module",
    "base:Profile",
    "base:Registered",
    "base:Host",
    "base:Deployment",
    "base:RegistryEntry",
    "base:Install",
    "base:Delegation",
    "base:Token",
    "base:Invitation",
    "base:Generator",
    "base:GeneratorTemplate",
    "base:TemplateContent",
    "base:TenantSettings",
    "base:BackupScope",
    "base:FailureLog",
];

/// Where an object lies: per placement, the room and its ancestors (the room included), in any
/// order. A room lies in its parent; a root (the tenant's root room) lies nowhere, so its list
/// holds the root alone where the caller asks about the root itself.
pub type Places = [Vec<Uuid>];

/// The places of an object that lies in exactly one room with these ancestors.
pub fn one(path: &[Uuid]) -> Vec<Vec<Uuid>> {
    vec![path.to_vec()]
}

/// Everything known about `me` for one request.
#[derive(Debug, Clone, Default)]
pub struct Subject {
    pub account: Uuid,
    /// The account itself and every group it belongs to, directly or via subgroups.
    pub carriers: Vec<Uuid>,
    /// Rights per carrier, profiles already expanded with their includes and each right at the
    /// room it acts at.
    pub rights: HashMap<Uuid, Vec<EffRight>>,
    /// Rooms in which a carrier of `me` holds an assignment: each of them may be read (the room
    /// object itself), whatever the profile says.
    pub assigned_rooms: Vec<Uuid>,
    /// The profiles that act for `me` (assigned to a carrier at any room, with what they
    /// include), as the rights above count them: none of a module not loaded, none that gives
    /// nothing (a condition or a minus right of an older package).
    pub profiles: std::collections::BTreeSet<String>,
    pub guardian: bool,
    /// A drone account: never holds the right to grant rights.
    pub drone: bool,
    /// The tenant's root room. Park rooms lie outside it: neither the guardian role nor rights at
    /// the root reach them, a block at the root does. Nil: no such distinction (the kernel).
    pub root: Uuid,
    /// The person's own room (outside the tree, like a park room), where the kernel assigned
    /// `base:self`; nil when there is none. Unlike park rooms, a block at the root does not reach it.
    pub personal: Uuid,
    /// The rights as loaded for the request, before [`Subject::for_module`] narrowed the person's
    /// own profile to one module (`None`: not narrowed). Every module frame narrows from these, so
    /// a module called from another one still sees its own settings.
    pub unnarrowed: Option<std::sync::Arc<HashMap<Uuid, Vec<EffRight>>>>,
    /// The rooms of the tenant protected against writing: a path through one of them (the room
    /// itself or one above it) counts only for the arts of [`Art::free_under_protection`]. Empty
    /// for the kernel, which a protection never binds.
    pub protected: Vec<Uuid>,
    /// The protected room that turned the last refused check from allowed into refused, with the
    /// art (shared by the clones of one request's subject): such a refusal is reported as
    /// `room.protected` instead of `rights.denied`. Each check starts afresh (see
    /// [`Subject::check_scope`]).
    pub protect_hit: std::sync::Arc<std::sync::Mutex<ProtectHits>>,
}

/// What the rights checks of one request noted about protected rooms: the protected room (with
/// the art) that refused within the last outermost check, and how deep checks are nested now.
#[derive(Debug, Default)]
pub struct ProtectHits {
    depth: u32,
    hit: Option<(Uuid, Art)>,
}

/// One rights check (see [`Subject::check_scope`]): the outermost one forgets what an earlier
/// check noted when it starts, and when it allows; checks inside it add to what it notes.
#[derive(Debug)]
pub struct CheckScope {
    state: std::sync::Arc<std::sync::Mutex<ProtectHits>>,
    outer: bool,
}

impl CheckScope {
    /// The check ends with `allowed`: an allowed outermost check leaves nothing noted.
    pub fn done(self, allowed: bool) -> bool {
        if allowed && self.outer {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).hit = None;
        }
        allowed
    }
}

impl Drop for CheckScope {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.depth = s.depth.saturating_sub(1);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allowed { carrier: Uuid, profile: String, room: Uuid },
    Blocked { carrier: Uuid, profile: String, room: Uuid },
    Denied,
}

impl Decision {
    pub fn allowed(&self) -> bool {
        matches!(self, Decision::Allowed { .. })
    }
}

/// The rooms at which rights of a subject act for one art and type: an object is allowed when one
/// of its placements has an ancestor in `grant` and none has an ancestor in `block`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomSets {
    /// Everything under the root (guardian): `block` is empty then, and `grant` holds only the
    /// rooms outside the root where a right of the guardian acts (a park room, the person's own
    /// room).
    pub all: bool,
    pub grant: Vec<Uuid>,
    pub block: Vec<Uuid>,
}

impl RoomSets {
    pub fn is_empty(&self) -> bool {
        !self.all && self.grant.is_empty()
    }
}

impl Subject {
    /// Decide whether `me` may perform `art` on the type part `type_name` of an object that lies
    /// at `places`. Use `*` as type for place/remove/delete of whole objects.
    ///
    /// A path through a protected room grants only the arts free under protection; blocks still
    /// act from every path. Where that turns an allowed decision into a refusal, the protecting
    /// room is noted ([`Subject::take_protect_hit`]).
    pub fn decide(&self, art: Art, type_name: &str, places: &Places) -> Decision {
        let scope = self.check_scope(art);
        let d = match self.protecting(art, places) {
            Some(room) => {
                let free: Vec<Vec<Uuid>> = places.iter().filter(|p| !self.on_protected(p)).cloned().collect();
                let d = self.decide_on(art, type_name, places, &free);
                if matches!(d, Decision::Denied) && self.decide_on(art, type_name, places, places).allowed() {
                    self.note_protect_hit(room, art);
                }
                d
            }
            None => self.decide_on(art, type_name, places, places),
        };
        if let Some(scope) = scope {
            scope.done(d.allowed());
        }
        d
    }

    /// Open a rights check of `art` (none where no protection can refuse it): the outermost check
    /// forgets the protected room an earlier check noted, so that a refusal is reported as
    /// `room.protected` only when the protection caused that very refusal. Checks made of several
    /// decisions hold one scope over all of them; end it with [`CheckScope::done`].
    pub fn check_scope(&self, art: Art) -> Option<CheckScope> {
        if self.protected.is_empty() || art.free_under_protection() || self.account.is_nil() {
            return None;
        }
        let mut s = self.protect_hit.lock().unwrap_or_else(|e| e.into_inner());
        if s.depth == 0 {
            s.hit = None;
        }
        s.depth += 1;
        Some(CheckScope { state: self.protect_hit.clone(), outer: s.depth == 1 })
    }

    /// The protected room on one of `places` that keeps `art` from counting there, if any (none
    /// for the arts free under protection and for the kernel): on the first path through a
    /// protected room, the nearest protected room (the room itself first, then upwards), as
    /// `GET /v1/rooms/{id}` names it in `protectedBy`.
    pub fn protecting(&self, art: Art, places: &Places) -> Option<Uuid> {
        if self.protected.is_empty() || art.free_under_protection() || self.account.is_nil() {
            return None;
        }
        places.iter().find_map(|p| p.iter().rev().find(|r| self.protected.contains(r)).copied())
    }

    /// Whether the path (a room with its ancestors) runs through a protected room.
    pub fn on_protected(&self, path: &[Uuid]) -> bool {
        path.iter().any(|r| self.protected.contains(r))
    }

    /// Note that the protection of `room` refused `art` (see [`Subject::protect_hit`]).
    pub fn note_protect_hit(&self, room: Uuid, art: Art) {
        let mut s = self.protect_hit.lock().unwrap_or_else(|e| e.into_inner());
        // within one check the first protected room that refused is named
        if s.hit.is_none() {
            s.hit = Some((room, art));
        }
    }

    /// The protected room (with the art) that caused the last refused check, left in place.
    pub fn protect_hit(&self) -> Option<(Uuid, Art)> {
        self.protect_hit.lock().unwrap_or_else(|e| e.into_inner()).hit
    }

    /// The protected room (with the art) that caused the last refused check, taken out.
    pub fn take_protect_hit(&self) -> Option<(Uuid, Art)> {
        self.protect_hit.lock().unwrap_or_else(|e| e.into_inner()).hit.take()
    }

    /// Put back a protected room noted before (see [`Subject::take_protect_hit`]).
    pub fn restore_protect_hit(&self, hit: Option<(Uuid, Art)>) {
        if hit.is_some() {
            self.protect_hit.lock().unwrap_or_else(|e| e.into_inner()).hit = hit;
        }
    }

    /// [`Subject::decide`] with blocks taken from `places` and plus rights (and the guardian
    /// role) from `free`, the paths a protection leaves.
    fn decide_on(&self, art: Art, type_name: &str, places: &Places, free: &Places) -> Decision {
        // every path protected: nothing is left for the guardian role either
        let reach = !(free.is_empty() && !places.is_empty()) && self.reaches_as_guardian(free);
        if self.guardian && reach {
            let room = free.first().and_then(|p| p.first()).copied().unwrap_or_default();
            return Decision::Allowed { carrier: self.account, profile: "guardian".into(), room };
        }
        let lies_below = |room: &Uuid| places.iter().any(|p| p.contains(room));
        // a block at the root also covers the park rooms, which lie outside it, but not the
        // person's own room
        let personal = !self.personal.is_nil() && !places.is_empty() && places.iter().all(|p| p.contains(&self.personal));
        let blocked_at = |room: &Uuid| lies_below(room) || (!self.root.is_nil() && *room == self.root && !personal);
        for c in &self.carriers {
            for r in self.rights.get(c).into_iter().flatten() {
                if r.sign == Sign::Block && blocked_at(&r.room) && r.covers(art, type_name) {
                    return Decision::Blocked { carrier: *c, profile: r.profile.clone(), room: r.room };
                }
            }
        }
        let free_below = |room: &Uuid| free.iter().any(|p| p.contains(room));
        for c in &self.carriers {
            for r in self.rights.get(c).into_iter().flatten() {
                if r.sign == Sign::Plus && free_below(&r.room) && r.covers(art, type_name) {
                    return Decision::Allowed { carrier: *c, profile: r.profile.clone(), room: r.room };
                }
            }
        }
        Decision::Denied
    }

    /// [`Subject::may`] for a type part that rights on several types cover (see
    /// [`crate::catalog::Model::rights_types`]): a block on any of `types` stops it, a plus right
    /// on any of them allows it.
    pub fn may_part(&self, art: Art, types: &[String], places: &Places) -> bool {
        let scope = self.check_scope(art);
        let mut allowed = false;
        for t in types {
            match self.decide(art, t, places) {
                Decision::Blocked { .. } => {
                    // a block refuses for itself, not for a protection
                    self.take_protect_hit();
                    allowed = false;
                    break;
                }
                Decision::Allowed { .. } => allowed = true,
                Decision::Denied => {}
            }
        }
        scope.map_or(allowed, |s| s.done(allowed))
    }

    /// The guardian role reaches what lies under the root (or nowhere yet), never a park room;
    /// the kernel (no account, or no root known) reaches everything.
    pub fn reaches_as_guardian(&self, places: &Places) -> bool {
        self.account.is_nil() || self.root.is_nil() || places.is_empty() || places.iter().any(|p| p.contains(&self.root))
    }

    /// The subject as module code of `module` acts with it: the person's own profile covers
    /// only that module's settings, never those of other modules. A subject already narrowed to
    /// another module (module code calling a module, or a hook running inside module code) is
    /// narrowed again from the rights the request loaded, not from the other module's.
    pub fn for_module(&self, module: &str) -> Subject {
        let mut s = self.clone();
        let loaded = match &self.unnarrowed {
            Some(r) => r.clone(),
            None => std::sync::Arc::new(self.rights.clone()),
        };
        s.rights = (*loaded).clone();
        s.unnarrowed = Some(loaded);
        for rights in s.rights.values_mut() {
            for r in rights.iter_mut().filter(|r| r.profile == crate::catalog::SELF_PROFILE) {
                r.types.retain(|t| crate::catalog::Model::module_of(t) == module);
            }
            rights.retain(|r| r.profile != crate::catalog::SELF_PROFILE || !r.types.is_empty());
        }
        s
    }

    /// The kernel itself (module sync, tenant setup): a guardian without an account.
    pub fn kernel(&self) -> bool {
        self.guardian && self.account.is_nil()
    }

    /// Whether `me` holds `art` anywhere at all, on any type (the guardian role holds every art).
    pub fn holds_anywhere(&self, art: Art) -> bool {
        self.guardian
            || self
                .carriers
                .iter()
                .flat_map(|c| self.rights.get(c).into_iter().flatten())
                .any(|r| r.sign == Sign::Plus && (r.arts.contains(&art) || r.arts.contains(&Art::All)))
    }

    /// The types named by plus rights of `me` that cover `art` (`*` among them for a right on
    /// every type), each once.
    pub fn types_with(&self, art: Art) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for r in self.carriers.iter().flat_map(|c| self.rights.get(c).into_iter().flatten()) {
            if r.sign != Sign::Plus || !(r.arts.contains(&art) || r.arts.contains(&Art::All)) {
                continue;
            }
            for t in &r.types {
                if !out.contains(t) {
                    out.push(t.clone());
                }
            }
        }
        out.sort();
        out
    }

    pub fn may(&self, art: Art, type_name: &str, places: &Places) -> bool {
        self.decide(art, type_name, places).allowed()
    }

    /// The rooms at which `art` on `type_name` is granted and blocked (see [`RoomSets`]).
    pub fn room_sets(&self, art: Art, type_name: &str) -> RoomSets {
        if self.guardian {
            // the guardian role reaches everything under the root; rights at rooms outside it (the
            // park room of `base`, which `base:admin` reads) are kept for queries over types that
            // can lie in a park room
            let mut grant: Vec<Uuid> = vec![];
            if !self.root.is_nil() {
                for r in self.carriers.iter().flat_map(|c| self.rights.get(c).into_iter().flatten()) {
                    if r.sign == Sign::Plus
                        && r.room != self.root
                        && !r.room.is_nil()
                        && r.covers(art, type_name)
                        && !grant.contains(&r.room)
                    {
                        grant.push(r.room);
                    }
                }
                grant.sort();
            }
            return RoomSets { all: true, grant, ..Default::default() };
        }
        let mut out = RoomSets::default();
        for c in &self.carriers {
            for r in self.rights.get(c).into_iter().flatten() {
                if !r.covers(art, type_name) {
                    continue;
                }
                let set = match r.sign {
                    Sign::Plus => &mut out.grant,
                    Sign::Block => &mut out.block,
                    // never loaded (packages with minus rights are refused)
                    Sign::Minus => continue,
                };
                if !set.contains(&r.room) {
                    set.push(r.room);
                }
            }
        }
        out.grant.sort();
        out.block.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(sign: Sign, arts: &[Art], types: &[&str], room: Uuid) -> EffRight {
        EffRight { sign, arts: arts.to_vec(), types: types.iter().map(|s| s.to_string()).collect(), room, profile: "r".into() }
    }

    struct Fx {
        root: Uuid,
        sub: Uuid,
        other: Uuid,
        me: Uuid,
        a: Uuid,
        b: Uuid,
    }
    fn fx() -> Fx {
        Fx { root: Uuid::new_v4(), sub: Uuid::new_v4(), other: Uuid::new_v4(), me: Uuid::new_v4(), a: Uuid::new_v4(), b: Uuid::new_v4() }
    }

    #[test]
    fn rights_act_downwards() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.me, f.a], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Write], &["x:T"], f.root)]);
        let in_sub = one(&[f.root, f.sub]);
        assert!(s.may(Art::Write, "x:T", &in_sub));
        assert!(s.may(Art::Read, "x:T", &in_sub), "write covers read");
        assert!(!s.may(Art::Write, "x:U", &in_sub));
        // a right at the subroom does not reach up
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Write], &["x:T"], f.sub)]);
        assert!(s.may(Art::Write, "x:T", &in_sub));
        assert!(!s.may(Art::Write, "x:T", &one(&[f.root])));
    }

    #[test]
    fn any_placement_allows() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.a], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Read], &["*"], f.other)]);
        let two = vec![vec![f.root, f.sub], vec![f.root, f.other]];
        assert!(s.may(Art::Read, "x:T", &two), "the second placement is in reach");
        assert!(!s.may(Art::Read, "x:T", &two[..1]));
    }

    #[test]
    fn a_block_at_any_placement_wins_over_all_carriers() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.a, f.b], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Read], &["*"], f.root)]);
        s.rights.insert(f.b, vec![r(Sign::Block, &[Art::Read], &["x:Debtor"], f.other)]);
        let two = vec![vec![f.root, f.sub], vec![f.root, f.other]];
        assert!(matches!(s.decide(Art::Read, "x:Debtor", &two), Decision::Blocked { .. }));
        assert!(s.may(Art::Read, "x:Debtor", &two[..1]), "not blocked where it does not lie");
        assert!(s.may(Art::Read, "x:Person", &two));
        s.guardian = true;
        assert!(s.may(Art::Read, "x:Debtor", &two), "guardians are not blocked");
    }

    #[test]
    fn a_block_names_exactly_what_it_stops() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.a], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Write], &["x:T"], f.root), r(Sign::Block, &[Art::Write], &["x:T"], f.root)]);
        assert!(s.may(Art::Read, "x:T", &one(&[f.root])), "a block on write leaves reading");
        assert!(!s.may(Art::Write, "x:T", &one(&[f.root])));
    }

    #[test]
    fn room_sets_collect_grants_and_blocks() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.a, f.b], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Read], &["x:T"], f.sub), r(Sign::Plus, &[Art::Write], &["*"], f.other)]);
        s.rights.insert(f.b, vec![r(Sign::Block, &[Art::Read], &["x:T"], f.root), r(Sign::Plus, &[Art::Read], &["x:U"], f.root)]);
        let rs = s.room_sets(Art::Read, "x:T");
        let mut want = vec![f.sub, f.other];
        want.sort();
        assert_eq!(rs.grant, want);
        assert_eq!(rs.block, vec![f.root]);
        assert!(!rs.all);
        s.guardian = true;
        assert_eq!(s.room_sets(Art::Read, "x:T"), RoomSets { all: true, ..Default::default() });
        // with a root known, the guardian's rights outside it are kept
        s.root = f.root;
        s.rights.insert(f.b, vec![r(Sign::Plus, &[Art::Read], &["x:T"], f.root)]);
        assert_eq!(s.room_sets(Art::Read, "x:T"), RoomSets { all: true, grant: want, ..Default::default() });
    }

    #[test]
    fn a_block_at_the_root_does_not_reach_the_own_room() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.me], root: f.root, personal: f.sub, ..Default::default() };
        s.rights.insert(f.me, vec![r(Sign::Plus, &[Art::Read], &["x:S"], f.sub), r(Sign::Block, &[Art::Read], &["*"], f.root)]);
        assert!(s.may(Art::Read, "x:S", &one(&[f.sub])), "the own room lies outside the root");
        // a park room (any other room outside the tree) is covered by the block
        s.rights.insert(f.me, vec![r(Sign::Plus, &[Art::Read], &["x:S"], f.other), r(Sign::Block, &[Art::Read], &["*"], f.root)]);
        assert!(!s.may(Art::Read, "x:S", &one(&[f.other])));
    }

    /// A frame of module `b` inside a frame of module `a` narrows the person's own profile from
    /// the request's rights, not from what `a` was left with.
    #[test]
    fn nested_module_frames_narrow_from_the_request() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.me], root: f.root, personal: f.sub, ..Default::default() };
        let mut own = r(Sign::Plus, &[Art::Read, Art::Write], &["a:Settings", "b:Settings"], f.sub);
        own.profile = crate::catalog::SELF_PROFILE.into();
        s.rights.insert(f.me, vec![own, r(Sign::Plus, &[Art::Read], &["x:T"], f.root)]);
        let in_own = one(&[f.sub]);
        let a = s.for_module("a");
        assert!(a.may(Art::Read, "a:Settings", &in_own));
        assert!(!a.may(Art::Read, "b:Settings", &in_own), "a sees only its own settings");
        let b = a.for_module("b");
        assert!(b.may(Art::Read, "b:Settings", &in_own), "b, called from a, sees its own settings");
        assert!(!b.may(Art::Read, "a:Settings", &in_own), "and not those of a");
        assert!(b.may(Art::Read, "x:T", &one(&[f.root])), "other rights stay");
        let back = b.for_module("a");
        assert!(back.may(Art::Read, "a:Settings", &in_own) && !back.may(Art::Read, "b:Settings", &in_own));
        let none = s.for_module("c");
        assert!(!none.rights[&f.me].iter().any(|r| r.profile == crate::catalog::SELF_PROFILE), "no settings type of c: no own right");
        assert!(none.for_module("a").may(Art::Read, "a:Settings", &in_own));
    }

    #[test]
    fn a_protected_path_grants_only_reading() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.me], root: f.root, protected: vec![f.sub], ..Default::default() };
        s.rights.insert(f.me, vec![r(Sign::Plus, &[Art::All], &["*"], f.root)]);
        let in_sub = one(&[f.root, f.sub]);
        for art in [Art::Read, Art::History, Art::Derive, Art::Protect] {
            assert!(s.may(art, "x:T", &in_sub), "{art:?} stays");
        }
        for art in [Art::Write, Art::Create, Art::Place, Art::Remove, Art::Delete, Art::Grant, Art::Freeze] {
            assert_eq!(s.decide(art, "x:T", &in_sub), Decision::Denied, "{art:?} is refused");
            assert_eq!(s.take_protect_hit(), Some((f.sub, art)), "the protecting room is noted");
        }
        // another, unprotected placement still counts
        let two = vec![vec![f.root, f.sub], vec![f.root, f.other]];
        assert!(s.may(Art::Write, "x:T", &two));
        assert!(s.may(Art::Write, "x:T", &one(&[f.root])), "the room above is free");
        // the guardian role is bound as well, the kernel is not
        s.guardian = true;
        assert!(!s.may(Art::Write, "x:T", &in_sub));
        s.account = Uuid::nil();
        assert!(s.may(Art::Write, "x:T", &in_sub), "the kernel is never bound");
        // a refusal for want of a right is not the protection's
        let s = Subject { account: f.me, carriers: vec![f.me], protected: vec![f.sub], ..Default::default() };
        assert!(!s.may(Art::Write, "x:T", &in_sub));
        assert_eq!(s.take_protect_hit(), None);
    }

    #[test]
    fn a_protection_names_only_the_refusal_it_caused() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.me], root: f.root, protected: vec![f.sub], ..Default::default() };
        s.rights.insert(f.me, vec![r(Sign::Plus, &[Art::All], &["x:T"], f.sub)]);
        let in_sub = one(&[f.root, f.sub]);
        let elsewhere = one(&[f.root, f.other]);
        // a check the protection refused, then one refused for want of a right: not the protection's
        assert!(!s.may(Art::Write, "x:T", &in_sub));
        assert!(!s.may(Art::Write, "x:T", &elsewhere));
        assert_eq!(s.take_protect_hit(), None);
        // reading in between keeps what the refused check noted
        assert!(!s.may(Art::Write, "x:T", &in_sub));
        assert!(s.may(Art::Read, "x:T", &in_sub));
        assert_eq!(s.take_protect_hit(), Some((f.sub, Art::Write)));
        // a check over several types keeps what the protection refused in it
        assert!(!s.may_part(Art::Write, &["x:T".into(), "x:U".into()], &in_sub));
        assert_eq!(s.take_protect_hit(), Some((f.sub, Art::Write)));
        // an allowed check leaves nothing noted
        let two = vec![vec![f.root, f.sub], vec![f.root, f.other]];
        s.rights.get_mut(&f.me).unwrap().push(r(Sign::Plus, &[Art::Write], &["x:U"], f.other));
        assert!(!s.may(Art::Write, "x:T", &in_sub));
        assert!(s.may_part(Art::Write, &["x:T".into(), "x:U".into()], &two));
        assert_eq!(s.take_protect_hit(), None, "an allowed check notes nothing");
    }

    #[test]
    fn default_is_no() {
        let f = fx();
        let s = Subject { account: f.me, carriers: vec![f.me], ..Default::default() };
        assert_eq!(s.decide(Art::Read, "x:T", &one(&[f.root])), Decision::Denied);
        assert!(s.room_sets(Art::Read, "x:T").is_empty());
    }
}

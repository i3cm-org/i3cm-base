//! Rights evaluation (pure). The store supplies carriers, rights and the room path.
//!
//! Order of evaluation:
//! 1. A matching block right of any carrier of `me` on the room path denies (guardians excepted).
//!    A block with a condition denies only for objects the condition holds for
//!    ([`Subject::block_conds`]); callers test it on the object.
//! 2. Per carrier the room path is walked from the root down. On each level a matching
//!    minus right denies, otherwise a matching plus right allows, otherwise the value from
//!    above stays. The deepest room that says something wins.
//! 3. Union over the carriers: allowed if one carrier allows. Otherwise denied.
//!
//! A right covers the art itself; `write` also covers `read`. A right on type `*` covers
//! every type. A right on a type covers the part of that type in objects of its subtypes (the
//! attributes, texts and content declared there), never the subtypes' own parts; callers check
//! each type part separately.

use crate::catalog::{Art, Sign, ANY};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffRight {
    pub sign: Sign,
    pub arts: Vec<Art>,
    pub types: Vec<String>,
    pub room: Uuid,
    pub profile: String,
    /// Condition (plus rights and blocks); `None` for an unconditional right. A block with a
    /// condition stops only the objects the condition holds for.
    pub cond: Option<String>,
}

impl EffRight {
    pub fn covers(&self, art: Art, type_name: &str) -> bool {
        // write includes read for a granted right only: a block or minus names exactly what it stops
        // (a sealed object stays readable under `block write`)
        let art_ok = self.arts.contains(&art) || (self.sign == Sign::Plus && art == Art::Read && self.arts.contains(&Art::Write));
        let type_ok = self.types.iter().any(|t| t == type_name || (t == ANY && !(self.sign == Sign::Plus && self.cond.is_some() && art != Art::Read && STRUCTURAL.contains(&type_name))));
        art_ok && type_ok
    }
}

/// Types that shape rights and rooms. A conditional plus right on `*` (a `_room` path) reads them
/// but never changes, creates or deletes them: that needs a right naming the type. Blocks and
/// minus rights on `*` still stop them. Modules cannot derive from these types (checker), so the
/// list is complete. Otherwise whoever
/// may change "whatever lies in the room" could relink a subroom or a membership and reach
/// objects the condition was not meant to give.
pub const STRUCTURAL: &[&str] = &[
    "base:Room",
    "base:Group",
    "base:GroupMembership",
    "base:Carrier",
    "base:Account",
    "base:PersonAccount",
    "base:AgentAccount",
    "base:DroneAccount",
    "base:DroneConfig",
];

/// Everything known about `me` for one request.
#[derive(Debug, Clone, Default)]
pub struct Subject {
    pub account: Uuid,
    /// The account itself and every group it belongs to, directly or via subgroups.
    pub carriers: Vec<Uuid>,
    /// Rights per carrier, profiles already expanded with their includes.
    pub rights: HashMap<Uuid, Vec<EffRight>>,
    pub guardian: bool,
    /// A drone account: never holds the right to grant rights.
    pub drone: bool,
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

impl Subject {
    /// Decide whether `me` may perform `art` on the type part `type_name` of an object whose
    /// room path (root first) is `path`. Use `*` as type for place/remove/delete of whole objects.
    pub fn decide(&self, art: Art, type_name: &str, path: &[Uuid]) -> Decision {
        if self.guardian {
            return Decision::Allowed { carrier: self.account, profile: "guardian".into(), room: path.first().copied().unwrap_or_default() };
        }
        for c in &self.carriers {
            for r in self.rights.get(c).into_iter().flatten().filter(|r| r.cond.is_none()) {
                if r.sign == Sign::Block && path.contains(&r.room) && r.covers(art, type_name) {
                    return Decision::Blocked { carrier: *c, profile: r.profile.clone(), room: r.room };
                }
            }
        }
        for c in &self.carriers {
            let rights = match self.rights.get(c) {
                Some(r) => r,
                None => continue,
            };
            let mut value: Option<(bool, &EffRight)> = None;
            for room in path {
                let here: Vec<&EffRight> = rights.iter().filter(|r| r.room == *room && r.cond.is_none() && r.sign != Sign::Block && r.covers(art, type_name)).collect();
                if let Some(minus) = here.iter().find(|r| r.sign == Sign::Minus) {
                    value = Some((false, minus));
                } else if let Some(plus) = here.iter().find(|r| r.sign == Sign::Plus) {
                    value = Some((true, plus));
                }
            }
            if let Some((true, r)) = value {
                return Decision::Allowed { carrier: *c, profile: r.profile.clone(), room: r.room };
            }
        }
        Decision::Denied
    }

    pub fn may(&self, art: Art, type_name: &str, path: &[Uuid]) -> bool {
        self.decide(art, type_name, path).allowed()
    }

    /// Conditions of blocks with a condition that apply to `art` on `type_name` in a room with
    /// this path (any carrier of `me`). An object for which one of them holds is denied, whatever
    /// else allows it. Empty for guardians.
    pub fn block_conds(&self, art: Art, type_name: &str, path: &[Uuid]) -> Vec<String> {
        if self.guardian {
            return vec![];
        }
        let mut out: Vec<String> = vec![];
        for c in &self.carriers {
            for r in self.rights.get(c).into_iter().flatten() {
                if let Some(cd) = &r.cond {
                    if r.sign == Sign::Block && path.contains(&r.room) && r.covers(art, type_name) && !out.contains(cd) {
                        out.push(cd.clone());
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// Rights path conditions under which `art` on `type_name` is allowed in a room with this
    /// path although `may` says no: conditions of conditional plus rights in a room on the path,
    /// for carriers not blocked there. Empty if `may` already allows (or nothing applies).
    pub fn conds(&self, art: Art, type_name: &str, path: &[Uuid]) -> Vec<String> {
        if self.may(art, type_name, path) {
            return vec![];
        }
        let mut out: Vec<String> = vec![];
        for c in &self.carriers {
            let rights = match self.rights.get(c) {
                Some(r) => r,
                None => continue,
            };
            let blocked = rights.iter().any(|r| r.cond.is_none() && r.sign == Sign::Block && path.contains(&r.room) && r.covers(art, type_name));
            if blocked {
                continue;
            }
            for r in rights {
                if let Some(cd) = &r.cond {
                    if r.sign == Sign::Plus && path.contains(&r.room) && r.covers(art, type_name) && !out.contains(cd) {
                        out.push(cd.clone());
                    }
                }
            }
        }
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(sign: Sign, arts: &[Art], types: &[&str], room: Uuid) -> EffRight {
        EffRight { sign, arts: arts.to_vec(), types: types.iter().map(|s| s.to_string()).collect(), room, profile: "r".into(), cond: None }
    }

    struct Fx {
        root: Uuid,
        sub: Uuid,
        me: Uuid,
        a: Uuid,
        b: Uuid,
    }
    fn fx() -> Fx {
        Fx { root: Uuid::new_v4(), sub: Uuid::new_v4(), me: Uuid::new_v4(), a: Uuid::new_v4(), b: Uuid::new_v4() }
    }

    #[test]
    fn inherited_plus_and_minus_per_carrier() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.me, f.a], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Write], &["x:T"], f.root)]);
        let path = [f.root, f.sub];
        assert!(s.may(Art::Write, "x:T", &path));
        assert!(s.may(Art::Read, "x:T", &path), "write covers read");
        assert!(!s.may(Art::Write, "x:U", &path));
        s.rights.get_mut(&f.a).unwrap().push(r(Sign::Minus, &[Art::Write], &["x:T"], f.sub));
        assert!(!s.may(Art::Write, "x:T", &path), "minus in deeper room");
        assert!(s.may(Art::Write, "x:T", &[f.root]), "root unaffected");
        // a plus via another carrier is not cancelled by A's minus
        s.carriers.push(f.b);
        s.rights.insert(f.b, vec![r(Sign::Plus, &[Art::Write], &["*"], f.sub)]);
        assert!(s.may(Art::Write, "x:T", &path));
    }

    #[test]
    fn a_conditional_block_on_any_still_stops_structural_types() {
        let mut b = r(Sign::Block, &[Art::Write], &["*"], Uuid::nil());
        b.cond = Some("_room.roomProject.members = %me".into());
        assert!(b.covers(Art::Write, "base:Room"), "a block on * stops rooms too");
        let mut p = r(Sign::Plus, &[Art::Write], &["*"], Uuid::nil());
        p.cond = b.cond.clone();
        assert!(!p.covers(Art::Write, "base:Room"), "a conditional plus on * never writes rooms");
        assert!(p.covers(Art::Read, "base:Room"), "but reads them");
        assert!(p.covers(Art::Write, "x:Doc"));
    }

    #[test]
    fn minus_before_plus_on_same_level() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.a], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Read], &["*"], f.root), r(Sign::Minus, &[Art::Read], &["x:T"], f.root)]);
        assert!(!s.may(Art::Read, "x:T", &[f.root]));
        assert!(s.may(Art::Read, "x:U", &[f.root]));
    }

    #[test]
    fn block_wins_over_all_carriers() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.a, f.b], ..Default::default() };
        s.rights.insert(f.a, vec![r(Sign::Plus, &[Art::Read], &["*"], f.root)]);
        s.rights.insert(f.b, vec![r(Sign::Block, &[Art::Read], &["x:Debtor"], f.root)]);
        assert!(matches!(s.decide(Art::Read, "x:Debtor", &[f.root, f.sub]), Decision::Blocked { .. }));
        assert!(s.may(Art::Read, "x:Person", &[f.root]));
        s.guardian = true;
        assert!(s.may(Art::Read, "x:Debtor", &[f.root]));
    }

    #[test]
    fn a_block_with_a_condition_is_tested_on_the_object() {
        let f = fx();
        let mut s = Subject { account: f.me, carriers: vec![f.a], ..Default::default() };
        let mut cb = r(Sign::Block, &[Art::Write], &["x:Debtor"], f.root);
        cb.cond = Some("status = 'final'".into());
        s.rights.insert(f.a, vec![cb, r(Sign::Plus, &[Art::Write], &["x:Debtor"], f.root)]);
        assert!(s.may(Art::Write, "x:Debtor", &[f.root]), "it does not decide alone");
        assert_eq!(s.block_conds(Art::Write, "x:Debtor", &[f.root]), vec!["status = 'final'".to_string()]);
        assert!(s.block_conds(Art::Delete, "x:Debtor", &[f.root]).is_empty());
        s.guardian = true;
        assert!(s.block_conds(Art::Write, "x:Debtor", &[f.root]).is_empty(), "guardians are not blocked");
    }

    #[test]
    fn default_is_no() {
        let f = fx();
        let s = Subject { account: f.me, carriers: vec![f.me], ..Default::default() };
        assert_eq!(s.decide(Art::Read, "x:T", &[f.root]), Decision::Denied);
    }
}

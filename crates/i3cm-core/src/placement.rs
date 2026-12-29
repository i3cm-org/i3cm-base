//! Placement rules and assurances of modules (`placements`, `assurances` in `module.ts`).
//!
//! A placement rule puts the objects of a type into rooms, or hangs a room under another one,
//! while a trigger holds (an attribute with given values, or a link at a data end). An assurance
//! states something that must hold for every object of a type at the end of every order (a room
//! end lies below the object's room; no account holding a profile there reaches a room).
//!
//! The ends a rule or assurance reads to find rooms are *room ends*: only the module's carrier
//! links or unlinks them (`placement.end_reserved`). [`RuleIndex`] resolves the declarations
//! against the catalog once, when the model is built.

use crate::catalog::{Model, Module, Side};
use crate::error::{BaseError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The type rooms are objects of.
pub const ROOM: &str = "base:Room";

/// A placement rule as a module declares it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlacementDef {
    /// Name of the rule, unique in its module; the origin of its placements is
    /// `rule:<module>:<name>`.
    pub name: String,
    /// Type of the objects the rule looks at (also a type of another module).
    #[serde(rename = "type")]
    pub type_name: String,
    /// The trigger: an attribute or a data end of the type.
    pub on: String,
    /// Only with an attribute: the values at which the rule holds; empty: whenever it is set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub is: Vec<Value>,
    /// `place` (put the object into the target room) or `reparent` (hang the room at the end
    /// `room` under the target room).
    pub action: String,
    /// `@path` (a room of the module), `end` (a data end of the type on a room) or `end.end2`
    /// (one step over a data end, there a data end on a room).
    pub target: String,
    /// Only `reparent`: the data end of the type on the room to hang.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// Only `place`: the room the rule takes the object out of once it placed it (an expression
    /// like `target`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave: Option<String>,
    /// `@path`: where the object goes when the rule's placement would be its last one (and, for
    /// `reparent`, where the room goes when the rule no longer holds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// An assurance as a module declares it: per object of `per`, with `room` its room end, either
/// `requires` (that end lies in the subtree of the room) or `profile` with `excludes` (no account
/// holding the profile in the subtree of the room reaches the room at that end).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AssuranceDef {
    pub name: String,
    pub per: String,
    pub room: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excludes: Option<String>,
}

/// An end resolved against the catalog: the reference and the side the object holding the end
/// is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndRef {
    pub reference: String,
    pub side: Side,
    /// The end's name as declared.
    pub end: String,
}

impl EndRef {
    /// Column of the object holding this end, and of the object at its other side, in the
    /// reference's table.
    pub fn columns(&self) -> (&'static str, &'static str) {
        match self.side {
            Side::Holder => ("a_id", "b_id"),
            Side::Target => ("b_id", "a_id"),
        }
    }
}

/// What starts a rule.
#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    /// An attribute, stored in the table of `table_type`.
    Attr { table_type: String, attr: String },
    /// A data end: the rule holds while the object has a link there.
    End(EndRef),
}

/// Where a rule's rooms come from.
#[derive(Debug, Clone, PartialEq)]
pub enum RoomExpr {
    /// A declared room of the module, by path.
    Room(String),
    /// The rooms at a data end of the object.
    End(EndRef),
    /// One step: the objects at the first end (those carrying `via`: the type the first end
    /// reaches, or a type of the rule's module attached to such objects that declares the second
    /// end), there the rooms at the second end.
    Step(EndRef, String, EndRef),
}

/// A placement rule resolved against the catalog.
#[derive(Debug, Clone)]
pub struct Rule {
    pub module: String,
    pub def: PlacementDef,
    /// `rule:<module>:<name>`.
    pub origin: String,
    pub trigger: Trigger,
    pub target: RoomExpr,
    pub reparent: bool,
    /// `reparent`: the end on the room to hang.
    pub room: Option<EndRef>,
    pub leave: Option<RoomExpr>,
    pub fallback: Option<String>,
}

impl Rule {
    /// `<module>:<name>`, as errors name the rule.
    pub fn qualified(&self) -> String {
        format!("{}:{}", self.module, self.def.name)
    }

    /// The ends of other objects whose change makes the rule look at objects again: the second
    /// ends of a step (`end.end2`), with the first end and the type it reaches.
    pub fn remote_steps(&self) -> Vec<(&EndRef, &str, &EndRef)> {
        let mut out = vec![];
        for e in [Some(&self.target), self.leave.as_ref()].into_iter().flatten() {
            if let RoomExpr::Step(a, via, b) = e {
                out.push((a, via.as_str(), b));
            }
        }
        out
    }
}

/// An assurance resolved against the catalog.
#[derive(Debug, Clone)]
pub struct Assurance {
    pub module: String,
    pub def: AssuranceDef,
    pub room: EndRef,
    pub requires: Option<EndRef>,
    pub excludes: Option<EndRef>,
    /// The qualified profile of `excludes`.
    pub profile: Option<String>,
}

impl Assurance {
    pub fn qualified(&self) -> String {
        format!("{}:{}", self.module, self.def.name)
    }
}

/// Who a room end is reserved for: the module whose rule or assurance names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reserved {
    pub module: String,
    /// `rule` or `assurance`.
    pub kind: &'static str,
    /// Qualified name of the rule or assurance.
    pub name: String,
    pub end: String,
}

/// The rules and assurances of a catalog, resolved, and the room ends they reserve.
#[derive(Debug, Clone, Default)]
pub struct RuleIndex {
    pub rules: Vec<Rule>,
    pub assurances: Vec<Assurance>,
    /// Per reference: who its room end is reserved for.
    pub reserved: BTreeMap<String, Vec<Reserved>>,
}

impl RuleIndex {
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.assurances.is_empty()
    }

    /// Modules that declare rules or assurances.
    pub fn modules(&self) -> BTreeSet<&str> {
        self.rules.iter().map(|r| r.module.as_str()).chain(self.assurances.iter().map(|a| a.module.as_str())).collect()
    }
}

fn bad_target(rule: &str, what: &str, expr: &str, why: &str) -> BaseError {
    BaseError::invalid("placement.bad_target", "a placement rule names a room it cannot reach")
        .with("rule", rule.to_string())
        .with("field", what.to_string())
        .with("expression", expr.to_string())
        .with("reason", why.to_string())
}

fn bad_reference(assurance: &str, what: &str, expr: &str, why: &str) -> BaseError {
    BaseError::invalid("assurance.bad_reference", "an assurance names something its type does not have")
        .with("assurance", assurance.to_string())
        .with("field", what.to_string())
        .with("expression", expr.to_string())
        .with("reason", why.to_string())
}

/// The type at the other side of an end.
fn other_type(m: &Model, e: &EndRef) -> String {
    let r = m.ref_def(&e.reference).expect("resolved end");
    match e.side {
        Side::Holder => r.target.type_name.clone(),
        Side::Target => r.holder.type_name.clone(),
    }
}

/// The type that holds an end (its own side).
fn own_type(m: &Model, e: &EndRef) -> String {
    let r = m.ref_def(&e.reference).expect("resolved end");
    match e.side {
        Side::Holder => r.holder.type_name.clone(),
        Side::Target => r.target.type_name.clone(),
    }
}

/// A data end named `name` of an object of type `t`, as module `md` names it: an end several
/// references have there is the module's own, else the base's ([`Model::read_end`]); `Err` with
/// a reason otherwise.
fn datum_end(m: &Model, md: &str, t: &str, name: &str) -> std::result::Result<EndRef, &'static str> {
    let set: BTreeSet<String> = [t.to_string()].into();
    let Some((r, side)) = m.read_end(&set, name, Some(md)).map_err(|_| "path.ambiguous: several references have an end with this name")?
    else {
        return Err("unknown end");
    };
    if !r.is_datum(side) {
        return Err("a lookup end, not a data end");
    }
    Ok(EndRef { reference: r.name.clone(), side, end: name.to_string() })
}

/// A data end named `name` of type `t` on a room.
fn room_end(m: &Model, md: &str, t: &str, name: &str) -> std::result::Result<EndRef, &'static str> {
    let e = datum_end(m, md, t, name)?;
    if other_type(m, &e) != ROOM {
        return Err("the end does not point at base:Room");
    }
    Ok(e)
}

/// A data end `name` on `base:Room` of a type of module `md` that objects of type `via` can
/// carry without being of it: a type whose `@requires`, `@requiresAll`, `@imprintsOn` or `@brings`
/// joins it to `via` (or `via` to it), or a subtype of `via` (any type of the module when `via`
/// is `*`). With that type, which the reached object must carry for the end to count; `None`
/// when no such type has the end; `Err` when the end is not a room end or several types have it.
fn attached_room_end(m: &Model, md: &str, via: &str, name: &str) -> std::result::Result<Option<(String, EndRef)>, &'static str> {
    let mut found: Vec<EndRef> = vec![];
    let mut refused = None;
    for d in m.catalog.types.iter().filter(|d| Model::module_of(&d.name) == md && d.name != via) {
        if via != crate::catalog::ANY && (m.is_a(via, &d.name) || !crate::paths::can_share(m, via, &d.name)) {
            continue;
        }
        match room_end(m, md, &d.name, name) {
            Ok(e) => found.push(e),
            Err("unknown end") => {}
            Err(why) => refused = refused.or(Some(why)),
        }
    }
    // subtypes of a type with the end have it too: the type that declares the end counts
    let mut out: Vec<(String, EndRef)> = vec![];
    for e in found {
        if !out.iter().any(|(_, x)| x == &e) {
            out.push((own_type(m, &e), e));
        }
    }
    match (out.len(), refused) {
        (1, _) => Ok(out.pop()),
        (0, None) => Ok(None),
        (0, Some(why)) => Err(why),
        _ => Err("path.ambiguous: several attachable types have an end with this name"),
    }
}

/// A room expression of a rule of module `md` on objects of type `t`.
fn room_expr(m: &Model, md: &Module, t: &str, expr: &str) -> std::result::Result<RoomExpr, &'static str> {
    if let Some(path) = expr.strip_prefix('@') {
        if !declares(md, path) {
            return Err("not a room the module declares");
        }
        return Ok(RoomExpr::Room(path.to_string()));
    }
    let parts: Vec<&str> = expr.split('.').collect();
    match parts.as_slice() {
        [one] => Ok(RoomExpr::End(room_end(m, &md.name, t, one)?)),
        [first, second] => {
            let a = datum_end(m, &md.name, t, first)?;
            let via = other_type(m, &a);
            let any = via == crate::catalog::ANY;
            if !any && m.type_def(&via).is_none() {
                return Err("the first end reaches no type");
            }
            // an end of the reached type or a supertype of it
            let own = if any { Err("unknown end") } else { room_end(m, &md.name, &via, second) };
            match own {
                Ok(b) => Ok(RoomExpr::Step(a, via, b)),
                Err("unknown end") => match attached_room_end(m, &md.name, &via, second)? {
                    Some((decl, b)) => Ok(RoomExpr::Step(a, decl, b)),
                    None if any => Err("the first end reaches no type"),
                    None => Err("unknown end"),
                },
                Err(why) => Err(why),
            }
        }
        _ => Err("more than one step"),
    }
}

/// A room of the module: one it declares, or its park room.
fn declares(md: &Module, path: &str) -> bool {
    path == "park" || md.rooms.iter().any(|r| r == path)
}

fn path_in_park(p: &str) -> bool {
    crate::catalog::is_park_path(p)
}

impl RuleIndex {
    /// Resolve the rules and assurances of every module of the model. Errors carry the ids of
    /// the catalog check (`placement.*`, `assurance.*`).
    pub fn build(m: &Model) -> Result<RuleIndex> {
        let mut out = RuleIndex::default();
        for md in &m.catalog.modules {
            let mut names = BTreeSet::new();
            for d in &md.placements {
                let q = format!("{}:{}", md.name, d.name);
                if d.name.is_empty() || d.name.contains(':') || !names.insert(d.name.clone()) {
                    return Err(BaseError::invalid(
                        "placement.bad_name",
                        "a placement rule needs a name of its own, unique in its module, without ':'",
                    )
                    .with("rule", q));
                }
                if m.type_def(&d.type_name).is_none() {
                    return Err(bad_target(&q, "type", &d.type_name, "unknown type"));
                }
                let trigger = if let Some(def) = m.defining_type(&d.type_name, &d.on) {
                    Trigger::Attr { table_type: def.name.clone(), attr: d.on.clone() }
                } else {
                    match datum_end(m, &md.name, &d.type_name, &d.on) {
                        Ok(e) => Trigger::End(e),
                        Err(why) => {
                            return Err(BaseError::invalid(
                                "placement.trigger_not_datum",
                                "the trigger of a placement rule is neither an attribute nor a data end of its type",
                            )
                            .with("rule", q)
                            .with("on", d.on.clone())
                            .with("reason", why));
                        }
                    }
                };
                if !d.is.is_empty() && !matches!(trigger, Trigger::Attr { .. }) {
                    return Err(BaseError::invalid("placement.trigger_not_datum", "`is` needs an attribute as trigger")
                        .with("rule", q)
                        .with("on", d.on.clone()));
                }
                let reparent = match d.action.as_str() {
                    "place" => false,
                    "reparent" => true,
                    _ => {
                        return Err(bad_target(&q, "action", &d.action, "action is place or reparent"));
                    }
                };
                let target = room_expr(m, md, &d.type_name, &d.target).map_err(|why| bad_target(&q, "target", &d.target, why))?;
                let room = match (&d.room, reparent) {
                    (Some(r), true) => Some(room_end(m, &md.name, &d.type_name, r).map_err(|why| bad_target(&q, "room", r, why))?),
                    (None, true) => {
                        return Err(bad_target(&q, "room", "", "reparent needs the end on the room to hang"));
                    }
                    (Some(r), false) => {
                        return Err(bad_target(&q, "room", r, "only reparent names a room end"));
                    }
                    (None, false) => None,
                };
                let leave = match (&d.leave, reparent) {
                    (Some(l), false) => Some(room_expr(m, md, &d.type_name, l).map_err(|why| bad_target(&q, "leave", l, why))?),
                    (Some(l), true) => {
                        return Err(bad_target(&q, "leave", l, "only place takes objects out"));
                    }
                    (None, _) => None,
                };
                if let Some(f) = &d.fallback {
                    match f.strip_prefix('@') {
                        Some(p) if declares(md, p) => {}
                        _ => {
                            return Err(bad_target(&q, "fallback", f, "the fallback is a room the module declares (@path)"));
                        }
                    }
                }
                // a rule stays on one side of the park boundary
                let mut sides = BTreeSet::new();
                for e in [Some(&target), leave.as_ref()].into_iter().flatten() {
                    if let RoomExpr::Room(p) = e {
                        sides.insert(path_in_park(p));
                    }
                }
                if let Some(p) = d.fallback.as_deref().and_then(|f| f.strip_prefix('@')) {
                    sides.insert(path_in_park(p));
                }
                if sides.len() > 1 {
                    return Err(bad_target(&q, "target", &d.target, "rooms of the park room and of the tree in one rule"));
                }
                let required = match &trigger {
                    Trigger::End(e) => {
                        let r = m.ref_def(&e.reference).expect("resolved");
                        let end = if e.side == Side::Holder { &r.holder } else { &r.target };
                        end.min >= 1
                    }
                    Trigger::Attr { .. } => false,
                };
                if d.fallback.is_none() && !required {
                    return Err(BaseError::invalid(
                        "placement.no_fallback",
                        "a placement rule whose trigger is not a required reference needs a fallback room",
                    )
                    .with("rule", q));
                }
                out.rules.push(Rule {
                    module: md.name.clone(),
                    def: d.clone(),
                    origin: format!("rule:{q}"),
                    trigger,
                    target,
                    reparent,
                    room,
                    leave,
                    fallback: d.fallback.as_ref().map(|f| f.trim_start_matches('@').to_string()),
                });
            }
            let mut anames = BTreeSet::new();
            for d in &md.assurances {
                let q = format!("{}:{}", md.name, d.name);
                if d.name.is_empty() || d.name.contains(':') || !anames.insert(d.name.clone()) {
                    return Err(bad_reference(&q, "name", &d.name, "a name of its own, unique in its module, without ':'"));
                }
                if m.type_def(&d.per).is_none() {
                    return Err(bad_reference(&q, "per", &d.per, "unknown type"));
                }
                let room = room_end(m, &md.name, &d.per, &d.room).map_err(|why| bad_reference(&q, "room", &d.room, why))?;
                let requires = match &d.requires {
                    Some(r) => Some(room_end(m, &md.name, &d.per, r).map_err(|why| bad_reference(&q, "requires", r, why))?),
                    None => None,
                };
                let excludes = match &d.excludes {
                    Some(r) => Some(room_end(m, &md.name, &d.per, r).map_err(|why| bad_reference(&q, "excludes", r, why))?),
                    None => None,
                };
                let profile = d.profile.as_ref().map(|p| if p.contains(':') { p.clone() } else { format!("{}:{p}", md.name) });
                match (&requires, &excludes, &profile) {
                    (Some(_), None, None) => {}
                    (None, Some(_), Some(p)) => {
                        if !md.profiles.iter().any(|x| &x.name == p) {
                            return Err(bad_reference(&q, "profile", p, "not a profile of the module"));
                        }
                    }
                    _ => {
                        return Err(bad_reference(&q, "requires", "", "an assurance has either requires, or profile with excludes"));
                    }
                }
                out.assurances.push(Assurance { module: md.name.clone(), def: d.clone(), room, requires, excludes, profile });
            }
        }
        // the room ends the rules and assurances read: reserved for their module's carrier
        let reserve = |e: &EndRef, module: &str, kind: &'static str, name: String| Reserved {
            module: module.to_string(),
            kind,
            name,
            end: e.end.clone(),
        };
        let mut reserved: BTreeMap<String, Vec<Reserved>> = BTreeMap::new();
        let mut add = |e: &EndRef, r: Reserved| {
            let list = reserved.entry(e.reference.clone()).or_default();
            if !list.contains(&r) {
                list.push(r);
            }
        };
        for r in &out.rules {
            let q = r.qualified();
            let mut ends: Vec<&EndRef> = vec![];
            for e in [Some(&r.target), r.leave.as_ref()].into_iter().flatten() {
                match e {
                    RoomExpr::End(x) => ends.push(x),
                    // the first end of a step points at no room: only its second end is reserved
                    RoomExpr::Step(_, _, x) => ends.push(x),
                    RoomExpr::Room(_) => {}
                }
            }
            if let Some(x) = &r.room {
                ends.push(x);
            }
            for e in ends {
                add(e, reserve(e, &r.module, "rule", q.clone()));
            }
        }
        for a in &out.assurances {
            let q = a.qualified();
            for e in [Some(&a.room), a.requires.as_ref(), a.excludes.as_ref()].into_iter().flatten() {
                add(e, reserve(e, &a.module, "assurance", q.clone()));
            }
        }
        out.reserved = reserved;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use serde_json::json;

    fn ty(name: &str, extends: Option<&str>, requires: &[&str]) -> Value {
        let (ns, local) = name.split_once(':').unwrap();
        json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": extends, "attributes": [],
               "requires": {"mode": "any", "types": requires}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
    }

    fn to_room(t: &str, end: &str) -> Value {
        json!({"name": format!("{t}.{end}"), "holder": {"type": t, "end": end, "min": 0, "max": 1},
               "target": {"type": "base:Room", "end": format!("{}{end}", t.replace(':', "")), "min": 0, "max": null}, "partOf": false, "ordered": false})
    }

    fn model(placements: Value, assurances: Value) -> Result<Model> {
        let c = json!({
            "format": 1,
            "modules": [
                {"name": "base", "requires": [], "rooms": [], "profiles": [], "i18n": {}},
                {"name": "p", "requires": ["base"], "rooms": ["p", "p/archive"], "i18n": {},
                 "profiles": [{"name": "p:guest", "rights": [{"sign": "+", "art": ["read"], "types": ["p:Project"]}]}],
                 "placements": placements, "assurances": assurances},
                {"name": "q", "requires": ["base"], "rooms": [], "profiles": [], "i18n": {}}
            ],
            "types": [
                {"name": "base:Room", "ns": "base", "local": "Room", "abstract": false, "extends": null, "attributes": [{"name": "name", "vt": {"kind": "string"}, "required": true, "list": false, "indexed": false, "unique": false}],
                 "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []},
                {"name": "p:Project", "ns": "p", "local": "Project", "abstract": false, "extends": null,
                 "attributes": [{"name": "status", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
                 "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []},
                ty("base:Carrier", None, &[]), ty("base:Account", Some("base:Carrier"), &[]), ty("base:Group", Some("base:Carrier"), &[]),
                ty("p:Task", None, &[]),
                // facets of `p` attached to accounts or groups, and one of `q`
                ty("p:Tray", None, &["base:Account", "base:Group"]), ty("p:Desk", None, &["base:Account"]),
                ty("p:Shelf", None, &["base:Group"]), ty("q:Box", None, &["base:Account"])
            ],
            "references": [
                to_room("p:Tray", "taskRoom"), to_room("p:Desk", "deskRoom"), to_room("p:Shelf", "deskRoom"), to_room("q:Box", "boxRoom"),
                {"name": "p:Task.assignees", "holder": {"type": "p:Task", "end": "assignees", "min": 0, "max": null}, "target": {"type": "base:Carrier", "end": "tasks", "min": 0, "max": null}, "partOf": false, "ordered": false},
                {"name": "p:Project.room", "holder": {"type": "p:Project", "end": "room", "min": 0, "max": 1}, "target": {"type": "base:Room", "end": "projects", "min": 0, "max": null}, "partOf": false, "ordered": false},
                {"name": "p:Project.contracts", "holder": {"type": "p:Project", "end": "contracts", "min": 0, "max": 1}, "target": {"type": "base:Room", "end": "contractsOf", "min": 0, "max": null}, "partOf": false, "ordered": false},
                {"name": "p:Project.parent", "holder": {"type": "p:Project", "end": "parent", "min": 0, "max": 1}, "target": {"type": "p:Project", "end": "children", "min": 0, "max": null}, "partOf": false, "ordered": false}
            ],
            "textTypes": []
        });
        let c: Catalog = serde_json::from_value(c).unwrap();
        Model::new(c)
    }

    fn rules(p: Value, a: Value) -> Result<RuleIndex> {
        RuleIndex::build(&model(p, a)?)
    }

    #[test]
    fn rules_resolve_and_reserve_their_room_ends() {
        let ix = rules(
            json!([
                {"name": "archive", "type": "p:Project", "on": "status", "is": ["archived"], "action": "reparent", "room": "room", "target": "@p/archive", "fallback": "@p"},
                {"name": "atParent", "type": "p:Project", "on": "parent", "action": "place", "target": "parent.room", "fallback": "@p"}
            ]),
            json!([{"name": "contracts", "per": "p:Project", "room": "room", "requires": "contracts"},
                   {"name": "guests", "per": "p:Project", "room": "room", "profile": "guest", "excludes": "contracts"}]),
        )
        .unwrap();
        assert_eq!(ix.rules.len(), 2);
        assert_eq!(ix.rules[0].origin, "rule:p:archive");
        assert!(matches!(ix.rules[1].target, RoomExpr::Step(..)));
        // the room end of the step and the ends of rules and assurances; never the first step
        assert!(ix.reserved.contains_key("p:Project.room"));
        assert!(ix.reserved.contains_key("p:Project.contracts"));
        assert!(!ix.reserved.contains_key("p:Project.parent"));
        assert_eq!(ix.assurances[1].profile.as_deref(), Some("p:guest"));
    }

    /// The second step may name an end of a type of the rule's module attached to the objects
    /// the first end reaches; not one of another module, not one several such types have.
    #[test]
    fn a_step_reads_an_end_of_an_attached_type_of_the_module() {
        let rule = |target: &str| json!([{"name": "x", "type": "p:Task", "on": "assignees", "action": "place", "target": target, "fallback": "@p"}]);
        let ix = rules(rule("assignees.taskRoom"), json!([])).unwrap();
        let RoomExpr::Step(a, via, b) = &ix.rules[0].target else { panic!("a step: {:?}", ix.rules[0].target) };
        assert_eq!((a.reference.as_str(), via.as_str(), b.reference.as_str()), ("p:Task.assignees", "p:Tray", "p:Tray.taskRoom"));
        assert!(ix.reserved.contains_key("p:Tray.taskRoom"));
        let why = |target: &str| {
            let e = rules(rule(target), json!([])).err().expect("refused");
            (e.error_id.clone(), e.params.get("reason").and_then(Value::as_str).unwrap_or_default().to_string())
        };
        assert_eq!(why("assignees.nothing"), ("placement.bad_target".into(), "unknown end".into()));
        assert_eq!(why("assignees.boxRoom"), ("placement.bad_target".into(), "unknown end".into()), "an end of another module");
        let (id, reason) = why("assignees.deskRoom");
        assert_eq!(id, "placement.bad_target");
        assert!(reason.starts_with("path.ambiguous"), "{reason}");
    }

    #[test]
    fn bad_rules_are_refused_with_their_ids() {
        let id = |p: Value, a: Value| rules(p, a).err().map(|e| e.error_id).unwrap_or_default();
        assert_eq!(
            id(
                json!([{"name": "x", "type": "p:Project", "on": "nothing", "action": "place", "target": "@p", "fallback": "@p"}]),
                json!([])
            ),
            "placement.trigger_not_datum"
        );
        // a lookup end (the room's side) is no room end
        assert_eq!(
            id(
                json!([{"name": "x", "type": "p:Project", "on": "status", "action": "place", "target": "parent", "fallback": "@p"}]),
                json!([])
            ),
            "placement.bad_target"
        );
        assert_eq!(
            id(
                json!([{"name": "x", "type": "p:Project", "on": "status", "action": "place", "target": "parent.parent.room", "fallback": "@p"}]),
                json!([])
            ),
            "placement.bad_target"
        );
        assert_eq!(
            id(
                json!([{"name": "x", "type": "p:Project", "on": "status", "action": "place", "target": "@nowhere", "fallback": "@p"}]),
                json!([])
            ),
            "placement.bad_target"
        );
        assert_eq!(
            id(json!([{"name": "x", "type": "p:Project", "on": "status", "action": "place", "target": "room"}]), json!([])),
            "placement.no_fallback"
        );
        assert_eq!(
            id(json!([]), json!([{"name": "a", "per": "p:Project", "room": "parent", "requires": "contracts"}])),
            "assurance.bad_reference"
        );
        assert_eq!(
            id(json!([]), json!([{"name": "a", "per": "p:Project", "room": "room", "profile": "nobody", "excludes": "contracts"}])),
            "assurance.bad_reference"
        );
    }
}

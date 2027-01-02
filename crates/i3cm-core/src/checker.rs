//! Type checker: validates a catalog before the core uses it.

use crate::catalog::{ANY, Model};
use crate::error::{BaseError, Result};
use std::collections::{BTreeSet, HashMap};

pub const RESERVED: &[&str] = &["tenant_id", "object_id", "valid_from", "valid_to", "deleted_at", "id"];

fn err(id: &str, d: &str) -> BaseError {
    BaseError::invalid(id, d)
}

/// A filter marked `openWork` uses `%me`: the kernel evaluates it without a caller.
fn open_work_me(filter: &str) -> BaseError {
    err("filter.open_work_me", "a filter of open work is evaluated without a caller: it cannot use %me").with("filter", filter)
}

/// Processing types and their failure types (`@retries`): a failure type is the one generated
/// for a processing type of its own module, and nothing else derives from `base:Failure`.
fn check_failure_type(m: &Model, t: &crate::catalog::TypeDef) -> Result<()> {
    let bad = |d: &str| err("failure.bad_type", d).with("type", t.name.clone());
    if let Some(n) = t.retries
        && !(1..=crate::catalog::MAX_RETRIES).contains(&n)
    {
        return Err(bad("a processing type takes 1 to 20 attempts (`@retries`)"));
    }
    if t.retries.is_some() != t.failure_type.is_some() || (t.failure_context.is_some() && t.retries.is_none()) {
        return Err(bad("a processing type names its failure type and context, and only a processing type does"));
    }
    if let Some(f) = &t.failure_type {
        let ok = m
            .type_def(f)
            .is_some_and(|d| d.failure_of.as_deref() == Some(t.name.as_str()) && Model::module_of(f) == Model::module_of(&t.name));
        if !ok {
            return Err(bad("the failure type of a processing type is generated for it in the same module").with("failureType", f.clone()));
        }
    }
    let derived = t.name != crate::catalog::FAILURE && m.is_a(&t.name, crate::catalog::FAILURE);
    match &t.failure_of {
        Some(p) => {
            let ok = derived
                && t.extends.as_deref() == Some(crate::catalog::FAILURE)
                && m.type_def(p).is_some_and(|d| d.failure_type.as_deref() == Some(t.name.as_str()));
            if !ok {
                return Err(bad("a failure type extends base:Failure and belongs to a processing type that names it")
                    .with("processingType", p.clone()));
            }
        }
        None if derived => {
            return Err(bad("failure types are generated from @retries; a type does not extend base:Failure")
                .hint("declare @retries on the processing type"));
        }
        None => {}
    }
    Ok(())
}

pub fn check(m: &Model) -> Result<()> {
    let c = &m.catalog;
    let known = |t: &str| t == ANY || m.type_def(t).is_some();

    for t in &c.types {
        if let Some(p) = &t.extends
            && m.type_def(p).is_none()
        {
            return Err(err("type.unknown_supertype", "unknown supertype").with("type", t.name.clone()).with("supertype", p.clone()));
        }
        // rooms, groups, memberships, assignments and accounts shape rights, and the module records
        // are the kernel's: only the base defines their kinds, so `rights::STRUCTURAL` names them all
        if Model::module_of(&t.name) != "base"
            && let Some(p) = &t.extends
            && (crate::rights::STRUCTURAL.contains(&p.as_str())
                || m.ancestors(p).iter().any(|a| crate::rights::STRUCTURAL.contains(&a.name.as_str())))
        {
            return Err(err(
                "type.structural_subtype",
                "a module cannot derive a type from a room, group, membership, assignment, account or module record type",
            )
            .with("type", t.name.clone())
            .with("supertype", p.clone())
            .hint("attach an own type with @requires to the base type instead of deriving from it"));
        }
        // rooms and folders are the structures; a module's folder type extends `base:Folder`
        if Model::module_of(&t.name) != "base" && t.extends.as_deref() == Some(crate::catalog::STRUCTURE) {
            return Err(err("type.structural_subtype", "a module cannot derive a type from base:Structure")
                .with("type", t.name.clone())
                .with("supertype", crate::catalog::STRUCTURE)
                .hint("derive a folder type from base:Folder"));
        }
        check_failure_type(m, t)?;
        // a type imprinted on a save conflict would carry its module's hooks onto every case
        if let Some(x) = t.imprints_on.iter().find(|x| is_save_conflict_type(x)) {
            return Err(err("type.imprints_on_save_conflict", "no type imprints on the types of a save conflict")
                .with("type", t.name.clone())
                .with("other", x.clone()));
        }
        for x in t.requires.types.iter().chain(&t.imprints_on).chain(&t.brings) {
            if !known(x) {
                return Err(err("type.unknown_rule_type", "query rule names an unknown type")
                    .with("type", t.name.clone())
                    .with("other", x.clone()));
            }
        }
        // a type that brings a module record along could never be created outside the module sync
        // (`base.managed`); requiring one (`@requires(Registered)`) is fine
        if let Some(x) = t.brings.iter().find(|x| crate::rights::MANAGED.contains(&x.as_str())) {
            return Err(err("type.brings_managed", "a type cannot bring a type only the module sync writes")
                .with("type", t.name.clone())
                .with("other", x.clone()));
        }
        // settings lie only in a person's own room: no other type brings them along, and they
        // imprint on no other type (activating a module would put them on ordinary objects)
        let settings = |x: &str| x == crate::catalog::PERSON_SETTINGS || m.is_settings(x);
        let implied = if settings(&t.name) { t.imprints_on.iter().find(|x| !settings(x)) } else { t.brings.iter().find(|x| settings(x)) };
        if let Some(x) = implied {
            return Err(err("type.settings_implied", "settings of a person are neither brought by nor imprinted on another type")
                .with("type", t.name.clone())
                .with("other", x.clone()));
        }
        let mut seen = BTreeSet::new();
        for a in &t.attributes {
            if RESERVED.contains(&a.name.as_str()) || a.name.starts_with('_') {
                return Err(err("type.reserved_attribute", "attribute name is reserved")
                    .with("type", t.name.clone())
                    .with("attribute", a.name.clone()));
            }
            if !seen.insert(a.name.clone()) {
                return Err(err("type.duplicate_attribute", "attribute defined twice")
                    .with("type", t.name.clone())
                    .with("attribute", a.name.clone()));
            }
            if a.identifying
                && (a.list || !(a.unique || a.unique_in.is_some()) || crate::values::Col::of(&a.vt) == crate::values::Col::Json)
            {
                return Err(err(
                    "type.bad_identifying",
                    "@identifying needs @unique or @uniqueIn on a single value that is not structured (no text, money or struct)",
                )
                .with("type", t.name.clone())
                .with("attribute", a.name.clone()));
            }
            if let Some(w) = &a.searchable {
                use crate::catalog::ValueType as V;
                if !matches!(w.as_str(), "A" | "B" | "C" | "D") {
                    return Err(err("type.bad_searchable", "@searchable takes a weight A, B, C or D")
                        .with("type", t.name.clone())
                        .with("attribute", a.name.clone()));
                }
                if !matches!(a.vt, V::String | V::Text { .. } | V::Enum { .. } | V::Date | V::Formatted { .. }) {
                    return Err(err("type.bad_searchable", "only string, text, enum, date and formatted attributes can be searchable")
                        .with("type", t.name.clone())
                        .with("attribute", a.name.clone()));
                }
            }
        }
        // `@movesWithHost` (without effect, still accepted) only on a facet, as before
        if t.moves_with_host && t.requires.types.is_empty() && t.imprints_on.is_empty() {
            return Err(err(
                "type.moves_with_host_not_facet",
                "@movesWithHost needs @requires, @requiresAll or @imprintsOn: only a facet has a host",
            )
            .with("type", t.name.clone()));
        }
        // inherited attribute names must not be redefined
        for anc in m.ancestors(&t.name).iter().skip(1) {
            for a in &t.attributes {
                if anc.attributes.iter().any(|x| x.name == a.name) {
                    return Err(err("type.redefined_attribute", "attribute already defined by a supertype")
                        .with("type", t.name.clone())
                        .with("attribute", a.name.clone())
                        .with("supertype", anc.name.clone()));
                }
            }
        }
    }

    // inheritance cycles
    for t in &c.types {
        // uniqueness per room for the carriers of a type: an own or inherited single value
        for a in &t.unique_in_room {
            let def = m.defining_type(&t.name, a).and_then(|d| d.attributes.iter().find(|x| &x.name == a));
            match def {
                None => {
                    return Err(err("type.unknown_unique_attribute", "@uniqueIn names an attribute the type does not have")
                        .with("type", t.name.clone())
                        .with("attribute", a.clone()));
                }
                Some(x) if x.list => {
                    return Err(err("type.bad_unique_in", "@uniqueIn applies to single values")
                        .with("type", t.name.clone())
                        .with("attribute", a.clone()));
                }
                _ => {}
            }
        }
        for a in &t.identifying {
            let structured = m
                .defining_type(&t.name, a)
                .and_then(|d| d.attributes.iter().find(|x| &x.name == a))
                .is_some_and(|x| crate::values::Col::of(&x.vt) == crate::values::Col::Json);
            if !t.unique_in_room.contains(a) || structured {
                return Err(err("type.bad_identifying", "@identifying on a class names an attribute of its @uniqueIn")
                    .with("type", t.name.clone())
                    .with("attribute", a.clone()));
            }
        }
        let mut cur = t.extends.clone();
        let mut steps = 0;
        while let Some(p) = cur {
            if p == t.name || steps > c.types.len() {
                return Err(err("type.inheritance_cycle", "inheritance cycle").with("type", t.name.clone()));
            }
            cur = m.type_def(&p).and_then(|x| x.extends.clone());
            steps += 1;
        }
    }

    // implication cycles: edge A -> B when every A is also a B
    let mut edges: HashMap<String, Vec<String>> = HashMap::new();
    for t in &c.types {
        for b in &t.brings {
            edges.entry(t.name.clone()).or_default().push(b.clone());
        }
        for on in &t.imprints_on {
            edges.entry(on.clone()).or_default().push(t.name.clone());
        }
    }
    fn dfs(n: &str, e: &HashMap<String, Vec<String>>, stack: &mut Vec<String>, done: &mut BTreeSet<String>) -> Option<Vec<String>> {
        if let Some(pos) = stack.iter().position(|x| x == n) {
            return Some(stack[pos..].to_vec());
        }
        if done.contains(n) {
            return None;
        }
        stack.push(n.to_string());
        for nx in e.get(n).into_iter().flatten() {
            if let Some(c) = dfs(nx, e, stack, done) {
                return Some(c);
            }
        }
        stack.pop();
        done.insert(n.to_string());
        None
    }
    let mut done = BTreeSet::new();
    for t in &c.types {
        if let Some(cycle) = dfs(&t.name, &edges, &mut Vec::new(), &mut done) {
            return Err(err("type.implication_cycle", "query rules form a cycle").with("cycle", cycle.join(" -> ")));
        }
    }

    // references
    let mut ends: HashMap<(String, String), String> = HashMap::new();
    for r in &c.references {
        // only the kernel's link of a clone to its source is held by any object
        let any_holder = r.name == crate::catalog::CLONED_FROM && r.holder.type_name == ANY;
        if !any_holder && m.type_def(&r.holder.type_name).is_none() {
            return Err(err("reference.unknown_type", "reference holder is unknown").with("reference", r.name.clone()));
        }
        if !known(&r.target.type_name) {
            return Err(err("reference.unknown_type", "reference target is unknown")
                .with("reference", r.name.clone())
                .with("target", r.target.type_name.clone()));
        }
        for (t, e) in [(&r.holder.type_name, &r.holder.end), (&r.target.type_name, &r.target.end)] {
            // the base's ends at every object (`base:Folder.items`, `base:Folder.of`) are its own
            if e.starts_with('_') && Model::module_of(&r.name) != "base" {
                return Err(err("reference.reserved_end", "end names starting with _ are reserved")
                    .with("reference", r.name.clone())
                    .with("end", e.clone()));
            }
            if let Some(prev) = ends.insert((t.clone(), e.clone()), r.name.clone()) {
                return Err(err("reference.duplicate_end", "end name used twice on a type")
                    .with("type", t.clone())
                    .with("end", e.clone())
                    .with("references", format!("{prev}, {}", r.name)));
            }
            if t != ANY && m.ancestors(t).iter().any(|a| a.attributes.iter().any(|x| &x.name == e)) {
                return Err(err("reference.end_clashes_attribute", "end name equals an attribute name")
                    .with("type", t.clone())
                    .with("end", e.clone()));
            }
        }
        // a weak link ends when its target goes (with `@mutual`, either object): never on a part,
        // never at an end that needs a link at the object that stays
        if r.weak {
            let required = r.holder.min >= 1 || (r.mutual && r.target.min >= 1);
            if r.part_of || required {
                return Err(err("reference.weak_not_allowed", "@weak needs a reference that is no part-of and whose ends need no link")
                    .with("reference", r.name.clone())
                    .with("reason", if r.part_of { "partOf" } else { "required" }));
            }
        }
        // an object is a part of at most one whole: a part reference names one whole, never a list
        if r.part_of && r.holder.max.is_none_or(|mx| mx > 1) {
            return Err(err("reference.part_of_list", "a part-of reference names one whole, not a list").with("reference", r.name.clone()));
        }
        // inherited rights come from the whole of a part: only on a "part of" reference to a named type
        if r.inherit_rights && !r.part_of {
            return Err(err("reference.inherits_without_part", "inheritRights needs a part-of reference").with("reference", r.name.clone()));
        }
        if r.inherit_rights && r.target.type_name == ANY {
            return Err(err("reference.inherits_any", "inheritRights needs a named target type, not *").with("reference", r.name.clone()));
        }
        if let Some(max) = r.target.max
            && max < r.target.min
        {
            return Err(err("reference.bad_cardinality", "max below min").with("reference", r.name.clone()));
        }
    }

    // folder types: subtypes of base:Folder of the declaring module, with distinct compartment
    // keys, known accepted types and an operation of the module for uploads
    for module in &c.modules {
        let mut seen_types = BTreeSet::new();
        for f in &module.folder_types {
            let bad = |d: &str| err("folderTypes.bad_definition", d).with("module", module.name.clone()).with("type", f.type_name.clone());
            if Model::module_of(&f.type_name) != module.name
                || f.type_name == crate::catalog::FOLDER
                || m.type_def(&f.type_name).is_none()
                || !m.is_a(&f.type_name, crate::catalog::FOLDER)
            {
                return Err(bad("a folder type is a subtype of base:Folder its module defines"));
            }
            if !seen_types.insert(f.type_name.clone()) {
                return Err(bad("a folder type is declared once"));
            }
            let mut keys = BTreeSet::new();
            for k in &f.compartments {
                if k.key.is_empty() || !keys.insert(k.key.clone()) {
                    return Err(bad("each compartment has a key of its own").with("key", k.key.clone()));
                }
            }
            if let Some(t) = f.accepts.iter().find(|t| !known(t)) {
                return Err(bad("accepts names known types").with("accepts", t.clone()));
            }
            if let Some(op) = &f.upload
                && !module.operations.iter().any(|o| &o.name == op || format!("{}:{}", module.name, o.name) == *op)
            {
                return Err(bad("upload names an operation of the module").with("upload", op.clone()));
            }
            // the stored names of the type's own part before it became a folder type: names the
            // type no longer declares itself (its own attributes and the ends it holds)
            for (key, from) in [("itemsFrom", &f.items_from), ("nameFrom", &f.name_from)] {
                let Some(from) = from else { continue };
                let own = m.type_def(&f.type_name).is_some_and(|d| d.attributes.iter().any(|a| &a.name == from))
                    || c.references.iter().any(|r| r.holder.type_name == f.type_name && &r.holder.end == from);
                if from.is_empty() || own {
                    return Err(
                        bad("itemsFrom and nameFrom name what the type stored before and declares no longer").with(key, from.clone())
                    );
                }
            }
            if let Some(t) = &f.children
                && (m.type_def(t).is_none() || !m.is_a(t, crate::catalog::FOLDER))
            {
                return Err(bad("children names a subtype of base:Folder").with("children", t.clone()));
            }
        }
    }
    check_room_kinds(m)?;
    // `@seat` on references: the kernel writes their links from the holders of seats
    for r in &c.references {
        if let Some(src) = &r.seat {
            check_seat_ref(m, r, src)?;
        }
    }

    // profiles
    let mut profile_names = BTreeSet::new();
    let mut rooms: BTreeSet<String> = ["root".to_string()].into();
    for module in &c.modules {
        // a declared room is a path: its parent is declared by the same module (`park` exists
        // for every module and is not declared)
        for p in &module.rooms {
            let bad = p.is_empty()
                || p == "root"
                || p.split('/').any(|s| s.is_empty())
                || p.rsplit_once('/').is_some_and(|(up, _)| up != "park" && !module.rooms.iter().any(|x| x == up));
            if bad {
                return Err(err("rooms.bad_path", "a room path whose parent the module does not declare")
                    .with("module", module.name.clone())
                    .with("room", p.clone()));
            }
        }
        // a carrier's name is its key among what the module registers, as `<module>:<path>` is a
        // room's: the two must not meet
        for cr in &module.carriers {
            let short = cr.name.split_once(':').map(|(_, n)| n).unwrap_or(&cr.name);
            if module.rooms.iter().any(|p| p == short) {
                return Err(err("carrier.name_taken", "a carrier is named like a room the module declares")
                    .with("module", module.name.clone())
                    .with("carrier", cr.name.clone()));
            }
        }
        rooms.extend(module.rooms.iter().filter(|p| !crate::catalog::is_park_path(p)).cloned());
        // the park room keeps types of the module itself or of a module it requires
        for t in module.park.iter().flat_map(|p| &p.types) {
            let owner = t.split(':').next().unwrap_or_default();
            if !known(t) || t == ANY || (owner != module.name && !module.requires.iter().any(|q| q == owner)) {
                return Err(err("park.bad_type", "park.types names a type of the module itself or of a module in `requires`")
                    .with("module", module.name.clone())
                    .with("type", t.clone()));
            }
        }
    }
    for module in &c.modules {
        // at most one subtype of the person settings and one of the module configuration
        for (base, id) in [(crate::catalog::PERSON_SETTINGS, "settings.multiple"), (crate::catalog::MODULE_CONFIG, "config.multiple")] {
            let own: Vec<&str> = c
                .types
                .iter()
                .filter(|t| t.ns == module.name && t.name != base && m.is_a(&t.name, base))
                .map(|t| t.name.as_str())
                .collect();
            if own.len() > 1 {
                return Err(err(id, "a module declares at most one subtype of this type")
                    .with("module", module.name.clone())
                    .with("type", base)
                    .with("types", own.join(", ")));
            }
        }
        if module.name != "base" && module.carriers.iter().any(|c| c.profiles.iter().any(|p| p == crate::catalog::SELF_PROFILE)) {
            return Err(err("profile.reserved", "a module's carrier may not hold the person's own profile")
                .with("module", module.name.clone())
                .with("profile", crate::catalog::SELF_PROFILE));
        }
        for r in &module.profiles {
            if !profile_names.insert(r.name.clone()) {
                return Err(err("profile.duplicate", "profile defined twice").with("profile", r.name.clone()));
            }
            // the person's own profile is the kernel's, at the person's own room only
            if module.name != "base" && r.includes.iter().any(|i| i == crate::catalog::SELF_PROFILE) {
                return Err(err("profile.reserved", "a module's profile may not include the person's own profile")
                    .with("profile", r.name.clone())
                    .with("include", crate::catalog::SELF_PROFILE));
            }
            if r.assign.as_deref().is_some_and(|a| !crate::catalog::PROFILE_ASSIGN.contains(&a)) {
                return Err(err("profile.bad_assign", "assign is person, account or data")
                    .with("profile", r.name.clone())
                    .with("assign", r.assign.clone().unwrap_or_default()));
            }
            for right in &r.rights {
                for t in &right.types {
                    if t == crate::catalog::STRUCTURE {
                        return Err(err("rights.structure_type", "a right names base:Structure")
                            .with("profile", r.name.clone())
                            .with("type", t.clone())
                            .hint("name base:Room or base:Folder: the part base:Structure follows the right on them"));
                    }
                    if !known(t) {
                        return Err(err("profile.unknown_type", "profile right names an unknown type")
                            .with("profile", r.name.clone())
                            .with("type", t.clone()));
                    }
                }
                // no fixed room: the right acts where the profile is assigned
                if right.room.is_empty() {
                } else if crate::catalog::is_park_path(&right.room) {
                    // the module's own park room, or a room it declares below it
                    if right.room != "park" && !module.rooms.contains(&right.room) {
                        return Err(err("profile.unknown_room", "profile right names an unknown room")
                            .with("profile", r.name.clone())
                            .with("room", right.room.clone()));
                    }
                } else {
                    if !rooms.contains(&right.room) {
                        return Err(err("profile.unknown_room", "profile right names an unknown room")
                            .with("profile", r.name.clone())
                            .with("room", right.room.clone()));
                    }
                    // a room of another module only if this module requires that module (it is
                    // then active, and its rooms exist, before this one)
                    let owner = c.modules.iter().find(|x| x.rooms.contains(&right.room)).map(|x| x.name.as_str());
                    if let Some(o) = owner
                        && o != module.name
                        && !module.requires.iter().any(|q| q == o)
                        && !module.rooms.contains(&right.room)
                    {
                        return Err(err("profile.foreign_room", "profile right names a room of a module this module does not require")
                            .hint("add the module to `requires`, or use a room of this module")
                            .with("profile", r.name.clone())
                            .with("room", right.room.clone())
                            .with("module", o));
                    }
                }
                // rights come only from assignments at rooms: no conditions, no minus rights
                if right.when.is_some() || right.sign == crate::catalog::Sign::Minus {
                    return Err(BaseError::conflict("module.conditions_unsupported", "rights with a condition (`when`, `_room`) or a minus sign are not supported")
                        .hint("place the objects in rooms and assign the profile at the room; a placement rule or a hook moves objects between rooms")
                        .with("profile", r.name.clone()));
                }
            }
        }
        for lang in module.i18n.keys() {
            crate::i18n::parse_check(&module.name, lang, &module.i18n[lang])?;
        }
    }
    for r in m.profiles() {
        for inc in &r.includes {
            if !profile_names.contains(inc) {
                return Err(err("profile.unknown_include", "included profile is unknown")
                    .with("profile", r.name.clone())
                    .with("include", inc.clone()));
            }
        }
    }
    // named filters: unique, on a known type, valid for it
    let mut filter_names = BTreeSet::new();
    for module in &c.modules {
        for f in &module.filters {
            if !f.name.starts_with(&format!("{}:", module.name)) {
                return Err(
                    err("filter.foreign_name", "a named filter is named in its own module's namespace").with("filter", f.name.clone())
                );
            }
            if !filter_names.insert(f.name.clone()) {
                return Err(err("filter.duplicate", "named filter defined twice").with("filter", f.name.clone()));
            }
            if m.type_def(&f.type_name).is_none() {
                return Err(err("filter.unknown_type", "named filter names an unknown type")
                    .with("filter", f.name.clone())
                    .with("type", f.type_name.clone()));
            }
        }
    }
    for module in &c.modules {
        for f in &module.filters {
            crate::paths::filter_in(m, &f.type_name, &f.filter, crate::paths::Origin::Catalog, &module.name, &BTreeSet::new())
                .map_err(|e| e.with("filter", f.name.clone()))?;
            // the window of `first`: its keys and limits; a filter of open work (with the named
            // filters it uses) is evaluated by the kernel without a caller: no `%me`
            if f.first.is_some() || f.open_work {
                let whole = crate::paths::filter_in(
                    m,
                    &f.type_name,
                    &format!("@{}", f.name),
                    crate::paths::Origin::Catalog,
                    &module.name,
                    &BTreeSet::new(),
                )?;
                if f.open_work && whole.uses_me() {
                    return Err(open_work_me(&f.name));
                }
            }
        }
    }
    // hooks: on a type (create, update, delete, content, text) or on a named filter (enter,
    // leave); a filter of a hook must be bindable
    for module in &c.modules {
        for h in &module.hooks {
            if !module.operations.iter().any(|o| o.name == h.op) {
                return Err(err("hook.unknown_operation", "a hook names an operation the module does not declare")
                    .with("module", module.name.clone())
                    .with("op", h.op.clone()));
            }
            check_hook(m, &module.name, h)?;
        }
        // operations for hooks only: run by a hook, never scheduled, no data source (as typecat)
        // an answer that is never kept answers a request: no data source, no hook-only operation
        if let Some(o) = module.operations.iter().find(|o| o.secret_result && (o.data_source || o.hook_only)) {
            return Err(err("operation.secret_result", "an operation marked secretResult is no data source and not for hooks only")
                .with("module", module.name.clone())
                .with("op", o.name.clone()));
        }
        for o in module.operations.iter().filter(|o| o.hook_only) {
            if o.data_source || !module.hooks.iter().any(|h| h.op == o.name) || module.schedules.iter().any(|s| s.op == o.name) {
                return Err(err(
                    "operation.hook_only",
                    "an operation for hooks only needs a hook that runs it, is no data source and no schedule target",
                )
                .with("module", module.name.clone())
                .with("op", o.name.clone()));
            }
        }
        // operations only the kernel starts (folder operations, uploads): no hook, schedule or
        // request runs them
        for o in module.operations.iter().filter(|o| o.kernel_only) {
            if o.hook_only
                || o.direct()
                || o.data_source
                || module.hooks.iter().any(|h| h.op == o.name)
                || module.schedules.iter().any(|s| s.op == o.name)
            {
                return Err(err(
                    "operation.kernel_only",
                    "an operation only the kernel starts is not for hooks only, no data source, not only for requests, and no hook or schedule runs it",
                )
                .with("module", module.name.clone())
                .with("op", o.name.clone()));
            }
        }
        // operations only a request starts: no hook and no schedule runs them (as typecat)
        for o in module.operations.iter().filter(|o| o.direct()) {
            if o.hook_only || module.hooks.iter().any(|h| h.op == o.name) || module.schedules.iter().any(|s| s.op == o.name) {
                return Err(err(
                    "operation.direct_only",
                    "an operation only a request starts is not for hooks only, and no hook or schedule runs it",
                )
                .with("module", module.name.clone())
                .with("op", o.name.clone()));
            }
        }
        if let Some(p) = &module.pane {
            check_pane(m, module, p)?;
        }
    }
    // view providers: a data-source operation of the module that declares the default view
    for t in &c.types {
        let Some(p) = t.default_view.as_ref().and_then(|d| d.provider.as_ref()) else { continue };
        let module = Model::module_of(&t.name);
        let (ns, op) = p.split_once(':').unwrap_or(("", p.as_str()));
        let found = c.modules.iter().find(|x| x.name == module && ns == module).and_then(|x| x.operations.iter().find(|o| o.name == op));
        let Some(o) = found else {
            return Err(err(
                "defaultView.provider_unknown",
                "the view provider names no operation of the module that declares the default view",
            )
            .with("type", t.name.clone())
            .with("provider", p.clone()));
        };
        if !o.data_source || o.hook_only {
            return Err(err("defaultView.provider_not_data_source", "a view provider is an operation marked dataSource")
                .with("type", t.name.clone())
                .with("provider", p.clone()));
        }
    }
    for a in m.aspects() {
        check_aspect(m, a)?;
    }
    crate::pages::check_pages(c)?;
    // include cycles
    let incl: HashMap<String, Vec<String>> = m.profiles().map(|r| (r.name.clone(), r.includes.clone())).collect();
    let mut done = BTreeSet::new();
    for r in m.profiles() {
        if let Some(cycle) = dfs(&r.name, &incl, &mut Vec::new(), &mut done) {
            return Err(err("profile.include_cycle", "profile includes form a cycle").with("cycle", cycle.join(" -> ")));
        }
    }
    Ok(())
}

/// The next step when the end of a link or unlink hook names several reference ends (typecat
/// gives the same hint).
pub const HOOK_END_AMBIGUOUS: &str = "rename the end so that it is unique over the type, its supertypes and subtypes and the types joined to it by requires, brings or imprintsOn (either way), or hook the opposite end of the reference at the other type (create and update hooks do not run on a link)";

/// Whether `t` is one of the kernel's types of a save conflict (`base:SavedDocument`,
/// `base:SaveConflict`).
pub fn is_save_conflict_type(t: &str) -> bool {
    t == crate::catalog::SAVED_DOCUMENT || t == crate::catalog::SAVE_CONFLICT
}

/// A hook on a type of a save conflict: refused. The kernel writes and ends the cases of every
/// person; module code would see them all and act in the kernel's name.
fn save_conflict_hook(module: &str, h: &crate::catalog::HookDef, t: &str) -> BaseError {
    err("hook.save_conflict", "no hook runs on the types of a save conflict; only the kernel writes and ends them")
        .with("module", module)
        .with("op", h.op.clone())
        .with("type", t)
        .hint("hook the type of the original; the person ends a save conflict through /v1/save-conflicts")
}

fn check_hook(m: &Model, module: &str, h: &crate::catalog::HookDef) -> Result<()> {
    let bad = |d: &str| err("hook.invalid", d).with("module", module).with("op", h.op.clone());
    if is_save_conflict_type(&h.type_name) {
        return Err(save_conflict_hook(module, h, &h.type_name));
    }
    if h.phase == crate::catalog::TRANSACTION_PHASE {
        return check_transaction_hook(m, module, h);
    }
    if !["before", "after", "commit"].contains(&h.phase.as_str()) {
        return Err(bad("a hook runs in phase before, after, commit or transaction"));
    }
    if h.end.is_some() && !matches!(h.on.as_str(), "link" | "unlink") {
        return Err(bad("`end` belongs to hooks on link and unlink"));
    }
    if h.kind.is_some() != (h.on == "seat") {
        return Err(bad("a hook on seat names a room kind (`kind`), and only it does"));
    }
    match (h.on.as_str(), &h.filter) {
        // seating changes at rooms of a kind, after each change, in the order that made it
        ("seat", None) => {
            if !h.type_name.is_empty() || h.text_type.is_some() {
                return Err(bad("a hook on seat names a room kind, no type, text type or end"));
            }
            if h.phase != "after" {
                return Err(bad("hooks on seat run in phase after"));
            }
            let kind = h.kind.as_deref().unwrap_or_default();
            if m.room_kind(kind).is_none() {
                return Err(err("seat.unknown", "a hook names an unknown room kind").with("module", module).with("kind", kind));
            }
        }
        // lifecycle: once per tenant when the module is activated or its version changes, as the
        // module's carrier
        ("activate" | "upgrade", None) => {
            if !h.type_name.is_empty() || h.text_type.is_some() {
                return Err(bad("a hook on activate or upgrade names no type, text type or end"));
            }
            if h.phase != "after" {
                return Err(bad("hooks on activate and upgrade run in phase after"));
            }
            if !m.catalog.modules.iter().any(|x| x.name == module && !x.carriers.is_empty()) {
                return Err(bad("a hook on activate or upgrade runs as a carrier of its module: declare one"));
            }
        }
        ("link" | "unlink", None) => {
            if m.type_def(&h.type_name).is_none() {
                return Err(err("hook.unknown_type", "a hook names an unknown type")
                    .with("module", module)
                    .with("type", h.type_name.clone()));
            }
            let Some(end) = &h.end else { return Err(bad("a hook on link or unlink names the reference end (`end`)")) };
            // the bare end name: it must be unique over the type and the types it can share an
            // object with, the module's own ends first (another module's end of the same name,
            // loaded later, neither stops this module nor fires its hook)
            crate::paths::step_for(m, &h.type_name, end, Some(module)).map_err(|e| {
                let e = e.with("module", module).with("op", h.op.clone());
                if e.error_id == "path.ambiguous" { e.hint(HOOK_END_AMBIGUOUS) } else { e }
            })?;
            if h.text_type.is_some() {
                return Err(bad("textType belongs to hooks on text"));
            }
        }
        ("enter" | "leave", Some(name)) => {
            if !h.type_name.is_empty() || h.text_type.is_some() {
                return Err(bad("a filter hook names a filter, not a type or text type"));
            }
            if h.phase != "after" {
                return Err(bad("filter hooks run in phase after"));
            }
            let n = name.strip_prefix('@').unwrap_or(name);
            let def = m
                .named_filter(n, module)
                .ok_or_else(|| err("filter.unknown", "unknown named filter").with("module", module).with("filter", name.clone()))?;
            if is_save_conflict_type(&def.type_name) {
                return Err(save_conflict_hook(module, h, &def.type_name).with("filter", def.name.clone()));
            }
            let ns = def.name.split(':').next().unwrap_or(module);
            let required = m.catalog.modules.iter().find(|x| x.name == module).map(|x| x.requires.iter().any(|r| r == ns)).unwrap_or(false);
            if ns != module && !required {
                return Err(err("filter.not_required", "a hook binds a filter of a module its module does not require")
                    .hint("add the module to `requires` of the module")
                    .with("module", module)
                    .with("filter", def.name.clone()));
            }
            let f = crate::paths::filter_in(m, &def.type_name, &def.filter, crate::paths::Origin::Catalog, ns, &BTreeSet::new())?;
            // with `first` membership changes when other objects change
            if let Some(why) = if def.first.is_some() { Some("first") } else { f.not_bindable() } {
                return Err(err(
                    "filter.not_bindable",
                    "a filter of a hook may not use %me, _writable, now(), today(), paths over references or first",
                )
                .hint("bind a state filter on the object's own attributes; time-driven work belongs to a generator")
                .with("module", module)
                .with("filter", def.name.clone())
                .with("uses", why));
            }
        }
        // freezing: `before` at the operation (may still write), `commit` on the end state
        ("freeze", None) => {
            if m.type_def(&h.type_name).is_none() {
                return Err(err("hook.unknown_type", "a hook names an unknown type")
                    .with("module", module)
                    .with("type", h.type_name.clone()));
            }
            if h.text_type.is_some() || h.end.is_some() {
                return Err(bad("a hook on freeze names a type only"));
            }
            if h.phase != "before" && h.phase != "commit" {
                return Err(bad("hooks on freeze run in phase before or commit"));
            }
        }
        // attaching and detaching a type, on every type of the object: in any phase, with a type only
        ("attach" | "detach", None) => {
            if m.type_def(&h.type_name).is_none() {
                return Err(err("hook.unknown_type", "a hook names an unknown type")
                    .with("module", module)
                    .with("type", h.type_name.clone()));
            }
            if h.text_type.is_some() || h.end.is_some() {
                return Err(bad("a hook on attach or detach names a type only"));
            }
        }
        // hiding and showing again: like an update, in any phase, with a type only
        ("hide" | "unhide", None) => {
            if m.type_def(&h.type_name).is_none() {
                return Err(err("hook.unknown_type", "a hook names an unknown type")
                    .with("module", module)
                    .with("type", h.type_name.clone()));
            }
            if h.text_type.is_some() || h.end.is_some() {
                return Err(bad("a hook on hide or unhide names a type only"));
            }
        }
        ("create" | "update" | "delete" | "content" | "text", None) => {
            if m.type_def(&h.type_name).is_none() {
                return Err(err("hook.unknown_type", "a hook names an unknown type")
                    .with("module", module)
                    .with("type", h.type_name.clone()));
            }
            match (&h.text_type, h.on.as_str()) {
                (Some(tt), "text") => {
                    let Some(def) = m.text_type(tt) else {
                        return Err(err("text.unknown_type", "a hook names an unknown text type")
                            .with("module", module)
                            .with("textType", tt.clone()));
                    };
                    // the text must be one an object of the hook's type can carry
                    let t = h.type_name.as_str();
                    let o = def.owner.as_str();
                    let fits = m.is_a(t, o)
                        || m.is_a(o, t)
                        || m.path_types(t).iter().any(|d| d.name == o)
                        || m.attachable_types(t).iter().any(|d| d.name == o);
                    if !fits {
                        return Err(err("text.wrong_type", "a hook names a text type its type cannot carry")
                            .with("module", module)
                            .with("type", t)
                            .with("textType", tt.clone()));
                    }
                }
                (Some(_), _) => return Err(bad("textType belongs to hooks on text")),
                _ => {}
            }
        }
        _ => {
            return Err(bad(
                "a hook has on: create, update, delete, attach, detach, content, text, freeze, hide, unhide or link/unlink (with `end`) with a type, or on: enter or leave with a filter",
            ));
        }
    }
    Ok(())
}

/// A transaction hook: a type (its subtypes count), no filter, end or text type, kinds of change
/// out of [`crate::catalog::TRANSACTION_KINDS`]; it reads as a carrier of its module, so the
/// module declares one.
fn check_transaction_hook(m: &Model, module: &str, h: &crate::catalog::HookDef) -> Result<()> {
    let bad = |d: &str| err("hook.invalid", d).with("module", module).with("op", h.op.clone());
    if h.filter.is_some() || h.end.is_some() || h.text_type.is_some() {
        return Err(bad("a transaction hook names a type only, no filter, end or text type"));
    }
    if m.type_def(&h.type_name).is_none() {
        return Err(err("hook.unknown_type", "a hook names an unknown type").with("module", module).with("type", h.type_name.clone()));
    }
    if let Some(k) = h.kinds().into_iter().find(|k| !crate::catalog::TRANSACTION_KINDS.contains(k)) {
        return Err(bad("a transaction hook has on: create, update, delete, attach, detach, link, unlink, content, text, freeze or part, one or a list, or none for all")
            .with("on", k.to_string()));
    }
    if !m.catalog.modules.iter().any(|x| x.name == module && !x.carriers.is_empty()) {
        return Err(err("hook.no_carrier", "a transaction hook reads as a carrier of its module: declare one")
            .with("module", module)
            .with("op", h.op.clone())
            .hint("declare a carrier in the module (`carriers`); the transaction hook reads with its rights"));
    }
    Ok(())
}

/// Names that every object has in paths; names with a leading underscore are reserved.
pub const PATH_RESERVED: &[&str] =
    &["_frozen", "_content", "_texts", "_id", "_room", "_createdBy", "_createdAt", "_changedBy", "_changedAt", "_version"];

/// The column labels of a tab are distinct and not empty (they are the keys of the cells).
fn tab_columns_distinct(aspect: &str, tab: &str, columns: &[crate::catalog::Labeled]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for c in columns {
        if c.label.trim().is_empty() || !seen.insert(c.label.as_str()) {
            return Err(err("aspect.bad_tab", "the column labels of a tab must be distinct and not empty")
                .with("aspect", aspect.to_string())
                .with("tab", tab.to_string())
                .with("column", c.label.clone()));
        }
    }
    Ok(())
}

fn check_path(m: &Model, aspect: &str, focus: Option<&str>, path: &str) -> Result<crate::fhirpath::Expr> {
    use crate::fhirpath::{VIEW_FUNCTIONS, check_profile, first_name, parse};
    let e = parse(path).map_err(|e| e.with("aspect", aspect))?;
    check_profile(&e, VIEW_FUNCTIONS, path).map_err(|e| e.with("aspect", aspect))?;
    if let (Some(t), Some(n)) = (focus, first_name(&e)) {
        // the type, its supertypes and guaranteed host types (`@requires`): their reference ends count too
        let set: BTreeSet<String> = m.path_types(t).iter().map(|d| d.name.clone()).collect();
        let known = PATH_RESERVED.contains(&n)
            || m.path_defining_type(t, n).is_some()
            || m.end_by_name(&set, n).is_some()
            || m.subtypes_closure(t).iter().any(|s| m.defining_type(s, n).is_some() || m.end_by_name(&[s.clone()].into(), n).is_some());
        if !known {
            return Err(err("aspect.unknown_name", "path starts with a name the type does not have")
                .with("aspect", aspect)
                .with("type", t)
                .with("name", n)
                .with("path", path));
        }
    }
    Ok(e)
}

fn check_aspect(m: &Model, a: &crate::catalog::AspectDef) -> Result<()> {
    // user functions: a page (url) or an operation of the aspect's own module that callers may start
    let own = Model::module_of(&a.name);
    for (t, n) in &a.nodes {
        for f in &n.functions {
            let bad = |why: &str| {
                err(
                    "aspect.bad_function",
                    "a function names either a url or an operation of the aspect's module that is not for hooks only",
                )
                .with("aspect", a.name.clone())
                .with("type", t.clone())
                .with("function", f.name.clone())
                .with("detail", why.to_string())
            };
            match &f.op {
                Some(op) => {
                    if !f.url.is_empty() {
                        return Err(bad("url and op"));
                    }
                    let (ns, name) = op.split_once(':').ok_or_else(|| bad("op is ns:op"))?;
                    let def = m.catalog.modules.iter().find(|x| x.name == ns).and_then(|x| x.operations.iter().find(|o| o.name == name));
                    if ns != own || def.is_none_or(|d| d.hook_only) {
                        return Err(bad("op is no operation of the aspect's module a caller may start"));
                    }
                }
                None if f.url.is_empty() => return Err(bad("neither url nor op")),
                None => {}
            }
        }
    }
    let entry = &a.entry.type_name;
    if m.type_def(entry).is_none() {
        return Err(err("aspect.unknown_type", "aspect names an unknown type").with("aspect", a.name.clone()).with("type", entry.clone()));
    }
    if let Some(w) = &a.entry.filter {
        crate::paths::filter_in(m, entry, w, crate::paths::Origin::Catalog, Model::module_of(&a.name), &BTreeSet::new())
            .map_err(|e| e.with("aspect", a.name.clone()))?;
    }
    for g in &a.entry.group_by {
        let e = check_path(m, &a.name, Some(entry), g)?;
        let bad = |why: &str| {
            err("aspect.bad_group", "a grouping rule is an attribute of the entry type, optionally with a standard function")
                .with("aspect", a.name.clone())
                .with("rule", g.clone())
                .with("reason", why)
        };
        let k = crate::fhirpath::group_key(&e).ok_or_else(|| bad("not an attribute with a standard function"))?;
        let ad = m
            .path_defining_type(entry, &k.attr)
            .and_then(|d| d.attributes.iter().find(|x| x.name == k.attr))
            .ok_or_else(|| bad("not an attribute of the entry type, its supertypes or its required host type"))?;
        if crate::values::Col::of(&ad.vt) == crate::values::Col::Json {
            return Err(bad("structured attributes cannot be grouped"));
        }
    }
    if a.entry.group_tabs.len() > a.entry.group_by.len() {
        return Err(err("aspect.bad_group_tabs", "groupTabs has more levels than groupBy")
            .with("aspect", a.name.clone())
            .with("levels", a.entry.group_by.len().to_string())
            .with("groupTabs", a.entry.group_tabs.len().to_string()));
    }
    for level in &a.entry.group_tabs {
        let mut seen = BTreeSet::new();
        for t in level {
            if t.label.trim().is_empty() {
                return Err(err("aspect.bad_group_tabs", "a tab name must not be empty").with("aspect", a.name.clone()));
            }
            if !seen.insert(t.label.as_str()) {
                return Err(err("aspect.bad_group_tabs", "a tab name is used twice on one grouping level")
                    .with("aspect", a.name.clone())
                    .with("tab", t.label.clone()));
            }
            tab_columns_distinct(&a.name, &t.label, &t.columns)?;
            for c in &t.columns {
                check_path(m, &a.name, Some(entry), &c.path)?;
            }
        }
    }
    for (t, n) in &a.nodes {
        if m.type_def(t).is_none() {
            return Err(err("aspect.unknown_type", "aspect names an unknown type").with("aspect", a.name.clone()).with("type", t.clone()));
        }
        for x in &n.attributes {
            check_path(m, &a.name, Some(t), &x.path)?;
        }
        for x in &n.sub_nodes {
            check_path(m, &a.name, Some(t), &x.path)?;
            if let Some(d) = &x.drop_type
                && (m.type_def(d).is_none() || !x.folder || crate::paths::step(m, t, &x.path).is_err())
            {
                return Err(err("aspect.bad_drop", "dropType needs a folder over one reference end and a known type")
                    .with("aspect", a.name.clone())
                    .with("folder", x.label.clone()));
            }
        }
        for x in &n.tabs {
            if x.label.trim().is_empty() {
                return Err(err("aspect.bad_tab", "a tab name must not be empty").with("aspect", a.name.clone()).with("type", t.clone()));
            }
            tab_columns_distinct(&a.name, &x.label, &x.columns)?;
            check_path(m, &a.name, Some(t), &x.path)?;
            for c in &x.columns {
                check_path(m, &a.name, None, &c.path)?;
            }
        }
        for f in &n.files {
            let src_ok = |p: &str| {
                p == "_content" && m.ancestors(t).iter().any(|x| x.content.is_some())
                    || p.strip_prefix("_texts.")
                        .map(|tt| m.text_type_for(&[t.clone()].into(), tt.trim_matches('`')).is_some())
                        .unwrap_or(false)
            };
            let ok = src_ok(&f.path) && f.fallback.iter().all(|p| src_ok(p));
            if !ok {
                return Err(err("aspect.bad_file", "a file must be _content or _texts.<text type> of the node type")
                    .with("aspect", a.name.clone())
                    .with("type", t.clone())
                    .with("file", f.name.clone()));
            }
        }
    }
    Ok(())
}

/// A pane provider (`pane` in `module.ts`, as typecat checks it): a type of the module itself with
/// exactly one reference to `base:AgentAccount` (or a subtype), and two operations of the module
/// that only a request starts.
fn check_pane(m: &Model, module: &crate::catalog::Module, p: &crate::catalog::PaneDef) -> Result<()> {
    let bad = |id: &str, d: &str| err(id, d).with("module", module.name.clone()).with("type", p.type_name.clone());
    if Model::module_of(&p.type_name) != module.name || m.type_def(&p.type_name).is_none() {
        return Err(bad("pane.bad_type", "a pane provider names a type of its own module"));
    }
    if pane_refs(m, &p.type_name).len() != 1 {
        return Err(bad("pane.agent_ref", "the type of a pane provider has exactly one reference to base:AgentAccount or a subtype"));
    }
    for op in [&p.show, &p.keys] {
        match module.operations.iter().find(|o| &o.name == op) {
            None => {
                return Err(
                    bad("pane.unknown_operation", "show and keys of a pane provider name operations of its module").with("op", op.clone())
                );
            }
            Some(o) if !o.direct() => {
                return Err(bad("pane.not_direct", "the operations behind a pane are directOnly (or humanOnly)").with("op", op.clone()));
            }
            Some(o) if o.secret_result => {
                return Err(
                    bad("operation.secret_result", "the operations behind a pane are not marked secretResult").with("op", op.clone())
                );
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The references from objects of type `t` (or a supertype) to an agent account.
pub fn pane_refs<'a>(m: &'a Model, t: &str) -> Vec<&'a crate::catalog::RefDef> {
    m.catalog
        .references
        .iter()
        .filter(|r| {
            m.is_a(t, &r.holder.type_name)
                && r.holder.type_name != ANY
                && m.is_a(&r.target.type_name, "base:AgentAccount")
                && r.target.type_name != ANY
        })
        .collect()
}

/// Room kinds (`roomKinds`): names of their own, seats whose profiles are the module's own,
/// carry no fixed room and are no `data` profiles (also those they include), a `fill` of
/// [`crate::catalog::SEAT_FILL`], operations of the module, a served type with a reference to
/// the room, and folder operations only for coincident kinds.
fn check_room_kinds(m: &Model) -> Result<()> {
    for module in &m.catalog.modules {
        let has_op = |op: &str| module.operations.iter().any(|o| o.name == op || format!("{}:{}", module.name, o.name) == op);
        let mut names = BTreeSet::new();
        for k in &module.room_kinds {
            let full = format!("{}:{}", module.name, k.name);
            let bad = |d: &str| err("roomKinds.bad_definition", d).with("module", module.name.clone()).with("kind", full.clone());
            if k.name.is_empty() || k.name.contains([':', '/']) || !names.insert(k.name.clone()) {
                return Err(bad("each room kind has a name of its own, without : or /"));
            }
            if let Some(sv) = &k.serves {
                let Some(r) = m.ref_at(&sv.type_name, &sv.via) else {
                    return Err(bad("serves.via names a reference of the served type")
                        .with("type", sv.type_name.clone())
                        .with("via", sv.via.clone()));
                };
                if r.holder.max != Some(1)
                    || !(r.target.type_name == crate::catalog::ROOM || m.is_a(&r.target.type_name, crate::catalog::ROOM))
                {
                    return Err(bad("serves.via names a reference to one base:Room").with("via", sv.via.clone()));
                }
            }
            if let Some(crate::catalog::KindFolder::Types { types }) = &k.folder
                && let Some(t) = types.iter().find(|t| m.type_def(t).is_none())
            {
                return Err(bad("folder.types names known types").with("type", t.clone()));
            }
            if !k.folder_operations.is_empty() && !k.is_folder() {
                return Err(bad("folderOperations belong to a room kind with folder"));
            }
            for (key, o) in &k.folder_operations {
                if !crate::catalog::FOLDER_OPERATION_KEYS.contains(&key.as_str()) {
                    return Err(bad("folderOperations takes file, unfile, mkdir, rmdir, rename and upload").with("key", key.clone()));
                }
                if !has_op(&o.op) {
                    return Err(bad("a folder operation names an operation of the module").with("op", o.op.clone()));
                }
            }
            let mut seats = BTreeSet::new();
            for st in &k.seats {
                if st.name.is_empty() || st.name.contains([':', '/']) || !seats.insert(st.name.clone()) {
                    return Err(bad("each seat has a name of its own, without : or /").with("seat", st.name.clone()));
                }
                if !crate::catalog::SEAT_FILL.contains(&st.fill.as_str()) {
                    return Err(bad("fill is operation or grant").with("seat", st.name.clone()));
                }
                if let Some(op) = &st.operation
                    && !has_op(op)
                {
                    return Err(bad("a seat's operation is an operation of the module")
                        .with("seat", st.name.clone())
                        .with("op", op.clone()));
                }
                if st.profiles.is_empty() {
                    return Err(bad("a seat names at least one profile").with("seat", st.name.clone()));
                }
                for p in &st.profiles {
                    check_seat_profile(m, &module.name, &full, &st.name, p, &mut BTreeSet::new())?;
                }
            }
        }
    }
    Ok(())
}

/// A profile of a seat (and what it includes): the module's own (`seat.foreign_profile`), without
/// a fixed room and no `data` profile (`seat.profile_fixed_room`).
fn check_seat_profile(m: &Model, module: &str, kind: &str, seat: &str, p: &str, seen: &mut BTreeSet<String>) -> Result<()> {
    if !seen.insert(p.to_string()) {
        return Ok(());
    }
    let q = if p.contains(':') { p.to_string() } else { format!("{module}:{p}") };
    let def = m.catalog.modules.iter().find(|x| x.name == module).and_then(|x| x.profiles.iter().find(|r| r.name == q));
    let Some(def) = def else {
        return Err(err("seat.foreign_profile", "a seat names a profile of its own module only")
            .with("module", module)
            .with("kind", kind)
            .with("seat", seat)
            .with("profile", p));
    };
    if def.assign() == "data" || def.rights.iter().any(|r| !r.room.is_empty()) {
        return Err(err("seat.profile_fixed_room", "a profile of a seat names no fixed room and is no data profile")
            .with("module", module)
            .with("kind", kind)
            .with("seat", seat)
            .with("profile", q.clone()));
    }
    for i in &def.includes {
        check_seat_profile(m, module, kind, seat, i, seen)?;
    }
    Ok(())
}

/// `@seat(kind, seats)` on a reference: a kind and seats that exist, held by the type the kind
/// serves, pointing to carriers (to accounts only where every seat is `single`); a single
/// reference only for one `single` seat.
fn check_seat_ref(m: &Model, r: &crate::catalog::RefDef, src: &crate::catalog::SeatSource) -> Result<()> {
    let bad = |d: &str| err("seat.bad_derived", d).with("reference", r.name.clone()).with("kind", src.kind.clone());
    let Some((km, k)) = m.room_kind(&src.kind) else { return Err(bad("@seat names a room kind that exists")) };
    if km.name != Model::module_of(&r.name) {
        return Err(bad("@seat names a room kind of the reference's own module"));
    }
    let Some(sv) = &k.serves else { return Err(bad("the room kind of @seat names the type it serves")) };
    if r.holder.type_name != sv.type_name && !m.is_a(&r.holder.type_name, &sv.type_name) {
        return Err(bad("@seat belongs to the type the room kind serves").with("type", sv.type_name.clone()));
    }
    let mut all_single = !src.seats.is_empty();
    for n in &src.seats {
        let Some(st) = k.seat(n) else { return Err(bad("@seat names seats of the room kind").with("seat", n.clone())) };
        all_single &= st.single;
    }
    if src.seats.is_empty() {
        return Err(bad("@seat names at least one seat"));
    }
    let t = r.target.type_name.as_str();
    let carriers = t == "base:Carrier" || (all_single && (t == "base:Account" || t == "base:PersonAccount"));
    if !carriers {
        return Err(bad("@seat points to base:Carrier (to base:Account only for single seats)").with("target", t));
    }
    if r.holder.max == Some(1) && !(all_single && src.seats.len() == 1) {
        return Err(bad("a single reference derives from one single seat; else it is a list"));
    }
    if r.part_of || r.holder.min > 0 {
        return Err(bad("@seat on an optional reference that is no part"));
    }
    Ok(())
}

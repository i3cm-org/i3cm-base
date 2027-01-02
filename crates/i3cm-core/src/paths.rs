//! Reference paths for rights conditions (rights paths) and view filters.
//!
//! A step goes from an object over one named reference end to the object at the other end.
//! Names are resolved statically against the catalog; the result is a chain of steps that
//! the store translates into joins over the reference tables.

use crate::catalog::{ANY, CLONED_FROM, FOLDER_PARENT, Model, ROOM_PARENT};
use crate::error::{BaseError, Result};
use crate::fhirpath::{self, Expr};
use std::collections::BTreeSet;

/// Most steps a rights path may take.
pub const MAX_RIGHTS_STEPS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Name of the reference (catalog `RefDef::name`).
    pub reference: String,
    /// The current object is the holder of the reference (the next one is its target).
    pub from_holder: bool,
    /// Type at the other end.
    pub to: String,
}

fn bad(code: &str, msg: &str, src: &str) -> BaseError {
    BaseError::invalid(code, msg.to_string()).with("expr", src)
}

fn first_bad(filter: &str, msg: &str) -> BaseError {
    BaseError::invalid("filter.bad_first", msg.to_string()).with("filter", filter)
}

/// The step to the room an object lies in directly (`_room`): no reference of the catalog but
/// the room assignment (`object_state.room_id`), reaching the `base:Room` object. Only in rights
/// paths and filters; there is no search up the room tree (`_room.parent` names the parent).
pub const ROOM_STEP: &str = "_room";

impl Step {
    /// The step to the object's room (`_room`), not over a reference table.
    pub fn is_room(&self) -> bool {
        self.reference == ROOM_STEP
    }
}

/// A step of a rights path or filter: `_room`, or a reference end as in [`step`].
pub fn path_step(m: &Model, cur: &str, name: &str) -> Result<Step> {
    path_step_for(m, cur, name, None)
}

/// [`path_step`] as written in module `prefer` (see [`step_for`]).
pub fn path_step_for(m: &Model, cur: &str, name: &str, prefer: Option<&str>) -> Result<Step> {
    if name == ROOM_STEP {
        return Ok(Step { reference: ROOM_STEP.to_string(), from_holder: true, to: "base:Room".to_string() });
    }
    step_for(m, cur, name, prefer)
}

/// Resolve the reference end `name` seen from an object of type `cur`.
pub fn step(m: &Model, cur: &str, name: &str) -> Result<Step> {
    step_for(m, cur, name, None)
}

/// Resolve the reference end `name` seen from an object of type `cur`, as written in module
/// `prefer` (a filter of its catalog, its code): when several types `cur` can share an object
/// with have an end of this name, the module's own win, then the base's
/// ([`Model::prefer_module`]); only if several are left, `path.ambiguous`.
pub fn step_for(m: &Model, cur: &str, name: &str, prefer: Option<&str>) -> Result<Step> {
    let mut all = vec![];
    for r in &m.catalog.references {
        if r.holder.end == name {
            all.push((Step { reference: r.name.clone(), from_holder: true, to: r.target.type_name.clone() }, r.holder.type_name.clone()));
        }
        if r.target.end == name {
            all.push((Step { reference: r.name.clone(), from_holder: false, to: r.holder.type_name.clone() }, r.target.type_name.clone()));
        }
    }
    let mut pick: Vec<&(Step, String)> = all.iter().filter(|(_, at)| can_share(m, cur, at)).collect();
    // an end of a module named like an end of `base:clonedFrom` (packages built before the names
    // were reserved) hides the kernel's end at its type and its subtypes; at other types (one
    // that only shares objects with it as well) the name stays the kernel's
    if pick.len() > 1 && pick.iter().any(|(s, _)| s.reference == CLONED_FROM) {
        let at_cur = |at: &str| cur == ANY || m.is_a(cur, at);
        if pick.iter().any(|(s, at)| s.reference != CLONED_FROM && at_cur(at)) {
            pick.retain(|(s, _)| s.reference != CLONED_FROM);
        } else {
            pick.retain(|(s, _)| s.reference == CLONED_FROM);
        }
    }
    // a room that is a folder too: `parent` and `children` are the room's ends
    if pick.len() > 1 && pick.iter().any(|(s, _)| s.reference == ROOM_PARENT) {
        pick.retain(|(s, _)| s.reference != FOLDER_PARENT);
    }
    if pick.len() > 1
        && let Some(ns) = prefer
    {
        pick = m.prefer_module(ns, pick, |(s, at)| (at.as_str(), Some(s.reference.as_str())));
    }
    match pick.len() {
        1 => Ok(pick[0].0.clone()),
        0 => Err(BaseError::invalid("path.unknown_step", "no reference end with this name").with("type", cur).with("name", name)),
        _ => Err(BaseError::invalid("path.ambiguous", "several reference ends with this name").with("type", cur).with("name", name)),
    }
}

/// Can one object carry both types? Yes if one is a subtype of the other, or one requires,
/// brings or imprints on the other (or on one of its supertypes). Names are only resolved
/// against such types, never against unrelated ones.
pub(crate) fn can_share(m: &Model, a: &str, b: &str) -> bool {
    if a == ANY || b == ANY || m.is_a(a, b) || m.is_a(b, a) {
        return true;
    }
    let links = |x: &str, y: &str| {
        m.ancestors(x).iter().any(|d| d.requires.types.iter().chain(&d.brings).chain(&d.imprints_on).any(|t| m.is_a(y, t) || m.is_a(t, y)))
    };
    links(a, b) || links(b, a)
}

/// `a.b.c` as names, or `None` if the expression is anything else.
pub fn chain(e: &Expr) -> Option<Vec<String>> {
    match e {
        Expr::Member(None, n) if !n.starts_with('%') => Some(vec![n.clone()]),
        Expr::Member(Some(t), n) if !n.starts_with('%') => {
            let mut v = chain(t)?;
            v.push(n.clone());
            Some(v)
        }
        _ => None,
    }
}

pub fn is_me(e: &Expr) -> bool {
    matches!(e, Expr::Member(None, n) if n == "%me")
}

/// A checked rights path: objects of `type_name` for which following `steps` reaches `me`
/// (the account or one of its groups).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RightsPath {
    pub type_name: String,
    pub steps: Vec<Step>,
}

/// Parse and check a rights-path condition for objects of type `t`: `<path> = %me`, 1 to 3
/// steps over any references. The references a path uses become rights-relevant (see
/// `Model::is_rights_relevant`).
pub fn rights_path(m: &Model, t: &str, src: &str) -> Result<RightsPath> {
    rights_path_in(m, t, src, None)
}

/// [`rights_path`] as written in module `prefer`: an end several types name is the module's own,
/// else the base's (see [`step_for`]).
pub fn rights_path_in(m: &Model, t: &str, src: &str, prefer: Option<&str>) -> Result<RightsPath> {
    let e = fhirpath::parse(src)?;
    let path = match &e {
        Expr::Bin("=", a, b) if is_me(b) => chain(a),
        Expr::Bin("=", a, b) if is_me(a) => chain(b),
        _ => None,
    }
    .ok_or_else(|| bad("path.rights_form", "a rights path has the form `<reference path> = %me`", src))?;
    if path.len() > MAX_RIGHTS_STEPS {
        return Err(bad("path.too_long", "a rights path takes at most 3 steps", src).with("steps", path.len().to_string()));
    }
    if path.last().is_some_and(|n| n == ROOM_STEP) {
        return Err(bad("path.bad_room_step", "`_room` leads to a room, which is never %me", src)
            .hint("continue from the room to the people, e.g. `_room.roomProject.projectMembers = %me`"));
    }
    let mut cur = t.to_string();
    let mut steps = vec![];
    for n in &path {
        let s = path_step_for(m, &cur, n, prefer).map_err(|e| e.with("expr", src))?;
        cur = s.to.clone();
        steps.push(s);
    }
    Ok(RightsPath { type_name: t.to_string(), steps })
}

/// A literal compared with a point in time (`now()`, `today()`, a shifted date): a date
/// (`2026-01-31`, midnight UTC) or a date-time with offset (RFC 3339), as UTC in RFC 3339 form;
/// the result never depends on the time zone of the database server.
pub fn point_in_time(v: &serde_json::Value) -> Option<String> {
    let s = v.as_str()?;
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&chrono::Utc).to_rfc3339());
    }
    let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    Some(d.and_hms_opt(0, 0, 0)?.and_utc().to_rfc3339())
}

/* ------------------------------------------------------------- filter language */

/// Most terms (comparisons, tests) a filter may have, named filters expanded.
pub const MAX_FILTER_TERMS: usize = 32;
/// Most reference joins all paths of a filter may need together.
pub const MAX_FILTER_JOINS: usize = 6;
/// Most levels of named filters referring to named filters.
const MAX_FILTER_DEPTH: usize = 4;
/// Largest `n` of a named filter's `first`.
pub const MAX_FIRST_N: u32 = 1000;
/// Most keys in `per` and in `order` of a named filter's `first`, each.
pub const MAX_FIRST_KEYS: usize = 3;

/// An attribute reached from the entry object: over `steps` (empty: the entry object itself)
/// to an object carrying `owner`, which defines attribute `name`. `optional` marks an attached
/// type (`@requires` on the entry type): the value is absent when it is not attached.
#[derive(Debug, Clone, PartialEq)]
pub struct AttrRef {
    pub steps: Vec<Step>,
    pub owner: String,
    pub name: String,
}

/// Operand of a comparison.
#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Attr(AttrRef),
    /// Field of the object's content: `mediaType`, `size` or `sha256`.
    Content(&'static str),
    Lit(serde_json::Value),
    /// Creation time of the object (`_createdAt`).
    CreatedAt,
    Now,
    Today,
    /// A date/time operand shifted by a quantity: `today() + 7 days` (op `+` or `-`, amount, unit).
    Shifted(Box<Operand>, &'static str, f64, String),
    /// Number of values of a list attribute (`recipients.count()`); an absent list counts 0.
    Count(AttrRef),
}

impl Operand {
    /// The attribute this operand reads, also through a shift (`due + 7 days`).
    pub fn attr_ref(&self) -> Option<&AttrRef> {
        match self {
            Operand::Attr(a) | Operand::Count(a) => Some(a),
            Operand::Shifted(b, ..) => b.attr_ref(),
            _ => None,
        }
    }
    /// The attribute this operand reads over a path of references, if any.
    pub fn path_attr(&self) -> Option<&AttrRef> {
        self.attr_ref().filter(|a| !a.steps.is_empty())
    }
}

/// What `%me` is compared with besides a reference path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeField {
    /// `_id = %me`
    Id,
    /// `_createdBy = %me`
    CreatedBy,
}

/// A key of a window (`first` of a named filter), read on the objects of the window's type.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowKey {
    /// An attribute of the object (own, inherited, host or attached type; not a list).
    Attr(AttrRef),
    /// The object at a reference end that reaches at most one.
    End(Step),
    /// The room the object was placed in itself first (`_room`; placements through a whole do
    /// not count).
    Room,
    /// Creation time (`_createdAt`).
    CreatedAt,
}

/// The first `n` objects per group of a named filter (`first`): ranked by `order` (then by id)
/// within each group of equal `per` keys, among all objects of `type_name` matching `base`,
/// whatever the caller may read.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// Qualified name of the named filter.
    pub name: String,
    pub type_name: String,
    pub base: Filter,
    pub n: u32,
    pub per: Vec<WindowKey>,
    /// Keys with `true` for descending.
    pub order: Vec<(WindowKey, bool)>,
}

impl Window {
    fn end_steps(&self) -> impl Iterator<Item = &Step> {
        self.per.iter().chain(self.order.iter().map(|(k, _)| k)).filter_map(|k| match k {
            WindowKey::End(s) => Some(s),
            _ => None,
        })
    }
}

/// A condition in the filter language (rights `when`, aspect `where`, named filters, queries);
/// only what translates into SQL.
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    Cmp(Operand, &'static str, Operand),
    /// Membership in a list of literals; counts as one term.
    In(Operand, Vec<serde_json::Value>),
    /// A text attribute starts with the text, ignoring case (`name.startsWith('ab')`).
    Prefix(Operand, String),
    /// The path over reference ends reaches `me` (the account or one of its groups).
    RefMe(Vec<Step>),
    /// The object itself is `me` (`_id = %me`: the caller's account or one of its groups), or
    /// was created by the caller (`_createdBy = %me`).
    Me(MeField),
    /// The object reached over the path was created by the caller (`entry._createdBy = %me`).
    CreatedByOver(Vec<Step>),
    /// Attribute is set (`exists()`) or not (`empty()`); over a path: some object has it set.
    AttrExists(AttrRef, bool),
    /// The path over reference ends reaches some object (`exists()`) or none (`empty()`).
    RefExists(Vec<Step>, bool),
    /// The object has a text of this (qualified) text type.
    Text(String, bool),
    /// The object has content.
    HasContent(bool),
    /// The object is frozen (`_frozen = true`) or not (`_frozen = false`).
    Frozen(bool),
    /// The object is hidden, itself or through its whole (`_hidden = true`), or not; only for
    /// free queries of a caller who holds `hide`.
    Hidden(bool),
    /// No type of the object or of a part of it (at any depth) is marked `@noFreeze`
    /// (`_freezable = true`), or one is (`_freezable = false`); only in catalog filters.
    Freezable(bool),
    /// The object is among the first `n` of its group in a named filter with `first`.
    First(Box<Window>),
    /// The caller may write the (qualified) type at the object (`_writable('ns:Type')`): where
    /// it is attached, `write` on it; where not, the right to attach it. Not frozen, and not
    /// write-protected for the caller, as writing itself checks.
    Writable(String),
    And(Box<Filter>, Box<Filter>),
    Or(Box<Filter>, Box<Filter>),
    Not(Box<Filter>),
}

impl Filter {
    /// Number of terms (leaves).
    pub fn terms(&self) -> usize {
        match self {
            Filter::And(a, b) | Filter::Or(a, b) => a.terms() + b.terms(),
            Filter::Not(a) => a.terms(),
            Filter::First(w) => 1 + w.base.terms(),
            _ => 1,
        }
    }
    /// Number of reference joins over all paths.
    pub fn joins(&self) -> usize {
        let op = |o: &Operand| o.attr_ref().map_or(0, |a| a.steps.len());
        match self {
            Filter::And(a, b) | Filter::Or(a, b) => a.joins() + b.joins(),
            Filter::Not(a) => a.joins(),
            Filter::Cmp(a, _, b) => op(a) + op(b),
            Filter::In(a, _) | Filter::Prefix(a, _) => op(a),
            Filter::RefMe(s) | Filter::RefExists(s, _) | Filter::CreatedByOver(s) => s.len(),
            Filter::AttrExists(a, _) => a.steps.len(),
            Filter::First(w) => w.base.joins() + w.end_steps().count(),
            _ => 0,
        }
    }
    /// All steps of all paths (rights relevance).
    pub fn steps(&self) -> Vec<&Step> {
        fn op(o: &Operand) -> Vec<&Step> {
            o.attr_ref().map_or(vec![], |a| a.steps.iter().collect())
        }
        match self {
            Filter::And(a, b) | Filter::Or(a, b) => a.steps().into_iter().chain(b.steps()).collect(),
            Filter::Not(a) => a.steps(),
            Filter::Cmp(a, _, b) => op(a).into_iter().chain(op(b)).collect(),
            Filter::In(a, _) | Filter::Prefix(a, _) => op(a),
            Filter::RefMe(s) | Filter::RefExists(s, _) | Filter::CreatedByOver(s) => s.iter().collect(),
            Filter::AttrExists(a, _) => a.steps.iter().collect(),
            Filter::First(w) => w.base.steps().into_iter().chain(w.end_steps()).collect(),
            _ => vec![],
        }
    }
    /// Why the filter cannot be bound to hooks or events, if it cannot: transitions are found
    /// from the written object alone, so a bound filter must not depend on the caller (`%me`),
    /// on time (`now()`, `today()`) or on other objects (paths over references).
    pub fn not_bindable(&self) -> Option<&'static str> {
        fn timed(o: &Operand) -> bool {
            match o {
                Operand::Now | Operand::Today => true,
                Operand::Shifted(b, ..) => timed(b),
                _ => false,
            }
        }
        match self {
            Filter::And(a, b) | Filter::Or(a, b) => a.not_bindable().or_else(|| b.not_bindable()),
            Filter::Not(a) => a.not_bindable(),
            // membership changes when other objects change (one moves up as another leaves)
            Filter::First(_) => Some("first"),
            Filter::RefMe(_) | Filter::Me(_) | Filter::CreatedByOver(_) => Some("%me"),
            Filter::RefExists(..) => Some("path"),
            // depends on the caller's rights
            Filter::Writable(_) => Some("writable"),
            // depends on the parts, other objects
            Filter::Freezable(_) => Some("path"),
            Filter::Cmp(a, _, b) if timed(a) || timed(b) => Some("time"),
            _ if self.joins() > 0 => Some("path"),
            _ => None,
        }
    }

    /// Does the filter ask whether objects are hidden (`_hidden`), which depends on the caller?
    pub fn uses_hidden(&self) -> bool {
        match self {
            Filter::And(a, b) | Filter::Or(a, b) => a.uses_hidden() || b.uses_hidden(),
            Filter::Not(a) => a.uses_hidden(),
            Filter::First(w) => w.base.uses_hidden(),
            Filter::Hidden(_) => true,
            _ => false,
        }
    }

    /// Does the filter ask what the caller may write (`_writable`)?
    pub fn uses_writable(&self) -> bool {
        match self {
            Filter::And(a, b) | Filter::Or(a, b) => a.uses_writable() || b.uses_writable(),
            Filter::Not(a) => a.uses_writable(),
            Filter::First(w) => w.base.uses_writable(),
            Filter::Writable(_) => true,
            _ => false,
        }
    }

    /// Does the filter refer to `me`?
    pub fn uses_me(&self) -> bool {
        match self {
            Filter::And(a, b) | Filter::Or(a, b) => a.uses_me() || b.uses_me(),
            Filter::Not(a) => a.uses_me(),
            Filter::First(w) => w.base.uses_me(),
            Filter::RefMe(_) | Filter::Me(_) | Filter::CreatedByOver(_) => true,
            _ => false,
        }
    }
}

/// `_frozen`: whether the object is frozen.
fn is_frozen(e: &Expr) -> bool {
    matches!(e, Expr::Member(None, n) if n == "_frozen")
}

/// `_freezable`: whether no type of the object or its parts is marked `@noFreeze`.
fn is_freezable(e: &Expr) -> bool {
    matches!(e, Expr::Member(None, n) if n == "_freezable")
}

/// `_hidden`: whether the object is hidden.
fn is_hidden(e: &Expr) -> bool {
    matches!(e, Expr::Member(None, n) if n == "_hidden")
}

/// Where a filter comes from: catalog definitions may use paths freely; a free query over the
/// API may not run paths over objects the caller might not read (only `%me` on one step).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Catalog,
    Query,
}

/// Parse and check a filter of the catalog (aspect `where`, named filter) for entry type `t`;
/// `@name` without namespace refers to the module of `t`.
pub fn view_filter(m: &Model, t: &str, src: &str) -> Result<Filter> {
    filter(m, t, src, Origin::Catalog)
}

/// Parse and check a filter for entry type `t`; `@name` without namespace refers to the module of `t`.
pub fn filter(m: &Model, t: &str, src: &str, origin: Origin) -> Result<Filter> {
    filter_in(m, t, src, origin, Model::module_of(t), &BTreeSet::new())
}

/// Parse and check a filter for entry type `t`, written in module `ns` (where `@name` without
/// namespace refers to); types and named filters of `inactive` modules do not exist for it.
/// A bare attribute or end name that several types at an object declare means the one of `ns`
/// (its own types, then the base's: [`Model::prefer_module`]).
pub fn filter_in(m: &Model, t: &str, src: &str, origin: Origin, ns: &str, inactive: &BTreeSet<String>) -> Result<Filter> {
    filter_for(m, t, src, origin, ns, ns, inactive)
}

/// [`filter_in`] with bare names resolved for module `prefer` instead of `ns` (module code
/// querying a type of another module: its names are the ones of the calling module).
pub fn filter_for(m: &Model, t: &str, src: &str, origin: Origin, ns: &str, prefer: &str, inactive: &BTreeSet<String>) -> Result<Filter> {
    let e = fhirpath::parse(src)?;
    let f = Lower { m, src, origin, ns: ns.to_string(), prefer: prefer.to_string(), inactive, depth: 0 }.lower(t, &e)?;
    if f.terms() > MAX_FILTER_TERMS || f.joins() > MAX_FILTER_JOINS {
        return Err(bad("filter.too_complex", "the filter has too many terms or path joins", src)
            .with("terms", f.terms().to_string())
            .with("joins", f.joins().to_string()));
    }
    Ok(f)
}

/// A rights condition: a pure path to `%me` (evaluated as an uncorrelated subquery from `me`)
/// or any other filter.
#[derive(Debug, Clone, PartialEq)]
pub enum RightsCond {
    Path(RightsPath),
    Filter(Filter),
}

impl RightsCond {
    pub fn steps(&self) -> Vec<&Step> {
        match self {
            RightsCond::Path(p) => p.steps.iter().collect(),
            RightsCond::Filter(f) => f.steps(),
        }
    }
}

/// Parse and check the condition `when` of a right on type `t`.
pub fn rights_cond(m: &Model, t: &str, src: &str) -> Result<RightsCond> {
    rights_cond_in(m, t, src, Model::module_of(t), &BTreeSet::new())
}

/// Parse and check the condition `when` of a right on type `t`, written in module `ns`.
pub fn rights_cond_in(m: &Model, t: &str, src: &str, ns: &str, inactive: &BTreeSet<String>) -> Result<RightsCond> {
    if let Ok(rp) = rights_path_in(m, t, src, Some(ns)) {
        return Ok(RightsCond::Path(rp));
    }
    Ok(RightsCond::Filter(filter_in(m, t, src, Origin::Catalog, ns, inactive)?))
}

/// `src` with every named filter `@name` without namespace qualified as `@ns:name`, so the
/// condition keeps its meaning wherever it is evaluated (e.g. on a subtype of another module).
pub fn qualify_named(src: &str, ns: &str) -> String {
    let cs: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len() + 8);
    let mut i = 0;
    // inside a string or a delimited identifier: its closing character
    let mut quoted: Option<char> = None;
    while i < cs.len() {
        let c = cs[i];
        if let Some(q) = quoted {
            out.push(c);
            if c == '\\' && q == '\'' && i + 1 < cs.len() {
                out.push(cs[i + 1]);
                i += 1;
            } else if c == q {
                quoted = None;
            }
            i += 1;
            continue;
        }
        if c == '\'' || c == '`' {
            quoted = Some(c);
        }
        if c == '@' && cs.get(i + 1).is_some_and(|x| x.is_ascii_alphabetic()) {
            let mut j = i + 1;
            while j < cs.len() && (cs[j].is_ascii_alphanumeric() || cs[j] == '_' || cs[j] == '-' || cs[j] == ':') {
                j += 1;
            }
            let name: String = cs[i + 1..j].iter().collect();
            out.push('@');
            if !name.contains(':') {
                out.push_str(ns);
                out.push(':');
            }
            out.push_str(&name);
            i = j;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

struct Lower<'a> {
    m: &'a Model,
    src: &'a str,
    origin: Origin,
    /// Module whose named filters `@name` refers to without namespace.
    ns: String,
    /// Module whose types win a bare name that several types at an object declare.
    prefer: String,
    /// Modules not active in the tenant: their types and named filters do not exist here.
    inactive: &'a BTreeSet<String>,
    depth: usize,
}

const CONTENT_FIELDS: &[&str] = &["mediaType", "size", "sha256"];

impl Lower<'_> {
    fn bad(&self, code: &str, msg: &str) -> BaseError {
        bad(code, msg, self.src)
    }

    /// Walk reference ends from `t`; returns the steps and the type reached.
    fn walk(&self, t: &str, names: &[String]) -> Result<(Vec<Step>, String)> {
        if names.len() > MAX_RIGHTS_STEPS {
            return Err(self.bad("path.too_long", "a path takes at most 3 steps").with("steps", names.len().to_string()));
        }
        let mut cur = t.to_string();
        let mut steps = vec![];
        for n in names {
            let s = path_step_for(self.m, &cur, n, Some(&self.prefer)).map_err(|e| e.with("expr", self.src))?;
            cur = s.to.clone();
            steps.push(s);
        }
        if self.origin == Origin::Query && !steps.is_empty() {
            return Err(self.bad("query.path_not_allowed", "a query may not follow references; use a named filter of a module"));
        }
        Ok((steps, cur))
    }

    /// Attribute `name` readable at type `t`: its own, inherited, guaranteed host, or of an
    /// attachable type (absent when not attached).
    fn attr_owner(&self, t: &str, name: &str) -> Result<Option<String>> {
        // lists too: `list = v` tests membership, `list.count()` and `list.empty()` its size
        let scalar = |d: &crate::catalog::TypeDef| {
            d.attributes.iter().any(|a| a.name == name && crate::values::Col::of(&a.vt) != crate::values::Col::Json)
        };
        if let Some(d) = self.m.path_types(t).into_iter().find(|d| scalar(d)) {
            return Ok(Some(d.name.clone()));
        }
        let att: Vec<_> = self.attachable(t).into_iter().filter(|d| scalar(d)).collect();
        // several: the filter's module means its own (a type of another module loaded later
        // must not change the filter or stop the module from loading), then the base's
        let att = self.m.prefer_module(&self.prefer, att, |d| (d.name.as_str(), None));
        match att.len() {
            0 => Ok(None),
            1 => Ok(Some(att[0].name.clone())),
            _ => Err(self.bad("path.ambiguous", "several attachable types have this attribute").with("name", name)),
        }
    }

    /// Attachable types of `t` from active modules.
    fn attachable(&self, t: &str) -> Vec<&crate::catalog::TypeDef> {
        self.m.attachable_types(t).into_iter().filter(|d| !self.inactive.contains(Model::module_of(&d.name))).collect()
    }

    /// Is the attribute a list?
    fn is_list(&self, a: &AttrRef) -> bool {
        self.m.type_def(&a.owner).and_then(|d| d.attributes.iter().find(|x| x.name == a.name)).is_some_and(|x| x.list)
    }

    /// Column kind of an attribute operand.
    fn col_of(&self, a: &AttrRef) -> Option<crate::values::Col> {
        self.m.type_def(&a.owner)?.attributes.iter().find(|x| x.name == a.name).map(|x| crate::values::Col::of(&x.vt))
    }

    /// Kind of value an operand yields (`None` for literals, which take the other side's kind).
    fn kind(&self, o: &Operand) -> Option<crate::values::Col> {
        use crate::values::Col;
        match o {
            Operand::Attr(a) => self.col_of(a),
            Operand::Content("size") => Some(Col::Int),
            Operand::Content(_) => Some(Col::Text),
            Operand::Now | Operand::CreatedAt => Some(Col::Ts),
            Operand::Today => Some(Col::Date),
            Operand::Count(_) => Some(Col::Int),
            Operand::Shifted(b, ..) => match self.kind(b) {
                Some(Col::Date) | Some(Col::Ts) => Some(Col::Ts),
                k => k,
            },
            Operand::Lit(_) => None,
        }
    }

    /// Can a literal stand for a value of `o`? Checked like a value written to the attribute.
    fn lit_fits(&self, o: &Operand, v: &serde_json::Value) -> Result<()> {
        let fits = match o.attr_ref() {
            _ if matches!(o, Operand::Count(_)) => v.is_i64(),
            Some(a) if !matches!(o, Operand::Shifted(..)) => {
                let ad = self.m.type_def(&a.owner).and_then(|d| d.attributes.iter().find(|x| x.name == a.name)).cloned();
                match ad {
                    Some(mut ad) => {
                        ad.required = false;
                        // a list is compared with one of its values
                        ad.list = false;
                        crate::values::to_val(&ad, v).is_ok()
                    }
                    None => false,
                }
            }
            Some(_) => point_in_time(v).is_some(),
            None => match o {
                Operand::Content("size") => v.is_i64(),
                Operand::Content(_) => v.is_string(),
                Operand::Now | Operand::Today | Operand::CreatedAt => point_in_time(v).is_some(),
                _ => false,
            },
        };
        if fits {
            Ok(())
        } else {
            Err(self.bad("path.bad_filter", "the literal does not fit the value it is compared with").with("value", v.to_string()))
        }
    }

    /// An attribute operand from a member chain `a.b.c`.
    fn attr(&self, t: &str, names: &[String]) -> Result<Option<AttrRef>> {
        let (last, path) = names.split_last().expect("non-empty chain");
        let (steps, at) = self.walk(t, path)?;
        Ok(self.attr_owner(&at, last)?.map(|owner| AttrRef { steps, owner, name: last.clone() }))
    }

    fn operand(&self, t: &str, e: &Expr) -> Result<Operand> {
        match e {
            Expr::Lit(v) => Ok(Operand::Lit(v.clone())),
            Expr::Call(None, f, a) if f == "now" && a.is_empty() => Ok(Operand::Now),
            Expr::Call(None, f, a) if f == "today" && a.is_empty() => Ok(Operand::Today),
            Expr::Call(Some(x), f, a) if f == "count" && a.is_empty() => {
                let names = chain(x).ok_or_else(|| self.bad("path.bad_filter", "count() applies to a list attribute"))?;
                match self.attr(t, &names)? {
                    Some(r) if self.is_list(&r) => Ok(Operand::Count(r)),
                    _ => Err(self
                        .bad("path.bad_filter", "count() applies to a list attribute")
                        .with("name", names.last().cloned().unwrap_or_default())),
                }
            }
            Expr::Bin(op @ ("+" | "-"), a, b) => match b.as_ref() {
                Expr::Lit(q) if q.get("quantity").is_some() => {
                    let base = self.operand(t, a)?;
                    let date_attr = matches!(&base, Operand::Attr(x) if !self.is_list(x) && matches!(self.col_of(x), Some(crate::values::Col::Date | crate::values::Col::Ts)));
                    if !(date_attr || matches!(base, Operand::Now | Operand::Today | Operand::CreatedAt)) {
                        return Err(self.bad(
                            "path.bad_filter",
                            "a quantity is added to now(), today() or a date attribute that is not a list (once)",
                        ));
                    }
                    let n = q["quantity"].as_f64().unwrap_or(0.0);
                    Ok(Operand::Shifted(Box::new(base), op, n, q["unit"].as_str().unwrap_or("day").to_string()))
                }
                _ => Err(self.bad("path.bad_filter", "only a quantity such as `7 days` can be added or subtracted")),
            },
            _ => {
                let names = chain(e)
                    .ok_or_else(|| self.bad("path.bad_filter", "a filter compares attributes with literals, now(), today() or %me"))?;
                if names.len() == 1 && names[0] == "_createdAt" {
                    return Ok(Operand::CreatedAt);
                }
                if names.len() == 1 && (names[0] == "_createdBy" || names[0] == "_id") {
                    return Err(self.bad("path.bad_filter", "`_id` and `_createdBy` are compared with `= %me`"));
                }
                if names[0] == "_content" {
                    return match names.get(1).map(String::as_str) {
                        Some(f) if names.len() == 2 && CONTENT_FIELDS.contains(&f) => {
                            Ok(Operand::Content(CONTENT_FIELDS.iter().find(|x| **x == f).unwrap()))
                        }
                        _ => Err(self.bad("path.bad_filter", "content fields are mediaType, size and sha256")),
                    };
                }
                self.attr(t, &names)?.map(Operand::Attr).ok_or_else(|| {
                    self.bad("path.unknown_attribute", "no attribute with this name")
                        .with("type", t)
                        .with("name", names.last().unwrap().clone())
                })
            }
        }
    }

    fn named(&self, t: &str, name: &str) -> Result<Filter> {
        let n = name.trim_start_matches('@');
        let def = self
            .m
            .named_filter(n, &self.ns)
            .filter(|d| !self.inactive.contains(Model::module_of(&d.name)))
            .ok_or_else(|| self.bad("filter.unknown", "no named filter with this name").with("filter", n))?;
        if !self.m.is_a(t, &def.type_name) {
            return Err(self
                .bad("filter.wrong_type", "the named filter is defined on another type")
                .with("filter", def.name.clone())
                .with("type", t));
        }
        if self.depth >= MAX_FILTER_DEPTH {
            return Err(self.bad("filter.too_deep", "named filters refer to each other too deeply"));
        }
        let e = fhirpath::parse(&def.filter)?;
        // inside a free query the same restriction holds for the named filter: no paths over
        // objects the caller might not read (the result could reveal them)
        let inner = Lower {
            m: self.m,
            src: &def.filter,
            origin: self.origin,
            ns: Model::module_of(&def.name).to_string(),
            prefer: Model::module_of(&def.name).to_string(),
            inactive: self.inactive,
            depth: self.depth + 1,
        };
        let Some(first) = &def.first else {
            return inner.lower(t, &e);
        };
        // the window is formed on the filter's own type, the same for every entry type below it
        let base = inner.lower(&def.type_name, &e)?;
        if base.uses_me() {
            return Err(first_bad(
                &def.name,
                "the `where` of a filter with `first` may not use %me: the window is the same for every caller",
            )
            .hint("move the condition on %me into the query that uses the filter"));
        }
        if base.uses_hidden() {
            return Err(first_bad(
                &def.name,
                "the `where` of a filter with `first` may not use `_hidden`: the window is the same for every caller",
            ));
        }
        if base.uses_writable() {
            return Err(first_bad(
                &def.name,
                "the `where` of a filter with `first` may not use `_writable`: the window is the same for every caller",
            ));
        }
        if first.n == 0 || first.n > MAX_FIRST_N {
            return Err(first_bad(&def.name, "`first.n` is a whole number from 1 to 1000").with("n", first.n.to_string()));
        }
        if first.per.len() > MAX_FIRST_KEYS || first.order.len() > MAX_FIRST_KEYS {
            return Err(first_bad(&def.name, "`first.per` and `first.order` take at most 3 keys each"));
        }
        let mut per = vec![];
        for k in &first.per {
            per.push(inner.window_key(&def.name, &def.type_name, k, false)?.0);
        }
        let mut order = vec![];
        for k in &first.order {
            order.push(inner.window_key(&def.name, &def.type_name, k, true)?);
        }
        Ok(Filter::First(Box::new(Window { name: def.name.clone(), type_name: def.type_name.clone(), base, n: first.n, per, order })))
    }

    /// A key of `first` on type `t`: a name, in `order` optionally followed by `asc` or `desc`.
    fn window_key(&self, filter: &str, t: &str, src: &str, ordered: bool) -> Result<(WindowKey, bool)> {
        let bad = |msg: &str| first_bad(filter, msg).with("key", src);
        let mut words = src.split_whitespace();
        let name = words.next().unwrap_or_default();
        let desc = match (words.next(), words.next()) {
            (None, _) => false,
            (Some("asc"), None) if ordered => false,
            (Some("desc"), None) if ordered => true,
            _ if ordered => return Err(bad("an order key is a name, optionally followed by `asc` or `desc`")),
            _ => return Err(bad("a group key is a name alone")),
        };
        let key = match name {
            // a room id has no meaningful order
            ROOM_STEP if ordered => return Err(bad("an order key is an attribute or `_createdAt`, not `_room`")),
            ROOM_STEP => WindowKey::Room,
            "_createdAt" => WindowKey::CreatedAt,
            _ if name.starts_with('_') || name.contains('.') || name.is_empty() => {
                return Err(bad("a key is an attribute, a reference end, `_room` or `_createdAt`"));
            }
            _ => match self.attr_owner(t, name)? {
                Some(owner) => {
                    let a = AttrRef { steps: vec![], owner, name: name.to_string() };
                    if self.is_list(&a) {
                        return Err(bad("a key may not be a list attribute"));
                    }
                    WindowKey::Attr(a)
                }
                None => {
                    let s =
                        step_for(self.m, t, name, Some(&self.prefer)).map_err(|_| bad("no attribute or reference end with this name"))?;
                    // ids have no meaningful order
                    if ordered {
                        return Err(bad("an order key is an attribute or `_createdAt`, not a reference end"));
                    }
                    let def = self.m.ref_def(&s.reference).expect("resolved reference");
                    let end = if s.from_holder { &def.holder } else { &def.target };
                    if end.max.is_none_or(|m| m > 1) {
                        return Err(bad("a reference end as key must reach at most one object"));
                    }
                    WindowKey::End(s)
                }
            },
        };
        Ok((key, desc))
    }

    fn lower(&self, t: &str, e: &Expr) -> Result<Filter> {
        match e {
            Expr::Member(None, n) if n.starts_with('@') => self.named(t, n),
            Expr::Bin("and", a, b) => Ok(Filter::And(Box::new(self.lower(t, a)?), Box::new(self.lower(t, b)?))),
            Expr::Bin("or", a, b) => Ok(Filter::Or(Box::new(self.lower(t, a)?), Box::new(self.lower(t, b)?))),
            Expr::Call(Some(x), f, a) if f == "not" && a.is_empty() => Ok(Filter::Not(Box::new(self.lower(t, x)?))),
            Expr::Call(None, f, a) if f == "not" && a.len() == 1 => Ok(Filter::Not(Box::new(self.lower(t, &a[0])?))),
            Expr::Call(None, f, a) if f == "_writable" => {
                let [Expr::Lit(serde_json::Value::String(name))] = a.as_slice() else {
                    return Err(self.bad("path.bad_filter", "_writable() takes one type name as a text literal"));
                };
                Ok(Filter::Writable(self.writable_type(t, name)?))
            }
            Expr::Call(Some(x), f, a) if f == "startsWith" => {
                let [Expr::Lit(serde_json::Value::String(p))] = a.as_slice() else {
                    return Err(self.bad("path.bad_filter", "startsWith() takes one text literal"));
                };
                let o = self.operand(t, x)?;
                let text = matches!(&o, Operand::Attr(r) if !self.is_list(r) && self.col_of(r) == Some(crate::values::Col::Text));
                if !text {
                    return Err(self.bad("path.bad_filter", "startsWith() applies to a text attribute that is not a list"));
                }
                Ok(Filter::Prefix(o, p.clone()))
            }
            Expr::Call(Some(x), f, a) if (f == "exists" || f == "empty") && a.is_empty() => {
                let yes = f == "exists";
                let names = chain(x).ok_or_else(|| {
                    self.bad("path.bad_filter", "exists() and empty() apply to an attribute, a reference end, a text or the content")
                })?;
                if names.len() == 1 && names[0] == "_content" {
                    return Ok(Filter::HasContent(yes));
                }
                if names.len() == 2 && names[0] == "_texts" {
                    let tt = self.text_type(t, &names[1])?;
                    return Ok(Filter::Text(tt, yes));
                }
                if let Some(a) = self.attr(t, &names)? {
                    return Ok(Filter::AttrExists(a, yes));
                }
                let (steps, _) = self.walk(t, &names)?;
                Ok(Filter::RefExists(steps, yes))
            }
            Expr::Bin(op, a, b) if is_me(b) || is_me(a) => {
                let other = if is_me(b) { a } else { b };
                if *op != "=" {
                    return Err(self.bad("path.bad_filter", "%me is compared with `=` to a reference path"));
                }
                match other.as_ref() {
                    Expr::Member(None, n) if n == "_id" => return Ok(Filter::Me(MeField::Id)),
                    Expr::Member(None, n) if n == "_createdBy" => return Ok(Filter::Me(MeField::CreatedBy)),
                    _ => {}
                }
                let names = chain(other)
                    .ok_or_else(|| self.bad("path.bad_filter", "%me is compared with a reference path, `_id` or `_createdBy`"))?;
                // `<path>._createdBy = %me`: the object reached was created by the caller
                if names.len() > 1 && names.last().is_some_and(|n| n == "_createdBy") {
                    let path = &names[..names.len() - 1];
                    let (steps, _) = self.walk(t, path)?;
                    return Ok(Filter::CreatedByOver(steps));
                }
                if names.len() > MAX_RIGHTS_STEPS {
                    return Err(self.bad("path.too_long", "a path takes at most 3 steps").with("steps", names.len().to_string()));
                }
                if names.last().is_some_and(|n| n == ROOM_STEP) {
                    return Err(self
                        .bad("path.bad_room_step", "`_room` leads to a room, which is never %me")
                        .hint("continue from the room to the people, e.g. `_room.roomProject.projectMembers = %me`"));
                }
                // one step to %me is allowed in queries: it only reaches the caller's own carriers
                let mut cur = t.to_string();
                let mut steps = vec![];
                for n in &names {
                    let s = path_step_for(self.m, &cur, n, Some(&self.prefer)).map_err(|e| e.with("expr", self.src))?;
                    cur = s.to.clone();
                    steps.push(s);
                }
                if self.origin == Origin::Query && steps.len() > 1 {
                    return Err(self.bad(
                        "query.path_not_allowed",
                        "a query may follow one reference to %me; use a named filter of a module for longer paths",
                    ));
                }
                Ok(Filter::RefMe(steps))
            }
            Expr::Bin("in", a, b) => {
                let items = match b.as_ref() {
                    Expr::Call(None, f, items) if f == "list" => items,
                    _ => return Err(self.bad("path.bad_filter", "`in` takes a list of literals")),
                };
                let mut vals = vec![];
                for x in items {
                    match x {
                        Expr::Lit(v) => vals.push(v.clone()),
                        _ => return Err(self.bad("path.bad_filter", "`in` takes a list of literals")),
                    }
                }
                if vals.is_empty() {
                    return Err(self.bad("path.bad_filter", "`in` needs at least one value"));
                }
                let o = self.operand(t, a)?;
                if !matches!(o, Operand::Attr(_) | Operand::Content(_) | Operand::Count(_)) {
                    return Err(self.bad("path.bad_filter", "`in` tests an attribute or a content field"));
                }
                for v in &vals {
                    self.lit_fits(&o, v)?;
                }
                Ok(Filter::In(o, vals))
            }
            Expr::Bin(op, a, b) if is_frozen(a) || is_frozen(b) => {
                let other = if is_frozen(a) { b } else { a };
                let yes = match (other.as_ref(), *op) {
                    (Expr::Lit(serde_json::Value::Bool(v)), "=") => *v,
                    (Expr::Lit(serde_json::Value::Bool(v)), "!=") => !*v,
                    _ => return Err(self.bad("path.bad_filter", "`_frozen` is compared with = or != to true or false")),
                };
                Ok(Filter::Frozen(yes))
            }
            Expr::Bin(op, a, b) if is_freezable(a) || is_freezable(b) => {
                let other = if is_freezable(a) { b } else { a };
                let yes = match (other.as_ref(), *op) {
                    (Expr::Lit(serde_json::Value::Bool(v)), "=") => *v,
                    (Expr::Lit(serde_json::Value::Bool(v)), "!=") => !*v,
                    _ => return Err(self.bad("path.bad_filter", "`_freezable` is compared with = or != to true or false")),
                };
                // it looks at every type of the object and its parts, also those the caller cannot
                // read: a free query cannot ask, a named filter of the catalog can
                if self.origin == Origin::Query {
                    return Err(self.bad("path.freezable_in_query", "`_freezable` is a filter attribute of catalog filters only"));
                }
                Ok(Filter::Freezable(yes))
            }
            Expr::Bin(op, a, b) if is_hidden(a) || is_hidden(b) => {
                let other = if is_hidden(a) { b } else { a };
                let yes = match (other.as_ref(), *op) {
                    (Expr::Lit(serde_json::Value::Bool(v)), "=") => *v,
                    (Expr::Lit(serde_json::Value::Bool(v)), "!=") => !*v,
                    _ => return Err(self.bad("path.bad_filter", "`_hidden` is compared with = or != to true or false")),
                };
                // whether an object is hidden depends on the caller's rights: a catalog filter
                // (hooks, events, aspects) cannot ask
                if self.origin != Origin::Query {
                    return Err(self.bad("path.hidden_in_catalog", "`_hidden` is a filter attribute of queries only"));
                }
                Ok(Filter::Hidden(yes))
            }
            Expr::Bin(op, a, b) if ["=", "!=", "<", "<=", ">", ">="].contains(op) => {
                let l = self.operand(t, a)?;
                let r = self.operand(t, b)?;
                let paths = [&l, &r].iter().filter(|o| o.path_attr().is_some()).count();
                if paths > 1 {
                    return Err(self.bad("path.bad_filter", "only one side of a comparison may follow references"));
                }
                let reads = |o: &Operand| o.attr_ref().is_some() || matches!(o, Operand::Content(_) | Operand::CreatedAt);
                // a list attribute is tested for one value: `list = v` (contains), `list != v`
                let list_side = |o: &Operand| matches!(o, Operand::Attr(a) if self.is_list(a));
                if list_side(&l) || list_side(&r) {
                    let other = if list_side(&l) { &r } else { &l };
                    if !["=", "!="].contains(op) || !matches!(other, Operand::Lit(_)) {
                        return Err(self.bad(
                            "path.bad_filter",
                            "a list attribute is compared with = or != to one value (contains), or counted with count()",
                        ));
                    }
                }
                if !reads(&l) && !reads(&r) {
                    return Err(self.bad("path.bad_filter", "a comparison needs an attribute or a content field"));
                }
                // both sides must be of the same kind (dates and times compare with each other)
                use crate::values::Col;
                let time = |k: Col| matches!(k, Col::Date | Col::Ts);
                let num = |k: Col| matches!(k, Col::Int | Col::Num);
                match (self.kind(&l), self.kind(&r)) {
                    (Some(a), Some(b)) if a == b || (time(a) && time(b)) || (num(a) && num(b)) => {}
                    (Some(Col::Json), _) | (_, Some(Col::Json)) => {
                        return Err(self.bad("path.bad_filter", "structured values cannot be compared"));
                    }
                    (Some(_), Some(_)) => return Err(self.bad("path.bad_filter", "the two sides of the comparison are of different kinds")),
                    (Some(_), None) => self.lit_fits(
                        &l,
                        match &r {
                            Operand::Lit(v) => v,
                            _ => unreachable!(),
                        },
                    )?,
                    (None, Some(_)) => self.lit_fits(
                        &r,
                        match &l {
                            Operand::Lit(v) => v,
                            _ => unreachable!(),
                        },
                    )?,
                    (None, None) => return Err(self.bad("path.bad_filter", "a comparison needs an attribute or a content field")),
                }
                Ok(Filter::Cmp(l, op, r))
            }
            _ => Err(self.bad("path.bad_filter", "not a filter that translates into SQL")),
        }
    }

    /// The type `_writable` names: one the entry type carries (itself, a supertype) or one that
    /// can be attached to it, of an active module, qualified or by its local name (one only: a
    /// local name two such types share is to be qualified).
    fn writable_type(&self, t: &str, name: &str) -> Result<String> {
        let own = self.m.path_types(t);
        let att = self.attachable(t);
        let mut found: Vec<String> = own
            .iter()
            .chain(att.iter())
            .filter(|d| !self.inactive.contains(Model::module_of(&d.name)))
            .filter(|d| d.name == name || (!name.contains(':') && d.name.split_once(':').map(|x| x.1) == Some(name)))
            .map(|d| d.name.clone())
            .collect();
        found.sort();
        found.dedup();
        match found.as_slice() {
            [one] => Ok(one.clone()),
            _ => Err(self
                .bad("path.unknown_writable", "_writable() names one type the entry type carries or that can be attached to it")
                .hint("qualify a local name that several types share")
                .with("type", t)
                .with("name", name)),
        }
    }

    /// Qualified name of the text type `name` (local or qualified) owned by `t` or a type it shares objects with.
    fn text_type(&self, t: &str, name: &str) -> Result<String> {
        let owners: Vec<String> =
            self.m.path_types(t).iter().map(|d| d.name.clone()).chain(self.attachable(t).iter().map(|d| d.name.clone())).collect();
        self.m
            .catalog
            .text_types
            .iter()
            .find(|tt| owners.contains(&tt.owner) && (tt.name == name || tt.name.split_once(':').map(|x| x.1) == Some(name)))
            .map(|tt| tt.name.clone())
            .ok_or_else(|| self.bad("path.unknown_text", "the type has no text type with this name").with("type", t).with("text", name))
    }
}

#[cfg(test)]
mod host_type_tests {
    use crate::Model;
    use serde_json::json;

    fn model() -> Model {
        let t = |name: &str, attrs: serde_json::Value, req: &[&str]| {
            let (ns, local) = name.split_once(':').unwrap();
            json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null, "attributes": attrs,
                "requires": {"mode": "any", "types": req}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
        };
        let a = |n: &str, vt: serde_json::Value| json!({"name": n, "vt": vt, "required": false, "list": false, "indexed": false, "unique": false});
        let cat = json!({"format": 1, "modules": [{"name": "m", "requires": [], "rooms": [], "profiles": [], "i18n": {}}],
            "types": [t("m:Task", json!([a("due", json!({"kind": "datetime"})), a("status", json!({"kind": "string"}))]), &[]),
                      t("m:Deadline", json!([a("direction", json!({"kind": "string"}))]), &["m:Task"])],
            "references": [], "textTypes": []});
        Model::from_json(&cat.to_string()).unwrap()
    }

    #[test]
    fn named_filters_are_qualified_outside_strings() {
        assert_eq!(super::qualify_named("@big and x = '@a' or @m:f or `@q` = 1", "dms"), "@dms:big and x = '@a' or @m:f or `@q` = 1");
        assert_eq!(super::qualify_named("a = 'it\\'s @x' and @y", "n"), "a = 'it\\'s @x' and @n:y");
    }

    #[test]
    fn freezable_only_in_catalog_filters() {
        let m = model();
        let f = super::view_filter(&m, "m:Task", "_freezable = true and _frozen = false").unwrap();
        assert_eq!(f, super::Filter::And(Box::new(super::Filter::Freezable(true)), Box::new(super::Filter::Frozen(false))));
        assert_eq!(super::view_filter(&m, "m:Task", "_freezable != true").unwrap(), super::Filter::Freezable(false));
        assert_eq!(f.not_bindable(), Some("path"), "it depends on the parts");
        assert_eq!(super::view_filter(&m, "m:Task", "_freezable = 1").unwrap_err().error_id, "path.bad_filter");
        let q = super::filter(&m, "m:Task", "_freezable = true", super::Origin::Query).unwrap_err();
        assert_eq!(q.error_id, "path.freezable_in_query");
    }

    #[test]
    fn writable_names_a_type_of_the_object_and_binds_nowhere() {
        let m = model();
        let f = super::view_filter(&m, "m:Task", "_writable('m:Task')").unwrap();
        assert_eq!(f, super::Filter::Writable("m:Task".into()));
        assert_eq!(super::view_filter(&m, "m:Task", "_writable('Task')").unwrap(), f, "the local name");
        assert_eq!(f.not_bindable(), Some("writable"));
        assert!(f.uses_writable() && !f.uses_me());
        let bad = |src: &str| super::view_filter(&m, "m:Task", src).unwrap_err().error_id;
        assert_eq!(bad("_writable('m:Nothing')"), "path.unknown_writable");
        assert_eq!(bad("_writable(1)"), "path.bad_filter");
        assert_eq!(bad("_writable()"), "path.bad_filter");
    }

    #[test]
    fn shifts_and_kinds_are_checked() {
        let m = model();
        assert!(super::view_filter(&m, "m:Task", "due + 7 days < now()").is_ok(), "a shifted date attribute against now()");
        assert!(super::view_filter(&m, "m:Task", "due - 1 day > '2026-01-01T00:00:00Z'").is_ok());
        let bad = |src: &str| super::view_filter(&m, "m:Task", src).unwrap_err().error_id;
        assert_eq!(bad("status + 7 days < now()"), "path.bad_filter", "only dates are shifted");
        assert_eq!(bad("today() + 1 day + 2 hours < due"), "path.bad_filter", "one shift");
        assert_eq!(bad("status < now()"), "path.bad_filter", "text against a time");
        assert_eq!(bad("due = status"), "path.bad_filter", "different kinds");
        assert_eq!(bad("due = 'abc'"), "path.bad_filter", "the literal is no date");
        assert_eq!(bad("due in ('x')"), "path.bad_filter");
    }

    #[test]
    fn starts_with_takes_a_text_attribute_and_a_text() {
        let m = model();
        let f = super::view_filter(&m, "m:Task", "status.startsWith('op') and due.exists()").unwrap();
        assert_eq!(f.not_bindable(), None);
        assert!(matches!(super::view_filter(&m, "m:Task", "status.startsWith('')").unwrap(), super::Filter::Prefix(..)));
        let bad = |src: &str| super::view_filter(&m, "m:Task", src).unwrap_err().error_id;
        assert_eq!(bad("due.startsWith('2026')"), "path.bad_filter", "a date is no text");
        assert_eq!(bad("status.startsWith(1)"), "path.bad_filter", "the prefix is a text");
        assert_eq!(bad("status.startsWith('a', 'b')"), "path.bad_filter");
        assert_eq!(bad("status.startsWith(direction)"), "path.bad_filter", "a literal, not an attribute");
        assert_eq!(bad("nothing.startsWith('a')"), "path.unknown_attribute");
    }

    #[test]
    fn filters_that_depend_on_time_are_not_bindable_state_filters_are() {
        let m = model();
        let f = super::view_filter(&m, "m:Task", "due <= today() + 7 days").unwrap();
        assert_eq!(f.not_bindable(), Some("time"));
        let f = super::view_filter(&m, "m:Task", "status != 'done' and due.exists()").unwrap();
        assert_eq!(f.not_bindable(), None);
        let f = super::view_filter(&m, "m:Task", "not(status = 'done' or due < now())").unwrap();
        assert_eq!(f.not_bindable(), Some("time"));
    }

    #[test]
    fn own_id_creator_and_creation_time_are_terms() {
        let m = model();
        let f = super::view_filter(&m, "m:Task", "_id = %me").unwrap();
        assert_eq!(f, super::Filter::Me(super::MeField::Id));
        assert_eq!(f.not_bindable(), Some("%me"));
        let f = super::view_filter(&m, "m:Task", "%me = _createdBy and status = 'x'").unwrap();
        assert!(f.uses_me());
        assert!(super::view_filter(&m, "m:Task", "_createdAt < today() - 30 days").is_ok());
        assert!(super::view_filter(&m, "m:Task", "_createdAt >= '2026-01-01'").is_ok());
        let bad = |src: &str| super::view_filter(&m, "m:Task", src).unwrap_err().error_id;
        assert_eq!(bad("_createdBy = 'x'"), "path.bad_filter", "the creator is compared with %me");
        assert_eq!(bad("_createdAt = 'yesterday'"), "path.bad_filter");
        assert_eq!(bad("_id != %me"), "path.bad_filter");
    }

    #[test]
    fn a_type_imprinted_on_one_host_sees_its_names() {
        let mut cat: serde_json::Value = serde_json::from_str(&serde_json::to_string(&model().catalog).unwrap()).unwrap();
        for t in cat["types"].as_array_mut().unwrap() {
            if t["name"] == "m:Deadline" {
                t["requires"] = json!({"mode": "any", "types": []});
                t["imprintsOn"] = json!(["m:Task"]);
            }
        }
        let m = Model::from_json(&cat.to_string()).unwrap();
        assert!(super::view_filter(&m, "m:Deadline", "status != 'done'").is_ok(), "names of the host it imprints on");
        assert_eq!(m.path_defining_type("m:Deadline", "status").map(|d| d.name.as_str()), Some("m:Task"));
    }

    #[test]
    fn a_type_with_requires_sees_the_names_of_its_host() {
        let m = model();
        assert!(super::view_filter(&m, "m:Deadline", "due <= today() + 7 days and status != 'done'").is_ok());
        assert!(
            super::view_filter(&m, "m:Task", "direction = 'x'").is_ok(),
            "the host sees the attributes of an attachable type (absent when not attached)"
        );
        assert_eq!(m.path_defining_type("m:Deadline", "due").map(|d| d.name.as_str()), Some("m:Task"));
    }
}

#[cfg(test)]
mod reserved_end_tests {
    use crate::Model;
    use crate::catalog::CLONED_FROM;
    use serde_json::json;

    /// An end `clones` of a package built before the name was reserved, at `old:X`; `old:Y` can
    /// share an object with `old:X` (it requires it), `old:Sub` is a subtype.
    fn model() -> Model {
        let t = |name: &str, extends: Option<&str>, req: &[&str]| {
            let (ns, local) = name.split_once(':').unwrap();
            json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": extends, "attributes": [],
                "requires": {"mode": "any", "types": req}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
        };
        let module = |n: &str| json!({"name": n, "requires": [], "rooms": [], "profiles": [], "i18n": {}});
        let r = json!({"name": "old:X.clones", "holder": {"type": "old:X", "end": "clones", "min": 0, "max": null},
            "target": {"type": "old:T", "end": "copiesOf", "min": 0, "max": null}, "partOf": false, "ordered": false});
        let cat = json!({"format": 1, "modules": [module("base"), module("old")],
            "types": [t("base:Room", None, &[]), t("old:X", None, &[]), t("old:Sub", Some("old:X"), &[]), t("old:Y", None, &["old:X"]),
                      t("old:T", None, &[])],
            "references": [r], "textTypes": []});
        Model::from_json(&cat.to_string()).unwrap()
    }

    #[test]
    fn a_module_end_named_like_a_reserved_end_hides_it_only_at_its_type() {
        let m = model();
        for t in ["old:X", "old:Sub"] {
            assert_eq!(super::step(&m, t, "clones").unwrap().reference, "old:X.clones", "{t}");
        }
        for t in ["old:Y", "old:T"] {
            let s = super::step(&m, t, "clones").unwrap();
            assert_eq!((s.reference.as_str(), s.from_holder), (CLONED_FROM, false), "{t}");
        }
        assert_eq!(super::step(&m, "old:Y", "clonedFrom").unwrap().reference, CLONED_FROM);
    }

    /// The end of an object by name: the module's end only where the object carries its type.
    #[test]
    fn an_object_finds_the_module_end_only_at_its_type() {
        let m = model();
        let set = |ts: &[&str]| ts.iter().map(|t| t.to_string()).collect::<std::collections::BTreeSet<String>>();
        for ts in [&["old:X"][..], &["old:Sub"], &["old:Y", "old:X"], &["old:T", "old:X"]] {
            assert_eq!(m.end_by_name(&set(ts), "clones").unwrap().0.name, "old:X.clones", "{ts:?}");
        }
        for ts in [&["old:T"][..], &["old:Y"]] {
            let (r, side) = m.end_by_name(&set(ts), "clones").unwrap();
            assert_eq!((r.name.as_str(), side), (CLONED_FROM, crate::catalog::Side::Target), "{ts:?}");
        }
    }
}

#[cfg(test)]
mod name_preference_tests {
    use crate::catalog::Model;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// `mail` and `dms` each attach a type to `base:Thing` with an attribute `outcome` and an end
    /// `account`; `mail` has a named filter on `outcome`, `dms` (loaded later) brings the clash.
    fn model(with_dms: bool) -> Model {
        let a = |n: &str| json!({"name": n, "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false});
        let t = |name: &str, req: &[&str], attrs: Vec<serde_json::Value>| {
            let (ns, local) = name.split_once(':').unwrap();
            json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null, "attributes": attrs,
                "requires": {"mode": "any", "types": req}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
        };
        let r = |name: &str, holder: &str, target_end: &str| {
            json!({"name": name, "holder": {"type": holder, "end": "account", "min": 0, "max": 1},
                "target": {"type": "base:Account", "end": target_end, "min": 0, "max": null}, "partOf": false, "ordered": false})
        };
        let mut modules = vec![
            json!({"name": "base", "requires": [], "rooms": [], "profiles": [], "i18n": {}}),
            json!({"name": "mail", "requires": [], "rooms": [], "profiles": [], "i18n": {},
                "filters": [{"name": "mail:failed", "type": "base:Thing", "where": "outcome = 'failed'"},
                            {"name": "mail:withAccount", "type": "base:Thing", "where": "account.exists()"}]}),
        ];
        let mut types = vec![
            t("base:Room", &[], vec![]),
            t("base:Account", &[], vec![]),
            t("base:Thing", &[], vec![]),
            t("mail:Agent", &["base:Thing"], vec![a("outcome")]),
        ];
        let mut refs = vec![r("mail:Agent.account", "mail:Agent", "mailAgents")];
        if with_dms {
            modules.push(json!({"name": "dms", "requires": [], "rooms": [], "profiles": [], "i18n": {}}));
            types.push(t("dms:EInvoiceLog", &["base:Thing"], vec![a("outcome")]));
            refs.push(r("dms:EInvoiceLog.account", "dms:EInvoiceLog", "dmsLogs"));
        }
        let cat = json!({"format": 1, "modules": modules, "types": types, "references": refs, "textTypes": []});
        Model::from_json(&cat.to_string()).unwrap()
    }

    fn owner(m: &Model, ns: &str, src: &str) -> crate::error::Result<String> {
        let f = super::filter_in(m, "base:Thing", src, super::Origin::Catalog, ns, &BTreeSet::new())?;
        Ok(format!("{f:?}"))
    }

    /// A module's filter keeps meaning its own attribute when another module attaches a type with
    /// an attribute of the same name; the module still loads.
    #[test]
    fn an_untyped_attribute_means_the_filter_modules_own() {
        let before = model(false);
        let m = model(true);
        assert!(m.not_loaded.is_empty(), "{:?}", m.not_loaded.iter().map(|n| &n.name).collect::<Vec<_>>());
        for (ns, owner_type) in [("mail", "mail:Agent"), ("dms", "dms:EInvoiceLog")] {
            let f = owner(&m, ns, "outcome = 'failed'").unwrap();
            assert!(f.contains(&format!("owner: \"{owner_type}\"")), "{ns}: {f}");
        }
        assert_eq!(owner(&before, "mail", "outcome = 'failed'").unwrap(), owner(&m, "mail", "outcome = 'failed'").unwrap());
        // a third module (or a query on a base type) has no own type there: still ambiguous
        assert_eq!(owner(&m, "other", "outcome = 'failed'").unwrap_err().error_id, "path.ambiguous");
        assert_eq!(owner(&m, "base", "outcome = 'failed'").unwrap_err().error_id, "path.ambiguous");
        // so are steps: the module's own end, elsewhere ambiguous
        assert_eq!(super::step_for(&m, "base:Thing", "account", Some("mail")).unwrap().reference, "mail:Agent.account");
        assert_eq!(super::step_for(&m, "base:Thing", "account", Some("dms")).unwrap().reference, "dms:EInvoiceLog.account");
        assert_eq!(super::step(&m, "base:Thing", "account").unwrap_err().error_id, "path.ambiguous");
        assert!(owner(&m, "mail", "account.exists()").is_ok());
    }

    /// An object carrying both types: a bare end name is the reading module's own end, and
    /// ambiguous without a module (HTTP).
    #[test]
    fn a_bare_end_at_an_object_is_the_reading_modules_own() {
        let m = model(true);
        let set: BTreeSet<String> = ["base:Thing", "mail:Agent", "dms:EInvoiceLog"].iter().map(|s| s.to_string()).collect();
        assert_eq!(m.read_end(&set, "account", Some("mail")).unwrap().unwrap().0.name, "mail:Agent.account");
        assert_eq!(m.read_end(&set, "account", Some("dms")).unwrap().unwrap().0.name, "dms:EInvoiceLog.account");
        let e = m.read_end(&set, "account", None).unwrap_err();
        assert_eq!(e.error_id, "path.ambiguous");
        assert_eq!(m.read_end(&set, "account", Some("other")).unwrap_err().error_id, "path.ambiguous");
        assert!(m.read_end(&set, "nope", None).unwrap().is_none());
        let one: BTreeSet<String> = ["base:Thing", "mail:Agent"].iter().map(|s| s.to_string()).collect();
        assert_eq!(m.read_end(&one, "account", None).unwrap().unwrap().0.name, "mail:Agent.account");
    }
}

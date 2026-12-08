//! Default views: how objects show in a mixed list (`GET /v1/objects/{id}/default-views`,
//! `POST /v1/objects/default-views`, `defaultViews` of the search hits).
//!
//! An object gets one entry per carried type the caller may read that has a default view
//! (`@defaultView`, own or inherited), with `all` also one per other readable type in the general
//! view (no icon, no description, no views). An entry has the icon, the display name (Fluent
//! `-name`), the description (Fluent `--view-description`, Markdown, attribute values masked) and
//! the views that would show the object to the caller themselves. Objects the caller may read no
//! type of, deleted and unknown objects are `missing`, without telling which.
//!
//! The number of queries does not depend on the number of objects: one for the types of all
//! objects, one per type part for their attributes (with the rights in SQL), one per view named
//! for the visibility. Everything runs with the caller's rights and nothing is written.
//!
//! A default view may name a view provider (`provider`, a data-source operation of the declaring
//! type's module). The kernel calls it once per provider and type for the objects of the request
//! that are not cached, in the caller's identity and read only, within [`PROVIDER_BUDGET`] for the
//! whole request. Its values become variables of the name and description messages, its fields
//! come out as `fields` with labels from the module's texts. When it fails or runs out of time,
//! the entry is the declared one and `provider.state` says so. At most [`provider_slots`] calls run
//! at once in a process. Answers are cached per caller (with a fingerprint of the caller's rights),
//! number of the tenant's sequence, language, aspect and object: any committed write in the tenant
//! (a value, a link, an assignment, hiding or showing an object) starts afresh; failures are kept
//! for [`PROVIDER_FAILURE_AGE`]. What is not a commit (the clock, module code replaced on disk in
//! a development tenant) is seen only when the answer has aged out.

use crate::Store;
use crate::context::{Ctx, db};
use crate::schema::type_table;
use crate::sql::{Param, refs};
use i3cm_core::catalog::Art;
use i3cm_core::{BaseError, Model, Result};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Most objects one `POST /v1/objects/default-views` asks for.
pub const MAX_DEFAULT_VIEWS: usize = 200;

/// Time the view providers of one request have together; what has not answered by then shows
/// the declared view (`provider.state` `timeout`).
pub const PROVIDER_BUDGET: Duration = Duration::from_secs(2);
/// How long an answer of a view provider is reused for the same caller and tenant state.
pub const PROVIDER_CACHE_AGE: Duration = Duration::from_secs(60);
/// How long a failure or timeout of a view provider is reused (the declared view without asking
/// the provider again).
pub const PROVIDER_FAILURE_AGE: Duration = Duration::from_secs(30);
/// Largest attribute value handed to a provider (bytes of JSON); larger ones are left out.
pub const MAX_PROVIDER_INPUT_VALUE: usize = 4 << 10;
/// Largest input of one provider call (bytes of JSON).
pub const MAX_PROVIDER_INPUT: usize = 1 << 20;
/// Longest module error id kept in `provider.moduleError`.
pub const MAX_MODULE_ERROR_ID: usize = 64;
/// Most cached provider answers (objects) per process.
pub const PROVIDER_CACHE_ENTRIES: usize = 50_000;
/// Most bytes of cached provider answers per process (texts counted).
pub const PROVIDER_CACHE_BYTES: usize = 64 << 20;
/// Most values a provider gives per object.
pub const MAX_PROVIDER_VALUES: usize = 50;
/// Most fields a provider gives per object.
pub const MAX_PROVIDER_FIELDS: usize = 20;
/// Longest text of a value or field (characters).
pub const MAX_PROVIDER_TEXT: usize = 1000;
/// Largest answer of one provider call (bytes of JSON).
pub const MAX_PROVIDER_ANSWER: usize = 1 << 20;

/// A display field from the view provider: its key, the label from the module's texts
/// (`<ns>-<Type>--field-<key>`, else the key) and the value as plain text.
#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub value: String,
}

/// How the view provider of an entry did: `ok`, `failed`, `timeout` (then the entry is the
/// declared view) or `skipped` (asked for the declared views), whether the answer came from the
/// cache, the kernel's error of a failure and, when the module returned an error itself, its id.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderState {
    pub op: String,
    pub state: &'static str,
    pub cached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(rename = "moduleError", skip_serializing_if = "Option::is_none")]
    pub module_error: Option<String>,
}

/// A module's error id as `provider.moduleError` shows it: at most [`MAX_MODULE_ERROR_ID`]
/// characters of letters, digits and `_.:-`, else `invalid`.
pub fn module_error_id(id: &str) -> String {
    if !id.is_empty()
        && id.len() <= MAX_MODULE_ERROR_ID
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c))
    {
        id.to_string()
    } else {
        "invalid".into()
    }
}

/// The view providers may run in this process at once: a quarter of the database pool, at
/// least one (a call holds a connection of its own beside the request's).
pub fn provider_slots(pool_size: usize) -> usize {
    (pool_size / 4).max(1)
}

/// What a provider gave for one object.
#[derive(Debug, Clone, Default)]
struct Provided {
    values: Map<String, Value>,
    fields: Vec<(String, String)>,
}

/// What the cache keeps for one object: an answer, or how the provider failed.
#[derive(Debug, Clone)]
enum Cached {
    Answer(Provided),
    Failed {
        state: &'static str,
        error: String,
        module_error: Option<String>,
    },
}

/// A fingerprint of what decides the caller's rights: the subject (carriers, profiles, rights,
/// assigned rooms), the modules not active and the hidden-object settings. A context loaded
/// before a change of rights gets a key of its own, even under the newer number of the sequence.
fn rights_print(ctx: &Ctx) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let s = &ctx.subject;
    s.account.hash(&mut h);
    let mut carriers = s.carriers.clone();
    carriers.sort();
    carriers.hash(&mut h);
    s.profiles.hash(&mut h);
    let mut rooms = s.assigned_rooms.clone();
    rooms.sort();
    rooms.hash(&mut h);
    let mut rights: Vec<(Uuid, String)> = s
        .rights
        .iter()
        .map(|(k, v)| (*k, format!("{v:?}")))
        .collect();
    rights.sort();
    rights.hash(&mut h);
    (s.guardian, s.drone, s.root, s.personal).hash(&mut h);
    ctx.inactive.hash(&mut h);
    (ctx.hides, &ctx.hide_limit).hash(&mut h);
    h.finish()
}

/// One cached answer: who asked, in which state of the tenant, for what.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CacheKey {
    tenant: Uuid,
    account: Uuid,
    /// The number of the tenant's sequence: any committed write gives a new key.
    seq: i64,
    /// See [`rights_print`].
    rights: u64,
    hidden: bool,
    requested: bool,
    lang: String,
    aspect: Option<String>,
    op: String,
    type_name: String,
    id: Uuid,
}

/// The answers of view providers kept in this process (see [`PROVIDER_CACHE_AGE`]).
#[derive(Default)]
pub struct ViewCache {
    inner: std::sync::Mutex<CacheInner>,
}

#[derive(Default)]
struct CacheInner {
    map: HashMap<CacheKey, (Instant, usize, Cached)>,
    bytes: usize,
}

impl Cached {
    /// The bytes an entry takes in the cache, roughly: the key with its strings, the map's nodes
    /// and the texts.
    fn size(&self, k: &CacheKey) -> usize {
        let key = 160
            + k.lang.len()
            + k.aspect.as_ref().map_or(0, String::len)
            + k.op.len()
            + k.type_name.len();
        key + match self {
            Cached::Answer(p) => {
                let v: usize = p
                    .values
                    .iter()
                    .map(|(k, v)| 96 + k.len() + v.as_str().map_or(0, str::len))
                    .sum();
                let f: usize = p.fields.iter().map(|(k, v)| 64 + k.len() + v.len()).sum();
                64 + v + f
            }
            Cached::Failed {
                error,
                module_error,
                ..
            } => 64 + error.len() + module_error.as_ref().map_or(0, String::len),
        }
    }

    fn age(&self) -> Duration {
        match self {
            Cached::Answer(_) => PROVIDER_CACHE_AGE,
            Cached::Failed { .. } => PROVIDER_FAILURE_AGE,
        }
    }
}

impl ViewCache {
    fn get(&self, k: &CacheKey) -> Option<Cached> {
        let m = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        m.map
            .get(k)
            .filter(|(at, _, c)| at.elapsed() < c.age())
            .map(|(_, _, c)| c.clone())
    }

    /// Keep an entry; beyond the limits the expired entries go first, then the oldest. (The
    /// eviction sorts under the lock: a few milliseconds at the limit, rare.)
    fn put(&self, k: CacheKey, v: Cached) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let m = &mut *g;
        let size = v.size(&k);
        if m.map.len() >= PROVIDER_CACHE_ENTRIES || m.bytes + size > PROVIDER_CACHE_BYTES {
            m.map.retain(|_, (at, _, c)| at.elapsed() < c.age());
            m.bytes = m.map.values().map(|(_, s, _)| s).sum();
            if m.map.len() >= PROVIDER_CACHE_ENTRIES || m.bytes + size > PROVIDER_CACHE_BYTES {
                // down to three quarters of both limits, oldest first
                let mut by_age: Vec<(Instant, CacheKey)> = m
                    .map
                    .iter()
                    .map(|(k, (at, _, _))| (*at, k.clone()))
                    .collect();
                by_age.sort_by_key(|(at, _)| *at);
                for (_, old) in by_age {
                    if m.map.len() < PROVIDER_CACHE_ENTRIES * 3 / 4
                        && m.bytes + size <= PROVIDER_CACHE_BYTES * 3 / 4
                    {
                        break;
                    }
                    if let Some((_, s, _)) = m.map.remove(&old) {
                        m.bytes -= s;
                    }
                }
            }
        }
        if let Some((_, s, _)) = m.map.insert(k, (Instant::now(), size, v)) {
            m.bytes -= s;
        }
        m.bytes += size;
    }
}

/// A key of a value or field: a Fluent identifier of at most 64 characters.
fn provider_key(s: &str) -> bool {
    let mut c = s.chars();
    s.len() <= 64
        && c.next().is_some_and(|f| f.is_ascii_alphabetic())
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// A scalar of a provider's answer as text (fields), `None` for anything else.
fn provider_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Check a provider's answer `{"objects": {"<id>": {"values": {...}, "fields": [...]}}}`: only
/// objects it was asked for, keys that are identifiers, scalar values, texts within the limits.
/// Anything else refuses the whole answer (the detail says what).
/// (The size of the answer, [`MAX_PROVIDER_ANSWER`], is checked by the runtime on the raw text.)
fn parse_provided(
    v: &Value,
    asked: &HashSet<Uuid>,
) -> std::result::Result<HashMap<Uuid, Provided>, String> {
    let Some(objects) = v.get("objects").and_then(Value::as_object) else {
        return Err("the answer has no object `objects`".into());
    };
    if v.as_object()
        .is_some_and(|o| o.keys().any(|k| k != "objects"))
    {
        return Err("the answer has keys beside `objects`".into());
    }
    let mut out = HashMap::new();
    for (k, o) in objects {
        let id = Uuid::parse_str(k).map_err(|_| format!("`{k}` is no object id"))?;
        if !asked.contains(&id) {
            return Err(format!(
                "the answer names object {id}, which it was not given"
            ));
        }
        let Some(o) = o.as_object() else {
            return Err(format!("the entry of {id} is no object"));
        };
        if o.keys().any(|k| k != "values" && k != "fields") {
            return Err(format!(
                "the entry of {id} has keys beside `values` and `fields`"
            ));
        }
        let mut p = Provided::default();
        if let Some(vals) = o.get("values") {
            let Some(vals) = vals.as_object() else {
                return Err(format!("`values` of {id} is no object"));
            };
            if vals.len() > MAX_PROVIDER_VALUES {
                return Err(format!("{id} has more than {MAX_PROVIDER_VALUES} values"));
            }
            for (name, x) in vals {
                if !provider_key(name) {
                    return Err(format!(
                        "`{name}` is no name of a value (letters, digits, _)"
                    ));
                }
                match x {
                    Value::Null | Value::Bool(_) | Value::Number(_) => {}
                    Value::String(t) if t.chars().count() <= MAX_PROVIDER_TEXT => {}
                    Value::String(_) => {
                        return Err(format!(
                            "value `{name}` of {id} is longer than {MAX_PROVIDER_TEXT} characters"
                        ));
                    }
                    _ => {
                        return Err(format!(
                            "value `{name}` of {id} is no text, number or boolean"
                        ));
                    }
                }
                p.values.insert(name.clone(), x.clone());
            }
        }
        if let Some(fields) = o.get("fields") {
            let Some(fields) = fields.as_array() else {
                return Err(format!("`fields` of {id} is no list"));
            };
            if fields.len() > MAX_PROVIDER_FIELDS {
                return Err(format!("{id} has more than {MAX_PROVIDER_FIELDS} fields"));
            }
            for f in fields {
                let key = f
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|k| provider_key(k));
                let value = f.get("value").and_then(provider_text);
                let (Some(key), Some(value)) = (key, value) else {
                    return Err(format!(
                        "a field of {id} is not {{\"key\": <name>, \"value\": <text, number or boolean>}}"
                    ));
                };
                if f.as_object().is_some_and(|o| o.len() != 2) {
                    return Err(format!(
                        "field `{key}` of {id} has keys beside `key` and `value`"
                    ));
                }
                if value.chars().count() > MAX_PROVIDER_TEXT {
                    return Err(format!(
                        "field `{key}` of {id} is longer than {MAX_PROVIDER_TEXT} characters"
                    ));
                }
                if p.fields.iter().any(|(k, _)| k == key) {
                    return Err(format!("field `{key}` of {id} is given twice"));
                }
                p.fields.push((key.to_string(), value));
            }
        }
        out.insert(id, p);
    }
    Ok(out)
}

/// A view an object can be opened in: the aspect, its display name, the node and the link of the
/// frame (`#a=<aspect>&n=o:<id>`).
#[derive(Debug, Clone, Serialize)]
pub struct ViewLink {
    pub aspect: String,
    pub label: String,
    pub node: String,
    pub href: String,
}

/// One entry of an object: a carried type in its default view (or, with `all`, in the general view).
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    #[serde(rename = "type")]
    pub type_name: String,
    pub implied: bool,
    pub general: bool,
    /// Address of the icon (`/v1/ui/modules/<ns>/icons/<file>`); none in the general view.
    pub icon: Option<String>,
    #[serde(rename = "iconWeight")]
    pub icon_weight: i64,
    #[serde(rename = "displayName")]
    pub display_name: String,
    /// Markdown (paragraphs, lists, emphasis, code); empty without a description.
    pub description: String,
    pub views: Vec<ViewLink>,
    /// Display fields from the view provider (plain text); empty without one.
    pub fields: Vec<Field>,
    /// The view provider and how it did; `null` when the default view names none.
    pub provider: Option<ProviderState>,
}

/// The entries of one object, highest icon weight first, then by type name.
#[derive(Debug, Clone, Serialize)]
pub struct ObjectEntries {
    pub id: Uuid,
    pub entries: Vec<Entry>,
}

/// The answer for several objects: those found in the order asked, and the ids that are missing.
#[derive(Debug, Clone, Serialize)]
pub struct DefaultViews {
    pub objects: Vec<ObjectEntries>,
    pub missing: Vec<Uuid>,
}

impl Store {
    /// The default views of objects (at most [`MAX_DEFAULT_VIEWS`]); `aspect` gives the texts and
    /// icons of that view as context.
    pub async fn default_views(
        &self,
        ctx: &Ctx,
        ids: &[Uuid],
        all: bool,
        aspect: Option<&str>,
        lang: &str,
    ) -> Result<DefaultViews> {
        self.default_views_as(ctx, ids, all, aspect, lang, false)
            .await
    }

    /// As [`Store::default_views`]; `declared`: without running view providers (their entries
    /// are the declared views, `provider.state` `skipped`).
    pub async fn default_views_as(
        &self,
        ctx: &Ctx,
        ids: &[Uuid],
        all: bool,
        aspect: Option<&str>,
        lang: &str,
        declared: bool,
    ) -> Result<DefaultViews> {
        if ids.len() > MAX_DEFAULT_VIEWS {
            return Err(
                BaseError::invalid("objects.too_many", "too many objects in one request")
                    .with("limit", MAX_DEFAULT_VIEWS.to_string())
                    .with("count", ids.len().to_string())
                    .hint("split the ids into batches of at most 200"),
            );
        }
        let c = self.client().await?;
        self.default_views_on(&**c, ctx, ids, all, aspect, lang, declared)
            .await
    }

    /// As [`Store::default_views`], on a given connection.
    #[allow(clippy::too_many_arguments)]
    pub async fn default_views_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        ids: &[Uuid],
        all: bool,
        aspect: Option<&str>,
        lang: &str,
        declared: bool,
    ) -> Result<DefaultViews> {
        let aspect = match aspect.map(str::trim).filter(|a| !a.is_empty()) {
            None => None,
            Some(a) if crate::aspect::is_builtin(a) => Some(a),
            Some(a)
                if self.model.aspect(a).is_some()
                    && !ctx.inactive.contains(Model::module_of(a)) =>
            {
                Some(a)
            }
            Some(a) => {
                return Err(
                    BaseError::not_found("aspect.unknown", "unknown aspect").with("aspect", a)
                );
            }
        };
        // the view providers run as the caller asked (their lists as the request's lists)
        let caller = ctx;
        // objects asked for by id: a hidden one counts for a caller who may see it hidden
        let by_id;
        let ctx = if ctx.hides && !ctx.show_hidden {
            by_id = Ctx {
                show_hidden: true,
                ..ctx.clone()
            };
            &by_id
        } else {
            ctx
        };
        let mut order: Vec<Uuid> = vec![];
        let mut seen = HashSet::new();
        for id in ids {
            if seen.insert(*id) {
                order.push(*id);
            }
        }
        if order.is_empty() {
            return Ok(DefaultViews {
                objects: vec![],
                missing: vec![],
            });
        }
        // the carried types of the objects that exist and are not deleted (types of inactive
        // modules do not exist for the tenant)
        crate::read::trip();
        let rows = c
            .query(
                "SELECT ot.object_id, ot.type_name, ot.implied FROM object_type ot \
                 JOIN object_state s ON s.tenant_id=ot.tenant_id AND s.object_id=ot.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE ot.tenant_id=$1 AND ot.object_id = ANY($2) AND ot.valid_to IS NULL AND ot.deleted_at IS NULL",
                &[&ctx.tenant, &order],
            )
            .await
            .map_err(db)?;
        let mut carried: HashMap<Uuid, BTreeMap<String, bool>> = HashMap::new();
        for r in &rows {
            let t: String = r.get(1);
            if ctx.inactive.contains(Model::module_of(&t)) || self.model.type_def(&t).is_none() {
                continue;
            }
            carried.entry(r.get(0)).or_default().insert(t, r.get(2));
        }
        // with a view provider among the types: the tenant's commit number before the values are
        // read, so a cached answer is never filed under a newer state than what it was built from
        let with_provider = !declared
            && carried.values().flat_map(|set| set.keys()).any(|t| {
                self.model.ancestors(t).iter().any(|a| {
                    a.default_view
                        .as_ref()
                        .is_some_and(|d| d.provider.is_some())
                })
            });
        let seq = if with_provider {
            crate::read::trip();
            Some(
                c.query_opt(
                    "SELECT seq FROM tenant_clock WHERE tenant_id=$1",
                    &[&caller.tenant],
                )
                .await
                .map_err(db)?
                .map(|r| r.get::<_, i64>(0))
                .unwrap_or(0),
            )
        } else {
            None
        };
        // the readable type parts with their attributes: one query per part type for all objects
        let mut by_part: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for (id, set) in &carried {
            for t in self.model.table_types(&set.keys().cloned().collect()) {
                by_part.entry(t).or_default().push(*id);
            }
        }
        let me = ctx.me();
        let mut readable: HashMap<Uuid, BTreeMap<String, Map<String, Value>>> = HashMap::new();
        for (t, part_ids) in &by_part {
            for (id, attrs) in self.rows_json_readable(c, ctx, part_ids, t).await? {
                readable.entry(id).or_default().insert(t.clone(), attrs);
            }
            // the caller may always read the login parts of its own object
            if part_ids.contains(&me)
                && self.model.is_a(t, "base:Carrier")
                && !readable.get(&me).is_some_and(|p| p.contains_key(t))
            {
                for (id, attrs) in self.rows_json(c, ctx.tenant, &[me], t).await? {
                    readable.entry(id).or_default().insert(t.clone(), attrs);
                }
            }
        }
        // the entries, views still unchecked
        struct Pending {
            entry: Entry,
            views: Vec<String>,
            /// With a view provider: its operation, the type's chain and the values it got.
            provider: Option<(String, Vec<String>, Map<String, Value>)>,
        }
        let mut found: HashMap<Uuid, Vec<Pending>> = HashMap::new();
        let mut asked: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        let empty = BTreeMap::new();
        for id in &order {
            let Some(set) = carried.get(id) else { continue };
            let parts = readable.get(id).unwrap_or(&empty);
            let mut list: Vec<Pending> = vec![];
            let mut any = false;
            let mut shown: HashSet<String> = HashSet::new();
            for (carried_type, carried_implied) in set {
                // an entry only for a type whose own part the caller may read: where only a
                // supertype part is readable, the entry is the supertype's, so the answer does not
                // tell that the object carries the subtype (nor that it was brought along)
                let Some(t) = self
                    .model
                    .ancestors(carried_type)
                    .iter()
                    .map(|a| a.name.clone())
                    .find(|a| parts.contains_key(a))
                else {
                    continue;
                };
                any = true;
                if !shown.insert(t.clone()) {
                    continue;
                }
                let implied = &(*carried_implied && &t == carried_type);
                let t = &t;
                let chain = self.model.ancestors(t);
                let dv = self.model.default_view(t);
                if dv.is_none() && !all {
                    continue;
                }
                let mut merged = Map::new();
                for a in &chain {
                    if let Some(x) = parts.get(&a.name) {
                        merged.extend(x.clone());
                    }
                }
                for h in self.model.path_types(t) {
                    if let Some(x) = parts.get(&h.name) {
                        for (k, v) in x {
                            merged.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
                self.fill_missing(t, &mut merged);
                for h in self.model.path_types(t) {
                    self.fill_missing(&h.name, &mut merged);
                }
                let (name, _) = self.i18n.names_in(aspect, lang, t, &merged);
                let weight = self.model.icon_weight(t);
                let Some((owner, dv)) = dv else {
                    let name = if self.i18n.has_name(lang, t)
                        || self.i18n.has_name(i3cm_core::i18n::DEFAULT_LANG, t)
                    {
                        name
                    } else {
                        format!("{t} {}", &id.simple().to_string()[..8])
                    };
                    list.push(Pending {
                        entry: Entry {
                            type_name: t.clone(),
                            implied: *implied,
                            general: true,
                            icon: None,
                            icon_weight: weight,
                            display_name: name,
                            description: String::new(),
                            views: vec![],
                            fields: vec![],
                            provider: None,
                        },
                        views: vec![],
                        provider: None,
                    });
                    continue;
                };
                let names: Vec<&str> = chain.iter().map(|a| a.name.as_str()).collect();
                let description = self.i18n.view_description(aspect, lang, &names, &merged);
                let icon = self.icon_of(aspect, t, owner.name.as_str(), dv, &merged);
                let views: Vec<String> = dv
                    .views
                    .iter()
                    .filter(|v| {
                        self.model.aspect(v).is_some()
                            && !ctx.inactive.contains(Model::module_of(v))
                    })
                    .cloned()
                    .collect();
                for v in &views {
                    asked.entry(v.clone()).or_default().push(*id);
                }
                let provider = dv
                    .provider
                    .clone()
                    .map(|op| (op, names.iter().map(|n| n.to_string()).collect(), merged));
                list.push(Pending {
                    entry: Entry {
                        type_name: t.clone(),
                        implied: *implied,
                        general: false,
                        icon: Some(icon),
                        icon_weight: weight,
                        display_name: name,
                        description,
                        views: vec![],
                        fields: vec![],
                        provider: None,
                    },
                    views,
                    provider,
                });
            }
            if any {
                found.insert(*id, list);
            }
        }
        // the view providers: per provider and type one call for the objects not cached
        let mut groups: BTreeMap<(String, String), Vec<(Uuid, Map<String, Value>)>> =
            BTreeMap::new();
        for (id, list) in found.iter_mut() {
            for p in list.iter_mut() {
                // asked for the declared views: the provider does not run
                if declared {
                    if let Some((op, _, _)) = p.provider.take() {
                        p.entry.provider = Some(ProviderState {
                            op,
                            state: "skipped",
                            cached: false,
                            error: None,
                            module_error: None,
                        });
                    }
                    continue;
                }
                if let Some((op, _, merged)) = &p.provider {
                    groups
                        .entry((op.clone(), p.entry.type_name.clone()))
                        .or_default()
                        .push((*id, merged.clone()));
                }
            }
        }
        if !groups.is_empty() {
            let seq = seq.ok_or_else(|| {
                BaseError::internal("view providers without the number of the tenant's sequence")
            })?;
            let provided = self
                .run_providers(caller, seq, groups, aspect, lang)
                .await?;
            // the entries with what their providers gave: values as variables of the messages,
            // fields with their labels
            for (id, list) in found.iter_mut() {
                for p in list.iter_mut() {
                    let Some((_, chain, merged)) = p.provider.take() else {
                        continue;
                    };
                    let Some((given, st)) = provided.get(&(p.entry.type_name.clone(), *id)) else {
                        continue;
                    };
                    p.entry.provider = Some(st.clone());
                    let Some(given) = given else { continue };
                    let names: Vec<&str> = chain.iter().map(String::as_str).collect();
                    if !given.values.is_empty() {
                        let mut merged = merged;
                        merged.extend(given.values.clone());
                        p.entry.display_name = self
                            .i18n
                            .names_in(aspect, lang, &p.entry.type_name, &merged)
                            .0;
                        p.entry.description =
                            self.i18n.view_description(aspect, lang, &names, &merged);
                    }
                    p.entry.fields = given
                        .fields
                        .iter()
                        .map(|(k, v)| Field {
                            key: k.clone(),
                            label: self
                                .i18n
                                .field_label(aspect, lang, &names, k)
                                .unwrap_or_else(|| k.clone()),
                            value: v.clone(),
                        })
                        .collect();
                }
            }
        }
        // the views: per view one query over all objects that name it
        let mut visible: HashSet<(String, Uuid)> = HashSet::new();
        for (a, a_ids) in &asked {
            for id in self.shown_in(c, ctx, a, a_ids).await? {
                visible.insert((a.clone(), id));
            }
        }
        let mut out = DefaultViews {
            objects: vec![],
            missing: vec![],
        };
        for id in order {
            let Some(list) = found.remove(&id) else {
                out.missing.push(id);
                continue;
            };
            let mut entries: Vec<Entry> = list
                .into_iter()
                .map(|p| {
                    let mut e = p.entry;
                    e.views = p
                        .views
                        .into_iter()
                        .filter(|v| visible.contains(&(v.clone(), id)))
                        .map(|v| ViewLink {
                            label: self.aspect_display(&v, lang),
                            node: format!("o:{id}"),
                            href: format!("#a={v}&n=o:{id}"),
                            aspect: v,
                        })
                        .collect();
                    e
                })
                .collect();
            entries.sort_by(|a, b| {
                b.icon_weight
                    .cmp(&a.icon_weight)
                    .then_with(|| a.type_name.cmp(&b.type_name))
            });
            out.objects.push(ObjectEntries { id, entries });
        }
        Ok(out)
    }

    /// Run the view providers: per (provider, type) one call with the objects not cached, in the
    /// caller's identity, all of them within [`PROVIDER_BUDGET`] and at most
    /// [`provider_slots`] at once in the process. Per (type, object) what was given (`None` when
    /// the provider failed or ran out of time) and how the provider did.
    async fn run_providers(
        &self,
        caller: &Ctx,
        seq: i64,
        groups: BTreeMap<(String, String), Vec<(Uuid, Map<String, Value>)>>,
        aspect: Option<&str>,
        lang: &str,
    ) -> Result<HashMap<(String, Uuid), (Option<Provided>, ProviderState)>> {
        let mut provided = HashMap::new();
        let rights = rights_print(caller);
        let key = |op: &str, t: &str, id: Uuid| CacheKey {
            tenant: caller.tenant,
            account: caller.me(),
            seq,
            rights,
            hidden: caller.show_hidden,
            requested: caller.requested,
            lang: lang.to_string(),
            aspect: aspect.map(str::to_string),
            op: op.to_string(),
            type_name: t.to_string(),
            id,
        };
        let deadline = Instant::now() + PROVIDER_BUDGET;
        let runner = self.order_runner();
        for ((op, t), objs) in groups {
            let state = |state: &'static str,
                         cached: bool,
                         error: Option<String>,
                         module_error: Option<String>| ProviderState {
                op: op.clone(),
                state,
                cached,
                error,
                module_error,
            };
            let mut misses = vec![];
            for (id, merged) in objs {
                match self.view_cache.get(&key(&op, &t, id)) {
                    Some(Cached::Answer(p)) => {
                        provided.insert((t.clone(), id), (Some(p), state("ok", true, None, None)));
                    }
                    Some(Cached::Failed {
                        state: st,
                        error,
                        module_error,
                    }) => {
                        provided.insert(
                            (t.clone(), id),
                            (None, state(st, true, Some(error), module_error)),
                        );
                    }
                    None => misses.push((id, merged)),
                }
            }
            if misses.is_empty() {
                continue;
            }
            let asked: HashSet<Uuid> = misses.iter().map(|(id, _)| *id).collect();
            // large attribute values stay out of what the provider gets
            let objects: Vec<Value> = misses
                .iter()
                .map(|(id, m)| {
                    let small: Map<String, Value> = m
                        .iter()
                        .filter(|(_, v)| v.to_string().len() <= MAX_PROVIDER_INPUT_VALUE)
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    serde_json::json!({ "id": id, "values": small })
                })
                .collect();
            let params = serde_json::json!({ "type": t, "lang": lang, "aspect": aspect, "objects": objects });
            let left = deadline.saturating_duration_since(Instant::now());
            // (state, kernel error, the module's own error id, detail for the log, keep it)
            type Failure = (&'static str, String, Option<String>, String, bool);
            let fail = |st: &'static str, id: &str, detail: String, keep: bool| -> Failure {
                (st, id.to_string(), None, detail, keep)
            };
            let outcome: std::result::Result<HashMap<Uuid, Provided>, Failure> = if left.is_zero() {
                Err(fail(
                    "timeout",
                    "defaultView.provider_budget",
                    "the time of the request's view providers was used up".into(),
                    false,
                ))
            } else if params.to_string().len() > MAX_PROVIDER_INPUT {
                Err(fail(
                    "failed",
                    "defaultView.provider_input_too_large",
                    format!("the input is larger than {MAX_PROVIDER_INPUT} bytes"),
                    false,
                ))
            } else if let Some(r) = &runner {
                // a slot of the process, waited for within the budget
                match tokio::time::timeout(left, self.provider_slots.clone().acquire_owned()).await
                {
                    Err(_) | Ok(Err(_)) => Err(fail(
                        "timeout",
                        "defaultView.provider_busy",
                        "no slot for view providers became free in time".into(),
                        false,
                    )),
                    Ok(Ok(_slot)) => {
                        let left = deadline
                            .saturating_duration_since(Instant::now())
                            .max(Duration::from_millis(1));
                        // the runtime keeps the budget itself; this is the guard around it
                        match tokio::time::timeout(
                            left + Duration::from_millis(250),
                            r.provide_view(self, caller, &op, params, left),
                        )
                        .await
                        {
                            Err(_) => Err(fail(
                                "timeout",
                                "module.timeout",
                                "the view provider did not answer in time".into(),
                                true,
                            )),
                            Ok(Err(e)) if e.error_id == "module.timeout" => Err(fail(
                                "timeout",
                                "module.timeout",
                                e.description.clone(),
                                true,
                            )),
                            Ok(Err(e)) => {
                                let module_error = e
                                    .params
                                    .get("moduleError")
                                    .and_then(Value::as_str)
                                    .map(module_error_id);
                                let detail = e
                                    .params
                                    .get("detail")
                                    .and_then(Value::as_str)
                                    .map_or_else(|| e.description.clone(), str::to_string);
                                Err(("failed", e.error_id.clone(), module_error, detail, true))
                            }
                            Ok(Ok(v)) => parse_provided(&v, &asked).map_err(|d| {
                                fail("failed", "defaultView.provider_bad_answer", d, true)
                            }),
                        }
                    }
                }
            } else {
                Err(fail(
                    "failed",
                    "module.no_runtime",
                    "no module code runs on this server".into(),
                    true,
                ))
            };
            match outcome {
                Ok(mut answers) => {
                    for id in asked {
                        let p = answers.remove(&id).unwrap_or_default();
                        self.view_cache
                            .put(key(&op, &t, id), Cached::Answer(p.clone()));
                        provided.insert((t.clone(), id), (Some(p), state("ok", false, None, None)));
                    }
                }
                Err((st, error_id, module_error, detail, keep)) => {
                    tracing::warn!(tenant = %caller.tenant, provider = %op, type_name = %t, error = %error_id, module_error = ?module_error, detail = %detail, "view provider failed; the declared default view is shown");
                    for id in asked {
                        // a provider that ran and failed is not asked again for a while
                        if keep {
                            self.view_cache.put(
                                key(&op, &t, id),
                                Cached::Failed {
                                    state: st,
                                    error: error_id.clone(),
                                    module_error: module_error.clone(),
                                },
                            );
                        }
                        provided.insert(
                            (t.clone(), id),
                            (
                                None,
                                state(st, false, Some(error_id.clone()), module_error.clone()),
                            ),
                        );
                    }
                }
            }
        }
        Ok(provided)
    }

    /// The icon of a type's default view: the aspect's icon for the type (or a supertype) when
    /// asked in an aspect that names one, else the one `iconRule` picks by the attribute's value,
    /// else the default icon of the declaring type's module.
    fn icon_of(
        &self,
        aspect: Option<&str>,
        t: &str,
        owner: &str,
        dv: &i3cm_core::catalog::DefaultViewDef,
        attrs: &Map<String, Value>,
    ) -> String {
        let url = |module: &str, file: &str| format!("/v1/ui/modules/{module}/icons/{file}");
        if let Some(a) = aspect.and_then(|a| self.model.aspect(a)) {
            if let Some(f) = self
                .model
                .ancestors(t)
                .iter()
                .find_map(|x| a.icons.get(&x.name))
            {
                return url(Model::module_of(&a.name), f);
            }
        }
        let file = dv
            .icon_rule
            .as_ref()
            .and_then(|r| {
                attrs
                    .get(&r.attr)
                    .and_then(Value::as_str)
                    .and_then(|v| r.map.get(v))
            })
            .unwrap_or(&dv.icon);
        url(Model::module_of(owner), file)
    }

    /// The objects of `ids` that aspect `a` would show the caller as nodes: carrying its entry type
    /// (or a subtype), matching its `entry.where`, readable, not deleted (one query).
    async fn shown_in<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        a: &str,
        ids: &[Uuid],
    ) -> Result<BTreeSet<Uuid>> {
        let Some(def) = self.model.aspect(a) else {
            return Ok(BTreeSet::new());
        };
        let t = &def.entry.type_name;
        let Some(td) = self.model.type_def(t) else {
            return Ok(BTreeSet::new());
        };
        let access = self.access(ctx, Art::Read, t)?;
        if access.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(ids.to_vec())];
        let mut cond = String::new();
        if let Some(w) = &def.entry.filter {
            let f = i3cm_core::paths::filter_in(
                &self.model,
                t,
                w,
                i3cm_core::paths::Origin::Catalog,
                Model::module_of(a),
                &ctx.inactive,
            )?;
            cond = format!(" AND {}", self.filter_sql(&f, t, ctx, &mut params)?);
        }
        // objects asked for by id: a hidden one counts for a caller who may see it hidden
        let by_id;
        let rctx = if ctx.hides && !ctx.show_hidden {
            by_id = Ctx {
                show_hidden: true,
                ..ctx.clone()
            };
            &by_id
        } else {
            ctx
        };
        let rights = self.rights_clause(&access, rctx, &mut params)?;
        let sql = format!(
            "SELECT x.object_id FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.object_id = ANY($2) AND x.valid_to IS NULL AND x.deleted_at IS NULL{cond} AND {rights}",
            type_table(td)
        );
        crate::read::trip();
        Ok(c.query(&sql, &refs(&params))
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_error_id_cannot_pose_as_anything_else() {
        assert_eq!(
            module_error_id("example.provider_refused"),
            "example.provider_refused"
        );
        assert_eq!(module_error_id("ns:op-1"), "ns:op-1");
        assert_eq!(module_error_id(""), "invalid");
        assert_eq!(module_error_id("<script>"), "invalid");
        assert_eq!(module_error_id("a b"), "invalid");
        assert_eq!(
            module_error_id(&"x".repeat(MAX_MODULE_ERROR_ID + 1)),
            "invalid"
        );
    }

    #[test]
    fn providers_get_a_quarter_of_the_pool() {
        assert_eq!(
            (provider_slots(1), provider_slots(16), provider_slots(32)),
            (1, 4, 8)
        );
    }

    #[test]
    fn failures_age_sooner_than_answers_and_count_their_size() {
        let k = CacheKey {
            tenant: Uuid::nil(),
            account: Uuid::nil(),
            seq: 1,
            rights: 0,
            hidden: false,
            requested: true,
            lang: "en".into(),
            aspect: None,
            op: "a:b".into(),
            type_name: "a:T".into(),
            id: Uuid::nil(),
        };
        let f = Cached::Failed {
            state: "failed",
            error: "defaultView.provider_failed".into(),
            module_error: None,
        };
        assert_eq!(f.age(), PROVIDER_FAILURE_AGE);
        let mut values = Map::new();
        values.insert("name".into(), Value::String("x".repeat(1000)));
        let a = Cached::Answer(Provided {
            values,
            fields: vec![],
        });
        assert_eq!(a.age(), PROVIDER_CACHE_AGE);
        assert!(a.size(&k) > 1000 && a.size(&k) > f.size(&k));
        let c = ViewCache::default();
        c.put(k.clone(), f);
        assert!(matches!(c.get(&k), Some(Cached::Failed { .. })));
    }
}

//! Full-text search over objects (`GET /v1/search`).
//!
//! The index `search_doc` holds one row per object, type part and text search configuration of
//! the tenant: a `tsvector` with the display name of the type part (weight A), its attributes
//! marked `@searchable` (weight B, or as marked), its texts (C) and its derived texts (D). It is
//! derived from the current state and written in the transaction of the order that changed it
//! (see [`Store::index_written`]); a rebuild (`reindex-search`, at the first start and after
//! changes of modules or configurations) runs in batches in the background.
//!
//! Rights, deletion and placements are not in the index: a search joins the object's state and
//! checks the rights per type part with the same SQL as the lists.

use crate::Store;
use crate::context::{Ctx, db};
use crate::schema::{col, type_table};
use crate::sql::{Param, refs};
use i3cm_core::catalog::{Art, ValueType};
use i3cm_core::values::{Col, display};
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// At most this many readable index rows per configuration are ranked; with more the answer is
/// ordered by rank within them (`ranked: "partial"`).
pub const RANK_CAP: usize = 10_000;
/// The most terms a query may have.
pub const MAX_TERMS: usize = 32;
/// The text a snippet is cut from, around the first hit.
const SNIPPET_WINDOW: usize = 64 * 1024;
/// Rows with more text than this are built by `i3cm_search_tsv`, which halves texts until the
/// vector fits (a smaller row cannot reach the limit of 1 MiB per `tsvector`).
const BIG_ROW: usize = 128 * 1024;
/// Objects per batch of a rebuild.
pub const REINDEX_BATCH: i64 = 500;
/// The configurations of a tenant without a list of its own, unless `I3CM_SEARCH_CONFIGS` says
/// otherwise.
pub const DEFAULT_CONFIGS: &str = "simple,german_compound";

/// The longest query text (`q`) in bytes.
pub const MAX_QUERY_BYTES: usize = 1024;
/// The longest filter (`where`) in bytes.
pub const MAX_WHERE_BYTES: usize = 4096;

/// The server's default list of configurations (`I3CM_SEARCH_CONFIGS`, comma separated; a list
/// without any name counts as unset).
pub fn default_configs() -> Vec<String> {
    let parse = |raw: &str| {
        let mut out: Vec<String> = vec![];
        for c in raw.split(',').map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty()) {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    };
    let out = std::env::var("I3CM_SEARCH_CONFIGS").map(|v| parse(&v)).unwrap_or_default();
    if out.is_empty() { parse(DEFAULT_CONFIGS) } else { out }
}

/// A configuration name as PostgreSQL knows it: letters, digits and `_`.
fn valid_cfg_name(c: &str) -> bool {
    !c.is_empty() && c.len() <= 63 && c.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

/// The language whose display names go into rows of a configuration: `german*` German,
/// `english` English and so on; `simple` takes the language of the other configurations of the
/// tenant, else the default language.
pub fn lang_of_cfg(cfg: &str, list: &[String]) -> String {
    const LANGS: [(&str, &str); 14] = [
        ("german", "de"),
        ("english", "en"),
        ("french", "fr"),
        ("spanish", "es"),
        ("italian", "it"),
        ("dutch", "nl"),
        ("portuguese", "pt"),
        ("danish", "da"),
        ("swedish", "sv"),
        ("norwegian", "nb"),
        ("finnish", "fi"),
        ("russian", "ru"),
        ("turkish", "tr"),
        ("hungarian", "hu"),
    ];
    let of = |c: &str| LANGS.iter().find(|(p, _)| c.starts_with(p)).map(|(_, l)| l.to_string());
    if cfg == "simple" {
        return list
            .iter()
            .filter(|c| c.as_str() != "simple")
            .find_map(|c| of(c))
            .unwrap_or_else(|| i3cm_core::i18n::DEFAULT_LANG.to_string());
    }
    of(cfg).unwrap_or_else(|| i3cm_core::i18n::DEFAULT_LANG.to_string())
}

/// One character case-folded the way `grep -i` compares (simple case folding): its uppercase,
/// lowercased, when that is a single character (`K` (Kelvin) and `k`, `ſ` and `s`, `ς` and `σ`
/// meet), else its lowercase (`ß` stays `ß`).
fn fold_char(c: char, out: &mut String) {
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(u), None) => out.extend(u.to_lowercase()),
        _ => out.extend(c.to_lowercase()),
    }
}

/// The text a `simple` row is built from: every character that is not a letter or an ASCII digit
/// becomes a space, the rest is case-folded. Its words are then exactly the runs of letters and
/// ASCII digits. Every such character is a word character of `grep -w` (`\w`) as well, so a word
/// `grep -w` finds between two non-word characters is a word of the index (addresses, paths,
/// `foo-bar`, `m²` and `CO₂` included); characters such as `²` or `½`, which are not word
/// characters for `grep`, split words here too.
pub fn simple_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_alphabetic() || c.is_ascii_digit() {
            fold_char(c, &mut out);
        } else {
            out.push(' ');
        }
    }
    out
}

/// Whether `grep -w` with this pattern may ask the index: one word of letters and ASCII digits
/// (the same test as `grep`'s).
pub fn index_word(p: &str) -> bool {
    i3cm_tools::is_word(p)
}

/// The terms of a query for the term limit: its words as the rows split them (`a/b/c` is three,
/// a quoted phrase one per word), without `or`.
pub fn count_terms(q: &str) -> usize {
    simple_text(q).split_whitespace().filter(|w| *w != "or").count()
}

/// A query in web search syntax rewritten for `simple` rows: words inside a term are split as the
/// rows are (`foo-bar` becomes the phrase `"foo bar"`), folded; quotes, `-` and `or` stay.
pub fn simple_query(q: &str) -> String {
    let mut out: Vec<String> = vec![];
    let mut rest = q;
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let neg = rest.starts_with("-\"") || (rest.starts_with('-') && rest.len() > 1 && !rest[1..].starts_with(char::is_whitespace));
        let body = if neg { &rest[1..] } else { rest };
        let (term, next, quoted) = if let Some(b) = body.strip_prefix('"') {
            match b.find('"') {
                Some(i) => (&b[..i], &b[i + 1..], true),
                None => (b, "", true),
            }
        } else {
            let i = body.find(char::is_whitespace).unwrap_or(body.len());
            (&body[..i], &body[i..], false)
        };
        rest = next;
        if !quoted && !neg && term.eq_ignore_ascii_case("or") {
            out.push("or".into());
            continue;
        }
        let words = simple_text(term);
        let words: Vec<&str> = words.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let t = if words.len() > 1 || quoted { format!("\"{}\"", words.join(" ")) } else { words[0].to_string() };
        out.push(if neg { format!("-{t}") } else { t });
    }
    out.join(" ")
}

/// What a search asks for.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    pub q: String,
    /// Types (supertypes stand for their subtypes); empty: all.
    pub types: Vec<String>,
    /// Only objects placed in this room or below.
    pub room: Option<Uuid>,
    /// A filter in the language of the lists over the one type in `types`.
    pub where_: Option<String>,
    /// One configuration instead of all of the tenant.
    pub cfg: Option<String>,
    pub limit: i64,
    /// The page marker of the previous answer (`I3cm-Next`).
    pub after: Option<String>,
    /// The last word is a prefix (search while typing).
    pub prefix: bool,
    /// Also the index rows of types without a default view (without it they do not count), and
    /// their entries in the general view in `defaultViews`.
    pub all: bool,
    /// The hits carry `defaultViews` (the API); module code searches without them.
    pub views: bool,
    /// The default views as declared: their view providers do not run (`views=declared`).
    pub declared: bool,
}

impl SearchQuery {
    /// The request of module code (WIT `search`): JSON `{"q", "types": [..], "room", "where",
    /// "cfg", "limit", "after", "prefix", "all"}`, the parameters of `GET /v1/search`. Module code
    /// finds the types without a default view too unless it sends `"all": false`, and its hits
    /// carry no `defaultViews`.
    pub fn from_json(text: &str) -> Result<SearchQuery> {
        let v: Value =
            serde_json::from_str(text).map_err(|e| BaseError::invalid("search.bad_request", format!("the request is not JSON: {e}")))?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string).filter(|x| !x.trim().is_empty());
        let types = match v.get("types") {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            Some(Value::String(t)) => t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
            _ => vec![],
        };
        let room = match s("room") {
            None => None,
            Some(x) => Some(
                Uuid::parse_str(x.trim()).map_err(|_| BaseError::invalid("object.bad_id", "room is not a UUID").with("room", x.clone()))?,
            ),
        };
        let limit = v.get("limit").and_then(Value::as_i64).unwrap_or(20);
        if !(1..=100).contains(&limit) {
            return Err(BaseError::invalid("value.out_of_range", "limit is 1 to 100").with("limit", limit));
        }
        Ok(SearchQuery {
            q: s("q").unwrap_or_default(),
            types,
            room,
            where_: s("where"),
            cfg: s("cfg"),
            limit,
            after: s("after"),
            prefix: v.get("prefix").and_then(Value::as_bool).unwrap_or(false),
            all: v.get("all").and_then(Value::as_bool).unwrap_or(true),
            views: false,
            declared: false,
        })
    }
}

/// The search slot of a listing: the words of `q` (checked like a search), `prefix`, and the
/// configurations of the tenant. See [`Store::text_match`].
#[derive(Debug, Clone)]
pub struct TextMatch {
    q: String,
    prefix: bool,
    cfgs: Vec<String>,
}

/// An answer of the search: the JSON body and the marker of the next page.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub body: Value,
    pub next: Option<String>,
}

/// A row to write: object, type part, configuration and the texts per weight.
struct Row {
    object: Uuid,
    type_name: String,
    cfg: String,
    w: [String; 4],
    txn: i64,
}

/// The state of the index of a tenant: complete, or the first build is running (with progress);
/// `rebuilding` while another rebuild is open (after a module upgrade or changed configurations),
/// whose objects may not be found as they are until it is done.
#[derive(Debug, Clone, Copy)]
pub struct IndexState {
    pub complete: bool,
    pub progress: Option<f64>,
    pub rebuilding: bool,
}

impl Store {
    /// Whether an update of attribute `attr` of type part `t` changes what the index holds: it is
    /// searchable, or a display name uses it.
    pub(crate) fn search_relevant(&self, t: &str, attr: &str) -> bool {
        self.name_vars.contains(attr)
            || self.model.type_def(t).is_some_and(|d| d.attributes.iter().any(|a| a.name == attr && a.searchable.is_some()))
    }

    /// The configurations a tenant's rows are built with: its list (or the default) with
    /// `german_compound` replaced by `german` while the dictionary is missing, and without names
    /// PostgreSQL does not know (`simple` when none is left); plus a warning for each
    /// replacement. So a wrong name in `I3CM_SEARCH_CONFIGS` or a configuration dropped from the
    /// database never makes writes fail.
    pub fn effective_configs(&self, list: &[String]) -> (Vec<String>, Vec<Value>) {
        let mut out: Vec<String> = vec![];
        let mut warnings = vec![];
        for c in list {
            let e = if c == "german_compound" && !self.compound { "german".to_string() } else { c.clone() };
            if !valid_cfg_name(&e) || (!self.ts_configs.is_empty() && !self.ts_configs.contains(&e)) {
                warnings.push(json!({"id": "config.unknown", "config": c,
                    "description": "PostgreSQL does not know this text search configuration; it is left out",
                    "hint": "correct I3CM_SEARCH_CONFIGS or the tenant's list (PUT /v1/tenant/search-configs)"}));
                continue;
            }
            if e != *c {
                warnings.push(json!({"id": "config.fallback", "config": c, "used": e,
                    "description": "the dictionary for splitting compound words is not installed; the configuration german is used instead",
                    "hint": "install the dictionary files de_de.dict and de_de.affix into the tsearch_data directory of PostgreSQL and restart the server"}));
            }
            if !out.contains(&e) {
                out.push(e);
            }
        }
        if out.is_empty() {
            out.push("simple".to_string());
        }
        (out, warnings)
    }

    /// The text search configurations PostgreSQL knows (empty when they cannot be read).
    pub(crate) async fn known_ts_configs(&self) -> BTreeSet<String> {
        let rows = match self.client().await {
            Ok(c) => {
                c.query("SELECT cfgname::text FROM pg_ts_config", &[]).await.map(|r| r.iter().map(|r| r.get::<_, String>(0)).collect())
            }
            Err(_) => return BTreeSet::new(),
        };
        rows.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the text search configurations of PostgreSQL could not be read");
            BTreeSet::new()
        })
    }

    /// At the start: the warnings for the server's default list (`I3CM_SEARCH_CONFIGS`), such as
    /// a name PostgreSQL does not know; the index is built without it.
    pub fn default_config_warnings(&self) -> Vec<Value> {
        self.effective_configs(&default_configs()).1
    }

    /// The tenant's list of configurations (from the context, else from the database).
    async fn configs_of<C: GenericClient>(&self, c: &C, ctx: &Ctx) -> Result<Vec<String>> {
        if let Some(l) = &ctx.search_configs {
            return Ok(l.clone());
        }
        self.tenant_configs(c, ctx.tenant).await
    }

    async fn tenant_configs<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<Vec<String>> {
        let l: Option<Vec<String>> =
            c.query_opt("SELECT search_configs FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.and_then(|r| r.get(0));
        Ok(l.unwrap_or_else(default_configs))
    }

    /// Rewrite the index rows of the objects an order changed, from its end state, inside its
    /// transaction. Rows of type parts the objects no longer carry go (detached types).
    pub(crate) async fn index_written<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        ids: &BTreeSet<Uuid>,
        detached: &BTreeSet<Uuid>,
        txn: i64,
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let list = self.configs_of(c, ctx).await?;
        let (cfgs, _) = self.effective_configs(&list);
        let ids: Vec<Uuid> = ids.iter().copied().collect();
        let versions: HashMap<Uuid, i64> = ids.iter().map(|i| (*i, txn)).collect();
        let prune: Vec<Uuid> = ids.iter().copied().filter(|i| detached.contains(i)).collect();
        self.index_objects(c, ctx.tenant, &cfgs, &ids, &versions, &prune).await
    }

    /// Build and write the rows of `ids` for `cfgs`, each with the version in `versions`: a row
    /// is only written over one of the same or an older version, so an order or rebuild that read
    /// an older state never overwrites a newer one. For the objects in `prune`, rows of other
    /// type parts or configurations go (up to their version).
    pub(crate) async fn index_objects<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        cfgs: &[String],
        ids: &[Uuid],
        versions: &HashMap<Uuid, i64>,
        prune: &[Uuid],
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let ids_v = ids.to_vec();
        // the current type parts (a deleted object keeps its rows: the search leaves it out)
        let rows = c
            .query("SELECT object_id, type_name FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NULL", &[&tenant, &ids_v])
            .await
            .map_err(db)?;
        let mut attached: HashMap<Uuid, BTreeSet<String>> = HashMap::new();
        for r in rows {
            let t: String = r.get(1);
            if self.model.type_def(&t).is_some() {
                attached.entry(r.get(0)).or_default().insert(t);
            }
        }
        let parts: HashMap<Uuid, BTreeSet<String>> = attached.iter().map(|(id, set)| (*id, self.model.table_types(set))).collect();
        // attributes per type part that has any (names and searchable values)
        let mut attrs: HashMap<(Uuid, String), Map<String, Value>> = HashMap::new();
        let mut by_type: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for (id, set) in &parts {
            for t in set {
                by_type.entry(t.clone()).or_default().push(*id);
            }
        }
        for (t, objs) in &by_type {
            let Some(def) = self.model.type_def(t) else { continue };
            if def.attributes.is_empty() {
                continue;
            }
            let cols: Vec<String> = def
                .attributes
                .iter()
                .map(|a| match Col::of(&a.vt) {
                    Col::Num if !a.list => format!("{}::text AS {}", col(&a.name), col(&a.name)),
                    _ => col(&a.name),
                })
                .collect();
            let sql = format!(
                "SELECT object_id, to_jsonb(x) - 'object_id' FROM (SELECT object_id, {} FROM {} WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NULL) x",
                cols.join(","),
                type_table(def)
            );
            for r in c.query(&sql, &[&tenant, objs]).await.map_err(db)? {
                let v: Value = r.get(1);
                let mut m = v.as_object().cloned().unwrap_or_default();
                m.retain(|_, v| !v.is_null());
                attrs.insert((r.get(0), t.clone()), m);
            }
        }
        // texts of the objects whose parts declare any
        let with_texts: Vec<Uuid> = parts
            .iter()
            .filter(|(_, set)| set.iter().any(|t| self.model.type_def(t).is_some_and(|d| !d.text_types.is_empty())))
            .map(|(id, _)| *id)
            .collect();
        let mut texts: HashMap<Uuid, Vec<(String, String)>> = HashMap::new();
        if !with_texts.is_empty() {
            for r in c
                .query("SELECT object_id, text_type, content FROM text_part WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL ORDER BY text_type", &[&tenant, &with_texts])
                .await
                .map_err(db)?
            {
                texts.entry(r.get(0)).or_default().push((r.get(1), r.get(2)));
            }
        }
        let mut out: Vec<Row> = vec![];
        for id in ids {
            let Some(set) = parts.get(id) else { continue };
            let txn = versions.get(id).copied().unwrap_or(0);
            for t in set {
                let def = self.model.require_type(t)?;
                // the name may use attributes of the part and of its supertypes
                let mut all = Map::new();
                for a in self.model.ancestors(t) {
                    if let Some(m) = attrs.get(&(*id, a.name.clone())) {
                        for (k, v) in m {
                            all.entry(k.clone()).or_insert(v.clone());
                        }
                    }
                    for x in &a.attributes {
                        all.entry(x.name.clone()).or_insert_with(|| Value::String(String::new()));
                    }
                }
                let own = attrs.get(&(*id, t.clone()));
                let mine: Vec<&(String, String)> = texts
                    .get(id)
                    .map(|v| v.iter().filter(|(tt, _)| self.model.text_type(tt).is_some_and(|d| d.owner == *t && d.search)).collect())
                    .unwrap_or_default();
                for cfg in cfgs {
                    let lang = lang_of_cfg(cfg, cfgs);
                    let mut w: [String; 4] = Default::default();
                    w[0] = self.i18n.name_or_default(&lang, t, &all).unwrap_or_default();
                    for a in def.attributes.iter().filter(|a| a.searchable.is_some()) {
                        let Some(v) = own.and_then(|m| m.get(&a.name)) else { continue };
                        let text = match &a.vt {
                            ValueType::Enum { .. } => {
                                let vals: Vec<String> = match v {
                                    Value::Array(xs) => xs.iter().map(display).collect(),
                                    x => vec![display(x)],
                                };
                                vals.iter()
                                    .map(|x| self.i18n.enum_label(&lang, t, &a.name, x).unwrap_or_else(|| x.clone()))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            }
                            _ => display(v),
                        };
                        let k = match a.searchable.as_deref() {
                            Some("A") => 0,
                            Some("C") => 2,
                            Some("D") => 3,
                            _ => 1,
                        };
                        if !w[k].is_empty() {
                            w[k].push('\n');
                        }
                        w[k].push_str(&text);
                    }
                    for (tt, content) in &mine {
                        let k = if self.model.text_type(tt).is_some_and(|d| d.derived) { 3 } else { 2 };
                        if !w[k].is_empty() {
                            w[k].push_str("\n\n");
                        }
                        w[k].push_str(content);
                    }
                    if cfg == "simple" {
                        for x in w.iter_mut() {
                            *x = simple_text(x);
                        }
                    }
                    out.push(Row { object: *id, type_name: t.clone(), cfg: cfg.clone(), w, txn });
                }
            }
        }
        let (big, small): (Vec<&Row>, Vec<&Row>) = out.iter().partition(|r| r.w.iter().map(|x| x.len()).sum::<usize>() > BIG_ROW);
        for (rows, big) in [(small, false), (big, true)] {
            if rows.is_empty() {
                continue;
            }
            let o: Vec<Uuid> = rows.iter().map(|r| r.object).collect();
            let t: Vec<&str> = rows.iter().map(|r| r.type_name.as_str()).collect();
            let cf: Vec<&str> = rows.iter().map(|r| r.cfg.as_str()).collect();
            let a: Vec<&str> = rows.iter().map(|r| r.w[0].as_str()).collect();
            let b: Vec<&str> = rows.iter().map(|r| r.w[1].as_str()).collect();
            let cc: Vec<&str> = rows.iter().map(|r| r.w[2].as_str()).collect();
            let d: Vec<&str> = rows.iter().map(|r| r.w[3].as_str()).collect();
            let u: Vec<i64> = rows.iter().map(|r| r.txn).collect();
            let (vec, from) = if big {
                ("f.tsv, f.truncated", ", LATERAL i3cm_search_tsv(r.c::regconfig, r.a, r.b, r.cc, r.d) f")
            } else {
                (
                    "setweight(to_tsvector(r.c::regconfig, r.a), 'A') || setweight(to_tsvector(r.c::regconfig, r.b), 'B') || setweight(to_tsvector(r.c::regconfig, r.cc), 'C') || setweight(to_tsvector(r.c::regconfig, r.d), 'D'), false",
                    "",
                )
            };
            let sql = format!(
                "INSERT INTO search_doc AS s (tenant_id, object_id, type, cfg, tsv, truncated, updated_txn) \
                 SELECT $1, r.o, r.t, r.c, {vec}, r.u FROM unnest($2::uuid[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[], $8::text[], $9::int8[]) AS r(o, t, c, a, b, cc, d, u){from} \
                 ON CONFLICT (tenant_id, object_id, type, cfg) DO UPDATE SET tsv=EXCLUDED.tsv, truncated=EXCLUDED.truncated, updated_txn=EXCLUDED.updated_txn \
                 WHERE s.updated_txn <= EXCLUDED.updated_txn"
            );
            c.execute(&sql, &[&tenant, &o, &t, &cf, &a, &b, &cc, &d, &u]).await.map_err(db)?;
        }
        if !prune.is_empty() {
            let keep: Vec<&Row> = out.iter().filter(|r| prune.contains(&r.object)).collect();
            let ko: Vec<Uuid> = keep.iter().map(|r| r.object).collect();
            let kt: Vec<&str> = keep.iter().map(|r| r.type_name.as_str()).collect();
            let kc: Vec<&str> = keep.iter().map(|r| r.cfg.as_str()).collect();
            let po: Vec<Uuid> = prune.to_vec();
            let pv: Vec<i64> = prune.iter().map(|i| versions.get(i).copied().unwrap_or(0)).collect();
            c.execute(
                "DELETE FROM search_doc d USING unnest($2::uuid[], $3::int8[]) AS p(o, v) WHERE d.tenant_id=$1 AND d.object_id=p.o AND d.updated_txn <= p.v \
                 AND NOT EXISTS (SELECT 1 FROM unnest($4::uuid[], $5::text[], $6::text[]) AS k(o, t, c) WHERE k.o=d.object_id AND k.t=d.type AND k.c=d.cfg)",
                &[&tenant, &po, &pv, &ko, &kt, &kc],
            )
            .await
            .map_err(db)?;
        }
        Ok(())
    }

    /* ------------------------------------------------------------------ rebuild */

    /// After a module was activated or synced in a tenant: rebuild the rows of the objects of its
    /// types (display names, searchable attributes, imprinted types). A failure is logged; the
    /// next start or `reindex-search` repeats it.
    pub(crate) async fn reindex_module(&self, tenant: Uuid, module: &str) {
        let types: Vec<String> =
            self.model.catalog.types.iter().filter(|t| i3cm_core::Model::module_of(&t.name) == module).map(|t| t.name.clone()).collect();
        if types.is_empty() {
            return;
        }
        // nothing to rebuild while the tenant has no object of the module's types (a new tenant)
        let any = match self.client().await {
            Ok(c) => c
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM object_type WHERE tenant_id=$1 AND type_name = ANY($2) AND valid_to IS NULL)",
                    &[&tenant, &types],
                )
                .await
                .map(|r| r.get::<_, bool>(0))
                .unwrap_or(true),
            Err(_) => true,
        };
        if !any {
            return;
        }
        if let Err(e) = self.queue_reindex(tenant, Some(types), false, true).await {
            tracing::warn!(tenant = %tenant, module, error = %e.description, "queueing the search index rebuild of a module failed; run reindex-search");
        }
    }

    /// Queue a rebuild of a tenant's index: of all objects (`types` none) or of the objects
    /// carrying one of `types`. An open rebuild of the same scope and configurations goes on
    /// where it stopped, unless `restart`.
    pub async fn queue_reindex(&self, tenant: Uuid, types: Option<Vec<String>>, first: bool, restart: bool) -> Result<()> {
        let c = self.client().await?;
        let list = self.tenant_configs(&**c, tenant).await?;
        let (cfgs, _) = self.effective_configs(&list);
        let scope = match &types {
            None => String::new(),
            Some(t) => {
                let mut t = t.clone();
                t.sort();
                t.join(",")
            }
        };
        c.execute(
            "INSERT INTO search_state (tenant_id, scope, types, configs, first) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (tenant_id, scope) DO UPDATE SET types=EXCLUDED.types, configs=EXCLUDED.configs, first=(search_state.first AND search_state.finished_at IS NULL) OR EXCLUDED.first, \
             cursor=CASE WHEN $6 OR search_state.finished_at IS NOT NULL OR search_state.configs <> EXCLUDED.configs THEN NULL ELSE search_state.cursor END, \
             done=CASE WHEN $6 OR search_state.finished_at IS NOT NULL OR search_state.configs <> EXCLUDED.configs THEN 0 ELSE search_state.done END, \
             total=CASE WHEN $6 OR search_state.finished_at IS NOT NULL OR search_state.configs <> EXCLUDED.configs THEN 0 ELSE search_state.total END, \
             started_at=now(), finished_at=NULL, failures=0, retry_at=NULL, last_error=NULL",
            &[&tenant, &scope, &types, &cfgs, &first, &restart],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// At start: a first build for every tenant that has none (the first start with full-text
    /// search), and a rebuild for every tenant whose rows were built with other configurations
    /// (its list changed, or a dictionary came or went).
    pub async fn schedule_search_builds(&self) -> Result<usize> {
        let c = self.client().await?;
        let rows = c
            .query(
                "SELECT t.id, t.search_configs, (SELECT s.configs FROM search_state s WHERE s.tenant_id=t.id AND s.scope='') FROM tenant t",
                &[],
            )
            .await
            .map_err(db)?;
        drop(c);
        let mut n = 0;
        for r in rows {
            let tenant: Uuid = r.get(0);
            let list: Vec<String> = r.get::<_, Option<Vec<String>>>(1).unwrap_or_else(default_configs);
            let (cfgs, _) = self.effective_configs(&list);
            match r.get::<_, Option<Vec<String>>>(2) {
                None => {
                    self.queue_reindex(tenant, None, true, false).await?;
                    n += 1;
                }
                Some(built) if built != cfgs => {
                    tracing::info!(tenant = %tenant, from = ?built, to = ?cfgs, "search configurations changed: the index of the tenant is rebuilt");
                    self.queue_reindex(tenant, None, false, false).await?;
                    n += 1;
                }
                Some(_) => {}
            }
        }
        Ok(n)
    }

    /// A new tenant starts with a complete index: its root room (written directly, version `txn`)
    /// is indexed here, its other objects as they are written.
    pub(crate) async fn mark_index_built<C: GenericClient>(&self, c: &C, tenant: Uuid, root: Uuid, txn: i64) -> Result<()> {
        let list = self.tenant_configs(c, tenant).await?;
        let (cfgs, _) = self.effective_configs(&list);
        self.index_objects(c, tenant, &cfgs, &[root], &HashMap::from([(root, txn)]), &[]).await?;
        c.execute(
            "INSERT INTO search_state (tenant_id, scope, configs, finished_at) VALUES ($1, '', $2, now()) ON CONFLICT DO NOTHING",
            &[&tenant, &cfgs],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// One batch of an open rebuild (any tenant; another container takes another one). Returns
    /// whether there was one; the cursor moves in the same transaction as the rows, so a rebuild
    /// stopped anywhere goes on from its last batch. A batch that fails is rolled back, logged and
    /// recorded on its rebuild (`failures`, `last_error`), which then waits (5 s, doubled with
    /// each failure, at most 10 minutes) while the others go on, so one rebuild that keeps
    /// failing does not hold up the rest; the step counts as run.
    pub async fn reindex_step(&self) -> Result<bool> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let Some(job) = tx
            .query_opt(
                "SELECT tenant_id, scope, types, configs, cursor, total FROM search_state WHERE finished_at IS NULL AND (retry_at IS NULL OR retry_at <= now()) \
                 ORDER BY first DESC, failures, started_at FOR UPDATE SKIP LOCKED LIMIT 1",
                &[],
            )
            .await
            .map_err(db)?
        else {
            return Ok(false);
        };
        type Job = (Uuid, String, Option<Vec<String>>, Vec<String>, Option<Uuid>, i64);
        let (tenant, scope, types, cfgs, cursor, total): Job = (job.get(0), job.get(1), job.get(2), job.get(3), job.get(4), job.get(5));
        let res = self.reindex_batch(&*tx, tenant, &scope, types.as_deref(), &cfgs, cursor, total).await;
        match res {
            Ok(finished) => {
                tx.commit().await.map_err(db)?;
                if finished {
                    tracing::info!(tenant = %tenant, scope = %scope, "search index rebuilt");
                }
                Ok(true)
            }
            Err(e) => {
                let _ = tx.rollback().await;
                let recorded = c
                    .execute(
                        "UPDATE search_state SET failures=failures+1, retry_at=now() + make_interval(secs => least(600, 5 * power(2, least(failures, 10)))), last_error=$3 \
                         WHERE tenant_id=$1 AND scope=$2",
                        &[&tenant, &scope, &e.description],
                    )
                    .await;
                if let Err(x) = recorded {
                    tracing::warn!(error = %x, "recording a failed search index batch failed");
                }
                tracing::warn!(tenant = %tenant, scope = %scope, error = %e.description, id = %e.error_id, "a batch of a search index rebuild failed; it is retried later, other rebuilds go on");
                Ok(true)
            }
        }
    }

    /// One batch of the rebuild of `tenant` and `scope`, in `tx`; returns whether the rebuild is
    /// finished.
    #[allow(clippy::too_many_arguments)]
    async fn reindex_batch<C: GenericClient>(
        &self,
        tx: &C,
        tenant: Uuid,
        scope: &str,
        types: Option<&[String]>,
        cfgs: &[String],
        cursor: Option<Uuid>,
        total: i64,
    ) -> Result<bool> {
        let from = cursor.unwrap_or(Uuid::nil());
        if cursor.is_none() && total == 0 {
            let n: i64 = match types {
                // objects an open transaction created are not there yet
                None => {
                    tx.query_one(
                        "SELECT count(*) FROM object o WHERE o.tenant_id=$1 \
                         AND NOT EXISTS (SELECT 1 FROM tx_object b WHERE b.tenant_id=o.tenant_id AND b.object_id=o.id AND b.flags & 1 <> 0)",
                        &[&tenant],
                    )
                    .await
                }
                Some(t) => {
                    tx.query_one(
                        "SELECT count(DISTINCT object_id) FROM object_type WHERE tenant_id=$1 AND type_name = ANY($2) AND valid_to IS NULL",
                        &[&tenant, &t],
                    )
                    .await
                }
            }
            .map_err(db)?
            .get(0);
            tx.execute("UPDATE search_state SET total=$3 WHERE tenant_id=$1 AND scope=$2", &[&tenant, &scope, &n]).await.map_err(db)?;
        }
        let ids: Vec<Uuid> = match types {
            // objects an open transaction created are indexed by its end
            None => {
                tx.query(
                    "SELECT o.id FROM object o WHERE o.tenant_id=$1 AND o.id > $2 \
                     AND NOT EXISTS (SELECT 1 FROM tx_object b WHERE b.tenant_id=o.tenant_id AND b.object_id=o.id AND b.flags & 1 <> 0) \
                     ORDER BY o.id LIMIT $3",
                    &[&tenant, &from, &REINDEX_BATCH],
                )
                .await
            }
            Some(t) => {
                tx.query(
                    "SELECT DISTINCT object_id FROM object_type WHERE tenant_id=$1 AND type_name = ANY($2) AND valid_to IS NULL AND object_id > $3 ORDER BY object_id LIMIT $4",
                    &[&tenant, &t, &from, &REINDEX_BATCH],
                )
                .await
            }
        }
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect();
        if ids.is_empty() {
            tx.execute(
                "UPDATE search_state SET finished_at=now(), failures=0, retry_at=NULL, last_error=NULL WHERE tenant_id=$1 AND scope=$2",
                &[&tenant, &scope],
            )
            .await
            .map_err(db)?;
            return Ok(true);
        }
        // the version of each object (and of its rows) before its data is read: a row is
        // written only over one of that version or older, so an order that commits meanwhile
        // keeps its newer row
        let versions: HashMap<Uuid, i64> = tx
            .query(
                "SELECT o.id, greatest(coalesce(o.last_txn, o.created_txn), (SELECT max(d.updated_txn) FROM search_doc d WHERE d.tenant_id=o.tenant_id AND d.object_id=o.id)) \
                 FROM object o WHERE o.tenant_id=$1 AND o.id = ANY($2)",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        self.index_objects(tx, tenant, cfgs, &ids, &versions, &ids).await?;
        let last = *ids.last().expect("not empty");
        tx.execute(
            "UPDATE search_state SET cursor=$3, done=done+$4, failures=0, retry_at=NULL, last_error=NULL WHERE tenant_id=$1 AND scope=$2",
            &[&tenant, &scope, &last, &(ids.len() as i64)],
        )
        .await
        .map_err(db)?;
        Ok(false)
    }

    /// Run open rebuilds until none is left that may run now (a failing one waits, see
    /// [`Store::reindex_step`]).
    pub async fn reindex_all(&self) -> Result<u64> {
        let mut n = 0;
        while self.reindex_step().await? {
            n += 1;
        }
        Ok(n)
    }

    /// Rebuild in the background: every few seconds, all open rebuilds batch by batch.
    pub fn spawn_reindexer(&self) -> tokio::task::JoinHandle<()> {
        let store = self.clone();
        tokio::spawn(async move {
            loop {
                // a stopping process starts no step; a build goes on from its last batch at the
                // next start
                let Some(pass) = store.background_pass() else { return };
                let step = store.reindex_step().await;
                drop(pass);
                match step {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(e) => tracing::warn!(error = %e.description, id = %e.error_id, "search index rebuild step failed; retried"),
                }
                if store.pause(std::time::Duration::from_secs(5)).await {
                    return;
                }
            }
        })
    }

    /// Whether the first build of a tenant's index has finished, else how far it is; whether
    /// another rebuild is open.
    pub async fn index_state<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<IndexState> {
        let rows = c
            .query("SELECT first, done, total FROM search_state WHERE tenant_id=$1 AND finished_at IS NULL", &[&tenant])
            .await
            .map_err(db)?;
        let mut st = IndexState { complete: true, progress: None, rebuilding: false };
        for r in rows {
            let (first, done, total): (bool, i64, i64) = (r.get(0), r.get(1), r.get(2));
            if first {
                let p = if total > 0 { (done as f64 * 100.0 / total as f64).min(99.9) } else { 0.0 };
                st.complete = false;
                st.progress = Some((p * 10.0).round() / 10.0);
            } else {
                st.rebuilding = true;
            }
        }
        Ok(st)
    }

    /// Set the configurations of the caller's tenant (`null`: the server's default); queues a
    /// rebuild with them. Tenant administrators only.
    pub async fn set_search_configs(&self, ctx: &Ctx, list: Option<Vec<String>>) -> Result<Vec<String>> {
        if !ctx.subject.guardian {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found")
                .with("art", "searchConfigs")
                .hint("only a tenant administrator sets the search configurations"));
        }
        let list = match list {
            None => None,
            Some(l) => {
                let mut out: Vec<String> = vec![];
                for c in l.iter().map(|c| c.trim().to_lowercase()) {
                    if !valid_cfg_name(&c) {
                        return Err(BaseError::invalid("search.unknown_config", "not a text search configuration").with("config", c));
                    }
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
                if out.is_empty() || out.len() > 4 {
                    return Err(BaseError::invalid("search.bad_configs", "between one and four configurations")
                        .hint("for example [\"simple\", \"german_compound\"]"));
                }
                Some(out)
            }
        };
        let c = self.client().await?;
        for cfg in list.iter().flatten() {
            let known: bool = c.query_one("SELECT EXISTS (SELECT 1 FROM pg_ts_config WHERE cfgname=$1)", &[cfg]).await.map_err(db)?.get(0);
            if !known && cfg != "german_compound" {
                return Err(BaseError::invalid("search.unknown_config", "PostgreSQL does not know this text search configuration")
                    .with("config", cfg.clone())
                    .hint("use a configuration PostgreSQL has: simple and the language configurations such as german or english always exist, others the operator installs"));
            }
        }
        drop(c);
        let mut sess = self.begin(ctx, &crate::session::Audit { module: None, function: Some("searchConfigs".into()), tool: None }).await?;
        // the settings object of the tenant, and the column derived from it (a tenant without
        // its object yet: the column alone)
        let v = list.as_ref().map(|l| serde_json::json!(l)).unwrap_or(serde_json::Value::Null);
        if !crate::tenant_settings::write_in(
            &mut sess,
            &self.model,
            ctx.tenant,
            ctx.me(),
            crate::credentials::values([("searchConfigs", v)]),
        )
        .await?
        {
            sess.client().execute("UPDATE tenant SET search_configs=$2 WHERE id=$1", &[&ctx.tenant, &list]).await.map_err(db)?;
        }
        sess.mark_wrote();
        let shown = list.as_ref().map(|l| l.join(",")).unwrap_or_default();
        sess.audit(ctx, 0, None, Some("searchConfigs"), "tenant.search_configs", Some(&shown)).await?;
        let mut cx = ctx.clone();
        sess.finish(self, &mut cx, true).await?;
        let effective = list.clone().unwrap_or_else(default_configs);
        self.queue_reindex(ctx.tenant, None, false, true).await?;
        Ok(effective)
    }

    /* ------------------------------------------------------------------- search */

    /// Search the objects the caller may read (`GET /v1/search`).
    pub async fn search(&self, ctx: &Ctx, q: &SearchQuery, lang: &str) -> Result<SearchResult> {
        let c = self.client().await?;
        self.search_on(&**c, ctx, q, lang).await
    }

    /// The search is available, and the query text (trimmed, not empty) keeps the limits of the
    /// search: its length and its number of terms.
    fn check_query(&self, text: &str) -> Result<()> {
        if !self.search_ok {
            return Err(BaseError::new(
                ErrorKind::Unavailable,
                "search.unavailable",
                "the full-text search needs the PostgreSQL extension btree_gin",
            )
            .hint(
                "run CREATE EXTENSION btree_gin in the database (it comes with the contrib modules of PostgreSQL) and restart the server",
            ));
        }
        if text.is_empty() {
            return Err(BaseError::invalid("search.missing_query", "the search needs words in `q`").hint("for example q=invoice"));
        }
        if text.len() > MAX_QUERY_BYTES {
            return Err(BaseError::invalid("search.query_too_long", "the query is too long")
                .with("bytes", text.len() as i64)
                .with("limit", MAX_QUERY_BYTES as i64)
                .hint("search with fewer words"));
        }
        let terms = count_terms(text);
        if terms > MAX_TERMS {
            return Err(BaseError::invalid("search.too_many_terms", "the query has too many terms")
                .with("terms", terms as i64)
                .with("limit", MAX_TERMS as i64)
                .hint("search with fewer words"));
        }
        Ok(())
    }

    /// The search slot of a listing (`q` and `prefix` on a list route): `None` without words
    /// (absent or blank `q`: the listing is as without it), else the checked query with the
    /// configurations of the tenant.
    pub async fn text_match<C: GenericClient>(&self, c: &C, ctx: &Ctx, q: Option<&str>, prefix: bool) -> Result<Option<TextMatch>> {
        let Some(text) = q.map(str::trim).filter(|t| !t.is_empty()) else { return Ok(None) };
        self.check_query(text)?;
        let list = self.configs_of(c, ctx).await?;
        let (cfgs, _) = self.effective_configs(&list);
        Ok(Some(TextMatch { q: text.to_string(), prefix, cfgs }))
    }

    /// The condition that the search slot finds the object `id` (an SQL expression of the outer
    /// query, such as `x.object_id`): an index row of that object matches the words, in a type
    /// part the caller may read (any type of an active module, with or without a default view),
    /// and the object is not deleted. A correlated `EXISTS`: each candidate of the list is looked
    /// up by its key, the matches of the whole tenant are never collected. `$1` is the tenant.
    pub(crate) fn text_match_cond(&self, ctx: &Ctx, m: &TextMatch, id: &str, params: &mut Vec<Param>) -> Result<String> {
        let mut groups: Vec<(crate::rights::Access, Vec<String>)> = vec![];
        for t in self.model.catalog.types.iter().map(|t| &t.name).filter(|t| !ctx.inactive.contains(i3cm_core::Model::module_of(t))) {
            let a = self.access(ctx, Art::Read, t)?;
            if a.is_empty() {
                continue;
            }
            match groups.iter_mut().find(|(g, _)| g.sets == a.sets && g.own_rooms == a.own_rooms && g.wholes == a.wholes) {
                Some((_, ts)) => ts.push(t.clone()),
                None => groups.push((a, vec![t.clone()])),
            }
        }
        if groups.is_empty() || m.cfgs.is_empty() {
            return Ok("false".to_string());
        }
        let mut tqs: Vec<(String, String)> = vec![];
        for cfg in &m.cfgs {
            params.push(Box::new(cfg.clone()));
            let cp = params.len();
            tqs.push((cfg.clone(), self.tsquery_sql(params, cp, cfg, &m.q, m.prefix)));
        }
        let mut branches = vec![];
        for (a, ts) in &groups {
            params.push(Box::new(ts.clone()));
            let tp = params.len();
            // the rights clauses read the row as `x`: the outer id comes in through `VALUES`,
            // which (not lateral) sees the outer query, not the `x` of this branch
            let rights = self.rights_clause(a, ctx, params)?;
            for (cfg, tq) in &tqs {
                branches.push(format!(
                    "SELECT 1 FROM (VALUES ({id})) o(oid) JOIN search_doc x ON x.tenant_id=$1 AND x.object_id=o.oid \
                     JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE x.cfg='{}' AND x.type = ANY(${tp}) AND x.tsv @@ {tq} AND {rights}",
                    cfg.replace('\'', "''")
                ));
            }
        }
        Ok(format!("EXISTS ({})", branches.join(" UNION ALL ")))
    }

    /// Which of `ids` a search slot finds (see [`Store::text_match_cond`]).
    pub(crate) async fn text_matching<C: GenericClient>(&self, c: &C, ctx: &Ctx, m: &TextMatch, ids: &[Uuid]) -> Result<HashSet<Uuid>> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(ids.to_vec())];
        let cond = self.text_match_cond(ctx, m, "u.id", &mut params)?;
        crate::read::trip();
        Ok(c.query(&format!("SELECT u.id FROM unnest($2::uuid[]) u(id) WHERE {cond}"), &refs(&params))
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect())
    }

    /// As `search`, on a given connection (module code: the open order's; what the order wrote
    /// is in the index only after its commit).
    pub async fn search_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, q: &SearchQuery, lang: &str) -> Result<SearchResult> {
        let text = q.q.trim();
        self.check_query(text)?;
        if q.where_.as_deref().is_some_and(|w| w.len() > MAX_WHERE_BYTES) {
            return Err(BaseError::invalid("search.where_too_long", "the filter is too long")
                .with("limit", MAX_WHERE_BYTES as i64)
                .hint("filter with fewer conditions"));
        }
        let limit = q.limit.clamp(1, 100);
        let list = self.configs_of(c, ctx).await?;
        let (all, mut warnings) = self.effective_configs(&list);
        let cfgs: Vec<String> = match &q.cfg {
            None => all,
            Some(want) => {
                let (e, w) = self.effective_configs(std::slice::from_ref(want));
                if (!list.contains(want) && !all.contains(want)) || w.iter().any(|x| x["id"] == "config.unknown") {
                    return Err(BaseError::invalid("search.unknown_config", "the tenant does not search with this configuration")
                        .with("config", want.clone())
                        .with("configs", list.clone()));
                }
                warnings.retain(|w| w.get("config").and_then(Value::as_str) == Some(want.as_str()));
                e
            }
        };
        // `where`: checked against each type named; a type it does not fit is left out (with a
        // warning), none fitting is the error of the first
        let where_ = q.where_.as_deref().map(str::trim).filter(|w| !w.is_empty());
        let mut filtered: Vec<(String, i3cm_core::paths::Filter)> = vec![];
        if let Some(w) = where_ {
            if q.types.is_empty() {
                return Err(BaseError::invalid(
                    "search.where_needs_type",
                    "`where` filters the attributes of the types named: name them in `types`",
                )
                .hint("for example types=wiki:Page&where=status = 'open'"));
            }
            let mut first_err = None;
            let mut skipped: Vec<String> = vec![];
            for t in &q.types {
                self.model.require_type(t)?;
                match i3cm_core::paths::filter_in(
                    &self.model,
                    t,
                    w,
                    i3cm_core::paths::Origin::Query,
                    i3cm_core::Model::module_of(t),
                    &ctx.inactive,
                ) {
                    Ok(f) => filtered.push((t.clone(), f)),
                    Err(e) => {
                        first_err.get_or_insert(e);
                        skipped.push(t.clone());
                    }
                }
            }
            if let Some(e) = first_err.filter(|_| filtered.is_empty()) {
                return Err(e);
            }
            if !skipped.is_empty() {
                warnings.push(json!({
                    "id": "search.where_skipped",
                    "types": skipped,
                    "description": "the filter does not fit these types: they are left out of the search",
                    "hint": "search them without `where`, or with a filter that fits them",
                }));
            }
        }
        let named: Vec<String> = if where_.is_some() { filtered.iter().map(|(t, _)| t.clone()).collect() } else { q.types.clone() };
        // types: each with its subtypes; without any, all types of active modules
        let mut types: Vec<String> = vec![];
        if named.is_empty() {
            types.extend(
                self.model.catalog.types.iter().map(|t| t.name.clone()).filter(|t| !ctx.inactive.contains(i3cm_core::Model::module_of(t))),
            );
        } else {
            for t in &named {
                self.model.require_type(t)?;
                for s in self.model.subtypes_closure(t) {
                    if !types.contains(&s) {
                        types.push(s);
                    }
                }
            }
        }
        // without `all`, a row counts only where the object carries a type with a default view that
        // is the row's type part or a subtype of it: pairs (part, carried type) for the query
        let mut dv_parts: Vec<String> = vec![];
        let mut dv_carried: Vec<String> = vec![];
        if !q.all {
            for t in &types {
                for s in self.model.subtypes_closure(t) {
                    if self.model.default_view(&s).is_some() && !ctx.inactive.contains(i3cm_core::Model::module_of(&s)) {
                        dv_parts.push(t.clone());
                        dv_carried.push(s);
                    }
                }
            }
            types.retain(|t| dv_parts.contains(t));
            // types named, none with a default view: no hits, and the answer says why
            if !q.types.is_empty() && types.is_empty() {
                warnings.push(json!({
                    "id": "search.no_default_view",
                    "types": q.types,
                    "description": "none of the types named has a default view: without all=true their rows do not count",
                    "hint": "search with all=true, or give the type a default view (@defaultView)",
                }));
            }
        }
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let mut extra = String::new();
        // `where`: a row counts where the object passes the filter of a type named whose type
        // part (or a subtype's) the row is, read only where the caller may read that part
        let mut ors: Vec<String> = vec![];
        for (t, f) in &filtered {
            let cond = self.query_filter_sql(f, t, ctx, &mut params)?;
            // the filter reads the attributes of type part `t`: only where the caller may read
            // that part of the object (a hit through a readable subtype says nothing about them)
            let ta = self.access(ctx, Art::Read, t)?;
            let readable = if ta.is_empty() { "false".to_string() } else { self.rights_clause(&ta, ctx, &mut params)? };
            let tb = type_table(self.model.require_type(t)?);
            params.push(Box::new(self.model.subtypes_closure(t)));
            ors.push(format!(
                "(x.type = ANY(${}) AND x.object_id IN (SELECT x.object_id FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {readable} AND {cond}))",
                params.len()
            ));
        }
        if !ors.is_empty() {
            extra.push_str(&format!(" AND ({})", ors.join(" OR ")));
        }
        if let Some(room) = q.room {
            params.push(Box::new(vec![room]));
            extra.push_str(&format!(" AND {}", crate::rights::placed_below(params.len())));
        }
        if !q.all && !dv_parts.is_empty() {
            params.push(Box::new(dv_parts.clone()));
            params.push(Box::new(dv_carried.clone()));
            extra.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM object_type ot JOIN unnest(${}::text[], ${}::text[]) dv(part, carried) ON dv.carried = ot.type_name \
                 WHERE ot.tenant_id=x.tenant_id AND ot.object_id=x.object_id AND ot.valid_to IS NULL AND ot.deleted_at IS NULL AND dv.part = x.type)",
                params.len() - 1,
                params.len()
            ));
        }
        // the page marker belongs to this query
        let fp = fingerprint(q, &cfgs);
        let after: Option<(f32, Uuid)> = match &q.after {
            None => None,
            Some(a) => Some(decode_cursor(a, &fp)?),
        };
        // the types grouped by the rights the caller has on them (one branch set per group)
        let mut groups: Vec<(crate::rights::Access, Vec<String>)> = vec![];
        for t in &types {
            let a = self.access(ctx, Art::Read, t)?;
            if a.is_empty() {
                continue;
            }
            match groups.iter_mut().find(|(g, _)| g.sets == a.sets && g.own_rooms == a.own_rooms && g.wholes == a.wholes) {
                Some((_, ts)) => ts.push(t.clone()),
                None => groups.push((a, vec![t.clone()])),
            }
        }
        let state = self.index_state(c, ctx.tenant).await?;
        let mut body = Map::new();
        if groups.is_empty() || cfgs.is_empty() {
            body.insert("hits".into(), json!([]));
            body.insert("total".into(), json!(0));
            body.insert("ranked".into(), json!("full"));
            finish_body(&mut body, state, warnings);
            return Ok(SearchResult { body: Value::Object(body), next: None });
        }
        let mut cfg_tq: Vec<(String, String)> = vec![];
        for cfg in &cfgs {
            params.push(Box::new(cfg.clone()));
            let cp = params.len();
            let tq = self.tsquery_sql(&mut params, cp, cfg, text, q.prefix);
            cfg_tq.push((cfg.clone(), tq.clone()));
        }
        let mut branches: Vec<String> = vec![];
        for (a, ts) in &groups {
            params.push(Box::new(ts.clone()));
            let tp = params.len();
            for b in self.rights_branches(a, ctx, &mut params)? {
                for (cfg, tq) in &cfg_tq {
                    let weight = if cfg == "simple" { "1.0" } else { "0.9" };
                    branches.push(format!(
                        "SELECT x.object_id, x.type, x.cfg, x.truncated, (ts_rank_cd(x.tsv, {tq}, 32) * {weight})::real AS r FROM search_doc x \
                         JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                         WHERE x.tenant_id=$1 AND x.cfg={cfgp} AND x.type = ANY(${tp}) AND x.tsv @@ {tq} AND {b}{extra}",
                        cfgp = format_args!("'{}'", cfg.replace('\'', "''")),
                    ));
                }
            }
        }
        let cap = RANK_CAP * cfgs.len();
        let mut page_cond = String::new();
        if let Some((r, id)) = after {
            params.push(Box::new(r));
            params.push(Box::new(id));
            page_cond = format!("WHERE (g.r, g.object_id) < (${}::real, ${})", params.len() - 1, params.len());
        }
        let sql = format!(
            "WITH m AS (SELECT * FROM ({}) u LIMIT {cap}), \
             g AS (SELECT object_id, max(r) AS r, array_agg(DISTINCT type) AS types, (array_agg(type ORDER BY r DESC, type))[1] AS best, (array_agg(cfg ORDER BY r DESC, cfg))[1] AS bcfg, \
                   bool_or(truncated) AS truncated FROM m GROUP BY object_id) \
             SELECT g.object_id, g.r, g.types, g.best, g.bcfg, g.truncated, (SELECT count(*) FROM g), (SELECT count(*) FROM m) FROM g {page_cond} \
             ORDER BY g.r DESC, g.object_id DESC LIMIT {}",
            branches.join(" UNION ALL "),
            limit + 1
        );
        crate::read::trip();
        let rows = c.query(&sql, &refs(&params)).await.map_err(db)?;
        let (n, m): (i64, i64) = rows.first().map(|r| (r.get(6), r.get(7))).unwrap_or((0, 0));
        let partial = m as usize >= cap;
        let more = rows.len() as i64 > limit;
        let page: Vec<&tokio_postgres::Row> = rows.iter().take(limit as usize).collect();
        let next = if more { page.last().map(|r| encode_cursor(r.get::<_, f32>(1), r.get(0), &fp)) } else { None };
        // snippets: from the texts and searchable attributes of the best type part of each hit
        let snippets = self.snippets(c, ctx.tenant, &page, text, q.prefix).await?;
        // the default views of the page's hits, in one batch
        let page_ids: Vec<Uuid> = page.iter().map(|r| r.get(0)).collect();
        let mut views: HashMap<Uuid, Vec<crate::defaultview::Entry>> = if q.views {
            self.default_views_on(c, ctx, &page_ids, q.all, None, lang, q.declared)
                .await?
                .objects
                .into_iter()
                .map(|o| (o.id, o.entries))
                .collect()
        } else {
            HashMap::new()
        };
        let mut hits = vec![];
        for (i, r) in page.iter().enumerate() {
            let id: Uuid = r.get(0);
            let summary = self.summary_of(c, ctx, id, lang).await?;
            let mut hit = json!({
                "id": id,
                "types": r.get::<_, Vec<String>>(2),
                "rank": r.get::<_, f32>(1),
                "displayName": summary.map(|s| s.display_name).unwrap_or_default(),
                "snippet": snippets.get(i).cloned().unwrap_or_default(),
                "truncated": r.get::<_, bool>(5),
            });
            if q.views {
                hit["defaultViews"] = json!(views.remove(&id).unwrap_or_default());
            }
            hits.push(hit);
        }
        body.insert("hits".into(), Value::Array(hits));
        if partial {
            body.insert("totalAtLeast".into(), json!(n));
            body.insert("ranked".into(), json!("partial"));
        } else {
            body.insert("total".into(), json!(n));
            body.insert("ranked".into(), json!("full"));
        }
        finish_body(&mut body, state, warnings);
        Ok(SearchResult { body: Value::Object(body), next })
    }

    /// The SQL of the query of one configuration (its name in parameter `$cp`): web search syntax,
    /// rewritten for `simple` rows; with `prefix` the last word matches as a word start.
    fn tsquery_sql(&self, params: &mut Vec<Param>, cp: usize, cfg: &str, q: &str, prefix: bool) -> String {
        let q = if cfg == "simple" { simple_query(q) } else { q.to_string() };
        if prefix {
            // the last plain word (not negated, not quoted) becomes `word:*`
            let trimmed = q.trim_end();
            let ends_plain = !trimmed.ends_with('"');
            let (rest, last) = match trimmed.rfind(char::is_whitespace) {
                Some(i) => (&trimmed[..i], &trimmed[i + 1..]),
                None => ("", trimmed),
            };
            let word: String = last.chars().filter(|c| c.is_alphanumeric()).collect();
            if ends_plain && !last.starts_with('-') && !word.is_empty() && !word.eq_ignore_ascii_case("or") {
                params.push(Box::new(format!("'{word}':*")));
                let wp = params.len();
                let pre = format!("to_tsquery(${cp}::text::regconfig, ${wp})");
                if rest.trim().is_empty() {
                    return pre;
                }
                params.push(Box::new(rest.to_string()));
                return format!("(websearch_to_tsquery(${cp}::text::regconfig, ${}) && {pre})", params.len());
            }
        }
        params.push(Box::new(q));
        format!("websearch_to_tsquery(${cp}::text::regconfig, ${})", params.len())
    }

    /// The display name of a hit as the caller sees it.
    async fn summary_of<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Option<crate::read::Summary>> {
        self.summary(c, ctx, id, lang).await
    }

    /// One snippet per hit of the page (`ts_headline`, matches between `**`), from the texts
    /// and searchable attributes of the type part that ranked best, cut to 64 KiB around the
    /// first word of the query found.
    async fn snippets<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        page: &[&tokio_postgres::Row],
        q: &str,
        prefix: bool,
    ) -> Result<Vec<String>> {
        if page.is_empty() {
            return Ok(vec![]);
        }
        let ids: Vec<Uuid> = page.iter().map(|r| r.get(0)).collect();
        let mut texts: HashMap<Uuid, Vec<(String, String)>> = HashMap::new();
        for r in c
            .query("SELECT object_id, text_type, content FROM text_part WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL ORDER BY text_type", &[&tenant, &ids])
            .await
            .map_err(db)?
        {
            texts.entry(r.get(0)).or_default().push((r.get(1), r.get(2)));
        }
        let mut by_type: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for r in page {
            by_type.entry(r.get(3)).or_default().push(r.get(0));
        }
        let mut attrs: HashMap<(Uuid, String), Map<String, Value>> = HashMap::new();
        for (t, objs) in &by_type {
            let Some(def) = self.model.type_def(t) else { continue };
            let sel: Vec<&i3cm_core::catalog::AttrDef> = def.attributes.iter().filter(|a| a.searchable.is_some()).collect();
            if sel.is_empty() {
                continue;
            }
            let cols: Vec<String> = sel.iter().map(|a| col(&a.name)).collect();
            let sql = format!(
                "SELECT object_id, to_jsonb(x) - 'object_id' FROM (SELECT object_id, {} FROM {} WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NULL) x",
                cols.join(","),
                type_table(def)
            );
            for r in c.query(&sql, &[&tenant, objs]).await.map_err(db)? {
                let v: Value = r.get(1);
                attrs.insert((r.get(0), t.clone()), v.as_object().cloned().unwrap_or_default());
            }
        }
        let words: Vec<String> =
            simple_text(q).split_whitespace().filter(|w| w.chars().count() >= 2 && *w != "or").map(String::from).collect();
        let mut sources: Vec<String> = vec![];
        let mut cfgs: Vec<String> = vec![];
        for r in page {
            let id: Uuid = r.get(0);
            let t: String = r.get(3);
            let mut src = String::new();
            if let Some(m) = attrs.get(&(id, t.clone())) {
                for v in m.values().filter(|v| !v.is_null()) {
                    src.push_str(&display(v));
                    src.push('\n');
                }
            }
            for (tt, content) in texts.get(&id).into_iter().flatten() {
                if self.model.text_type(tt).is_some_and(|d| d.owner == t && d.search) {
                    src.push_str(content);
                    src.push_str("\n\n");
                }
            }
            sources.push(window(&src, &words));
            cfgs.push(r.get(4));
        }
        let mut out = vec![String::new(); page.len()];
        let distinct: BTreeSet<String> = cfgs.iter().cloned().collect();
        for cfg in distinct {
            let idx: Vec<usize> = (0..page.len()).filter(|i| cfgs[*i] == cfg).collect();
            let srcs: Vec<&str> = idx.iter().map(|i| sources[*i].as_str()).collect();
            let mut params: Vec<Param> = vec![Box::new(cfg.clone())];
            let tq = self.tsquery_sql(&mut params, 1, &cfg, q, prefix);
            params.push(Box::new(srcs.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
            let sql = format!(
                "SELECT ts_headline($1::text::regconfig, s, {tq}, 'MaxFragments=2, MaxWords=20, MinWords=5, StartSel=**, StopSel=**') FROM unnest(${}::text[]) WITH ORDINALITY AS u(s, i) ORDER BY i",
                params.len()
            );
            let rows = c.query(&sql, &refs(&params)).await.map_err(db)?;
            for (k, r) in rows.iter().enumerate() {
                if let Some(i) = idx.get(k) {
                    out[*i] = r.get::<_, String>(0).trim().to_string();
                }
            }
        }
        Ok(out)
    }

    /* --------------------------------------------------------------------- grep */

    /// Keys (`t:<object>:<text type>`) of the texts that may contain the word `word` for
    /// `grep -w`: the objects the index (configuration `simple`) finds, narrowed to text types by
    /// the trigram prefilter, plus every text the index does not hold in full (`@noSearch`,
    /// truncated rows) or not yet as it is (objects an open rebuild of some types has not reached
    /// yet). `None` when the index cannot answer (not complete, a rebuild of the whole tenant
    /// open, no `simple` rows).
    pub async fn word_candidates(&self, ctx: &Ctx, word: &str, icase: bool) -> Result<Option<HashSet<String>>> {
        if !self.search_ok || !index_word(word) {
            return Ok(None);
        }
        let c = self.client().await?;
        let list = self.configs_of(&**c, ctx).await?;
        if !self.effective_configs(&list).0.iter().any(|x| x == "simple") || !self.index_state(&**c, ctx.tenant).await?.complete {
            return Ok(None);
        }
        // a rebuild of the whole tenant with other configurations may not have reached every
        // object yet; a rebuild of some types (below) only its objects
        let open: bool = c
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM search_state WHERE tenant_id=$1 AND (scope='' OR types IS NULL) AND finished_at IS NULL)",
                &[&ctx.tenant],
            )
            .await
            .map_err(db)?
            .get(0);
        if open {
            return Ok(None);
        }
        let folded = simple_text(word);
        let esc = word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        let op = if icase { "ILIKE" } else { "LIKE" };
        let outside: Vec<String> = self.model.catalog.text_types.iter().filter(|t| !t.search).map(|t| t.name.clone()).collect();
        let rows = c
            .query(
                &format!(
                    "SELECT t.object_id, t.text_type FROM text_part t WHERE t.tenant_id=$1 AND t.valid_to IS NULL AND t.content {op} $2 AND ( \
                       t.object_id IN (SELECT d.object_id FROM search_doc d WHERE d.tenant_id=$1 AND d.cfg='simple' AND d.tsv @@ plainto_tsquery('simple', $3)) \
                       OR t.text_type = ANY($4) \
                       OR t.object_id IN (SELECT d.object_id FROM search_doc d WHERE d.tenant_id=$1 AND d.cfg='simple' AND d.truncated) \
                       OR t.object_id IN (SELECT ot.object_id FROM search_state st JOIN object_type ot ON ot.tenant_id=st.tenant_id AND ot.type_name = ANY(st.types) AND ot.valid_to IS NULL \
                         WHERE st.tenant_id=$1 AND st.finished_at IS NULL AND ot.object_id > coalesce(st.cursor, '00000000-0000-0000-0000-000000000000'::uuid)))"
                ),
                &[&ctx.tenant, &format!("%{esc}%"), &folded, &outside],
            )
            .await
            .map_err(db)?;
        Ok(Some(rows.iter().map(|r| format!("t:{}:{}", r.get::<_, Uuid>(0), r.get::<_, String>(1))).collect()))
    }

    /// Open rebuilds whose last batch failed (operators: `reindex-search` reports them).
    pub async fn failed_rebuilds(&self) -> Result<Value> {
        let c = self.client().await?;
        let rows = c
            .query(
                "SELECT t.name, s.scope, s.failures, s.last_error FROM search_state s JOIN tenant t ON t.id=s.tenant_id WHERE s.finished_at IS NULL AND s.failures > 0 ORDER BY t.name, s.scope",
                &[],
            )
            .await
            .map_err(db)?;
        Ok(Value::Array(
            rows.iter()
                .map(|r| json!({"tenant": r.get::<_, String>(0), "scope": r.get::<_, String>(1), "failures": r.get::<_, i32>(2), "error": r.get::<_, Option<String>>(3)}))
                .collect(),
        ))
    }

    /// Index size and rows (operators: `reindex-search` reports it).
    pub async fn index_size(&self) -> Result<Value> {
        let c = self.client().await?;
        let r = c
            .query_one(
                "SELECT pg_total_relation_size('search_doc'), pg_relation_size('search_doc'), coalesce(pg_relation_size(to_regclass('search_doc_tsv')), 0), (SELECT count(*) FROM search_doc)",
                &[],
            )
            .await
            .map_err(db)?;
        Ok(
            json!({"totalBytes": r.get::<_, i64>(0), "tableBytes": r.get::<_, i64>(1), "ginBytes": r.get::<_, i64>(2), "rows": r.get::<_, i64>(3)}),
        )
    }
}

fn finish_body(body: &mut Map<String, Value>, state: IndexState, warnings: Vec<Value>) {
    body.insert("complete".into(), json!(state.complete));
    if let Some(p) = state.progress {
        body.insert("progress".into(), json!(p));
    }
    if state.rebuilding {
        body.insert("rebuilding".into(), json!(true));
    }
    if !warnings.is_empty() {
        body.insert("warnings".into(), Value::Array(warnings));
    }
}

/// At most 64 KiB of `src` around the first of `words` found (case-insensitive), at character
/// boundaries.
fn window(src: &str, words: &[String]) -> String {
    if src.len() <= SNIPPET_WINDOW {
        return src.to_string();
    }
    let lower = src.to_lowercase();
    // positions in the lowercased text may differ from the original's; used only as a hint
    let pos = words.iter().filter_map(|w| lower.find(w.as_str())).min().unwrap_or(0).min(src.len());
    let mut start = pos.saturating_sub(SNIPPET_WINDOW / 2);
    while start > 0 && !src.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + SNIPPET_WINDOW).min(src.len());
    while end < src.len() && !src.is_char_boundary(end) {
        end -= 1;
    }
    src[start..end].to_string()
}

/// What a page marker is bound to: the query and its parameters.
fn fingerprint(q: &SearchQuery, cfgs: &[String]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    let s = json!([q.q.trim(), q.types, q.room, q.where_, cfgs, q.prefix, q.all]).to_string();
    h.update(s.as_bytes());
    hex::encode(&h.finalize()[..6])
}

fn encode_cursor(rank: f32, id: Uuid, fp: &str) -> String {
    format!("{:08x}.{}.{}", rank.to_bits(), id.simple(), fp)
}

fn decode_cursor(s: &str, fp: &str) -> Result<(f32, Uuid)> {
    let bad = || {
        BaseError::invalid("search.bad_cursor", "the page marker does not belong to this search")
            .hint("start again without `after`, or pass the parameters of the search that gave the marker")
    };
    let mut it = s.split('.');
    let (Some(r), Some(id), Some(f), None) = (it.next(), it.next(), it.next(), it.next()) else { return Err(bad()) };
    if f != fp {
        return Err(bad());
    }
    let bits = u32::from_str_radix(r, 16).map_err(|_| bad())?;
    let id = Uuid::parse_str(id).map_err(|_| bad())?;
    Ok((f32::from_bits(bits), id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_text_keeps_runs_of_letters_and_digits() {
        assert_eq!(simple_text("Foo-bar a@host.de /p/x.txt v1.2"), "foo bar a host de  p x txt v1 2");
        assert_eq!(simple_text("STRASSE Straße ẞ"), "strasse straße ß");
        // Kelvin sign and long s meet their ASCII letters, as with grep -i
        assert_eq!(simple_text("\u{212A}elvin \u{17F}un ΣΑΣ"), "kelvin sun σασ");
        // characters that are no word characters for grep -w split words here as well
        assert_eq!(simple_text("100 m² CO₂ ½x").split_whitespace().collect::<Vec<_>>(), ["100", "m", "co", "x"]);
    }

    #[test]
    fn simple_query_splits_like_the_rows() {
        assert_eq!(simple_query("foo-bar baz"), "\"foo bar\" baz");
        assert_eq!(simple_query("\"Hello World\" -spam OR eggs"), "\"hello world\" -spam or eggs");
        assert_eq!(simple_query("-foo.bar \"open"), "-\"foo bar\" \"open\"");
        assert_eq!(simple_query("--"), "");
    }

    #[test]
    fn terms_are_counted_as_the_parser_reads_them() {
        assert_eq!(count_terms("a b \"c d\" -e or f"), 6);
        assert_eq!(count_terms(&vec!["w"; 33].join(" ")), 33);
        // punctuation splits terms as it splits the words of the rows
        assert_eq!(count_terms("a/b/c.d"), 4);
        assert_eq!(count_terms(&vec!["w"; 40].join("/")), 40);
    }

    #[test]
    fn display_language_per_configuration() {
        let l = vec!["simple".to_string(), "german_compound".to_string()];
        assert_eq!(lang_of_cfg("simple", &l), "de");
        assert_eq!(lang_of_cfg("german_compound", &l), "de");
        assert_eq!(lang_of_cfg("english", &l), "en");
        assert_eq!(lang_of_cfg("simple", &["simple".to_string()]), "en");
    }

    #[test]
    fn cursors_belong_to_their_search() {
        let id = Uuid::new_v4();
        let c = encode_cursor(0.25, id, "abc");
        assert_eq!(decode_cursor(&c, "abc").unwrap(), (0.25, id));
        assert_eq!(decode_cursor(&c, "abd").unwrap_err().error_id, "search.bad_cursor");
        assert!(decode_cursor("x", "abc").is_err());
    }

    #[test]
    fn index_words_are_letters_and_ascii_digits() {
        assert!(index_word("Rechnung2026"));
        assert!(index_word("Straße"));
        assert!(!index_word("foo-bar"));
        assert!(!index_word("a_b"));
        assert!(!index_word(""));
    }
}

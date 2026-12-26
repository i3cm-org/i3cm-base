//! Views: evaluation of paths and business aspects (tree of groups, objects, folders and files).

use crate::Store;
use crate::context::{Ctx, db};
use crate::read::{LinkPos, ObjectView};
use crate::schema::{col, type_table};
use crate::sql::{Param, param, refs};
use chrono::{DateTime, Utc};
use i3cm_core::catalog::{AspectDef, NodeDef};
use i3cm_core::fhirpath::{BoxFut, Expr, GroupKey, Item, Nav, VIEW_FUNCTIONS, check_profile, eval, group_key, parse};
use i3cm_core::values::{Col, Val, display};
use i3cm_core::{BaseError, ErrorKind, Result};
use i3cm_tools::{Named, Slot, fs_name, ino, project};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// A file of an object node: content (streamed from where it is stored) or a text.
pub enum FileSource {
    Content(crate::uploads::ContentInfo),
    Text(Vec<u8>, String),
}

const MAX_LIST: i64 = 1000;
/// The most nodes one request of the children with a search slot reads; a page cut there carries
/// the node to go on after.
pub const MAX_CHILDREN_SCAN: usize = 5000;
/// Rows of a group tab that are exported at once (CSV, XLSX).
pub const MAX_GROUP_TAB_ROWS: i64 = 20_000;
/// Rows of a group tab that may be sorted by a column that is not an attribute of the entry type.
pub const MAX_GROUP_TAB_SORT: i64 = 5_000;
/// Objects read at the same time for the rows of a tab.
const TAB_READ_PARALLEL: usize = 8;

/// Entries of a directory up to which `pathName` is computed (the complete listing is needed).
pub const MAX_PATH_NAMED: usize = 10_000;
/// Objects whose names are read in one go for the path names of a listing.
const NAMES_CHUNK: usize = 2_000;

/// Built-in view: every object by its id (the stable address; the root lists nothing).
pub const VIEW_ID: &str = "_id";
/// Built-in view: objects by type (type, then objects; sub-nodes are files and named ends).
pub const VIEW_TYPE: &str = "_type";

pub(crate) fn is_builtin(a: &str) -> bool {
    a == VIEW_ID || a == VIEW_TYPE
}

/// Paging of a children listing (used by built-in views; module aspects group instead).
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub offset: i64,
    pub limit: Option<i64>,
    /// Keyset paging: continue after this node id (the last one of the previous page).
    pub after: Option<String>,
}

/// How far a paged read of a level got: the entries it read, also those left out afterwards
/// (objects the caller cannot read, an object gone in between), and the node to go on after.
/// Fewer entries read than asked is the end of the level; fewer entries returned is not.
#[derive(Debug, Clone, Default)]
pub(crate) struct Read {
    pub n: usize,
    pub last: Option<String>,
}

/// One read of a level: its entries and, for a level read page by page, how far it got
/// (`None`: the complete level, not paged yet).
type Level = (Vec<NodeOut>, Option<Read>);

/// The error for a cursor a listing does not hold (not one of its `I3cm-Next`).
fn unknown_after(after: &str) -> BaseError {
    BaseError::invalid("after.unknown", "the cursor names no place in this listing").with("after", after)
}

/// The object an `after` names in a listing ordered by object id (its cursor is the node of the
/// last readable object of a page), `None` without `after`.
fn after_object(page: &Page) -> Result<Option<Uuid>> {
    let Some(a) = page.after.as_deref() else { return Ok(None) };
    match parse_node(a) {
        Ok(NodeRef::Object(id)) => Ok(Some(id)),
        _ => Err(unknown_after(a)),
    }
}

/// The cursor of a link's position at a reference end: `l:<rank>:<seq>` (rank empty when unset).
fn link_cursor((rank, seq): LinkPos) -> String {
    format!("l:{}:{seq}", rank.map(|r| r.to_string()).unwrap_or_default())
}

/// The position an `after` names at a reference end (see [`link_cursor`]), `None` without
/// `after`.
fn after_link(page: &Page) -> Result<Option<LinkPos>> {
    let Some(a) = page.after.as_deref() else { return Ok(None) };
    let pos = a.strip_prefix("l:").and_then(|r| r.split_once(':')).and_then(|(rank, seq)| {
        let rank = if rank.is_empty() { None } else { Some(rank.parse::<i32>().ok()?) };
        Some((rank, seq.parse::<i64>().ok()?))
    });
    pos.map(Some).ok_or_else(|| unknown_after(a))
}

/// The cursor of entry `i` of a complete level: its node id, with `#<k>` for the k-th later
/// entry of the same node (the files of an object all carry the node of the object).
fn cursor_of(all: &[NodeOut], i: usize) -> String {
    let node = &all[i].node;
    match all[..i].iter().filter(|n| &n.node == node).count() {
        0 => node.clone(),
        k => format!("{node}#{k}"),
    }
}

/// Where a complete level goes on after the cursor `after` (see [`cursor_of`]; a bare node id is
/// its first entry); `after.unknown` for a cursor it does not hold. The level is built anew for
/// every request: when it changed in between, the cursor may skip or repeat one entry.
fn after_cursor(all: &[NodeOut], after: &str) -> Result<usize> {
    if let Some(i) = all.iter().position(|n| n.node == after) {
        return Ok(i + 1);
    }
    let at = after.rsplit_once('#').and_then(|(node, k)| {
        let k: usize = k.parse().ok()?;
        all.iter().enumerate().filter(|(_, n)| n.node == node).nth(k).map(|(i, _)| i + 1)
    });
    at.ok_or_else(|| unknown_after(after))
}

/// Last change of an object: time and account.
type Change = (DateTime<Utc>, Option<Uuid>);

/// Navigator over the store for one request; sees only what the caller may read.
pub struct StoreNav<'a> {
    store: &'a Store,
    ctx: &'a Ctx,
    /// Read on this connection (module code: the open order's, which sees what the order wrote
    /// so far); `None`: a connection of the pool per read.
    client: Option<&'a tokio_postgres::Client>,
    cache: Mutex<HashMap<Uuid, Option<Arc<ObjectView>>>>,
    changed: Mutex<HashMap<Uuid, Option<Change>>>,
}

impl<'a> StoreNav<'a> {
    pub fn new(store: &'a Store, ctx: &'a Ctx) -> Self {
        StoreNav { store, ctx, client: None, cache: Mutex::new(HashMap::new()), changed: Mutex::new(HashMap::new()) }
    }

    /// A navigator reading on the given connection.
    pub fn on(store: &'a Store, ctx: &'a Ctx, client: &'a tokio_postgres::Client) -> Self {
        StoreNav { client: Some(client), ..StoreNav::new(store, ctx) }
    }

    pub(crate) async fn view(&self, id: Uuid) -> Result<Option<Arc<ObjectView>>> {
        if let Some(v) = self.cache.lock().unwrap().get(&id) {
            return Ok(v.clone());
        }
        let got = match self.client {
            Some(c) => self.store.view(c, self.ctx, id, None, "en").await,
            None => self.store.get_object(self.ctx, id, None, "en").await,
        };
        let v = match got {
            Ok(v) => Some(Arc::new(v)),
            Err(e) if e.kind == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        self.cache.lock().unwrap().insert(id, v.clone());
        Ok(v)
    }

    /// Read object `id` as `v` from now on (an object pinned at a frozen object).
    fn pin(&self, id: Uuid, v: ObjectView) {
        self.cache.lock().unwrap().insert(id, Some(Arc::new(v)));
        // its last change now is history for a pinned state: left out
        self.changed.lock().unwrap().insert(id, None);
    }

    /// Last change of any readable part: time and account (from the history).
    async fn changed(&self, id: Uuid) -> Result<Option<(DateTime<Utc>, Option<Uuid>)>> {
        if let Some(c) = self.changed.lock().unwrap().get(&id) {
            return Ok(*c);
        }
        let last = match self.client {
            Some(c) => self.store.versions_inner(c, self.ctx, id, None, 1, true, false).await?.0.pop(),
            None => self.store.versions_inner(&**self.store.client().await?, self.ctx, id, None, 1, true, false).await?.0.pop(),
        };
        let c = last.map(|v| {
            let at = v["at"].as_str().and_then(|x| DateTime::parse_from_rfc3339(x).ok()).map(|x| x.with_timezone(&Utc)).unwrap_or_default();
            let by = v["account"].as_str().and_then(|x| Uuid::parse_str(x).ok());
            (at, by)
        });
        self.changed.lock().unwrap().insert(id, c);
        Ok(c)
    }

    fn attrs(v: &ObjectView) -> Map<String, Value> {
        let mut m = Map::new();
        for p in &v.parts {
            m.extend(p.attributes.clone());
        }
        // name patterns may use the stored upload file name: `{_content.filename}`
        if let Some(f) = v.content.as_ref().and_then(|c| c.get("filename")).filter(|f| !f.is_null()) {
            m.insert("_content.filename".into(), f.clone());
        }
        m
    }
}

fn push(out: &mut Vec<Item>, v: &Value) {
    match v {
        Value::Null => {}
        Value::Array(a) => a.iter().for_each(|x| push(out, x)),
        o => out.push(Item::Val(o.clone())),
    }
}

impl Nav for StoreNav<'_> {
    fn member<'b>(&'b self, focus: &'b Item, name: &'b str) -> BoxFut<'b, Result<Vec<Item>>> {
        Box::pin(async move {
            match focus {
                Item::Obj(id) => {
                    let Some(v) = self.view(*id).await? else { return Ok(vec![]) };
                    let mut out = vec![];
                    match name {
                        "_id" => out.push(Item::Val(Value::String(id.to_string()))),
                        "_room" => out.extend(v.room.map(Item::Obj)),
                        "_createdBy" => out.extend(v.created_by.map(Item::Obj)),
                        "_createdAt" => out.push(Item::Val(Value::String(v.created_at.to_rfc3339()))),
                        // the version to send back as `expectVersions` (columns of tabs)
                        "_version" => out.push(Item::Val(Value::from(v.version))),
                        "_changedBy" => out.extend(self.changed(*id).await?.and_then(|(_, by)| by).map(Item::Obj)),
                        "_changedAt" => out.extend(self.changed(*id).await?.map(|(at, _)| Item::Val(Value::String(at.to_rfc3339())))),
                        "_content" => {
                            if v.content.is_some() {
                                out.push(Item::Content(*id))
                            }
                        }
                        "_texts" => out.push(Item::Texts(*id)),
                        _ => {
                            let attrs = Self::attrs(&v);
                            if let Some(x) = attrs.get(name) {
                                push(&mut out, x);
                            } else {
                                let ids = match self.client {
                                    Some(c) => self.store.end_ids_in(c, self.ctx, *id, name, 0, MAX_LIST).await,
                                    None => self
                                        .store
                                        .ends(self.ctx, *id, name, MAX_LIST, 0, "en")
                                        .await
                                        .map(|l| l.into_iter().map(|s| s.id).collect()),
                                };
                                match ids {
                                    Ok(list) => out.extend(list.into_iter().map(Item::Obj)),
                                    Err(e) if e.error_id == "reference.unknown_end" => {}
                                    Err(e) => return Err(e),
                                }
                            }
                        }
                    }
                    Ok(out)
                }
                // `_content.filename`, `_content.mediaType`, `_content.size`
                Item::Content(id) => {
                    let Some(v) = self.view(*id).await? else { return Ok(vec![]) };
                    let mut out = vec![];
                    if let Some(x) = v.content.as_ref().and_then(|c| c.get(name)) {
                        push(&mut out, x);
                    }
                    Ok(out)
                }
                Item::Texts(id) => {
                    let Some(v) = self.view(*id).await? else { return Ok(vec![]) };
                    Ok(v.texts
                        .iter()
                        .filter(|t| t.as_str() == name || t.split_once(':').map(|x| x.1) == Some(name))
                        .map(|t| Item::Text(*id, t.clone()))
                        .collect())
                }
                _ => Ok(vec![]),
            }
        })
    }

    fn is_type<'b>(&'b self, obj: Uuid, t: &'b str) -> BoxFut<'b, Result<bool>> {
        Box::pin(async move {
            let Some(v) = self.view(obj).await? else { return Ok(false) };
            Ok(v.types.iter().any(|x| self.store.model.is_a(&x.type_name, t)))
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeOut {
    /// Opaque node id; clients pass it back unchanged. For a file: the id of its node.
    pub node: String,
    /// A file (bytes) instead of a node (index and children).
    pub file: bool,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "displayDescription", skip_serializing_if = "String::is_empty", default)]
    pub display_description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    /// Name in paths: the display name without `/` (FUSE, tools).
    #[serde(default)]
    pub name: String,
    /// Name in paths by the fallback rule of the aspect (Fluent attribute `.fallback` of the name),
    /// used instead of `name` when names in a directory collide.
    #[serde(rename = "fallbackName", skip_serializing_if = "Option::is_none")]
    pub fallback_name: Option<String>,
    /// Name in paths with collisions in its directory resolved, exactly as FUSE and the tools show
    /// the entry (`Plan ~2`); absent for a directory of more than [`MAX_PATH_NAMED`] entries.
    #[serde(rename = "pathName", skip_serializing_if = "Option::is_none", default)]
    pub path_name: Option<String>,
    /// Display name by the fallback rule (not serialized; source of `fallback_name`).
    #[serde(skip)]
    pub fallback_display: Option<String>,
    /// Bytes of the file; for a node: of its index.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(rename = "changedAt", skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<DateTime<Utc>>,
    /// Inode of the file; for a node: of its index. Equal content gives an equal number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ino: Option<u64>,
    /// Where the bytes of a file come from (content or a text).
    #[serde(skip)]
    pub src: Option<Item>,
    /// An object at a datum end of a frozen object, shown as it was when that object was frozen
    /// (`p:<frozen object>:<object>`): no children; read it with
    /// `GET /v1/objects/{id}?at=<at>&via=<via>&end=<end>`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub via: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub end: Option<String>,
    /// The cursor to go on after this entry in a paged listing whose cursor is not the node (a
    /// reference end: the place of the link); not serialized.
    #[serde(skip)]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabeledValues {
    pub key: String,
    pub label: String,
    pub values: Vec<Value>,
    /// Display texts of enum values (`<ns>-<Type>-<attr>-<value>`), parallel to `values`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub display: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabOut {
    pub key: String,
    pub label: String,
    pub columns: Vec<String>,
    pub rows: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabRow {
    pub node: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    pub cells: Vec<Value>,
}

/// A page of one tab; `total` counts all rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabPage {
    pub key: String,
    pub label: String,
    pub columns: Vec<String>,
    pub total: usize,
    pub rows: Vec<TabRow>,
}

/// A cell as text: values joined with ", " (export and sorting).
pub fn cell_text(v: &Value) -> String {
    fn one(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            Value::Object(o) if o.contains_key("amount") && o.contains_key("currency") => {
                format!("{} {}", one(&o["amount"]), one(&o["currency"]))
            }
            Value::Object(o) if o.contains_key("content") => one(&o["content"]),
            other => other.to_string(),
        }
    }
    match v {
        Value::Array(xs) => xs.iter().map(one).collect::<Vec<_>>().join(", "),
        x => one(x),
    }
}

/// Sort key of a tab cell, compared like the SQL sort: numbers, integer and decimal attributes and
/// amounts by value, every other value as lower-case text (ISO dates and times sort correctly as
/// text). A string is only read as a number when the column is numeric by its catalog type
/// (decimals arrive as text); a text attribute holding "10" and "9" sorts as text.
#[derive(Debug, PartialEq, PartialOrd)]
enum SortKey {
    Num(f64),
    Text(String),
}

fn sort_key(v: &Value, numeric: bool) -> Option<SortKey> {
    let one = match v {
        Value::Array(xs) if xs.is_empty() => return None,
        Value::Array(xs) if xs.len() == 1 => &xs[0],
        x => x,
    };
    let num = |t: &str| {
        let t = t.trim();
        let plain =
            !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-') && t.bytes().any(|b| b.is_ascii_digit());
        if plain { t.parse::<f64>().ok() } else { None }
    };
    match one {
        Value::Null => None,
        Value::Number(n) => n.as_f64().map(SortKey::Num),
        Value::Object(o) if o.contains_key("amount") => match &o["amount"] {
            Value::Number(n) => n.as_f64().map(SortKey::Num),
            a => num(&cell_text(a)).map(SortKey::Num),
        },
        _ => {
            let t = cell_text(v).to_lowercase();
            if t.is_empty() {
                None
            } else {
                let n = if numeric { num(&t) } else { None };
                Some(n.map(SortKey::Num).unwrap_or(SortKey::Text(t)))
            }
        }
    }
}

/// Order of two sort keys; empty cells come last in both directions (like `NULLS LAST`).
fn cmp_keys(a: &Option<SortKey>, b: &Option<SortKey>, desc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a, b) {
        (None, None) => Equal,
        (None, _) => Greater,
        (_, None) => Less,
        (Some(x), Some(y)) => {
            let o = x.partial_cmp(y).unwrap_or(Equal);
            if desc { o.reverse() } else { o }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeDetail {
    pub node: NodeOut,
    pub attributes: Vec<LabeledValues>,
    pub tabs: Vec<TabOut>,
    pub files: Vec<String>,
    pub functions: Vec<Value>,
}

enum NodeRef {
    Root,
    Group(Vec<String>),
    Object(Uuid),
    Folder(Uuid, String),
    /// An object (second) at a datum end of a frozen object (first), in its state then.
    Pinned(Uuid, Uuid),
}

fn esc(k: &str) -> String {
    k.replace('%', "%25").replace('/', "%2F").replace('#', "%23")
}
fn unesc(k: &str) -> String {
    k.replace("%2F", "/").replace("%23", "#").replace("%25", "%")
}

fn parse_node(s: &str) -> Result<NodeRef> {
    let bad = || BaseError::invalid("aspect.bad_node", "unknown node id").with("node", s);
    if s.is_empty() {
        return Ok(NodeRef::Root);
    }
    if let Some(g) = s.strip_prefix("g:") {
        return Ok(NodeRef::Group(g.split('/').map(unesc).collect()));
    }
    if let Some(o) = s.strip_prefix("o:") {
        return Ok(NodeRef::Object(Uuid::parse_str(o).map_err(|_| bad())?));
    }
    if let Some(f) = s.strip_prefix("f:") {
        let (id, label) = f.split_once(':').ok_or_else(bad)?;
        return Ok(NodeRef::Folder(Uuid::parse_str(id).map_err(|_| bad())?, label.to_string()));
    }
    if let Some(p) = s.strip_prefix("p:") {
        let (f, x) = p.split_once(':').ok_or_else(bad)?;
        return Ok(NodeRef::Pinned(Uuid::parse_str(f).map_err(|_| bad())?, Uuid::parse_str(x).map_err(|_| bad())?));
    }
    Err(bad())
}

fn expr(src: &str) -> Result<Expr> {
    let e = parse(src)?;
    check_profile(&e, VIEW_FUNCTIONS, src)?;
    Ok(e)
}

impl Store {
    fn aspect_def(&self, name: &str) -> Result<&AspectDef> {
        self.model.aspect(name).ok_or_else(|| BaseError::not_found("aspect.unknown", "unknown aspect").with("aspect", name))
    }

    /// Evaluate a path on an object (profile "views").
    pub async fn eval_path(&self, ctx: &Ctx, id: Uuid, src: &str) -> Result<Vec<Value>> {
        let e = expr(src)?;
        let v = self.get_object(ctx, id, None, "en").await?;
        // an object whose types all belong to modules inactive in the tenant does not exist for it
        if v.types.is_empty() {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        let nav = StoreNav::new(self, ctx);
        Ok(eval(&nav, &e, &[Item::Obj(id)]).await?.iter().map(|i| i.to_json()).collect())
    }

    /// Display name of an aspect (built-in or module).
    pub(crate) fn aspect_display(&self, a: &str, lang: &str) -> String {
        if is_builtin(a) { self.i18n.label("base", lang, a) } else { self.i18n.label(a, lang, "_name").replace("_name", a) }
    }

    /// Aspects; `size` and `ino` describe the index of the entry node (FUSE: `<name>.md`).
    /// An aspect of a module not active in the tenant does not exist for it.
    fn visible(ctx: &Ctx, aspect: &str) -> Result<()> {
        if ctx.inactive.contains(i3cm_core::Model::module_of(aspect)) {
            return Err(BaseError::not_found("aspect.unknown", "unknown aspect").with("aspect", aspect));
        }
        Ok(())
    }

    /// Built-in views and the aspects of the modules active in the tenant.
    pub fn aspect_list(&self, ctx: &Ctx, lang: &str) -> Vec<Value> {
        let names = [VIEW_ID.to_string(), VIEW_TYPE.to_string()]
            .into_iter()
            .chain(self.model.aspects().map(|a| a.name.clone()).filter(|n| !ctx.inactive.contains(i3cm_core::Model::module_of(n))));
        names
            .map(|a| {
                let d = self.aspect_display(&a, lang);
                let size = Self::group_index(&d).len();
                let mut v = serde_json::json!({"name": a, "displayName": d, "size": size, "ino": ino(&["i", &a, ""])});
                match self.model.aspect(&a) {
                    Some(def) => v["entry"] = Value::String(def.entry.type_name.clone()),
                    None => v["builtin"] = Value::Bool(true),
                }
                v
            })
            .collect()
    }

    /// The datum end of the frozen object `f` that object `x` hangs at now (nothing at a datum
    /// end of a frozen object changes), if any.
    async fn datum_end_to(&self, ctx: &Ctx, f: Uuid, frozen_version: i64, x: Uuid) -> Result<Option<String>> {
        let c = self.client().await?;
        let set: BTreeSet<String> = crate::read::types_of(&**c, ctx.tenant, f, None).await?.into_keys().collect();
        let ends: Vec<(String, String)> = self
            .model
            .ends_for(&set)
            .into_iter()
            .filter(|(r, side)| r.is_datum(*side))
            .map(|(r, side)| {
                let (this, other, end) = match side {
                    i3cm_core::catalog::Side::Holder => ("a_id", "b_id", r.holder.end.clone()),
                    i3cm_core::catalog::Side::Target => ("b_id", "a_id", r.target.end.clone()),
                };
                (
                    end,
                    format!(
                        "SELECT 1 FROM {} WHERE tenant_id=$1 AND {this}=$2 AND {other}=$3 \
                         AND valid_from <= $4 AND (valid_to IS NULL OR valid_to > $4)",
                        crate::schema::ref_table(r)
                    ),
                )
            })
            .filter(|(end, _)| !end.is_empty())
            .collect();
        for (end, sql) in ends {
            if c.query_opt(&format!("{sql} LIMIT 1"), &[&ctx.tenant, &f, &x, &frozen_version]).await.map_err(db)?.is_some() {
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    /// The entry of object `x` under the frozen object `f` (`frozen_version`): `None` when `x`
    /// hangs at no datum end of `f` (it is shown as it is now); `Some(None)` when it does but the
    /// caller cannot read it so; else the pinned entry, with `x` read in its state then into `nav`.
    #[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
    async fn pinned_out_on(
        &self,
        nav: &StoreNav<'_>,
        ctx: &Ctx,
        a: Option<&AspectDef>,
        f: Uuid,
        frozen_version: i64,
        x: Uuid,
        lang: &str,
    ) -> Result<Option<Option<NodeOut>>> {
        let Some(end) = self.datum_end_to(ctx, f, frozen_version, x).await? else { return Ok(None) };
        let c = self.client().await?;
        let v = match self.read_at(&**c, ctx, x, Some(frozen_version), Some((f, &end)), lang).await {
            Ok((v, _)) => v,
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(Some(None)),
            Err(e) => return Err(e),
        };
        drop(c);
        nav.pin(x, v);
        let out = match a {
            Some(a) => self.object_out(nav, a, x, lang).await?,
            None => self.plain_object_out(nav, x, lang).await?,
        };
        Ok(Some(out.map(|mut n| {
            n.node = format!("p:{f}:{x}");
            n.pinned = true;
            n.at = Some(frozen_version);
            n.via = Some(f);
            n.end = Some(end);
            n
        })))
    }

    /// Entries of objects below object `f`: those at a datum end of a frozen `f` pinned (in
    /// their state when it was frozen, without children), the others as they are now.
    async fn entries_below(
        &self,
        nav: &StoreNav<'_>,
        ctx: &Ctx,
        a: Option<&AspectDef>,
        f: &ObjectView,
        ids: Vec<Uuid>,
        lang: &str,
    ) -> Result<Vec<NodeOut>> {
        let mut out = vec![];
        for x in ids {
            if let Some(fv) = f.frozen_version {
                // a navigator of its own: the object may show elsewhere in its current state
                if let Some(p) = self.pinned_out_on(&StoreNav::new(self, ctx), ctx, a, f.id, fv, x, lang).await? {
                    out.extend(p);
                    continue;
                }
            }
            out.extend(match a {
                Some(a) => self.object_out(nav, a, x, lang).await?,
                None => self.plain_object_out(nav, x, lang).await?,
            });
        }
        Ok(out)
    }

    /// A pinned node `p:<f>:<x>`: `x` read into `nav` in its state when `f` was frozen, and its
    /// entry; `object.not_found` when it is no such node for the caller.
    async fn enter_pinned(&self, nav: &StoreNav<'_>, ctx: &Ctx, a: Option<&AspectDef>, f: Uuid, x: Uuid, lang: &str) -> Result<NodeOut> {
        let nf = || BaseError::not_found("object.not_found", "object not found").with("id", x.to_string());
        let fv = crate::read::frozen_version(&**self.client().await?, ctx.tenant, f).await?.ok_or_else(nf)?;
        self.pinned_out_on(nav, ctx, a, f, fv, x, lang).await?.flatten().ok_or_else(nf)
    }

    async fn object_out(&self, nav: &StoreNav<'_>, a: &AspectDef, id: Uuid, lang: &str) -> Result<Option<NodeOut>> {
        let Some(v) = nav.view(id).await? else { return Ok(None) };
        let types: Vec<(&str, bool)> = v.types.iter().map(|t| (t.type_name.as_str(), t.implied)).collect();
        let filename = v.content.as_ref().and_then(|c| c.get("filename"));
        Ok(Some(self.object_entry(a, id, &types, v.parts.iter().map(|p| &p.attributes), filename, lang)))
    }

    /// The entry of object `id` in aspect `a` with its names, from what the caller reads of it:
    /// the types it shows as (`(type, implied)`, in type name order), its readable parts in the
    /// order of their part types and the stored upload file name. The one place that names an
    /// object entry: [`Self::object_out`] (one object read as a view) and
    /// [`Self::object_names`] (many objects read set-based) both end here.
    fn object_entry<'m>(
        &self,
        a: &AspectDef,
        id: Uuid,
        types: &[(&str, bool)],
        parts: impl Iterator<Item = &'m Map<String, Value>>,
        filename: Option<&Value>,
        lang: &str,
    ) -> NodeOut {
        let set: BTreeSet<String> = types.iter().map(|(t, _)| t.to_string()).collect();
        let t = self
            .model
            .aspect_node(a, &set)
            .map(|(t, _)| t)
            .or_else(|| types.iter().find(|(_, implied)| !implied).map(|(t, _)| t.to_string()))
            .unwrap_or_default();
        let mut attrs = Map::new();
        for p in parts {
            attrs.extend(p.clone());
        }
        // name patterns may use the stored upload file name: `{_content.filename}`
        if let Some(f) = filename.filter(|f| !f.is_null()) {
            attrs.insert("_content.filename".into(), f.clone());
        }
        for anc in self.model.ancestors(&t) {
            for x in &anc.attributes {
                attrs.entry(x.name.clone()).or_insert_with(|| Value::String(String::new()));
            }
        }
        let (n, d) = self.i18n.names_in(Some(&a.name), lang, &t, &attrs);
        let fallback_display = self.i18n.fallback_in(Some(&a.name), lang, &t, &attrs);
        NodeOut {
            node: format!("o:{id}"),
            file: false,
            display_name: n,
            display_description: d,
            count: None,
            type_name: Some(t),
            id: Some(id),
            fallback_display,
            ..Default::default()
        }
    }

    /// The UNION of the branches (one per part of `access`) that select the readable entry
    /// objects of a level: `from` and `conds` as built for the level, keyset after `after`, at
    /// most `limit` ids per branch. The same rights SQL for a page and for the whole listing.
    #[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
    fn object_branches(
        &self,
        ctx: &Ctx,
        access: &crate::rights::Access,
        from: &str,
        conds: &str,
        after: Option<Uuid>,
        limit: Option<i64>,
        params: &mut Vec<Param>,
    ) -> Result<String> {
        let mut after_cond = String::new();
        if let Some(id) = after {
            params.push(Box::new(id));
            after_cond = format!(" AND x.object_id > ${}", params.len());
        }
        let branches = self.rights_branches(access, ctx, params)?;
        let wh = format!("WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL{conds}{after_cond}");
        let lim = limit.map(|l| format!(" LIMIT {l}")).unwrap_or_default();
        Ok(branches
            .iter()
            .map(|b| format!("(SELECT x.object_id {from} {wh} AND {b} ORDER BY x.object_id{lim})"))
            .collect::<Vec<_>>()
            .join(" UNION "))
    }

    /// SQL text of a grouping key applied to the value expression `v`.
    /// SQL element type of a list column, for an empty-list placeholder.
    fn elem_sql(c: Col) -> &'static str {
        match c {
            Col::Text => "text",
            Col::Int => "bigint",
            Col::Num => "numeric",
            Col::Bool => "boolean",
            Col::Date => "date",
            Col::Ts => "timestamptz",
            Col::Time => "time",
            _ => "text",
        }
    }

    /// Display texts of enum values for a plain attribute path: `<ns>-<Type>-<attr>-<value>`,
    /// falling back to the value itself; empty if the path is not an enum attribute.
    fn enum_display(&self, types: &[String], path: &str, values: &[Value], lang: &str) -> Vec<String> {
        if !path.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return vec![];
        }
        for t in types {
            if let Some(owner) = self.model.path_defining_type(t, path) {
                let Some(ad) = owner.attributes.iter().find(|x| x.name == path) else { continue };
                if !matches!(ad.vt, i3cm_core::catalog::ValueType::Enum { .. }) {
                    return vec![];
                }
                return values
                    .iter()
                    .map(|v| {
                        let raw = v.as_str().unwrap_or_default();
                        self.i18n.enum_label(lang, &owner.name, path, raw).unwrap_or_else(|| raw.to_string())
                    })
                    .collect();
            }
        }
        vec![]
    }

    /// Label of the group of objects without a value: `<aspect>--label-_none`, default "—".
    fn none_label(&self, aspect: &str, lang: &str) -> String {
        let l = self.i18n.label(aspect, lang, "_none");
        if l == "_none" { "—".to_string() } else { l }
    }

    fn key_sql(v: &str, c: Col, k: &GroupKey) -> String {
        let mut t = match c {
            Col::Ts => format!("to_char({v} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"+00:00\"')"),
            Col::Text => v.to_string(),
            _ => format!("{v}::text"),
        };
        if let Some(n) = k.len {
            t = format!("substring({t}, 1, {n})");
        }
        if let Some(f) = k.case {
            t = format!("{f}({t})");
        }
        // objects without a value form one group with the empty key
        format!("coalesce({t}, '')")
    }

    /// The chain of nodes from the top of a view down to `node` (for opening a tree at a node).
    /// An object reached only through a folder of another object has no known chain above it.
    pub async fn aspect_path(&self, ctx: &Ctx, aspect: &str, node: &str, lang: &str) -> Result<Vec<NodeOut>> {
        self.group_exists(ctx, aspect, node).await?;
        let nav = StoreNav::new(self, ctx);
        let grp = |keys: &[String]| -> Vec<NodeOut> {
            (1..=keys.len())
                .map(|i| {
                    let k = &keys[i - 1];
                    let shown = if k.is_empty() && !is_builtin(aspect) { self.none_label(aspect, lang) } else { k.clone() };
                    Self::group_out(format!("g:{}", keys[..i].iter().map(|k| esc(k)).collect::<Vec<_>>().join("/")), shown, None)
                })
                .collect()
        };
        let obj_chain = |id: Uuid| async move {
            let mut out: Vec<NodeOut> = vec![];
            if aspect == VIEW_TYPE {
                if let Some(o) = self.plain_object_out(&nav, id, lang).await? {
                    if let Some(t) = o.type_name.clone() {
                        out.push(Self::group_out(format!("g:{}", esc(&t)), t, None));
                    }
                    out.push(o);
                }
                return Ok::<_, BaseError>(out);
            }
            if is_builtin(aspect) {
                out.extend(self.plain_object_out(&nav, id, lang).await?);
                return Ok(out);
            }
            let a = self.aspect_def(aspect)?;
            let set =
                nav.view(id).await?.map(|v| v.types.iter().map(|t| t.type_name.clone()).collect::<BTreeSet<String>>()).unwrap_or_default();
            if self.model.set_is_a(set.iter(), &a.entry.type_name) && !a.entry.group_by.is_empty() {
                let def = self.model.require_type(&a.entry.type_name)?;
                let mut keys = vec![];
                let c = self.client().await?;
                for g in &a.entry.group_by {
                    let Some(k) = group_key(&expr(g)?) else { break };
                    let Some(ad) = def.attributes.iter().find(|x| x.name == k.attr) else { break };
                    let ct = Col::of(&ad.vt);
                    let (from, v) = if ad.list {
                        (format!("CROSS JOIN LATERAL unnest(x.{}) u", col(&k.attr)), "u".to_string())
                    } else {
                        (String::new(), format!("x.{}", col(&k.attr)))
                    };
                    let sql = format!(
                        "SELECT {} FROM {} x {from} WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL ORDER BY 1 LIMIT 1",
                        Self::key_sql(&v, ct, &k),
                        type_table(def)
                    );
                    match c.query_opt(&sql, &[&ctx.tenant, &id]).await.map_err(db)?.and_then(|r| r.get::<_, Option<String>>(0)) {
                        Some(key) => keys.push(key),
                        None => break,
                    }
                }
                out.extend(grp(&keys));
            }
            out.extend(self.object_out(&nav, a, id, lang).await?);
            Ok(out)
        };
        Ok(match parse_node(node)? {
            NodeRef::Root => vec![],
            NodeRef::Group(keys) => grp(&keys),
            NodeRef::Object(id) => obj_chain(id).await?,
            // below the frozen object (its node, or a folder of it)
            NodeRef::Pinned(f, x) => {
                let mut v = obj_chain(f).await?;
                let a = if is_builtin(aspect) { None } else { Some(self.aspect_def(aspect)?) };
                v.push(self.enter_pinned(&StoreNav::new(self, ctx), ctx, a, f, x, lang).await?);
                v
            }
            NodeRef::Folder(id, label) => {
                let mut v = obj_chain(id).await?;
                v.push(NodeOut { node: node.to_string(), file: false, display_name: label, ..Default::default() });
                v
            }
        })
    }

    /// Group keys of level `prefix.len()` below `prefix` (with counts), or the objects at full
    /// depth. Always in SQL; a list attribute places an object under each of its values.
    /// The grouping columns of an aspect: SQL column, column kind, list attribute, key rule.
    fn group_cols(&self, a: &AspectDef) -> Result<Vec<(String, Col, bool, GroupKey)>> {
        let mut cols = vec![];
        for g in &a.entry.group_by {
            let bad = || BaseError::invalid("aspect.bad_group", "grouping rule cannot run in SQL").with("rule", g.clone());
            let k = group_key(&expr(g)?).ok_or_else(bad)?;
            let owner = self.model.path_defining_type(&a.entry.type_name, &k.attr).ok_or_else(bad)?;
            let ad = owner.attributes.iter().find(|x| x.name == k.attr).ok_or_else(bad)?;
            let c = Col::of(&ad.vt);
            if c == Col::Json {
                return Err(bad());
            }
            // own column, or the column of a supertype or required host type (subquery)
            cols.push((self.attr_col(&a.entry.type_name, &owner.name, &k.attr), c, ad.list, k));
        }
        Ok(cols)
    }

    /// Conditions (` AND …`) for the objects below the group `prefix`, with the view filter.
    fn group_conds(
        &self,
        ctx: &Ctx,
        a: &AspectDef,
        cols: &[(String, Col, bool, GroupKey)],
        prefix: &[String],
        params: &mut Vec<Param>,
    ) -> Result<String> {
        let mut conds = String::new();
        for (i, k) in prefix.iter().enumerate() {
            let (c, ct, list, gk) = &cols[i];
            params.push(param(&Val::Text(k.clone()), Col::Text, false));
            let n = params.len();
            if *list {
                conds.push_str(&format!(
                    " AND EXISTS (SELECT 1 FROM unnest(coalesce(nullif({c}, '{{}}'), ARRAY[NULL]::{}[])) u WHERE {} = ${n})",
                    Self::elem_sql(*ct),
                    Self::key_sql("u", *ct, gk)
                ));
            } else {
                conds.push_str(&format!(" AND {} = ${n}", Self::key_sql(c, *ct, gk)));
            }
        }
        if let Some(w) = &a.entry.filter {
            let f = i3cm_core::paths::filter_in(
                &self.model,
                &a.entry.type_name,
                w,
                i3cm_core::paths::Origin::Catalog,
                i3cm_core::Model::module_of(&a.name),
                &ctx.inactive,
            )?;
            conds.push_str(&format!(" AND {}", self.filter_sql(&f, &a.entry.type_name, ctx, params)?));
        }
        Ok(conds)
    }

    fn entry_from(def: &i3cm_core::catalog::TypeDef) -> String {
        format!(
            "FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL",
            type_table(def)
        )
    }

    async fn group_level(
        &self,
        ctx: &Ctx,
        nav: &StoreNav<'_>,
        a: &AspectDef,
        prefix: &[String],
        lang: &str,
        page: Page,
    ) -> Result<(Vec<NodeOut>, Read)> {
        let def = self.model.require_type(&a.entry.type_name)?;
        let cols = self.group_cols(a)?;
        let level = prefix.len();
        if level > cols.len() {
            return Err(BaseError::invalid("aspect.bad_node", "too many group levels"));
        }
        let access = self.access(ctx, i3cm_core::Art::Read, &a.entry.type_name)?;
        if access.is_empty() {
            return Ok((vec![], Read::default()));
        }
        let limit = page.limit.unwrap_or(MAX_LIST).clamp(1, MAX_LIST);
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let conds = self.group_conds(ctx, a, &cols, prefix, &mut params)?;
        let from = Self::entry_from(def);
        let after = page.after.as_deref().map(parse_node).transpose()?;
        let offset = if after.is_some() { 0 } else { page.offset.max(0) };
        let c = self.client().await?;
        if level < cols.len() {
            // group keys: an aggregate over all readable objects, rights as one clause
            let rights = self.rights_clause(&access, ctx, &mut params)?;
            let wh = format!("WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL{conds} AND {rights}");
            let mut outer = String::from("k IS NOT NULL");
            if let Some(NodeRef::Group(keys)) = &after {
                params.push(Box::new(keys.last().cloned().unwrap_or_default()));
                outer.push_str(&format!(" AND k > ${}", params.len()));
            }
            let (cn, ct, list, gk) = &cols[level];
            let inner = if *list {
                format!(
                    "SELECT DISTINCT x.object_id, {} AS k {from} CROSS JOIN LATERAL unnest(coalesce(nullif({cn}, '{{}}'), ARRAY[NULL]::{}[])) u {wh}",
                    Self::key_sql("u", *ct, gk),
                    Self::elem_sql(*ct)
                )
            } else {
                format!("SELECT {} AS k {from} {wh}", Self::key_sql(cn, *ct, gk))
            };
            let sql = format!("SELECT k, count(*) FROM ({inner}) q WHERE {outer} GROUP BY k ORDER BY k LIMIT {limit} OFFSET {offset}");
            let rows = c.query(&sql, &refs(&params)).await.map_err(db)?;
            let out: Vec<NodeOut> = rows
                .iter()
                .map(|r| {
                    let k: String = r.get(0);
                    let path: Vec<String> = prefix.iter().cloned().chain([k.clone()]).map(|x| esc(&x)).collect();
                    let shown = if k.is_empty() { self.none_label(&a.name, lang) } else { k };
                    NodeOut {
                        node: format!("g:{}", path.join("/")),
                        file: false,
                        display_name: shown,
                        display_description: String::new(),
                        count: Some(r.get(1)),
                        type_name: None,
                        id: None,
                        ..Default::default()
                    }
                })
                .collect();
            // group keys are never left out
            let read = Read { n: out.len(), last: out.last().map(|n| n.node.clone()) };
            Ok((out, read))
        } else {
            // objects: one branch per part of the access, merged by UNION (no OR)
            let after_id = match &after {
                Some(NodeRef::Object(id)) => Some(*id),
                _ => None,
            };
            let union = self.object_branches(ctx, &access, &from, &conds, after_id, Some(limit + offset), &mut params)?;
            let sql = format!("SELECT object_id FROM ({union}) u ORDER BY object_id LIMIT {limit} OFFSET {offset}");
            let ids: Vec<Uuid> = c.query(&sql, &refs(&params)).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
            drop(c);
            // an object gone in between is left out: the ids read decide where the level goes on
            let read = Read { n: ids.len(), last: ids.last().map(|id| format!("o:{id}")) };
            let mut out = vec![];
            for id in ids {
                out.extend(self.object_out(nav, a, id, lang).await?);
            }
            Ok((out, read))
        }
    }

    /// Is a column numeric by its catalog type? Walks a plain dotted path from `start` over
    /// reference ends; the last step must be an integer or decimal attribute. Computed steps
    /// (`count()` and the like) and system attributes are not: their JSON type decides. An end
    /// several references have is the one of the aspect's module `ns`, else the base's
    /// ([`i3cm_core::Model::read_end`]); still ambiguous, the column is not numeric.
    fn column_numeric(&self, ns: &str, start: &str, path: &str) -> bool {
        let steps: Vec<&str> = path.split('.').collect();
        if steps.is_empty() || steps.iter().any(|s| s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')) {
            return false;
        }
        let mut cur = start.to_string();
        for s in &steps[..steps.len() - 1] {
            let set: BTreeSet<String> = [cur.clone()].into_iter().collect();
            match self.model.read_end(&set, s, Some(ns)) {
                Ok(Some((r, i3cm_core::catalog::Side::Holder))) => cur = r.target.type_name.clone(),
                Ok(Some((r, i3cm_core::catalog::Side::Target))) => cur = r.holder.type_name.clone(),
                _ => return false,
            }
        }
        let last = steps[steps.len() - 1];
        self.model
            .path_defining_type(&cur, last)
            .and_then(|d| d.attributes.iter().find(|x| x.name == last))
            .is_some_and(|ad| matches!(Col::of(&ad.vt), Col::Int | Col::Num))
    }

    async fn node_def<'b>(&self, nav: &StoreNav<'_>, a: &'b AspectDef, id: Uuid) -> Result<(Arc<ObjectView>, String, Option<&'b NodeDef>)> {
        let v = nav.view(id).await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
        let set: BTreeSet<String> = v.types.iter().map(|t| t.type_name.clone()).collect();
        match self.model.aspect_node(a, &set) {
            Some((t, n)) => Ok((v, t, Some(n))),
            None => Ok((v.clone(), self.main_type(&v.types).map(|t| t.type_name.clone()).unwrap_or_default(), None)),
        }
    }

    fn file_name(pattern: &str, attrs: &Map<String, Value>) -> String {
        let mut out = pattern.to_string();
        for (k, v) in attrs {
            out = out.replace(&format!("{{{k}}}"), &display(v));
        }
        out.replace('/', "_")
    }

    async fn objects_of(&self, nav: &StoreNav<'_>, id: Uuid, path: &str) -> Result<Vec<Uuid>> {
        let e = expr(path)?;
        Ok(eval(nav, &e, &[Item::Obj(id)]).await?.into_iter().filter_map(|i| if let Item::Obj(x) = i { Some(x) } else { None }).collect())
    }

    async fn files_of(&self, nav: &StoreNav<'_>, id: Uuid, n: &NodeDef, attrs: &Map<String, Value>) -> Result<Vec<(String, Item)>> {
        let mut out = vec![];
        for f in &n.files {
            // the first source present is read: the path, else its fallbacks in order
            for p in std::iter::once(&f.path).chain(f.fallback.iter()) {
                let e = expr(p)?;
                if let Some(it) = eval(nav, &e, &[Item::Obj(id)]).await?.into_iter().next() {
                    out.push((Self::file_name(&f.name, attrs), it));
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Where writing a file of an object node goes: always its first source, never a fallback
    /// (so a verbatim fallback such as a plain text is never overwritten).
    pub async fn file_write_item(&self, ctx: &Ctx, aspect: &str, node: &str, name: &str) -> Result<Option<Item>> {
        if is_builtin(aspect) {
            return Ok(None);
        }
        let nav = StoreNav::new(self, ctx);
        let NodeRef::Object(id) = parse_node(node)? else { return Ok(None) };
        let a = self.aspect_def(aspect)?;
        let (v, node_type, n) = self.node_def(&nav, a, id).await?;
        let Some(n) = n else { return Ok(None) };
        let attrs = StoreNav::attrs(&v);
        let Some(f) = n.files.iter().find(|f| Self::file_name(&f.name, &attrs) == name) else { return Ok(None) };
        // the first source, resolved from the node's type (present or not): never a fallback,
        // never a text of the same local name owned by another type of the object
        if f.path == "_content" {
            return Ok(Some(Item::Content(id)));
        }
        if let Some(tt) = f.path.strip_prefix("_texts.") {
            let tt = tt.trim_matches('`');
            let own: std::collections::BTreeSet<String> = self.model.path_types(&node_type).iter().map(|d| d.name.clone()).collect();
            let set: std::collections::BTreeSet<String> = v.types.iter().map(|t| t.type_name.clone()).collect();
            return Ok(self
                .model
                .text_type_for(&own, tt)
                .or_else(|| self.model.text_type_for(&set, tt))
                .map(|x| Item::Text(id, x.name.clone())));
        }
        let e = expr(&f.path)?;
        Ok(eval(&nav, &e, &[Item::Obj(id)]).await?.into_iter().next())
    }

    pub async fn aspect_children(&self, ctx: &Ctx, aspect: &str, node: &str, lang: &str) -> Result<Vec<NodeOut>> {
        self.aspect_children_paged(ctx, aspect, node, lang, Page::default()).await
    }

    /// Children of a node, one page; every entry carries name, path name, size, change time and
    /// inode.
    pub async fn aspect_children_paged(&self, ctx: &Ctx, aspect: &str, node: &str, lang: &str, page: Page) -> Result<Vec<NodeOut>> {
        self.children_page(ctx, aspect, node, lang, page, true).await
    }

    /// [`Store::aspect_children_paged`] with the search slot `q` (and `prefix`): only the object
    /// nodes whose object the full-text search finds (groups and files are not found), in the
    /// order of the listing, without `pathName` (without `q` the page of [`Self::children_block`]
    /// and its cursor). The listing is read page by page after `after`
    /// until the page is full, the listing ends or [`MAX_CHILDREN_SCAN`] nodes were read; the
    /// second value is the node to go on after (`I3cm-Next`), `None` at the end of the listing.
    /// `offset` counts the nodes found. A level that is not read page by page (the children of
    /// an object, a folder) is built once per request and searched from the cursor on; its
    /// cursor names a file as the node of its object with `#<k>` for the k-th later file.
    #[allow(clippy::too_many_arguments)]
    pub async fn aspect_children_q(
        &self,
        ctx: &Ctx,
        aspect: &str,
        node: &str,
        lang: &str,
        page: Page,
        q: Option<&str>,
        prefix: bool,
    ) -> Result<(Vec<NodeOut>, Option<String>)> {
        let text = {
            let c = self.client().await?;
            self.text_match(&**c, ctx, q, prefix).await?
        };
        // without words: the page and where the listing goes on
        let Some(m) = text else { return self.children_block(ctx, aspect, node, lang, page, true).await };
        Self::visible(ctx, aspect)?;
        self.group_exists(ctx, aspect, node).await?;
        let nav = StoreNav::new(self, ctx);
        let limit = page.limit.unwrap_or(MAX_LIST).clamp(1, MAX_LIST) as usize;
        // as without `q`: `offset` only without `after`
        let mut skip = if page.after.is_some() { 0 } else { page.offset.max(0) as usize };
        // read at least this many nodes at a time: few of them may be found
        let chunk = limit.max(200);
        let mut after = page.after.clone();
        let ask = |after: Option<String>| Page { offset: 0, limit: Some(chunk as i64), after };
        let (mut raw, read) = self.level(ctx, &nav, aspect, node, lang, ask(after.clone())).await?;
        let (mut out, next) = match read {
            None => {
                // the complete level, searched in blocks from the cursor on
                let start = after.as_deref().map(|a| after_cursor(&raw, a)).transpose()?.unwrap_or(0);
                let stop = (start + MAX_CHILDREN_SCAN).min(raw.len());
                let mut picked: BTreeSet<usize> = BTreeSet::new();
                let mut next = (stop < raw.len()).then(|| cursor_of(&raw, stop - 1));
                let mut i = start;
                'blocks: while i < stop {
                    let j = (i + chunk).min(stop);
                    let ids: Vec<Uuid> = raw[i..j].iter().filter(|n| !n.file).filter_map(|n| n.id).collect();
                    let found = {
                        let c = self.client().await?;
                        self.text_matching(&**c, ctx, &m, &ids).await?
                    };
                    for (k, n) in raw.iter().enumerate().take(j).skip(i) {
                        if n.file || !n.id.is_some_and(|id| found.contains(&id)) {
                            continue;
                        }
                        if skip > 0 {
                            skip -= 1;
                            continue;
                        }
                        picked.insert(k);
                        if picked.len() >= limit {
                            next = Some(cursor_of(&raw, k));
                            break 'blocks;
                        }
                    }
                    i = j;
                }
                let out = raw.into_iter().enumerate().filter(|(k, _)| picked.contains(k)).map(|(_, n)| n).collect();
                (out, next)
            }
            Some(mut read) => {
                let mut out: Vec<NodeOut> = vec![];
                let mut scanned = 0usize;
                let next = loop {
                    let ids: Vec<Uuid> = raw.iter().filter_map(|n| n.id).collect();
                    let found = {
                        let c = self.client().await?;
                        self.text_matching(&**c, ctx, &m, &ids).await?
                    };
                    let mut full = None;
                    for n in raw {
                        if n.file || !n.id.is_some_and(|id| found.contains(&id)) {
                            continue;
                        }
                        if skip > 0 {
                            skip -= 1;
                            continue;
                        }
                        let at = n.cursor.clone().unwrap_or_else(|| n.node.clone());
                        out.push(n);
                        if out.len() >= limit {
                            full = Some(at);
                            break;
                        }
                    }
                    if full.is_some() {
                        break full;
                    }
                    // the end of the level: fewer nodes read than asked (not fewer returned:
                    // objects left out of a block do not end it)
                    if read.n < chunk {
                        break None;
                    }
                    let Some(last) = read.last.take() else { break None };
                    // a listing that does not move on (an `after` it does not know) ends here
                    if after.as_deref() == Some(last.as_str()) {
                        break None;
                    }
                    scanned += read.n;
                    after = Some(last);
                    if scanned >= MAX_CHILDREN_SCAN {
                        break after;
                    }
                    let (r, rd) = self.level(ctx, &nav, aspect, node, lang, ask(after.clone())).await?;
                    let Some(rd) = rd else { break None };
                    (raw, read) = (r, rd);
                };
                (out, next)
            }
        };
        Self::set_names(&mut out);
        self.decorate(ctx, &nav, aspect, lang, &mut out).await?;
        Ok((out, next))
    }

    /// One read of the children of a node (see [`Level`]), without names, sizes and the
    /// visibility checks of [`Self::children_page`].
    async fn level(&self, ctx: &Ctx, nav: &StoreNav<'_>, aspect: &str, node: &str, lang: &str, page: Page) -> Result<Level> {
        if is_builtin(aspect) {
            self.builtin_children(ctx, nav, aspect, node, lang, page).await
        } else {
            self.children_raw(ctx, nav, aspect, node, lang, page).await
        }
    }

    /// Children of a node, one page, with `pathName` only if `path_names` (a caller that lays out
    /// the complete listing itself does without).
    pub(crate) async fn children_page(
        &self,
        ctx: &Ctx,
        aspect: &str,
        node: &str,
        lang: &str,
        page: Page,
        path_names: bool,
    ) -> Result<Vec<NodeOut>> {
        Ok(self.children_block(ctx, aspect, node, lang, page, path_names).await?.0)
    }

    /// [`Self::children_page`] and the cursor to go on after for the next page (`after`), `None`
    /// at the end of the listing; a page shorter than asked is not the end.
    pub(crate) async fn children_block(
        &self,
        ctx: &Ctx,
        aspect: &str,
        node: &str,
        lang: &str,
        page: Page,
        path_names: bool,
    ) -> Result<(Vec<NodeOut>, Option<String>)> {
        Self::visible(ctx, aspect)?;
        self.group_exists(ctx, aspect, node).await?;
        let nav = StoreNav::new(self, ctx);
        let (offset, after) = (page.offset, page.after.clone());
        let limit = page.limit.unwrap_or(MAX_LIST).clamp(1, MAX_LIST) as usize;
        let (mut out, read) = self.level(ctx, &nav, aspect, node, lang, page).await?;
        // a short listing is complete before it is cut to the page: its names come from it
        let mut names: Option<Option<HashMap<String, String>>> = None;
        let next = match read {
            None => {
                if path_names {
                    Self::set_names(&mut out);
                    names = Some((out.len() <= MAX_PATH_NAMED).then(|| Self::path_names_of(&out)));
                }
                // short listings: keyset by position of the given cursor, else offset
                let skip = match after.as_deref() {
                    Some(a) => after_cursor(&out, a)?,
                    None => offset.max(0) as usize,
                };
                let end = skip.saturating_add(limit).min(out.len());
                let next = (end < out.len()).then(|| cursor_of(&out, end - 1));
                out = out.into_iter().skip(skip).take(limit).collect();
                next
            }
            Some(read) => {
                if path_names && offset <= 0 && after.is_none() && read.n < limit {
                    // the first page holds the whole listing: no second read for the names
                    Self::set_names(&mut out);
                    names = Some(Some(Self::path_names_of(&out)));
                }
                if read.n >= limit { read.last } else { None }
            }
        };
        Self::set_names(&mut out);
        // an empty page has nothing to name: the listing is not read
        if path_names && !out.is_empty() {
            let names = match names {
                Some(n) => n,
                None => self.path_names_below(ctx, &nav, aspect, node, lang, MAX_PATH_NAMED).await?,
            };
            if let Some(names) = names {
                for n in out.iter_mut() {
                    n.path_name = names.get(&entry_key(n)).cloned();
                }
            }
        }
        self.decorate(ctx, &nav, aspect, lang, &mut out).await?;
        Ok((out, next))
    }

    /// `name` and `fallback_name` of entries from their display names.
    fn set_names(out: &mut [NodeOut]) {
        for n in out.iter_mut() {
            n.name = fixed_name(&n.node).unwrap_or_else(|| fs_name(&n.display_name));
            n.fallback_name = n.fallback_display.as_deref().map(fs_name);
        }
    }

    /// Names in paths of the entries of a complete listing (names set), collisions resolved by
    /// [`project`]: nodes by their directory name, files by their file name; key: [`entry_key`].
    fn path_names_of(all: &[NodeOut]) -> HashMap<String, String> {
        let named: Vec<Named> =
            all.iter().map(|c| Named { name: &c.name, file: c.file, fallback: c.fallback_name.as_deref(), key: &c.node }).collect();
        project(&named)
            .into_iter()
            .filter_map(|(name, slot)| match slot {
                Slot::Dir(i) | Slot::File(i) => Some((entry_key(&all[i]), name)),
                Slot::Index(_) => None,
            })
            .collect()
    }

    /// Children of a module aspect node: one page of a level read page by page, else the
    /// complete level (see [`Level`]).
    async fn children_raw(&self, ctx: &Ctx, nav: &StoreNav<'_>, aspect: &str, node: &str, lang: &str, page: Page) -> Result<Level> {
        let a = self.aspect_def(aspect)?;
        Ok(match parse_node(node)? {
            NodeRef::Root => {
                let (out, read) = self.group_level(ctx, nav, a, &[], lang, page).await?;
                (out, Some(read))
            }
            NodeRef::Group(keys) => {
                let (out, read) = self.group_level(ctx, nav, a, &keys, lang, page).await?;
                (out, Some(read))
            }
            NodeRef::Object(id) => {
                let (v, _, n) = self.node_def(nav, a, id).await?;
                let Some(n) = n else { return Ok((vec![], None)) };
                let attrs = StoreNav::attrs(&v);
                let mut files = vec![];
                for (name, it) in self.files_of(nav, id, n, &attrs).await? {
                    files.push(NodeOut {
                        node: format!("o:{id}"),
                        file: true,
                        display_name: name,
                        display_description: String::new(),
                        count: None,
                        type_name: None,
                        id: Some(id),
                        src: Some(it),
                        ..Default::default()
                    });
                }
                let mut out = vec![];
                for s in &n.sub_nodes {
                    let ids = self.objects_of(nav, id, &s.path).await?;
                    if s.folder {
                        out.push(NodeOut {
                            node: format!("f:{id}:{}", s.label),
                            file: false,
                            display_name: self.i18n.label(&a.name, lang, &s.label),
                            display_description: String::new(),
                            count: Some(ids.len() as i64),
                            type_name: None,
                            id: None,
                            ..Default::default()
                        });
                    } else {
                        out.extend(self.entries_below(nav, ctx, Some(a), &v, ids, lang).await?);
                    }
                }
                // entries in the order of the definition (files block and sub-node block)
                if n.files_first {
                    files.extend(out);
                    (files, None)
                } else {
                    out.extend(files);
                    (out, None)
                }
            }
            NodeRef::Folder(id, label) => {
                let (v, _, n) = self.node_def(nav, a, id).await?;
                let s = n
                    .and_then(|n| n.sub_nodes.iter().find(|s| s.label == label))
                    .ok_or_else(|| BaseError::invalid("aspect.bad_node", "unknown folder").with("folder", label.clone()))?;
                let ids = self.objects_of(nav, id, &s.path).await?;
                (self.entries_below(nav, ctx, Some(a), &v, ids, lang).await?, None)
            }
            // an object pinned at a frozen object has no children
            NodeRef::Pinned(..) => (vec![], None),
        })
    }

    pub async fn aspect_node(&self, ctx: &Ctx, aspect: &str, node: &str, lang: &str) -> Result<NodeDetail> {
        Self::visible(ctx, aspect)?;
        if is_builtin(aspect) {
            return self.builtin_node(ctx, aspect, node, lang).await;
        }
        let a = self.aspect_def(aspect)?;
        let nav = StoreNav::new(self, ctx);
        let mut pinned = None;
        let id = match parse_node(node)? {
            NodeRef::Object(id) => id,
            // in its state when the frozen object was frozen; a leaf without tabs, files and functions
            NodeRef::Pinned(f, x) => {
                pinned = Some(self.enter_pinned(&nav, ctx, Some(a), f, x, lang).await?);
                x
            }
            NodeRef::Group(keys) => {
                // a group exists for the caller only with at least one readable object below it
                if !self.group_readable(ctx, a, &keys).await? {
                    return Err(Self::no_group(&keys));
                }
                let k = keys.last().cloned().unwrap_or_default();
                let shown = if k.is_empty() { self.none_label(&a.name, lang) } else { k };
                // the tabs of this grouping level; their rows come page by page from `aspect_tab`
                let tabs = keys
                    .len()
                    .checked_sub(1)
                    .and_then(|l| a.entry.group_tabs.get(l))
                    .map(|level| {
                        level
                            .iter()
                            .map(|t| TabOut {
                                key: t.label.clone(),
                                label: self.i18n.label(&a.name, lang, &t.label),
                                columns: t.columns.iter().map(|c| self.i18n.label(&a.name, lang, &c.label)).collect(),
                                rows: vec![],
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                return Ok(NodeDetail {
                    node: NodeOut {
                        node: node.to_string(),
                        file: false,
                        display_name: shown,
                        display_description: String::new(),
                        count: None,
                        type_name: None,
                        id: None,
                        ..Default::default()
                    },
                    attributes: vec![],
                    tabs,
                    files: vec![],
                    functions: vec![],
                });
            }
            _ => return Err(BaseError::invalid("aspect.bad_node", "details exist for objects and groups")),
        };
        let out = self.object_out(&nav, a, id, lang).await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
        let (v, _, n) = self.node_def(&nav, a, id).await?;
        let n = n.cloned().unwrap_or_default();
        let focus = [Item::Obj(id)];
        let mut attributes = vec![];
        for x in &n.attributes {
            let vals = eval(&nav, &expr(&x.path)?, &focus).await?;
            let values: Vec<Value> = vals.iter().map(|i| i.to_json()).collect();
            let display = self.enum_display(&v.types.iter().map(|t| t.type_name.clone()).collect::<Vec<_>>(), &x.path, &values, lang);
            attributes.push(LabeledValues { key: x.label.clone(), label: self.i18n.label(&a.name, lang, &x.label), values, display });
        }
        let mut tabs = vec![];
        for t in &n.tabs {
            let mut rows = vec![];
            for row in self.objects_of(&nav, id, &t.path).await? {
                let mut cells = vec![];
                for c in &t.columns {
                    let vals = eval(&nav, &expr(&c.path)?, &[Item::Obj(row)]).await?;
                    cells.push(Value::Array(vals.iter().map(|i| i.to_json()).collect()));
                }
                rows.push(serde_json::json!({"node": format!("o:{row}"), "cells": cells}));
            }
            tabs.push(TabOut {
                key: t.label.clone(),
                label: self.i18n.label(&a.name, lang, &t.label),
                columns: t.columns.iter().map(|c| self.i18n.label(&a.name, lang, &c.label)).collect(),
                rows,
            });
        }
        let attrs = StoreNav::attrs(&v);
        let files = self.files_of(&nav, id, &n, &attrs).await?.into_iter().map(|(n, _)| n).collect();
        let functions = n
            .functions
            .iter()
            .map(|f| {
                let mut o = serde_json::json!({"name": f.name, "label": self.i18n.label(&a.name, lang, &f.name)});
                match &f.op {
                    Some(op) => o["op"] = serde_json::json!(op),
                    None => o["url"] = serde_json::json!(f.url),
                }
                o
            })
            .collect();
        if let Some(p) = pinned {
            return Ok(NodeDetail { node: p, attributes, tabs: vec![], files: vec![], functions: vec![] });
        }
        Ok(NodeDetail { node: out, attributes, tabs, files, functions })
    }

    /// The data of an object node as raw values, with the rights of the view (`aspect_node`):
    /// `{"aspect", "node", "id", "types", "attributes": {key: [values]}, "tabs": {key: [{"node",
    /// "id", "cells": {key: [values]}}]}}`, keys as the aspect names them. Rows of objects the
    /// caller cannot read are left out, as in the view; group nodes have no data.
    pub async fn aspect_data(&self, ctx: &Ctx, aspect: &str, node: &str) -> Result<Value> {
        self.aspect_data_with(ctx, aspect, node, None).await
    }

    /// `aspect_data` on a given connection: module code reads on its order's connection and sees
    /// what the order wrote so far.
    pub async fn aspect_data_on(&self, c: &tokio_postgres::Client, ctx: &Ctx, aspect: &str, node: &str) -> Result<Value> {
        self.aspect_data_with(ctx, aspect, node, Some(c)).await
    }

    async fn aspect_data_with(&self, ctx: &Ctx, aspect: &str, node: &str, client: Option<&tokio_postgres::Client>) -> Result<Value> {
        Self::visible(ctx, aspect)?;
        if is_builtin(aspect) {
            return Err(BaseError::invalid("aspect.bad_node", "data exist for object nodes of declared aspects").with("aspect", aspect));
        }
        let a = self.aspect_def(aspect)?;
        let nav = match client {
            Some(c) => StoreNav::on(self, ctx, c),
            None => StoreNav::new(self, ctx),
        };
        let mut pinned = false;
        let id = match parse_node(node)? {
            NodeRef::Object(id) => id,
            NodeRef::Pinned(f, x) => {
                self.enter_pinned(&nav, ctx, Some(a), f, x, "en").await?;
                pinned = true;
                x
            }
            _ => return Err(BaseError::invalid("aspect.bad_node", "data exist for object nodes (o:<id>)").with("node", node)),
        };
        self.object_out(&nav, a, id, "en").await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
        let (v, _, n) = self.node_def(&nav, a, id).await?;
        let n = n.cloned().unwrap_or_default();
        let focus = [Item::Obj(id)];
        let mut attributes = serde_json::Map::new();
        for x in &n.attributes {
            let vals = eval(&nav, &expr(&x.path)?, &focus).await?;
            attributes.insert(x.label.clone(), Value::Array(vals.iter().map(|i| i.to_json()).collect()));
        }
        let mut tabs = serde_json::Map::new();
        for t in n.tabs.iter().filter(|_| !pinned) {
            let mut rows = vec![];
            for row in self.objects_of(&nav, id, &t.path).await? {
                if self.plain_object_out(&nav, row, "en").await?.is_none() {
                    continue;
                }
                let mut cells = serde_json::Map::new();
                for c in &t.columns {
                    let vals = eval(&nav, &expr(&c.path)?, &[Item::Obj(row)]).await?;
                    cells.insert(c.label.clone(), Value::Array(vals.iter().map(|i| i.to_json()).collect()));
                }
                rows.push(serde_json::json!({"node": format!("o:{row}"), "id": row, "cells": cells}));
            }
            tabs.insert(t.label.clone(), Value::Array(rows));
        }
        let types: Vec<&str> = v.types.iter().map(|t| t.type_name.as_str()).collect();
        Ok(serde_json::json!({"aspect": aspect, "node": node, "id": id, "types": types, "attributes": attributes, "tabs": tabs}))
    }

    /// One tab of an object node, sorted and paged by the server. `sort` is a column index
    /// (numbers by value, other values as text, empty cells last), `limit: None` returns all
    /// rows (export). Every row carries
    /// the object's display name and type, so a tab without columns can be shown as a list.
    #[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
    pub async fn aspect_tab(
        &self,
        ctx: &Ctx,
        aspect: &str,
        node: &str,
        tab: &str,
        sort: Option<(usize, bool)>,
        page: Page,
        lang: &str,
    ) -> Result<TabPage> {
        self.aspect_tab_q(ctx, aspect, node, tab, sort, page, None, false, lang).await
    }

    /// [`Store::aspect_tab`] with the search slot `q` (and `prefix`): only the rows whose
    /// object the full-text search finds; sorting, paging and `total` as without it, over
    /// those rows.
    #[allow(clippy::too_many_arguments)]
    pub async fn aspect_tab_q(
        &self,
        ctx: &Ctx,
        aspect: &str,
        node: &str,
        tab: &str,
        sort: Option<(usize, bool)>,
        page: Page,
        q: Option<&str>,
        prefix: bool,
        lang: &str,
    ) -> Result<TabPage> {
        Self::visible(ctx, aspect)?;
        let a = self.aspect_def(aspect)?;
        let text = {
            let c = self.client().await?;
            self.text_match(&**c, ctx, q, prefix).await?
        };
        let nav = StoreNav::new(self, ctx);
        let id = match parse_node(node)? {
            NodeRef::Object(id) => id,
            NodeRef::Group(keys) => return self.group_tab(ctx, &nav, a, &keys, tab, sort, page, text.as_ref(), lang).await,
            _ => return Err(BaseError::not_found("aspect.no_tab", "no such tab").with("tab", tab)),
        };
        let (_, nt, n) = self.node_def(&nav, a, id).await?;
        let t = n
            .and_then(|n| n.tabs.iter().find(|t| t.label == tab))
            .ok_or_else(|| BaseError::not_found("aspect.no_tab", "no such tab").with("tab", tab))?
            .clone();
        let mut objects = self.objects_of(&nav, id, &t.path).await?;
        if let Some(m) = &text {
            let c = self.client().await?;
            let found = self.text_matching(&**c, ctx, m, &objects).await?;
            objects.retain(|o| found.contains(o));
        }
        let mut rows = vec![];
        for row in objects {
            let Some(o) = self.plain_object_out(&nav, row, lang).await? else { continue };
            let mut cells = vec![];
            for c in &t.columns {
                let vals = eval(&nav, &expr(&c.path)?, &[Item::Obj(row)]).await?;
                cells.push(Value::Array(vals.iter().map(|i| i.to_json()).collect()));
            }
            rows.push(TabRow { node: o.node, display_name: o.display_name, type_name: o.type_name, cells });
        }
        if let Some((col, desc)) = sort {
            if col >= t.columns.len() {
                return Err(BaseError::invalid("aspect.bad_sort", "sort names a column index of the tab").with("sort", col.to_string()));
            }
            let numeric = self.column_numeric(i3cm_core::Model::module_of(&a.name), &nt, &format!("{}.{}", t.path, t.columns[col].path));
            let mut keyed: Vec<(Option<SortKey>, TabRow)> = rows.into_iter().map(|r| (sort_key(&r.cells[col], numeric), r)).collect();
            keyed.sort_by(|a, b| cmp_keys(&a.0, &b.0, desc));
            rows = keyed.into_iter().map(|(_, r)| r).collect();
        }
        let total = rows.len();
        let rows = match page.limit {
            Some(l) => rows.into_iter().skip(page.offset.max(0) as usize).take(l.clamp(1, 1000) as usize).collect(),
            None => rows,
        };
        Ok(TabPage {
            key: t.label.clone(),
            label: self.i18n.label(&a.name, lang, &t.label),
            columns: t.columns.iter().map(|c| self.i18n.label(&a.name, lang, &c.label)).collect(),
            total,
            rows,
        })
    }

    /// A group node of a declared aspect exists for the caller only with a readable object below
    /// it; otherwise every route that takes the node answers `404 aspect.no_group` (details,
    /// tabs, path, entry, index, children alike). Other nodes pass.
    async fn group_exists(&self, ctx: &Ctx, aspect: &str, node: &str) -> Result<()> {
        if is_builtin(aspect) {
            return Ok(());
        }
        let NodeRef::Group(keys) = parse_node(node)? else { return Ok(()) };
        Self::visible(ctx, aspect)?;
        let a = self.aspect_def(aspect)?;
        if self.group_readable(ctx, a, &keys).await? { Ok(()) } else { Err(Self::no_group(&keys)) }
    }

    /// The error for a group the caller cannot see: no readable object below it, or no such key.
    fn no_group(keys: &[String]) -> BaseError {
        BaseError::not_found("aspect.no_group", "no such group")
            .with("node", format!("g:{}", keys.iter().map(|k| esc(k)).collect::<Vec<_>>().join("/")))
    }

    /// The readable entry objects below the group `keys` as SQL (`SELECT x.object_id …`, one
    /// UNION branch per part of the access), with its parameters; `None` without read access.
    fn group_ids_sql(&self, ctx: &Ctx, a: &AspectDef, keys: &[String]) -> Result<Option<(String, Vec<Param>)>> {
        self.group_ids_sql_text(ctx, a, keys, None)
    }

    /// [`Store::group_ids_sql`], with `text` only the objects the search slot finds.
    fn group_ids_sql_text(
        &self,
        ctx: &Ctx,
        a: &AspectDef,
        keys: &[String],
        text: Option<&crate::search::TextMatch>,
    ) -> Result<Option<(String, Vec<Param>)>> {
        let cols = self.group_cols(a)?;
        if keys.is_empty() || keys.len() > cols.len() {
            return Ok(None);
        }
        let access = self.access(ctx, i3cm_core::Art::Read, &a.entry.type_name)?;
        if access.is_empty() {
            return Ok(None);
        }
        let def = self.model.require_type(&a.entry.type_name)?;
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let mut conds = self.group_conds(ctx, a, &cols, keys, &mut params)?;
        if let Some(m) = text {
            conds.push_str(&format!(" AND {}", self.text_match_cond(ctx, m, "x.object_id", &mut params)?));
        }
        let from = Self::entry_from(def);
        let branches = self.rights_branches(&access, ctx, &mut params)?;
        let wh = format!("WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL{conds}");
        let sql = branches.iter().map(|b| format!("SELECT x.object_id {from} {wh} AND {b}")).collect::<Vec<_>>().join(" UNION ");
        Ok(Some((sql, params)))
    }

    /// Whether the caller can read at least one entry object below the group `keys`.
    async fn group_readable(&self, ctx: &Ctx, a: &AspectDef, keys: &[String]) -> Result<bool> {
        let Some((ids_sql, params)) = self.group_ids_sql(ctx, a, keys)? else { return Ok(false) };
        let c = self.client().await?;
        Ok(c.query_one(&format!("SELECT EXISTS ({ids_sql})"), &refs(&params)).await.map_err(db)?.get(0))
    }

    /// One tab of a group node: the entry objects below the group (all deeper levels), with the
    /// rights and the view filter of the group listing. Ids, count and order come from SQL; a
    /// column that is a plain attribute of the entry type sorts in SQL, any other column sorts
    /// in memory up to [`MAX_GROUP_TAB_SORT`] rows: only that column is computed for every row,
    /// the other columns only for the rows of the page. A group without a readable object is
    /// not found, like a group that does not exist.
    #[allow(clippy::too_many_arguments)]
    async fn group_tab(
        &self,
        ctx: &Ctx,
        nav: &StoreNav<'_>,
        a: &AspectDef,
        keys: &[String],
        tab: &str,
        sort: Option<(usize, bool)>,
        page: Page,
        text: Option<&crate::search::TextMatch>,
        lang: &str,
    ) -> Result<TabPage> {
        use futures_util::stream::{self, StreamExt, TryStreamExt};
        let no_tab = || BaseError::not_found("aspect.no_tab", "no such tab").with("tab", tab);
        let levels = a.entry.group_by.len();
        if keys.is_empty() || keys.len() > levels {
            return Err(no_tab());
        }
        let t = a.entry.group_tabs.get(keys.len() - 1).and_then(|l| l.iter().find(|t| t.label == tab)).ok_or_else(no_tab)?.clone();
        if let Some((col, _)) = sort
            && col >= t.columns.len()
        {
            return Err(BaseError::invalid("aspect.bad_sort", "sort names a column index of the tab").with("sort", col.to_string()));
        }
        let Some((ids_sql, params)) = self.group_ids_sql_text(ctx, a, keys, text)? else { return Err(Self::no_group(keys)) };
        let def = self.model.require_type(&a.entry.type_name)?;
        let c = self.client().await?;
        let total: i64 = c.query_one(&format!("SELECT count(*) FROM ({ids_sql}) u"), &refs(&params)).await.map_err(db)?.get(0);
        if total == 0 {
            // the search slot found nothing in a group that exists: an empty page
            if text.is_some() && self.group_readable(ctx, a, keys).await? {
                return Ok(TabPage {
                    key: t.label.clone(),
                    label: self.i18n.label(&a.name, lang, &t.label),
                    columns: t.columns.iter().map(|c| self.i18n.label(&a.name, lang, &c.label)).collect(),
                    total: 0,
                    rows: vec![],
                });
            }
            return Err(Self::no_group(keys));
        }
        if total > MAX_GROUP_TAB_ROWS && page.limit.is_none() {
            return Err(BaseError::invalid("aspect.tab_too_large", "too many rows to export the tab at once")
                .with("rows", total.to_string())
                .with("limit", MAX_GROUP_TAB_ROWS.to_string()));
        }
        let (offset, limit) = (page.offset.max(0), page.limit.map(|l| l.clamp(1, MAX_LIST)).unwrap_or(MAX_GROUP_TAB_ROWS));
        // a plain attribute of the entry type's own table sorts in SQL
        let sql_sort = sort.and_then(|(i, desc)| {
            let k = group_key(&expr(&t.columns[i].path).ok()?)?;
            if k.len.is_some() || k.case.is_some() {
                return None;
            }
            let ad = def.attributes.iter().find(|x| x.name == k.attr)?;
            let ct = Col::of(&ad.vt);
            (!ad.list && ct != Col::Json).then(|| {
                let v = format!("y.{}", col(&k.attr));
                let v = if ct == Col::Text { format!("lower({v})") } else { v };
                format!("{v} {} NULLS LAST, u.object_id", if desc { "DESC" } else { "ASC" })
            })
        });
        let ids: Vec<Uuid> = match (sort, sql_sort) {
            (_, Some(order)) => {
                let sql = format!(
                    "SELECT u.object_id FROM ({ids_sql}) u JOIN {} y ON y.tenant_id=$1 AND y.object_id=u.object_id AND y.valid_to IS NULL AND y.deleted_at IS NULL ORDER BY {order} LIMIT {limit} OFFSET {offset}",
                    type_table(def)
                );
                let ids = c.query(&sql, &refs(&params)).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
                drop(c);
                ids
            }
            (None, None) => {
                // no sort: the id order needs no join on the entry table
                let sql = format!("SELECT object_id FROM ({ids_sql}) u ORDER BY object_id LIMIT {limit} OFFSET {offset}");
                let ids = c.query(&sql, &refs(&params)).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
                drop(c);
                ids
            }
            (Some((col, desc)), None) => {
                if total > MAX_GROUP_TAB_SORT {
                    return Err(BaseError::invalid("aspect.sort_too_large", "this column cannot be sorted for so many rows")
                        .with("rows", total.to_string())
                        .with("limit", MAX_GROUP_TAB_SORT.to_string()));
                }
                let all: Vec<Uuid> = c
                    .query(&format!("SELECT object_id FROM ({ids_sql}) u ORDER BY object_id"), &refs(&params))
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect();
                drop(c);
                // only the sort column for every row, a few objects at a time
                let e = expr(&t.columns[col].path)?;
                let e = &e;
                let numeric = self.column_numeric(i3cm_core::Model::module_of(&a.name), &a.entry.type_name, &t.columns[col].path);
                let mut keyed: Vec<(Option<SortKey>, Uuid)> = stream::iter(all)
                    .map(|id| async move {
                        let vals = eval(nav, e, &[Item::Obj(id)]).await?;
                        Ok::<_, BaseError>((sort_key(&Value::Array(vals.iter().map(|i| i.to_json()).collect()), numeric), id))
                    })
                    .buffered(TAB_READ_PARALLEL)
                    .try_collect()
                    .await?;
                keyed.sort_by(|a, b| cmp_keys(&a.0, &b.0, desc));
                keyed.into_iter().skip(offset as usize).take(limit as usize).map(|(_, id)| id).collect()
            }
        };
        let rows = self.tab_rows(nav, &t.columns, &ids, lang).await?;
        Ok(TabPage {
            key: t.label.clone(),
            label: self.i18n.label(&a.name, lang, &t.label),
            columns: t.columns.iter().map(|c| self.i18n.label(&a.name, lang, &c.label)).collect(),
            total: total as usize,
            rows,
        })
    }

    /// Rows of a tab for the given objects, in their order; a few objects are read at a time.
    /// Objects the caller can no longer read are left out.
    async fn tab_rows(&self, nav: &StoreNav<'_>, columns: &[i3cm_core::catalog::Labeled], ids: &[Uuid], lang: &str) -> Result<Vec<TabRow>> {
        use futures_util::stream::{self, StreamExt, TryStreamExt};
        let exprs = columns.iter().map(|c| expr(&c.path)).collect::<Result<Vec<_>>>()?;
        let exprs = &exprs;
        let rows: Vec<Option<TabRow>> = stream::iter(ids.iter().copied())
            .map(|row| async move {
                let Some(o) = self.plain_object_out(nav, row, lang).await? else { return Ok::<_, BaseError>(None) };
                let mut cells = vec![];
                for e in exprs {
                    let vals = eval(nav, e, &[Item::Obj(row)]).await?;
                    cells.push(Value::Array(vals.iter().map(|i| i.to_json()).collect()));
                }
                Ok(Some(TabRow { node: o.node, display_name: o.display_name, type_name: o.type_name, cells }))
            })
            .buffered(TAB_READ_PARALLEL)
            .try_collect()
            .await?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// Content of a file of an object node: (bytes, media type).
    /// The files of an object node with what stands behind them (content or text).
    pub async fn files_of_node(&self, ctx: &Ctx, aspect: &str, node: &str) -> Result<Vec<(String, Item)>> {
        let nav = StoreNav::new(self, ctx);
        let id = match parse_node(node)? {
            NodeRef::Object(id) => id,
            // a pinned object is a leaf: no files
            NodeRef::Pinned(..) => return Ok(vec![]),
            _ => return Err(BaseError::invalid("aspect.bad_node", "files belong to object nodes")),
        };
        if is_builtin(aspect) {
            let v = nav.view(id).await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
            return Ok(Self::plain_files(&v));
        }
        let a = self.aspect_def(aspect)?;
        let (v, _, n) = self.node_def(&nav, a, id).await?;
        let Some(n) = n else { return Ok(vec![]) };
        let attrs = StoreNav::attrs(&v);
        self.files_of(&nav, id, n, &attrs).await
    }

    /// Content of a file of an object node: (bytes, media type).
    pub async fn aspect_file(&self, ctx: &Ctx, aspect: &str, node: &str, name: &str) -> Result<(Vec<u8>, String)> {
        match self.aspect_file_source(ctx, aspect, node, name).await? {
            FileSource::Text(b, m) => Ok((b, m)),
            FileSource::Content(info) => {
                let media = info.media_type.clone();
                let data = match info.body {
                    crate::uploads::ContentBody::Bytes(b) => b,
                    crate::uploads::ContentBody::File { path, .. } => {
                        tokio::fs::read(&path).await.map_err(|e| BaseError::internal(format!("file store: read: {e}")))?
                    }
                };
                Ok((data, media))
            }
        }
    }

    /// A file of an object node for streaming: the content with its location, or a text.
    pub async fn aspect_file_source(&self, ctx: &Ctx, aspect: &str, node: &str, name: &str) -> Result<FileSource> {
        match self.file_item(ctx, aspect, node, name).await? {
            Item::Content(x) => Ok(FileSource::Content(self.content_info(ctx, x).await?)),
            Item::Text(x, tt) => {
                let (content, media) = self.get_text(ctx, x, &tt).await?;
                Ok(FileSource::Text(content.into_bytes(), format!("{media}; charset=utf-8")))
            }
            _ => Err(BaseError::not_found("aspect.no_file", "no such file")),
        }
    }

    // ---- built-in views (`_id`, `_type`): derived from the catalog, no definition needed ----

    fn group_out(node: String, name: String, count: Option<i64>) -> NodeOut {
        NodeOut {
            node,
            file: false,
            display_name: name,
            display_description: String::new(),
            count,
            type_name: None,
            id: None,
            ..Default::default()
        }
    }

    /// Object node with the global display texts.
    async fn plain_object_out(&self, nav: &StoreNav<'_>, id: Uuid, lang: &str) -> Result<Option<NodeOut>> {
        let Some(v) = nav.view(id).await? else { return Ok(None) };
        let t = self.main_type(&v.types).map(|x| x.type_name.clone()).unwrap_or_default();
        let mut attrs = StoreNav::attrs(&v);
        for anc in self.model.ancestors(&t) {
            for x in &anc.attributes {
                attrs.entry(x.name.clone()).or_insert_with(|| Value::String(String::new()));
            }
        }
        let (n, d) = self.i18n.names_in(None, lang, &t, &attrs);
        Ok(Some(NodeOut {
            node: format!("o:{id}"),
            file: false,
            display_name: n,
            display_description: d,
            count: None,
            type_name: Some(t),
            id: Some(id),
            ..Default::default()
        }))
    }

    /// Files of an object in the built-in views: its content and its texts.
    fn plain_files(v: &ObjectView) -> Vec<(String, Item)> {
        let mut out = vec![];
        if let Some(c) = &v.content {
            let name = c.get("filename").and_then(|x| x.as_str()).filter(|x| !x.is_empty()).unwrap_or("content").replace('/', "_");
            out.push((name, Item::Content(v.id)));
        }
        for t in &v.texts {
            let local = t.split_once(':').map(|x| x.1).unwrap_or(t);
            out.push((local.replace('/', "_"), Item::Text(v.id, t.clone())));
        }
        out
    }

    /// Named ends of the object that currently hold at least one readable object.
    async fn filled_ends(&self, ctx: &Ctx, v: &ObjectView) -> Result<Vec<String>> {
        let set: BTreeSet<String> = v.types.iter().map(|t| t.type_name.clone()).collect();
        let mut names: Vec<String> = self
            .model
            .ends_for(&set)
            .into_iter()
            .map(|(r, side)| match side {
                i3cm_core::catalog::Side::Holder => r.holder.end.clone(),
                i3cm_core::catalog::Side::Target => r.target.end.clone(),
            })
            .filter(|n| !n.is_empty())
            .collect();
        names.sort();
        names.dedup();
        let mut out = vec![];
        for n in names {
            if !self.ends(ctx, v.id, &n, 1, 0, "en").await?.is_empty() {
                out.push(n);
            }
        }
        Ok(out)
    }

    async fn count_of_type(&self, ctx: &Ctx, t: &str) -> Result<i64> {
        let def = self.model.require_type(t)?;
        let access = self.access(ctx, i3cm_core::Art::Read, t)?;
        if access.is_empty() {
            return Ok(0);
        }
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let rights = self.rights_clause(&access, ctx, &mut params)?;
        let sql = format!(
            "SELECT count(*) FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {rights}",
            type_table(def)
        );
        let c = self.client().await?;
        Ok(c.query_one(&sql, &refs(&params)).await.map_err(db)?.get(0))
    }

    async fn builtin_children(&self, ctx: &Ctx, nav: &StoreNav<'_>, aspect: &str, node: &str, lang: &str, page: Page) -> Result<Level> {
        let limit = page.limit.unwrap_or(MAX_LIST).clamp(1, MAX_LIST);
        // lists of objects page by key: `after` is the last node of the previous page (an object
        // left out there still marks the place), `offset` only without it
        let offset = if page.after.is_some() { 0 } else { page.offset.max(0) };
        Ok(match (aspect, parse_node(node)?) {
            (VIEW_ID, NodeRef::Root) => (vec![], Some(Read::default())),
            (VIEW_TYPE, NodeRef::Root) => {
                let mut out = vec![];
                for t in &self.model.catalog.types {
                    let n = self.count_of_type(ctx, &t.name).await?;
                    if n > 0 {
                        out.push(Self::group_out(format!("g:{}", esc(&t.name)), t.name.clone(), Some(n)));
                    }
                }
                (out, None)
            }
            (VIEW_TYPE, NodeRef::Group(keys)) if keys.len() == 1 => {
                // ordered by object id; an `after` of another kind starts at the beginning
                let q =
                    crate::read::ListQuery { limit: Some(limit), offset: Some(offset), after: after_object(&page)?, ..Default::default() };
                let list = self.list(ctx, &keys[0], &q, lang).await?;
                let read = Read { n: list.len(), last: list.last().map(|s| format!("o:{}", s.id)) };
                let mut out = vec![];
                for s in list {
                    out.extend(self.plain_object_out(nav, s.id, lang).await?);
                }
                (out, Some(read))
            }
            (_, NodeRef::Object(id)) => {
                let v = nav.view(id).await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
                let mut out: Vec<NodeOut> = Self::plain_files(&v)
                    .into_iter()
                    .map(|(name, it)| NodeOut {
                        node: format!("o:{id}"),
                        file: true,
                        display_name: name,
                        display_description: String::new(),
                        count: None,
                        type_name: None,
                        id: Some(id),
                        src: Some(it),
                        ..Default::default()
                    })
                    .collect();
                for e in self.filled_ends(ctx, &v).await? {
                    out.push(NodeOut {
                        node: format!("f:{id}:{e}"),
                        file: false,
                        display_name: e,
                        display_description: String::new(),
                        count: None,
                        type_name: None,
                        id: None,
                        ..Default::default()
                    });
                }
                (out, None)
            }
            (_, NodeRef::Folder(id, end)) => {
                // by key: after the link to the object of `after`; without it by offset
                let (list, read) = self.ends_after(ctx, id, &end, limit, offset, after_link(&page)?, lang).await?;
                // the cursor is the position of the last link read, never the object there (the
                // caller may not read it)
                let read_n = read.len();
                let last = read.last().map(|(_, p)| link_cursor(*p));
                let at: HashMap<Uuid, LinkPos> = read.into_iter().collect();
                let mut out = vec![];
                for s in list {
                    let cursor = s.link.and_then(|l| at.get(&l)).map(|p| link_cursor(*p));
                    let before = out.len();
                    // at a datum end of a frozen object: in its state then
                    match s.at {
                        Some(fv) => {
                            out.extend(self.pinned_out_on(&StoreNav::new(self, ctx), ctx, None, id, fv, s.id, lang).await?.flatten())
                        }
                        None => out.extend(self.plain_object_out(nav, s.id, lang).await?),
                    }
                    for n in &mut out[before..] {
                        n.cursor = cursor.clone();
                    }
                }
                (out, Some(Read { n: read_n, last }))
            }
            (_, NodeRef::Pinned(..)) => (vec![], None),
            _ => return Err(BaseError::invalid("aspect.bad_node", "unknown node id").with("node", node)),
        })
    }

    async fn builtin_node(&self, ctx: &Ctx, aspect: &str, node: &str, lang: &str) -> Result<NodeDetail> {
        let nav = StoreNav::new(self, ctx);
        let empty = |n: NodeOut| NodeDetail { node: n, attributes: vec![], tabs: vec![], files: vec![], functions: vec![] };
        match (aspect, parse_node(node)?) {
            (VIEW_TYPE, NodeRef::Group(keys)) if keys.len() == 1 => {
                let (n, _) = self.i18n.names(lang, &keys[0], &Map::new());
                let mut g = Self::group_out(node.to_string(), keys[0].clone(), Some(self.count_of_type(ctx, &keys[0]).await?));
                g.display_description = n;
                Ok(empty(g))
            }
            (_, r @ (NodeRef::Object(_) | NodeRef::Pinned(..))) => {
                let (id, out) = match r {
                    NodeRef::Pinned(f, x) => (x, self.enter_pinned(&nav, ctx, None, f, x, lang).await?),
                    NodeRef::Object(id) => (
                        id,
                        self.plain_object_out(&nav, id, lang)
                            .await?
                            .ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?,
                    ),
                    _ => unreachable!("matched above"),
                };
                let pinned = out.pinned;
                let v = nav.view(id).await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
                let mut attributes = vec![
                    LabeledValues { key: "_id".into(), label: "_id".into(), values: vec![Value::String(id.to_string())], display: vec![] },
                    LabeledValues {
                        key: "_room".into(),
                        label: "_room".into(),
                        values: v.room.iter().map(|r| Value::String(r.to_string())).collect(),
                        display: vec![],
                    },
                    LabeledValues {
                        key: "_type".into(),
                        label: "_type".into(),
                        values: v.types.iter().map(|t| Value::String(t.type_name.clone())).collect(),
                        display: vec![],
                    },
                ];
                for name in ["_createdBy", "_createdAt", "_changedBy", "_changedAt"] {
                    let values = nav.member(&Item::Obj(id), name).await?.iter().map(|i| i.to_json()).collect();
                    attributes.push(LabeledValues { key: name.into(), label: name.into(), values, display: vec![] });
                }
                for p in &v.parts {
                    for (k, x) in &p.attributes {
                        let values = match x {
                            Value::Null => vec![],
                            Value::Array(a) => a.clone(),
                            o => vec![o.clone()],
                        };
                        attributes.push(LabeledValues { key: k.clone(), label: k.clone(), values, display: vec![] });
                    }
                }
                let files = if pinned { vec![] } else { Self::plain_files(&v).into_iter().map(|(n, _)| n).collect() };
                Ok(NodeDetail { node: out, attributes, tabs: vec![], files, functions: vec![] })
            }
            _ => Err(BaseError::invalid("aspect.bad_node", "details exist for objects and types")),
        }
    }

    // ---- index (object file), entry metadata, batch reading ----

    fn group_index(display: &str) -> String {
        format!("# {display}\n")
    }

    async fn text_size(&self, ctx: &Ctx, id: Uuid, tt: &str) -> Result<u64> {
        let c = self.client().await?;
        let r = c
            .query_opt(
                "SELECT octet_length(content) FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3 AND valid_to IS NULL",
                &[&ctx.tenant, &id, &tt],
            )
            .await
            .map_err(db)?;
        Ok(r.map(|r| r.get::<_, i32>(0) as u64).unwrap_or(0))
    }

    /// Set size, change time and inode of entries (`name` must be set: it is the directory name
    /// that relative links in an index start from).
    async fn decorate(&self, ctx: &Ctx, nav: &StoreNav<'_>, aspect: &str, lang: &str, out: &mut [NodeOut]) -> Result<()> {
        for n in out.iter_mut() {
            // a pinned entry shows a state of the past: its last change now is left out (the
            // object may be deleted since)
            if let Some(id) = n.id.filter(|_| !n.pinned) {
                n.changed_at = nav.changed(id).await?.map(|c| c.0);
            }
            if n.file {
                match &n.src {
                    Some(Item::Content(id)) => {
                        let v = nav.view(*id).await?;
                        n.size = v.and_then(|v| v.content.as_ref().and_then(|c| c["size"].as_u64()));
                        n.ino = Some(ino(&["c", &id.to_string()]));
                    }
                    Some(Item::Text(id, tt)) => {
                        n.size = Some(self.text_size(ctx, *id, tt).await?);
                        n.ino = Some(ino(&["t", &id.to_string(), tt]));
                    }
                    _ => {}
                }
            } else {
                // the index as read under the entry's name in paths (collisions resolved), if known
                let name = n.path_name.clone().unwrap_or_else(|| n.name.clone());
                n.size = Some(self.index_for(ctx, nav, aspect, n, &name, lang).await?.len() as u64);
                n.ino = Some(match (n.id, n.node.starts_with("o:")) {
                    (Some(id), true) => ino(&["i", aspect, &id.to_string()]),
                    _ => ino(&["i", aspect, &n.node]),
                });
            }
        }
        Ok(())
    }

    /// Directory names of the node entries below `node`, as FUSE and the tools show them (complete
    /// listing, collisions resolved by [`project`]); key: node id (files: see [`entry_key`]).
    async fn dir_names_below(
        &self,
        ctx: &Ctx,
        nav: &StoreNav<'_>,
        aspect: &str,
        node: &str,
        lang: &str,
    ) -> Result<HashMap<String, String>> {
        Ok(self.path_names_below(ctx, nav, aspect, node, lang, usize::MAX).await?.unwrap_or_default())
    }

    /// Names in paths of the entries below `node` from its complete listing (see
    /// [`Self::path_names_of`]); `None` when it has more than `max` entries.
    async fn path_names_below(
        &self,
        ctx: &Ctx,
        nav: &StoreNav<'_>,
        aspect: &str,
        node: &str,
        lang: &str,
        max: usize,
    ) -> Result<Option<HashMap<String, String>>> {
        // a level of objects: ids and names set-based, no object read one by one
        if let Some(listing) = self.object_level_names(ctx, aspect, node, lang, max).await? {
            let Some(mut all) = listing else { return Ok(None) };
            Self::set_names(&mut all);
            return Ok(Some(Self::path_names_of(&all)));
        }
        let mut all: Vec<NodeOut> = vec![];
        let mut after: Option<String> = None;
        loop {
            let page = Page { offset: 0, limit: Some(MAX_LIST), after: after.clone() };
            let (mut out, read) = self.level(ctx, nav, aspect, node, lang, page).await?;
            all.append(&mut out);
            if all.len() > max {
                return Ok(None);
            }
            // on while a page read as many entries as asked (some may have been left out)
            match read {
                Some(r) if r.n >= MAX_LIST as usize && r.last.is_some() && r.last != after => after = r.last,
                _ => break,
            }
        }
        Self::set_names(&mut all);
        Ok(Some(Self::path_names_of(&all)))
    }

    /// The complete listing of a level of a module aspect that lists objects (the root or a
    /// group at full depth), with the names only: the ids in one query (rights and view filter
    /// as in [`Self::group_level`]), the names by [`Self::object_names`]. `None` for any other
    /// level, `Some(None)` when it has more than `max` entries (nothing else is read then). The
    /// reads are not one snapshot: an object deleted in between is left out, as in a paged read.
    async fn object_level_names(
        &self,
        ctx: &Ctx,
        aspect: &str,
        node: &str,
        lang: &str,
        max: usize,
    ) -> Result<Option<Option<Vec<NodeOut>>>> {
        if is_builtin(aspect) {
            return Ok(None);
        }
        let a = self.aspect_def(aspect)?;
        let prefix = match parse_node(node)? {
            NodeRef::Root => vec![],
            NodeRef::Group(keys) => keys,
            _ => return Ok(None),
        };
        let cols = self.group_cols(a)?;
        if prefix.len() != cols.len() {
            return Ok(None);
        }
        let access = self.access(ctx, i3cm_core::Art::Read, &a.entry.type_name)?;
        if access.is_empty() {
            return Ok(Some(Some(vec![])));
        }
        let def = self.model.require_type(&a.entry.type_name)?;
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let conds = self.group_conds(ctx, a, &cols, &prefix, &mut params)?;
        let from = Self::entry_from(def);
        // one more than `max` tells that the listing is longer
        let cap = (max != usize::MAX).then(|| max as i64 + 1);
        let union = self.object_branches(ctx, &access, &from, &conds, None, cap, &mut params)?;
        let sql = format!("SELECT object_id FROM ({union}) u ORDER BY object_id{}", cap.map(|l| format!(" LIMIT {l}")).unwrap_or_default());
        let c = self.client().await?;
        crate::read::trip();
        let ids: Vec<Uuid> = c.query(&sql, &refs(&params)).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        if ids.len() > max {
            return Ok(Some(None));
        }
        let mut all = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(NAMES_CHUNK) {
            all.extend(self.object_names(&**c, ctx, a, chunk, lang).await?);
        }
        Ok(Some(Some(all)))
    }

    /// The entries of objects of aspect `a` with display and fallback names exactly as
    /// [`Self::object_out`] gives them (from the parts the caller may read), in the order of
    /// `ids`, without size, time or inode: one query for the carried types, one per part type and
    /// one for upload file names, whatever the number of objects. Objects the caller cannot read
    /// are left out.
    async fn object_names<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        a: &AspectDef,
        ids: &[Uuid],
        lang: &str,
    ) -> Result<Vec<NodeOut>> {
        use std::collections::BTreeMap;
        if ids.is_empty() {
            return Ok(vec![]);
        }
        // the carried types (types of inactive modules do not exist for the tenant)
        crate::read::trip();
        let rows = c
            .query("SELECT object_id, type_name, implied FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NULL", &[&ctx.tenant, &ids])
            .await
            .map_err(db)?;
        let mut carried: HashMap<Uuid, BTreeMap<String, bool>> = HashMap::new();
        for r in &rows {
            let t: String = r.get(1);
            if ctx.inactive.contains(i3cm_core::Model::module_of(&t)) {
                continue;
            }
            carried.entry(r.get(0)).or_default().insert(t, r.get(2));
        }
        // the readable parts: one query per part type for all objects
        let mut tables_of: HashMap<Uuid, BTreeSet<String>> = HashMap::new();
        let mut by_part: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for (id, set) in &carried {
            let tables = self.model.table_types(&set.keys().cloned().collect());
            for t in &tables {
                by_part.entry(t.clone()).or_default().push(*id);
            }
            tables_of.insert(*id, tables);
        }
        let me = ctx.me();
        let mut readable: HashMap<Uuid, HashMap<String, Map<String, Value>>> = HashMap::new();
        for (t, part_ids) in &by_part {
            let mut got = self.rows_json_readable(c, ctx, part_ids, t).await?;
            // the caller may always read the login parts of its own object
            if part_ids.contains(&me) && self.model.is_a(t, "base:Carrier") && !got.contains_key(&me) {
                got.extend(self.rows_json(c, ctx.tenant, &[me], t).await?);
            }
            for (id, attrs) in got {
                readable.entry(id).or_default().insert(t.clone(), attrs);
            }
        }
        // the stored upload file name, for objects whose content part is readable
        let with_content: Vec<Uuid> = ids
            .iter()
            .filter(|id| {
                let (Some(tables), Some(parts)) = (tables_of.get(id), readable.get(id)) else { return false };
                tables.iter().any(|t| self.model.type_def(t).is_some_and(|d| d.content.is_some()) && parts.contains_key(t))
            })
            .copied()
            .collect();
        let mut files: HashMap<Uuid, Value> = HashMap::new();
        if !with_content.is_empty() {
            crate::read::trip();
            for r in c
                .query(
                    "SELECT object_id, to_jsonb(filename) FROM content WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL",
                    &[&ctx.tenant, &with_content],
                )
                .await
                .map_err(db)?
            {
                let f: Option<Value> = r.get(1);
                if let Some(f) = f.filter(|f| !f.is_null()) {
                    files.insert(r.get(0), f);
                }
            }
        }
        let mut out = vec![];
        for id in ids {
            let (Some(set), Some(tables), Some(parts)) = (carried.get(id), tables_of.get(id), readable.get(id)) else { continue };
            // the types the object shows as, by the rule of its view
            let types: Vec<(&str, bool)> =
                set.iter().filter(|(t, _)| self.shows_as(t, |p| parts.contains_key(p))).map(|(t, i)| (t.as_str(), *i)).collect();
            out.push(self.object_entry(a, *id, &types, tables.iter().filter_map(|p| parts.get(p)), files.get(id), lang));
        }
        Ok(out)
    }

    /// The name in paths of a node in the directory of its parent node (`None` for the top of the
    /// view, or when the parent has more than [`MAX_PATH_NAMED`] entries).
    async fn path_name_in_parent(&self, ctx: &Ctx, nav: &StoreNav<'_>, aspect: &str, n: &NodeOut, lang: &str) -> Result<Option<String>> {
        if n.node.is_empty() {
            return Ok(None);
        }
        let chain = self.aspect_path(ctx, aspect, &n.node, lang).await?;
        // the chain ends with the node itself; its parent is the entry before it, else the top
        let parent = match chain.len() {
            0 => return Ok(None),
            1 => String::new(),
            l => chain[l - 2].node.clone(),
        };
        Ok(self.path_names_below(ctx, nav, aspect, &parent, lang, MAX_PATH_NAMED).await?.and_then(|m| m.get(&entry_key(n)).cloned()))
    }

    /// The front matter of an object's index (reserved fields and readable attributes), its
    /// display name and description.
    fn front_matter(v: &ObjectView, n: &NodeOut, dir: &str) -> String {
        let j = |x: &Value| serde_json::to_string(x).unwrap_or_default();
        let mut s = String::from("---\n");
        s.push_str(&format!("_id: {}\n", j(&Value::String(v.id.to_string()))));
        s.push_str(&format!("_type: {}\n", j(&Value::Array(v.types.iter().map(|t| Value::String(t.type_name.clone())).collect()))));
        if let Some(r) = v.room {
            s.push_str(&format!("_room: {}\n", j(&Value::String(r.to_string()))));
        }
        s.push_str(&format!("_version: {}\n", v.version));
        // the directory name the links below start from (the name in paths in the listing)
        s.push_str(&format!("_pathName: {}\n", j(&Value::String(dir.to_string()))));
        for (k, x) in StoreNav::attrs(v) {
            if !x.is_null() {
                s.push_str(&format!("{k}: {}\n", j(&x)));
            }
        }
        s.push_str(&format!("---\n# {}\n", n.display_name));
        if !n.display_description.is_empty() {
            s.push_str(&format!("\n{}\n", n.display_description));
        }
        s
    }

    /// The index of a node as Markdown. Objects: front matter with the reserved fields and the
    /// readable attributes, then the display name and references as `[[links]]` (relative below
    /// `dir`, otherwise `/_id/<id>`). Groups and folders: their name.
    async fn index_for(&self, ctx: &Ctx, nav: &StoreNav<'_>, aspect: &str, n: &NodeOut, dir: &str, lang: &str) -> Result<String> {
        let id = match parse_node(&n.node)? {
            NodeRef::Object(id) => id,
            NodeRef::Root => return Ok(Self::group_index(&self.aspect_display(aspect, lang))),
            NodeRef::Pinned(f, x) => {
                let pn = StoreNav::new(self, ctx);
                let a = if is_builtin(aspect) { None } else { Some(self.aspect_def(aspect)?) };
                self.enter_pinned(&pn, ctx, a, f, x, lang).await?;
                let v = pn.view(x).await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
                return Ok(Self::front_matter(&v, n, dir));
            }
            _ => return Ok(Self::group_index(&n.display_name)),
        };
        let v = nav.view(id).await?.ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
        let mut s = Self::front_matter(&v, n, dir);
        let link = |target: String, label: &str| format!("- [[{target}|{}]]\n", label.replace('|', "-"));
        let ends = self.filled_ends(ctx, &v).await?;
        // links name exactly the entry a listing shows (unique names by fallback rule and key)
        let here = self.dir_names_below(ctx, nav, aspect, &n.node, lang).await?;
        let name_in = |m: &HashMap<String, String>, node: &str, display: &str| m.get(node).cloned().unwrap_or_else(|| fs_name(display));
        if is_builtin(aspect) {
            for e in ends {
                s.push_str(&format!("\n## {e}\n\n"));
                let folder = format!("f:{id}:{e}");
                let below = self.dir_names_below(ctx, nav, aspect, &folder, lang).await?;
                let fname = name_in(&here, &folder, &e);
                for x in self.ends(ctx, id, &e, MAX_LIST, 0, lang).await? {
                    if let Some(c) = self.plain_object_out(nav, x.id, lang).await? {
                        s.push_str(&link(format!("{dir}/{fname}/{}", name_in(&below, &c.node, &c.display_name)), &c.display_name));
                    }
                }
            }
            return Ok(s);
        }
        let a = self.aspect_def(aspect)?;
        let (_, _, def) = self.node_def(nav, a, id).await?;
        let mut covered = BTreeSet::new();
        if let Some(def) = def {
            for sn in &def.sub_nodes {
                covered.insert(sn.path.clone());
                let ids = self.objects_of(nav, id, &sn.path).await?;
                if ids.is_empty() {
                    continue;
                }
                let label = if sn.folder { self.i18n.label(&a.name, lang, &sn.label) } else { sn.label.clone() };
                s.push_str(&format!("\n## {label}\n\n"));
                let folder = format!("f:{id}:{}", sn.label);
                let below = if sn.folder { self.dir_names_below(ctx, nav, aspect, &folder, lang).await? } else { HashMap::new() };
                for x in ids {
                    if let Some(c) = self.object_out(nav, a, x, lang).await? {
                        let target = if sn.folder {
                            format!("{dir}/{}/{}", name_in(&here, &folder, &sn.label), name_in(&below, &c.node, &c.display_name))
                        } else {
                            format!("{dir}/{}", name_in(&here, &c.node, &c.display_name))
                        };
                        s.push_str(&link(target, &c.display_name));
                    }
                }
            }
        }
        for e in ends.into_iter().filter(|e| !covered.contains(e)) {
            s.push_str(&format!("\n## {e}\n\n"));
            for x in self.ends(ctx, id, &e, MAX_LIST, 0, lang).await? {
                if let Some(c) = self.plain_object_out(nav, x.id, lang).await? {
                    s.push_str(&link(format!("/_id/{}", x.id), &c.display_name));
                }
            }
        }
        Ok(s)
    }

    /// The node itself (not its children), undecorated.
    async fn node_out_for(&self, nav: &StoreNav<'_>, aspect: &str, node: &str, lang: &str) -> Result<NodeOut> {
        let nf = || BaseError::not_found("object.not_found", "object not found");
        let builtin = is_builtin(aspect);
        let a = if builtin { None } else { Some(self.aspect_def(aspect)?) };
        Ok(match parse_node(node)? {
            NodeRef::Root => Self::group_out(String::new(), self.aspect_display(aspect, lang), None),
            NodeRef::Object(id) => match a {
                Some(a) => self.object_out(nav, a, id, lang).await?.ok_or_else(nf)?,
                None => self.plain_object_out(nav, id, lang).await?.ok_or_else(nf)?,
            },
            NodeRef::Group(keys) => Self::group_out(node.to_string(), keys.last().cloned().unwrap_or_default(), None),
            NodeRef::Pinned(f, x) => self.enter_pinned(nav, nav.ctx, a, f, x, lang).await?,
            NodeRef::Folder(id, label) => {
                nav.view(id).await?.ok_or_else(nf)?;
                let d = match a {
                    Some(a) => self.i18n.label(&a.name, lang, &label),
                    None => label,
                };
                Self::group_out(node.to_string(), d, None)
            }
        })
    }

    /// One entry with metadata as in a listing; `name` overrides the directory name. `pathName`
    /// is the name of the entry in the listing of its parent.
    pub async fn aspect_entry(&self, ctx: &Ctx, aspect: &str, node: &str, name: Option<&str>, lang: &str) -> Result<NodeOut> {
        self.group_exists(ctx, aspect, node).await?;
        let nav = StoreNav::new(self, ctx);
        let mut n = self.node_out_for(&nav, aspect, node, lang).await?;
        n.name = name.map(String::from).or_else(|| fixed_name(&n.node)).unwrap_or_else(|| fs_name(&n.display_name));
        let path_name = self.path_name_in_parent(ctx, &nav, aspect, &n, lang).await?;
        // the size is that of the index read under the name asked for, else under `pathName`
        if name.is_none() {
            n.path_name = path_name.clone();
        }
        self.decorate(ctx, &nav, aspect, lang, std::slice::from_mut(&mut n)).await?;
        n.path_name = path_name;
        Ok(n)
    }

    /// The index of a node (FUSE: `<name>.md` beside the directory `<name>/`). Without `name`
    /// the links start from the node's name in the listing of its parent (`pathName`), which the
    /// front matter names as `_pathName` as well.
    pub async fn aspect_index(&self, ctx: &Ctx, aspect: &str, node: &str, name: Option<&str>, lang: &str) -> Result<String> {
        self.group_exists(ctx, aspect, node).await?;
        let nav = StoreNav::new(self, ctx);
        let n = self.node_out_for(&nav, aspect, node, lang).await?;
        let dir = match name {
            Some(x) => x.to_string(),
            None => match self.path_name_in_parent(ctx, &nav, aspect, &n, lang).await? {
                Some(p) => p,
                None => fixed_name(&n.node).unwrap_or_else(|| fs_name(&n.display_name)),
            },
        };
        self.index_for(ctx, &nav, aspect, &n, &dir, lang).await
    }

    /// Keys (`t:<object>:<text type>`) of current texts containing `literal`: the prefilter of
    /// `grep` (a trigram index makes it fast; without one it scans). Rights are not checked:
    /// the result only decides what is skipped.
    pub async fn text_candidates(&self, ctx: &Ctx, literal: &str, icase: bool) -> Result<std::collections::HashSet<String>> {
        let esc = literal.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        let op = if icase { "ILIKE" } else { "LIKE" };
        let c = self.client().await?;
        let rows = c
            .query(
                &format!("SELECT object_id, text_type FROM text_part WHERE tenant_id=$1 AND valid_to IS NULL AND content {op} $2"),
                &[&ctx.tenant, &format!("%{esc}%")],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| format!("t:{}:{}", r.get::<_, Uuid>(0), r.get::<_, String>(1))).collect())
    }
}

/// Key of an entry in a listing: a node by its id, a file by its node and name (the files of
/// one node share the node id).
fn entry_key(n: &NodeOut) -> String {
    if n.file { format!("{}\0{}", n.node, n.display_name) } else { n.node.clone() }
}

/// Folders have a fixed technical name in paths (the label key of their definition); the
/// translated label is only their display name, so links stay valid in every language.
fn fixed_name(node: &str) -> Option<String> {
    node.strip_prefix("f:").and_then(|r| r.split_once(':')).map(|(_, label)| fs_name(label))
}

#[cfg(test)]
mod sort_tests {
    use super::*;
    use serde_json::json;

    fn order(cells: &[Value], desc: bool) -> Vec<String> {
        order_as(cells, desc, true)
    }

    fn order_as(cells: &[Value], desc: bool, numeric: bool) -> Vec<String> {
        let mut k: Vec<(Option<SortKey>, String)> = cells.iter().map(|c| (sort_key(c, numeric), cell_text(c))).collect();
        k.sort_by(|a, b| cmp_keys(&a.0, &b.0, desc));
        k.into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn numbers_by_value_text_without_case_empty_last() {
        let cells = [json!([9]), json!([]), json!([10]), json!(["2.5"]), json!([null])];
        assert_eq!(order(&cells, false), vec!["2.5", "9", "10", "", ""]);
        assert_eq!(order(&cells, true), vec!["10", "9", "2.5", "", ""]);
        let text = [json!(["b"]), json!(["A"]), json!([""]), json!(["2026-11-24T08:00:00+00:00"])];
        assert_eq!(order(&text, false), vec!["2026-11-24T08:00:00+00:00", "A", "b", ""]);
        let money = [json!([{"amount": "12.50", "currency": "EUR"}]), json!([{"amount": "3", "currency": "EUR"}])];
        assert_eq!(order(&money, false), vec!["3 EUR", "12.50 EUR"]);
    }

    #[test]
    fn number_like_text_sorts_as_text_unless_the_column_is_numeric() {
        let cells = [json!(["9"]), json!(["10"]), json!(["2.5"]), json!([])];
        // a text attribute: "10" < "2.5" < "9", like lower() in SQL
        assert_eq!(order_as(&cells, false, false), vec!["10", "2.5", "9", ""]);
        // a decimal attribute arrives as text and sorts by value
        assert_eq!(order_as(&cells, false, true), vec!["2.5", "9", "10", ""]);
        // JSON numbers (integers, counts) sort by value in either case
        let nums = [json!([9]), json!([10]), json!([2])];
        assert_eq!(order_as(&nums, false, false), vec!["2", "9", "10"]);
    }
}

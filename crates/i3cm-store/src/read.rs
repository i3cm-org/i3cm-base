//! Reading: objects (current or at a version), versions, reference ends, lists per type with
//! an attribute filter, date grouping, groups and members, rooms, content and texts.

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::{GROUP_MEMBERSHIP, Op, Order};
use crate::schema::{col, ref_table, type_table};
use crate::sql::{Param, param, refs};
use i3cm_core::catalog::{Art, Side, ValueType};
use i3cm_core::values::{Col, to_val};
use i3cm_core::{BaseError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Condition: the entry object `x` has a current, not deleted state. A lookup per row
/// (`OFFSET 0`) rather than a join, for the paged queries of module code: with a join Postgres
/// may walk the states in id order and read the type table as a whole beside them, so a limit
/// no longer stops the walk over the type. This is the restriction that the guards of other
/// type parts (`Store::readable_part`) rely on.
const CURRENT_STATE: &str = "EXISTS (SELECT 1 FROM object_state s WHERE s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL OFFSET 0)";

/// Validity condition for a row at a version (or the current row).
fn at_cond(alias: &str, at: Option<i64>, p: usize) -> String {
    match at {
        None => format!("{alias}valid_to IS NULL"),
        Some(_) => format!("{alias}valid_from <= ${p} AND ({alias}valid_to IS NULL OR {alias}valid_to > ${p})"),
    }
}

tokio::task_local! {
    static TRIPS: std::cell::Cell<u64>;
}

/// The position of a link in the order of its end: its rank (ordered ends) and its sequence
/// number (unique, in the order the links were made).
pub(crate) type LinkPos = (Option<i32>, i64);

/// Count one database round trip of a read (only inside [`count_trips`]).
pub(crate) fn trip() {
    let _ = TRIPS.try_with(|c| c.set(c.get() + 1));
}

/// Run `f` and count the database round trips the read paths make for it (tests: lists must not
/// ask once per object).
pub async fn count_trips<F: std::future::Future>(f: F) -> (F::Output, u64) {
    TRIPS
        .scope(std::cell::Cell::new(0), async {
            let out = f.await;
            (out, TRIPS.with(|c| c.get()))
        })
        .await
}

/// The object row of a view: creator, creation time, current version and the version it was
/// frozen in (freezing is never undone).
#[derive(Debug, Clone)]
pub(crate) struct Head {
    pub created_by: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub version: i64,
    pub frozen: Option<i64>,
}

/// An object and one of its type parts.
type AttrKey = (Uuid, String);

/// Current rows of objects as one stretch of reads found them (see [`RawCache`]); an entry
/// `None` (or empty) records that there is none.
#[derive(Default)]
struct RawRows {
    tenant: Uuid,
    heads: std::collections::HashMap<Uuid, Option<Head>>,
    states: std::collections::HashMap<Uuid, Option<State>>,
    types: std::collections::HashMap<Uuid, BTreeMap<String, bool>>,
    attrs: std::collections::HashMap<AttrKey, Option<Map<String, Value>>>,
    texts: std::collections::HashMap<Uuid, Vec<String>>,
    contents: std::collections::HashMap<Uuid, Option<Value>>,
    hidden: std::collections::HashMap<Uuid, Option<crate::rights::Hidden>>,
}

/// The most objects whose rows a [`RawCache`] keeps; past it, it starts anew.
const RAW_MAX: usize = 10_000;

impl RawRows {
    /// How many objects (or type parts of objects) it keeps rows of, in its largest map.
    fn objects(&self) -> usize {
        [self.heads.len(), self.states.len(), self.types.len(), self.attrs.len(), self.texts.len(), self.contents.len(), self.hidden.len()]
            .into_iter()
            .max()
            .unwrap_or(0)
    }
}

/// The raw current rows of objects (object row, placements, types, attributes, texts, content,
/// hidden state) that the reads of module code took inside one open order, kept while nothing
/// can have changed them: the module runtime keeps one per frame of module code, reads with it
/// only in `get`, `ends` and `query` ([`with_raw_cache`]) and clears it at every other host call
/// (each may write) and with every new frame (the kernel may have written in between). Only raw
/// rows are kept: the rights of the reading handle are checked on them at every read, as without
/// the cache. Reads at a version are never kept.
#[derive(Default)]
pub struct RawCache(std::sync::Mutex<RawRows>);

impl RawCache {
    /// Forget every row (something may have been written).
    pub fn clear(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = RawRows::default();
    }
}

tokio::task_local! {
    static RAW: std::sync::Arc<RawCache>;
}

/// Run `f` (reads only, inside one open order) with `cache`: the current rows its reads take are
/// kept there and taken from there (see [`RawCache`]).
pub async fn with_raw_cache<F: std::future::Future>(cache: std::sync::Arc<RawCache>, f: F) -> F::Output {
    RAW.scope(cache, f).await
}

/// `f` on the rows of the running stretch of reads (`None` outside one); the rows of another
/// tenant are dropped first.
fn raw<R>(tenant: Uuid, f: impl FnOnce(&mut RawRows) -> R) -> Option<R> {
    RAW.try_with(|c| {
        let mut g = c.0.lock().unwrap_or_else(|e| e.into_inner());
        // another tenant's rows, or more than RAW_MAX objects kept (the cache lies outside the
        // memory limits of module code): start anew
        if g.tenant != tenant || g.objects() > RAW_MAX {
            *g = RawRows { tenant, ..Default::default() };
        }
        f(&mut g)
    })
    .ok()
}

/// The placements object `id` has through its wholes (origin, the room and its ancestors), from
/// the state the running stretch of reads holds; `None` when it holds none.
pub(crate) fn whole_places_cached(tenant: Uuid, id: Uuid) -> Option<Vec<(String, Vec<Uuid>)>> {
    let st = raw(tenant, |r| r.states.get(&id).cloned()).flatten()?;
    let Some(st) = st else { return Some(vec![]) };
    let mut out = vec![];
    for (i, origins) in st.origins.iter().enumerate() {
        for o in origins.iter().filter(|o| o.starts_with("whole:")) {
            out.push((o.clone(), st.places[i].clone()));
        }
    }
    Some(out)
}

/// The hidden state of `id` as the running stretch of reads found it (`None`: not read yet).
pub(crate) fn hidden_cached(tenant: Uuid, id: Uuid) -> Option<Option<crate::rights::Hidden>> {
    raw(tenant, |r| r.hidden.get(&id).cloned()).flatten()
}

/// Keep the hidden state of `id` for the running stretch of reads (if one runs).
pub(crate) fn hidden_keep(tenant: Uuid, id: Uuid, h: &Option<crate::rights::Hidden>) {
    raw(tenant, |r| r.hidden.insert(id, h.clone()));
}

/// The object rows of several objects in one query (see [`Head`]); an object without one is
/// missing from the map.
async fn heads_of<C: GenericClient>(c: &C, tenant: Uuid, ids: &[Uuid]) -> Result<std::collections::HashMap<Uuid, Head>> {
    trip();
    Ok(c.query(
        "SELECT o.id, o.created_by, o.created_at, coalesce(o.last_txn, o.created_txn), \
         (SELECT min(f.valid_from) FROM object_state f WHERE f.tenant_id=o.tenant_id AND f.object_id=o.id AND f.frozen) \
         FROM object o WHERE o.tenant_id=$1 AND o.id = ANY($2)",
        &[&tenant, &ids],
    )
    .await
    .map_err(db)?
    .iter()
    .map(|r| (r.get(0), Head { created_by: r.get(1), created_at: r.get(2), version: r.get(3), frozen: r.get(4) }))
    .collect())
}

tokio::task_local! {
    static PAUSE: std::cell::RefCell<Option<std::sync::Arc<tokio::sync::Barrier>>>;
}

/// The point of a view between taking the object's version and reading its state (only inside
/// [`pause_after_version`], once): it meets the barrier twice, so a test can commit a change
/// between the two.
async fn version_taken() {
    if let Some(b) = PAUSE.try_with(|p| p.borrow_mut().take()).ok().flatten() {
        b.wait().await;
        b.wait().await;
    }
}

/// Run `f` and hold its first view right after it took the object's version, until the other
/// side has met `barrier` (a two-party barrier) twice (tests: a change committed in between
/// must show in the state read, never as an older state under the newer version).
pub async fn pause_after_version<F: std::future::Future>(barrier: std::sync::Arc<tokio::sync::Barrier>, f: F) -> F::Output {
    PAUSE.scope(std::cell::RefCell::new(Some(barrier)), f).await
}

/// Condition on a reference table for the links where object `$2` has a datum end: the holder
/// always, the target only when its end is a datum too (`@mutual`, `@partOf`).
pub(crate) fn datum_side(r: &i3cm_core::catalog::RefDef) -> &'static str {
    if r.is_datum(Side::Target) { "(a_id=$2 OR b_id=$2)" } else { "a_id=$2" }
}

/// How a read at an earlier version is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtMode {
    /// The kernel's own reads: the rights where the object lay then, no `history`.
    Kernel,
    /// A caller's `?at=`: read now and `history` on each part shown.
    History,
    /// A state the caller may read without `history` (the version an object was frozen in,
    /// or a target reached through a frozen object): read now on each part shown.
    Via,
}

/// `rights.denied` for an earlier version of a part read without `history`.
pub(crate) fn history_denied(t: &str) -> BaseError {
    BaseError::not_found("rights.denied", "reading an earlier version needs the right `history`")
        .with("art", "history")
        .with("type", t)
        .hint("ask for a profile with `history` on the type, or read the current state without `at`")
}

/// The state of an object: its deletion mark and where it lies.
#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    pub deleted: Option<chrono::DateTime<chrono::Utc>>,
    /// The rooms the object lies in (its placements, each room once), in a stable order.
    pub rooms: Vec<Uuid>,
    /// Per room in `rooms`, that room and its ancestors, root first.
    pub places: Vec<Vec<Uuid>>,
    /// Per room in `rooms`, the origins of the placements there (`''` its own,
    /// `whole:<reference>:<level>` through a whole, `rule:<module>:<rule>` by a placement rule).
    pub origins: Vec<Vec<String>>,
    /// The object's current version, read in the same statement as the placements (only by
    /// [`states_of`]): a view built on this state names it, so whatever it reads later is at
    /// most newer than the version it reports.
    pub version: Option<i64>,
}

impl State {
    /// Add one row of a placements query (room, one of its ancestors, origins), rows ordered
    /// by room and then root first.
    fn add_row(&mut self, room: Option<Uuid>, anc: Option<Uuid>, origins: Option<Vec<String>>) {
        let (Some(room), Some(anc)) = (room, anc) else { return };
        if self.rooms.last() != Some(&room) {
            self.rooms.push(room);
            self.places.push(vec![]);
            self.origins.push(origins.unwrap_or_default());
        }
        let p = self.places.last_mut().expect("pushed");
        if !p.contains(&anc) {
            p.push(anc);
        }
    }

    /// The places (ancestor lists) of the room object `rooms[i]` itself: the room lies in its
    /// parent, so its ancestors without itself; a root lies nowhere.
    pub fn room_places(&self, i: usize) -> Vec<Vec<Uuid>> {
        let mut p = self.places[i].clone();
        p.pop();
        if p.is_empty() { vec![] } else { vec![p] }
    }
}

/// State of an object (current, or at a version), in one query: deletion mark, placements and
/// their ancestors. The ancestors are those of the room tree as it is now.
pub(crate) async fn state_of<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid, at: Option<i64>) -> Result<Option<State>> {
    if at.is_none()
        && let Some(st) = raw(tenant, |r| r.states.get(&id).cloned()).flatten()
    {
        return Ok(st);
    }
    let st = state_read(c, tenant, id, at).await?;
    if at.is_none() {
        raw(tenant, |r| r.states.insert(id, st.clone()));
    }
    Ok(st)
}

async fn state_read<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid, at: Option<i64>) -> Result<Option<State>> {
    trip();
    let rows = match at {
        None => c.query("SELECT * FROM i3cm_placements($1, $2)", &[&tenant, &id]).await,
        Some(v) => c.query("SELECT * FROM i3cm_placements_at($1, $2, $3)", &[&tenant, &id, &v]).await,
    }
    .map_err(db)?;
    let Some(first) = rows.first() else { return Ok(None) };
    let mut st = State { deleted: first.get(0), ..Default::default() };
    for r in &rows {
        st.add_row(r.get(1), r.get(2), r.get(3));
    }
    Ok(Some(st))
}

/// The current states of several objects (a page of a list or a batch) in one query, as
/// [`state_of`] reads each of them, with their current versions; an object without a state is
/// missing from the map.
///
/// The states are read once per page, before the views of its objects: every view of the page
/// sees the placements as of that one moment (not as of the start of its own view). A view stays
/// consistent in itself, as its placements and the rights checked on them come from the same
/// state; a write between the two may show an object as it lay a moment earlier.
pub(crate) async fn states_of<C: GenericClient>(c: &C, tenant: Uuid, ids: &[Uuid]) -> Result<States> {
    let mut out = States::new();
    if ids.is_empty() {
        return Ok(out);
    }
    trip();
    let rows = c
        .query(
            "SELECT x.object_id, x.deleted_at, p.room_id, a.anc_id, p.origins, coalesce(o.last_txn, o.created_txn) FROM object_state x \
             JOIN object o ON o.tenant_id=x.tenant_id AND o.id=x.object_id \
             LEFT JOIN LATERAL (SELECT y.room_id, array_agg(y.origin ORDER BY y.origin) AS origins FROM object_room y WHERE y.tenant_id=x.tenant_id AND y.object_id=x.object_id AND y.valid_to IS NULL GROUP BY y.room_id) p ON true \
             LEFT JOIN LATERAL (SELECT z.anc_id, z.depth FROM room_anc z WHERE z.tenant_id=x.tenant_id AND z.room_id=p.room_id) a ON true \
             WHERE x.tenant_id=$1 AND x.object_id = ANY($2) AND x.valid_to IS NULL \
             ORDER BY x.object_id, p.room_id, a.depth DESC",
            &[&tenant, &ids],
        )
        .await
        .map_err(db)?;
    for r in &rows {
        let st = out.entry(r.get(0)).or_insert_with(|| State { deleted: r.get(1), version: Some(r.get(5)), ..Default::default() });
        st.add_row(r.get(2), r.get(3), r.get(4));
    }
    Ok(out)
}

/// Current states of the objects of a page, read at once by [`states_of`].
pub(crate) type States = std::collections::HashMap<Uuid, State>;

/// The version an object was frozen in (freezing is never undone), if it is frozen.
pub(crate) async fn frozen_version<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid) -> Result<Option<i64>> {
    trip();
    Ok(c.query_one("SELECT min(valid_from) FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND frozen", &[&tenant, &id])
        .await
        .map_err(db)?
        .get(0))
}

/// How a filter expression of a caller is checked: one named filter of the catalog alone
/// (`@name`) as the catalog declares it (it may follow references), anything else as a free query.
pub(crate) fn query_origin_of(expr: &str) -> i3cm_core::paths::Origin {
    let w = expr.trim();
    if w.len() > 1 && w.starts_with('@') && w[1..].chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '-')) {
        i3cm_core::paths::Origin::Catalog
    } else {
        i3cm_core::paths::Origin::Query
    }
}

/// A room and its ancestors, root first (where something is created or placed in `room`).
pub(crate) async fn anc_path<C: GenericClient>(c: &C, tenant: Uuid, room: Uuid) -> Result<Vec<Uuid>> {
    trip();
    let rows = c
        .query("SELECT anc_id FROM room_anc WHERE tenant_id=$1 AND room_id=$2 ORDER BY depth DESC", &[&tenant, &room])
        .await
        .map_err(db)?;
    if rows.is_empty() {
        return Err(BaseError::invalid("room.unknown", "unknown room").with("room", room.to_string()));
    }
    Ok(rows.iter().map(|r| r.get(0)).collect())
}

/// The version whose types an end read of `id` uses: the one before its delete when module code
/// reads an object its order deleted ([`crate::context::OrderCtx::read_deleted`]), else now.
fn types_at(ctx: &Ctx, id: Uuid) -> Option<i64> {
    ctx.order.read_deleted.filter(|(d, _)| *d == id).map(|(_, at)| at)
}

/// Attached types (type -> implied) of an object.
pub(crate) async fn types_of<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid, at: Option<i64>) -> Result<BTreeMap<String, bool>> {
    if at.is_none()
        && let Some(t) = raw(tenant, |r| r.types.get(&id).cloned()).flatten()
    {
        return Ok(t);
    }
    let t = types_read(c, tenant, id, at).await?;
    if at.is_none() {
        raw(tenant, |r| r.types.insert(id, t.clone()));
    }
    Ok(t)
}

async fn types_read<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid, at: Option<i64>) -> Result<BTreeMap<String, bool>> {
    let sql = format!(
        "SELECT type_name, implied FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND deleted_at IS NULL AND {}",
        at_cond("", at, 3)
    );
    let rows = match at {
        None => c.query(&sql, &[&tenant, &id]).await,
        Some(v) => c.query(&sql, &[&tenant, &id, &v]).await,
    }
    .map_err(db)?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
}

/// The attached types of several objects at once, as [`types_of`] reads them now; an object
/// without types is missing from the map.
pub(crate) async fn types_of_many<C: GenericClient>(
    c: &C,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, BTreeMap<String, bool>>> {
    let mut out: std::collections::HashMap<Uuid, BTreeMap<String, bool>> = std::collections::HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    trip();
    for r in c
        .query(
            "SELECT object_id, type_name, implied FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2) AND deleted_at IS NULL AND valid_to IS NULL",
            &[&tenant, &ids],
        )
        .await
        .map_err(db)?
    {
        out.entry(r.get(0)).or_default().insert(r.get(1), r.get(2));
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    #[serde(rename = "type")]
    pub type_name: String,
    pub attributes: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shown {
    #[serde(rename = "type")]
    pub type_name: String,
    pub implied: bool,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "displayDescription")]
    pub display_description: String,
}

/// Attribute values per object (one type part).
type AttrsById = std::collections::HashMap<Uuid, Map<String, Value>>;

/// Most objects one `POST /v1/objects/batch` reads.
pub const MAX_BATCH_READ: usize = 200;
/// Objects of one batch read that also asks for their references.
pub const MAX_BATCH_READ_REFS: usize = 50;
/// Pages of an end that `references_in` scans for ends the caller can read.
const REFS_SCAN_PAGES: i64 = 5;
/// Most versions in one page of the version list.
pub const MAX_VERSIONS_PAGE: i64 = 1000;
/// Most other ends of references whose readability the version list checks per page.
const VERSIONS_OTHER_ENDS: usize = 200;

/// The references of an object as [`Store::references_in`] reads them.
#[derive(Debug, Clone, Default)]
pub struct References {
    /// Per filled end name, the readable objects there.
    pub ids: BTreeMap<String, Vec<Uuid>>,
    /// The ends that hold more than were returned.
    pub truncated: Vec<String>,
    /// End names several references of the object have: left out of `ids` (reading one answers
    /// `path.ambiguous`).
    pub ambiguous: Vec<String>,
}

impl References {
    /// Into an object's answer: `references`, and `referencesTruncated` and
    /// `referencesAmbiguous` when not empty.
    pub fn put(&self, o: &mut serde_json::Map<String, Value>) {
        o.insert("references".into(), serde_json::json!(self.ids));
        if !self.truncated.is_empty() {
            o.insert("referencesTruncated".into(), serde_json::json!(self.truncated));
        }
        if !self.ambiguous.is_empty() {
            o.insert("referencesAmbiguous".into(), serde_json::json!(self.ambiguous));
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectView {
    pub id: Uuid,
    /// The first of `rooms` (kept for clients of earlier versions); none when the caller may
    /// read none of the object's rooms.
    pub room: Option<Uuid>,
    /// The rooms the object lies in that the caller may read (all of them for an object read at
    /// an earlier version or by a guardian).
    #[serde(default)]
    pub rooms: Vec<Uuid>,
    /// Per room of `rooms`, why the object lies there: `own` (a placement of its own) or `whole`
    /// (through the whole it is a part of); a room with both appears twice.
    #[serde(default)]
    pub placements: Vec<Placement>,
    pub deleted: bool,
    pub created_by: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Display names of the attached types the caller can read.
    pub types: Vec<Shown>,
    /// Attribute values per type part the caller can read (attached types and supertypes).
    pub parts: Vec<Part>,
    pub content: Option<Value>,
    pub texts: Vec<String>,
    /// Version of the object (number of the last order that changed it): pass it back as
    /// `expectVersions` or `If-Match` to write only if nobody changed the object since.
    #[serde(rename = "_version")]
    pub version: i64,
    /// Frozen: its data stay as they are (derived texts excepted).
    #[serde(default)]
    pub frozen: bool,
    /// The version in which the object was frozen.
    #[serde(rename = "frozenVersion", default)]
    pub frozen_version: Option<i64>,
    /// Hidden (only a caller with the right `hide` reads it then): when, by whom, on whose
    /// behalf and why; `inheritedFrom` names the whole it is hidden through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<crate::rights::Hidden>,
    /// The protected room that keeps the object from being written, whoever reads it (see
    /// `protect::protected_by`); only for the current state, absent when none.
    #[serde(rename = "protectedBy", default, skip_serializing_if = "Option::is_none")]
    pub protected_by: Option<Uuid>,
}

/// A room an object lies in and the origin of that placement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub room: Uuid,
    pub origin: String,
}

/// The origin of a placement as the view names it: `own`, `whole` or `rule`.
pub fn placement_origin(origin: &str) -> &'static str {
    if origin.starts_with("whole") {
        "whole"
    } else if origin.starts_with("rule:") {
        "rule"
    } else {
        "own"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub id: Uuid,
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub types: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// The version the entry shows the object in (a datum end of a frozen object, or an end read
    /// at a version): read it with `GET /v1/objects/{id}?at=<at>&via=<object>&end=<end>`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub at: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListQuery {
    pub attr: Option<String>,
    pub eq: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub desc: bool,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    /// Keyset paging: continue after this object (the last one of the previous page).
    pub after: Option<Uuid>,
    /// A filter in the filter language (`active = true`, `@ns:name`); ordered by id then.
    #[serde(rename = "where")]
    pub where_: Option<String>,
    /// The search slot: only objects the full-text search finds with these words (see
    /// [`Store::text_match`]); blank is absent.
    pub q: Option<String>,
    /// With `q`: the last word also matches as the start of a word.
    #[serde(default)]
    pub prefix: bool,
    /// `false`: groups that are seats of rooms (seat groups) are left out.
    #[serde(default)]
    pub seats: Option<bool>,
}

impl Store {
    /// Whether a list of type `t` may hold groups (seat groups among them).
    fn lists_groups(&self, t: &str) -> bool {
        t == crate::order::GROUP || self.model.is_a(t, crate::order::GROUP) || self.model.is_a(crate::order::GROUP, t)
    }

    /// Whether object `id` is a seat group (`base:Group.seat` set).
    async fn is_seat_group<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<bool> {
        let gt = type_table(self.model.require_type(crate::order::GROUP)?);
        Ok(c.query_opt(
            &format!(
                "SELECT 1 FROM {gt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND {} IS NOT NULL",
                col(i3cm_core::catalog::GROUP_SEAT_ATTR)
            ),
            &[&tenant, &id],
        )
        .await
        .map_err(db)?
        .is_some())
    }

    /// Unset attributes render as empty text in display templates.
    /// Whether an object shows as of type `t`: its own part or a supertype part is readable
    /// (`readable` by part type). The rule of the view, shared with set-based entry names.
    pub(crate) fn shows_as(&self, t: &str, readable: impl Fn(&str) -> bool) -> bool {
        self.model.ancestors(t).iter().any(|a| readable(&a.name))
    }

    pub(crate) fn fill_missing(&self, t: &str, attrs: &mut Map<String, Value>) {
        for a in self.model.ancestors(t) {
            for x in &a.attributes {
                attrs.entry(x.name.clone()).or_insert_with(|| Value::String(String::new()));
            }
        }
    }

    /// Current attributes of type part `t` for several objects in one query.
    pub(crate) async fn rows_json<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        ids: &[Uuid],
        t: &str,
    ) -> Result<std::collections::HashMap<Uuid, Map<String, Value>>> {
        let def = self.model.require_type(t)?;
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let cols: Vec<String> = def
            .attributes
            .iter()
            .map(|a| match Col::of(&a.vt) {
                Col::Num if !a.list => format!("{}::text AS {}", col(&a.name), col(&a.name)),
                _ => col(&a.name),
            })
            .collect();
        let sel = if cols.is_empty() { "1 AS _".to_string() } else { cols.join(",") };
        let sql = format!(
            "SELECT object_id, to_jsonb(x) - 'object_id' FROM (SELECT object_id, {sel} FROM {} WHERE tenant_id=$1 AND object_id = ANY($2) AND deleted_at IS NULL AND valid_to IS NULL) x",
            type_table(def)
        );
        trip();
        let rows = c.query(&sql, &[&tenant, &ids]).await.map_err(db)?;
        Ok(json_rows(rows))
    }

    /// Like `rows_json`, only for the objects whose part of type `t` the caller may read: one
    /// query for a whole page (display names from host attributes).
    pub(crate) async fn rows_json_readable<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        ids: &[Uuid],
        t: &str,
    ) -> Result<std::collections::HashMap<Uuid, Map<String, Value>>> {
        let def = self.model.require_type(t)?;
        let access = self.access(ctx, Art::Read, t)?;
        if ids.is_empty() || access.is_empty() {
            return Ok(Default::default());
        }
        let cols: Vec<String> = def
            .attributes
            .iter()
            .map(|a| match Col::of(&a.vt) {
                Col::Num if !a.list => format!("x.{}::text AS {}", col(&a.name), col(&a.name)),
                _ => format!("x.{}", col(&a.name)),
            })
            .collect();
        let sel = if cols.is_empty() { "1 AS _".to_string() } else { cols.join(",") };
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(ids.to_vec())];
        let rights = self.rights_clause(&access, ctx, &mut params)?;
        let sql = format!(
            "SELECT object_id, to_jsonb(y) - 'object_id' FROM (SELECT x.object_id, {sel} FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.object_id = ANY($2) AND x.deleted_at IS NULL AND x.valid_to IS NULL AND {rights}) y",
            type_table(def)
        );
        trip();
        let rows = c.query(&sql, &refs(&params)).await.map_err(db)?;
        Ok(json_rows(rows))
    }
}

/// `(object id, attributes)` rows as a map; nulls and the placeholder column dropped.
fn json_rows(rows: Vec<tokio_postgres::Row>) -> std::collections::HashMap<Uuid, Map<String, Value>> {
    rows.into_iter()
        .map(|r| {
            let mut v: Value = r.get(1);
            let mut m = v.as_object_mut().map(std::mem::take).unwrap_or_default();
            m.remove("_");
            m.retain(|_, v| !v.is_null());
            (r.get(0), m)
        })
        .collect()
}

impl Store {
    async fn row_json<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        id: Uuid,
        t: &str,
        at: Option<i64>,
    ) -> Result<Option<Map<String, Value>>> {
        if at.is_none()
            && let Some(a) = raw(tenant, |r| r.attrs.get(&(id, t.to_string())).cloned()).flatten()
        {
            return Ok(a);
        }
        let a = self.row_json_read(c, tenant, id, t, at).await?;
        if at.is_none() {
            raw(tenant, |r| r.attrs.insert((id, t.to_string()), a.clone()));
        }
        Ok(a)
    }

    async fn row_json_read<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        id: Uuid,
        t: &str,
        at: Option<i64>,
    ) -> Result<Option<Map<String, Value>>> {
        let def = self.model.require_type(t)?;
        let cols: Vec<String> = def
            .attributes
            .iter()
            .map(|a| match Col::of(&a.vt) {
                Col::Num if !a.list => format!("{}::text AS {}", col(&a.name), col(&a.name)),
                _ => col(&a.name),
            })
            .collect();
        let sel = if cols.is_empty() { "1 AS _".to_string() } else { cols.join(",") };
        let sql = format!(
            "SELECT to_jsonb(x) FROM (SELECT {sel} FROM {} WHERE tenant_id=$1 AND object_id=$2 AND deleted_at IS NULL AND {}) x",
            type_table(def),
            at_cond("", at, 3)
        );
        let row = match at {
            None => c.query_opt(&sql, &[&tenant, &id]).await,
            Some(v) => c.query_opt(&sql, &[&tenant, &id, &v]).await,
        }
        .map_err(db)?;
        Ok(row.map(|r| {
            let mut v: Value = r.get(0);
            let mut m = v.as_object_mut().map(std::mem::take).unwrap_or_default();
            m.remove("_");
            m.retain(|_, v| !v.is_null());
            m
        }))
    }

    /// An object as the caller sees it, now or at version `at`, without asking for `history`
    /// (the kernel's own reads; callers go through [`Store::get_object_at`]).
    pub(crate) async fn view<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, at: Option<i64>, lang: &str) -> Result<ObjectView> {
        self.view_mode(c, ctx, id, at, lang, AtMode::Kernel).await
    }

    pub(crate) async fn view_mode<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        at: Option<i64>,
        lang: &str,
        mode: AtMode,
    ) -> Result<ObjectView> {
        self.view_known(c, ctx, id, at, None, lang, mode).await
    }

    /// [`Store::view_mode`] for a version `at` the caller already knows to be one of the
    /// object's (`known`, as [`Store::state_by_seq`] answers it): the newest change at or
    /// before it is not looked up again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn view_known<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        at: Option<i64>,
        known: Option<i64>,
        lang: &str,
        mode: AtMode,
    ) -> Result<ObjectView> {
        self.view_pre(c, ctx, id, at, known, lang, mode, None).await
    }

    /// The object row of a view: creator, creation time, current version and the version it was
    /// frozen in (at or before `at`; freezing is never undone).
    async fn object_row<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid, at: Option<i64>) -> Result<Option<Head>> {
        if at.is_none()
            && let Some(h) = raw(tenant, |r| r.heads.get(&id).cloned()).flatten()
        {
            return Ok(h);
        }
        let h = c
            .query_opt(
                "SELECT created_by, created_at, coalesce(last_txn, created_txn), \
                 (SELECT min(f.valid_from) FROM object_state f WHERE f.tenant_id=o.tenant_id AND f.object_id=o.id AND f.frozen AND f.valid_from <= coalesce($3, f.valid_from)) \
                 FROM object o WHERE tenant_id=$1 AND id=$2",
                &[&tenant, &id, &at],
            )
            .await
            .map_err(db)?
            .map(|r| Head { created_by: r.get(0), created_at: r.get(1), version: r.get(2), frozen: r.get(3) });
        if at.is_none() {
            raw(tenant, |r| r.heads.insert(id, h.clone()));
        }
        Ok(h)
    }

    /// Read the current rows of the objects `ids` that the running stretch of reads does not hold
    /// yet into it, a few statements for all of them (object rows, placements, types, the
    /// attributes per type part, texts, content): the views of a page, of an end or of the targets
    /// of references then ask nothing per object. Without a stretch of reads, nothing happens
    /// and `false` is returned.
    pub(crate) async fn prefetch<C: GenericClient>(&self, c: &C, tenant: Uuid, ids: &[Uuid]) -> Result<bool> {
        let Some(missing) = raw(tenant, |r| {
            let mut m: Vec<Uuid> = ids.iter().filter(|i| !r.heads.contains_key(i) || !r.states.contains_key(i)).copied().collect();
            m.sort();
            m.dedup();
            m
        }) else {
            return Ok(false);
        };
        if missing.is_empty() {
            return Ok(true);
        }
        // the object row (with the version) first, then the state, as a view reads them
        let mut heads = heads_of(c, tenant, &missing).await?;
        let mut states = states_of(c, tenant, &missing).await?;
        let mut types = types_of_many(c, tenant, &missing).await?;
        let mut texts: std::collections::HashMap<Uuid, Vec<String>> = std::collections::HashMap::new();
        trip();
        for r in c
            .query(
                "SELECT object_id, text_type FROM text_part WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL ORDER BY 1, 2",
                &[&tenant, &missing],
            )
            .await
            .map_err(db)?
        {
            texts.entry(r.get(0)).or_default().push(r.get(1));
        }
        // the attributes per type part: one statement per type
        let mut by_type: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for id in &missing {
            if let Some(set) = types.get(id) {
                for t in self.model.table_types(&set.keys().cloned().collect()) {
                    by_type.entry(t).or_default().push(*id);
                }
            }
        }
        let mut attrs: Vec<(AttrKey, Option<Map<String, Value>>)> = vec![];
        let mut with_content: Vec<Uuid> = vec![];
        for (t, of) in &by_type {
            if self.model.type_def(t).is_none() {
                continue;
            }
            if self.model.type_def(t).is_some_and(|d| d.content.is_some()) {
                with_content.extend(of.iter().copied());
            }
            let mut rows = self.rows_json(c, tenant, of, t).await?;
            for id in of {
                attrs.push(((*id, t.clone()), rows.remove(id)));
            }
        }
        with_content.sort();
        with_content.dedup();
        let mut contents: std::collections::HashMap<Uuid, Value> = std::collections::HashMap::new();
        if !with_content.is_empty() {
            trip();
            for r in c
                .query(
                    "SELECT object_id, jsonb_build_object('sha256', sha256, 'mediaType', media_type, 'size', size, 'filename', filename) FROM content \
                     WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL",
                    &[&tenant, &with_content],
                )
                .await
                .map_err(db)?
            {
                contents.insert(r.get(0), r.get(1));
            }
        }
        raw(tenant, |r| {
            for id in &missing {
                r.heads.insert(*id, heads.remove(id));
                r.states.insert(*id, states.remove(id).map(|s| State { version: None, ..s }));
                r.types.insert(*id, types.remove(id).unwrap_or_default());
                r.texts.insert(*id, texts.remove(id).unwrap_or_default());
                r.contents.insert(*id, contents.remove(id));
            }
            for (k, v) in attrs {
                r.attrs.insert(k, v);
            }
        });
        Ok(true)
    }

    /// The current state of an object: from `pre` when the page read it already, else asked.
    async fn state_now<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid, pre: Option<&States>) -> Result<Option<State>> {
        match pre {
            Some(m) => Ok(m.get(&id).cloned()),
            None => state_of(c, tenant, id, None).await,
        }
    }

    /// [`Store::view_known`] with the current states of a whole page read before (`pre`, see
    /// [`states_of`]): the view of each object then asks no placements of its own.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn view_pre<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        at: Option<i64>,
        known: Option<i64>,
        lang: &str,
        mode: AtMode,
        pre: Option<&States>,
    ) -> Result<ObjectView> {
        let nf = || BaseError::not_found("object.not_found", "object not found").with("id", id.to_string());
        // The current version first, then the state: each query of a read without a snapshot
        // sees what is committed when it runs, so an order committing in between makes the state
        // at most newer than the version, and a write expecting that version is refused
        // (`version.changed`) instead of overwriting a change the reader never saw. A page read
        // took the version with its placements (`pre`, see [`states_of`]) before this; a read
        // at a version does not take it from the object row.
        let pre_version = if at.is_none() { pre.and_then(|m| m.get(&id)).and_then(|s| s.version) } else { None };
        let early =
            if at.is_none() && pre_version.is_none() { Some(Self::object_row(c, ctx.tenant, id, at).await?.ok_or_else(nf)?) } else { None };
        version_taken().await;
        let st = match at {
            None => Self::state_now(c, ctx.tenant, id, pre).await?,
            Some(_) => state_of(c, ctx.tenant, id, at).await?,
        }
        .ok_or_else(nf)?;
        if st.deleted.is_some() && at.is_none() {
            return Err(nf());
        }
        let deleted = st.deleted;
        // `me` may always read its own login parts (me can always be queried after login)
        let own = id == ctx.me();
        // a caller reading an earlier version needs the rights of now (where the object lies now;
        // where it lay then for an object deleted since)
        let path = match (at, mode) {
            // a pinned state (through a frozen object) of an object deleted since: the rights as if
            // the mark were missing, where it lies now (a deleted object keeps its placements)
            (Some(_), AtMode::Via) => match Self::state_now(c, ctx.tenant, id, pre).await? {
                Some(l) if !l.places.is_empty() => l.places,
                _ => st.places.clone(),
            },
            (Some(_), AtMode::History) => match pre {
                // as `live_places`: where it lies now, unless deleted since
                Some(m) => m.get(&id).filter(|l| l.deleted.is_none()).map(|l| l.places.clone()),
                None => Self::live_places(c, ctx.tenant, id).await?,
            }
            .unwrap_or_else(|| st.places.clone()),
            _ => st.places.clone(),
        };
        // a hidden object (as it is now, also when read at an earlier version) exists only for a
        // caller who may hide it
        let mut hidden = if ctx.hides { self.hidden_of(c, ctx, id).await? } else { None };
        if hidden.is_some() && !self.may_hide(c, ctx, id, &path, &types_of(c, ctx.tenant, id, None).await?).await? {
            return Err(nf());
        }
        // the whole it is hidden through is named only to a caller who may read the whole
        if let Some(h) = hidden.as_mut()
            && let Some(w) = h.from
            && !self.readable_on(c, ctx, w).await?
        {
            h.from = None;
        }
        let mut set = types_of(c, ctx.tenant, id, at).await?;
        set.retain(|t, _| !ctx.inactive.contains(i3cm_core::Model::module_of(t)));
        let tables = self.model.table_types(&set.keys().cloned().collect());
        let mut parts = vec![];
        let mut readable: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
        // a part readable now whose earlier version needs `history` the caller lacks
        let mut without_history: Option<String> = None;
        for t in &tables {
            if !((own && self.model.is_a(t, "base:Carrier")) || self.may_obj_raw(c, ctx, Art::Read, t, &path, id).await?) {
                continue;
            }
            // `me` reads the history of its own login parts as it reads them
            if at.is_some()
                && mode == AtMode::History
                && !(own && self.model.is_a(t, "base:Carrier"))
                && !self.may_obj_raw(c, ctx, Art::History, t, &path, id).await?
            {
                without_history.get_or_insert_with(|| t.clone());
                continue;
            }
            if let Some(attrs) = self.row_json(c, ctx.tenant, id, t, at).await? {
                readable.insert(t.clone(), attrs.clone());
                parts.push(Part { type_name: t.clone(), attributes: attrs });
            }
        }
        if parts.is_empty() {
            return Err(match without_history {
                Some(t) => history_denied(&t),
                None => nf(),
            });
        }
        let mut types = vec![];
        for (t, implied) in &set {
            // the object shows as of its type when its own part or a supertype part is readable
            // (a right on a supertype reads the object as a whole, not the subtype's own part)
            if !self.shows_as(t, |p| readable.contains_key(p)) {
                continue;
            }
            let mut merged = Map::new();
            for a in self.model.ancestors(t) {
                if let Some(x) = readable.get(&a.name) {
                    merged.extend(x.clone());
                }
            }
            // name rules may use attributes of guaranteed hosts (`@requires`, `@imprintsOn`):
            // `$name` of the person an attached type requires, where that part is readable
            for h in self.model.path_types(t) {
                if let Some(x) = readable.get(&h.name) {
                    for (k, v) in x {
                        merged.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
            }
            self.fill_missing(t, &mut merged);
            for h in self.model.path_types(t) {
                self.fill_missing(&h.name, &mut merged);
            }
            let (n, d) = self.i18n.names(lang, t, &merged);
            types.push(Shown { type_name: t.clone(), implied: *implied, display_name: n, display_description: d });
        }
        let obj = match early {
            Some(o) => o,
            None => Self::object_row(c, ctx.tenant, id, at).await?.ok_or_else(nf)?,
        };
        let frozen_version: Option<i64> = obj.frozen;
        let content_type =
            tables.iter().find(|t| self.model.type_def(t).map(|d| d.content.is_some()).unwrap_or(false) && readable.contains_key(*t));
        let cached_content = if at.is_none() { raw(ctx.tenant, |r| r.contents.get(&id).cloned()).flatten() } else { None };
        let content = if let Some(cached) = cached_content.filter(|_| content_type.is_some()) {
            cached
        } else if content_type.is_some() {
            let sql = format!(
                "SELECT jsonb_build_object('sha256', sha256, 'mediaType', media_type, 'size', size, 'filename', filename) FROM content WHERE tenant_id=$1 AND object_id=$2 AND {}",
                at_cond("", at, 3)
            );
            match at {
                None => c.query_opt(&sql, &[&ctx.tenant, &id]).await,
                Some(v) => c.query_opt(&sql, &[&ctx.tenant, &id, &v]).await,
            }
            .map_err(db)?
            .map(|r| r.get(0))
        } else {
            None
        };
        let mut texts = vec![];
        let cached_texts = if at.is_none() { raw(ctx.tenant, |r| r.texts.get(&id).cloned()).flatten() } else { None };
        let rows: Vec<String> = match cached_texts {
            Some(t) => t,
            None => {
                let sql =
                    format!("SELECT text_type FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND {} ORDER BY 1", at_cond("", at, 3));
                let rows: Vec<String> = match at {
                    None => c.query(&sql, &[&ctx.tenant, &id]).await,
                    Some(v) => c.query(&sql, &[&ctx.tenant, &id, &v]).await,
                }
                .map_err(db)?
                .iter()
                .map(|r| r.get::<_, String>(0))
                .collect();
                if at.is_none() {
                    raw(ctx.tenant, |r| r.texts.insert(id, rows.clone()));
                }
                rows
            }
        };
        // derived texts are always read as they are now, also at an earlier version
        let derived_now: Vec<String> = if at.is_some() && self.model.catalog.text_types.iter().any(|t| t.derived) {
            c.query("SELECT text_type FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&ctx.tenant, &id])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get::<_, String>(0))
                .filter(|tt| self.model.text_type(tt).is_some_and(|d| d.derived))
                .collect()
        } else {
            vec![]
        };
        let at_version = rows.into_iter().filter(|tt| at.is_none() || !self.model.text_type(tt).is_some_and(|d| d.derived));
        let mut all: Vec<String> = at_version.chain(derived_now).collect();
        all.sort();
        all.dedup();
        for tt in all {
            if let Some(def) = self.model.text_type(&tt)
                && readable.contains_key(&def.owner)
            {
                texts.push(tt);
            }
        }
        let version: i64 = match at {
            // taken before the state (with the page's placements, or from the object row)
            None => pre_version.unwrap_or(obj.version),
            // the newest change at or before `at`: what an `If-Match` on this state names
            Some(_) if known.is_some() => known.unwrap_or_default(),
            Some(v) => {
                let unions = self.version_unions(&ever_types(&self.model, c, ctx.tenant, id).await?)?;
                let sql = format!("SELECT max(t) FROM ({unions}) u(t) WHERE t <= $3");
                let m: Option<i64> = c.query_one(&sql, &[&ctx.tenant, &id, &v]).await.map_err(db)?.get(0);
                m.unwrap_or(obj.version)
            }
        };
        // a pinned state (read through a frozen object, or the frozen version itself) shows the
        // placements of now: where it lay then is history
        let live;
        let st = match (at, mode) {
            (Some(_), AtMode::Via) => match Self::state_now(c, ctx.tenant, id, pre).await? {
                Some(l) => {
                    live = l;
                    &live
                }
                None => &st,
            },
            _ => &st,
        };
        // the rooms the caller may read (an earlier state shows all of them)
        let visible: Vec<usize> = (0..st.rooms.len())
            // only rooms the caller can see (at a version too: the room tree is the current one)
            .filter(|i| ctx.subject.assigned_rooms.contains(&st.rooms[*i]) || ctx.subject.may(Art::Read, "base:Room", &st.room_places(*i)))
            .collect();
        let rooms: Vec<Uuid> = visible.iter().map(|i| st.rooms[*i]).collect();
        let mut placements: Vec<Placement> = vec![];
        for i in &visible {
            for o in st.origins.get(*i).map(|v| v.as_slice()).unwrap_or_default() {
                let p = Placement { room: st.rooms[*i], origin: placement_origin(o).to_string() };
                if !placements.contains(&p) {
                    placements.push(p);
                }
            }
        }
        // the first visible room; none visible: no room (a room the caller may not read is not named)
        let room = rooms.first().copied();
        // the protection of the current state, as the rights checks apply it
        let protected_by = match at {
            None => crate::protect::protected_by(&self.protected_rooms(c, ctx).await?, id, st),
            Some(_) => None,
        };
        Ok(ObjectView {
            id,
            room,
            rooms,
            placements,
            deleted: deleted.is_some(),
            created_by: obj.created_by,
            created_at: obj.created_at,
            types,
            parts,
            content,
            texts,
            version,
            frozen: frozen_version.is_some(),
            frozen_version,
            hidden,
            protected_by,
        })
    }

    /// The orders that changed object `$2` of tenant `$1` (raised its `_version`), as one
    /// `UNION ALL` of a column `t` (may hold nulls), for `ever`, the types the object ever
    /// carried: their type tables and the references with an end at them.
    fn version_unions(&self, ever: &BTreeSet<String>) -> Result<String> {
        let tables = self.model.table_types(ever);
        let mut unions = vec![
            "SELECT created_txn AS t FROM object WHERE tenant_id=$1 AND id=$2".to_string(),
            "SELECT valid_from FROM object_state WHERE tenant_id=$1 AND object_id=$2".to_string(),
            "SELECT valid_from FROM object_type WHERE tenant_id=$1 AND object_id=$2".to_string(),
            "SELECT valid_from FROM content WHERE tenant_id=$1 AND object_id=$2".to_string(),
            "SELECT valid_to FROM content WHERE tenant_id=$1 AND object_id=$2".to_string(),
            "SELECT valid_from FROM text_part WHERE tenant_id=$1 AND object_id=$2".to_string(),
            "SELECT valid_to FROM text_part WHERE tenant_id=$1 AND object_id=$2".to_string(),
        ];
        for t in &tables {
            unions.push(format!("SELECT valid_from FROM {} WHERE tenant_id=$1 AND object_id=$2", type_table(self.model.require_type(t)?)));
        }
        // links count where the object has a datum end (a lookup end gives it no version)
        let mut refs: Vec<&i3cm_core::catalog::RefDef> = self.model.ends_for(ever).into_iter().map(|(r, _)| r).collect();
        refs.sort_by(|a, b| a.name.cmp(&b.name));
        refs.dedup_by(|a, b| a.name == b.name);
        for r in refs {
            unions.push(format!("SELECT valid_from FROM {} WHERE tenant_id=$1 AND {}", ref_table(r), datum_side(r)));
            unions.push(format!("SELECT valid_to FROM {} WHERE tenant_id=$1 AND {}", ref_table(r), datum_side(r)));
        }
        Ok(unions.join(" UNION ALL "))
    }

    /// The state of object `id` that belongs with version `v` of another object: its last
    /// version committed no later than `v` (by the tenant's commit sequence, not by the order
    /// numbers, which follow the start of the orders).
    pub(crate) async fn state_by_seq<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, v: i64) -> Result<i64> {
        let seq = commit_seq(c, tenant, v).await?;
        self.state_at_seq(c, tenant, id, v, seq).await
    }

    /// [`Store::state_by_seq`] with the commit number of `v` looked up already (once per page).
    pub(crate) async fn state_at_seq<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, v: i64, seq: Option<i64>) -> Result<i64> {
        let Some(seq) = seq else { return Ok(v) };
        let ever = ever_types(&self.model, c, tenant, id).await?;
        let unions = self.version_unions(&ever)?;
        // orders of earlier versions without a commit number count by their number
        let sql = format!(
            "SELECT u.t FROM ({unions}) u(t) JOIN txn x ON x.tenant_id=$1 AND x.id=u.t \
             WHERE x.seq <= $3 OR (x.seq IS NULL AND u.t <= $4) ORDER BY x.seq DESC NULLS LAST, u.t DESC LIMIT 1"
        );
        trip();
        Ok(c.query_opt(&sql, &[&tenant, &id, &seq, &v]).await.map_err(db)?.map(|r| r.get(0)).unwrap_or(v))
    }

    /// [`Store::state_at_seq`] for several objects in one query (the entries of a page of an end).
    pub(crate) async fn states_at_seq<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        ids: &[Uuid],
        v: i64,
        seq: Option<i64>,
    ) -> Result<BTreeMap<Uuid, i64>> {
        let Some(seq) = seq else { return Ok(ids.iter().map(|id| (*id, v)).collect()) };
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ever: BTreeSet<String> = c
            .query("SELECT DISTINCT type_name FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2)", &[&tenant, &ids])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get::<_, String>(0))
            .filter(|t| self.model.type_def(t).is_some())
            .collect();
        let mut unions = vec![
            "SELECT id AS o, created_txn AS t FROM object WHERE tenant_id=$1 AND id = ANY($2)".to_string(),
            "SELECT object_id, valid_from FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2)".to_string(),
            "SELECT object_id, valid_from FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2)".to_string(),
            "SELECT object_id, valid_from FROM content WHERE tenant_id=$1 AND object_id = ANY($2)".to_string(),
            "SELECT object_id, valid_to FROM content WHERE tenant_id=$1 AND object_id = ANY($2)".to_string(),
            "SELECT object_id, valid_from FROM text_part WHERE tenant_id=$1 AND object_id = ANY($2)".to_string(),
            "SELECT object_id, valid_to FROM text_part WHERE tenant_id=$1 AND object_id = ANY($2)".to_string(),
        ];
        for t in &self.model.table_types(&ever) {
            unions.push(format!(
                "SELECT object_id, valid_from FROM {} WHERE tenant_id=$1 AND object_id = ANY($2)",
                type_table(self.model.require_type(t)?)
            ));
        }
        let mut refs: Vec<&i3cm_core::catalog::RefDef> = self.model.ends_for(&ever).into_iter().map(|(r, _)| r).collect();
        refs.sort_by(|a, b| a.name.cmp(&b.name));
        refs.dedup_by(|a, b| a.name == b.name);
        for r in refs {
            let mut sides = vec!["a_id"];
            if r.is_datum(Side::Target) {
                sides.push("b_id");
            }
            for side in sides {
                for col in ["valid_from", "valid_to"] {
                    unions.push(format!("SELECT {side}, {col} FROM {} WHERE tenant_id=$1 AND {side} = ANY($2)", ref_table(r)));
                }
            }
        }
        let sql = format!(
            "SELECT DISTINCT ON (u.o) u.o, u.t FROM ({}) u(o, t) JOIN txn x ON x.tenant_id=$1 AND x.id=u.t \
             WHERE x.seq <= $3 OR (x.seq IS NULL AND u.t <= $4) ORDER BY u.o, x.seq DESC NULLS LAST, u.t DESC",
            unions.join(" UNION ALL ")
        );
        trip();
        let mut out: BTreeMap<Uuid, i64> =
            c.query(&sql, &[&tenant, &ids, &seq, &v]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
        for id in ids {
            out.entry(*id).or_insert(v);
        }
        Ok(out)
    }

    /// The type that names an object: an attached (not implied) type that is not a facet of
    /// another attached type (`@requires` a type the object carries); else any attached type.
    pub fn main_type<'a>(&self, types: &'a [Shown]) -> Option<&'a Shown> {
        let facet = |t: &Shown| {
            self.model
                .type_def(&t.type_name)
                .map(|d| {
                    d.requires.types.iter().any(|r| types.iter().any(|o| o.type_name != t.type_name && self.model.is_a(&o.type_name, r)))
                })
                .unwrap_or(false)
        };
        types.iter().find(|t| !t.implied && !facet(t)).or_else(|| types.iter().find(|t| !t.implied)).or(types.first())
    }

    /// Current type names of an object inside an open order.
    pub async fn types_in(&self, c: &tokio_postgres::Client, tenant: Uuid, id: Uuid) -> Result<Vec<String>> {
        Ok(types_of(c, tenant, id, None).await?.into_keys().collect())
    }

    /// The types of each of `ids` (live types, implied ones included), in one read; an object
    /// without live types is missing from the answer.
    pub async fn types_in_many(
        &self,
        c: &tokio_postgres::Client,
        tenant: Uuid,
        ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, Vec<String>>> {
        Ok(types_of_many(c, tenant, ids).await?.into_iter().map(|(id, t)| (id, t.into_keys().collect())).collect())
    }

    /// All tenant ids (scheduler).
    pub async fn tenant_ids(&self) -> Result<Vec<Uuid>> {
        let c = self.client().await?;
        Ok(c.query("SELECT id FROM tenant ORDER BY id", &[]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// The two objects of a live link (holder, target), for hooks on unlink.
    pub async fn link_ends(&self, c: &tokio_postgres::Client, tenant: Uuid, reference: &str, link: Uuid) -> Result<Option<(Uuid, Uuid)>> {
        let Some(def) = self.model.ref_def(reference) else { return Ok(None) };
        let sql = format!("SELECT a_id, b_id FROM {} WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL", crate::schema::ref_table(def));
        Ok(c.query_opt(&sql, &[&tenant, &link]).await.map_err(db)?.map(|r| (r.get(0), r.get(1))))
    }

    /// Live links at end `end` of object `id` (optionally only to `target`): (reference, holder,
    /// target) each, for hooks on unlink by end. Locks the object first (it is in the open
    /// order's transaction), so no link can be added at it before the unlink runs: the hooks see
    /// exactly the links the unlink ends.
    #[allow(clippy::too_many_arguments)]
    pub async fn links_at_end(
        &self,
        c: &tokio_postgres::Client,
        tenant: Uuid,
        id: Uuid,
        end: &str,
        reference: Option<&str>,
        target: Option<Uuid>,
        prefer: Option<&str>,
    ) -> Result<Vec<(String, Uuid, Uuid)>> {
        let types = types_of(c, tenant, id, None).await?;
        let Ok(st) = end_step(&self.model, types.keys(), end, reference, prefer) else { return Ok(vec![]) };
        let Some(def) = self.model.ref_def(&st.reference) else { return Ok(vec![]) };
        let (this, other) = if st.from_holder { ("a_id", "b_id") } else { ("b_id", "a_id") };
        // the object and its other ends in id order, as the unlink locks them
        let mut all: Vec<Uuid> = c
            .query(
                &format!(
                    "SELECT {other} FROM {} WHERE tenant_id=$1 AND {this}=$2 AND ($3::uuid IS NULL OR {other}=$3) AND valid_to IS NULL",
                    crate::schema::ref_table(def)
                ),
                &[&tenant, &id, &target],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        all.push(id);
        c.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&tenant, &all]).await.map_err(db)?;
        let sql = format!(
            "SELECT a_id, b_id FROM {} WHERE tenant_id=$1 AND {this}=$2 AND ($3::uuid IS NULL OR {other}=$3) AND valid_to IS NULL ORDER BY id",
            crate::schema::ref_table(def)
        );
        Ok(c.query(&sql, &[&tenant, &id, &target]).await.map_err(db)?.iter().map(|r| (def.name.clone(), r.get(0), r.get(1))).collect())
    }

    pub async fn view_in(&self, c: &tokio_postgres::Client, ctx: &Ctx, id: Uuid, lang: &str) -> Result<ObjectView> {
        self.view(c, ctx, id, None, lang).await
    }

    /// The object at version `at` inside an open order, without asking for `history` (module code
    /// reading an object its order deleted, see [`Store::deleted_in_order`]).
    pub async fn view_at_in(&self, c: &tokio_postgres::Client, ctx: &Ctx, id: Uuid, at: i64, lang: &str) -> Result<ObjectView> {
        self.view(c, ctx, id, Some(at), lang).await
    }

    /// The statement of [`Store::find_in`] with its parameters; none when the caller may read no
    /// object of the type. For tests and diagnosis (`EXPLAIN`).
    #[doc(hidden)]
    pub fn find_sql(&self, ctx: &Ctx, t: &str, filter: &Map<String, Value>, limit: i64) -> Result<Option<(String, Vec<Param>)>> {
        let def = self.model.require_type(t)?;
        let tb = type_table(def);
        let mut cond = vec![];
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let mut q = crate::rights::FilterSql { t, ctx, guard: true, readable: Default::default() };
        for (k, v) in filter {
            // own, inherited or guaranteed host attributes
            let owner = self
                .model
                .path_defining_type(t, k)
                .ok_or_else(|| BaseError::invalid("query.unknown_attribute", "unknown attribute").with("attribute", k.clone()))?;
            let a = owner.attributes.iter().find(|a| &a.name == k).expect("defining type has the attribute");
            let val = to_val(a, v).map_err(|e| e.with("attribute", k.clone()))?;
            // another type part counts only where the caller may read it (no oracle)
            let guard =
                if owner.name != t { format!("{} AND ", self.readable_part(&mut q, &owner.name, &mut params)?) } else { String::new() };
            params.push(param(&val, Col::of(&a.vt), a.list));
            cond.push(format!("{guard}{} = ${}", self.attr_col(t, &owner.name, k), params.len()));
        }
        let wh = if cond.is_empty() { String::new() } else { format!(" AND {}", cond.join(" AND ")) };
        // rights in the query, before the limit: objects the caller may not read do not use up places
        let access = self.access(ctx, Art::Read, t)?;
        if access.is_empty() {
            return Ok(None);
        }
        let branches = self.rights_branches(&access, ctx, &mut params)?;
        let parts: Vec<String> = branches
            .iter()
            .map(|b| format!("(SELECT x.object_id FROM {tb} x WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {CURRENT_STATE}{wh} AND {b} ORDER BY x.object_id LIMIT {limit})"))
            .collect();
        let sql = format!("SELECT object_id FROM ({}) u ORDER BY object_id LIMIT {limit}", parts.join(" UNION "));
        Ok(Some((sql, params)))
    }

    /// Objects of a type whose own attributes equal the given values, inside an open order;
    /// only objects the caller can read, at most `limit`.
    pub async fn find_in(
        &self,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        t: &str,
        filter: &Map<String, Value>,
        limit: i64,
        lang: &str,
    ) -> Result<Vec<ObjectView>> {
        let Some((sql, params)) = self.find_sql(ctx, t, filter, limit)? else {
            return Ok(vec![]);
        };
        let ids: Vec<Uuid> = c.query(&sql, &refs(&params)).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        let pre = self.page_rows(c, ctx.tenant, &ids).await?;
        let mut out = vec![];
        for id in ids {
            if let Ok(v) = self.view_pre(c, ctx, id, None, None, lang, AtMode::Kernel, pre.as_ref()).await {
                out.push(v);
            }
        }
        Ok(out)
    }

    /// Objects of a type matching a filter expression (the language of an aspect's `where`),
    /// inside an open order; only readable objects, ordered by id, paged by key (`after`).
    /// Returns the objects and the id to continue after, if there may be more.
    ///
    /// An expression that is one named filter of the catalog alone is checked as the catalog
    /// declares it (it may follow references); any other expression is a free query.
    #[allow(clippy::too_many_arguments)]
    pub async fn query_in(
        &self,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        t: &str,
        expr: &str,
        after: Option<Uuid>,
        limit: i64,
        lang: &str,
    ) -> Result<(Vec<ObjectView>, Option<Uuid>)> {
        self.query_origin(c, ctx, t, expr, query_origin_of(expr), after, limit, None, lang).await
    }

    /// As `query_in`, only objects placed in room `room` (of their own, by a rule or through a
    /// whole; the filter key `room` of module code). The room itself must be readable to the
    /// caller: an unknown or unreadable room answers like a room without such objects.
    #[allow(clippy::too_many_arguments)]
    pub async fn query_in_room(
        &self,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        t: &str,
        expr: &str,
        room: Uuid,
        after: Option<Uuid>,
        limit: i64,
        lang: &str,
    ) -> Result<(Vec<ObjectView>, Option<Uuid>)> {
        if !self.readable_on(c, ctx, room).await? {
            return Ok((vec![], None));
        }
        self.query_origin_in(c, ctx, t, expr, query_origin_of(expr), after, limit, None, Some(room), lang).await
    }

    /// As `query_in`, for an expression from the signed catalog (a named filter of a lock):
    /// reference paths inside it are allowed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn query_origin(
        &self,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        t: &str,
        expr: &str,
        origin: i3cm_core::paths::Origin,
        after: Option<Uuid>,
        limit: i64,
        text: Option<&crate::search::TextMatch>,
        lang: &str,
    ) -> Result<(Vec<ObjectView>, Option<Uuid>)> {
        self.query_origin_in(c, ctx, t, expr, origin, after, limit, text, None, lang).await
    }

    /// [`Store::query_origin`], with `room` only objects placed in that room.
    #[allow(clippy::too_many_arguments)]
    async fn query_origin_in(
        &self,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        t: &str,
        expr: &str,
        origin: i3cm_core::paths::Origin,
        after: Option<Uuid>,
        limit: i64,
        text: Option<&crate::search::TextMatch>,
        room: Option<Uuid>,
        lang: &str,
    ) -> Result<(Vec<ObjectView>, Option<Uuid>)> {
        let limit = limit.clamp(1, 500);
        let Some((sql, params)) = self.query_origin_sql(ctx, t, expr, origin, after, limit, text, room)? else {
            return Ok((vec![], None));
        };
        let ids: Vec<Uuid> = c.query(&sql, &refs(&params)).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        let next = if ids.len() as i64 == limit { ids.last().copied() } else { None };
        let pre = self.page_rows(c, ctx.tenant, &ids).await?;
        let mut out = vec![];
        for id in ids {
            if let Ok(v) = self.view_pre(c, ctx, id, None, None, lang, AtMode::Kernel, pre.as_ref()).await {
                out.push(v);
            }
        }
        Ok((out, next))
    }

    /// The rows of a page of objects read at once before their views: into the running stretch
    /// of reads of module code ([`Store::prefetch`]), else their placements in one query (see
    /// [`states_of`]).
    async fn page_rows<C: GenericClient>(&self, c: &C, tenant: Uuid, ids: &[Uuid]) -> Result<Option<States>> {
        if self.prefetch(c, tenant, ids).await? {
            return Ok(None);
        }
        Ok(Some(states_of(c, tenant, ids).await?))
    }

    /// The statement of [`Store::query_in`] (ids in id order, at most `limit`, after `after`) with
    /// its parameters; none when the caller may read no object of the type. For tests and
    /// diagnosis (`EXPLAIN`).
    #[doc(hidden)]
    pub fn query_sql(&self, ctx: &Ctx, t: &str, expr: &str, after: Option<Uuid>, limit: i64) -> Result<Option<(String, Vec<Param>)>> {
        self.query_origin_sql(ctx, t, expr, query_origin_of(expr), after, limit.clamp(1, 500), None, None)
    }

    /// The statement of [`Store::query_origin`]. Each rights branch walks the type in id order
    /// and stops at the limit, and so does their union: a query with a limit reads only as many
    /// rows as it takes to find that many hits. With `text`, only objects the search slot finds.
    #[allow(clippy::too_many_arguments)]
    fn query_origin_sql(
        &self,
        ctx: &Ctx,
        t: &str,
        expr: &str,
        origin: i3cm_core::paths::Origin,
        after: Option<Uuid>,
        limit: i64,
        text: Option<&crate::search::TextMatch>,
        room: Option<Uuid>,
    ) -> Result<Option<(String, Vec<Param>)>> {
        let def = self.model.require_type(t)?;
        let access = self.access(ctx, Art::Read, t)?;
        if access.is_empty() {
            return Ok(None);
        }
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let mut conds = String::new();
        if !expr.trim().is_empty() {
            // bare names in a query of module code mean the ones of the calling module
            let ns = i3cm_core::Model::module_of(t);
            let prefer = ctx.module_code.as_deref().unwrap_or(ns);
            let f = i3cm_core::paths::filter_for(&self.model, t, expr, origin, ns, prefer, &ctx.inactive)?;
            conds.push_str(&format!(" AND {}", self.query_filter_sql(&f, t, ctx, &mut params)?));
        }
        if let Some(a) = after {
            params.push(Box::new(a));
            conds.push_str(&format!(" AND x.object_id > ${}", params.len()));
        }
        if let Some(m) = text {
            conds.push_str(&format!(" AND {}", self.text_match_cond(ctx, m, "x.object_id", &mut params)?));
        }
        // the objects placed in one room: from its placements (an index by room), so the rest
        // of the room's content is not read
        if let Some(r) = room {
            params.push(Box::new(r));
            conds.push_str(&format!(
                " AND x.object_id IN (SELECT p.object_id FROM object_room p WHERE p.tenant_id=$1 AND p.room_id=${} AND p.valid_to IS NULL)",
                params.len()
            ));
        }
        let from = format!("FROM {} x", type_table(def));
        let wh = format!("WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {CURRENT_STATE}{conds}");
        // one branch per part of the access, merged by UNION (no OR)
        let branches = self.rights_branches(&access, ctx, &mut params)?;
        let parts: Vec<String> =
            branches.iter().map(|b| format!("(SELECT x.object_id {from} {wh} AND {b} ORDER BY x.object_id LIMIT {limit})")).collect();
        let sql = format!("SELECT object_id FROM ({}) u ORDER BY object_id LIMIT {limit}", parts.join(" UNION "));
        Ok(Some((sql, params)))
    }

    /// How many current objects of type `t` match a catalog filter for the caller, counted up to
    /// `cap` (the answer is at most `cap + 1`, meaning "more than cap"), with the same rights
    /// branches as a listing (blocks with a condition included).
    pub(crate) async fn count_filter(&self, c: &tokio_postgres::Client, ctx: &Ctx, t: &str, expr: &str, cap: i64) -> Result<i64> {
        let def = self.model.require_type(t)?;
        let access = self.access(ctx, Art::Read, t)?;
        if access.is_empty() {
            return Ok(0);
        }
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let f = i3cm_core::paths::filter_in(
            &self.model,
            t,
            expr,
            i3cm_core::paths::Origin::Catalog,
            i3cm_core::Model::module_of(t),
            &ctx.inactive,
        )?;
        let mut conds = format!(" AND {}", self.query_filter_sql(&f, t, ctx, &mut params)?);
        // as a lock by filter: objects whose work failed or waits for its next attempt are left out
        if let Some(fc) = self.failure_condition(t, &mut params) {
            conds.push_str(&format!(" AND {fc}"));
        }
        let from = format!(
            "FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL",
            type_table(def)
        );
        let wh = format!("WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL{conds}");
        let branches = self.rights_branches(&access, ctx, &mut params)?;
        let lim = cap.max(0) + 1;
        let parts: Vec<String> = branches.iter().map(|b| format!("(SELECT x.object_id {from} {wh} AND {b} LIMIT {lim})")).collect();
        let sql = format!("SELECT count(*) FROM (SELECT object_id FROM ({}) u LIMIT {lim}) z", parts.join(" UNION "));
        Ok(c.query_one(&sql, &refs(&params)).await.map_err(db)?.get(0))
    }

    /// Ids (with link id) of the objects at the named end of an object, without checking that
    /// they are readable; `None` when the object has no such end.
    #[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
    async fn end_rows<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        at: Option<i64>,
        limit: i64,
        offset: i64,
        pinned: bool,
    ) -> Result<Option<Vec<(Uuid, Uuid)>>> {
        Ok(self
            .end_rows_text(c, ctx, id, end, at, limit, offset, None, None, pinned)
            .await?
            .map(|rows| rows.into_iter().map(|(o, l, _)| (o, l)).collect()))
    }

    /// [`Store::end_rows`], with `text` only the links to objects the search slot finds, from
    /// `after` on; `pinned` (the frozen version of a frozen object): what was deleted since stays.
    #[allow(clippy::too_many_arguments)]
    async fn end_rows_text<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        at: Option<i64>,
        limit: i64,
        offset: i64,
        text: Option<&crate::search::TextMatch>,
        after: Option<LinkPos>,
        pinned: bool,
    ) -> Result<Option<Vec<(Uuid, Uuid, LinkPos)>>> {
        let set: BTreeSet<String> = types_of(c, ctx.tenant, id, types_at(ctx, id)).await?.into_keys().collect();
        let Some((def, side)) = self.model.read_end(&set, end, ctx.module_code.as_deref())? else { return Ok(None) };
        let (this, other) = match side {
            Side::Holder => ("a_id", "b_id"),
            Side::Target => ("b_id", "a_id"),
        };
        let order = if def.ordered { "x.rank NULLS LAST, x.seq" } else { "x.seq" };
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(id), Box::new(limit), Box::new(offset)];
        if let Some(v) = at {
            params.push(Box::new(v));
        }
        let matched = match text {
            Some(m) => format!(" AND {}", self.text_match_cond(ctx, m, &format!("x.{other}"), &mut params)?),
            None => String::new(),
        };
        // keyset: the links after the position `after` in the order of the end; the position
        // orders also when its link is gone since
        let keyed = match after {
            Some((rank, seq)) if def.ordered => {
                params.push(Box::new(seq));
                let s = params.len();
                match rank {
                    Some(r) => {
                        params.push(Box::new(r));
                        let r = params.len();
                        format!(" AND (x.rank IS NULL OR x.rank > ${r} OR (x.rank = ${r} AND x.seq > ${s}))")
                    }
                    None => format!(" AND x.rank IS NULL AND x.seq > ${s}"),
                }
            }
            Some((_, seq)) => {
                params.push(Box::new(seq));
                format!(" AND x.seq > ${}", params.len())
            }
            None => String::new(),
        };
        // pinned (the frozen version of a frozen object): what was deleted since stays
        let live = if pinned { "" } else { " AND s.deleted_at IS NULL" };
        let sql = format!(
            "SELECT x.{other}, x.id, x.rank, x.seq FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{other} AND s.valid_to IS NULL{live} \
             WHERE x.tenant_id=$1 AND x.{this}=$2 AND {}{matched}{keyed} ORDER BY {order} LIMIT $3 OFFSET $4",
            ref_table(def),
            at_cond("x.", at, 5)
        );
        let rows = c.query(&sql, &refs(&params)).await.map_err(db)?;
        Ok(Some(rows.iter().map(|r| (r.get(0), r.get(1), (r.get(2), r.get(3)))).collect()))
    }

    /// Whether object `id` was deleted by order `txn` (the open order of module code) and the
    /// caller could read it before the order: the version before the order. Module code reads such
    /// an object as it was then, marked `deleted` (`get`), and its ends as its links are now
    /// (`ends`, `references`), with the rights it had before the order, so an `after` hook of the delete finds the
    /// references of its own module and unlinks them. Never over HTTP, never for other orders.
    pub async fn deleted_in_order(&self, c: &tokio_postgres::Client, ctx: &Ctx, id: Uuid, txn: i64) -> Result<Option<i64>> {
        let Some(st) = state_of(c, ctx.tenant, id, None).await? else { return Ok(None) };
        if st.deleted.is_none() {
            return Ok(None);
        }
        let row = c
            .query_opt("SELECT valid_from FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&ctx.tenant, &id])
            .await
            .map_err(db)?;
        let Some(from) = row.map(|r| r.get::<_, i64>(0)) else { return Ok(None) };
        if st.deleted.is_none() || from != txn {
            return Ok(None);
        }
        Ok(self.view(c, ctx, id, Some(txn - 1), "en").await.is_ok().then_some(txn - 1))
    }

    /// Readable objects at the named end of an object inside an open order (module code).
    pub async fn end_ids_in(
        &self,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<Uuid>> {
        self.view(c, ctx, id, types_at(ctx, id), "en").await?;
        let rows = self
            .end_rows(c, ctx, id, end, None, limit, offset, false)
            .await?
            .ok_or_else(|| BaseError::invalid("reference.unknown_end", "the object has no such end").with("end", end))?;
        let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
        self.prefetch(c, ctx.tenant, &ids).await?;
        let mut out = vec![];
        for (other, _) in rows {
            if self.readable(c, ctx, other).await? {
                out.push(other);
            }
        }
        Ok(out)
    }

    /// The filled reference ends of an object with their readable targets (at most `per_end`
    /// each), and the ends that have more; inside an open order (module code). An end name that
    /// several references of the object have (and that `Model::read_end` does not resolve for the
    /// caller) is left out of both and listed in [`References::ambiguous`] instead.
    pub async fn references_in(&self, c: &tokio_postgres::Client, ctx: &Ctx, id: Uuid, per_end: i64) -> Result<References> {
        self.references_of(c, ctx, id, per_end, None).await
    }

    /// [`Store::references_in`], with `only` the ends of these names (none for an empty set).
    /// The first page of every end is read in one statement and the read checks of all their
    /// targets in a few more; an end with more than `per_end` targets is scanned page by page.
    pub async fn references_of(
        &self,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        id: Uuid,
        per_end: i64,
        only: Option<&BTreeSet<String>>,
    ) -> Result<References> {
        // at least one per end: with none, every filled end would only be reported as cut
        let per_end = per_end.max(1);
        if only.is_some_and(|o| o.is_empty()) {
            return Ok(References::default());
        }
        let set: BTreeSet<String> = types_of(c, ctx.tenant, id, types_at(ctx, id)).await?.into_keys().collect();
        let mut names: Vec<String> = self
            .model
            .ends_for(&set)
            .into_iter()
            .map(|(r, side)| match side {
                Side::Holder => r.holder.end.clone(),
                Side::Target => r.target.end.clone(),
            })
            .filter(|n| !n.is_empty())
            .filter(|n| only.is_none_or(|o| o.contains(n)))
            .collect();
        names.sort();
        names.dedup();
        let (mut refs_out, mut truncated, mut ambiguous) = (BTreeMap::new(), vec![], vec![]);
        let mut ends: Vec<(String, &i3cm_core::catalog::RefDef, Side)> = vec![];
        for n in names {
            match self.model.read_end(&set, &n, ctx.module_code.as_deref()) {
                Err(e) if e.error_id == "path.ambiguous" => {
                    if self.ambiguous_end_shown(c, ctx, id, &set, &n).await? {
                        ambiguous.push(n);
                    }
                }
                Ok(Some((def, side))) => ends.push((n, def, side)),
                Ok(None) => {}
                Err(e) => return Err(e),
            }
        }
        let firsts = self.first_pages(c, ctx.tenant, id, &ends, per_end + 1).await?;
        let all: Vec<Uuid> = firsts.iter().flatten().copied().collect();
        self.prefetch(c, ctx.tenant, &all).await?;
        // an end counts as cut only when more readable ends exist than returned; ends the caller
        // cannot read are skipped (scanned page by page, at most REFS_SCAN_PAGES pages: an end
        // still unscanned then is reported as cut, it may hold more)
        for ((n, _, _), first) in ends.into_iter().zip(firsts) {
            let mut ids = vec![];
            let mut cut = false;
            if first.len() as i64 <= per_end {
                for other in first {
                    if self.readable(c, ctx, other).await? {
                        ids.push(other);
                    }
                }
            } else {
                let mut offset = 0i64;
                'pages: for page in 0..REFS_SCAN_PAGES {
                    let Some(rows) = self.end_rows(c, ctx, id, &n, None, per_end + 1, offset, false).await? else { break };
                    let full = rows.len() as i64 > per_end;
                    let page_ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
                    self.prefetch(c, ctx.tenant, &page_ids).await?;
                    for (other, _) in rows.into_iter().take(per_end as usize) {
                        if self.readable(c, ctx, other).await? {
                            if ids.len() as i64 == per_end {
                                cut = true;
                                break 'pages;
                            }
                            ids.push(other);
                        }
                    }
                    if !full {
                        break;
                    }
                    offset += per_end;
                    if page + 1 == REFS_SCAN_PAGES {
                        cut = true;
                    }
                }
            }
            if cut {
                truncated.push(n.clone());
            }
            if !ids.is_empty() {
                refs_out.insert(n, ids);
            }
        }
        Ok(References { ids: refs_out, truncated, ambiguous })
    }

    /// The first `limit` live objects at each of `ends` of object `id` (current links, in the
    /// order of the end), in one statement.
    async fn first_pages<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        id: Uuid,
        ends: &[(String, &i3cm_core::catalog::RefDef, Side)],
        limit: i64,
    ) -> Result<Vec<Vec<Uuid>>> {
        let mut out: Vec<Vec<(Option<i32>, i64, Uuid)>> = vec![vec![]; ends.len()];
        if ends.is_empty() {
            return Ok(vec![]);
        }
        let parts: Vec<String> = ends
            .iter()
            .enumerate()
            .map(|(k, (_, def, side))| {
                let (this, other) = match side {
                    Side::Holder => ("a_id", "b_id"),
                    Side::Target => ("b_id", "a_id"),
                };
                let order = if def.ordered { "x.rank NULLS LAST, x.seq" } else { "x.seq" };
                format!(
                    "(SELECT {k}::int, x.{other}, x.rank, x.seq FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{other} AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE x.tenant_id=$1 AND x.{this}=$2 AND x.valid_to IS NULL ORDER BY {order} LIMIT {limit})",
                    ref_table(def)
                )
            })
            .collect();
        trip();
        for r in c.query(&parts.join(" UNION ALL "), &[&tenant, &id]).await.map_err(db)? {
            let k: i32 = r.get(0);
            out[k as usize].push((r.get(2), r.get(3), r.get(1)));
        }
        Ok(out
            .into_iter()
            .zip(ends)
            .map(|(mut rows, (_, def, _))| {
                if def.ordered {
                    rows.sort_by_key(|(rank, seq, _)| (rank.is_none(), *rank, *seq));
                } else {
                    rows.sort_by_key(|(_, seq, _)| *seq);
                }
                rows.into_iter().map(|(_, _, o)| o).collect()
            })
            .collect())
    }

    /// Whether an end name several references of object `id` (carrying `set`) have is named to the
    /// caller in [`References::ambiguous`]: only when it reads one of the types declaring such an
    /// end at the object (as its view shows the type), so the name tells nothing of a type the
    /// caller cannot read.
    async fn ambiguous_end_shown<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, set: &BTreeSet<String>, end: &str) -> Result<bool> {
        let Some(st) = state_of(c, ctx.tenant, id, None).await? else { return Ok(false) };
        for (r, side) in self.model.ends_for(set) {
            let (name, at) = match side {
                Side::Holder => (&r.holder.end, &r.holder.type_name),
                Side::Target => (&r.target.end, &r.target.type_name),
            };
            if name != end {
                continue;
            }
            // an end on every object (`*`) tells nothing of the object's types
            if at == i3cm_core::catalog::ANY || self.type_shown(c, ctx, at, &st.places, id).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the caller can read the object at all, as an entry of a list (a hidden object
    /// only with `hidden=true`).
    async fn readable<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        match self.view(c, ctx, id, None, "en").await {
            Ok(v) => Ok(!v.deleted && (v.hidden.is_none() || self.lists_hidden(ctx, v.types.iter().map(|t| t.type_name.as_str())))),
            Err(e) if e.kind == i3cm_core::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// An object as a caller reads it, now or at version `at` (see [`Store::get_object_at`]).
    pub async fn get_object(&self, ctx: &Ctx, id: Uuid, at: Option<i64>, lang: &str) -> Result<ObjectView> {
        self.get_object_at(ctx, id, at, None, lang).await
    }

    /// An object as a caller reads it: now; at version `at`, with `history` on each part shown
    /// (at the version the object was frozen in, reading it now is enough); or, with `via`
    /// (`(F, end)`), as it was when it hung at the datum end `end` of the frozen object F in
    /// F's version `at`, without `history` on it (one step only).
    pub async fn get_object_at(&self, ctx: &Ctx, id: Uuid, at: Option<i64>, via: Option<(Uuid, &str)>, lang: &str) -> Result<ObjectView> {
        let c = self.client().await?;
        Ok(self.read_at(&**c, ctx, id, at, via, lang).await?.0)
    }

    /// [`Store::get_object_at`] with the version the rows of the object are read at (`None`:
    /// the current rows).
    pub(crate) async fn read_at<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        at: Option<i64>,
        via: Option<(Uuid, &str)>,
        lang: &str,
    ) -> Result<(ObjectView, Option<i64>)> {
        match (at, via) {
            (None, None) => Ok((self.view(c, ctx, id, None, lang).await?, None)),
            (None, Some(_)) => Err(BaseError::invalid(
                "via.incomplete",
                "`via` reads a target at a version of the frozen object: `at` and `end` are needed as well",
            )
            .hint("take `at` from the entry of the end (`GET /v1/objects/{F}/ends/{end}`)")),
            (Some(v), None) => {
                // a deleted frozen object is read at its frozen version only with `history`
                // (through another frozen object it shows without)
                let pinned = frozen_version(c, ctx.tenant, id).await? == Some(v)
                    && state_of(c, ctx.tenant, id, None).await?.is_some_and(|st| st.deleted.is_none());
                let mode = if pinned { AtMode::Via } else { AtMode::History };
                Ok((self.view_mode(c, ctx, id, Some(v), lang, mode).await?, Some(v)))
            }
            (Some(v), Some((f, end))) => {
                let (def, side, pinned) = self.end_at(c, ctx, f, end, v).await?;
                let (this, other) = match side {
                    Side::Holder => ("a_id", "b_id"),
                    Side::Target => ("b_id", "a_id"),
                };
                let hung = c
                    .query_opt(
                        &format!(
                            "SELECT 1 FROM {} WHERE tenant_id=$1 AND {this}=$2 AND {other}=$3 AND {} LIMIT 1",
                            ref_table(def),
                            at_cond("", Some(v), 4)
                        ),
                        &[&ctx.tenant, &f, &id, &v],
                    )
                    .await
                    .map_err(db)?
                    .is_some();
                if !hung {
                    // no detour to earlier states; and the same answer as for an object the caller
                    // cannot read, so that the answer does not tell whether it hung there
                    return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
                }
                let tv = self.state_by_seq(c, ctx.tenant, id, v).await?;
                // only the frozen state pins its targets; another version of F needs `history`
                // on the target as well
                let mode = if pinned { AtMode::Via } else { AtMode::History };
                Ok((self.view_known(c, ctx, id, Some(tv), Some(tv), lang, mode).await?, Some(tv)))
            }
        }
    }

    /// Checks for reading end `end` of object `f` at version `v`: the caller reads `f` and the
    /// part declaring the end now, the end is a datum end of `f` (else `ends.at_unsupported`),
    /// and `v` is the version `f` was frozen in or, with `history` on that part, a version of
    /// `f`. Answers the reference, the side of `f` and whether `v` is the frozen version (only
    /// then are the targets pinned: read without `history` on them).
    async fn end_at<'s, C: GenericClient>(
        &'s self,
        c: &C,
        ctx: &Ctx,
        f: Uuid,
        end: &str,
        v: i64,
    ) -> Result<(&'s i3cm_core::catalog::RefDef, Side, bool)> {
        let nf = || BaseError::not_found("object.not_found", "object not found").with("id", f.to_string());
        self.view(c, ctx, f, None, "en").await?;
        let set: BTreeSet<String> = types_of(c, ctx.tenant, f, None).await?.into_keys().collect();
        let (def, side) = self
            .model
            .read_end(&set, end, ctx.module_code.as_deref())?
            .ok_or_else(|| BaseError::invalid("reference.unknown_end", "the object has no such end").with("end", end))?;
        if !def.is_datum(side) {
            return Err(BaseError::invalid(
                "ends.at_unsupported",
                "a lookup end has no earlier states: its links belong to the objects at the other end",
            )
            .with("end", end)
            .hint("read the end without `at`"));
        }
        let declared = match side {
            Side::Holder => def.holder.type_name.clone(),
            Side::Target => def.target.type_name.clone(),
        };
        let places = Self::live_places(c, ctx.tenant, f).await?.ok_or_else(nf)?;
        // the parts that declare the end (a whole of any type: every part of the object)
        let parts: Vec<String> =
            if declared == i3cm_core::catalog::ANY { self.model.table_types(&set).into_iter().collect() } else { vec![declared] };
        let mut readable = vec![];
        for t in &parts {
            if self.may_obj_raw(c, ctx, Art::Read, t, &places, f).await? {
                readable.push(t.clone());
            }
        }
        if readable.is_empty() {
            return Err(nf());
        }
        if frozen_version(c, ctx.tenant, f).await? == Some(v) {
            return Ok((def, side, true));
        }
        let mut history = false;
        for t in &readable {
            if self.may_obj_raw(c, ctx, Art::History, t, &places, f).await? {
                history = true;
                break;
            }
        }
        if !history {
            return Err(history_denied(&readable[0]).with("via", f.to_string()));
        }
        // a version of F (an order that changed it), not any number
        let is_version = match self.view(c, ctx, f, Some(v), "en").await {
            Ok(x) => x.version == v,
            Err(e) if e.kind == i3cm_core::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if !is_version {
            return Err(BaseError::invalid("version.unknown", "not a version of the object")
                .with("id", f.to_string())
                .with("version", v.to_string())
                .hint("take a version from GET /v1/objects/{id}/versions"));
        }
        Ok((def, side, false))
    }

    /// Several objects with their versions in one read (at most [`MAX_BATCH_READ`]), in the
    /// order asked; ids that do not exist or that the caller cannot read are listed in `missing`
    /// (without saying which).
    pub async fn get_objects(&self, ctx: &Ctx, ids: &[Uuid], lang: &str) -> Result<(Vec<ObjectView>, Vec<Uuid>)> {
        if ids.len() > MAX_BATCH_READ {
            return Err(BaseError::invalid("objects.too_many", "too many objects in one batch read")
                .with("limit", MAX_BATCH_READ.to_string())
                .with("count", ids.len().to_string())
                .hint("split the ids into batches of at most 200"));
        }
        let c = self.client().await?;
        let (mut found, mut missing) = (vec![], vec![]);
        let mut seen = BTreeSet::new();
        // the placements of the whole batch in one query
        let pre = states_of(&**c, ctx.tenant, ids).await?;
        for id in ids {
            if !seen.insert(*id) {
                continue;
            }
            match self.view_pre(&**c, ctx, *id, None, None, lang, AtMode::Kernel, Some(&pre)).await {
                Ok(v) => found.push(v),
                Err(e) if e.error_id == "object.not_found" || e.error_id == "rights.denied" => missing.push(*id),
                Err(e) => return Err(e),
            }
        }
        Ok((found, missing))
    }

    /// An object as an entry of a list: none when the caller cannot read it, or it is hidden and
    /// the list does not ask for hidden objects (`hidden=true`).
    pub(crate) async fn summary<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Option<Summary>> {
        self.summary_pre(c, ctx, id, lang, None).await
    }

    /// [`Store::summary`] with the current states of the page read before (see [`states_of`]).
    pub(crate) async fn summary_pre<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        lang: &str,
        pre: Option<&States>,
    ) -> Result<Option<Summary>> {
        match self.view_pre(c, ctx, id, None, None, lang, AtMode::Kernel, pre).await {
            Ok(v) if !v.deleted && (v.hidden.is_none() || self.lists_hidden(ctx, v.types.iter().map(|t| t.type_name.as_str()))) => {
                Ok(Some(Summary {
                    id,
                    display_name: self.main_type(&v.types).map(|t| t.display_name.clone()).unwrap_or_default(),
                    types: v.types.iter().map(|t| t.type_name.clone()).collect(),
                    link: None,
                    value: None,
                    at: None,
                }))
            }
            Ok(_) => Ok(None),
            Err(e) if e.kind == i3cm_core::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// An object as an entry of an end read at version `v` of the object holding the end: in
    /// its state then (see [`Store::state_by_seq`]), if the caller reads it now.
    #[allow(clippy::too_many_arguments)]
    async fn summary_at<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        v: i64,
        tv: i64,
        mode: AtMode,
        lang: &str,
        pre: Option<&States>,
    ) -> Result<Option<Summary>> {
        // the read check is the view's (an object the caller cannot read now is left out)
        // AtMode::History for an end read at a version other than the frozen one: a target
        // without `history` is left out
        match self.view_pre(c, ctx, id, Some(tv), Some(tv), lang, mode, pre).await {
            Ok(x) => Ok(Some(Summary {
                id,
                display_name: self.main_type(&x.types).map(|t| t.display_name.clone()).unwrap_or_default(),
                types: x.types.iter().map(|t| t.type_name.clone()).collect(),
                link: None,
                value: None,
                at: Some(v),
            })),
            Err(e) if e.kind == i3cm_core::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether `end` is a datum end of object `id` (false for an unknown end).
    pub(crate) async fn is_datum_end<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, end: &str) -> Result<bool> {
        let set: BTreeSet<String> = types_of(c, ctx.tenant, id, None).await?.into_keys().collect();
        Ok(self.model.read_end(&set, end, ctx.module_code.as_deref())?.is_some_and(|(def, side)| def.is_datum(side)))
    }

    /// Every order that changed the object (raised `_version`), oldest first, with time and
    /// account and what changed (`kinds`: `created`, `state`, `frozen`, `attributes`, `type`, `content`,
    /// `text`, `reference`). A change the caller may not see in any detail is listed as
    /// `kinds: ["hidden"]`, without account, so the list and `_version` always agree.
    pub async fn versions(&self, ctx: &Ctx, id: Uuid) -> Result<Vec<Value>> {
        Ok(self.versions_page(ctx, id, None, MAX_VERSIONS_PAGE, false).await?.0)
    }

    /// One page of [`Store::versions`]: versions after `after` (oldest first), or the newest
    /// ones first with `newest_first`; the second value is the version to pass as `after` for
    /// the next page (`None` at the end).
    pub async fn versions_page(
        &self,
        ctx: &Ctx,
        id: Uuid,
        after: Option<i64>,
        limit: i64,
        newest_first: bool,
    ) -> Result<(Vec<Value>, Option<i64>)> {
        let c = self.client().await?;
        self.versions_page_on(&**c, ctx, id, after, limit, newest_first).await
    }

    /// `versions_page` on a given connection (module code: the open order's).
    pub async fn versions_page_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        after: Option<i64>,
        limit: i64,
        newest_first: bool,
    ) -> Result<(Vec<Value>, Option<i64>)> {
        self.versions_inner(c, ctx, id, after, limit, newest_first, true).await
    }

    /// The versions of an object; with `history`, only those parts count on which the caller
    /// has the right `history` (none: `rights.denied`). Without it: the kernel's own reads (the
    /// last change of an object in a view, which belongs to its current state).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn versions_inner<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        after: Option<i64>,
        limit: i64,
        newest_first: bool,
        history: bool,
    ) -> Result<(Vec<Value>, Option<i64>)> {
        use std::collections::{BTreeMap, BTreeSet};
        let limit = limit.clamp(1, MAX_VERSIONS_PAGE) as usize;
        self.view(c, ctx, id, None, "en").await?;
        let path = state_of(c, ctx.tenant, id, None).await?.map(|s| s.places).unwrap_or_default();
        // every type the object ever carried (also detached ones), as far as the catalog knows
        // it and its module is active in the tenant
        let ever: BTreeSet<String> = c
            .query(
                "SELECT DISTINCT type_name FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get::<_, String>(0))
            .filter(|t| self.model.type_def(t).is_some() && !ctx.inactive.contains(i3cm_core::Model::module_of(t)))
            .collect();
        let tables = self.model.table_types(&ever);
        let mut readable: BTreeSet<String> = BTreeSet::new();
        let own = id == ctx.me();
        // hidden: the view above has decided already
        let mut without_history: Option<String> = None;
        for t in &tables {
            let own_part = own && self.model.is_a(t, "base:Carrier");
            if own_part || self.may_obj_raw(c, ctx, Art::Read, t, &path, id).await? {
                if history && !own_part && !self.may_obj_raw(c, ctx, Art::History, t, &path, id).await? {
                    without_history.get_or_insert_with(|| t.clone());
                    continue;
                }
                readable.insert(t.clone());
            }
        }
        if let (true, Some(t)) = (readable.is_empty(), &without_history) {
            return Err(history_denied(t));
        }
        let partial_history = without_history.is_some();
        // who created or deleted the object is a detail of the whole object: shown only to who
        // reads every type it carries now
        // the types it carries now as stored, not as the caller's view shows them (that view
        // holds only the parts the caller reads)
        let current: BTreeSet<String> = c
            .query(
                "SELECT type_name FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get::<_, String>(0))
            .filter(|t| self.model.type_def(t).is_some() && !ctx.inactive.contains(i3cm_core::Model::module_of(t)))
            .collect();
        let now: BTreeSet<String> = self.model.table_types(&current);
        let whole = !now.is_empty() && now.iter().all(|t| readable.contains(t));
        let content_visible =
            tables.iter().any(|t| readable.contains(t) && self.model.type_def(t).map(|d| d.content.is_some()).unwrap_or(false));
        // (txn, kind, detail): detail names the type, the text type or the other end
        let mut rows: Vec<(i64, &'static str, Option<String>)> = vec![];
        let mut created_txn: Option<i64> = None;
        let mut add = |kind: &'static str, rs: &[tokio_postgres::Row]| {
            for r in rs {
                let t: Option<i64> = r.get(0);
                if let Some(t) = t {
                    rows.push((t, kind, if r.len() > 1 { r.get::<_, Option<String>>(1) } else { None }));
                }
            }
        };
        let p: [&(dyn tokio_postgres::types::ToSql + Sync); 2] = [&ctx.tenant, &id];
        for (sql, kind) in [
            ("SELECT created_txn FROM object WHERE tenant_id=$1 AND id=$2", "created"),
            ("SELECT txn FROM object_change WHERE tenant_id=$1 AND object_id=$2 AND kind = 0", ""),
            // the row that froze the object shows as `frozen`, the others as `state`
            (
                "SELECT valid_from FROM object_state s WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL AND NOT (frozen AND NOT EXISTS (SELECT 1 FROM object_state e WHERE e.tenant_id=s.tenant_id AND e.object_id=s.object_id AND e.frozen AND e.valid_from < s.valid_from))",
                "state",
            ),
            (
                "SELECT valid_from FROM object_state s WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL AND frozen AND NOT EXISTS (SELECT 1 FROM object_state e WHERE e.tenant_id=s.tenant_id AND e.object_id=s.object_id AND e.frozen AND e.valid_from < s.valid_from)",
                "frozen",
            ),
            (
                "SELECT valid_from FROM content WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL UNION SELECT valid_to FROM content WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL",
                "content",
            ),
        ] {
            let rs = c.query(sql, &p).await.map_err(db)?;
            if kind == "created" {
                created_txn = rs.first().and_then(|r| r.get::<_, Option<i64>>(0));
            }
            add(kind, &rs);
        }
        for (sql, kind) in [
            (
                "SELECT valid_from, type_name FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL UNION SELECT valid_to, type_name FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL",
                "type",
            ),
            (
                "SELECT valid_from, text_type FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL UNION SELECT valid_to, text_type FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND pending_tx IS NULL",
                "text",
            ),
        ] {
            let rs = c.query(sql, &p).await.map_err(db)?;
            add(kind, &rs);
        }
        // the versions the kernel wrote when the object's type became a folder type (its values
        // moved to their new place in the schema, see `folder_move`)
        let rs = c
            .query(
                "SELECT c.txn FROM object_change c JOIN txn t ON t.tenant_id=c.tenant_id AND t.id=c.txn \
                 WHERE c.tenant_id=$1 AND c.object_id=$2 AND c.kind = 0 AND t.function = 'migration'",
                &p,
            )
            .await
            .map_err(db)?;
        add("migration", &rs);
        for t in &tables {
            // a row that only carries the deletion mark of the object (its version is the delete,
            // the same `now()` as the state's mark) is no change of attributes
            let sql = format!(
                "SELECT x.valid_from, $3::text FROM {} x WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.pending_tx IS NULL \
                 AND NOT (x.deleted_at IS NOT NULL AND EXISTS (SELECT 1 FROM object_state s WHERE s.tenant_id=x.tenant_id AND s.object_id=x.object_id \
                 AND s.valid_from=x.valid_from AND s.deleted_at = x.deleted_at))",
                type_table(self.model.require_type(t)?)
            );
            let rs = c.query(&sql, &[&ctx.tenant, &id, t]).await.map_err(db)?;
            add("attributes", &rs);
        }
        // only references whose ends fit a type the object ever carried, in one query
        // (links count only where the object has a datum end: a lookup end gives no version)
        let mut ref_tables: Vec<(String, &'static str)> =
            self.model.ends_for(&ever).into_iter().map(|(r, _)| (ref_table(r), datum_side(r))).collect();
        ref_tables.sort();
        ref_tables.dedup();
        if !ref_tables.is_empty() {
            let sql = ref_tables
                .iter()
                .map(|(t, side)| {
                    format!(
                        "SELECT valid_from AS t, (CASE WHEN a_id=$2 THEN b_id ELSE a_id END)::text AS o FROM {t} WHERE tenant_id=$1 AND {side} AND pending_tx IS NULL \
                         UNION ALL SELECT valid_to, (CASE WHEN a_id=$2 THEN b_id ELSE a_id END)::text FROM {t} WHERE tenant_id=$1 AND {side} AND pending_tx IS NULL AND valid_to IS NOT NULL"
                    )
                })
                .collect::<Vec<_>>()
                .join(" UNION ALL ");
            // ordered: which other ends fall under the bound per page does not change between calls
            let rs = c.query(&format!("SELECT DISTINCT t, o FROM ({sql}) x ORDER BY t, o"), &p).await.map_err(db)?;
            add("reference", &rs);
        }
        // the page: versions are known from the rows; details are judged only for its versions
        let mut all: Vec<i64> = rows.iter().map(|(t, _, _)| *t).collect();
        all.sort_unstable();
        all.dedup();
        if newest_first {
            all.reverse();
        }
        let start = match after {
            Some(a) => all.iter().position(|t| if newest_first { *t < a } else { *t > a }).unwrap_or(all.len()),
            None => 0,
        };
        let window: Vec<i64> = all[start..].iter().take(limit).copied().collect();
        let next = if start + window.len() < all.len() { window.last().copied() } else { None };
        let in_window: BTreeSet<i64> = window.iter().copied().collect();
        // what the caller may see of each change; other ends are checked up to a bound per page,
        // the rest count as not readable (the change shows as `hidden`)
        let mut other_readable: BTreeMap<Uuid, bool> = BTreeMap::new();
        let mut by_txn: BTreeMap<i64, BTreeSet<&'static str>> = window.iter().map(|t| (*t, BTreeSet::new())).collect();
        // a version with nothing of the object's own but its history line: a part of it changed
        // (a change of a part versions its wholes)
        let own: BTreeSet<i64> = rows.iter().filter(|(_, k, _)| !k.is_empty()).map(|(t, _, _)| *t).collect();
        for t in &window {
            if !own.contains(t) {
                by_txn.entry(*t).or_default().insert("part");
            }
        }
        for (t, kind, detail) in rows {
            if !in_window.contains(&t) {
                continue;
            }
            let visible = match kind {
                "created" | "state" | "frozen" => whole,
                "content" => content_visible,
                "migration" => !readable.is_empty(),
                "type" | "attributes" => detail
                    .as_ref()
                    .map(|t| self.model.table_types(&[t.clone()].into_iter().collect()).iter().any(|x| readable.contains(x)))
                    .unwrap_or(false),
                "text" => detail.as_ref().and_then(|tt| self.model.text_type(tt)).map(|d| readable.contains(&d.owner)).unwrap_or(false),
                // the reference row does not name its declaring part: a caller lacking `history`
                // on a part it reads sees no link changes in detail
                "reference" if partial_history => false,
                "reference" => match detail.as_ref().and_then(|o| o.parse::<Uuid>().ok()) {
                    Some(o) => match other_readable.get(&o) {
                        Some(b) => *b,
                        None if other_readable.len() >= VERSIONS_OTHER_ENDS => false,
                        None => {
                            // a target deleted since counts as it could be read before
                            let b = self.readable_or_was(c, ctx, o).await?;
                            other_readable.insert(o, b);
                            b
                        }
                    },
                    None => false,
                },
                _ => false,
            };
            if visible && !kind.is_empty() {
                by_txn.entry(t).or_default().insert(kind);
            }
        }
        let meta: BTreeMap<i64, (chrono::DateTime<chrono::Utc>, Option<Uuid>)> = c
            .query("SELECT id, at, account FROM txn WHERE tenant_id=$1 AND id = ANY($2)", &[&ctx.tenant, &window])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get::<_, i64>(0), (r.get(1), r.get(2))))
            .collect();
        let out = window
            .iter()
            .filter_map(|t| {
                let kinds = by_txn.get(t)?;
                let (at, account) = meta.get(t)?;
                Some(if kinds.is_empty() {
                    serde_json::json!({"version": t, "at": at, "kinds": ["hidden"]})
                } else if Some(*t) == created_txn && !whole {
                    // who created the object is a detail of the whole object, also when the
                    // creation shows through a part the caller reads
                    serde_json::json!({"version": t, "at": at, "kinds": kinds})
                } else {
                    serde_json::json!({"version": t, "at": at, "account": account, "kinds": kinds})
                })
            })
            .collect();
        Ok((out, next))
    }

    /// Objects at the named end of an object.
    pub async fn ends(&self, ctx: &Ctx, id: Uuid, end: &str, limit: i64, offset: i64, lang: &str) -> Result<Vec<Summary>> {
        Ok(self.ends_page(ctx, id, end, limit, offset, lang).await?.0)
    }

    /// One page of an end and the offset of the next page (`None` at the real end). Unreadable
    /// targets are left out after paging, so a short or empty page is not the end; the offset
    /// counts the links read, readable or not.
    pub async fn ends_page(
        &self,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        limit: i64,
        offset: i64,
        lang: &str,
    ) -> Result<(Vec<Summary>, Option<i64>)> {
        self.ends_page_at(ctx, id, end, None, limit, offset, lang).await
    }

    /// [`Store::ends_page`] at version `at` of the object (a datum end only): the links of
    /// then, each object in its state then. A datum end of a frozen object always shows its
    /// objects as they were when it was frozen. Such entries carry `at`.
    #[allow(clippy::too_many_arguments)]
    pub async fn ends_page_at(
        &self,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        at: Option<i64>,
        limit: i64,
        offset: i64,
        lang: &str,
    ) -> Result<(Vec<Summary>, Option<i64>)> {
        self.ends_page_q(ctx, id, end, at, limit, offset, None, false, lang).await
    }

    /// [`Store::ends_page_at`] with the search slot `q` (and `prefix`): only links to objects
    /// the full-text search finds in their current state (also at a version), paged the same way
    /// (the offset counts the links found).
    #[allow(clippy::too_many_arguments)]
    pub async fn ends_page_q(
        &self,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        at: Option<i64>,
        limit: i64,
        offset: i64,
        q: Option<&str>,
        prefix: bool,
        lang: &str,
    ) -> Result<(Vec<Summary>, Option<i64>)> {
        let text = {
            let c = self.client().await?;
            self.text_match(&**c, ctx, q, prefix).await?
        };
        let (out, next, _) = self.ends_rows(ctx, id, end, at, limit, offset, None, text.as_ref(), lang).await?;
        Ok((out, next))
    }

    /// One page of an end (its current links, as [`Store::ends_page`]), with `after` by key:
    /// the links after that position in the order of the end (`offset` counts from there). Also
    /// answers the links read with their positions, unreadable ones included: a page that is short
    /// because unreadable objects were left out is not the end.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn ends_after(
        &self,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        limit: i64,
        offset: i64,
        after: Option<LinkPos>,
        lang: &str,
    ) -> Result<(Vec<Summary>, Vec<(Uuid, LinkPos)>)> {
        let (out, _, read) = self.ends_rows(ctx, id, end, None, limit, offset, after, None, lang).await?;
        Ok((out, read))
    }

    /// The rows behind [`Store::ends_page_q`] and [`Store::ends_after`]: the readable entries,
    /// the offset of the next page and the links read with their positions.
    #[allow(clippy::too_many_arguments)]
    async fn ends_rows(
        &self,
        ctx: &Ctx,
        id: Uuid,
        end: &str,
        at: Option<i64>,
        limit: i64,
        offset: i64,
        after: Option<LinkPos>,
        text: Option<&crate::search::TextMatch>,
        lang: &str,
    ) -> Result<(Vec<Summary>, Option<i64>, Vec<(Uuid, LinkPos)>)> {
        let c = self.client().await?;
        let v = self.view(&**c, ctx, id, None, lang).await?;
        let (at, mode) = match at {
            Some(a) => {
                let (_, _, pinned) = self.end_at(&**c, ctx, id, end, a).await?;
                (Some(a), if pinned { AtMode::Via } else { AtMode::History })
            }
            // nothing at a datum end of a frozen object changes, but the objects there do
            None => match v.frozen_version {
                Some(fv) if self.is_datum_end(&**c, ctx, id, end).await? => (Some(fv), AtMode::Via),
                _ => (None, AtMode::Via),
            },
        };
        // one more row than asked tells whether there is a next page
        let mut rows = self
            .end_rows_text(&**c, ctx, id, end, at, limit + 1, offset, text, after, at.is_some() && mode == AtMode::Via)
            .await?
            .ok_or_else(|| BaseError::invalid("reference.unknown_end", "the object has no such end").with("end", end))?;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            Some(offset + limit)
        } else {
            None
        };
        let mut out = vec![];
        // the state of each entry at `at`, for the whole page at once
        let ids: Vec<Uuid> = rows.iter().map(|(o, _, _)| *o).collect();
        let read: Vec<(Uuid, LinkPos)> = rows.iter().map(|(_, l, p)| (*l, *p)).collect();
        let states = match at {
            Some(a) => {
                let seq = commit_seq(&**c, ctx.tenant, a).await?;
                self.states_at_seq(&**c, ctx.tenant, &ids, a, seq).await?
            }
            None => BTreeMap::new(),
        };
        // the current placements of the whole page in one query
        let pre = states_of(&**c, ctx.tenant, &ids).await?;
        for (other, link, _) in rows {
            let s = match at {
                None => self.summary_pre(&**c, ctx, other, lang, Some(&pre)).await?,
                Some(a) => self.summary_at(&**c, ctx, other, a, states.get(&other).copied().unwrap_or(a), mode, lang, Some(&pre)).await?,
            };
            if let Some(mut s) = s {
                s.link = Some(link);
                out.push(s);
            }
        }
        Ok((out, next, read))
    }

    fn filter_param(&self, t: &str, attr: &str, raw: &str) -> Result<Param> {
        let def = self.model.require_type(t)?;
        let a = def.attributes.iter().find(|a| a.name == attr).ok_or_else(|| {
            BaseError::invalid("attribute.unknown", "the type itself does not define this attribute")
                .with("type", t)
                .with("attribute", attr)
        })?;
        if a.list || Col::of(&a.vt) == Col::Json {
            return Err(
                BaseError::invalid("list.unsupported_attribute", "lists and structured values cannot be filtered").with("attribute", attr)
            );
        }
        let json: Value = match a.vt {
            ValueType::Int => raw.parse::<i64>().map(Value::from).map_err(|_| BaseError::invalid("value.invalid", "integer expected"))?,
            ValueType::Boolean => Value::Bool(raw == "true"),
            _ => Value::String(raw.to_string()),
        };
        let mut a2 = a.clone();
        a2.required = true;
        let v = to_val(&a2, &json)?;
        Ok(param(&v, Col::of(&a.vt), false))
    }

    /// Objects of a type (with subtypes' objects included through the shared table), filtered by
    /// one attribute of the type itself, ordered by that attribute.
    pub async fn list(&self, ctx: &Ctx, t: &str, q: &ListQuery, lang: &str) -> Result<Vec<Summary>> {
        if let Some(w) = q.where_.as_deref().filter(|w| !w.trim().is_empty()) {
            if q.desc || q.offset.is_some() || (q.attr.is_none() != (q.eq.is_none() && q.from.is_none() && q.to.is_none())) {
                return Err(BaseError::invalid("list.where_combined", "`where` is ordered by id and pages with `after`")
                    .hint("put the conditions on attributes into `where` and page with `after` and `limit`"));
            }
            let def = self.model.require_type(t)?;
            let c = self.client().await?;
            let text = self.text_match(&**c, ctx, q.q.as_deref(), q.prefix).await?;
            // a named filter alone is checked as in the catalog (it may follow references)
            let w = w.trim();
            // `attr` with `eq`, `from`, `to` joins the filter: one query for a period and a filter
            // (`attr` alone would order, and `where` is ordered by id)
            let mut combined = String::new();
            if let Some(a) = &q.attr {
                let Some(ad) = def.attributes.iter().find(|x| &x.name == a) else {
                    return Err(BaseError::invalid("attribute.unknown", "the type itself does not define this attribute")
                        .with("attribute", a.clone()));
                };
                // the literal follows the attribute's value type: a number only as digits (no NaN,
                // inf or exponent, which the filter would read as names), a boolean bare, everything
                // else quoted
                let lit = |v: &str| -> Result<String> {
                    self.filter_param(t, a, v)?;
                    let bad = |d: &str| {
                        BaseError::invalid("value.invalid", d.to_string()).with("attribute", a.clone()).with("value", v.to_string())
                    };
                    let digits = |x: &str, frac: bool| {
                        let x = x.strip_prefix('-').unwrap_or(x);
                        let (i, f) = match x.split_once('.') {
                            Some((i, f)) if frac => (i, Some(f)),
                            Some(_) => return false,
                            None => (x, None),
                        };
                        !i.is_empty()
                            && i.bytes().all(|b| b.is_ascii_digit())
                            && f.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
                    };
                    match ad.vt {
                        i3cm_core::catalog::ValueType::Int if digits(v, false) => Ok(v.to_string()),
                        i3cm_core::catalog::ValueType::Int => Err(bad("integer expected")),
                        i3cm_core::catalog::ValueType::Decimal { .. } if digits(v, true) => Ok(v.to_string()),
                        i3cm_core::catalog::ValueType::Decimal { .. } => Err(bad("decimal number expected")),
                        i3cm_core::catalog::ValueType::Boolean if v == "true" || v == "false" => Ok(v.to_string()),
                        i3cm_core::catalog::ValueType::Boolean => Err(bad("true or false expected")),
                        _ => Ok(format!("'{}'", v.replace('\\', "\\\\").replace('\'', "\\'"))),
                    }
                };
                let mut parts = vec![format!("({w})")];
                if let Some(eq) = &q.eq {
                    parts.push(format!("{a} = {}", lit(eq)?));
                }
                if let Some(f) = &q.from {
                    parts.push(format!("{a} >= {}", lit(f)?));
                }
                if let Some(to) = &q.to {
                    parts.push(format!("{a} <= {}", lit(to)?));
                }
                combined = parts.join(" and ");
            }
            let w = if combined.is_empty() { w } else { combined.as_str() };
            let (views, _) =
                self.query_origin(&c, ctx, t, w, query_origin_of(w), q.after, q.limit.unwrap_or(100), text.as_ref(), lang).await?;
            // without seat groups: left out of the page (which may then hold fewer)
            let mut seat_groups = BTreeSet::new();
            if q.seats == Some(false) && self.lists_groups(t) {
                for v in &views {
                    if self.is_seat_group(&**c, ctx.tenant, v.id).await? {
                        seat_groups.insert(v.id);
                    }
                }
            }
            return Ok(views
                .into_iter()
                .filter(|v| !v.deleted && !seat_groups.contains(&v.id))
                .map(|v| Summary {
                    id: v.id,
                    display_name: self.main_type(&v.types).map(|x| x.display_name.clone()).unwrap_or_default(),
                    types: v.types.iter().map(|x| x.type_name.clone()).collect(),
                    link: None,
                    value: None,
                    at: None,
                })
                .collect());
        }
        let def = self.model.require_type(t)?;
        let access = self.access(ctx, Art::Read, t)?;
        if access.is_empty() {
            return Ok(vec![]);
        }
        let tb = type_table(def);
        let c = self.client().await?;
        let text = self.text_match(&**c, ctx, q.q.as_deref(), q.prefix).await?;
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let mut conds = vec![];
        if let Some(m) = &text {
            conds.push(self.text_match_cond(ctx, m, "x.object_id", &mut params)?);
        }
        if q.seats == Some(false) && self.lists_groups(t) {
            let gt = type_table(self.model.require_type(crate::order::GROUP)?);
            conds.push(format!(
                "NOT EXISTS (SELECT 1 FROM {gt} g WHERE g.tenant_id=x.tenant_id AND g.object_id=x.object_id AND g.valid_to IS NULL AND g.{} IS NOT NULL)",
                col(i3cm_core::catalog::GROUP_SEAT_ATTR)
            ));
        }
        let order_col = match &q.attr {
            Some(a) => {
                let c = col(a);
                if !def.attributes.iter().any(|x| &x.name == a) {
                    return Err(BaseError::invalid("attribute.unknown", "the type itself does not define this attribute")
                        .with("attribute", a.clone()));
                }
                if let Some(eq) = &q.eq {
                    params.push(self.filter_param(t, a, eq)?);
                    conds.push(format!("x.{c} = ${}", params.len()));
                }
                if let Some(f) = &q.from {
                    params.push(self.filter_param(t, a, f)?);
                    conds.push(format!("x.{c} >= ${}", params.len()));
                }
                if let Some(to) = &q.to {
                    params.push(self.filter_param(t, a, to)?);
                    conds.push(format!("x.{c} <= ${}", params.len()));
                }
                c
            }
            // default order: the object id (stable, and the room index serves keyset paging)
            None => "object_id".to_string(),
        };
        let (dir, cmp) = if q.desc { ("DESC", "<") } else { ("ASC", ">") };
        if let Some(after) = q.after {
            params.push(Box::new(after));
            if order_col == "object_id" {
                conds.push(format!("x.object_id {cmp} ${}", params.len()));
            } else {
                conds.push(format!(
                    "(x.{order_col}, x.object_id) {cmp} (SELECT y.{order_col}, y.object_id FROM {tb} y WHERE y.tenant_id=$1 AND y.object_id=${} AND y.valid_to IS NULL)",
                    params.len()
                ));
            }
        }
        let limit = q.limit.unwrap_or(100).clamp(1, 1000);
        let offset = if q.after.is_some() { 0 } else { q.offset.unwrap_or(0).max(0) };
        let where_extra: String = conds.iter().map(|c| format!(" AND {c}")).collect();
        let value_sel = match &q.attr {
            Some(a) => format!("to_jsonb(x.{})", col(a)),
            None => "NULL::jsonb".to_string(),
        };
        // one branch per part of the access (rooms; each rights path), merged by UNION: no OR
        // in a single query, so every branch is driven by its own index
        let branches = self.rights_branches(&access, ctx, &mut params)?;
        let branch = |cond: &str, lim: i64| {
            format!(
                "SELECT x.object_id, {value_sel} AS v, x.{order_col} AS k FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL{where_extra} AND {cond} ORDER BY x.{order_col} {dir}, x.object_id {dir} LIMIT {lim}"
            )
        };
        let sql = if branches.len() == 1 {
            format!("SELECT object_id, v FROM ({}) u", branch(&branches[0], limit + offset))
                + &format!(" ORDER BY k {dir}, object_id {dir} LIMIT {limit} OFFSET {offset}")
        } else {
            let parts: Vec<String> = branches.iter().map(|b| format!("({})", branch(b, limit + offset))).collect();
            format!(
                "SELECT object_id, v FROM ({}) u ORDER BY k {dir}, object_id {dir} LIMIT {limit} OFFSET {offset}",
                parts.join(" UNION ")
            )
        };
        trip();
        let rows = c.query(&sql, &refs(&params)).await.map_err(db)?;
        let ids: Vec<Uuid> = rows.iter().map(|r| r.get(0)).collect();
        // the attributes of the whole page in one query (display names)
        let mut attrs_of = self.rows_json(&**c, ctx.tenant, &ids, t).await?;
        // attributes of guaranteed hosts (`@requires`, `@imprintsOn`) for name rules, where the
        // caller may read that part of the object
        let hosts: Vec<String> =
            self.model.path_types(t).into_iter().map(|d| d.name.clone()).filter(|h| h != t && !self.model.is_a(t, h)).collect();
        // (one query per host for the page, the rights on the host part included)
        let mut host_attrs: Vec<AttrsById> = vec![];
        for h in &hosts {
            host_attrs.push(self.rows_json_readable(&**c, ctx, &ids, h).await?);
        }
        let mut out = vec![];
        for r in rows {
            let id: Uuid = r.get(0);
            let value: Option<Value> = r.get(1);
            let mut attrs = attrs_of.remove(&id).unwrap_or_default();
            for m in &mut host_attrs {
                if let Some(x) = m.remove(&id) {
                    for (k, v) in x {
                        attrs.entry(k).or_insert(v);
                    }
                }
            }
            self.fill_missing(t, &mut attrs);
            // host attributes the caller may not read render empty, like unset ones
            for h in &hosts {
                self.fill_missing(h, &mut attrs);
            }
            let (n, _) = self.i18n.names(lang, t, &attrs);
            out.push(Summary { id, display_name: n, types: vec![t.to_string()], link: None, value, at: None });
        }
        Ok(out)
    }

    /// Counts per year, month or day of a date or date-time attribute (date navigation).
    pub async fn group_counts(&self, ctx: &Ctx, t: &str, attr: &str, unit: &str, q: &ListQuery) -> Result<Vec<Value>> {
        let def = self.model.require_type(t)?;
        let a = def.attributes.iter().find(|x| x.name == attr).ok_or_else(|| {
            BaseError::invalid("attribute.unknown", "the type itself does not define this attribute").with("attribute", attr)
        })?;
        if !matches!(a.vt, ValueType::Date | ValueType::Datetime) || a.list {
            return Err(
                BaseError::invalid("group.unsupported_attribute", "grouping needs a date or date-time attribute").with("attribute", attr)
            );
        }
        let unit = match unit {
            "year" | "month" | "day" => unit,
            _ => return Err(BaseError::invalid("group.unit", "unit must be year, month or day").with("unit", unit)),
        };
        let access = self.access(ctx, Art::Read, t)?;
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let rights = self.rights_clause(&access, ctx, &mut params)?;
        let mut conds = vec![rights];
        if let Some(f) = &q.from {
            params.push(self.filter_param(t, attr, f)?);
            conds.push(format!("x.{} >= ${}", col(attr), params.len()));
        }
        if let Some(to) = &q.to {
            params.push(self.filter_param(t, attr, to)?);
            conds.push(format!("x.{} <= ${}", col(attr), params.len()));
        }
        let where_extra = if conds.is_empty() { String::new() } else { format!(" AND {}", conds.join(" AND ")) };
        let sql = format!(
            "SELECT to_char(date_trunc('{unit}', x.{c}), '{fmt}') AS k, count(*) FROM {tb} x \
             JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND x.{c} IS NOT NULL{where_extra} GROUP BY 1 ORDER BY 1",
            c = col(attr),
            tb = type_table(def),
            fmt = match unit {
                "year" => "YYYY",
                "month" => "YYYY-MM",
                _ => "YYYY-MM-DD",
            }
        );
        let c = self.client().await?;
        Ok(c.query(&sql, &refs(&params))
            .await
            .map_err(db)?
            .iter()
            .map(|r| serde_json::json!({"key": r.get::<_, String>(0), "count": r.get::<_, i64>(1)}))
            .collect())
    }

    /// Groups of `me`, resolved through subgroups.
    pub async fn my_groups(&self, ctx: &Ctx, lang: &str) -> Result<Vec<Summary>> {
        let c = self.client().await?;
        let mut out = vec![];
        for g in ctx.subject.carriers.iter().filter(|x| **x != ctx.me()) {
            if let Some(s) = self.summary(&**c, ctx, *g, lang).await? {
                out.push(s);
            } else {
                out.push(Summary {
                    id: *g,
                    display_name: String::new(),
                    types: vec!["base:Group".into()],
                    link: None,
                    value: None,
                    at: None,
                });
            }
        }
        Ok(out)
    }

    /// Members of a group; with `transitive` also members of subgroups.
    pub async fn members(&self, ctx: &Ctx, group: Uuid, transitive: bool, lang: &str) -> Result<Vec<Summary>> {
        let c = self.client().await?;
        self.view(&**c, ctx, group, None, lang).await?;
        let gt = ref_table(self.model.ref_def("base:GroupMembership.group").unwrap());
        let mt = ref_table(self.model.ref_def("base:GroupMembership.member").unwrap());
        let live = "JOIN object_state s ON s.tenant_id=g.tenant_id AND s.object_id=g.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL";
        let sql = if transitive {
            format!(
                "WITH RECURSIVE c(id) AS (SELECT m.b_id FROM {gt} g {live} JOIN {mt} m ON m.tenant_id=g.tenant_id AND m.a_id=g.a_id AND m.valid_to IS NULL WHERE g.tenant_id=$1 AND g.b_id=$2 AND g.valid_to IS NULL \
                 UNION SELECT m.b_id FROM c JOIN {gt} g ON g.tenant_id=$1 AND g.b_id=c.id AND g.valid_to IS NULL {live} JOIN {mt} m ON m.tenant_id=g.tenant_id AND m.a_id=g.a_id AND m.valid_to IS NULL) SELECT id FROM c"
            )
        } else {
            format!(
                "SELECT m.b_id FROM {gt} g {live} JOIN {mt} m ON m.tenant_id=g.tenant_id AND m.a_id=g.a_id AND m.valid_to IS NULL WHERE g.tenant_id=$1 AND g.b_id=$2 AND g.valid_to IS NULL"
            )
        };
        let mut out = vec![];
        for r in c.query(&sql, &[&ctx.tenant, &group]).await.map_err(db)? {
            if let Some(s) = self.summary(&**c, ctx, r.get(0), lang).await? {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub async fn room_children(&self, ctx: &Ctx, room: Uuid, lang: &str) -> Result<Vec<Summary>> {
        let c = self.client().await?;
        let mut out = vec![];
        let kids: Vec<Uuid> = c
            .query("SELECT room_id FROM room_anc WHERE tenant_id=$1 AND anc_id=$2 AND depth=1 ORDER BY room_id", &[&ctx.tenant, &room])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for k in kids {
            if let Some(s) = self.summary(&**c, ctx, k, lang).await? {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub async fn room_objects(&self, ctx: &Ctx, room: Uuid, limit: i64, offset: i64, lang: &str) -> Result<Vec<Summary>> {
        Ok(self.room_objects_page(ctx, room, limit, offset, lang).await?.0)
    }

    /// One page of the objects in a room and the offset of the next page (`None` at the real
    /// end). Unreadable objects are left out after paging, so a short or empty page is not the
    /// end; the offset counts the objects read, readable or not.
    pub async fn room_objects_page(
        &self,
        ctx: &Ctx,
        room: Uuid,
        limit: i64,
        offset: i64,
        lang: &str,
    ) -> Result<(Vec<Summary>, Option<i64>)> {
        self.room_objects_page_q(ctx, room, limit, offset, None, false, lang).await
    }

    /// [`Store::room_objects_page`] with the search slot `q` (and `prefix`): only objects the
    /// full-text search finds, in the same order and paging (the offset counts the objects
    /// found).
    #[allow(clippy::too_many_arguments)]
    pub async fn room_objects_page_q(
        &self,
        ctx: &Ctx,
        room: Uuid,
        limit: i64,
        offset: i64,
        q: Option<&str>,
        prefix: bool,
        lang: &str,
    ) -> Result<(Vec<Summary>, Option<i64>)> {
        let c = self.client().await?;
        let text = self.text_match(&**c, ctx, q, prefix).await?;
        // one more row than asked tells whether there is a next page
        let ask = limit + 1;
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(room), Box::new(ask), Box::new(offset)];
        let matched = match &text {
            Some(m) => format!(" AND {}", self.text_match_cond(ctx, m, "p.object_id", &mut params)?),
            None => String::new(),
        };
        let rows = c
            .query(
                // each object once: its earliest placement in the room (in the order of the index)
                &format!(
                    "SELECT p.object_id FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL{matched} \
                     AND NOT EXISTS (SELECT 1 FROM object_room q WHERE q.tenant_id=p.tenant_id AND q.object_id=p.object_id AND q.room_id=p.room_id AND q.valid_to IS NULL AND (q.valid_from, q.origin) < (p.valid_from, p.origin)) \
                     ORDER BY p.valid_from, p.object_id LIMIT $3 OFFSET $4"
                ),
                &refs(&params),
            )
            .await
            .map_err(db)?;
        let next = if rows.len() as i64 > limit { Some(offset + limit) } else { None };
        let ids: Vec<Uuid> = rows.iter().take(limit as usize).map(|r| r.get(0)).collect();
        // the placements of the whole page in one query
        let pre = states_of(&**c, ctx.tenant, &ids).await?;
        let mut out = vec![];
        for id in ids {
            if let Some(s) = self.summary_pre(&**c, ctx, id, lang, Some(&pre)).await? {
                out.push(s);
            }
        }
        Ok((out, next))
    }

    pub async fn room_path(&self, ctx: &Ctx, room: Uuid, lang: &str) -> Result<Vec<Summary>> {
        let c = self.client().await?;
        // the room itself must be readable; ancestors the caller cannot read are left out
        if self.summary(&**c, ctx, room, lang).await?.is_none() {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", room.to_string()));
        }
        let mut out = vec![];
        for r in anc_path(&**c, ctx.tenant, room).await? {
            if let Some(s) = self.summary(&**c, ctx, r, lang).await? {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub async fn module_rooms(&self, ctx: &Ctx) -> Result<BTreeMap<String, Uuid>> {
        let c = self.client().await?;
        let mut out: BTreeMap<String, Uuid> = c
            .query("SELECT name, room_id FROM module_room WHERE tenant_id=$1", &[&ctx.tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        out.insert("root".into(), ctx.root);
        Ok(out)
    }

    pub(crate) async fn type_with<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        pick: impl Fn(&str) -> bool,
    ) -> Result<(String, Vec<Vec<Uuid>>, i64)> {
        let gone = || BaseError::not_found("object.not_found", "object not found").with("id", id.to_string());
        let st = state_of(c, ctx.tenant, id, None).await?.ok_or_else(gone)?;
        if st.deleted.is_some() {
            return Err(gone());
        }
        let set = types_of(c, ctx.tenant, id, None).await?;
        let tables = self.model.table_types(&set.keys().cloned().collect());
        let t = tables
            .into_iter()
            .find(|t| pick(t))
            .ok_or_else(|| BaseError::invalid("type.no_such_part", "the object has no type allowing this"))?;
        Ok((t, st.places, 0))
    }

    /// [`Store::type_with`] read first: to a caller who cannot read the object (a hidden one
    /// included, unless the caller may hide it) it does not exist, `object.not_found` as for an
    /// unknown id, before its parts (`type.no_such_part`) or the caller's rights are told; the
    /// same contract as orders ([`crate::order`]). The kernel reads everything.
    pub(crate) async fn type_seen<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        pick: impl Fn(&str) -> bool,
    ) -> Result<(String, Vec<Vec<Uuid>>, i64)> {
        // the same rule as orders ([`crate::order::check_visible`]): readable, a group,
        // membership or assignment the caller may grant, or readable as if its modules were active
        if !ctx.subject.kernel() && !crate::order::seen_by(self, c, ctx, id).await? {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        self.type_with(c, ctx, id, pick).await
    }

    /// The object is readable for the caller ([`Store::type_seen`]), has the type part picked by
    /// `pick`, and the caller may write that part; else the answer a caller without rights gets.
    pub(crate) async fn may_write_part<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, pick: impl Fn(&str) -> bool) -> Result<()> {
        let (t, path, _) = self.type_seen(c, ctx, id, pick).await?;
        if !self.may_obj(c, ctx, Art::Write, &t, &path, id).await? {
            let e = BaseError::not_found("rights.denied", "not allowed or not found").with("art", "write").with("type", t);
            return Err(crate::order::protected_refusal(e, ctx.subject.take_protect_hit()));
        }
        Ok(())
    }

    /// Store binary content (new version).
    pub async fn put_content(&self, ctx: &Ctx, id: Uuid, data: &[u8], media_type: &str, filename: Option<&str>) -> Result<i64> {
        // an order like any other write: rights checked there, hooks of module code run; the
        // rights are checked once before, so neither bytes are stored nor hooks asked for a
        // caller who may not write
        let sha = {
            let c = self.client().await?;
            self.may_write_part(&**c, ctx, id, |t| self.model.type_def(t).map(|d| d.content.is_some()).unwrap_or(false)).await?;
            self.stage_bytes(&**c, data).await?
        };
        let (sha, staged) = sha;
        let op = Op::SetContent {
            id: id.to_string(),
            sha256: sha,
            media_type: media_type.to_string(),
            size: data.len() as i64,
            filename: filename.map(Into::into),
            staged: staged.clone(),
        };
        let mut c = ctx.clone();
        let res = self.execute(&mut c, &Order { dry_run: false, ops: vec![op], ..Default::default() }).await;
        if res.is_err()
            && let (Some(st), Some(fs)) = (staged, self.files_opt())
        {
            fs.remove_staging(&st);
        }
        Ok(res?.txn)
    }

    /// Content of an object with where its bytes are (file store or database), for streaming.
    pub async fn content_info(&self, ctx: &Ctx, id: Uuid) -> Result<crate::uploads::ContentInfo> {
        let c = self.client().await?;
        let (t, path, _) = self.type_seen(&**c, ctx, id, |t| self.model.type_def(t).map(|d| d.content.is_some()).unwrap_or(false)).await?;
        if !self.may_obj(&**c, ctx, Art::Read, &t, &path, id).await? {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
        }
        let r = c
            .query_opt(
                "SELECT sha256, media_type, filename, size FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("content.none", "the object has no content"))?;
        let (sha, size): (String, i64) = (r.get(0), r.get(3));
        let body = self.body_of(&**c, ctx.tenant, &sha, size as u64).await?;
        Ok(crate::uploads::ContentInfo { body, media_type: r.get(1), filename: r.get(2), sha256: sha, size: size as u64 })
    }

    /// [`Store::content_info`] at version `at`, or through a frozen object (`via`), with the
    /// rights of [`Store::get_object_at`].
    pub async fn content_info_at(
        &self,
        ctx: &Ctx,
        id: Uuid,
        at: Option<i64>,
        via: Option<(Uuid, &str)>,
    ) -> Result<crate::uploads::ContentInfo> {
        if at.is_none() && via.is_none() {
            return self.content_info(ctx, id).await;
        }
        let c = self.client().await?;
        let (v, rv) = self.read_at(&**c, ctx, id, at, via, "en").await?;
        let none = || BaseError::not_found("content.none", "the object had no content in that version");
        if v.content.is_none() {
            return Err(none());
        }
        let r = c
            .query_opt(
                &format!(
                    "SELECT sha256, media_type, filename, size FROM content WHERE tenant_id=$1 AND object_id=$2 AND {}",
                    at_cond("", rv, 3)
                ),
                &[&ctx.tenant, &id, &rv],
            )
            .await
            .map_err(db)?
            .ok_or_else(none)?;
        let (sha, size): (String, i64) = (r.get(0), r.get(3));
        let body = self.body_of(&**c, ctx.tenant, &sha, size as u64).await?;
        Ok(crate::uploads::ContentInfo { body, media_type: r.get(1), filename: r.get(2), sha256: sha, size: size as u64 })
    }

    /// [`Store::get_text`] at version `at`, or through a frozen object (`via`), with the rights of
    /// [`Store::get_object_at`]. A derived text is read as it is now.
    pub async fn get_text_at(
        &self,
        ctx: &Ctx,
        id: Uuid,
        text_type: &str,
        at: Option<i64>,
        via: Option<(Uuid, &str)>,
    ) -> Result<(String, String)> {
        if at.is_none() && via.is_none() {
            return self.get_text(ctx, id, text_type).await;
        }
        let def = self.model.text_type(text_type).ok_or_else(|| BaseError::invalid("text.unknown_type", "unknown text type"))?.clone();
        let c = self.client().await?;
        let (v, rv) = self.read_at(&**c, ctx, id, at, via, "en").await?;
        let none = || BaseError::not_found("text.none", "the object had no such text in that version");
        if !v.texts.iter().any(|t| t == text_type) {
            return Err(none());
        }
        let rv = if def.derived { None } else { rv };
        let sql = format!(
            "SELECT content, media_type FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3 AND {}",
            at_cond("", rv, 4)
        );
        let r = match rv {
            None => c.query_opt(&sql, &[&ctx.tenant, &id, &text_type]).await,
            Some(x) => c.query_opt(&sql, &[&ctx.tenant, &id, &text_type, &x]).await,
        }
        .map_err(db)?
        .ok_or_else(none)?;
        Ok((r.get(0), r.get(1)))
    }

    /// Content of an object as bytes (read whole; streaming callers use `content_info`).
    pub async fn get_content(&self, ctx: &Ctx, id: Uuid) -> Result<(Vec<u8>, String, Option<String>)> {
        let info = self.content_info(ctx, id).await?;
        let data = match info.body {
            crate::uploads::ContentBody::Bytes(b) => b,
            crate::uploads::ContentBody::File { path, .. } => {
                tokio::fs::read(&path).await.map_err(|e| BaseError::internal(format!("file store: read: {e}")))?
            }
        };
        Ok((data, info.media_type, info.filename))
    }

    pub async fn put_text(&self, ctx: &Ctx, id: Uuid, text_type: &str, content: &str) -> Result<i64> {
        let def = self
            .model
            .text_type(text_type)
            .ok_or_else(|| BaseError::invalid("text.unknown_type", "unknown text type").with("textType", text_type))?;
        let owner = def.owner.clone();
        {
            let c = self.client().await?;
            self.may_write_part(&**c, ctx, id, |t| t == owner).await?;
        }
        let op = Op::SetText { id: id.to_string(), text_type: text_type.to_string(), content: content.to_string() };
        let mut c = ctx.clone();
        Ok(self.execute(&mut c, &Order { dry_run: false, ops: vec![op], ..Default::default() }).await?.txn)
    }

    /// End a text of an object (no current version afterwards; history kept); the same right
    /// as writing it.
    pub async fn delete_text(&self, ctx: &Ctx, id: Uuid, text_type: &str) -> Result<i64> {
        let def = self
            .model
            .text_type(text_type)
            .ok_or_else(|| BaseError::invalid("text.unknown_type", "unknown text type").with("textType", text_type))?;
        let owner = def.owner.clone();
        {
            let c = self.client().await?;
            self.may_write_part(&**c, ctx, id, |t| t == owner).await?;
        }
        let op = Op::Text { id: id.to_string(), text_type: text_type.to_string(), content: None };
        let mut c = ctx.clone();
        Ok(self.execute(&mut c, &Order { dry_run: false, ops: vec![op], ..Default::default() }).await?.txn)
    }

    pub async fn get_text(&self, ctx: &Ctx, id: Uuid, text_type: &str) -> Result<(String, String)> {
        let def = self.model.text_type(text_type).ok_or_else(|| BaseError::invalid("text.unknown_type", "unknown text type"))?.clone();
        let c = self.client().await?;
        let (t, path, _) = self.type_seen(&**c, ctx, id, |t| t == def.owner).await?;
        if !self.may_obj(&**c, ctx, Art::Read, &t, &path, id).await? {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
        }
        let r = c
            .query_opt(
                "SELECT content, media_type FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3 AND valid_to IS NULL",
                &[&ctx.tenant, &id, &text_type],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("text.none", "the object has no such text"))?;
        Ok((r.get(0), r.get(1)))
    }

    /// Assign a profile to a carrier (needs the right to grant rights).
    pub async fn assign(&self, ctx: &Ctx, profile: &str, carrier: Uuid) -> Result<Uuid> {
        self.assign_in(ctx, profile, carrier, None).await
    }

    /// Assign a profile to a carrier in a room: its rights act from that room down (none given:
    /// the root, each right at the fixed room the profile names). A shorthand for an order that
    /// creates a `base:Assignment` there: the same rights and limits apply.
    pub async fn assign_in(&self, ctx: &Ctx, profile: &str, carrier: Uuid, room: Option<Uuid>) -> Result<Uuid> {
        self.assign_masked(ctx, profile, carrier, room, None).await
    }

    /// Like [`Self::assign_in`], with a mask (`read`: of the profile's rights only `read` acts).
    pub async fn assign_masked(&self, ctx: &Ctx, profile: &str, carrier: Uuid, room: Option<Uuid>, mask: Option<&str>) -> Result<Uuid> {
        let at = room.unwrap_or(ctx.root);
        {
            let c = self.client().await?;
            let live_room = c
                .query_opt(
                    "SELECT 1 FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND type_name='base:Room' AND valid_to IS NULL AND deleted_at IS NULL",
                    &[&ctx.tenant, &at],
                )
                .await
                .map_err(db)?
                .is_some();
            if !live_room {
                return Err(BaseError::invalid("room.unknown", "unknown room").with("room", at.to_string()));
            }
            let set = types_of(&**c, ctx.tenant, carrier, None).await?;
            if !self.model.set_is_a(set.keys(), "base:Carrier") {
                return Err(BaseError::invalid("assignment.not_a_carrier", "profiles can only be assigned to groups and accounts"));
            }
        }
        // the root given by its id is the root
        let room = room.filter(|r| *r != ctx.root);
        let mut ops = crate::order::assignment_ops("assignment", profile, carrier, room);
        if let (Some(m), Some(crate::order::Op::Create { types, .. })) = (mask, ops.first_mut()) {
            for v in types.values_mut() {
                v.insert("mask".into(), serde_json::json!(m));
            }
        }
        let mut c = ctx.clone();
        let res = self.execute(&mut c, &Order { dry_run: false, ops, ..Default::default() }).await?;
        res.created.get("assignment").copied().ok_or_else(|| BaseError::internal("assignment not created"))
    }

    /// Current profile assignments (`carrier` filters); needs the right to grant rights at the
    /// root.
    pub async fn assignments(&self, ctx: &Ctx, carrier: Option<Uuid>) -> Result<Vec<Value>> {
        let root = [vec![ctx.root]];
        if !ctx.subject.may(Art::Grant, crate::order::ASSIGNMENT, &root) && !ctx.subject.may(Art::Grant, GROUP_MEMBERSHIP, &root) {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
        }
        let c = self.client().await?;
        // with `mask` (`read`, or null), `origin` (`""` for an ordinary assignment) and
        // `movedFrom` (the room of the assignment a carrier's move replaced, or null)
        let at = crate::schema::type_table(self.model.require_type(crate::order::ASSIGNMENT)?);
        Ok(c.query(
            &format!(
                "SELECT g.assignment_id, g.profile, g.holder, g.room_id, g.profile_rooms, coalesce(a.\"mask\", ''), coalesce(a.\"origin\", ''), a.\"movedFrom\" FROM room_grant g \
                 LEFT JOIN {at} a ON a.tenant_id=g.tenant_id AND a.object_id=g.assignment_id AND a.valid_to IS NULL \
                 WHERE g.tenant_id=$1 AND ($2::uuid IS NULL OR g.holder=$2) ORDER BY g.profile, g.holder, g.assignment_id"
            ),
            &[&ctx.tenant, &carrier],
        )
        .await
        .map_err(db)?
        .iter()
        .map(|r| {
            let mask: String = r.get(5);
            serde_json::json!({"id": r.get::<_, Uuid>(0), "profile": r.get::<_, String>(1), "carrier": r.get::<_, Uuid>(2), "room": r.get::<_, Uuid>(3), "profileRooms": r.get::<_, bool>(4),
                "mask": if mask.is_empty() { serde_json::Value::Null } else { serde_json::json!(mask) }, "origin": r.get::<_, String>(6), "movedFrom": r.get::<_, Option<String>>(7)})
        })
        .collect())
    }

    /// End a profile assignment: a shorthand for an order that deletes the `base:Assignment` (the
    /// limits of granting apply); refused when it would leave the tenant without an administrator.
    pub async fn unassign(&self, ctx: &Ctx, id: Uuid) -> Result<i64> {
        let known = {
            let c = self.client().await?;
            c.query_opt("SELECT 1 FROM room_grant WHERE tenant_id=$1 AND assignment_id=$2", &[&ctx.tenant, &id])
                .await
                .map_err(db)?
                .is_some()
        };
        if !known {
            return Err(BaseError::not_found("assignment.not_found", "no current assignment with this id").with("id", id.to_string()));
        }
        let mut c = ctx.clone();
        Ok(self.execute(&mut c, &Order { dry_run: false, ops: vec![Op::Delete { id: id.to_string() }], ..Default::default() }).await?.txn)
    }

    pub async fn profiles(&self, ctx: &Ctx) -> Result<Vec<Value>> {
        let c = self.client().await?;
        Ok(c.query(
            "SELECT r.name, r.guardian, coalesce((SELECT array_agg(includes) FROM profile_include i WHERE i.tenant_id=r.tenant_id AND i.profile=r.name), '{}') FROM profile r WHERE tenant_id=$1 ORDER BY 1",
            &[&ctx.tenant],
        )
        .await
        .map_err(db)?
        .iter()
        .map(|r| {
            let name: String = r.get(0);
            // who the profile is meant for, as its module declares it (`person` when not given)
            let assign = self.model.profiles().find(|p| p.name == name).map(|p| p.assign().to_string()).unwrap_or_else(|| "person".into());
            serde_json::json!({"name": name, "guardian": r.get::<_, bool>(1), "includes": r.get::<_, Vec<String>>(2), "assign": assign})
        })
        .collect())
    }
}

/// The reference end `end` of an object with these types: exactly one reference may match
/// (narrowed by `reference` when given), otherwise the end is unknown or ambiguous. Several
/// match: for module code (`prefer`, the module whose code writes) the end of the module's own
/// types, else the base's, as a read resolves it ([`i3cm_core::Model::read_end`]).
pub(crate) fn end_step<'a>(
    m: &i3cm_core::Model,
    types: impl Iterator<Item = &'a String>,
    end: &str,
    reference: Option<&str>,
    prefer: Option<&str>,
) -> Result<i3cm_core::paths::Step> {
    let mut found: Vec<i3cm_core::paths::Step> = vec![];
    let mut ambiguous = false;
    for t in types {
        match i3cm_core::paths::step_for(m, t, end, prefer) {
            Ok(st) => {
                if reference.is_some_and(|r| r != st.reference) {
                    continue;
                }
                if !found.iter().any(|f| f.reference == st.reference && f.from_holder == st.from_holder) {
                    found.push(st);
                }
            }
            Err(e) if e.error_id == "path.ambiguous" => ambiguous = true,
            Err(_) => {}
        }
    }
    // an end of a module named like an end of `base:clonedFrom`: a type of the object found it, so
    // the object carries the module's type, and its end hides the kernel's (as
    // `Model::end_by_name`)
    if found.len() > 1 && found.iter().any(|f| f.reference == i3cm_core::catalog::CLONED_FROM) {
        found.retain(|f| f.reference != i3cm_core::catalog::CLONED_FROM);
    }
    // a room that is also a folder: `parent` and `children` stay the room's ends, as before rooms
    // could be folders (the kernel keeps the folder's parent equal to the room's); the folder
    // routes name the folder's reference themselves
    if found.len() > 1 && found.iter().any(|f| f.reference == i3cm_core::catalog::ROOM_PARENT) {
        found.retain(|f| f.reference != i3cm_core::catalog::FOLDER_PARENT);
    }
    if found.len() > 1
        && let Some(ns) = prefer
    {
        let at = |st: &i3cm_core::paths::Step| {
            m.ref_def(&st.reference).map(|d| if st.from_holder { d.holder.type_name.clone() } else { d.target.type_name.clone() })
        };
        let typed: Vec<(i3cm_core::paths::Step, String)> =
            found.into_iter().map(|st| (at(&st).unwrap_or_default(), st)).map(|(t, st)| (st, t)).collect();
        found = m.prefer_module(ns, typed, |(st, t)| (t.as_str(), Some(st.reference.as_str()))).into_iter().map(|(st, _)| st).collect();
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        // the end is there, but several types of the object name it
        0 if ambiguous && reference.is_none() => {
            Err(BaseError::invalid("path.ambiguous", "several references of the object have an end with this name")
                .with("end", end)
                .hint("name the reference with `reference`"))
        }
        0 if reference.is_some() => Err(BaseError::invalid("reference.wrong_end", "the end belongs to another reference")
            .with("end", end)
            .hint("name the reference the end belongs to, or leave it out")),
        0 => Err(BaseError::invalid("reference.unknown_end", "the object has no reference end with this name")
            .with("end", end)
            .hint("name an end of one of the object's types")),
        _ => Err(BaseError::invalid("path.ambiguous", "several references of the object have an end with this name")
            .with("end", end)
            .hint("name the reference with `reference`")),
    }
}

/// The commit number of order `v` (none for orders committed before commit numbers existed).
pub(crate) async fn commit_seq<C: GenericClient>(c: &C, tenant: Uuid, v: i64) -> Result<Option<i64>> {
    Ok(c.query_opt("SELECT seq FROM txn WHERE tenant_id=$1 AND id=$2", &[&tenant, &v]).await.map_err(db)?.and_then(|r| r.get(0)))
}

/// Every type object `id` ever carried, as far as the catalog knows it.
pub(crate) async fn ever_types<C: GenericClient>(model: &i3cm_core::Model, c: &C, tenant: Uuid, id: Uuid) -> Result<BTreeSet<String>> {
    Ok(c.query("SELECT DISTINCT type_name FROM object_type WHERE tenant_id=$1 AND object_id=$2", &[&tenant, &id])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get::<_, String>(0))
        .filter(|t| model.type_def(t).is_some())
        .collect())
}

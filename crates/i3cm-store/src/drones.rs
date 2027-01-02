//! Drone accounts, events on named filters, and what module code reads and writes beyond
//! orders (content, texts and uploads by handle, the rooms of its module).

use crate::context::{Ctx, db};
use crate::parts::{By, Other, Valid};
use crate::read::{anc_path, state_of, types_of};
use crate::schema::type_table;
use crate::{Auth, Store};
use i3cm_core::catalog::{ANY, Art, RequireMode};
use i3cm_core::rights::{Places, one};
use i3cm_core::{BaseError, Result};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Bytes module code may read or hand over in one call (`content`, `text`, `upload`,
/// `put_upload`).
pub const MAX_MODULE_CONTENT: usize = 16 * 1024 * 1024;
/// Open event streams and long polls per tenant.
pub const MAX_EVENT_STREAMS: usize = 50;
/// Longest wait of a long poll, in seconds.
pub const MAX_EVENT_WAIT: u64 = 60;
/// How long events are kept for resuming with `Last-Event-ID`, in seconds.
pub const EVENT_RETENTION: i64 = 24 * 3600;
/// Events returned per request.
pub const EVENT_BATCH: i64 = 500;
/// Errors kept per drone account for the control panel.
pub const DRONE_ERRORS_KEPT: i64 = 20;
/// A drone without contact for this long counts as idle (unless `pollSeconds × 3` is longer).
pub const DRONE_IDLE_SECS: i64 = 300;
/// Open matches of a filter are counted up to this number in the control panel.
pub const QUEUE_CAP: i64 = 10_000;
/// At most this many configured filters of one drone are counted.
pub const MAX_QUEUE_FILTERS: usize = 10;
/// Queue counts are kept this long.
pub const QUEUE_CACHE_SECS: u64 = 30;

/// Words that mark a credential in the free settings of a drone; such keys are refused:
/// credentials stay in the environment of the drone. A key is split into words (at separators
/// and lower-to-upper case changes, trailing digits dropped). Strong words count anywhere in a
/// word (`dbpassword`, `clientapikey`); `secret` and `token` at the end of a word (`jwtsecret`,
/// `accessToken`, not `secretary`, `tokenizer`); the short words only as a whole word; two
/// neighbouring words also count joined (`api_key`, `Pass-Word`).
const STRONG_WORDS: &[&str] = &[
    "password",
    "passwort",
    "passwd",
    "passphrase",
    "credential",
    "apikey",
    "accesskey",
    "secretkey",
    "privatekey",
    "authorization",
    "bearer",
];
const END_WORDS: &[&str] = &["secret", "secrets", "token", "tokens"];
const WHOLE_WORDS: &[&str] = &["pass", "pwd", "pin", "cookie"];

/// The words of a key: split at anything but letters and digits and where a lower-case letter
/// or digit is followed by an upper-case one, in lower case.
fn key_words(k: &str) -> Vec<String> {
    let mut words: Vec<String> = vec![];
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in k.chars() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_lowercase() || ch.is_ascii_digit();
        cur.extend(ch.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Whether a key names a credential (see the word lists above).
fn secret_key(k: &str) -> bool {
    let hit = |x: &str| {
        let x = x.trim_end_matches(|c: char| c.is_ascii_digit());
        STRONG_WORDS.iter().any(|w| x.contains(w)) || END_WORDS.iter().any(|w| x.ends_with(w)) || WHOLE_WORDS.contains(&x)
    };
    let w = key_words(k);
    w.iter().any(|x| hit(x)) || w.windows(2).any(|p| hit(&format!("{}{}", p[0], p[1])))
}

/// Whether a word looks like the base64 credentials of `Basic` (`dXNlcjpwYXNz`): standard
/// base64 (letters of any case, digits, `+`, `/`, up to two `=` at the end), at least 8
/// characters, a multiple of 4 long, and either padded with `=` or decoding to text with a `:`
/// (`user:password`). An ordinary word (`Standard`, `Authentication`) does not.
fn base64_like(w: &str) -> bool {
    use base64::Engine as _;
    let body = w.trim_end_matches('=');
    let pad = w.len() - body.len();
    if w.len() < 8 || !w.len().is_multiple_of(4) || pad > 2 || !body.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/') {
        return false;
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(w) else { return false };
    pad > 0 || std::str::from_utf8(&bytes).is_ok_and(|t| t.contains(':') && !t.chars().any(char::is_control))
}

/// Whether a value carries a credential in clear: a URL with user and password, an
/// authorization header value, a private key.
fn secret_value(v: &str) -> bool {
    let t = v.trim();
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("bearer ") || lower.contains("-----begin") && lower.contains("private key") {
        return true;
    }
    // a header written into a string: `Authorization: …`, `… Bearer abc…` anywhere, `Basic`
    // followed by base64
    let words: Vec<&str> = t.split_whitespace().collect();
    if lower.contains("authorization:")
        || lower.contains("proxy-authorization")
        || lower.contains("cookie:")
        || words.windows(2).any(|w| {
            let first = w[0].to_ascii_lowercase();
            ((first == "bearer" || first.ends_with(":bearer")) && w[1].len() >= 8)
                || (first == "basic" && base64_like(w[1].trim_end_matches(['\'', '"'])))
        })
    {
        return true;
    }
    // scheme://user:password@host
    if let Some(i) = t.find("://") {
        let rest = &t[i + 3..];
        let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
        if let Some((user, _)) = auth.rsplit_once('@') {
            return user.contains(':');
        }
    }
    false
}

/// The settings of a drone configuration: a JSON object without keys or values that look like
/// credentials. A heuristic against mistakes, not a protection: a key that names a credential
/// counts only when it holds a text (or an object or list); numbers, yes/no and empty texts pass
/// (`maxTokens: 4096`).
pub(crate) fn check_drone_settings(content: &str) -> Result<()> {
    let v: Value = serde_json::from_str(content).map_err(|e| {
        BaseError::invalid("droneconfig.bad_settings", "the settings of a drone are a JSON object").with("reason", e.to_string())
    })?;
    if !v.is_object() {
        return Err(
            BaseError::invalid("droneconfig.bad_settings", "the settings of a drone are a JSON object").with("reason", "not an object")
        );
    }
    fn walk(v: &Value, at: &str) -> Option<String> {
        match v {
            Value::Object(m) => m.iter().find_map(|(k, x)| {
                let here = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
                let holds_text = match x {
                    Value::String(s) => !s.trim().is_empty(),
                    Value::Object(_) | Value::Array(_) => true,
                    _ => false,
                };
                if secret_key(k) && holds_text { Some(here) } else { walk(x, &here) }
            }),
            Value::Array(a) => a.iter().enumerate().find_map(|(i, x)| walk(x, &format!("{at}[{i}]"))),
            Value::String(s) if secret_value(s) => Some(at.to_string()),
            _ => None,
        }
    }
    if let Some(k) = walk(&v, "") {
        return Err(BaseError::invalid("droneconfig.secret", "credentials do not belong into the configuration of a drone").with("key", k));
    }
    Ok(())
}

fn queue_value(filter: &str, n: &std::result::Result<i64, (String, String)>) -> Value {
    match n {
        Ok(n) => json!({"filter": filter, "open": (*n).min(QUEUE_CAP), "more": *n > QUEUE_CAP}),
        Err((id, d)) => json!({"filter": filter, "open": null, "errorId": id, "description": d}),
    }
}

/// One page of events: what the caller may see, the cursor past everything looked at, and
/// whether more rows were waiting.
#[derive(Debug, Clone, Default)]
pub struct EventPage {
    pub events: Vec<FilterEvent>,
    pub next: i64,
    pub more: bool,
}

/// One event of a named filter as a subscriber sees it.
#[derive(Debug, Clone, Serialize)]
pub struct FilterEvent {
    pub seq: i64,
    pub filter: String,
    pub id: Uuid,
    pub kind: String,
}

/// A slot of an open event stream or long poll; frees itself when dropped.
pub struct StreamSlot {
    store: Store,
    tenant: Uuid,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut m = self.store.streams.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.tenant) {
            *n = n.saturating_sub(1);
        }
    }
}

fn denied() -> BaseError {
    BaseError::not_found("rights.denied", "not allowed or not found")
}

fn too_large(what: &str, size: usize) -> BaseError {
    BaseError::invalid("module.content_too_large", "more bytes than module code may handle in one call")
        .with("what", what)
        .with("size", size.to_string())
        .with("limit", MAX_MODULE_CONTENT.to_string())
        .hint("hand larger files to a drone that uploads them in parts and passes handles")
}

/// What `create@ns:Type` (and `create@A+B`) in `may` asks on an object that is not a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CreateOn {
    /// Whether the object may be created in the rooms that object lies in (all its placements);
    /// on a room only when the room is readable. The meaning for WIT 0.9.0 and older.
    #[default]
    Places,
    /// Whether a `create` with `sameRoomsAs` (with this fallback room) and `sameWholeAs` of that
    /// object would succeed; on a room as an order creating there decides, also when the room is
    /// not readable. The meaning for WIT 0.10.0.
    Like(Option<Uuid>),
}

/// How an object stands to the order that asks [`Store::placing_right`] about it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Fresh {
    /// An object from before the order: its original types are read (or given).
    No,
    /// Created in the running order, asked for a placement rule's carrier: every explicit type it
    /// carries dates from its first version and counts as original; reading it is still asked.
    Created,
    /// Created in the running order by the caller itself: as [`Fresh::Created`], and its types
    /// count as readable, and `create` on a type in the room serves as `place` on it.
    Own,
}

/// What the caller of [`Store::placing_right`] already read of the object.
pub(crate) struct Placing<'a> {
    /// Its current types (`true`: implied).
    pub(crate) types: &'a BTreeMap<String, bool>,
    /// The places it lies at now; `None`: read there.
    pub(crate) places: Option<&'a Places>,
    /// Its original types ([`Store::original_types`]); `None`: read there when needed.
    pub(crate) original: Option<&'a BTreeSet<String>>,
    pub(crate) fresh: Fresh,
}

impl Store {
    pub(crate) fn may_grant_root(ctx: &Ctx) -> bool {
        ctx.subject.may(Art::Grant, ANY, &[vec![ctx.root]])
    }

    /// Where a live object lies (per placement, the room and its ancestors); `None` for an
    /// unknown or deleted object.
    pub(crate) async fn live_places<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid) -> Result<Option<Vec<Vec<Uuid>>>> {
        Ok(match state_of(c, tenant, id, None).await? {
            Some(st) if st.deleted.is_none() => Some(st.places),
            _ => None,
        })
    }

    /// Whether the caller sees object `id`: reads it, or sees it through `grant` on its kind
    /// (assignments, groups, memberships), as an operation asks of the objects it names; for an
    /// object deleted since: could read it where it lay (see [`Self::readable_or_was`]).
    pub async fn sees<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        Ok(crate::order::seen_by(self, c, ctx, id).await? || self.readable_or_was(c, ctx, id).await?)
    }

    /// Whether the caller may read object `id` now (any of its active types).
    /// A hidden object is readable only for a caller who may hide it.
    pub async fn readable_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        let Some(path) = Self::live_places(c, ctx.tenant, id).await? else { return Ok(false) };
        self.readable_at(c, ctx, id, &path).await
    }

    /// Whether the caller may read object `id` now or, for an object deleted since, could read
    /// it where it lay when it was deleted: read on one of the types it carried then, in one of
    /// the rooms it lay in (a deleted object keeps its placements), its module active; a hidden
    /// one only for who may hide it. The rights are asked as for a read of the live object there,
    /// rights through a whole included. The history of a holder asks it of the other end of a
    /// link.
    pub(crate) async fn readable_or_was<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        let Some(st) = state_of(c, ctx.tenant, id, None).await? else { return Ok(false) };
        if st.deleted.is_none() {
            return self.readable_at(c, ctx, id, &st.places).await;
        }
        // the types it carried when it was deleted: the current rows not detached before. An
        // order's delete leaves the type rows as they are (unmarked); the kernel's own deletes
        // mark them with the time of the delete, which the state row carries too (`now()` of
        // the same transaction). A type detached by an earlier order keeps a row marked at its
        // detach, an earlier time, and is left out. A type detached in the transaction of the
        // delete itself is marked with the same `now()` as the delete and therefore still
        // counts: the mark cannot tell it from a type the delete took along.
        let types: std::collections::BTreeSet<String> = c
            .query(
                "SELECT type_name FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND pending_tx IS NULL \
                 AND (deleted_at IS NULL OR deleted_at = $3)",
                &[&ctx.tenant, &id, &st.deleted],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get::<_, String>(0))
            .filter(|t| self.model.type_def(t).is_some())
            .collect();
        for t in self.model.table_types(&types) {
            if ctx.inactive.contains(i3cm_core::Model::module_of(&t)) {
                continue;
            }
            if self.may_obj_raw(c, ctx, Art::Read, &t, &st.places, id).await? {
                return self.hidden_seen(c, ctx, id, &st.places).await;
            }
        }
        Ok(false)
    }

    /// Whether the caller may read the live object `id` that lies at `path` (its places, read
    /// before, e.g. by [`crate::read::states_of`] for several objects at once).
    pub(crate) async fn readable_at<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, path: &Places) -> Result<bool> {
        let types = types_of(c, ctx.tenant, id, None).await?;
        for t in self.model.table_types(&types.keys().cloned().collect()) {
            if ctx.inactive.contains(i3cm_core::Model::module_of(&t)) {
                continue;
            }
            if self.may_obj_raw(c, ctx, Art::Read, &t, path, id).await? {
                return self.hidden_seen(c, ctx, id, path).await;
            }
        }
        Ok(false)
    }

    /// Whether object `id` shows in a list of the caller: not hidden, or hidden and the list asks
    /// for hidden objects (`hidden=true`; whether the caller may see it is asked by the read).
    pub(crate) async fn listed<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        if !ctx.hides || (ctx.show_hidden && ctx.hide_limit.is_none()) {
            return Ok(true);
        }
        if self.hidden_of(c, ctx, id).await?.is_none() {
            return Ok(true);
        }
        let types = types_of(c, ctx.tenant, id, None).await?;
        Ok(self.lists_hidden(ctx, types.keys().map(String::as_str)))
    }

    /// What lies directly in room `room` and what the caller may read: objects (keyset by id after
    /// `after`, at most `limit`) and child rooms (all, on the first page only). `next` names the
    /// cursor for the next page, `null` at the end. A room the caller cannot read is unknown.
    pub async fn room_children_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        room: Uuid,
        limit: u32,
        cursor: &str,
    ) -> Result<serde_json::Value> {
        use base64::Engine as _;
        let unknown = || BaseError::not_found("object.not_found", "no such room").with("id", room.to_string());
        if !(1..=500).contains(&limit) {
            return Err(BaseError::invalid("value.out_of_range", "limit is 1 to 500")
                .with("limit", limit.to_string())
                .hint("ask for at most 500 children per call and page with `next`"));
        }
        // the cursor is opaque to callers: the last id of the previous page, encoded
        let after: Option<Uuid> = if cursor.is_empty() {
            None
        } else {
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(cursor).ok().filter(|b| b.len() == 16);
            match bytes {
                Some(b) => Some(Uuid::from_slice(&b).map_err(|_| BaseError::invalid("query.bad_after", "not a cursor of room-children"))?),
                None => return Err(BaseError::invalid("query.bad_after", "not a cursor of room-children").with("cursor", cursor)),
            }
        };
        let types = types_of(c, ctx.tenant, room, None).await?;
        if !types.contains_key("base:Room") || !self.readable_on(c, ctx, room).await? {
            return Err(unknown());
        }
        let limit = limit as i64;
        let path = one(&anc_path(c, ctx.tenant, room).await.map_err(|_| unknown())?);
        let mut objects = vec![];
        let mut next: Option<Uuid> = None;
        let mut cursor = after.unwrap_or(Uuid::nil());
        // at most this many objects are looked at per call; a page cut short by it still carries
        // `next` (the scan goes on from there)
        let budget = limit * 10;
        let mut scanned = 0i64;
        // scan in id order until the page is full; objects the caller cannot read are skipped
        'scan: loop {
            let rows = c
                .query(
                    "SELECT DISTINCT p.object_id FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.object_id>$3 AND p.valid_to IS NULL ORDER BY p.object_id LIMIT $4",
                    &[&ctx.tenant, &room, &cursor, &(limit + 1)],
                )
                .await
                .map_err(db)?;
            if rows.is_empty() {
                break;
            }
            let n = rows.len() as i64;
            for r in rows {
                let id: Uuid = r.get(0);
                if objects.len() as i64 == limit {
                    next = objects.last().and_then(|o: &serde_json::Value| o["id"].as_str()).and_then(|s| Uuid::parse_str(s).ok());
                    break 'scan;
                }
                if scanned == budget {
                    next = Some(cursor);
                    break 'scan;
                }
                cursor = id;
                scanned += 1;
                // child rooms are listed under `rooms`, not twice
                let all = types_of(c, ctx.tenant, id, None).await?;
                if all.contains_key("base:Room") || !self.listed(c, ctx, id).await? {
                    continue;
                }
                // only the types the caller may read are named (nothing about the others); a
                // readable supertype part names that supertype
                let mut ts: Vec<String> = vec![];
                // an object lying in several rooms: every placement counts (a block elsewhere too)
                let here = match Self::live_places(c, ctx.tenant, id).await? {
                    Some(p) => p,
                    None => path.clone(),
                };
                for t in self.model.table_types(&all.keys().cloned().collect()) {
                    if !ctx.inactive.contains(i3cm_core::Model::module_of(&t)) && self.may_obj(c, ctx, Art::Read, &t, &here, id).await? {
                        ts.push(t);
                    }
                }
                if !ts.is_empty() {
                    objects.push(serde_json::json!({"id": id, "types": ts}));
                }
            }
            if n <= limit {
                break;
            }
        }
        let mut rooms = vec![];
        let mut rooms_more = false;
        if after.is_none() {
            let rows = c
                .query(
                    "SELECT a.room_id FROM room_anc a JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.room_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE a.tenant_id=$1 AND a.anc_id=$2 AND a.depth=1 ORDER BY a.room_id LIMIT 501",
                    &[&ctx.tenant, &room],
                )
                .await
                .map_err(db)?;
            // more than 500 child rooms are not listed silently cut: `roomsMore` says so
            rooms_more = rows.len() > 500;
            for r in rows.iter().take(500) {
                let id: Uuid = r.get(0);
                if self.readable_on(c, ctx, id).await? {
                    rooms.push(serde_json::json!({"id": id}));
                }
            }
        }
        let next = next.map(|u| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(u.as_bytes()));
        Ok(serde_json::json!({"objects": objects, "rooms": rooms, "roomsMore": rooms_more, "next": next}))
    }

    /// `art` on type `x` for an object that would be placed at `at`.
    async fn may_place<C: GenericClient>(&self, _c: &C, ctx: &Ctx, art: Art, x: &str, at: &Places) -> Result<bool> {
        Ok(ctx.subject.may(art, x, at))
    }

    /// As an order checks a create: on the type, and on every further table the new rows need
    /// values for (a supertype or brought type with a required attribute).
    async fn creates_at<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        t: &str,
        fresh: &BTreeSet<String>,
        at: &Places,
        art_of: impl Fn(&str) -> Art,
    ) -> Result<bool> {
        if !self.may_place(c, ctx, art_of(t), t, at).await? {
            return Ok(false);
        }
        for x in fresh.iter().filter(|x| x.as_str() != t) {
            let required = self.model.type_def(x).is_some_and(|d| d.attributes.iter().any(|a| a.required));
            if !required {
                continue;
            }
            // as an order checks a part (`check_part`): the name of a structure follows its room
            // or folder part, and a right on a folder type covers the folder part; a block on any
            // of them refuses
            let cands = self.model.rights_types(x, fresh.iter());
            if !ctx.subject.may_part(art_of(x), &cands, at) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The rooms an object created like model `m` (`sameRoomsAs`) would lie in, each as its
    /// path: the rooms `m` lies in of its own, else `fallback`, which must be a live room. `None`
    /// when an order would refuse: no room, a room or an assignment in several rooms.
    async fn like_rooms<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        m: Uuid,
        fallback: Option<Uuid>,
        closure: &BTreeSet<String>,
    ) -> Result<Option<Vec<Vec<Vec<Uuid>>>>> {
        let mut rooms: Vec<Uuid> = c
            .query("SELECT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND origin='' AND valid_to IS NULL ORDER BY valid_from, room_id", &[&ctx.tenant, &m])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if rooms.is_empty() {
            let Some(f) = fallback else { return Ok(None) };
            // as the order's `room.unknown`: a live room (a deleted one keeps its ancestry rows)
            let alive = c
                .query_opt(
                    "SELECT 1 FROM object_state s JOIN object_type t ON t.tenant_id=s.tenant_id AND t.object_id=s.object_id AND t.type_name='base:Room' AND t.valid_to IS NULL AND t.deleted_at IS NULL \
                     WHERE s.tenant_id=$1 AND s.object_id=$2 AND s.valid_to IS NULL AND s.deleted_at IS NULL",
                    &[&ctx.tenant, &f],
                )
                .await
                .map_err(db)?
                .is_some();
            if !alive {
                return Ok(None);
            }
            rooms.push(f);
        }
        // a room lies in one parent: more rooms than one refuse its create
        if rooms.len() > 1 && (closure.contains("base:Room") || self.model.set_is_a(closure, crate::order::ASSIGNMENT)) {
            return Ok(None);
        }
        let mut out = vec![];
        for r in &rooms {
            match anc_path(c, ctx.tenant, *r).await {
                Ok(p) => out.push(one(&p)),
                Err(_) => return Ok(None),
            }
        }
        Ok(Some(out))
    }

    /// May an object with types `closure`, lying at `places`, become a part of each whole of
    /// model `m` (`sameWholeAs`), as an order links it: the reference the order takes, create or
    /// write on the holder end where the object lies by then (the rooms of the wholes linked
    /// before count), write on the whole, which is not frozen, and parts of the same type
    /// within four levels.
    async fn may_join_wholes<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        m: Uuid,
        closure: &BTreeSet<String>,
        mut places: Vec<Vec<Uuid>>,
    ) -> Result<bool> {
        let candidates = |need: &str, set: &BTreeSet<String>| -> Vec<String> {
            if need == ANY { self.model.table_types(set).into_iter().collect() } else { vec![need.to_string()] }
        };
        let refs = crate::parts::part_refs(&self.model);
        let links = crate::parts::links(c, &self.model, ctx.tenant, By::Part, &[m], Other::Live, Valid::Current).await?;
        {
            for l in links {
                let (r, w) = (refs[l.r], l.whole);
                let theirs: BTreeSet<String> = types_of(c, ctx.tenant, w, None).await?.into_keys().collect();
                // the reference an order takes: the model's own, else the one part reference
                // that fits both
                let def = if self.model.set_is_a(closure.iter(), &r.holder.type_name) {
                    r
                } else {
                    let cands: Vec<&i3cm_core::catalog::RefDef> = self
                        .model
                        .catalog
                        .references
                        .iter()
                        .filter(|x| {
                            x.part_of
                                && x.target.type_name != ANY
                                && self.model.set_is_a(closure.iter(), &x.holder.type_name)
                                && self.model.set_is_a(theirs.iter(), &x.target.type_name)
                        })
                        .collect();
                    match cands.as_slice() {
                        [one] => *one,
                        _ => return Ok(false),
                    }
                };
                // the new object's end: create or write on the holder type where it lies
                if !candidates(&def.holder.type_name, closure)
                    .iter()
                    .any(|x| ctx.subject.may(Art::Create, x, &places) || ctx.subject.may(Art::Write, x, &places))
                {
                    return Ok(false);
                }
                // the whole's end is a datum of a part reference: write on it, not frozen
                let Some(wp) = Self::live_places(c, ctx.tenant, w).await? else { return Ok(false) };
                let mut ok = false;
                for x in candidates(&def.target.type_name, &theirs) {
                    if self.may_obj(c, ctx, Art::Write, &x, &wp, w).await? {
                        ok = true;
                        break;
                    }
                }
                if !ok {
                    return Ok(false);
                }
                let frozen = c
                    .query_opt(
                        "SELECT frozen FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                        &[&ctx.tenant, &w],
                    )
                    .await
                    .map_err(db)?
                    .is_some_and(|r| r.get::<_, bool>(0));
                if frozen || !self.part_depth_ok(c, ctx.tenant, def, None, w).await? {
                    return Ok(false);
                }
                // linked, the new object lies in the whole's rooms as well
                places.extend(wp.iter().cloned());
            }
        }
        Ok(true)
    }

    /// May an object of type `t` be created with `sameRoomsAs` of model `m` (falling back to
    /// `fallback` when `m` lies in no room of its own) and `sameWholeAs` of `m`, as an order checks
    /// it: create in each room, and linking it to each whole of `m`. The model must be readable.
    async fn may_create_like<C: GenericClient>(&self, c: &C, ctx: &Ctx, m: Uuid, t: &str, fallback: Option<Uuid>) -> Result<bool> {
        if !self.readable_on(c, ctx, m).await? {
            return Ok(false);
        }
        let closure = self.model.implied_closure_in(&[t.to_string()].into(), &ctx.inactive);
        let Some(places) = self.creates_in_rooms_of(c, ctx, m, t, fallback, &closure).await? else { return Ok(false) };
        self.may_join_wholes(c, ctx, m, &closure, places).await
    }

    /// May an object of type `t` (carrying `closure`) be created with `sameRoomsAs` of `m`
    /// (falling back to `fallback`), as an order checks the create in each room: the places it
    /// would lie at, `None` when it may not.
    pub(crate) async fn creates_in_rooms_of<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        m: Uuid,
        t: &str,
        fallback: Option<Uuid>,
        closure: &BTreeSet<String>,
    ) -> Result<Option<Vec<Vec<Uuid>>>> {
        let art_of = |x: &str| if x == crate::order::GROUP_MEMBERSHIP { Art::Grant } else { Art::Create };
        let fresh = self.model.table_types(closure);
        let Some(rooms) = self.like_rooms(c, ctx, m, fallback, closure).await? else { return Ok(None) };
        let mut places: Vec<Vec<Uuid>> = vec![];
        for at in rooms {
            if !self.creates_at(c, ctx, t, &fresh, &at, art_of).await? {
                return Ok(None);
            }
            places.extend(at);
        }
        Ok(Some(places))
    }

    /// `create@A+B`: may one object carrying all these types be created at once (in the room
    /// asked for, or beside the object asked for as `on` says, as for one type), as an order
    /// creating it checks it: create on each type named, and on every further table the new rows
    /// need values for; a type that needs a host must find it among the others or what they bring
    /// along. A create right under a `_room` condition counts for the room; under any other
    /// condition it is not counted (conservative, as for one type): the order decides at its end
    /// state.
    #[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
    async fn may_create_together<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        path: &Places,
        types: &std::collections::BTreeMap<String, bool>,
        spec: &str,
        on: CreateOn,
    ) -> Result<bool> {
        let named: Vec<String> = spec.split('+').map(|x| x.trim().to_string()).collect();
        if named.iter().any(|t| t.is_empty()) {
            return Ok(false);
        }
        for t in &named {
            let Some(def) = self.model.type_def(t) else { return Ok(false) };
            if def.is_abstract || ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
                return Ok(false);
            }
        }
        // on a room, as an order creating there decides (also when the room is not readable)
        let in_room = matches!(on, CreateOn::Like(_)) && types.contains_key("base:Room");
        // what the identity can read of the object asked for: an object it cannot see gives false
        let mut readable: BTreeSet<String> = BTreeSet::new();
        for x in self.model.table_types(&types.keys().cloned().collect()) {
            if !ctx.inactive.contains(i3cm_core::Model::module_of(&x)) && self.may_obj(c, ctx, Art::Read, &x, path, id).await? {
                readable.insert(x);
            }
        }
        if readable.is_empty() && !in_room {
            return Ok(false);
        }
        let explicit: BTreeSet<String> = named.iter().cloned().collect();
        // every type needing a host finds it among the others named (one object carries them all)
        for t in &named {
            let def = self.model.type_def(t).expect("checked above");
            if def.requires.types.is_empty() {
                continue;
            }
            // the others with what they bring along: a host brought by one of them counts, as at
            // the end state of an order
            let others: BTreeSet<String> = explicit.iter().filter(|x| *x != t).cloned().collect();
            let others = self.model.implied_closure_in(&others, &ctx.inactive);
            let met = match def.requires.mode {
                RequireMode::Any => def.requires.types.iter().any(|r| self.model.set_is_a(&others, r)),
                RequireMode::All => def.requires.types.iter().all(|r| self.model.set_is_a(&others, r)),
            };
            if !met {
                return Ok(false);
            }
        }
        let closure = self.model.implied_closure_in(&explicit, &ctx.inactive);
        let rooms: Vec<Vec<Vec<Uuid>>> = match on {
            CreateOn::Like(fallback) if !in_room => match self.like_rooms(c, ctx, id, fallback, &closure).await? {
                Some(r) => r,
                None => return Ok(false),
            },
            _ if in_room || readable.contains("base:Room") => match anc_path(c, ctx.tenant, id).await {
                Ok(p) => vec![one(&p)],
                Err(_) => return Ok(false),
            },
            _ => vec![path.to_vec()],
        };
        let art_of = |x: &str| {
            if x == crate::order::GROUP_MEMBERSHIP { Art::Grant } else { Art::Create }
        };
        let fresh = self.model.table_types(&closure);
        let mut places: Vec<Vec<Uuid>> = vec![];
        for at in rooms {
            for t in &named {
                if !self.may_place(c, ctx, art_of(t), t, &at).await? {
                    return Ok(false);
                }
            }
            for x in fresh.iter().filter(|x| !explicit.contains(*x)) {
                let required = self.model.type_def(x).is_some_and(|d| d.attributes.iter().any(|a| a.required));
                if required && !self.may_place(c, ctx, art_of(x), x, &at).await? {
                    return Ok(false);
                }
            }
            places.extend(at);
        }
        // beside an object: the whole as well (`sameWholeAs`)
        if matches!(on, CreateOn::Like(_)) && !in_room {
            return self.may_join_wholes(c, ctx, id, &closure, places).await;
        }
        Ok(true)
    }

    /// What the caller may do with object `id` now (`_may` of `GET /v1/objects/{id}`): `write`,
    /// `delete` and `freeze` as [`Self::may_on`] answers them for the whole object, `clone`
    /// whether it can be cloned (also when frozen), `content`
    /// whether an office session on it may edit (the right to write its content part, as a
    /// content write checks it). Effective, not only the right: a deleted object, or one the
    /// caller cannot read, answers false for all four. A frozen object answers false for `write`,
    /// `freeze` and `content` (its data stay); it may still be deleted as a whole, with its parts.
    /// `delete` is false where the object or one of its parts belongs to a frozen whole the delete
    /// does not take along, as the delete refuses it. Locks of others do not count (they are shown
    /// on their own). `writeTypes` names, per explicit type the view shows, whether the caller may
    /// write that type part (a UI offers writing where `write` is false because of a type the
    /// caller may not write). One pass on one connection: the object's places, types and parts
    /// are read once ([`Self::whole_right`] reads places and types again for delete and freeze).
    pub async fn may_now(&self, ctx: &Ctx, id: Uuid) -> Result<May> {
        let c = self.client().await?;
        let c = &**c;
        let frozen = crate::read::frozen_version(c, ctx.tenant, id).await?.is_some();
        let Some(path) = Self::live_places(c, ctx.tenant, id).await? else { return Ok(May::default()) };
        let types = types_of(c, ctx.tenant, id, None).await?;
        if types.is_empty() || !self.hidden_seen(c, ctx, id, &path).await? {
            return Ok(May::default());
        }
        // readable (as `readable_on` asks it, on the places and types read above); the readable
        // type parts tell which types the view shows
        let mut readable: BTreeSet<String> = BTreeSet::new();
        for t in self.model.table_types(&types.keys().cloned().collect()) {
            if !ctx.inactive.contains(i3cm_core::Model::module_of(&t)) && self.may_obj_raw(c, ctx, Art::Read, &t, &path, id).await? {
                readable.insert(t);
            }
        }
        if readable.is_empty() {
            return Ok(May::default());
        }
        let clone = !types.keys().any(|t| self.model.not_clonable(t));
        let explicit: Vec<&String> = types.iter().filter(|(_, imp)| !**imp).map(|(t, _)| t).collect();
        let parts = self.parts_closure(c, ctx.tenant, id).await?;
        let content = match self.content_part(&types) {
            Some(t) => self.may_obj(c, ctx, Art::Write, &t, &path, id).await?,
            None => false,
        };
        let mut all = vec![id];
        all.extend(parts.iter().copied());
        let delete = self.may_whole(c, ctx, id, Art::Delete, &path, &explicit, &parts, None).await?
            && crate::order::frozen_whole_left(&self.model, c, ctx.tenant, &all).await?.is_none();
        // per explicit type the view shows: may the caller write it (false on a frozen object)
        let mut write_types = BTreeMap::new();
        for t in explicit.iter().filter(|t| self.shows_as(t.as_str(), |p| readable.contains(p))) {
            let w = !frozen && self.may_obj(c, ctx, Art::Write, t, &path, id).await?;
            write_types.insert(t.to_string(), w);
        }
        if frozen {
            return Ok(May { delete, clone, write_types, ..May::default() });
        }
        Ok(May {
            write: self.may_whole(c, ctx, id, Art::Write, &path, &explicit, &[], None).await?,
            delete,
            freeze: self.may_whole(c, ctx, id, Art::Freeze, &path, &explicit, &parts, None).await?,
            content,
            clone,
            write_types,
        })
    }

    /// The type part of an object (types `types`) that holds its content, as a content write
    /// picks it; none when it has no content type.
    pub(crate) fn content_part(&self, types: &BTreeMap<String, bool>) -> Option<String> {
        self.model
            .table_types(&types.keys().cloned().collect())
            .into_iter()
            .find(|t| self.model.type_def(t).is_some_and(|d| d.content.is_some()))
    }

    /// May `ctx` do `art` on object `id` now (module code asks before acting)? `read`: on at
    /// least one type of the object; `write`: on each explicit type; `remove`: as a move checks
    /// it ([`Self::placing_right`], no block on the object or its parts); `delete`: as a delete of
    /// the whole needs it ([`Self::whole_right`]: `*` or an original type in a room of it), and no
    /// block on the object or its parts; `freeze` likewise, and nothing on the object or its
    /// parts may stop it; `derive` and `history`: on at least one type. With
    /// `only`, the right on that one type of the object. Unknown or unreadable objects give false.
    pub async fn may_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, art: Art, only: Option<&str>) -> Result<bool> {
        self.may_on_with(c, ctx, id, art, only, CreateOn::Places).await
    }

    /// As [`Self::may_on`]; `on` says what `create@ns:Type` asks on an object that is not a
    /// room (see [`CreateOn`]).
    pub async fn may_on_with<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        art: Art,
        only: Option<&str>,
        on: CreateOn,
    ) -> Result<bool> {
        self.may_on_except(c, ctx, id, art, only, on, None).await
    }

    /// As [`Self::may_on_with`]; for `write`, `delete` and `freeze` on the whole object,
    /// `except_own` leaves the explicit types of that module (the module that asks) out of the
    /// check: a module asks whether the caller may change a foreign object that carries a facet
    /// of the module the caller holds no right on. Blocks on the other types still count; an
    /// object with no other explicit type gives false.
    #[allow(clippy::too_many_arguments)]
    pub async fn may_on_except<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        art: Art,
        only: Option<&str>,
        on: CreateOn,
        except_own: Option<&str>,
    ) -> Result<bool> {
        let Some(path) = Self::live_places(c, ctx.tenant, id).await? else { return Ok(false) };
        let types = types_of(c, ctx.tenant, id, None).await?;
        if types.is_empty() {
            return Ok(false);
        }
        // a hidden object exists only for a caller who may hide it, whatever is asked
        if !self.hidden_seen(c, ctx, id, &path).await? {
            return Ok(false);
        }
        // a write-protected object: every art but those free under protection is refused,
        // whatever a path outside says (attach, hide, place and remove included; `hide` is free
        // under protection only for seeing hidden objects)
        let guarded = if art == Art::Hide { Art::Write } else { art };
        if self.object_protection(c, ctx, guarded, id).await?.is_some() {
            return Ok(false);
        }
        // hide: reading the object, and the right on one of its types in one of its rooms
        if art == Art::Hide {
            if !self.readable_on(c, ctx, id).await? {
                return Ok(false);
            }
            return match only {
                Some(t)
                    if !self.model.table_types(&types.keys().cloned().collect()).contains(t)
                        || ctx.inactive.contains(i3cm_core::Model::module_of(t)) =>
                {
                    Ok(false)
                }
                Some(t) => self.may_obj_raw(c, ctx, Art::Hide, t, &path, id).await,
                None => self.may_hide(c, ctx, id, &path, &types).await,
            };
        }
        // create@ns:Type: on a room, whether an object of the type may be created in it; on an
        // object the type can be attached to (it requires one of the object's types), whether it
        // may be attached (as an order's attach checks it); on any other object, as `on` says:
        // whether a create with `sameRoomsAs` and `sameWholeAs` of that object would succeed, or
        // (WIT 0.9.0 and older) whether an object of the type may be created in the rooms that
        // object lies in. A create right under a `_room` condition is followed from that room;
        // one under any other condition depends on the object an order would write, so it is not
        // counted here (conservative): the order decides.
        if art == Art::Create && only.is_some_and(|t| t.contains('+')) {
            return self.may_create_together(c, ctx, id, &path, &types, only.unwrap_or_default(), on).await;
        }
        if art == Art::Create {
            let Some(t) = only else { return Ok(false) };
            let Some(def) = self.model.type_def(t) else { return Ok(false) };
            if def.is_abstract || ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
                return Ok(false);
            }
            let art_of = |x: &str| {
                if x == crate::order::GROUP_MEMBERSHIP { Art::Grant } else { Art::Create }
            };
            // a type of its own on a room: as an order creating it there decides, also when the
            // room is not readable (the order does not read it either)
            if matches!(on, CreateOn::Like(_)) && def.requires.types.is_empty() && types.contains_key("base:Room") {
                let at = match anc_path(c, ctx.tenant, id).await {
                    Ok(p) => one(&p),
                    Err(_) => return Ok(false),
                };
                let fresh = self.model.table_types(&self.model.implied_closure_in(&[t.to_string()].into(), &ctx.inactive));
                return self.creates_at(c, ctx, t, &fresh, &at, art_of).await;
            }
            // only what the identity can read of the object counts: an unreadable type neither
            // makes the object a host nor tells anything else (an object it cannot see at all
            // gives false)
            let mut readable: BTreeSet<String> = BTreeSet::new();
            for x in self.model.table_types(&types.keys().cloned().collect()) {
                if !ctx.inactive.contains(i3cm_core::Model::module_of(&x)) && self.may_obj(c, ctx, Art::Read, &x, &path, id).await? {
                    readable.insert(x);
                }
            }
            if readable.is_empty() {
                return Ok(false);
            }
            // as an order checks it: create on the type, and on every further table the new rows
            // need values for (a supertype or brought type with a required attribute)
            if !def.requires.types.is_empty() {
                // a type that needs a host is only ever attached, to an object that meets its
                // requirement (one of the types, or all of them), in that object's room
                let met = match def.requires.mode {
                    RequireMode::Any => def.requires.types.iter().any(|r| self.model.set_is_a(&readable, r)),
                    RequireMode::All => def.requires.types.iter().all(|r| self.model.set_is_a(&readable, r)),
                };
                // already attached: only a readable type says so (an unreadable one tells nothing,
                // the order decides)
                if !met || (readable.contains(t) && types.get(t) == Some(&false)) {
                    return Ok(false);
                }
                // what the object carries counts as far as the identity can read it
                let explicit: BTreeSet<String> = types
                    .iter()
                    .filter(|(x, imp)| !**imp && readable.contains(x.as_str()))
                    .map(|(x, _)| x.clone())
                    .chain([t.to_string()])
                    .collect();
                let old = readable.clone();
                let fresh: BTreeSet<String> =
                    self.model.table_types(&self.model.implied_closure_in(&explicit, &ctx.inactive)).difference(&old).cloned().collect();
                return self.creates_at(c, ctx, t, &fresh, &path, art_of).await;
            }
            // a type of its own beside an object: as a create with `sameRoomsAs` and
            // `sameWholeAs` of it
            if let CreateOn::Like(fallback) = on
                && !readable.contains("base:Room")
            {
                return self.may_create_like(c, ctx, id, t, fallback).await;
            }
            // created in the room (asked on a room) or in the rooms the object lies in
            let at = if readable.contains("base:Room") {
                match anc_path(c, ctx.tenant, id).await {
                    Ok(p) => one(&p),
                    Err(_) => return Ok(false),
                }
            } else {
                path.clone()
            };
            let fresh = self.model.table_types(&self.model.implied_closure_in(&[t.to_string()].into(), &ctx.inactive));
            return self.creates_at(c, ctx, t, &fresh, &at, art_of).await;
        }
        // derive, history and freeze do not cover reading: an unreadable object gives false
        if matches!(art, Art::Derive | Art::History | Art::Freeze) && !self.readable_on(c, ctx, id).await? {
            return Ok(false);
        }
        // one type asked for: the object must carry it, itself or as the supertype of one of its
        // types (a mail is a document: write@dms:Document asks for its document part, as an
        // update of that part checks it)
        if let Some(t) = only {
            // read and write reach a supertype part; delete and remove only a type of the object
            // itself (a supertype is neither detached nor moved on its own)
            let carried = match art {
                Art::Read | Art::Write | Art::Derive | Art::History => self.model.table_types(&types.keys().cloned().collect()).contains(t),
                _ => types.contains_key(t),
            };
            if !carried || ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
                return Ok(false);
            }
            return self.may_obj(c, ctx, art, t, &path, id).await;
        }
        let explicit: Vec<&String> = types
            .iter()
            .filter(|(t, imp)| !**imp && except_own.is_none_or(|m| i3cm_core::Model::module_of(t) != m))
            .map(|(t, _)| t)
            .collect();
        // nothing of the object beside the module's own types: nothing to ask the right of
        if except_own.is_some() && explicit.is_empty() {
            return Ok(false);
        }
        match art {
            // read: any type of the object is visible; derive and history alike on any of its types
            Art::Read | Art::Derive | Art::History => {
                for t in self.model.table_types(&types.keys().cloned().collect()) {
                    if !ctx.inactive.contains(i3cm_core::Model::module_of(&t)) && self.may_obj(c, ctx, art, &t, &path, id).await? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Art::Delete | Art::Freeze => {
                let parts = self.parts_closure(c, ctx.tenant, id).await?;
                self.may_whole(c, ctx, id, art, &path, &explicit, &parts, except_own).await
            }
            Art::Write => self.may_whole(c, ctx, id, art, &path, &explicit, &[], None).await,
            // remove: as a move checks it: `remove` on `*` or on one original type of the object
            // the caller reads ([`Self::placing_right`]; types attached later, facets and parts go
            // along), and no block on any type of the object or a part (implied ones and
            // supertypes included)
            _ => {
                let obj = Placing { types: &types, places: Some(&path), original: None, fresh: Fresh::No };
                if self.placing_right(c, ctx, Art::Remove, id, &path, obj).await?.is_some() {
                    return Ok(false);
                }
                let mut todo = vec![id];
                let mut seen = std::collections::BTreeSet::new();
                while let Some(x) = todo.pop() {
                    if !seen.insert(x) {
                        continue;
                    }
                    let Some(p) = Self::live_places(c, ctx.tenant, x).await? else { continue };
                    // a block on any type, implied ones and supertypes included, with or without condition
                    if self.blocked_on(c, ctx, Art::Remove, x, &p).await?.is_some() {
                        return Ok(false);
                    }
                    for l in crate::parts::links(c, &self.model, ctx.tenant, By::Whole, &[x], Other::Any, Valid::Current).await? {
                        todo.push(l.part);
                    }
                }
                Ok(true)
            }
        }
    }

    /// The type whose block (unconditional, or with a condition that holds for the object) stops
    /// `art` on object `id` in room path `path`; every type of the object counts, implied ones
    /// and supertypes included.
    pub(crate) async fn blocked_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, id: Uuid, path: &Places) -> Result<Option<String>> {
        let types = types_of(c, ctx.tenant, id, None).await?;
        let all: std::collections::BTreeSet<String> = types
            .keys()
            .flat_map(|t| self.model.ancestors(t).into_iter().map(|d| d.name.clone()).chain(std::iter::once(t.clone())))
            .collect();
        for t in all {
            if matches!(ctx.subject.decide(art, &t, path), i3cm_core::rights::Decision::Blocked { .. }) {
                return Ok(Some(t));
            }
        }
        Ok(None)
    }

    /// `write`, `delete` or `freeze` on the whole object `id` (lying at `path`), as
    /// [`Self::may_on`] answers it: `explicit` the explicit types write asks the right on,
    /// `parts` the object's parts (transitively; delete and freeze look at their blocks),
    /// `except_own` as [`Self::whole_right`] takes it.
    #[allow(clippy::too_many_arguments)]
    async fn may_whole<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        art: Art,
        path: &Places,
        explicit: &[&String],
        parts: &[Uuid],
        except_own: Option<&str>,
    ) -> Result<bool> {
        match art {
            Art::Delete => {
                // a block on the object or one of its parts, with or without condition, stops it
                // (as a delete checks it)
                if self.blocked_on(c, ctx, Art::Delete, id, path).await?.is_some() {
                    return Ok(false);
                }
                for &x in parts {
                    if let Some(p) = Self::live_places(c, ctx.tenant, x).await?
                        && self.blocked_on(c, ctx, Art::Delete, x, &p).await?.is_some()
                    {
                        return Ok(false);
                    }
                }
                Ok(self.whole_right(c, ctx, Art::Delete, id, false, except_own).await?.is_none())
            }
            // freeze: as a freeze checks it (no block on the object or a part, no part that cannot
            // be frozen, the right on the whole as `whole_right` decides it)
            Art::Freeze => {
                for &x in std::iter::once(&id).chain(parts) {
                    let Some(p) = Self::live_places(c, ctx.tenant, x).await? else { continue };
                    if self.blocked_on(c, ctx, Art::Freeze, x, &p).await?.is_some() {
                        return Ok(false);
                    }
                    let tx = self.freeze_types(c, ctx.tenant, x).await?;
                    if self.model.no_freeze(tx.keys()).is_some() {
                        return Ok(false);
                    }
                }
                Ok(self.whole_right(c, ctx, Art::Freeze, id, false, except_own).await?.is_none())
            }
            // write: every explicit type of the object (ask "write@ns:Type" for one of them)
            _ => {
                for t in explicit {
                    if !self.may_obj(c, ctx, Art::Write, t, path, id).await? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    }

    /// The right to delete or freeze (`art`) the whole object `id`, the one place every path asks
    /// it (an order's `delete` and `freeze`, `_may.delete`, `_may.freeze`, `may(id, "delete")`,
    /// `may(id, "freeze")` and the blockers of a delete). `None`: allowed; else the type a
    /// refusal names (`rights.denied`): a counting or explicit type the caller may read, else `*`.
    ///
    /// Transition rule until profiles are free of types: the right counts in every live room of
    /// the object (its own placements and those through its whole or a placement rule, as
    /// before), on `*` or on one of the object's original types the caller may read. An original type is an
    /// explicit type the object has carried without a break since its creation (its type row from
    /// the object's first version on, never detached); a facet (`@requires`, `@requiresAll`,
    /// `@imprintsOn`) and a failure type never count. The right on a type attached later only
    /// detaches that type. Blocks, `@noFreeze`, frozen wholes and locks are checked by the
    /// callers, as before. `fresh`: the object was created in the running order (its types count
    /// as readable for the right; a refusal still names only a type the caller reads). `except_own`: the explicit types of that module do not count (see
    /// [`Self::may_on_except`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn whole_right<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        art: Art,
        id: Uuid,
        fresh: bool,
        except_own: Option<&str>,
    ) -> Result<Option<String>> {
        // one check: what a protection refused in it is noted for this refusal alone
        let scope = ctx.subject.check_scope(art);
        let r = self.whole_right_in(c, ctx, art, id, fresh, except_own).await?;
        if let Some(s) = scope {
            s.done(r.is_none());
        }
        Ok(r)
    }

    #[allow(clippy::too_many_arguments)]
    async fn whole_right_in<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        art: Art,
        id: Uuid,
        fresh: bool,
        except_own: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(st) = state_of(c, ctx.tenant, id, None).await? else {
            return Ok(Some(ANY.to_string()));
        };
        // a protected room itself is neither deleted nor frozen
        if let Some(room) = self.protected_itself(ctx, art, id) {
            let mut free = ctx.clone();
            free.subject.protected.clear();
            if Box::pin(self.whole_right(c, &free, art, id, fresh, except_own)).await?.is_none() {
                ctx.subject.note_protect_hit(room, art);
            }
            return Ok(Some(i3cm_core::catalog::ROOM.to_string()));
        }
        // an object none of whose own placements lies outside a protection (rule and whole
        // placements do not lift it): the answer without protection, noted as the protection's
        if let Some(room) = self.object_protection(c, ctx, art, id).await? {
            let mut free = ctx.clone();
            free.subject.protected.clear();
            let r = Box::pin(self.whole_right(c, &free, art, id, fresh, except_own)).await?;
            if r.is_some() {
                return Ok(r);
            }
            ctx.subject.note_protect_hit(room, art);
            return Ok(Some(ANY.to_string()));
        }
        // every live placement counts: modules place objects by rule and parts through their
        // whole only
        if ctx.subject.may(art, ANY, &st.places) {
            return Ok(None);
        }
        let types = types_of(c, ctx.tenant, id, None).await?;
        let explicit: Vec<&String> = types
            .iter()
            .filter(|(t, imp)| !**imp && except_own.is_none_or(|m| i3cm_core::Model::module_of(t) != m))
            .map(|(t, _)| t)
            .collect();
        let original = Self::original_types(c, ctx.tenant, id).await?;
        let counting: Vec<&String> = explicit
            .iter()
            .copied()
            .filter(|t| original.contains(*t))
            .filter(|t| !self.model.is_facet(t) && !self.model.is_failure_type(t) && t.as_str() != i3cm_core::catalog::FAILURE)
            .filter(|t| !ctx.inactive.contains(i3cm_core::Model::module_of(t)))
            .collect();
        for t in &counting {
            if !self.may_obj(c, ctx, art, t, &st.places, id).await? {
                continue;
            }
            if fresh || self.type_shown(c, ctx, t, &st.places, id).await? {
                return Ok(None);
            }
        }
        // the refusal names only a type the caller reads at the object (as its view shows it:
        // its own part or a supertype part readable), also for an object of the running order;
        // one of an inactive module or one the caller cannot read stays unnamed: `*`
        for t in counting.iter().chain(explicit.iter()) {
            if self.type_shown(c, ctx, t, &st.places, id).await? {
                return Ok(Some(t.to_string()));
            }
        }
        Ok(Some(ANY.to_string()))
    }

    /// The original types of object `id`: the explicit types it has carried without a break
    /// since its creation (see [`Self::whole_right`]), facets and failure types not filtered out.
    pub(crate) async fn original_types<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid) -> Result<BTreeSet<String>> {
        // carried since the first version without a break: a row from the object's first version
        // on, never detached (a detach writes a row with `deleted_at`), and no later row that does
        // not continue an earlier one. The first version is the first type row, not
        // `object.created_txn`: an object created in an explicit transaction gets its rows at the
        // end of the transaction (`i3cm_tx_shift`). Rows of a request still open in a transaction
        // (`valid_to = valid_from`) are not there yet. One row per change of the type, so this
        // reads a handful of rows.
        crate::read::trip();
        Ok(c.query(
            "SELECT t.type_name FROM object_type t WHERE t.tenant_id=$1 AND t.object_id=$2 AND t.deleted_at IS NULL \
                 AND t.valid_to IS DISTINCT FROM t.valid_from \
                 AND t.valid_from = (SELECT min(f.valid_from) FROM object_type f WHERE f.tenant_id=$1 AND f.object_id=$2 \
                   AND f.valid_to IS DISTINCT FROM f.valid_from) \
                 AND NOT EXISTS (SELECT 1 FROM object_type d WHERE d.tenant_id=$1 AND d.object_id=$2 AND d.type_name=t.type_name \
                   AND d.valid_from > t.valid_from AND d.valid_to IS DISTINCT FROM d.valid_from \
                   AND (d.deleted_at IS NOT NULL OR NOT EXISTS (SELECT 1 FROM object_type p WHERE p.tenant_id=$1 \
                     AND p.object_id=$2 AND p.type_name=t.type_name AND p.valid_to=d.valid_from)))",
            &[&tenant, &id],
        )
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
    }

    /// The right to put object `id` into a room with places `at` (`Art::Place`) or to take it out
    /// of one (`Art::Remove`), the one place every path asks it (an order's `place`, `remove` and
    /// `move`, attaching an existing object as a part, placement rules for their carrier, and
    /// `may(id, "remove")`). `None`: allowed; else the type a refusal names, as
    /// [`Self::whole_right`] names it.
    ///
    /// The transition rule of deleting a whole: the right in that room on `*` or on one original
    /// type of the object the caller may read; a type attached later, a facet and a failure type
    /// never count, and they go along without a right of their own, as do the parts. `obj` is
    /// what the caller already read of the object (see [`Placing`]). Blocks are checked by the
    /// callers.
    pub(crate) async fn placing_right<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        art: Art,
        id: Uuid,
        at: &Places,
        obj: Placing<'_>,
    ) -> Result<Option<String>> {
        let scope = ctx.subject.check_scope(art);
        let r = self.placing_right_in(c, ctx, art, id, at, obj).await?;
        if let Some(s) = scope {
            s.done(r.is_none());
        }
        Ok(r)
    }

    async fn placing_right_in<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        art: Art,
        id: Uuid,
        at: &Places,
        obj: Placing<'_>,
    ) -> Result<Option<String>> {
        if ctx.subject.may(art, ANY, at) {
            return Ok(None);
        }
        let read;
        let places: &Places = match obj.places {
            Some(p) => p,
            None => {
                let Some(st) = state_of(c, ctx.tenant, id, None).await? else {
                    return Ok(Some(ANY.to_string()));
                };
                read = st.places;
                &read
            }
        };
        let explicit: Vec<&String> = obj.types.iter().filter(|(_, imp)| !**imp).map(|(t, _)| t).collect();
        let loaded;
        let original: Option<&BTreeSet<String>> = match (obj.fresh, obj.original) {
            // an object of the running order (or of the open transaction it was created in)
            // carries only types of its first version
            (Fresh::Created | Fresh::Own, _) => None,
            (Fresh::No, Some(o)) => Some(o),
            (Fresh::No, None) => {
                loaded = Self::original_types(c, ctx.tenant, id).await?;
                Some(&loaded)
            }
        };
        let own = obj.fresh == Fresh::Own;
        let counting: Vec<&String> = explicit
            .iter()
            .copied()
            .filter(|t| original.is_none_or(|o| o.contains(*t)))
            .filter(|t| !self.model.is_facet(t) && !self.model.is_failure_type(t) && t.as_str() != i3cm_core::catalog::FAILURE)
            .filter(|t| !ctx.inactive.contains(i3cm_core::Model::module_of(t)))
            .collect();
        // whether the caller reads the object as of a type, asked once per type
        let mut shown: BTreeMap<&str, bool> = BTreeMap::new();
        for t in &counting {
            let ok = ctx.subject.may(art, t, at) || (art == Art::Place && own && ctx.subject.may(crate::order::create_art(t), t, at));
            if !ok {
                continue;
            }
            // the caller's own new object counts as readable
            if own {
                return Ok(None);
            }
            let s = self.type_shown(c, ctx, t, places, id).await?;
            shown.insert(t.as_str(), s);
            if s {
                return Ok(None);
            }
        }
        for t in counting.iter().chain(explicit.iter()) {
            let s = match shown.get(t.as_str()) {
                Some(s) => *s,
                None => {
                    let s = self.type_shown(c, ctx, t, places, id).await?;
                    shown.insert(t.as_str(), s);
                    s
                }
            };
            if s {
                return Ok(Some(t.to_string()));
            }
        }
        Ok(Some(ANY.to_string()))
    }

    /// Whether the object `id` (lying at `places`) shows to the caller as of type `t`, as its view
    /// decides it ([`Store::shows_as`]): the part of `t` or of a supertype is readable; never a type
    /// of a module inactive in the tenant.
    pub(crate) async fn type_shown<C: GenericClient>(&self, c: &C, ctx: &Ctx, t: &str, places: &Places, id: Uuid) -> Result<bool> {
        if ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
            return Ok(false);
        }
        for a in self.model.ancestors(t) {
            if self.may_obj_raw(c, ctx, Art::Read, &a.name, places, id).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The parts of an object, transitively ("part of"), without the object itself.
    async fn parts_closure<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Vec<Uuid>> {
        let mut out = Vec::new();
        let mut todo = vec![id];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(x) = todo.pop() {
            if !seen.insert(x) {
                continue;
            }
            if x != id {
                out.push(x);
            }
            // deleted parts keep their link to the whole: they are no parts any more
            todo.extend(crate::parts::live_parts(c, &self.model, tenant, x).await?);
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- module code

    /// The rooms of a module as `{path: id}`: the paths its catalog declares (`desk`,
    /// `desk/archive`) and its park room (`park`, and the rooms it declares below it). Module
    /// code resolves a declared room by its path with it.
    pub async fn module_rooms_on<C: GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<BTreeMap<String, Uuid>> {
        let mut paths: Vec<String> =
            self.model.catalog.modules.iter().find(|m| m.name == module).map(|m| m.rooms.clone()).unwrap_or_default();
        if !paths.iter().any(|p| p == "park") {
            paths.push("park".into());
        }
        let keys: Vec<String> = paths.iter().map(|p| crate::tenant::room_key(module, p)).collect();
        let by_key: std::collections::HashMap<String, Uuid> = c
            .query("SELECT name, room_id FROM module_room WHERE tenant_id=$1 AND name = ANY($2)", &[&tenant, &keys])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        Ok(paths.into_iter().zip(keys).filter_map(|(p, k)| by_key.get(&k).map(|id| (p, *id))).collect())
    }

    /// Content of an object for module code, inside the open order.
    /// `pending` names content this order staged but has not moved into the store yet
    /// (`(staging id, sha256)`).
    pub async fn content_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        pending: &[(String, String)],
    ) -> Result<(Vec<u8>, String, Option<String>)> {
        self.content_readable_on(c, ctx, id).await?;
        self.content_bytes_on(c, ctx, id, pending).await
    }

    /// The identity may read the content of the object (a live object with a type with content
    /// it may read, of an active module).
    async fn content_readable_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<()> {
        let path = Self::live_places(c, ctx.tenant, id).await?.ok_or_else(denied)?;
        let types = types_of(c, ctx.tenant, id, None).await?;
        let mut ok = false;
        for t in self.model.table_types(&types.keys().cloned().collect()) {
            if ctx.inactive.contains(i3cm_core::Model::module_of(&t))
                || !self.model.type_def(&t).map(|d| d.content.is_some()).unwrap_or(false)
            {
                continue;
            }
            if self.may_obj(c, ctx, Art::Read, &t, &path, id).await? {
                ok = true;
                break;
            }
        }
        if !ok {
            return Err(denied());
        }
        Ok(())
    }

    async fn content_bytes_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        id: Uuid,
        pending: &[(String, String)],
    ) -> Result<(Vec<u8>, String, Option<String>)> {
        let r = c
            .query_opt(
                "SELECT sha256, media_type, filename, size FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("content.none", "the object has no content"))?;
        let (sha, size): (String, i64) = (r.get(0), r.get(3));
        if size as usize > MAX_MODULE_CONTENT {
            return Err(too_large("content", size as usize));
        }
        // written earlier in this order: still in staging until the commit
        if let (Some(fs), Some((sid, _))) = (self.files_opt(), pending.iter().find(|(_, h)| *h == sha)) {
            let p = fs.root().join("staging").join(sid).join("data");
            if p.is_file() {
                let data = tokio::fs::read(&p).await.map_err(|e| BaseError::internal(format!("file store: read: {e}")))?;
                return Ok((data, r.get(1), r.get(2)));
            }
        }
        let data = match self.body_of(c, ctx.tenant, &sha, size as u64).await? {
            crate::uploads::ContentBody::Bytes(b) => b,
            crate::uploads::ContentBody::File { path, .. } => {
                tokio::fs::read(&path).await.map_err(|e| BaseError::internal(format!("file store: read: {e}")))?
            }
        };
        Ok((data, r.get(1), r.get(2)))
    }

    /// A text of an object for module code, inside the open order.
    pub async fn text_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, text_type: &str) -> Result<(String, String)> {
        let def = self
            .model
            .text_type(text_type)
            .ok_or_else(|| BaseError::invalid("text.unknown_type", "unknown text type").with("textType", text_type))?
            .clone();
        if ctx.inactive.contains(i3cm_core::Model::module_of(&def.owner)) {
            return Err(denied());
        }
        let path = Self::live_places(c, ctx.tenant, id).await?.ok_or_else(denied)?;
        let types = types_of(c, ctx.tenant, id, None).await?;
        let tables = self.model.table_types(&types.keys().cloned().collect());
        if !tables.iter().any(|t| *t == def.owner) || !self.may_obj(c, ctx, Art::Read, &def.owner, &path, id).await? {
            return Err(denied());
        }
        let r = c
            .query_opt(
                "SELECT content, media_type FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3 AND valid_to IS NULL",
                &[&ctx.tenant, &id, &text_type],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("text.none", "the object has no such text"))?;
        let content: String = r.get(0);
        if content.len() > MAX_MODULE_CONTENT {
            return Err(too_large("text", content.len()));
        }
        Ok((content, r.get(1)))
    }

    /// A text of an object by its name (`md` or `dms:md`) among the text types of the object's
    /// types, read with the caller's rights.
    pub async fn text_by_name(&self, ctx: &Ctx, id: Uuid, name: &str) -> Result<(String, String)> {
        let c = self.client().await?;
        self.text_by_name_on(&**c, ctx, id, name).await
    }

    /// `text_by_name` on a given connection (module code: the open order's).
    pub async fn text_by_name_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, name: &str) -> Result<(String, String)> {
        // state and rights first: what texts an unreadable object has is not told
        let path = Self::live_places(c, ctx.tenant, id).await?.ok_or_else(denied)?;
        let types = types_of(c, ctx.tenant, id, None).await?;
        let set: std::collections::BTreeSet<String> =
            types.keys().filter(|t| !ctx.inactive.contains(i3cm_core::Model::module_of(t))).cloned().collect();
        // only the types the caller may read take part in the search: an unreadable type neither
        // tells that it is attached nor hides a readable text of the same short name
        let mut readable = std::collections::BTreeSet::new();
        for t in self.model.table_types(&set) {
            if self.may_obj(c, ctx, Art::Read, &t, &path, id).await? {
                readable.insert(t);
            }
        }
        if readable.is_empty() {
            return Err(denied());
        }
        let tt = self
            .model
            .text_type_in(&readable, name)
            .ok_or_else(|| BaseError::not_found("text.none", "the object has no such text").with("text", name.to_string()))?
            .name
            .clone();
        self.text_on(c, ctx, id, &tt).await
    }

    /// The file of a valid ticket of the tenant (worker inputs); the ticket stays valid.
    pub async fn upload_file_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, ticket: &str) -> Result<(u64, std::path::PathBuf)> {
        self.files()?;
        let (size, path, _) = self.ticket_file_on(c, ctx.tenant, ticket).await?;
        Ok((size, path))
    }

    /// The bytes of a valid ticket of the tenant, for module code; the ticket stays valid.
    pub async fn upload_bytes_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, ticket: &str) -> Result<Vec<u8>> {
        self.files()?;
        let (size, path, _) = self.ticket_file_on(c, ctx.tenant, ticket).await?;
        if size as usize > MAX_MODULE_CONTENT {
            return Err(too_large("upload", size as usize));
        }
        tokio::fs::read(&path).await.map_err(|e| BaseError::internal(format!("file store: read ticket: {e}")))
    }

    /// Bytes from module code as a ticket of the calling account, inside the open order: the
    /// same order can attach it with `content`. A rolled back order leaves no ticket.
    pub async fn put_upload_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, data: &[u8]) -> Result<String> {
        if data.len() > MAX_MODULE_CONTENT {
            return Err(too_large("put_upload", data.len()));
        }
        self.put_ticket_on(c, ctx, data).await
    }

    /// A new ticket for the content of an object the identity may read, inside the open order
    /// (module code, `content-ticket`).
    pub async fn content_ticket_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<String> {
        self.files()?;
        self.content_readable_on(c, ctx, id).await?;
        let r = c
            .query_opt(
                "SELECT sha256, size, media_type, filename FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("content.none", "the object has no content"))?;
        let (sha, size): (String, i64) = (r.get(0), r.get(1));
        let meta = crate::blobs::UploadMeta { media_type: r.get(2), filename: r.get(3) };
        self.module_ticket_on(c, ctx, &sha, size, &meta).await
    }

    // ---------------------------------------------------------------- events on named filters

    /// A named filter that may carry events (and hooks): qualified name, entry type.
    pub fn event_filter(&self, name: &str) -> Result<(String, String)> {
        let n = qualified_filter(name)?;
        let def = self.model.named_filter(n, "").ok_or_else(|| unknown_filter(n))?;
        let ns = def.name.split(':').next().unwrap_or_default();
        let f = i3cm_core::paths::filter_in(
            &self.model,
            &def.type_name,
            &def.filter,
            i3cm_core::paths::Origin::Catalog,
            ns,
            &Default::default(),
        )?;
        if let Some(why) = if def.first.is_some() { Some("first") } else { f.not_bindable() } {
            let e = BaseError::invalid(
                "filter.not_bindable",
                "events need a filter without %me, _writable, now(), today(), paths over references or first",
            )
            .with("filter", n)
            .with("reason", why);
            return Err(if why == "first" {
                e.hint("follow the events of a named filter for the condition without `first`, then read this filter")
            } else {
                e
            });
        }
        Ok((def.name.clone(), def.type_name.clone()))
    }

    /// An event of the running order, written with its commit number (gone if it rolls back).
    pub async fn pending_filter_event<C: GenericClient>(
        &self,
        _c: &C,
        _tenant: Uuid,
        filter: &str,
        id: Uuid,
        kind: &str,
        type_name: &str,
    ) -> Result<crate::session::PendingEvent> {
        Ok(crate::session::PendingEvent {
            filter: filter.to_string(),
            object: id,
            kind: kind.to_string(),
            type_name: type_name.to_string(),
        })
    }

    /// A named filter whose events the caller may follow: its module is active in the tenant and
    /// the caller may read its entry type somewhere (otherwise it is unknown to them). Whether it
    /// may carry events is asked only then: who may not know the filter learns nothing of it.
    pub fn event_filter_for(&self, ctx: &Ctx, name: &str) -> Result<(String, String)> {
        let n = qualified_filter(name)?;
        let def = self.model.named_filter(n, "").ok_or_else(|| unknown_filter(n))?;
        let unknown = || unknown_filter(&def.name);
        if ctx.inactive.contains(i3cm_core::Model::module_of(&def.name))
            || ctx.inactive.contains(i3cm_core::Model::module_of(&def.type_name))
        {
            return Err(unknown());
        }
        let a = self.access(ctx, Art::Read, &def.type_name)?;
        if a.is_empty() {
            return Err(unknown());
        }
        self.event_filter(name)
    }

    /// The named filters of the catalog the caller can use: module active, type readable. Each with
    /// its type, filter text and whether it serves events (`events: false` for filters with %me,
    /// now(), today() or paths, which work in queries and rights only), and `openWork: true` for
    /// a filter of open work.
    pub fn named_filters_for(&self, ctx: &Ctx) -> Vec<serde_json::Value> {
        let mut out = vec![];
        for f in self.model.catalog.modules.iter().flat_map(|m| m.filters.iter()) {
            if ctx.inactive.contains(i3cm_core::Model::module_of(&f.name))
                || ctx.inactive.contains(i3cm_core::Model::module_of(&f.type_name))
            {
                continue;
            }
            let Ok(a) = self.access(ctx, Art::Read, &f.type_name) else { continue };
            if a.is_empty() {
                continue;
            }
            out.push(
                {
                    let mut v = serde_json::json!({"name": f.name, "type": f.type_name, "where": f.filter, "events": self.event_filter(&f.name).is_ok()});
                    if let Some(first) = &f.first {
                        v["first"] = serde_json::json!(first);
                    }
                    if f.open_work {
                        v["openWork"] = serde_json::json!(true);
                    }
                    v
                },
            );
        }
        out
    }

    /// Reserve a stream slot of the tenant (SSE or long poll).
    pub fn stream_slot(&self, tenant: Uuid) -> Result<StreamSlot> {
        let mut m = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        let n = m.entry(tenant).or_default();
        if *n >= MAX_EVENT_STREAMS {
            return Err(BaseError::conflict("events.too_many", "too many open event streams in this tenant")
                .with("limit", MAX_EVENT_STREAMS.to_string())
                .hint("close idle streams or poll less often"));
        }
        *n += 1;
        Ok(StreamSlot { store: self.clone(), tenant })
    }

    /// Events of a filter after `after` that the caller may see, and the last sequence number
    /// looked at (so a cursor moves on past suppressed events). An enter is shown when the caller
    /// may read the object now; a leave when it may read it now or, for an object deleted
    /// since, may read its type where it lay when it was deleted. Events carry no room: where an
    /// object lies is decided by its placements now.
    pub async fn filter_events(&self, ctx: &mut Ctx, filter: &str, after: i64) -> Result<EventPage> {
        let c = self.client().await?;
        // also for `after = 0`: a subscriber who started on an empty filter missed what was pruned
        let upto: Option<i64> = c
            .query_opt("SELECT upto FROM filter_event_gone WHERE tenant_id=$1 AND filter=$2", &[&ctx.tenant, &filter])
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        if upto.is_some_and(|u| after < u) {
            return Err(BaseError::invalid("events.gone", "events after this id are no longer kept")
                .with("retention", format!("{EVENT_RETENTION} s"))
                .hint("read the filter's current objects with a query and continue from the newest event"));
        }
        let rows = c
            .query(
                "SELECT seq, object_id, kind, type_name FROM filter_event WHERE tenant_id=$1 AND filter=$2 AND seq > $3 ORDER BY seq LIMIT $4",
                &[&ctx.tenant, &filter, &after, &EVENT_BATCH],
            )
            .await
            .map_err(db)?;
        let more = rows.len() as i64 == EVENT_BATCH;
        // a stream keeps its context for a while: ask again whether the tenant hides anything
        if !rows.is_empty() && !ctx.hides {
            ctx.hides = self.tenant_hides(&**c, ctx.tenant).await?;
        }
        let mut out = vec![];
        let mut last = after;
        for r in rows {
            let (seq, id, kind, t): (i64, Uuid, String, String) = (r.get(0), r.get(1), r.get(2), r.get(3));
            last = seq;
            let mut show = self.readable_on(&**c, ctx, id).await? && self.listed(&**c, ctx, id).await?;
            if !show
                && kind == "leave"
                && let Some(st) = state_of(&**c, ctx.tenant, id, None).await?
                && st.deleted.is_some()
            {
                // a deleted object keeps its placements: the rooms it lay in decide
                show = !ctx.inactive.contains(i3cm_core::Model::module_of(&t))
                    && ctx.subject.may(Art::Read, &t, &st.places)
                    && self.hidden_seen(&**c, ctx, id, &st.places).await?
                    && self.listed(&**c, ctx, id).await?;
            }
            if show {
                out.push(FilterEvent { seq, filter: filter.to_string(), id, kind });
            }
        }
        Ok(EventPage { events: out, next: last, more })
    }

    /// The newest event id of a filter (where a fresh subscriber starts).
    pub async fn filter_event_head(&self, ctx: &Ctx, filter: &str) -> Result<i64> {
        let c = self.client().await?;
        Ok(c.query_one(
            "SELECT greatest((SELECT coalesce(max(seq), 0) FROM filter_event WHERE tenant_id=$1 AND filter=$2), \
                                 (SELECT coalesce(max(upto), 0) FROM filter_event_gone WHERE tenant_id=$1 AND filter=$2))",
            &[&ctx.tenant, &filter],
        )
        .await
        .map_err(db)?
        .get(0))
    }

    /// Drop events older than the retention time and remember up to where per tenant.
    pub async fn prune_events(&self) -> Result<()> {
        let c = self.client().await?;
        // one statement: what is deleted is exactly what is remembered as gone, per filter
        c.execute(
            "WITH del AS (DELETE FROM filter_event WHERE at < now() - make_interval(secs => $1) RETURNING tenant_id, filter, seq) \
             INSERT INTO filter_event_gone (tenant_id, filter, upto) SELECT tenant_id, filter, max(seq) FROM del GROUP BY tenant_id, filter \
             ON CONFLICT (tenant_id, filter) DO UPDATE SET upto = greatest(filter_event_gone.upto, excluded.upto)",
            &[&(EVENT_RETENTION as f64)],
        )
        .await
        .map_err(db)?;
        c.execute("DELETE FROM drone_error WHERE at < now() - interval '7 days'", &[]).await.map_err(db)?;
        // expired locks: no longer in force anywhere, only kept until here
        c.execute("DELETE FROM lease WHERE expires_at <= now() - interval '1 hour'", &[]).await.map_err(db)?;
        Ok(())
    }

    // ---------------------------------------------------------------- drone accounts

    /// Create a drone account: an agent account with the given profiles and a token (returned
    /// once). Needs the right to grant rights.
    pub async fn create_drone(&self, ctx: &Ctx, auth: &Auth, name: &str, profiles: &[String], ttl_days: Option<i64>) -> Result<Value> {
        if !Self::may_grant_root(ctx) {
            return Err(denied().with("art", "grant"));
        }
        let name = name.trim();
        if name.is_empty() || name.len() > 100 {
            return Err(BaseError::invalid("drone.bad_name", "a drone needs a name of 1 to 100 characters"));
        }
        // `drone:<module>:<form>` is the kernel's login for a module's drone form: a name with a
        // colon could look like one
        if name.contains(':') {
            return Err(BaseError::invalid("drone.bad_name", "a drone's name has no colon").with("name", name.to_string()));
        }
        // checked before anything is written
        crate::tenant::check_ttl(ttl_days)?;
        {
            let c = self.client().await?;
            for p in profiles {
                if c.query_opt("SELECT 1 FROM profile WHERE tenant_id=$1 AND name=$2", &[&ctx.tenant, &p]).await.map_err(db)?.is_none() {
                    return Err(BaseError::not_found("profile.unknown", "no such profile")
                        .with("profile", p.clone())
                        .hint("list profiles with GET /v1/profiles"));
                }
            }
        }
        let mut attrs = serde_json::Map::new();
        attrs.insert("login".into(), json!(format!("drone:{name}")));
        attrs.insert("purpose".into(), json!("drone"));
        let op = crate::order::Op::Create {
            local: Some("d".into()),
            room: None,
            types: [("base:DroneAccount".to_string(), attrs)].into(),
            same_rooms_as: None,
            same_whole_as: None,
        };
        let mut c2 = ctx.clone();
        let res = self.execute(&mut c2, &crate::order::Order { dry_run: false, ops: vec![op], ..Default::default() }).await?;
        let id = *res.created.get("d").ok_or_else(|| BaseError::internal("drone account not created"))?;
        let rest = async {
            for p in profiles {
                self.assign(ctx, p, id).await?;
            }
            self.create_token_with(ctx, auth, Some(id), Some("drone"), ttl_days, None).await
        }
        .await;
        let issued = match rest {
            Ok(i) => i,
            Err(e) => {
                // no half-made drone: the account goes again (its assignments end with it)
                let mut c3 = ctx.clone();
                let _ = self
                    .execute(
                        &mut c3,
                        &crate::order::Order { ops: vec![crate::order::Op::Delete { id: id.to_string() }], ..Default::default() },
                    )
                    .await;
                return Err(e);
            }
        };
        Ok(json!({"id": id, "name": name, "profiles": profiles, "token": serde_json::to_value(issued).unwrap_or_default()}))
    }

    /// The drone accounts of the tenant for the control panel: identity, profiles, state, last
    /// contact, held locks, recent errors (with hint in `lang`), configuration and the queue per
    /// configured filter. Only for tenant administrators (others: not found).
    pub async fn drones(&self, ctx: &Ctx, lang: &str) -> Result<Vec<Value>> {
        if !Self::may_grant_root(ctx) {
            return Err(denied().with("art", "grant"));
        }
        let ids = self.drone_ids(ctx, None).await?;
        let mut out = vec![];
        for id in ids {
            out.push(self.drone_entry(ctx, id, lang).await?);
        }
        Ok(out)
    }

    /// One drone account for the control panel (as in `drones`).
    pub async fn drone(&self, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Value> {
        if !Self::may_grant_root(ctx) || self.drone_ids(ctx, Some(id)).await?.is_empty() {
            return Err(denied().with("art", "grant"));
        }
        self.drone_entry(ctx, id, lang).await
    }

    async fn drone_ids(&self, ctx: &Ctx, only: Option<Uuid>) -> Result<Vec<Uuid>> {
        let c = self.client().await?;
        self.drone_ids_on(&**c, ctx, only).await
    }

    async fn drone_ids_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, only: Option<Uuid>) -> Result<Vec<Uuid>> {
        let acc = type_table(self.model.require_type("base:Account")?);
        let drone = type_table(self.model.require_type("base:DroneAccount")?);
        Ok(c.query(
            &format!(
                "SELECT a.object_id FROM {acc} a JOIN {drone} d ON d.tenant_id=a.tenant_id AND d.object_id=a.object_id AND d.valid_to IS NULL AND d.deleted_at IS NULL \
                 WHERE a.tenant_id=$1 AND a.valid_to IS NULL AND a.deleted_at IS NULL AND ($2::uuid IS NULL OR a.object_id=$2) ORDER BY a.\"login\""
            ),
            &[&ctx.tenant, &only],
        )
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
    }

    /// Is the drone paused (`paused` in its `base:DroneConfig`)? Then it fetches no new work.
    pub(crate) async fn drone_paused<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<bool> {
        let Some(def) = self.model.type_def("base:DroneConfig") else { return Ok(false) };
        if !def.attributes.iter().any(|a| a.name == "paused") {
            return Ok(false);
        }
        let t = type_table(def);
        Ok(c.query_opt(
            &format!(
                "SELECT 1 FROM {t} x WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND x.\"paused\""
            ),
            &[&tenant, &id],
        )
        .await
        .map_err(db)?
        .is_some())
    }

    /// The configuration of a drone (`base:DroneConfig` on its account), if attached.
    async fn drone_config<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<Value>> {
        let Some(def) = self.model.type_def("base:DroneConfig") else { return Ok(None) };
        let t = type_table(def);
        // `paused` came later: a catalog without it reads as not paused
        let paused = if def.attributes.iter().any(|a| a.name == "paused") { "COALESCE(x.\"paused\", false)" } else { "false" };
        let row = c
            .query_opt(
                &format!(
                    "SELECT to_jsonb(x.\"filters\"), x.\"worker\", x.\"concurrency\", x.\"pollSeconds\", {paused} FROM {t} x \
                     WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL"
                ),
                &[&tenant, &id],
            )
            .await
            .map_err(db)?;
        let Some(r) = row else { return Ok(None) };
        let settings: Option<String> = c
            .query_opt(
                "SELECT content FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type='base:settings' AND valid_to IS NULL",
                &[&tenant, &id],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        let filters: Value = r.get::<_, Option<Value>>(0).unwrap_or(Value::Null);
        let filters = match filters {
            Value::Array(a) => Value::Array(a),
            Value::String(s) => serde_json::from_str(&s).unwrap_or(json!([])),
            _ => json!([]),
        };
        Ok(Some(json!({
            "filters": filters,
            "worker": r.get::<_, Option<String>>(1),
            "concurrency": r.get::<_, Option<i64>>(2),
            "pollSeconds": r.get::<_, Option<i64>>(3),
            "paused": r.get::<_, bool>(4),
            "settings": settings.and_then(|s| serde_json::from_str::<Value>(&s).ok()),
        })))
    }

    async fn drone_entry(&self, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Value> {
        let acc = type_table(self.model.require_type("base:Account")?);
        let c = self.client().await?;
        let r = c
            .query_one(
                &format!(
                    "SELECT a.\"login\", coalesce(a.\"deactivated\", false), \
                     (SELECT max(last_used) FROM {tokens} t WHERE t.tenant_id=a.tenant_id AND t.account=a.object_id), \
                     (SELECT count(*) FROM lease l WHERE l.tenant_id=a.tenant_id AND l.holder=a.object_id AND l.expires_at > now() AND NOT l.part), \
                     (SELECT count(*) FROM {tokens} t WHERE t.tenant_id=a.tenant_id AND t.account=a.object_id AND t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > now()) \
                     AND coalesce(t.last_used, t.created_at) >= now() - interval '90 days') \
                     FROM {acc} a WHERE a.tenant_id=$1 AND a.object_id=$2 AND a.valid_to IS NULL",
                    tokens = crate::credentials::TOKENS
                ),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?;
        let login: String = r.get(0);
        let deactivated: bool = r.get(1);
        let last: Option<chrono::DateTime<chrono::Utc>> = r.get(2);
        let errors: Vec<Value> = c
            .query("SELECT at, error_id, description FROM drone_error WHERE tenant_id=$1 AND account=$2 ORDER BY at DESC LIMIT $3", &[&ctx.tenant, &id, &DRONE_ERRORS_KEPT])
            .await
            .map_err(db)?
            .iter()
            .map(|e| {
                let eid: String = e.get(1);
                let hint = i3cm_core::hints::hint_in(&eid, lang, &Default::default());
                json!({"at": e.get::<_, chrono::DateTime<chrono::Utc>>(0), "errorId": eid, "description": e.get::<_, String>(2), "hint": hint})
            })
            .collect();
        let profiles: Vec<String> = c
            .query("SELECT DISTINCT profile FROM room_grant WHERE tenant_id=$1 AND holder=$2 ORDER BY profile", &[&ctx.tenant, &id])
            .await
            .map(|rows| rows.iter().map(|r| r.get(0)).collect())
            .unwrap_or_default();
        let config = self.drone_config(&**c, ctx.tenant, id).await?;
        let open_locks: i64 = r.get(3);
        let valid_tokens: i64 = r.get(4);
        // the counting below takes a connection of its own: never hold one while waiting for another
        drop(c);
        let poll = config.as_ref().and_then(|v| v["pollSeconds"].as_i64()).filter(|p| *p > 0);
        let idle_after = poll.map(|p| p.saturating_mul(3).max(DRONE_IDLE_SECS)).unwrap_or(DRONE_IDLE_SECS);
        let state = if deactivated {
            "deactivated"
        } else {
            match last {
                Some(t) if (chrono::Utc::now() - t).num_seconds() < idle_after => "active",
                _ => "idle",
            }
        };
        let filters: Vec<String> = config
            .as_ref()
            .and_then(|v| v["filters"].as_array())
            .map(|fs| fs.iter().filter_map(|f| f.as_str().map(str::to_string)).take(MAX_QUEUE_FILTERS).collect())
            .unwrap_or_default();
        let queue = self.drone_queues(ctx.tenant, id, &filters).await;
        Ok(json!({
            "id": id,
            "name": login.strip_prefix("drone:").unwrap_or(&login),
            "profiles": profiles,
            "state": state,
            "idleAfterSeconds": idle_after,
            "deactivated": deactivated,
            "lastContact": last,
            "openLocks": open_locks,
            "validTokens": valid_tokens,
            "errors": errors,
            "config": config,
            "queue": queue,
        }))
    }

    /// Open matches of the configured filters as the drone sees them (its own rights), counted
    /// up to `QUEUE_CAP` and kept `QUEUE_CACHE_SECS`, unusable filters as well; an unusable filter
    /// is reported, not raised. The drone's view is loaded once, and only on a cache miss.
    async fn drone_queues(&self, tenant: Uuid, drone: Uuid, filters: &[String]) -> Vec<Value> {
        let cached = |f: &str| {
            let m = self.queue_cache.lock().unwrap_or_else(|e| e.into_inner());
            m.get(&(tenant, drone, f.to_string())).filter(|(at, _)| at.elapsed().as_secs() < QUEUE_CACHE_SECS).map(|(_, n)| n.clone())
        };
        let mut out = vec![];
        let mut view: Option<std::result::Result<(deadpool_postgres::Object, Ctx), (String, String)>> = None;
        for f in filters {
            if let Some(n) = cached(f) {
                out.push(queue_value(f, &n));
                continue;
            }
            if view.is_none() {
                let v: Result<_> = async {
                    let c = self.client().await?;
                    // the drone's own view, also while it is deactivated (what would wait for it)
                    let dctx = self.load_ctx(&**c, tenant, drone).await?;
                    Ok((c, dctx))
                }
                .await;
                view = Some(v.map_err(|e| (e.error_id, e.description)));
            }
            let n = match view.as_ref().expect("set above") {
                Err(e) => Err(e.clone()),
                Ok((c, dctx)) => self.queue_count(c, dctx, f).await.map_err(|e| (e.error_id, e.description)),
            };
            let mut m = self.queue_cache.lock().unwrap_or_else(|e| e.into_inner());
            if m.len() > 10_000 {
                m.retain(|_, (at, _)| at.elapsed().as_secs() < QUEUE_CACHE_SECS);
            }
            m.insert((tenant, drone, f.clone()), (std::time::Instant::now(), n.clone()));
            out.push(queue_value(f, &n));
        }
        out
    }

    /// Count one filter the way a drone polls it (`POST /v1/locks {"filter": …}`): any named
    /// filter of an active module whose type the drone may read, also one with paths, `now()` or
    /// `today()`.
    async fn queue_count(&self, c: &tokio_postgres::Client, dctx: &Ctx, filter: &str) -> Result<i64> {
        let name = filter.trim_start_matches('@');
        let unknown = || unknown_filter(name);
        let def = self
            .model
            .named_filter(name, "")
            .filter(|d| !dctx.inactive.contains(i3cm_core::Model::module_of(&d.name)))
            .ok_or_else(unknown)?
            .clone();
        if dctx.inactive.contains(i3cm_core::Model::module_of(&def.type_name)) || self.access(dctx, Art::Read, &def.type_name)?.is_empty() {
            return Err(unknown());
        }
        self.count_filter(c, dctx, &def.type_name, &format!("@{}", def.name), QUEUE_CAP).await
    }

    /// Switch a drone off or on (tenant administrators). Off: its tokens stop working at once,
    /// open event streams end at their next check (within 30 s).
    pub async fn set_drone_active(&self, ctx: &Ctx, id: Uuid, active: bool) -> Result<()> {
        if !Self::may_grant_root(ctx) || self.drone_ids(ctx, Some(id)).await?.is_empty() {
            return Err(denied().with("art", "grant"));
        }
        let mut attrs = serde_json::Map::new();
        attrs.insert("deactivated".into(), json!(!active));
        let op = crate::order::Op::Update { id: id.to_string(), types: [("base:DroneAccount".to_string(), attrs)].into() };
        let mut c2 = ctx.clone();
        self.execute(&mut c2, &crate::order::Order { ops: vec![op], ..Default::default() }).await?;
        Ok(())
    }

    /// Give a drone a new token (returned once) and revoke all its other tokens at once.
    pub async fn rotate_drone_token(&self, ctx: &Ctx, id: Uuid, ttl_days: Option<i64>) -> Result<Value> {
        if !Self::may_grant_root(ctx) || self.drone_ids(ctx, Some(id)).await?.is_empty() {
            return Err(denied().with("art", "grant"));
        }
        let days = crate::tenant::check_ttl(ttl_days)?;
        let expires = chrono::Utc::now() + chrono::Duration::days(days);
        let token = crate::tenant::new_token();
        // one transaction, one rotation per drone at a time: the new token is in, every other one
        // revoked, or nothing happened
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        tx.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-rotate:' || $1::text, 0))", &[&id.to_string()])
            .await
            .map_err(db)?;
        // the account's row locked as orders lock the objects they change: a deletion or
        // deactivation of the drone waits for this rotation or comes first
        tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &id]).await.map_err(db)?;
        // still a drone of the tenant, inside the transaction that issues the token
        if self.drone_ids_on(&*tx, ctx, Some(id)).await?.is_empty() {
            return Err(denied().with("art", "grant"));
        }
        // the drone of an approved or running deployment gets its tokens on the host: a new token
        // here would strand it
        if let Some(d) = self.active_deployment_of(&*tx, ctx.tenant, Some(id)).await? {
            return Err(crate::hosts::deployment_active(d)
                .hint("the operator of the instance lets the controller fetch a new token (recoverAllowed on the deployment)"));
        }
        use crate::credentials::{self as cr, CredWrite};
        let mut w = CredWrite::new(ctx.tenant, ctx.me());
        let old: Vec<Uuid> = tx
            .query(
                &format!("SELECT t.id FROM {} t WHERE t.tenant_id=$1 AND t.account=$2 AND t.revoked_at IS NULL", cr::TOKENS),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        w.lock(&*tx, &old).await?;
        let vals =
            cr::values([("account", cr::id(id)), ("kind", json!("bearer")), ("label", json!("drone")), ("expiresAt", cr::ts(expires))]);
        let new_id = w.create(&*tx, &self.model, cr::TOKEN, &crate::tenant::hash_token(&token), vals).await?;
        let revoked = w.revoke_tokens(&*tx, &self.model, &old).await?;
        tx.commit().await.map_err(db)?;
        let issued = crate::tenant::Issued { id: new_id, token, expires_at: Some(expires) };
        Ok(json!({"token": serde_json::to_value(issued).unwrap_or_default(), "revoked": revoked}))
    }

    /// The workers: installed ones (version, signature, tools, load errors) and the ones named
    /// in drone configurations, each with the drones that use it.
    pub async fn workers(&self, ctx: &Ctx) -> Result<Vec<Value>> {
        if !Self::may_grant_root(ctx) {
            return Err(denied().with("art", "grant"));
        }
        let mut by: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        // the ids first: never hold one connection while waiting for another
        let ids = self.drone_ids(ctx, None).await?;
        let c = self.client().await?;
        for id in ids {
            if let Some(w) = self.drone_config(&**c, ctx.tenant, id).await?.and_then(|v| v["worker"].as_str().map(str::to_string)) {
                by.entry(w).or_default().push(json!(id));
            }
        }
        drop(c);
        let installed = self.workers_info.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut out = vec![];
        for w in &installed {
            let name = w["name"].as_str().unwrap_or_default().to_string();
            let mut v = w.clone();
            v["installed"] = json!(w["loadError"].is_null());
            v["drones"] = json!(by.remove(&name).unwrap_or_default());
            out.push(v);
        }
        out.extend(by.into_iter().map(|(name, drones)| json!({"name": name, "installed": false, "version": null, "signature": null, "drones": drones, "loadError": null})));
        Ok(out)
    }

    /// A drone's own entry (configuration, state, errors, queue) for its own token.
    pub async fn drone_self(&self, ctx: &Ctx, lang: &str) -> Result<Value> {
        if !ctx.subject.drone {
            return Err(BaseError::not_found("drone.not_a_drone", "this token does not belong to a drone"));
        }
        self.drone_entry(ctx, ctx.me(), lang).await
    }

    /// Whether the caller may fetch worker packages: a drone of the tenant or a tenant
    /// administrator.
    pub fn may_fetch_workers(ctx: &Ctx) -> bool {
        ctx.subject.drone || Self::may_grant_root(ctx)
    }

    /// Whether the caller may preview workers (tenant administrators).
    pub fn may_preview_workers(ctx: &Ctx) -> bool {
        Self::may_grant_root(ctx)
    }

    /// Note a failed request of a drone account for the control panel (outside the failed
    /// order's transaction).
    pub async fn note_drone_error(&self, ctx: &Ctx, e: &BaseError) {
        if !ctx.subject.drone {
            return;
        }
        if let Ok(c) = self.client().await {
            let _ = c
                .execute(
                    "INSERT INTO drone_error (tenant_id, account, error_id, description) VALUES ($1,$2,$3,$4)",
                    &[&ctx.tenant, &ctx.me(), &e.error_id, &e.description],
                )
                .await;
        }
    }

    /// Whether an account is a drone account.
    pub(crate) async fn is_drone<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<bool> {
        let Some(d) = self.model.type_def("base:DroneAccount") else { return Ok(false) };
        let t = type_table(d);
        Ok(c.query_opt(
            &format!("SELECT 1 FROM {t} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL"),
            &[&tenant, &account],
        )
        .await
        .map_err(db)?
        .is_some())
    }
}

#[cfg(test)]
mod settings_tests {
    use super::check_drone_settings;

    fn refused(s: &str) -> Option<String> {
        check_drone_settings(s)
            .err()
            .filter(|e| e.error_id == "droneconfig.secret")
            .map(|e| e.params["key"].as_str().unwrap_or_default().to_string())
    }

    #[test]
    fn credentials_are_found_in_keys_and_values() {
        assert_eq!(refused(r#"{"batch": 10, "host": "imap.example.org", "spinner": true}"#), None);
        for (s, key) in [
            (r#"{"api key": "x"}"#, "api key"),
            (r#"{"api.key": "x"}"#, "api.key"),
            (r#"{"Pass Word": "x"}"#, "Pass Word"),
            (r#"{"imap": {"passwort": "x"}}"#, "imap.passwort"),
            (r#"{"passphrase": "x"}"#, "passphrase"),
            (r#"{"imapPwd": "x"}"#, "imapPwd"),
            (r#"{"Authorization": "x"}"#, "Authorization"),
            (r#"{"cookie": "x"}"#, "cookie"),
            (r#"{"hbciPin": "1234"}"#, "hbciPin"),
            (r#"{"imap": {"url": "imaps://user:geheim@mail.example.org"}}"#, "imap.url"),
            (r#"{"header": "Bearer eyJabc"}"#, "header"),
            (r#"{"headers": {"X-Auth": "Authorization: Bearer abc"}}"#, "headers.X-Auth"),
            (r#"{"extra": "-H 'Proxy-Authorization: Basic dXNlcjpwYXNz'"}"#, "extra"),
            (r#"{"h": "Cookie: session=abcdef"}"#, "h"),
            (r#"{"h": "x Bearer abcdefgh1234"}"#, "h"),
            (r#"{"k": ["-----BEGIN PRIVATE KEY-----\nabc"]}"#, "k[0]"),
        ] {
            assert_eq!(refused(s).as_deref(), Some(key), "{s}");
        }
        // ordinary prose is fine
        assert_eq!(refused(r#"{"note": "a basic setting for the bearer of the scan"}"#), None);
        assert_eq!(refused(r#"{"note": "a basic settings profile"}"#), None);
        assert_eq!(refused(r#"{"mode": "Basic mode"}"#), None);
        assert_eq!(refused(r#"{"h": "Basic dXNlcjpwYXNz"}"#).as_deref(), Some("h"));
        // the case of the letters does not matter, padding counts, ordinary words pass
        assert_eq!(refused(r#"{"h": "Basic QUJDREVGR0g="}"#).as_deref(), Some("h"));
        assert_eq!(refused(r#"{"h": "basic VVNFUjpQQVNT"}"#).as_deref(), Some("h"));
        assert_eq!(refused(r#"{"auth": "Basic Authentication"}"#), None);
        assert_eq!(refused(r#"{"note": "basic Standard"}"#), None);
        assert_eq!(refused(r#"{"note": "basic Settings2"}"#), None);
        assert_eq!(refused(r#"{"note": "Basic Settings"}"#), None);
        // a credential word with a number, yes/no or nothing is a setting, not a credential
        assert_eq!(refused(r#"{"maxTokens": 4096, "tokenLimit": 1, "pass": 2, "pin": true, "passwordless": true, "password": ""}"#), None);
        assert_eq!(refused(r#"{"maxTokens": "4096"}"#).as_deref(), Some("maxTokens"));
        assert_eq!(refused(r#"{"password": {"value": "x"}}"#).as_deref(), Some("password"));
        assert_eq!(refused(r#"{"accessKey": "x", "a": 1}"#).as_deref(), Some("accessKey"));
        assert_eq!(refused(r#"{"s3": {"secretKeys": ["x"]}}"#).as_deref(), Some("s3.secretKeys"));
        // a URL with a user but no password is fine
        assert_eq!(refused(r#"{"url": "imaps://user@mail.example.org"}"#), None);
    }
}

#[cfg(test)]
mod secret_tests {
    use super::secret_key;

    #[test]
    fn credential_keys_are_found_as_whole_words() {
        for k in [
            "password",
            "Pass-Word",
            "smtp_password",
            "accessToken",
            "api_key",
            "apiKey",
            "imapPin",
            "PRIVATE_KEY",
            "credentials",
            "Authorization",
            "cookie",
            "pwd",
            "dbpassword",
            "clientsecret",
            "jwtsecret",
            "password1",
            "auth_tokens",
        ] {
            assert!(secret_key(k), "{k}");
        }
        for k in ["tokenizer", "cookies_allowed", "spinner", "passive", "compass", "pinned", "batch", "secretary_name"] {
            assert!(!secret_key(k), "{k}");
        }
    }
}

/// What a caller may do with an object now (see [`Store::may_now`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct May {
    pub write: bool,
    pub delete: bool,
    pub freeze: bool,
    /// May write the content (an office session edits): the right on the type part that holds
    /// the content, which a content write checks; `write` asks every explicit type.
    pub content: bool,
    /// May clone it: it is readable and carries no type that cannot be cloned (`@notClonable`,
    /// the structural types of the base). Says nothing about a target room.
    #[serde(default)]
    pub clone: bool,
    /// Per explicit type the caller can see on the object: may it write that type part now.
    #[serde(rename = "writeTypes", default)]
    pub write_types: BTreeMap<String, bool>,
}

/// The name of a named filter as a request gives it (`ns:name` or `@ns:name`), without the `@`;
/// a name without its module is 400 `filter.unknown` with a hint on spelling.
pub(crate) fn qualified_filter(name: &str) -> Result<&str> {
    let n = name.strip_prefix('@').unwrap_or(name);
    if !n.contains(':') {
        return Err(BaseError::invalid("filter.unknown", "name the filter with its module: ns:name")
            .with("filter", n)
            .hint("name the filter with its module, as GET /v1/filters lists it, for example dms:needsMd"));
    }
    Ok(n)
}

/// 404 `filter.unknown` for a named filter that does not exist, whose module is not active or
/// whose type the caller may read nowhere: the three answer alike, named `ns:name` as
/// `GET /v1/filters` lists it, with the hint of the error.
pub(crate) fn unknown_filter(name: &str) -> BaseError {
    BaseError::not_found("filter.unknown", "no such named filter").with("filter", name.strip_prefix('@').unwrap_or(name))
}

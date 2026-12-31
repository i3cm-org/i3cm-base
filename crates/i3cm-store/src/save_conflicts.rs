//! Save conflicts: a person's save that the kernel refuses (the object is frozen, the lock is
//! lost, the right to write or read is gone, the person edited an outdated state, a hook refused
//! it) is not lost. The kernel keeps the bytes as a new object in the person's own room, carrying
//! `base:SavedDocument` (the content) and `base:SaveConflict` (why): an open case.
//!
//! - One case per account, original and session (the office pass): `saveKey` is unique among the
//!   open cases of a tenant, and a later refused save with the same key becomes a new version of
//!   the case (the same bytes change nothing).
//! - Only the kernel writes a case (`saveconflict.kernel_only`); the person reads it with its
//!   earlier versions (`base:self`) and ends it through `accept` (the bytes become the original's
//!   new version), `keep` (a new object in a room of the person's choice) or `discard`. An order
//!   deleting an open case is refused (`saveconflict.use_discard`), and deleting an account with
//!   open cases needs the confirmation `save-conflicts` (`account.open_save_conflicts`).
//! - Per person at most [`MAX_SAVE_CONFLICTS`] open cases and [`MAX_SAVE_CONFLICT_BYTES`] in them,
//!   all versions counted; beyond that nothing is kept and the caller is told.
//! - Agents and drones are not diverted: they have no own room and handle errors themselves.
//!
//! The case keeps no reference to the original: a reference would protect it from deletion and
//! let the case reveal objects the person can no longer read.

use crate::context::{Ctx, db};
use crate::order::{Op, Order};
use crate::schema::{col, type_table};
use crate::session::Audit;
use crate::{Store, agents::kernel_of};
use i3cm_core::catalog::{Art, SAVE_CONFLICT, SAVED_DOCUMENT};
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value, json};
use sha2::Digest;
use std::collections::BTreeMap;
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Most open save conflicts of one person.
pub const MAX_SAVE_CONFLICTS: i64 = 100;
/// Most bytes in the open save conflicts of one person, all their versions counted (2 GiB).
pub const MAX_SAVE_CONFLICT_BYTES: i64 = 2 * 1024 * 1024 * 1024;
/// What an order confirms (`confirm`, `I3cm-Confirm`) to delete an account with open cases.
pub const CONFIRM: &str = "save-conflicts";
/// Longest text kept with a case (the kernel's or the hook's message), in characters.
const MAX_TEXT: usize = 500;
/// Most cases named in `account.open_save_conflicts`.
const MAX_LISTED: usize = 100;
/// Largest page of `GET /v1/save-conflicts`.
const MAX_PAGE: i64 = 500;
/// The media type of a case whose pass did not know the original's (made before the upgrade).
const UNKNOWN_MEDIA_TYPE: &str = "application/octet-stream";

/// Why a save did not reach its object. When several hold, the first in this order is recorded
/// ([`Reason::first`]): a case tells nothing about an object the person may not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    Unreadable,
    Denied,
    Frozen,
    LockLost,
    Outdated,
    Hook,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Unreadable => "unreadable",
            Reason::Denied => "denied",
            Reason::Frozen => "frozen",
            Reason::LockLost => "lock_lost",
            Reason::Outdated => "outdated",
            Reason::Hook => "hook",
        }
    }

    /// The reason recorded when `a` and `b` both hold.
    pub fn first(a: Reason, b: Reason) -> Reason {
        a.min(b)
    }
}

/// Where a refused save came from: the session (an office pass) with what the person saw when
/// it was opened.
#[derive(Debug, Clone)]
pub struct SaveSource {
    /// `wopi` (the online office) or `api` (the save route).
    pub source: &'static str,
    /// The public id of the pass, never its token.
    pub session: Uuid,
    pub original: Uuid,
    /// The version the editor stood on, if known.
    pub version_at_open: Option<i64>,
    /// Display name, file name and media type of the original as the person saw them.
    pub name: Option<String>,
    pub filename: Option<String>,
    pub media_type: Option<String>,
}

/// The refusal of one save.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub reason: Reason,
    /// Short, without content: the kernel's or the hook's message.
    pub text: String,
    /// The original's version when the save was refused; none for `unreadable`.
    pub version_at_save: Option<i64>,
}

/// What became of a refused save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// Kept as (a version of) this case.
    Case(Uuid),
    /// Not a person: not diverted.
    NotPerson,
    /// A limit of the person is reached: nothing was kept.
    TooMany,
}

/// Whether `t` is one of the kernel's types of a case.
pub fn is_case_type(t: &str) -> bool {
    i3cm_core::checker::is_save_conflict_type(t)
}

pub fn kernel_only(t: &str) -> BaseError {
    BaseError::conflict("saveconflict.kernel_only", "only the kernel creates, attaches, changes and detaches the types of a save conflict")
        .with("type", t.to_string())
}

pub fn use_discard(id: Uuid) -> BaseError {
    BaseError::conflict("saveconflict.use_discard", "an open save conflict ends through accept, keep or discard").with("id", id.to_string())
}

fn not_found(id: Uuid) -> BaseError {
    BaseError::not_found("saveconflict.not_found", "no such open save conflict of the caller").with("id", id.to_string())
}

/// The key of a case: the hex SHA-256 of account, original and session, each with its length so
/// that no two inputs run together.
pub fn save_key(account: Uuid, original: Uuid, session: &str) -> String {
    let mut h = sha2::Sha256::new();
    for part in [account.to_string(), original.to_string(), session.to_string()] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    hex::encode(h.finalize())
}

/// A text without control characters, at most [`MAX_TEXT`] characters.
fn short(t: &str) -> String {
    let clean: String = t.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let clean = clean.trim();
    if clean.chars().count() <= MAX_TEXT { clean.to_string() } else { clean.chars().take(MAX_TEXT - 1).chain(['…']).collect() }
}

/// An open case as the kernel reads it.
#[derive(Debug, Clone)]
struct Case {
    id: Uuid,
    /// The case's attributes (`base:SaveConflict`).
    fields: Map<String, Value>,
    sha256: String,
    size: i64,
    media_type: String,
    filename: Option<String>,
    version: i64,
}

impl Case {
    fn original(&self) -> Option<Uuid> {
        self.fields.get("original").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok())
    }

    fn text(&self, k: &str) -> Option<&str> {
        self.fields.get(k).and_then(Value::as_str)
    }

    /// The case as the caller's list shows it.
    fn json(&self) -> Value {
        let f = |k: &str| self.fields.get(k).cloned().unwrap_or(Value::Null);
        json!({
            "id": self.id, "version": self.version, "original": f("original"), "originalName": f("originalName"),
            "reason": f("reason"), "text": f("text"), "source": f("source"), "savedAt": f("savedAt"),
            "versionAtOpen": f("versionAtOpen"), "versionAtSave": f("versionAtSave"),
            "size": self.size, "mediaType": self.media_type, "filename": self.filename,
        })
    }
}

impl Store {
    fn case_table(&self) -> Result<String> {
        Ok(type_table(self.model.require_type(SAVE_CONFLICT)?))
    }

    /// The open cases matching `cond` (over `x`, the case table, `p`, its placement, and `c`,
    /// its content), with their content.
    async fn cases_where<C: GenericClient>(
        &self,
        c: &C,
        cond: &str,
        params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
        tail: &str,
    ) -> Result<Vec<Case>> {
        let tb = self.case_table()?;
        let rows = c
            .query(
                &format!(
                    "SELECT x.object_id, to_jsonb(x), c.sha256, c.size, c.media_type, c.filename, coalesce(o.last_txn, o.created_txn) FROM {tb} x \
                     JOIN object o ON o.tenant_id=x.tenant_id AND o.id=x.object_id \
                     JOIN content c ON c.tenant_id=x.tenant_id AND c.object_id=x.object_id AND c.valid_to IS NULL \
                     JOIN object_room p ON p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.valid_to IS NULL \
                     WHERE x.valid_to IS NULL AND x.deleted_at IS NULL AND {cond} {tail}"
                ),
                params,
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| {
                let mut fields: Map<String, Value> = match r.get::<_, Value>(1) {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                for k in ["tenant_id", "object_id", "valid_from", "valid_to", "deleted_at", "pending_tx", "closing_tx"] {
                    fields.remove(k);
                }
                Case { id: r.get(0), fields, sha256: r.get(2), size: r.get(3), media_type: r.get(4), filename: r.get(5), version: r.get(6) }
            })
            .collect())
    }

    /// The open case with key `key`.
    async fn case_by_key<C: GenericClient>(&self, c: &C, tenant: Uuid, key: &str) -> Result<Option<Case>> {
        Ok(self
            .cases_where(c, &format!("x.tenant_id=$1 AND x.{}=$2", col("saveKey")), &[&tenant, &key], "LIMIT 1")
            .await?
            .into_iter()
            .next())
    }

    /// The caller's open case `id` (`saveconflict.not_found` for anyone else's or none).
    async fn own_case<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<Case> {
        let Some(room) = self.personal_room_on(c, ctx.tenant, ctx.me()).await? else { return Err(not_found(id)) };
        self.cases_where(c, "x.tenant_id=$1 AND x.object_id=$2 AND p.room_id=$3", &[&ctx.tenant, &id, &room], "")
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| not_found(id))
    }

    /// Open cases of `account` and the bytes in them, every version counted.
    async fn case_usage<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<(i64, i64)> {
        let Some(room) = self.personal_room_on(c, tenant, account).await? else { return Ok((0, 0)) };
        let tb = self.case_table()?;
        let r = c
            .query_one(
                &format!(
                    "WITH open AS (SELECT x.object_id FROM {tb} x JOIN object_room p ON p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.valid_to IS NULL \
                     WHERE x.tenant_id=$1 AND p.room_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL) \
                     SELECT (SELECT count(*) FROM open), \
                            (SELECT coalesce(sum(c.size), 0)::bigint FROM content c WHERE c.tenant_id=$1 AND c.object_id IN (SELECT object_id FROM open))"
                ),
                &[&tenant, &room],
            )
            .await
            .map_err(db)?;
        Ok((r.get(0), r.get(1)))
    }

    /// Whether a refused save of `ctx` with key `key` could still be kept: its case exists (a new
    /// version meets only the byte limit), or the person has fewer than [`MAX_SAVE_CONFLICTS`]
    /// open cases. Checked before the body of a save is read. False for agents and drones (they
    /// are not diverted).
    pub async fn save_conflict_possible(&self, ctx: &Ctx, key: &str) -> Result<bool> {
        let c = self.client().await?;
        if !self.is_person_on(&**c, ctx.tenant, ctx.me()).await? {
            return Ok(false);
        }
        if self.case_by_key(&**c, ctx.tenant, key).await?.is_some() {
            return Ok(true);
        }
        Ok(self.case_usage(&**c, ctx.tenant, ctx.me()).await?.0 < MAX_SAVE_CONFLICTS)
    }

    /// Keep the bytes of a refused save of the person `ctx` as an open case: a new case, or a new
    /// version of the case of the same session (the same bytes as its current content change
    /// nothing and answer the case again). The case is written by the kernel, in a transaction of
    /// the person (function `save_conflict`, or `save_conflict_version` for a new version).
    pub async fn keep_refused_save(&self, ctx: &Ctx, src: &SaveSource, refusal: &Refusal, data: &[u8]) -> Result<Kept> {
        {
            let c = self.client().await?;
            if ctx.subject.account.is_nil() || !self.is_person_on(&**c, ctx.tenant, ctx.me()).await? {
                return Ok(Kept::NotPerson);
            }
        }
        let key = save_key(ctx.me(), src.original, &src.session.to_string());
        // the bytes first, without a database connection held for the file store
        let (sha, staged) = match self.files_opt() {
            Some(fs) => {
                let (st, sha) = fs.stage_bytes(data).await?;
                (sha, st)
            }
            None => {
                let c = self.client().await?;
                self.stage_bytes(&**c, data).await?
            }
        };
        let cleanup = |st: &Option<String>| {
            if let (Some(st), Some(fs)) = (st, self.files_opt()) {
                fs.remove_staging(st);
            }
        };
        // the function of the transaction depends on whether the case exists; checked again
        // under the person's lock, and tried once more when another save came first
        let mut tries = 0;
        loop {
            tries += 1;
            let exists = {
                let c = self.client().await?;
                self.case_by_key(&**c, ctx.tenant, &key).await?.is_some()
            };
            let res = self.keep_once(ctx, src, refusal, &key, &sha, data.len() as i64, &staged, exists).await;
            let (kept, written) = match res {
                Ok(Some(x)) => x,
                Ok(None) if tries < 3 => continue,
                Ok(None) => (Err(BaseError::conflict("order.retry", "the save conflict changed meanwhile; try again")), false),
                Err(e) => (Err(e), false),
            };
            // the staged bytes went into the case, or are not needed
            if !written {
                cleanup(&staged);
            }
            if let Ok(Kept::Case(id)) = &kept {
                tracing::info!(case = %id, object = %src.original, account = %ctx.me(), reason = refusal.reason.as_str(), "a refused save was kept as a save conflict");
            }
            return kept;
        }
    }

    /// One try of [`Store::keep_refused_save`]: what became of the save and whether the staged
    /// bytes were written; `None` when the case appeared or went between the first look
    /// (`exists`) and the person's lock.
    #[allow(clippy::too_many_arguments)]
    async fn keep_once(
        &self,
        ctx: &Ctx,
        src: &SaveSource,
        refusal: &Refusal,
        key: &str,
        sha: &str,
        size: i64,
        staged: &Option<String>,
        exists: bool,
    ) -> Result<Option<(Result<Kept>, bool)>> {
        /// What the look under the person's lock decided.
        enum Step {
            Write(Order),
            Done(Kept),
            Again,
        }
        let function = if exists { "save_conflict_version" } else { "save_conflict" };
        let mut sess = self.begin(ctx, &Audit { module: None, function: Some(function.into()), tool: None }).await?;
        let prepared: Result<Step> = async {
            // the person's lock (the one their own room is made under): the limits count all
            // the person's cases, and the key names the person, so it covers the key as well
            let c = sess.client();
            c.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&format!("person_room|{}|{}", ctx.tenant, ctx.me())])
                .await
                .map_err(db)?;
            let case = self.case_by_key(c, ctx.tenant, key).await?;
            if case.is_some() != exists {
                return Ok(Step::Again);
            }
            let (count, bytes) = self.case_usage(c, ctx.tenant, ctx.me()).await?;
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
            let mut fields = Map::new();
            fields.insert("reason".into(), json!(refusal.reason.as_str()));
            fields.insert("text".into(), json!(short(&refusal.text)));
            fields.insert("versionAtOpen".into(), json!(src.version_at_open));
            fields.insert("versionAtSave".into(), json!(refusal.version_at_save));
            fields.insert("savedAt".into(), json!(now));
            let media = src.media_type.clone().unwrap_or_else(|| UNKNOWN_MEDIA_TYPE.into());
            match case {
                Some(case) => {
                    if case.sha256 == sha {
                        return Ok(Step::Done(Kept::Case(case.id)));
                    }
                    if bytes + size > MAX_SAVE_CONFLICT_BYTES {
                        return Ok(Step::Done(Kept::TooMany));
                    }
                    let id = case.id.to_string();
                    let ops = vec![
                        Op::SetContent {
                            id: id.clone(),
                            sha256: sha.to_string(),
                            media_type: case.media_type.clone(),
                            size,
                            filename: case.filename.clone(),
                            staged: staged.clone(),
                        },
                        Op::Update { id, types: BTreeMap::from([(SAVE_CONFLICT.to_string(), fields)]) },
                    ];
                    Ok(Step::Write(Order { ops, ..Default::default() }))
                }
                None => {
                    if count >= MAX_SAVE_CONFLICTS || bytes + size > MAX_SAVE_CONFLICT_BYTES {
                        return Ok(Step::Done(Kept::TooMany));
                    }
                    let room = self.personal_room_in(&mut sess, ctx).await?;
                    fields.insert("original".into(), json!(src.original.to_string()));
                    if let Some(n) = src.name.as_deref().filter(|n| !n.is_empty()) {
                        fields.insert("originalName".into(), json!(n));
                    }
                    fields.insert("session".into(), json!(src.session.to_string()));
                    fields.insert("source".into(), json!(src.source));
                    fields.insert("saveKey".into(), json!(key));
                    let ops = vec![
                        Op::Create {
                            local: Some("case".into()),
                            room: Some(room.to_string()),
                            same_rooms_as: None,
                            same_whole_as: None,
                            types: BTreeMap::from([(SAVED_DOCUMENT.to_string(), Map::new()), (SAVE_CONFLICT.to_string(), fields)]),
                        },
                        Op::SetContent {
                            id: "case".into(),
                            sha256: sha.to_string(),
                            media_type: media,
                            size,
                            filename: src.filename.clone(),
                            staged: staged.clone(),
                        },
                    ];
                    Ok(Step::Write(Order { ops, ..Default::default() }))
                }
            }
        }
        .await;
        match prepared {
            Ok(Step::Write(order)) => {
                // the kernel's write, without module code: no hook runs on the types of a case
                let mut k = kernel_of(ctx);
                let res = self.execute_plain_in(sess, &mut k, &order).await;
                let ok = res.is_ok();
                let kept = res
                    .map(|r| Kept::Case(r.created.get("case").copied().or_else(|| order.ops.iter().find_map(op_id)).unwrap_or_default()));
                Ok(Some((kept, ok)))
            }
            Ok(Step::Done(k)) => {
                sess.abort().await;
                Ok(Some((Ok(k), false)))
            }
            Ok(Step::Again) => {
                sess.abort().await;
                Ok(None)
            }
            Err(e) => {
                sess.abort().await;
                Err(e)
            }
        }
    }

    /// A save of session `session` reached the original with exactly the bytes of the open case
    /// of that session (the person chose to overwrite in the office): the case ends as `accept`
    /// would end it, without a second write. Other bytes leave it open. Answers whether it ended.
    pub async fn end_case_by_save(&self, ctx: &Ctx, original: Uuid, session: Uuid, sha: &str) -> Result<bool> {
        let key = save_key(ctx.me(), original, &session.to_string());
        let case = {
            let c = self.client().await?;
            self.case_by_key(&**c, ctx.tenant, &key).await?
        };
        let Some(case) = case.filter(|c| c.sha256 == sha) else { return Ok(false) };
        // a refused save that added another version since leaves the case open
        match self.end_case(ctx, case.id, "accept", Some(sha)).await {
            Ok(_) => Ok(true),
            Err(e) if e.error_id == "order.retry" || e.error_id == "saveconflict.not_found" => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// End case `id` (the kernel deletes it) in a transaction of the person with `function`,
    /// as [`Store::person_order_ending_case`] does, with no order of the person after it.
    async fn end_case(&self, ctx: &Ctx, id: Uuid, function: &str, sha: Option<&str>) -> Result<i64> {
        let mut sess = self.begin(ctx, &Audit { module: None, function: Some(function.into()), tool: None }).await?;
        let mut k = kernel_of(ctx);
        if let Err(e) = self.delete_case_in(&mut sess, ctx, &mut k, id, sha).await {
            sess.discard_staged(self);
            sess.abort().await;
            return Err(e);
        }
        let res = sess.finish(self, &mut k, true).await?;
        tracing::info!(case = %id, account = %ctx.me(), function, "a save conflict ended");
        Ok(res.txn)
    }

    /// In the person's transaction `sess`: case `id`, still the caller's open case there, is
    /// deleted by the kernel (`k`). No hook of module code runs on the types of a case. Under the
    /// person's lock, the one a refused save keeps its bytes under, so that no new version
    /// arrives between the look and the delete; with `sha`, a case whose content is no longer
    /// those bytes (a refused save added a version since the caller read it) answers
    /// `order.retry` and stays open.
    async fn delete_case_in(&self, sess: &mut crate::session::Session, ctx: &Ctx, k: &mut Ctx, id: Uuid, sha: Option<&str>) -> Result<()> {
        let c = sess.client();
        c.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&format!("person_room|{}|{}", ctx.tenant, ctx.me())])
            .await
            .map_err(db)?;
        let Ok(case) = self.own_case(c, ctx, id).await else {
            return Err(not_found(id));
        };
        if sha.is_some_and(|s| s != case.sha256) {
            return Err(BaseError::conflict("order.retry", "a refused save added a newer version to this case")
                .with("id", id.to_string())
                .hint("read the case again and repeat the request"));
        }
        sess.apply(self, k, &Op::Delete { id: id.to_string() }).await.map(|_| ())
    }

    /// `GET /v1/save-conflicts`: the caller's open cases, newest first: of one original, saved
    /// at or after `since`, at most `limit` (default 100, at most 500) after the case `after` of
    /// the previous page. `{cases, next}`.
    pub async fn save_conflicts(
        &self,
        ctx: &Ctx,
        original: Option<Uuid>,
        since: Option<&str>,
        limit: Option<i64>,
        after: Option<Uuid>,
    ) -> Result<Value> {
        let limit = limit.unwrap_or(100);
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(BaseError::invalid("saveconflict.bad_limit", "limit is 1 to 500").with("max", MAX_PAGE));
        }
        let since = match since {
            Some(s) => Some(
                chrono::DateTime::parse_from_rfc3339(s)
                    .map_err(|_| {
                        BaseError::invalid("saveconflict.bad_since", "since is a point in time (RFC 3339)").with("since", s.to_string())
                    })?
                    .with_timezone(&chrono::Utc),
            ),
            None => None,
        };
        let c = self.client().await?;
        let Some(room) = self.personal_room_on(&**c, ctx.tenant, ctx.me()).await? else {
            return Ok(json!({"cases": [], "next": null}));
        };
        let saved = col("savedAt");
        let orig = original.map(|o| o.to_string());
        let anchor: Option<(chrono::DateTime<chrono::Utc>, Uuid)> = match after {
            Some(a) => {
                let tb = self.case_table()?;
                // only a case that lay in the caller's own room anchors a page (also one ended
                // since): no other person's case is told apart from none
                let r = c
                    .query_opt(
                        &format!(
                            "SELECT x.{saved}, x.object_id FROM {tb} x WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL \
                             AND EXISTS (SELECT 1 FROM object_room p WHERE p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.room_id=$3)"
                        ),
                        &[&ctx.tenant, &a, &room],
                    )
                    .await
                    .map_err(db)?;
                Some(r.map(|r| (r.get(0), r.get(1))).ok_or_else(|| {
                    BaseError::invalid("saveconflict.bad_after", "after names a case of the previous page").with("after", a.to_string())
                })?)
            }
            None => None,
        };
        let since_t = since;
        let (at, aid) = (anchor.map(|a| a.0), anchor.map(|a| a.1));
        let cond = format!(
            "x.tenant_id=$1 AND p.room_id=$2 AND ($3::text IS NULL OR x.\"original\"=$3) AND ($4::timestamptz IS NULL OR x.{saved} >= $4) \
             AND ($5::timestamptz IS NULL OR (x.{saved}, x.object_id) < ($5, $6))"
        );
        let mut cases = self
            .cases_where(
                &**c,
                &cond,
                &[&ctx.tenant, &room, &orig, &since_t, &at, &aid],
                &format!("ORDER BY x.{saved} DESC, x.object_id DESC LIMIT {}", limit + 1),
            )
            .await?;
        let more = cases.len() as i64 > limit;
        cases.truncate(limit as usize);
        let next = if more { cases.last().map(|c| json!(c.id)) } else { None };
        Ok(json!({"cases": cases.iter().map(Case::json).collect::<Vec<_>>(), "next": next}))
    }

    /// `POST /v1/save-conflicts/{id}/accept`: one order of the person writes the case's content
    /// as the original's new version (by its hash: rights, locks, freezing and hooks as for any
    /// save; `expectVersion` the version of the original the person saw), and the kernel deletes
    /// the case in the same transaction (function `accept`). A refusal leaves the case open. A
    /// case without media type or file name (kept from a pass made before the upgrade) leaves
    /// the original's.
    pub async fn save_conflict_accept(&self, ctx: &Ctx, id: Uuid, expect: Option<i64>) -> Result<Value> {
        let case = {
            let c = self.client().await?;
            self.own_case(&**c, ctx, id).await?
        };
        let expect = expect.ok_or_else(|| {
            BaseError::invalid("saveconflict.expect_version_required", "accept needs expectVersion: the version of the original you saw")
        })?;
        let original = case.original().ok_or_else(|| BaseError::not_found("object.not_found", "object not found"))?;
        // a case kept from a pass made before the upgrade knows neither media type nor file
        // name: the original keeps its own (written only when the person may write it)
        let (mut media_type, mut filename) = (case.media_type.clone(), case.filename.clone());
        if media_type == UNKNOWN_MEDIA_TYPE || filename.is_none() {
            let c = self.client().await?;
            let current = c
                .query_opt(
                    "SELECT media_type, filename FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                    &[&ctx.tenant, &original],
                )
                .await
                .map_err(db)?;
            if let Some(r) = current {
                if media_type == UNKNOWN_MEDIA_TYPE {
                    media_type = r.get(0);
                }
                if filename.is_none() {
                    filename = r.get(1);
                }
            }
        }
        let order = Order {
            ops: vec![Op::SetContent {
                id: original.to_string(),
                sha256: case.sha256.clone(),
                media_type,
                size: case.size,
                filename,
                staged: None,
            }],
            expect: BTreeMap::from([(original.to_string(), expect)]),
            ..Default::default()
        };
        let res = self.person_order_ending_case(ctx, id, &case.sha256, "accept", &order).await?;
        Ok(json!({"id": id, "original": original, "txn": res.txn}))
    }

    /// `POST /v1/save-conflicts/{id}/keep`: one order of the person creates a new object in
    /// `room` with `types` (a map of type to values, or a list of type names) and the case's bytes
    /// (by their hash), its file name and media type; `name`, else the original's name, fills a
    /// text attribute `name` of those types the caller left empty. The person's `create` right,
    /// the hooks of the modules of `types` and the room's rules apply; the kernel deletes the case
    /// in the same transaction (function `keep`). A refusal leaves the case open.
    pub async fn save_conflict_keep(&self, ctx: &Ctx, id: Uuid, room: &str, types: &Value, name: Option<&str>) -> Result<Value> {
        let case = {
            let c = self.client().await?;
            self.own_case(&**c, ctx, id).await?
        };
        let mut types: BTreeMap<String, Map<String, Value>> = match types {
            Value::Array(a) => a.iter().filter_map(Value::as_str).map(|t| (t.to_string(), Map::new())).collect(),
            Value::Object(o) => o.iter().map(|(t, v)| (t.clone(), v.as_object().cloned().unwrap_or_default())).collect(),
            _ => BTreeMap::new(),
        };
        if types.is_empty() {
            return Err(BaseError::invalid("saveconflict.no_content_type", "keep needs types, one of them with content")
                .hint("name the types of the new object, e.g. {\"types\": [\"ns:Document\"]}"));
        }
        if let Some(t) = types.keys().find(|t| is_case_type(t)) {
            return Err(kernel_only(t));
        }
        // the types (with what they imply) must hold content; unknown types are the order's to refuse
        if types.keys().all(|t| self.model.type_def(t).is_some()) {
            let explicit: std::collections::BTreeSet<String> = types.keys().cloned().collect();
            let closure = self.model.implied_closure_in(&explicit, &ctx.inactive);
            let content = closure.iter().any(|t| self.model.ancestors(t).iter().any(|d| d.content.is_some()));
            if !content {
                return Err(BaseError::invalid("saveconflict.no_content_type", "none of the types holds content")
                    .with("types", types.keys().cloned().collect::<Vec<_>>()));
            }
        }
        if let Some(n) = name.map(str::to_string).or_else(|| case.text("originalName").map(str::to_string)).filter(|n| !n.is_empty()) {
            for (t, values) in types.iter_mut() {
                let has_name = self.model.ancestors(t).iter().any(|d| {
                    d.attributes
                        .iter()
                        .any(|a| a.name == "name" && !a.list && i3cm_core::values::Col::of(&a.vt) == i3cm_core::values::Col::Text)
                });
                if has_name && !values.contains_key("name") {
                    values.insert("name".into(), json!(n));
                    break;
                }
            }
        }
        let order = Order {
            ops: vec![
                Op::Create { local: Some("kept".into()), room: Some(room.to_string()), same_rooms_as: None, same_whole_as: None, types },
                Op::SetContent {
                    id: "kept".into(),
                    sha256: case.sha256.clone(),
                    media_type: case.media_type.clone(),
                    size: case.size,
                    filename: case.filename.clone(),
                    staged: None,
                },
            ],
            ..Default::default()
        };
        let res = self.person_order_ending_case(ctx, id, &case.sha256, "keep", &order).await?;
        Ok(json!({"id": id, "created": res.created.get("kept"), "txn": res.txn}))
    }

    /// `POST /v1/save-conflicts/{id}/discard`: the kernel deletes the caller's case (function
    /// `discard`).
    pub async fn save_conflict_discard(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        {
            let c = self.client().await?;
            self.own_case(&**c, ctx, id).await?;
        }
        let txn = self.end_case(ctx, id, "discard", None).await?;
        Ok(json!({"id": id, "txn": txn}))
    }

    /// One transaction of the person with `function`: the kernel deletes case `id`, then the
    /// person's `order` runs (with the hooks of module code). A refusal rolls both back.
    async fn person_order_ending_case(&self, ctx: &Ctx, id: Uuid, sha: &str, function: &str, order: &Order) -> Result<crate::OrderResult> {
        let mut sess = self.begin(ctx, &Audit { module: None, function: Some(function.into()), tool: None }).await?;
        let mut k = kernel_of(ctx);
        if let Err(e) = self.delete_case_in(&mut sess, ctx, &mut k, id, Some(sha)).await {
            sess.discard_staged(self);
            sess.abort().await;
            return Err(e);
        }
        let mut pctx = ctx.clone();
        for (k, v) in &order.expect {
            if let Ok(id) = Uuid::parse_str(k) {
                pctx.order.expect.insert(id, *v);
            }
        }
        let res = self.execute_in_session(sess, &mut pctx, order).await?;
        tracing::info!(case = %id, account = %ctx.me(), function, "a save conflict ended");
        Ok(res)
    }

    /// The delete of an account ends its open save conflicts only when confirmed: among `objects`
    /// (what ends with its own room), the open cases refuse it with `account.open_save_conflicts`
    /// (up to 100 named: id, account, reason, `savedAt`, size, and `original` when the caller may
    /// read it; `total`).
    pub(crate) async fn refuse_open_cases<C: GenericClient>(&self, c: &C, ctx: &Ctx, objects: &[Uuid]) -> Result<()> {
        if objects.is_empty() {
            return Ok(());
        }
        let cases =
            self.cases_where(c, "x.tenant_id=$1 AND x.object_id = ANY($2)", &[&ctx.tenant, &objects], "ORDER BY x.object_id").await?;
        if cases.is_empty() {
            return Ok(());
        }
        let mut listed = vec![];
        for case in cases.iter().take(MAX_LISTED) {
            let account: Option<Uuid> = c
                .query_opt(
                    "SELECT r.account FROM object_room p JOIN person_room r ON r.tenant_id=p.tenant_id AND r.room_id=p.room_id \
                     WHERE p.tenant_id=$1 AND p.object_id=$2 AND p.valid_to IS NULL LIMIT 1",
                    &[&ctx.tenant, &case.id],
                )
                .await
                .map_err(db)?
                .map(|r| r.get(0));
            let original = match case.original() {
                Some(o) if self.readable_on(c, ctx, o).await? => json!(o),
                _ => Value::Null,
            };
            let f = |k: &str| case.fields.get(k).cloned().unwrap_or(Value::Null);
            listed.push(json!({"id": case.id, "account": account, "reason": f("reason"), "savedAt": f("savedAt"), "size": case.size, "original": original}));
        }
        Err(BaseError::conflict("account.open_save_conflicts", "the account has open save conflicts; they would end with it")
            .with("cases", Value::Array(listed))
            .with("total", cases.len() as u64)
            .hint("ask the person to end them, or repeat the delete with \"confirm\": [\"save-conflicts\"] (I3cm-Confirm: save-conflicts)"))
    }

    /// Why a save of `ctx` on object `id` is refused beside `fallback`: the first of `unreadable`,
    /// `denied`, `frozen` that holds (in that order), else `fallback`; with the object's version
    /// when it may be read. Nothing of an unreadable object is read. When the object may be read
    /// and written, a `fallback` of `unreadable` or `denied` (an `object.not_found` or
    /// `rights.denied` of the save's order) came from module code, about another object: `hook`.
    pub async fn refusal_reason(&self, ctx: &Ctx, id: Uuid, fallback: Reason) -> Result<(Reason, Option<i64>)> {
        let c = self.client().await?;
        let has_content = |t: &str| self.model.type_def(t).map(|d| d.content.is_some()).unwrap_or(false);
        let (t, path) = match self.type_seen(&**c, ctx, id, has_content).await {
            Ok((t, path, _)) => (t, path),
            Err(e) if matches!(e.error_id.as_str(), "object.not_found" | "type.no_such_part") => return Ok((Reason::Unreadable, None)),
            Err(e) => return Err(e),
        };
        if !self.may_obj(&**c, ctx, Art::Read, &t, &path, id).await? {
            return Ok((Reason::Unreadable, None));
        }
        let version: Option<i64> = c
            .query_opt("SELECT coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        if !self.may_obj(&**c, ctx, Art::Write, &t, &path, id).await? {
            return Ok((Reason::first(Reason::Denied, fallback), version));
        }
        let fallback = match fallback {
            Reason::Unreadable | Reason::Denied => Reason::Hook,
            r => r,
        };
        if crate::read::frozen_version(&**c, ctx.tenant, id).await?.is_some() {
            return Ok((Reason::first(Reason::Frozen, fallback), version));
        }
        Ok((fallback, version))
    }
}

/// The object an operation names (the case a new version is written to).
fn op_id(op: &Op) -> Option<Uuid> {
    match op {
        Op::SetContent { id, .. } | Op::Update { id, .. } => Uuid::parse_str(id).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_keep_their_parts_apart() {
        let (a, o) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(save_key(a, o, "s"), save_key(a, o, "s"));
        assert_ne!(save_key(a, o, "s"), save_key(a, o, "t"));
        assert_ne!(save_key(a, o, "s"), save_key(o, a, "s"));
        assert_eq!(save_key(a, o, "s").len(), 64);
    }

    #[test]
    fn the_first_reason_wins() {
        assert_eq!(Reason::first(Reason::Hook, Reason::Unreadable), Reason::Unreadable);
        assert_eq!(Reason::first(Reason::LockLost, Reason::Denied), Reason::Denied);
        assert_eq!(Reason::first(Reason::Outdated, Reason::Frozen), Reason::Frozen);
        assert_eq!(Reason::first(Reason::Outdated, Reason::LockLost), Reason::LockLost);
    }

    #[test]
    fn texts_are_short_and_plain() {
        assert_eq!(short(" a\nb "), "a b");
        assert_eq!(short(&"x".repeat(900)).chars().count(), MAX_TEXT);
    }
}

//! The routes of a backup reader: `GET /v1/backup/tenants`, `GET /v1/backup/tenants/{id}/changes`
//! and contents of other tenants through `GET /v1/objects/{id}/content?tenant=…`. Only an
//! account with the right `backup` may use them; the right gives nothing at any other route.
//!
//! A running answer (the rows of `changes`, a content) checks the caller again before a piece
//! once 60 seconds ([`RECHECK_SECS`]) have passed since its last check: its token, its account,
//! its right and its scope as the next request would. When one of them no longer holds, the
//! answer breaks off instead of sending the piece (without the end line of `changes`).

use crate::{ApiError, R, auth};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::Store;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Seconds between the checks of a running answer (60; tests set less).
pub static RECHECK_SECS: AtomicU64 = AtomicU64::new(60);

/// Whether the caller of `h` still holds the right `backup` with `tenant` in its scope: token,
/// account, assignment and scope checked as for a new request.
async fn still_allowed(s: &Store, h: &HeaderMap, tenant: Uuid) -> bool {
    match auth(s, h).await {
        Ok(r) => s.backup_right(&r.ctx).await.is_ok_and(|sc| sc.covers(tenant)),
        Err(_) => false,
    }
}

type Chunks = std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<axum::body::Bytes, std::io::Error>> + Send>>;

/// The body `inner`, checked again while it is sent: before a piece is sent, when the last check
/// lies [`RECHECK_SECS`] or more back (also when the piece itself took that long to come). Once
/// the caller has lost the right or the tenant, it ends with an error instead of the piece (the
/// client sees the answer break off), so nothing leaves later than one interval after a check.
fn guarded(s: Store, h: HeaderMap, tenant: Uuid, inner: Chunks) -> Chunks {
    let state = (inner, std::time::Instant::now(), s, h, false);
    Box::pin(futures_util::stream::unfold(state, move |(mut inner, mut last, s, h, done)| async move {
        if done {
            return None;
        }
        let item = inner.next().await?;
        let every = std::time::Duration::from_secs(RECHECK_SECS.load(Ordering::Relaxed).max(1));
        if last.elapsed() >= every {
            if !still_allowed(&s, &h, tenant).await {
                tracing::info!(%tenant, "a running backup answer broke off: the caller lost the right or the tenant");
                return Some((Err(std::io::Error::other("the right to read this backup ended")), (inner, last, s, h, true)));
            }
            last = std::time::Instant::now();
        }
        Some((item, (inner, last, s, h, false)))
    }))
}

/// Downloads of contents running per account with the right `backup` (this process).
static DOWNLOADS: Mutex<Option<HashMap<Uuid, u32>>> = Mutex::new(None);
/// Answers of `changes` running per account (this process); each holds a database connection.
static CHANGES: Mutex<Option<HashMap<Uuid, u32>>> = Mutex::new(None);
/// Seconds a caller beyond the limit waits before it tries again (`Retry-After`).
const RETRY_SECS: u64 = 5;

/// The most concurrent downloads per account with the right `backup` (`I3CM_BACKUP_DOWNLOADS`,
/// default 8).
pub fn downloads_limit() -> Result<u32, BaseError> {
    match std::env::var("I3CM_BACKUP_DOWNLOADS") {
        Err(_) => Ok(8),
        Ok(v) => v.trim().parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
            BaseError::invalid("config.bad_value", "I3CM_BACKUP_DOWNLOADS must be a whole number above 0")
                .with("setting", "I3CM_BACKUP_DOWNLOADS")
                .with("value", v)
        }),
    }
}

/// A slot of a running answer, given back when the answer's body is dropped.
struct Slot(Uuid, &'static Mutex<Option<HashMap<Uuid, u32>>>);

impl Drop for Slot {
    fn drop(&mut self) {
        let mut g = self.1.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = g.as_mut()
            && let Some(n) = m.get_mut(&self.0)
        {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&self.0);
            }
        }
    }
}

/// A slot among the contents (`DOWNLOADS`) or the answers of `changes` (`CHANGES`) of an account,
/// at most [`downloads_limit`] of each at once; beyond: `429 backup.too_many` with `Retry-After`.
fn take_slot(account: Uuid, map: &'static Mutex<Option<HashMap<Uuid, u32>>>, what: &str) -> Result<Slot, BaseError> {
    let limit = downloads_limit()?;
    let mut g = map.lock().unwrap_or_else(|e| e.into_inner());
    let n = g.get_or_insert_with(HashMap::new).entry(account).or_insert(0);
    if *n >= limit {
        return Err(BaseError::new(ErrorKind::TooMany, "backup.too_many", "this account runs as many of these answers as allowed")
            .with("limit", limit)
            .with("what", what)
            .with("retryAfter", RETRY_SECS));
    }
    *n += 1;
    Ok(Slot(account, map))
}

/// The state of the backup routes: the store and the operator secret, if the instance has one.
#[derive(Clone)]
struct Bk {
    store: Store,
    secret: Option<String>,
}

/// The two routes of a backup reader; `secret`: the operator secret, which they refuse with
/// `backup.right_required` like any caller without the right.
pub(crate) fn router(store: Store, secret: Option<String>) -> axum::Router {
    axum::Router::new()
        .route("/v1/backup/tenants", axum::routing::get(tenants))
        .route("/v1/backup/tenants/{id}/changes", axum::routing::get(changes))
        .with_state(Bk { store, secret })
}

/// The operator secret is no backup reader: refused as one without the right, not as an
/// unknown token.
fn refuse_secret(st: &Bk, h: &HeaderMap) -> R<()> {
    let bearer = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::trim);
    if let (Some(b), Some(s)) = (bearer, st.secret.as_deref())
        && b.len() == s.len()
        && b.bytes().zip(s.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    {
        return Err(BaseError::new(
            ErrorKind::Forbidden,
            "backup.right_required",
            "only an account with the right to read backups may use this route",
        )
        .into());
    }
    Ok(())
}

async fn tenants(State(st): State<Bk>, h: HeaderMap) -> R<Response> {
    refuse_secret(&st, &h)?;
    let s = st.store;
    let r = auth(&s, &h).await?;
    let scope = s.backup_right(&r.ctx).await?;
    let list: Vec<serde_json::Value> = s
        .backup_tenants()
        .await?
        .into_iter()
        .filter(|t| t.get("id").and_then(|v| v.as_str()).and_then(|v| Uuid::parse_str(v).ok()).is_some_and(|id| scope.covers(id)))
        .collect();
    Ok(axum::Json(json!({ "tenants": list })).into_response())
}

#[derive(Deserialize, Default)]
struct ChangesQuery {
    after: Option<String>,
    #[serde(rename = "maxRows")]
    max_rows: Option<String>,
}

async fn changes(State(st): State<Bk>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<ChangesQuery>) -> R<Response> {
    refuse_secret(&st, &h)?;
    let s = st.store;
    let r = auth(&s, &h).await?;
    let scope = s.backup_right(&r.ctx).await?;
    let unknown = || ApiError::from(BaseError::not_found("backup.tenant_unknown", "no such tenant in the scope of this backup"));
    let tenant = Uuid::parse_str(&id).map_err(|_| unknown())?;
    if !scope.covers(tenant) {
        return Err(unknown());
    }
    let after = match q.after.as_deref() {
        None => 0,
        Some(a) => a
            .trim()
            .parse::<i64>()
            .map_err(|_| BaseError::invalid("backup.after_invalid", "after must be a whole number").with("after", a.to_string()))?,
    };
    let max_rows = match q.max_rows.as_deref() {
        None => i3cm_store::backup::DEFAULT_ROWS,
        Some(m) => m.trim().parse::<i64>().map_err(|_| {
            BaseError::invalid("backup.max_rows_invalid", "maxRows must lie between 1 and 100000").with("maxRows", m.to_string())
        })?,
    };
    let slot = take_slot(r.ctx.me(), &CHANGES, "changes")?;
    let lines = s.backup_changes(tenant, after, max_rows).await?;
    // each line as it is read; an error ends the body without the end line; the slot is held
    // until the body has been sent (or the connection dropped)
    let stream = futures_util::stream::unfold(lines, |mut r| async move { r.recv().await.map(|l| (l, r)) }).map(move |l| match l {
        Ok(mut l) => {
            let _held = &slot;
            l.push('\n');
            Ok(axum::body::Bytes::from(l))
        }
        Err(e) => Err(std::io::Error::other(e.to_string())),
    });
    let mut resp = Response::new(Body::from_stream(guarded(s.clone(), h.clone(), tenant, Box::pin(stream))));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-ndjson"));
    Ok(resp)
}

/// A content of another tenant for a caller with the right `backup` and the tenant in its
/// scope: `None` when the caller is not such a reader (the ordinary route answers).
pub(crate) async fn content(
    s: &Store,
    h: &HeaderMap,
    ctx: &i3cm_store::Ctx,
    id: Uuid,
    tenant: Uuid,
    at: Option<i64>,
) -> R<Option<Response>> {
    // not a reader: the ordinary route answers; any other failure (the database) is an error
    let scope = match s.backup_right(ctx).await {
        Ok(sc) => sc,
        Err(e) if e.error_id == "backup.right_required" => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !scope.covers(tenant) {
        return Ok(None);
    }
    let slot = take_slot(ctx.me(), &DOWNLOADS, "contents")?;
    let info = s.backup_content(tenant, id, at).await?;
    let resp = crate::files::stream(h, info, true).await?;
    let (parts, body) = resp.into_parts();
    // the slot is held until the body has been sent (or the connection dropped)
    let stream = body.into_data_stream().map(move |chunk| {
        let _held = &slot;
        chunk.map_err(std::io::Error::other)
    });
    Ok(Some(Response::from_parts(parts, Body::from_stream(guarded(s.clone(), h.clone(), tenant, Box::pin(stream))))))
}

//! The routes of a backup reader: `GET /v1/backup/tenants`, `GET /v1/backup/tenants/{id}/changes`
//! and contents of other tenants through `GET /v1/objects/{id}/content?tenant=…`. Only an
//! account with the right `backup` may use them; the right gives nothing at any other route.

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
use uuid::Uuid;

/// Downloads of contents running per account with the right `backup` (this process).
static DOWNLOADS: Mutex<Option<HashMap<Uuid, u32>>> = Mutex::new(None);

/// The most concurrent downloads per account with the right `backup` (`I3CM_BACKUP_DOWNLOADS`,
/// default 8).
pub fn downloads_limit() -> Result<u32, BaseError> {
    match std::env::var("I3CM_BACKUP_DOWNLOADS") {
        Err(_) => Ok(8),
        Ok(v) => v
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| BaseError::invalid("config.bad_value", "I3CM_BACKUP_DOWNLOADS must be a whole number above 0").with("setting", "I3CM_BACKUP_DOWNLOADS").with("value", v)),
    }
}

/// A download slot, given back when the answer's body is dropped.
struct Slot(Uuid);

impl Drop for Slot {
    fn drop(&mut self) {
        let mut g = DOWNLOADS.lock().unwrap_or_else(|e| e.into_inner());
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

fn take_slot(account: Uuid) -> Result<Slot, BaseError> {
    let limit = downloads_limit()?;
    let mut g = DOWNLOADS.lock().unwrap_or_else(|e| e.into_inner());
    let n = g.get_or_insert_with(HashMap::new).entry(account).or_insert(0);
    if *n >= limit {
        return Err(BaseError::new(ErrorKind::TooMany, "backup.too_many", "this account runs as many downloads as allowed").with("limit", limit));
    }
    *n += 1;
    Ok(Slot(account))
}

pub(crate) async fn tenants(State(s): State<Store>, h: HeaderMap) -> R<Response> {
    let r = auth(&s, &h).await?;
    let scope = s.backup_overview_right(&r.ctx).await?;
    let list: Vec<serde_json::Value> =
        s.backup_tenants().await?.into_iter().filter(|t| t.get("id").and_then(|v| v.as_str()).and_then(|v| Uuid::parse_str(v).ok()).is_some_and(|id| scope.covers(id))).collect();
    Ok(axum::Json(json!({ "tenants": list })).into_response())
}

#[derive(Deserialize, Default)]
pub(crate) struct ChangesQuery {
    after: Option<String>,
    #[serde(rename = "maxRows")]
    max_rows: Option<String>,
}

pub(crate) async fn changes(State(s): State<Store>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<ChangesQuery>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let scope = s.backup_right(&r.ctx).await?;
    let unknown = || ApiError::from(BaseError::not_found("backup.tenant_unknown", "no such tenant in the scope of this backup"));
    let tenant = Uuid::parse_str(&id).map_err(|_| unknown())?;
    if !scope.covers(tenant) {
        return Err(unknown());
    }
    let after = match q.after.as_deref() {
        None => 0,
        Some(a) => a.trim().parse::<i64>().map_err(|_| BaseError::invalid("backup.after_invalid", "after must be a whole number").with("after", a.to_string()))?,
    };
    let max_rows = match q.max_rows.as_deref() {
        None => i3cm_store::backup::DEFAULT_ROWS,
        Some(m) => m.trim().parse::<i64>().map_err(|_| BaseError::invalid("backup.max_rows_invalid", "maxRows must lie between 1 and 100000").with("maxRows", m.to_string()))?,
    };
    let lines = s.backup_changes(tenant, after, max_rows).await?;
    // each line as it is read; an error ends the body without the end line
    let stream = futures_util::stream::unfold(lines, |mut r| async move { r.recv().await.map(|l| (l, r)) }).map(|l| match l {
        Ok(mut l) => {
            l.push('\n');
            Ok(axum::body::Bytes::from(l))
        }
        Err(e) => Err(std::io::Error::other(e.to_string())),
    });
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-ndjson"));
    Ok(resp)
}

/// A content of another tenant for a caller with the right `backup` and the tenant in its
/// scope: `None` when the caller is not such a reader (the ordinary route answers).
pub(crate) async fn content(s: &Store, h: &HeaderMap, ctx: &i3cm_store::Ctx, id: Uuid, tenant: Uuid, at: Option<i64>) -> R<Option<Response>> {
    let Ok(scope) = s.backup_right(ctx).await else { return Ok(None) };
    if !scope.covers(tenant) {
        return Ok(None);
    }
    let slot = take_slot(ctx.me())?;
    let info = s.backup_content(tenant, id, at).await?;
    let resp = crate::files::stream(h, info, true).await?;
    let (parts, body) = resp.into_parts();
    // the slot is held until the body has been sent (or the connection dropped)
    let stream = body.into_data_stream().map(move |chunk| {
        let _held = &slot;
        chunk
    });
    Ok(Some(Response::from_parts(parts, Body::from_stream(stream))))
}

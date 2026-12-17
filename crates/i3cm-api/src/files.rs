//! Upload tokens and the upload endpoint, tickets, idempotent requests and streamed downloads
//! with `Range`.

use super::{ApiError, R, auth};
use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use i3cm_core::BaseError;
use i3cm_store::files::Chunks;
use i3cm_store::uploads::{ContentBody, ContentInfo, IdemStart, UploadMeta};
use i3cm_store::{Ctx, Store};
use serde::Deserialize;
use serde_json::Value;
use sha2::Digest;

/// An idempotent request in progress.
pub(crate) enum Idem {
    /// No `Idempotency-Key`.
    Off,
    /// First request with this key.
    Key(String),
    /// The stored answer of an earlier request with the same key and body.
    Replay(Response),
}

fn replay(status: u16, body: Value) -> Response {
    let mut r = (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), Json(body)).into_response();
    r.headers_mut().insert("idempotent-replay", HeaderValue::from_static("true"));
    r
}

/// Start an idempotent request when the header `Idempotency-Key` is present; `scope` names the
/// endpoint, `body` the request content (compared on a repeat).
pub(crate) async fn idem_start(s: &Store, ctx: &Ctx, h: &HeaderMap, scope: &str, body: &[u8]) -> R<Idem> {
    let Some(key) = h.get("idempotency-key") else { return Ok(Idem::Off) };
    let key = key
        .to_str()
        .map_err(|_| BaseError::invalid("idempotency.bad_key", "Idempotency-Key must be visible ASCII characters"))?
        .trim()
        .to_string();
    let sha = hex::encode(sha2::Sha256::digest(body));
    Ok(match s.idem_begin(ctx, &key, scope, &sha).await? {
        IdemStart::New => Idem::Key(key),
        IdemStart::Replay(status, v) => Idem::Replay(replay(status, v)),
    })
}

/// Run idempotent work to its end even when the client goes away: the work and the recording of
/// its answer run in a task of their own.
pub(crate) async fn idem_run<F>(s: Store, ctx: Ctx, idem: Idem, work: F) -> R<Response>
where
    F: std::future::Future<Output = R<Value>> + Send + 'static,
{
    idem_run_secret(s, ctx, idem, false, work).await
}

/// As [`idem_run`]; `secret`: the answer carries a secret (an operation marked `secretResult`), so
/// only a marker is recorded, a repeat answers `idempotency.secret_result`, and the answer goes out
/// with `Cache-Control: no-store`.
pub(crate) async fn idem_run_secret<F>(s: Store, ctx: Ctx, idem: Idem, secret: bool, work: F) -> R<Response>
where
    F: std::future::Future<Output = R<Value>> + Send + 'static,
{
    if let Idem::Replay(r) = idem {
        return Ok(r);
    }
    let task = tokio::spawn(async move {
        let res = work.await;
        match (idem, res) {
            (Idem::Key(k), Ok(v)) => {
                let kept = if secret { i3cm_store::uploads::secret_result_answer() } else { v.clone() };
                s.idem_finish(&ctx, &k, 200, &kept).await.map_err(ApiError::from)?;
                Ok(v)
            }
            (Idem::Key(k), Err(e)) => {
                let _ = s.idem_abort(&ctx, &k).await;
                s.note_drone_error(&ctx, &e.0).await;
                Err(e)
            }
            (_, Err(e)) => {
                s.note_drone_error(&ctx, &e.0).await;
                Err(e)
            }
            (_, res) => res,
        }
    });
    let v = task.await.map_err(|e| BaseError::internal(format!("request task: {e}")))??;
    let mut r = Json(v).into_response();
    if secret {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    Ok(r)
}

fn chunks(body: Body) -> Chunks<'static> {
    use futures_util::TryStreamExt;
    Box::pin(body.into_data_stream().map_err(std::io::Error::other))
}

#[derive(Deserialize, Default)]
pub(crate) struct UploadQ {
    #[serde(default)]
    single: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default, rename = "mediaType")]
    media_type: Option<String>,
}

#[derive(Deserialize, Default)]
pub(crate) struct CompleteBody {
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default, rename = "mediaType")]
    media_type: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    /// Number of parts: missing parts are named even at the end.
    #[serde(default)]
    parts: Option<i32>,
}

/// The external base of this instance: `I3CM_PUBLIC_URL`, else the request's host.
fn base_url(h: &HeaderMap) -> String {
    if let Ok(u) = std::env::var("I3CM_PUBLIC_URL") {
        let u = u.trim().trim_end_matches('/');
        if !u.is_empty() {
            return u.to_string();
        }
    }
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("localhost");
    let proto = h.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or("http");
    format!("{proto}://{host}")
}

/// `POST /v1/upload-tokens`: a token for uploads into the caller's tenant.
pub(crate) async fn upload_token(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let mut v = s.issue_upload_token(&r.ctx)?;
    v["url"] = Value::String(format!("{}/upload/{}", base_url(&h), r.ctx.tenant));
    Ok(Json(v))
}

/// The token of an upload request, checked before anything else and without the database.
fn upload_auth(s: &Store, h: &HeaderMap, tenant: &str) -> R<i3cm_store::blobs::UploadToken> {
    Ok(s.check_upload_token(h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()), tenant)?)
}

/// The filename of an upload: header `X-Filename` (percent-encoded UTF-8 allowed), never in the
/// address, so it stays out of access logs.
fn filename_of(h: &HeaderMap) -> R<Option<String>> {
    let Some(v) = h.get("x-filename") else { return Ok(None) };
    let raw = v
        .to_str()
        .map_err(|_| BaseError::invalid("upload.bad_filename", "X-Filename must be visible ASCII; percent-encode other characters"))?;
    let dec =
        percent_decode(raw).ok_or_else(|| BaseError::invalid("upload.bad_filename", "X-Filename is not valid percent-encoded UTF-8"))?;
    Ok(Some(dec))
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `POST /upload/{tenant}?single=1&mediaType=`: a whole file as the body (`Authorization:
/// Upload <token>`, name in `X-Filename`); `POST /upload/{tenant}/sessions` opens a session.
pub(crate) async fn upload_single(
    State(s): State<Store>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    Query(q): Query<UploadQ>,
    body: Body,
) -> R<Json<Value>> {
    let tok = upload_auth(&s, &h, &tenant)?;
    if !q.single.as_deref().is_some_and(|v| v != "0" && v != "false") {
        return Err(BaseError::invalid(
            "upload.bad_request",
            "send a whole file with ?single=1, or open a session with POST /upload/{tenant}/sessions",
        )
        .into());
    }
    let meta = UploadMeta { media_type: q.media_type, filename: filename_of(&h)? };
    Ok(Json(s.single_upload(&tok, chunks(body), &meta, q.sha256.as_deref()).await?))
}

/// `POST /upload/{tenant}/sessions`.
pub(crate) async fn upload_session(State(s): State<Store>, h: HeaderMap, Path(tenant): Path<String>) -> R<Json<Value>> {
    let tok = upload_auth(&s, &h, &tenant)?;
    Ok(Json(s.open_session(&tok).await?))
}

/// `PUT /upload/{tenant}/sessions/{s}/parts/{n}`.
pub(crate) async fn upload_part(
    State(s): State<Store>,
    h: HeaderMap,
    Path((tenant, sid, n)): Path<(String, String, i32)>,
    body: Body,
) -> R<Json<Value>> {
    let tok = upload_auth(&s, &h, &tenant)?;
    Ok(Json(s.session_part(&tok, &sid, n, chunks(body)).await?))
}

/// `GET /upload/{tenant}/sessions/{s}`.
pub(crate) async fn upload_session_info(
    State(s): State<Store>,
    h: HeaderMap,
    Path((tenant, sid)): Path<(String, String)>,
) -> R<Json<Value>> {
    let tok = upload_auth(&s, &h, &tenant)?;
    Ok(Json(s.session_info(&tok, &sid).await?))
}

/// `DELETE /upload/{tenant}/sessions/{s}`: the account that opened a session releases it.
pub(crate) async fn upload_session_release(
    State(s): State<Store>,
    h: HeaderMap,
    Path((tenant, sid)): Path<(String, String)>,
) -> R<Json<Value>> {
    let tok = upload_auth(&s, &h, &tenant)?;
    Ok(Json(s.release_session(&tok, &sid).await?))
}

#[derive(Deserialize)]
pub(crate) struct ReleaseBody {
    ticket: String,
}

/// `POST /v1/tickets/release` (JSON `{ticket}`): the account a ticket was issued to gives it up;
/// the ticket goes in the body, never in the address.
pub(crate) async fn ticket_release(State(s): State<Store>, h: HeaderMap, body: axum::body::Bytes) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let b: ReleaseBody = serde_json::from_slice(&body).map_err(|e| {
        BaseError::invalid("request.invalid", "the body must be JSON like {\"ticket\": \"tk_…\"}").with("detail", e.to_string())
    })?;
    Ok(Json(s.release_ticket(&r.ctx, &b.ticket).await?))
}

/// `POST /upload/{tenant}/sessions/{s}/complete` (JSON `{sha256?, parts?, mediaType?}`, name in
/// `X-Filename`).
pub(crate) async fn upload_complete(
    State(s): State<Store>,
    h: HeaderMap,
    Path((tenant, sid)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> R<Json<Value>> {
    let tok = upload_auth(&s, &h, &tenant)?;
    let b: CompleteBody = if body.iter().all(u8::is_ascii_whitespace) {
        CompleteBody::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            BaseError::invalid("upload.bad_request", "the body must be JSON like {\"sha256\": \"…\"}").with("detail", e.to_string())
        })?
    };
    let meta = UploadMeta { media_type: b.media_type, filename: b.filename.or(filename_of(&h)?) };
    // assembling runs to its end even when the client goes away
    let st = s.clone();
    let task = tokio::spawn(async move { st.complete_session(&tok, &sid, b.sha256.as_deref(), b.parts, &meta).await });
    let v = task.await.map_err(|e| BaseError::internal(format!("request task: {e}")))??;
    Ok(Json(v))
}

/// `POST /v1/objects/{id}/content/ticket`: a ticket for the content of a readable object.
pub(crate) async fn content_ticket(State(s): State<Store>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let id = uuid::Uuid::parse_str(&id).map_err(|_| BaseError::invalid("object.bad_id", "not a UUID").with("id", id))?;
    Ok(Json(s.content_ticket(&r.ctx, id).await?))
}

/// A byte range of `size` bytes from a `Range` header: `Ok(None)` for the whole, `Err` when it
/// cannot be satisfied.
fn range(h: &HeaderMap, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(v) = h.get(header::RANGE).and_then(|v| v.to_str().ok()) else { return Ok(None) };
    let v = v.trim();
    let Some((unit, spec)) = v.split_once('=') else { return Ok(None) };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return Ok(None);
    }
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    if spec.contains(',') {
        // several ranges: answer with the whole file
        return Ok(None);
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (a, b) = (a.trim(), b.trim());
    if (!a.is_empty() && !digits(a)) || (!b.is_empty() && !digits(b)) || (a.is_empty() && b.is_empty()) {
        return Ok(None);
    }
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (size.saturating_sub(n), size.saturating_sub(1))
    } else {
        let start: u64 = a.parse().map_err(|_| ())?;
        let end = if b.is_empty() { size.saturating_sub(1) } else { b.parse::<u64>().map_err(|_| ())?.min(size.saturating_sub(1)) };
        (start, end)
    };
    if size == 0 || start > end || start >= size {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// A streamed answer for a content, with `Range` and `Accept-Ranges`.
pub(crate) async fn stream(h: &HeaderMap, info: ContentInfo, disposition: bool) -> R<Response> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let size = info.size;
    let r = match range(h, size) {
        Ok(r) => r,
        Err(()) => {
            let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            if let Ok(v) = format!("bytes */{size}").parse() {
                resp.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return Ok(resp);
        }
    };
    let (start, len) = match r {
        Some((a, b)) => (a, b - a + 1),
        None => (0, size),
    };
    let body = match info.body {
        ContentBody::Bytes(b) => Body::from(b[start as usize..(start + len) as usize].to_vec()),
        ContentBody::File { path, .. } => {
            let mut f = tokio::fs::File::open(&path).await.map_err(|e| BaseError::internal(format!("file store: open: {e}")))?;
            f.seek(std::io::SeekFrom::Start(start)).await.map_err(|e| BaseError::internal(format!("file store: seek: {e}")))?;
            Body::from_stream(tokio_util::io::ReaderStream::with_capacity(f.take(len), 256 << 10))
        }
    };
    let mut resp = Response::new(body);
    *resp.status_mut() = if r.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
    let hs = resp.headers_mut();
    if let Ok(v) = info.media_type.parse() {
        hs.insert(header::CONTENT_TYPE, v);
    }
    hs.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    hs.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    if let Ok(v) = format!("\"{}\"", info.sha256).parse() {
        hs.insert(header::ETAG, v);
    }
    if let Some((a, b)) = r
        && let Ok(v) = format!("bytes {a}-{b}/{size}").parse()
    {
        hs.insert(header::CONTENT_RANGE, v);
    }
    if disposition
        && let Some(f) = info.filename
        && let Ok(v) = content_disposition("attachment", &f).parse()
    {
        hs.insert(header::CONTENT_DISPOSITION, v);
    }
    untrusted(hs);
    Ok(resp)
}

/// Stored bytes come from users and modules: the browser neither guesses another type nor runs
/// them as a page of the server's origin (HTML or SVG opens in a sandbox without scripts).
pub(crate) fn untrusted(hs: &mut HeaderMap) {
    hs.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    hs.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
}

use i3cm_core::is_format;

/// `Content-Disposition` for a file name: an ASCII stand-in in `filename` and, for names outside
/// ASCII, the exact name in `filename*` (RFC 5987/6266, UTF-8, percent-encoded).
pub(crate) fn content_disposition(kind: &str, name: &str) -> String {
    // control and format characters go (bidi overrides such as U+202E would show `exe.pdf` as
    // `fdp.exe`; zero-width characters hide parts of a name)
    let clean: String = name.chars().filter(|c| !c.is_control() && !is_format(*c)).collect();
    let ascii: String = clean.chars().map(|c| if c.is_ascii() && c != '"' && c != '\\' { c } else { '_' }).collect();
    if clean.is_ascii() && !clean.contains(['"', '\\']) {
        return format!("{kind}; filename=\"{ascii}\"");
    }
    let mut enc = String::new();
    for b in clean.as_bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(b) {
            enc.push(*b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

#[cfg(test)]
mod disposition_tests {
    use super::content_disposition;

    #[test]
    fn names_outside_ascii_get_filename_star() {
        assert_eq!(content_disposition("attachment", "a.pdf"), "attachment; filename=\"a.pdf\"");
        assert_eq!(
            content_disposition("attachment", "Übersicht März.pdf"),
            "attachment; filename=\"_bersicht M_rz.pdf\"; filename*=UTF-8''%C3%9Cbersicht%20M%C3%A4rz.pdf"
        );
        assert_eq!(content_disposition("inline", "a\"b\r\n.txt"), "inline; filename=\"a_b.txt\"; filename*=UTF-8''a%22b.txt");
        // a right-to-left override would turn `invoice\u{202E}fdp.exe` into `invoiceexe.pdf` on screen
        assert_eq!(content_disposition("attachment", "invoice\u{202E}fdp.exe"), "attachment; filename=\"invoicefdp.exe\"");
        assert_eq!(content_disposition("attachment", "a\u{200B}b\u{FEFF}.pdf"), "attachment; filename=\"ab.pdf\"");
    }
}

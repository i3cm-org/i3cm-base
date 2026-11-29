//! Sign-in of people: invitations, the device cookie, devices and sign-out.
//!
//! The device token travels as the cookie `i3cm_device` (`HttpOnly`, `SameSite=Strict`, path
//! `/v1`, `Secure` unless the instance runs as a plain-HTTP development instance with a
//! development tenant). A request with the cookie that changes something must carry
//! `X-I3cm-Request: 1`; requests with a bearer token and reading requests need no such header.
//! The kernel sets no CORS headers.

use super::{auth, ApiError, R};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::Store;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::Instant;
use uuid::Uuid;

/// Name of the device cookie.
pub const COOKIE: &str = "i3cm_device";
/// The header a cookie request that changes something must carry.
pub const REQUEST_HEADER: &str = "x-i3cm-request";
/// Redeem attempts per minute per source address.
pub const REDEEM_PER_ADDRESS: f64 = 10.0;
/// Redeem attempts per minute per instance.
pub const REDEEM_PER_INSTANCE: f64 = 100.0;

/// The device token from the cookie, if any.
pub fn cookie_token(h: &HeaderMap) -> Option<String> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == COOKIE && !v.is_empty()).then(|| v.to_string())
    })
}

fn has_bearer(h: &HeaderMap) -> bool {
    h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("Bearer "))
}

fn has_request_header(h: &HeaderMap) -> bool {
    h.get(REQUEST_HEADER).and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim() == "1")
}

fn header_missing() -> BaseError {
    BaseError::invalid("auth.request_header_missing", "a request signed in by the device cookie that changes something must carry X-I3cm-Request: 1")
}

/// Refuse cookie requests that change something without `X-I3cm-Request: 1` (cross-site forms
/// cannot set the header; SameSite=Strict keeps the cookie off cross-site requests anyway).
pub async fn require_request_header(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    // sign-out always clears the cookie, also without the header (it only ends a session)
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) || req.uri().path() == "/v1/session/signout";
    let h = req.headers();
    if !safe && !has_bearer(h) && cookie_token(h).is_some() && !has_request_header(h) {
        return ApiError::from(header_missing()).into_response();
    }
    next.run(req).await
}

/// Plain-HTTP development mode (`I3CM_DEV_HTTP=1`): the cookie goes without `Secure`, for
/// development tenants only.
pub fn dev_http() -> bool {
    std::env::var("I3CM_DEV_HTTP").is_ok_and(|v| ["1", "true", "yes"].iter().any(|x| v.trim().eq_ignore_ascii_case(x)))
}

fn cookie(value: &str, max_age_secs: i64, secure: bool) -> HeaderValue {
    let mut c = format!("{COOKIE}={value}; Path=/v1; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}");
    if secure {
        c.push_str("; Secure");
    }
    HeaderValue::from_str(&c).unwrap_or_else(|_| HeaderValue::from_static("i3cm_device=; Path=/v1; Max-Age=0"))
}

/// The header that removes the cookie in the browser.
fn clear_cookie() -> HeaderValue {
    cookie("", 0, !dev_http())
}

// ---- rate limit ------------------------------------------------------------------------------

struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    /// Take one attempt from a bucket of `cap` attempts per minute (refilled continuously).
    fn take(&mut self, cap: f64, now: Instant) -> bool {
        self.tokens = (self.tokens + now.duration_since(self.at).as_secs_f64() * cap / 60.0).min(cap);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

struct Limiter {
    global: Bucket,
    per: HashMap<IpAddr, Bucket>,
}

static LIMITER: Mutex<Option<Limiter>> = Mutex::new(None);

/// One redeem attempt from `addr`: within 10 per minute per address and 100 per instance.
fn allow_redeem(addr: IpAddr) -> bool {
    let now = Instant::now();
    let mut g = LIMITER.lock().unwrap_or_else(|e| e.into_inner());
    let l = g.get_or_insert_with(|| Limiter { global: Bucket { tokens: REDEEM_PER_INSTANCE, at: now }, per: HashMap::new() });
    if l.per.len() > 10_000 {
        // forget addresses whose bucket is full again
        l.per.retain(|_, b| now.duration_since(b.at).as_secs() < 60);
    }
    let b = l.per.entry(addr).or_insert(Bucket { tokens: REDEEM_PER_ADDRESS, at: now });
    if !b.take(REDEEM_PER_ADDRESS, now) {
        return false;
    }
    l.global.take(REDEEM_PER_INSTANCE, now)
}

/// The source address: the peer, or behind a proxy on a private or loopback address the
/// address the proxy names in `X-Real-IP`.
fn source(ext: &axum::http::Extensions, h: &HeaderMap) -> IpAddr {
    let peer = ext.get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let trusted = peer.is_none_or(|ip| match ip {
        IpAddr::V4(v) => v.is_loopback() || v.is_private(),
        IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00,
    });
    let forwarded = h.get("x-real-ip").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<IpAddr>().ok());
    match (trusted, forwarded, peer) {
        (true, Some(f), _) => f,
        (_, _, Some(p)) => p,
        _ => IpAddr::from([0, 0, 0, 0]),
    }
}

// ---- handlers --------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct InviteBody {
    account: Option<Uuid>,
    /// Lifetime in hours (default 72, at most 720).
    ttl: Option<i64>,
}

/// `POST /v1/invitations`: invite oneself (another device) or, as administrator, a person.
pub async fn invite(State(s): State<Store>, h: HeaderMap, Json(b): Json<InviteBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let i = s.create_invitation(&r.ctx, b.account, b.ttl).await?;
    let base = std::env::var("I3CM_PUBLIC_URL").unwrap_or_default();
    let link = format!("{}/#invite={}", base.trim_end_matches('/'), i.secret);
    let mut v = serde_json::to_value(&i).unwrap_or_default();
    v["link"] = json!(link);
    Ok(Json(v))
}

/// `GET /v1/invitations`: the caller's invitations, or all of the tenant for an administrator.
pub async fn invitations(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.invitations(&r.ctx).await?).unwrap_or_default()))
}

/// `DELETE /v1/invitations/{id}`.
pub async fn revoke_invitation(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.revoke_invitation(&r.ctx, id).await?;
    Ok(Json(json!({"revoked": id})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedeemBody {
    secret: String,
    device_name: Option<String>,
    /// Replace the session this browser has (asked for when one exists).
    #[serde(default)]
    replace: bool,
}

/// `POST /v1/invitations/redeem` (no token): exchange the invitation for a device of one's own;
/// the answer sets the cookie and never carries the token.
pub async fn redeem(State(s): State<Store>, ext: axum::http::Extensions, h: HeaderMap, Json(b): Json<RedeemBody>) -> Response {
    let res: R<Response> = async {
        if !has_request_header(&h) {
            return Err(header_missing().into());
        }
        if !allow_redeem(source(&ext, &h)) {
            return Err(BaseError::new(ErrorKind::Invalid, "invitation.rate_limited", "too many attempts to redeem an invitation; wait a minute").into());
        }
        // a browser that is signed in is not switched to another account without being asked
        if !b.replace
            && let Some(t) = cookie_token(&h)
            && s.authenticate(&t).await.is_ok()
        {
            return Err(BaseError::conflict("invitation.session_active", "this browser is signed in already; confirm to replace the session").into());
        }
        let d = s.redeem_invitation(&b.secret, b.device_name.as_deref()).await?;
        let secure = !(dev_http() && d.development);
        let max_age = i3cm_store::invitations::DEVICE_TTL_DAYS * 86_400;
        let mut resp = Json(json!({"account": d.account, "device": d.device, "expiresAt": d.expires_at})).into_response();
        resp.headers_mut().insert(header::SET_COOKIE, cookie(&d.token, max_age, secure));
        resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(resp)
    }
    .await;
    match res {
        Ok(r) => r,
        Err(e) if e.0.error_id == "invitation.rate_limited" => {
            let mut r = e.into_response();
            *r.status_mut() = StatusCode::TOO_MANY_REQUESTS;
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
            r
        }
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
pub struct DeviceQuery {
    account: Option<Uuid>,
}

/// `GET /v1/devices`: the caller's devices (an administrator: `?account=`).
pub async fn devices(State(s): State<Store>, h: HeaderMap, Query(q): Query<DeviceQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let list = s.devices(&r.ctx, q.account).await?;
    let current = r.auth.token;
    Ok(Json(Value::Array(
        list.into_iter()
            .map(|d| {
                let mut v = serde_json::to_value(&d).unwrap_or_default();
                v["current"] = json!(d.id == current);
                v
            })
            .collect(),
    )))
}

/// `DELETE /v1/devices/{id}`: one's own device, or any as administrator; never the last way in
/// of the last administrator.
pub async fn revoke_device(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.revoke_credential(&r.ctx, id, Some("device")).await?;
    Ok(Json(json!({"revoked": id})))
}

/// `POST /v1/session/signout`: always removes the cookie in the browser. The device is revoked;
/// only when that would leave no administrator a way in does it stay valid, and the answer says
/// so (`revoked: false`, `reason`). A cookie that no longer signs in (revoked, expired) has nothing
/// to revoke. Any other failure answers as an error (the cookie is removed all the same), so a
/// sign-out is never reported done while the device still works.
pub async fn signout(State(s): State<Store>, h: HeaderMap) -> Response {
    let res: R<Value> = async {
        let mut body = json!({"signedOut": true, "revoked": false});
        let Some(t) = cookie_token(&h) else { return Ok(body) };
        let a = match s.authenticate(&t).await {
            Ok(a) => a,
            Err(e) if e.kind == ErrorKind::Unauthenticated => return Ok(body),
            Err(e) => return Err(e.into()),
        };
        let ctx = match s.ctx(a.tenant, a.account).await {
            Ok(c) => c,
            Err(e) if e.kind == ErrorKind::Unauthenticated => return Ok(body),
            Err(e) => return Err(e.into()),
        };
        match s.revoke_credential(&ctx, a.token, Some("device")).await {
            Ok(()) => body["revoked"] = json!(true),
            Err(e) if e.error_id == "tenant.last_admin" => {
                body["reason"] = json!(e.error_id);
                body["hint"] = json!("the device stays valid: give another active account the right to grant rights, or add a second device, then sign out again");
            }
            Err(e) => return Err(e.into()),
        }
        Ok(body)
    }
    .await;
    let mut resp = match res {
        Ok(body) => Json(body).into_response(),
        Err(e) => e.into_response(),
    };
    resp.headers_mut().insert(header::SET_COOKIE, clear_cookie());
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

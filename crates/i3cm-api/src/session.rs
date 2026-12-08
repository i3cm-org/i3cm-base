//! Sign-in of people: invitations, the device cookie, devices and sign-out.
//!
//! The device token travels as the cookie `i3cm_device` (`HttpOnly`, `SameSite=Strict`, path
//! `/v1`, `Secure` unless the instance runs as a plain-HTTP development instance with a
//! development tenant). A request with the cookie that changes something must carry
//! `X-I3cm-Request: 1`; requests with a bearer token and reading requests need no such header.
//! The kernel sets no CORS headers.

use super::{ApiError, R, auth};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::Store;
use serde::Deserialize;
use serde_json::{Value, json};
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
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            (k == COOKIE && !v.is_empty()).then(|| v.to_string())
        })
}

fn has_bearer(h: &HeaderMap) -> bool {
    h.get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Bearer "))
}

fn has_request_header(h: &HeaderMap) -> bool {
    h.get(REQUEST_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "1")
}

fn header_missing() -> BaseError {
    BaseError::invalid(
        "auth.request_header_missing",
        "a request signed in by the device cookie that changes something must carry X-I3cm-Request: 1",
    )
}

/// Refuse cookie requests that change something without `X-I3cm-Request: 1` (cross-site forms
/// cannot set the header; SameSite=Strict keeps the cookie off cross-site requests anyway).
pub async fn require_request_header(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let h = req.headers();
    if !safe && !has_bearer(h) && cookie_token(h).is_some() && !has_request_header(h) {
        return ApiError::from(header_missing()).into_response();
    }
    next.run(req).await
}

/// Plain-HTTP development mode (`I3CM_DEV_HTTP=1`): the cookie goes without `Secure`, for
/// development tenants only.
pub fn dev_http() -> bool {
    std::env::var("I3CM_DEV_HTTP").is_ok_and(|v| {
        ["1", "true", "yes"]
            .iter()
            .any(|x| v.trim().eq_ignore_ascii_case(x))
    })
}

// ---- single-user installation over local HTTP (solo-http) ----------------------------------

/// How a single-user installation is reached: set from the environment at the first request
/// (`I3CM_PUBLIC_URL`, `I3CM_SOLO_PEERS`), or by [`set_solo`].
#[derive(Debug, Clone, Default)]
pub struct Solo {
    /// `I3CM_PUBLIC_URL` is `http://localhost` or `http://127.0.0.1` (with or without port): people
    /// of every tenant sign in over plain HTTP, the device cookie goes without `Secure`.
    pub on: bool,
    /// `I3CM_SOLO_PEERS`: the networks a cookie sign-in may come from (addresses or CIDR ranges,
    /// comma separated; `*`: any peer).
    pub peers: Option<String>,
    /// The server runs in a container: the peer is the container runtime's address, never
    /// loopback, so without `peers` every cookie sign-in is refused.
    pub container: bool,
}

static SOLO: std::sync::RwLock<Option<Solo>> = std::sync::RwLock::new(None);

/// Whether a public URL is a local plain-HTTP address: `http://localhost` or `http://127.0.0.1`,
/// with or without port and path; never with user information (`http://localhost:80@host`).
pub fn is_solo_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    ["http://localhost", "http://127.0.0.1"].iter().any(|p| {
        u.strip_prefix(p).is_some_and(|rest| {
            let authority_rest = rest.split(['/', '?', '#']).next().unwrap_or("");
            let port_ok = authority_rest.is_empty()
                || authority_rest
                    .strip_prefix(':')
                    .is_some_and(|port| port.bytes().all(|b| b.is_ascii_digit()));
            port_ok && (rest.is_empty() || rest.starts_with(':') || rest.starts_with('/'))
        })
    })
}

impl Solo {
    /// Whether a cookie sign-in from `peer` may count: in `I3CM_SOLO_PEERS` (`*`: any); without
    /// it, loopback outside a container and nothing inside one (fail closed).
    pub fn peer_allowed(&self, peer: Option<IpAddr>) -> bool {
        match (&self.peers, peer) {
            (Some(list), _) if list.trim() == "*" => true,
            (Some(list), Some(p)) => in_list(list, p),
            (Some(_), None) => false,
            (None, Some(p)) => !self.container && p.is_loopback(),
            (None, None) => false,
        }
    }
}

impl Solo {
    /// From the environment of the server.
    pub fn from_env() -> Solo {
        Solo {
            on: std::env::var("I3CM_PUBLIC_URL").is_ok_and(|u| is_solo_url(&u)),
            peers: std::env::var("I3CM_SOLO_PEERS")
                .ok()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty()),
            container: std::path::Path::new("/.dockerenv").exists()
                || std::path::Path::new("/run/.containerenv").exists(),
        }
    }
}

/// Set how the installation is reached (`None`: read the environment again).
pub fn set_solo(s: Option<Solo>) {
    *SOLO.write().unwrap_or_else(|e| e.into_inner()) = s;
}

/// How the installation is reached (the environment, read once, unless set).
pub fn solo() -> Solo {
    if let Some(s) = SOLO.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return s;
    }
    let s = Solo::from_env();
    set_solo(Some(s.clone()));
    s
}

/// Whether a `Host` header names this machine: `localhost`, `127.0.0.1` or `[::1]`, with or
/// without port.
fn local_host(h: &HeaderMap) -> bool {
    let Some(host) = h.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let host = host.trim().to_ascii_lowercase();
    let name = if host.starts_with('[') {
        host.split_once(']')
            .map(|(n, _)| format!("{n}]"))
            .unwrap_or(host.clone())
    } else {
        host.split(':').next().unwrap_or("").to_string()
    };
    matches!(name.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn not_local() -> BaseError {
    BaseError::new(
        ErrorKind::Forbidden,
        "signin.not_local",
        "on this installation people sign in only from this machine (http://localhost)",
    )
}

/// On a single-user installation over local HTTP, a sign-in by the device cookie (and redeeming
/// an invitation, which sets it, whatever else the request carries) counts only from this
/// machine: the `Host` header names it, and the peer is allowed ([`Solo::peer_allowed`]);
/// otherwise `signin.not_local`. Other requests with a bearer token are not affected.
pub async fn solo_guard(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let s = solo();
    if s.on {
        let h = req.headers();
        let cookie_sign_in = req.uri().path() == "/v1/invitations/redeem"
            || (!has_bearer(h) && cookie_token(h).is_some());
        if cookie_sign_in {
            let peer = req
                .extensions()
                .get::<axum::extract::ConnectInfo<SocketAddr>>()
                .map(|c| c.0.ip().to_canonical());
            if !local_host(h) || !s.peer_allowed(peer) {
                return ApiError::from(not_local()).into_response();
            }
        }
    }
    next.run(req).await
}

/// Whether the device cookie goes with `Secure`: not on a single-user installation over local
/// HTTP, not for a development tenant on a plain-HTTP development instance.
fn secure_cookie(development: bool) -> bool {
    !(dev_http() && development) && !solo().on
}

fn cookie(value: &str, max_age_secs: i64, secure: bool) -> HeaderValue {
    let mut c =
        format!("{COOKIE}={value}; Path=/v1; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}");
    if secure {
        c.push_str("; Secure");
    }
    HeaderValue::from_str(&c)
        .unwrap_or_else(|_| HeaderValue::from_static("i3cm_device=; Path=/v1; Max-Age=0"))
}

/// The header that removes the cookie in the browser, with the flags it was set with (`Secure`
/// unless a development tenant on a plain-HTTP development instance).
fn clear_cookie(development: bool) -> HeaderValue {
    cookie("", 0, secure_cookie(development))
}

// ---- rate limit ------------------------------------------------------------------------------

struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    /// Take one attempt from a bucket of `cap` attempts per minute (refilled continuously).
    fn take(&mut self, cap: f64, now: Instant) -> bool {
        self.tokens =
            (self.tokens + now.duration_since(self.at).as_secs_f64() * cap / 60.0).min(cap);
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

/// Addresses kept in the per-address table at most (an attacker rotating addresses is held by
/// the instance limit; the table stays bounded).
const LIMITER_MAX_ADDRESSES: usize = 10_000;

/// One redeem attempt from `addr`: within 10 per minute per address and 100 per instance. The
/// instance limit is taken first, so refused attempts leave no entry behind.
fn allow_redeem(addr: IpAddr) -> bool {
    let now = Instant::now();
    let mut g = LIMITER.lock().unwrap_or_else(|e| e.into_inner());
    let l = g.get_or_insert_with(|| Limiter {
        global: Bucket {
            tokens: REDEEM_PER_INSTANCE,
            at: now,
        },
        per: HashMap::new(),
    });
    // an address whose bucket refilled completely (one minute) needs no entry any more
    if l.per.len() >= LIMITER_MAX_ADDRESSES {
        l.per.retain(|_, b| now.duration_since(b.at).as_secs() < 60);
    }
    if let Some(b) = l.per.get_mut(&addr) {
        let mut probe = Bucket {
            tokens: b.tokens,
            at: b.at,
        };
        if !probe.take(REDEEM_PER_ADDRESS, now) {
            return false;
        }
        if !l.global.take(REDEEM_PER_INSTANCE, now) {
            return false;
        }
        *b = probe;
        return true;
    }
    if !l.global.take(REDEEM_PER_INSTANCE, now) {
        return false;
    }
    if l.per.len() < LIMITER_MAX_ADDRESSES {
        l.per.insert(
            addr,
            Bucket {
                tokens: REDEEM_PER_ADDRESS - 1.0,
                at: now,
            },
        );
    }
    true
}

/// Proxies whose `X-Real-IP` is believed (`I3CM_TRUSTED_PROXIES`: addresses or CIDR ranges,
/// comma-separated); without it the peer address counts, whatever a client sends.
fn trusted_proxy(peer: IpAddr) -> bool {
    std::env::var("I3CM_TRUSTED_PROXIES").is_ok_and(|list| in_list(&list, peer))
}

/// Whether `peer` is one of the addresses or CIDR ranges in `list` (comma-separated).
fn in_list(list: &str, peer: IpAddr) -> bool {
    let peer = peer.to_canonical();
    list.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .any(|entry| {
            let (net, bits) = match entry.split_once('/') {
                Some((n, b)) => (n, b.parse::<u32>().ok()),
                None => (entry, None),
            };
            let Ok(net) = net.parse::<IpAddr>() else {
                return false;
            };
            match (net.to_canonical(), peer) {
                (IpAddr::V4(n), IpAddr::V4(p)) => {
                    let bits = bits.unwrap_or(32).min(32);
                    let mask = if bits == 0 {
                        0
                    } else {
                        u32::MAX << (32 - bits)
                    };
                    (u32::from(n) & mask) == (u32::from(p) & mask)
                }
                (IpAddr::V6(n), IpAddr::V6(p)) => {
                    let bits = bits.unwrap_or(128).min(128);
                    let mask = if bits == 0 {
                        0
                    } else {
                        u128::MAX << (128 - bits)
                    };
                    (u128::from(n) & mask) == (u128::from(p) & mask)
                }
                _ => false,
            }
        })
}

/// The source address: the peer (IPv4-mapped addresses as IPv4), or the address a trusted
/// proxy names in `X-Real-IP`.
fn source(ext: &axum::http::Extensions, h: &HeaderMap) -> IpAddr {
    let Some(peer) = ext
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_canonical())
    else {
        return IpAddr::from([0, 0, 0, 0]);
    };
    if trusted_proxy(peer)
        && let Some(f) = h
            .get("x-real-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<IpAddr>().ok())
    {
        return f.to_canonical();
    }
    peer
}

// ---- handlers --------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct InviteBody {
    account: Option<Uuid>,
    /// Lifetime in hours (default 72, at most 720).
    ttl: Option<i64>,
}

/// `POST /v1/invitations`: invite oneself (another device) or, as administrator, a person.
pub async fn invite(
    State(s): State<Store>,
    h: HeaderMap,
    Json(b): Json<InviteBody>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let i = s
        .create_invitation(&r.ctx, b.account, b.ttl, r.auth.expires_at)
        .await?;
    let base = std::env::var("I3CM_PUBLIC_URL").unwrap_or_default();
    let link = format!("{}/#invite={}", base.trim_end_matches('/'), i.secret);
    let mut v = serde_json::to_value(&i).unwrap_or_default();
    v["link"] = json!(link);
    Ok(Json(v))
}

/// `GET /v1/invitations`: the caller's invitations, or all of the tenant for an administrator.
pub async fn invitations(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(
        serde_json::to_value(s.invitations(&r.ctx).await?).unwrap_or_default(),
    ))
}

/// `DELETE /v1/invitations/{id}`.
pub async fn revoke_invitation(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> R<Json<Value>> {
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
pub async fn redeem(
    State(s): State<Store>,
    ext: axum::http::Extensions,
    h: HeaderMap,
    Json(b): Json<RedeemBody>,
) -> Response {
    let res: R<Response> = async {
        if !has_request_header(&h) {
            return Err(header_missing().into());
        }
        if !allow_redeem(source(&ext, &h)) {
            return Err(BaseError::new(
                ErrorKind::Invalid,
                "invitation.rate_limited",
                "too many attempts to redeem an invitation; wait a minute",
            )
            .into());
        }
        // a browser that is signed in is not switched to another account without being asked
        if !b.replace
            && let Some(t) = cookie_token(&h)
            && s.authenticate(&t).await.is_ok()
        {
            return Err(BaseError::conflict(
                "invitation.session_active",
                "this browser is signed in already; confirm to replace the session",
            )
            .into());
        }
        let d = s
            .redeem_invitation(&b.secret, b.device_name.as_deref())
            .await?;
        // an agent: its token in the body, never a cookie
        if d.agent {
            let mut resp =
                Json(json!({"account": d.account, "token": d.token, "expires": d.expires_at}))
                    .into_response();
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return Ok(resp);
        }
        let secure = secure_cookie(d.development);
        let max_age = (d.expires_at.timestamp()
            - std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0))
        .max(0);
        let mut resp =
            Json(json!({"account": d.account, "device": d.device, "expiresAt": d.expires_at}))
                .into_response();
        resp.headers_mut()
            .insert(header::SET_COOKIE, cookie(&d.token, max_age, secure));
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(resp)
    }
    .await;
    match res {
        Ok(r) => r,
        Err(e) if e.0.error_id == "invitation.rate_limited" => {
            let mut r = e.into_response();
            *r.status_mut() = StatusCode::TOO_MANY_REQUESTS;
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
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
pub async fn devices(
    State(s): State<Store>,
    h: HeaderMap,
    Query(q): Query<DeviceQuery>,
) -> R<Json<Value>> {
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
pub async fn revoke_device(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> R<Json<Value>> {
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
    let mut development = dev_http();
    let res: R<Value> = async {
        let mut body = json!({"signedOut": true, "revoked": false});
        let Some(t) = cookie_token(&h) else { return Ok(body) };
        let a = match s.authenticate(&t).await {
            Ok(a) => a,
            Err(e) if e.kind == ErrorKind::Unauthenticated => return Ok(body),
            Err(e) => return Err(e.into()),
        };
        development = s.tenant_is_development(a.tenant).await.unwrap_or(false);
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
    resp.headers_mut()
        .insert(header::SET_COOKIE, clear_cookie(development));
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies_are_trusted_by_address_or_range_only() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(in_list("172.16.0.0/12", ip("172.18.0.5")));
        assert!(
            in_list("172.16.0.0/12", ip("::ffff:172.18.0.5")),
            "IPv4-mapped counts as IPv4"
        );
        assert!(!in_list("172.16.0.0/12", ip("192.168.1.9")));
        assert!(in_list("10.0.0.1, 127.0.0.1", ip("127.0.0.1")));
        assert!(!in_list("10.0.0.1", ip("10.0.0.2")));
        assert!(in_list("fd00::/8", ip("fd12::1")));
        assert!(!in_list("", ip("127.0.0.1")));
        assert!(!in_list("nonsense", ip("127.0.0.1")));
    }

    #[test]
    fn refused_attempts_leave_no_entry_and_the_table_stays_bounded() {
        let base = 0x0a00_0000u32;
        let mut allowed = 0;
        for i in 0..(REDEEM_PER_INSTANCE as u32 + 500) {
            if allow_redeem(IpAddr::from(std::net::Ipv4Addr::from(base + i))) {
                allowed += 1;
            }
        }
        assert!(
            allowed <= REDEEM_PER_INSTANCE as u32 + 1,
            "the instance limit holds: {allowed}"
        );
        let n = LIMITER.lock().unwrap().as_ref().unwrap().per.len();
        assert!(
            n <= allowed as usize,
            "only admitted addresses are kept: {n} > {allowed}"
        );
    }
}

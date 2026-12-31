//! WOPI host: an online office (Collabora Online, ONLYOFFICE, …) opens, locks and saves the
//! content of an object under `/wopi/files/{id}` with a session pass from
//! `POST /v1/objects/{id}/wopi-session`. Every call is checked against the current rights of the
//! pass's account and, by default, against the office's proof keys.

use super::{ApiError, R, auth, files};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::save_conflicts::{Kept, Reason, Refusal, SaveSource};
use i3cm_store::wopi::{FileInfo, LockResult, MAX_FILE_BYTES, Pass, PutResult};
use i3cm_store::{Ctx, Store};
use serde::Deserialize;
use serde_json::json;
use std::sync::RwLock;
use uuid::Uuid;

/// How the proof keys of the office are checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofMode {
    /// A call without a valid proof is refused (500 for the office).
    Enforce,
    /// Development tenants: a bad proof is logged and let through; other tenants as `Enforce`.
    Log,
}

/// An RSA public key of the office (big-endian modulus and exponent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofKey {
    pub modulus: Vec<u8>,
    pub exponent: Vec<u8>,
}

/// Settings of the WOPI host.
#[derive(Debug, Clone)]
pub struct WopiConfig {
    /// Canonical external base URL of this instance (`I3CM_PUBLIC_URL`), e.g.
    /// `https://erp.example.com`: the office signs the URLs it calls with it.
    pub public_url: String,
    pub mode: ProofMode,
    /// Current and old proof key from the office's discovery.
    pub current: Option<ProofKey>,
    pub old: Option<ProofKey>,
    /// Actions of the discovery: (file extension, action name such as `view` or `edit`, URL
    /// template).
    pub actions: Vec<Action>,
}

/// One action of the office's discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub ext: String,
    pub name: String,
    pub urlsrc: String,
}

/// The office page for a file: the action URL template with its optional parameters
/// (`<name=VALUE&>`) removed and `WOPISrc` appended.
pub fn action_url(urlsrc: &str, wopi_src: &str) -> String {
    let mut out = String::new();
    let mut skip = false;
    for ch in urlsrc.chars() {
        match ch {
            '<' => skip = true,
            '>' => skip = false,
            c if !skip => out.push(c),
            _ => {}
        }
    }
    if !out.contains('?') {
        out.push('?');
    } else if !(out.ends_with('?') || out.ends_with('&')) {
        out.push('&');
    }
    let enc: String = wopi_src
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("{out}WOPISrc={enc}")
}

/// The origin (scheme, host, port) of a URL, for the content security policy.
/// Scheme and host in lower case, the default port (80 for http, 443 for https) left out, so
/// equal origins compare equal.
/// No origin (so nothing matches it) for a URL with user information (`user@host`), a backslash,
/// whitespace or control characters, or another scheme than http and https.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    if host.contains('@') || host.contains('\\') || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    // host and port; an IPv6 host keeps its brackets, a bare IPv6 address is refused
    let (name, port) = if let Some(rest) = host.strip_prefix('[') {
        let (ip, after) = rest.split_once(']')?;
        if ip.is_empty() || !ip.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
            return None;
        }
        let port = match after {
            "" => None,
            p => Some(p.strip_prefix(':')?),
        };
        (format!("[{ip}]"), port)
    } else {
        match host.split_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (host.clone(), None),
        }
    };
    if name.is_empty() || name.contains(':') && !name.starts_with('[') {
        return None;
    }
    // the port: decimal digits only (no sign), 1 to 65535; leading zeros are normalised (`:080`
    // is port 80)
    let port: Option<u16> = match port {
        None => None,
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => match p.trim_start_matches('0').parse::<u32>() {
            Ok(n @ 1..=65535) => Some(n as u16),
            _ => return None,
        },
        Some(_) => return None,
    };
    Some(match (scheme.as_str(), port) {
        (_, None) | ("http", Some(80)) | ("https", Some(443)) => format!("{scheme}://{name}"),
        (_, Some(p)) => format!("{scheme}://{name}:{p}"),
    })
}

/// The actions of a discovery document (`<app name=…><action ext= name= urlsrc=/></app>`).
pub fn parse_actions(xml: &str) -> Result<Vec<Action>, String> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(xml);
    let mut out = vec![];
    loop {
        match r.read_event().map_err(|e| format!("discovery: {e}"))? {
            Event::DocType(_) => return Err("discovery: a document type declaration is not accepted".into()),
            Event::Empty(e) | Event::Start(e) if e.name().as_ref() == b"action" => {
                let mut a = Action { ext: String::new(), name: String::new(), urlsrc: String::new() };
                for at in e.attributes().flatten() {
                    let v = at.unescape_value().map_err(|e| format!("discovery: {e}"))?.to_string();
                    match at.key.as_ref() {
                        b"ext" => a.ext = v.to_ascii_lowercase(),
                        b"name" => a.name = v,
                        b"urlsrc" => a.urlsrc = v,
                        _ => {}
                    }
                }
                if !a.ext.is_empty() && !a.urlsrc.is_empty() && (a.urlsrc.starts_with("https://") || a.urlsrc.starts_with("http://")) {
                    out.push(a);
                }
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

/// The origin the office's pages must be on: the office URL the browser uses
/// (`I3CM_OFFICE_ORIGIN`, the one origin the content security policy allows); without it, the
/// origin of the discovery URL. The discovery may be read elsewhere (the offers read it on a port
/// of the proxy that is not published), its pages must still be on the office's origin.
pub fn allowed_origin(discovery_url: &str, office_origin: Option<&str>) -> Option<String> {
    office_origin.map(str::trim).filter(|s| !s.is_empty()).and_then(origin_of).or_else(|| origin_of(discovery_url))
}

/// Only actions on the allowed origin (see [`allowed_origin`]): an office page elsewhere would
/// stay blank, and the browser is never sent to another origin.
pub fn same_origin(actions: Vec<Action>, want: Option<String>) -> Vec<Action> {
    // fail closed: without a known origin nothing is kept
    let (keep, drop): (Vec<_>, Vec<_>) = actions.into_iter().partition(|a| want.is_some() && origin_of(&a.urlsrc) == want);
    if !drop.is_empty() {
        tracing::warn!(dropped = drop.len(), origin = ?want, "WOPI discovery: actions on another origin than the office's are left out");
    }
    keep
}

/// Wakes the discovery reader early (a proof failed: the office may have rotated its keys).
pub static REFRESH: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Completed reads of the discovery (successful or not), counted by the reader: a call refused for
/// its proof waits for the next one (see [`reread_after_bad_proof`]).
static ROUNDS: std::sync::LazyLock<tokio::sync::watch::Sender<u64>> = std::sync::LazyLock::new(|| tokio::sync::watch::channel(0).0);
/// When the discovery was last read, or a refused call last waited for a read in vain (none yet:
/// as long ago as can be).
static LAST_READ: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
/// The reader reads again at most once a minute; a refused proof waits only when that minute is over.
const REREAD_AFTER: std::time::Duration = std::time::Duration::from_secs(60);
/// How long a refused call waits for that read: a little more than the time limit of
/// [`fetch_discovery`] (10 s), so a slow read still counts.
pub const REREAD_WAIT: std::time::Duration = std::time::Duration::from_secs(12);

/// Told by the discovery reader after every read, successful or not.
pub fn discovery_read() {
    *LAST_READ.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    ROUNDS.send_modify(|n| *n += 1);
}

/// For tests: forget when the discovery was read last.
#[doc(hidden)]
pub fn forget_discovery_read() {
    *LAST_READ.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// A proof was refused: the office may have new keys. When the last read of the discovery is
/// older than a minute, wake the reader and wait for its read (at most `wait`); calls refused at
/// the same time share that one read. Answers whether a read happened, so the proof is worth
/// checking once more; a read younger than a minute answers `false` at once (no more reads than
/// one a minute, whatever callers send).
pub async fn reread_after_bad_proof(wait: std::time::Duration) -> bool {
    let fresh = LAST_READ.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() < REREAD_AFTER);
    // subscribed before the reader is woken: its read cannot slip past
    let mut rx = ROUNDS.subscribe();
    REFRESH.notify_one();
    if fresh {
        return false;
    }
    // a read that was already under way counts too: rare, and the next try comes after the minute
    let read = matches!(tokio::time::timeout(wait, rx.changed()).await, Ok(Ok(())));
    if !read {
        // the reader did not answer: further refused calls within the minute do not wait again
        *LAST_READ.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    }
    read
}

static CONFIG: RwLock<Option<WopiConfig>> = RwLock::new(None);

/// Switch the WOPI host on (or replace its settings, e.g. after reading the discovery again).
pub fn configure(c: WopiConfig) {
    if let Ok(mut g) = CONFIG.write() {
        *g = Some(c);
    }
}

fn config() -> Result<WopiConfig, BaseError> {
    CONFIG.read().ok().and_then(|g| g.clone()).ok_or_else(|| {
        BaseError::conflict("wopi.not_configured", "online office is not set up on this instance")
            .hint("the operator sets I3CM_WOPI_DISCOVERY (the office's /hosting/discovery URL) and I3CM_PUBLIC_URL")
    })
}

/// Settings from the environment: `I3CM_WOPI_PROOF` (`enforce`, default, or `log`) and
/// `I3CM_PUBLIC_URL` (required in both modes). Answers an operator message when they do not fit.
pub fn mode_from_env() -> Result<(ProofMode, Option<String>), String> {
    let mode = match std::env::var("I3CM_WOPI_PROOF").unwrap_or_default().trim() {
        "" | "enforce" => ProofMode::Enforce,
        "log" => ProofMode::Log,
        other => return Err(format!("I3CM_WOPI_PROOF={other}: use `enforce` (default) or `log` (development tenants only)")),
    };
    let url = std::env::var("I3CM_PUBLIC_URL").ok().map(|u| u.trim().trim_end_matches('/').to_string()).filter(|u| !u.is_empty());
    check_mode(mode, url.as_deref())?;
    Ok((mode, url))
}

/// Proof keys are checked (or logged) against the canonical external URL: without it the
/// instance does not start.
pub fn check_mode(mode: ProofMode, public_url: Option<&str>) -> Result<(), String> {
    if public_url.is_none() {
        let _ = mode;
        return Err("online office (I3CM_WOPI_DISCOVERY) needs I3CM_PUBLIC_URL, the external base URL the office calls and signs (e.g. https://erp.example.com)".into());
    }
    if let Some(u) = public_url
        && !(u.starts_with("https://") || u.starts_with("http://"))
    {
        return Err(format!("I3CM_PUBLIC_URL={u}: give the full base URL with scheme (https://…)"));
    }
    Ok(())
}

/// Read the proof keys from a discovery document (`<proof-key value= modulus= exponent=
/// oldmodulus= oldexponent= …/>`). A document type declaration is refused: no entities, no
/// external references (XXE).
pub fn parse_discovery(xml: &str) -> Result<(Option<ProofKey>, Option<ProofKey>), String> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(xml);
    let b64 = |v: &str| base64::engine::general_purpose::STANDARD.decode(v.trim()).map_err(|e| format!("proof key: {e}"));
    loop {
        match r.read_event().map_err(|e| format!("discovery: {e}"))? {
            Event::DocType(_) => return Err("discovery: a document type declaration is not accepted".into()),
            Event::Empty(e) | Event::Start(e) if e.name().as_ref() == b"proof-key" => {
                let get = |k: &[u8]| -> Result<Option<String>, String> {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == k {
                            return Ok(Some(a.unescape_value().map_err(|e| format!("discovery: {e}"))?.to_string()));
                        }
                    }
                    Ok(None)
                };
                let key = |m: Option<String>, x: Option<String>| -> Result<Option<ProofKey>, String> {
                    match (m, x) {
                        (Some(m), Some(x)) if !m.trim().is_empty() => Ok(Some(ProofKey { modulus: b64(&m)?, exponent: b64(&x)? })),
                        _ => Ok(None),
                    }
                };
                let cur = key(get(b"modulus")?, get(b"exponent")?)?;
                let old = key(get(b"oldmodulus")?, get(b"oldexponent")?)?;
                return Ok((cur, old));
            }
            Event::Eof => return Ok((None, None)),
            _ => {}
        }
    }
}

/// What the discovery says: proof keys and actions.
pub struct Discovery {
    pub current: Option<ProofKey>,
    pub old: Option<ProofKey>,
    pub actions: Vec<Action>,
    /// SHA-256 of the document: another office behind the same URL gives another one.
    pub fingerprint: String,
}

/// Read the discovery and switch the WOPI host to it when it differs from the one read last
/// (`last`: its fingerprint). Answers whether the settings changed. The reader calls this every
/// few minutes: after the operator switched offers (another office behind the same discovery URL),
/// the server follows without a restart.
pub async fn refresh_discovery(url: &str, mode: ProofMode, public_url: &str, last: &mut Option<String>) -> Result<bool, String> {
    let d = fetch_discovery(url).await?;
    if last.as_deref() == Some(d.fingerprint.as_str()) {
        return Ok(false);
    }
    if d.current.is_none() {
        tracing::warn!(%url, "WOPI discovery without proof key: calls of the office are refused in `enforce`");
    }
    if last.is_some() {
        tracing::info!(%url, "WOPI discovery changed (another office or new keys): settings replaced");
    }
    *last = Some(d.fingerprint.clone());
    configure(WopiConfig { public_url: public_url.to_string(), mode, current: d.current, old: d.old, actions: d.actions });
    Ok(true)
}

/// Fetch the discovery of the office: only the URL the operator configured, no redirects, at
/// most 1 MiB (also without a length, read piece by piece), 10 seconds (no requests to
/// addresses taken from callers: SSRF).
pub async fn fetch_discovery(url: &str) -> Result<Discovery, String> {
    let body = fetch_discovery_body(url).await?;
    let xml = String::from_utf8_lossy(&body);
    let (current, old) = parse_discovery(&xml)?;
    let want = allowed_origin(url, std::env::var("I3CM_OFFICE_ORIGIN").ok().as_deref());
    let actions = same_origin(parse_actions(&xml)?, want.clone());
    // without an action the office is not usable: an error, so the reader tries again (backoff)
    if actions.is_empty() {
        return Err(format!("discovery {url}: no action on the office origin {}", want.unwrap_or_default()));
    }
    use sha2::Digest;
    let fingerprint = hex::encode(sha2::Sha256::digest(&body));
    Ok(Discovery { current, old, actions, fingerprint })
}

/// The discovery document as the office serves it, with the limits of [`fetch_discovery`].
pub async fn fetch_discovery_body(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let mut res = client.get(url).send().await.map_err(|e| format!("discovery {url}: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("discovery {url}: HTTP {}", res.status()));
    }
    if res.content_length().is_some_and(|l| l > 1 << 20) {
        return Err(format!("discovery {url}: larger than 1 MiB"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| format!("discovery {url}: {e}"))? {
        if body.len() + chunk.len() > 1 << 20 {
            return Err(format!("discovery {url}: larger than 1 MiB"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// .NET ticks (100 ns since 0001-01-01) of 1970-01-01.
const TICKS_1970: i64 = 621_355_968_000_000_000;
/// Oldest accepted proof timestamp.
const PROOF_MAX_AGE_SECS: i64 = 20 * 60;

/// The bytes the office signs: token, URL (upper case) and timestamp, each with its length.
pub fn proof_input(token: &str, url: &str, ticks: i64) -> Vec<u8> {
    let url = url.to_uppercase();
    let mut v = vec![];
    v.extend((token.len() as u32).to_be_bytes());
    v.extend(token.as_bytes());
    v.extend((url.len() as u32).to_be_bytes());
    v.extend(url.as_bytes());
    v.extend(8u32.to_be_bytes());
    v.extend(ticks.to_be_bytes());
    v
}

fn verify(key: &ProofKey, msg: &[u8], sig_b64: &str) -> bool {
    let Ok(sig) = base64::engine::general_purpose::STANDARD.decode(sig_b64.trim()) else { return false };
    let k = ring::signature::RsaPublicKeyComponents { n: &key.modulus, e: &key.exponent };
    k.verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, msg, &sig).is_ok()
}

/// Check the proof of a call: the current key with the proof or the old proof, or the old key
/// with the proof (keys rotate); timestamp at most 20 minutes old.
fn check_proof(c: &WopiConfig, h: &HeaderMap, token: &str, path_and_query: &str) -> Result<(), String> {
    let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
    let ticks: i64 = get("x-wopi-timestamp").and_then(|t| t.trim().parse().ok()).ok_or("no X-WOPI-TimeStamp")?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let at = ticks.checked_sub(TICKS_1970).ok_or("X-WOPI-TimeStamp out of range")? / 10_000_000;
    if now - at > PROOF_MAX_AGE_SECS {
        return Err("X-WOPI-TimeStamp older than 20 minutes".into());
    }
    if at - now > PROOF_MAX_AGE_SECS {
        return Err("X-WOPI-TimeStamp more than 20 minutes in the future".into());
    }
    let url = format!("{}{}", c.public_url, path_and_query);
    let msg = proof_input(token, &url, ticks);
    let proof = get("x-wopi-proof").unwrap_or_default();
    let proof_old = get("x-wopi-proofold").unwrap_or_default();
    let ok = c.current.as_ref().is_some_and(|k| verify(k, &msg, &proof) || verify(k, &msg, &proof_old))
        || c.old.as_ref().is_some_and(|k| verify(k, &msg, &proof));
    if ok { Ok(()) } else { Err("proof does not verify with the office's keys".into()) }
}

#[derive(Deserialize)]
pub(crate) struct TokenQ {
    access_token: Option<String>,
}

/// Errors in WOPI terms: the office reads the status (401 token, 404 file, 409 lock, 413 size,
/// 500 proof); the body names the error for people reading logs.
fn wopi_error(e: BaseError) -> Response {
    let status = match (e.kind, e.error_id.as_str()) {
        (_, "wopi.file_too_large") => StatusCode::PAYLOAD_TOO_LARGE,
        (ErrorKind::Unauthenticated, _) => StatusCode::UNAUTHORIZED,
        (ErrorKind::NotFound, _) => StatusCode::NOT_FOUND,
        (ErrorKind::Conflict, _) => StatusCode::CONFLICT,
        (ErrorKind::Internal, _) => StatusCode::INTERNAL_SERVER_ERROR,
        (ErrorKind::Unavailable, _) => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_REQUEST,
    };
    let mut e = e;
    if e.hint.is_none() {
        e.hint = i3cm_core::hints::hint_for(&e.error_id).map(str::to_string);
    }
    let mut r = (status, Json(e)).into_response();
    if status == StatusCode::SERVICE_UNAVAILABLE {
        r.headers_mut().insert(axum::http::header::RETRY_AFTER, HeaderValue::from(i3cm_store::sync_gate::RETRY_AFTER_SECS));
    }
    r
}

/// Resolve the pass and check the proof. The access token never goes to a log.
#[allow(clippy::result_large_err)] // the error is the finished response
async fn open(s: &Store, h: &HeaderMap, uri: &axum::http::Uri, id: Uuid, q: &TokenQ) -> Result<(Pass, Ctx), Response> {
    open_or_expired(s, h, uri, id, q, false).await.map(|(p, _)| p)
}

/// [`open`]; with `allow_expired` also a pass that ended less than a day ago (the answer says it
/// expired), for a regular save that is kept apart as a save conflict.
#[allow(clippy::result_large_err)] // the error is the finished response
async fn open_or_expired(
    s: &Store,
    h: &HeaderMap,
    uri: &axum::http::Uri,
    id: Uuid,
    q: &TokenQ,
    allow_expired: bool,
) -> Result<((Pass, Ctx), bool), Response> {
    let token = q.access_token.clone().unwrap_or_default();
    let cfg = config().map_err(wopi_error)?;
    let ((pass, ctx), expired) = s.wopi_pass_or_expired(&token, id, allow_expired).await.map_err(wopi_error)?;
    // a tenant still syncing answers 503 with Retry-After, as the API does
    s.tenant_gate(ctx.tenant).await.map_err(wopi_error)?;
    let pq = uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    let mut proof = check_proof(&cfg, h, &token, &pq);
    // the reader may have taken new keys while the pass was checked: the settings of now
    if proof.is_err()
        && let Ok(now) = config()
    {
        proof = check_proof(&now, h, &token, &pq);
    }
    // the office may have new keys (rotated, a new container, another office): read the
    // discovery again, at most once a minute, and check the proof once more with what it says;
    // only a caller with a valid pass gets this far. A development tenant in log mode lets the
    // call through anyway: it only wakes the reader.
    let let_through = cfg.mode == ProofMode::Log && ctx.development;
    if proof.is_err() {
        if let_through {
            REFRESH.notify_one();
        } else if reread_after_bad_proof(REREAD_WAIT).await
            && let Ok(now) = config()
        {
            proof = check_proof(&now, h, &token, &pq);
        }
    }
    if let Err(why) = proof {
        if cfg.mode == ProofMode::Log && ctx.development {
            tracing::warn!(object = %id, reason = %why, "WOPI proof failed (log mode, development tenant): let through");
        } else {
            tracing::warn!(object = %id, reason = %why, "WOPI proof failed: refused");
            return Err(wopi_error(BaseError::new(
                ErrorKind::Internal,
                "wopi.bad_proof",
                "the call does not carry a valid proof of the office",
            )));
        }
    }
    Ok(((pass, ctx), expired))
}

/// The display name of an object as the caller sees it (its main type's name), empty when it
/// cannot be read.
async fn display_name(s: &Store, ctx: &Ctx, id: Uuid) -> String {
    s.get_object(ctx, id, None, "en")
        .await
        .ok()
        .and_then(|o| serde_json::to_value(o).ok())
        .and_then(|v| {
            let types = v.get("types")?.as_array()?.clone();
            let pick = |t: &serde_json::Value| t.get("displayName").and_then(|n| n.as_str()).filter(|n| !n.is_empty()).map(str::to_string);
            types
                .iter()
                .filter(|t| !t.get("implied").and_then(|i| i.as_bool()).unwrap_or(false))
                .find_map(pick)
                .or_else(|| types.iter().find_map(pick))
        })
        .unwrap_or_default()
}

fn info_json(i: &FileInfo, pass: &Pass, name: &str) -> serde_json::Value {
    json!({
        "BaseFileName": i.name,
        "Size": i.size,
        "Version": i.version.to_string(),
        "OwnerId": i.owner.map(|o| o.to_string()).unwrap_or_default(),
        "UserId": pass.account.to_string(),
        "UserFriendlyName": name,
        "LastModifiedTime": i.modified,
        "UserCanWrite": i.may_write,
        "ReadOnly": !i.may_write,
        "SupportsLocks": true,
        "SupportsGetLock": true,
        "SupportsExtendedLockLength": true,
        "SupportsUpdate": true,
        "UserCanNotWriteRelative": true,
        "SupportsRename": false,
        "UserCanRename": false,
    })
}

fn with_lock(mut r: Response, lock: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(lock) {
        r.headers_mut().insert("x-wopi-lock", v);
    }
    r
}

fn conflict(lock: &str, reason: &str) -> Response {
    let mut r = with_lock(StatusCode::CONFLICT.into_response(), lock);
    if let Ok(v) = HeaderValue::from_str(reason) {
        r.headers_mut().insert("x-wopi-lockfailurereason", v);
    }
    r
}

/// CheckFileInfo.
pub(crate) async fn check_file_info(
    State(s): State<Store>,
    h: HeaderMap,
    uri: axum::http::Uri,
    Path(id): Path<Uuid>,
    Query(q): Query<TokenQ>,
) -> Response {
    let (pass, ctx) = match open(&s, &h, &uri, id, &q).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    match s.wopi_info(&ctx, &pass).await {
        Ok(i) => {
            let name = display_name(&s, &ctx, pass.account).await;
            let mut r = Json(info_json(&i, &pass, &name)).into_response();
            r.headers_mut().insert("x-wopi-itemversion", HeaderValue::from(i.version));
            r
        }
        Err(e) => wopi_error(e),
    }
}

/// GetFile.
pub(crate) async fn get_file(
    State(s): State<Store>,
    h: HeaderMap,
    uri: axum::http::Uri,
    Path(id): Path<Uuid>,
    Query(q): Query<TokenQ>,
) -> Response {
    let (_, ctx) = match open(&s, &h, &uri, id, &q).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let info = match s.content_info(&ctx, id).await {
        Ok(i) => i,
        Err(e) => return wopi_error(e),
    };
    let version = s
        .wopi_info(&ctx, &Pass { tenant: ctx.tenant, account: ctx.me(), object: id, mode: "view".into(), ..Default::default() })
        .await
        .map(|i| i.version)
        .unwrap_or(0);
    match files::stream(&HeaderMap::new(), info, false).await {
        Ok(mut r) => {
            r.headers_mut().insert("x-wopi-itemversion", HeaderValue::from(version));
            r
        }
        Err(ApiError(e)) => wopi_error(e),
    }
}

fn header<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k).and_then(|v| v.to_str().ok())
}

/// Lock, Unlock, RefreshLock, UnlockAndRelock, GetLock and PutRelativeFile (`X-WOPI-Override`).
pub(crate) async fn file_post(
    State(s): State<Store>,
    h: HeaderMap,
    uri: axum::http::Uri,
    Path(id): Path<Uuid>,
    Query(q): Query<TokenQ>,
) -> Response {
    let (pass, ctx) = match open(&s, &h, &uri, id, &q).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let lock = header(&h, "x-wopi-lock").unwrap_or("").to_string();
    let res = match header(&h, "x-wopi-override").unwrap_or("") {
        "LOCK" => s.wopi_lock(&ctx, &pass, &lock, header(&h, "x-wopi-oldlock")).await,
        "UNLOCK" => s.wopi_unlock(&ctx, &pass, &lock, false).await,
        "REFRESH_LOCK" => s.wopi_unlock(&ctx, &pass, &lock, true).await,
        "GET_LOCK" => {
            return match s.wopi_get_lock(&ctx, &pass).await {
                Ok(l) => with_lock(StatusCode::OK.into_response(), &l),
                Err(e) => wopi_error(e),
            };
        }
        "PUT_RELATIVE" => return StatusCode::NOT_IMPLEMENTED.into_response(),
        other => {
            return wopi_error(BaseError::invalid("wopi.bad_override", "unknown X-WOPI-Override").with("override", other.to_string()));
        }
    };
    match res {
        Ok(LockResult::Ok) => {
            let v = s.wopi_info(&ctx, &pass).await.map(|i| i.version).unwrap_or(0);
            let mut r = StatusCode::OK.into_response();
            r.headers_mut().insert("x-wopi-itemversion", HeaderValue::from(v));
            r
        }
        Ok(LockResult::Conflict(cur)) => conflict(
            &cur,
            if cur.is_empty() {
                "the file is not locked by the office or is locked through the API"
            } else {
                "the file is locked with another lock id"
            },
        ),
        Err(e) => wopi_error(e),
    }
}

/// A body announced larger than an office may save is refused before it is read.
pub(crate) async fn refuse_too_large(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let len = req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if len.is_some_and(|l| l > MAX_FILE_BYTES) {
        return wopi_error(i3cm_store::wopi::file_too_large());
    }
    next.run(req).await
}

/// Bytes of saves being read at the same time (1 GiB, counted in MiB): many parallel large
/// saves wait instead of filling the memory.
static IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1024);

/// A refusal of a save as the office is told about it: why, the kernel's message, and for a
/// lock conflict the current lock id.
struct Refused {
    reason: Reason,
    text: String,
    lock: String,
}

/// Whether error `e` of a save is a refusal for one of the reasons of a save conflict (and which);
/// `None` for errors that are no refusal (a busy tenant, a broken transfer, a bad request, a
/// failure of the server): those are answered as they are and keep nothing.
fn refusal_of(e: &BaseError) -> Option<Reason> {
    match e.error_id.as_str() {
        "wopi.view_only" => Some(Reason::Frozen),
        // a protected room takes the right to write as a withdrawn right does
        "rights.denied" | "room.protected" => Some(Reason::Denied),
        "object.not_found" | "type.no_such_part" => Some(Reason::Unreadable),
        "version.changed" => Some(Reason::Outdated),
        "lock.held" | "lock.expired" | "wopi.not_locked" | "wopi.session_expired" => Some(Reason::LockLost),
        "tenant.busy" | "order.retry" | "wopi.file_too_large" | "wopi.bad_lock" | "wopi.bad_override" | "wopi.incomplete" => None,
        _ if e.error_id.starts_with("auth.") || e.error_id.starts_with("tenant.") => None,
        // anything else an order of a save refuses comes from module code (its content hooks)
        _ if matches!(e.kind, ErrorKind::Invalid | ErrorKind::Conflict | ErrorKind::NotFound | ErrorKind::Unprocessable) => {
            Some(Reason::Hook)
        }
        _ => None,
    }
}

/// The kernel's short message for a reason recorded instead of the one the save met.
fn reason_text(r: Reason) -> &'static str {
    match r {
        Reason::Unreadable => "the document is gone or may no longer be read",
        Reason::Denied => "the right to write the document is gone",
        Reason::Frozen => "the document is frozen; it may only be viewed",
        Reason::LockLost => "the office's lock on the document is gone",
        Reason::Outdated => "the document changed since the office opened it",
        Reason::Hook => "a module refused the save",
    }
}

/// A header value from a text: visible ASCII only, at most 200 characters.
fn header_text(t: &str) -> HeaderValue {
    let v: String = t.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '?' }).take(200).collect();
    HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static("the save was refused"))
}

/// The answer the office understands for a refused save (`expired`: the pass had ended, which
/// stays 401 whatever else holds).
fn refused_answer(r: &Refused, expired: bool) -> Response {
    if expired {
        return wopi_error(i3cm_store::wopi::session_expired());
    }
    match r.reason {
        Reason::Frozen => wopi_error(
            BaseError::new(ErrorKind::Unauthenticated, "wopi.view_only", "the object is frozen; the office may only view it")
                .hint("open the document again; a frozen document opens for viewing"),
        ),
        Reason::Denied => wopi_error(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "write")),
        Reason::Unreadable => wopi_error(BaseError::not_found("object.not_found", "object not found")),
        Reason::LockLost => conflict(
            &r.lock,
            if r.lock.is_empty() {
                "the file is not locked by the office or is locked through the API"
            } else {
                "the file is locked with another lock id"
            },
        ),
        Reason::Outdated => (StatusCode::CONFLICT, Json(json!({"COOLStatusCode": 1010, "LOOLStatusCode": 1010}))).into_response(),
        Reason::Hook => {
            let mut resp =
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error_id": "wopi.save_refused", "description": r.text, "params": {}})))
                    .into_response();
            resp.headers_mut().insert("x-wopi-servererror", header_text(&r.text));
            resp
        }
    }
}

/// Keep a refused regular save as a save conflict of the pass's person and answer the office:
/// the reason recorded is the first that holds (`unreadable`, `denied`, `frozen` before the one
/// the save met), the answer follows it, and `X-I3cm-Save-Conflict` names the case when one was
/// kept (not beyond the person's limits, not for agents).
async fn keep_apart(s: &Store, ctx: &Ctx, pass: &Pass, met: Refused, data: &[u8], expired: bool) -> Response {
    let (reason, version) = match s.refusal_reason(ctx, pass.object, met.reason).await {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(object = %pass.object, error = %e.error_id, "a refused save could not be classified; it was not kept");
            return refused_answer(&met, expired);
        }
    };
    let mut answer =
        Refused { text: if reason == met.reason { met.text.clone() } else { reason_text(reason).into() }, reason, lock: met.lock };
    if reason == Reason::LockLost && answer.lock.is_empty() && !expired {
        answer.lock = s.wopi_get_lock(ctx, pass).await.unwrap_or_default();
    }
    let src = SaveSource {
        source: "wopi",
        session: pass.id,
        original: pass.object,
        version_at_open: pass.version_at_open,
        name: pass.name.clone(),
        filename: pass.filename.clone(),
        media_type: pass.media_type.clone(),
    };
    let refusal = Refusal { reason, text: answer.text.clone(), version_at_save: version.filter(|_| reason != Reason::Unreadable) };
    let mut resp = refused_answer(&answer, expired);
    match s.keep_refused_save(ctx, &src, &refusal, data).await {
        Ok(Kept::Case(id)) => {
            if let Ok(v) = HeaderValue::from_str(&id.to_string()) {
                resp.headers_mut().insert("x-i3cm-save-conflict", v);
            }
        }
        Ok(Kept::TooMany) => {
            tracing::warn!(object = %pass.object, account = %ctx.me(), "a refused save was not kept: the person's save conflicts are at their limit")
        }
        Ok(Kept::NotPerson) => {}
        Err(e) => {
            tracing::warn!(object = %pass.object, account = %ctx.me(), error = %e.error_id, "a refused save could not be kept as a save conflict")
        }
    }
    resp
}

/// One save of the office as far as it may be refused.
struct Save<'a> {
    s: &'a Store,
    ctx: &'a Ctx,
    pass: &'a Pass,
    body: &'a [u8],
    /// A regular or exit save of an edit pass: a refusal is kept apart.
    divert: bool,
    /// The pass had ended (less than a day ago).
    expired: bool,
}

impl Save<'_> {
    /// The save was refused for `reason`: kept apart, or (an autosave, a view pass) answered as
    /// before save conflicts: a lock conflict with its own text, a stale state with 1010.
    async fn refused(&self, reason: Reason, text: &str, lock: &str) -> Response {
        let r = Refused { reason, text: text.to_string(), lock: lock.to_string() };
        if self.divert {
            return keep_apart(self.s, self.ctx, self.pass, r, self.body, self.expired).await;
        }
        match reason {
            Reason::LockLost => conflict(lock, text),
            _ => refused_answer(&r, self.expired),
        }
    }

    /// The save failed with `e`: a refusal of a diverted save as [`Save::refused`]; anything
    /// else, and every error of a save that is not diverted, as it is.
    async fn error(&self, e: BaseError) -> Response {
        match refusal_of(&e) {
            Some(r) if self.divert => self.refused(r, &e.description, "").await,
            _ => wopi_error(e),
        }
    }
}

/// PutFile. The body is read after pass and proof are checked, within the shared byte budget,
/// also when the save is refused before (the right to write is gone, the object frozen, the pass
/// expired less than a day ago): a regular or exit save of an edit pass that is refused for one
/// of the reasons of a save conflict is kept apart for the person ([`keep_apart`]). A view pass,
/// an autosave, a person at the limit of open cases (checked before the body) and errors that are
/// no refusal are answered as they are and keep nothing.
pub(crate) async fn put_file(
    State(s): State<Store>,
    h: HeaderMap,
    uri: axum::http::Uri,
    Path(id): Path<Uuid>,
    Query(q): Query<TokenQ>,
    body: axum::body::Body,
) -> Response {
    let truthy = |k: &str| header(&h, k).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let autosave = truthy("x-cool-wopi-isautosave") || truthy("x-lool-wopi-isautosave");
    let exit = truthy("x-cool-wopi-isexitsave") || truthy("x-lool-wopi-isexitsave");
    let regular = !autosave || exit;
    let ((pass, ctx), expired) = match open_or_expired(&s, &h, &uri, id, &q, regular).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Some(o) = header(&h, "x-wopi-override")
        && o != "PUT"
    {
        return wopi_error(BaseError::invalid("wopi.bad_override", "PutFile takes X-WOPI-Override: PUT").with("override", o.to_string()));
    }
    let divert = pass.mode == "edit" && regular;
    // refused before the body: kept apart only when it may be (else answered as today)
    let before = if expired { Some(i3cm_store::wopi::session_expired()) } else { s.wopi_check_write(&ctx, &pass).await.err() };
    if let Some(e) = &before {
        let kept = divert
            && refusal_of(e).is_some()
            && s.save_conflict_possible(&ctx, &i3cm_store::save_conflicts::save_key(ctx.me(), id, &pass.id.to_string()))
                .await
                .unwrap_or(false);
        if !kept {
            return wopi_error(e.clone());
        }
    }
    let announced =
        h.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(MAX_FILE_BYTES);
    let mib = announced.min(MAX_FILE_BYTES).div_ceil(1 << 20).max(1) as u32;
    // waiting for the budget is bounded: slow saves cannot hold every other save forever
    let budget = match tokio::time::timeout(std::time::Duration::from_secs(30), IN_FLIGHT.acquire_many(mib)).await {
        Ok(Ok(p)) => p,
        Ok(Err(_)) => return wopi_error(BaseError::internal("save budget closed")),
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error_id": "wopi.busy", "description": "too many saves at the same time", "params": {}, "hint": i3cm_core::hints::hint_for("wopi.busy")})),
            )
                .into_response()
        }
    };
    // reading the body is bounded in time too; an aborted transfer is not a size error
    let body: Bytes =
        match tokio::time::timeout(std::time::Duration::from_secs(300), axum::body::to_bytes(body, MAX_FILE_BYTES as usize + 1)).await {
            Ok(Ok(b)) if b.len() as u64 <= MAX_FILE_BYTES => b,
            Ok(Ok(_)) => return wopi_error(i3cm_store::wopi::file_too_large()),
            Ok(Err(e)) if format!("{e:?}").contains("LengthLimit") => return wopi_error(i3cm_store::wopi::file_too_large()),
            Ok(Err(_)) | Err(_) => return wopi_error(BaseError::invalid("wopi.incomplete", "the file did not arrive completely")),
        };
    drop(budget);
    let save = Save { s: &s, ctx: &ctx, pass: &pass, body: &body, divert, expired };
    if let Some(e) = before {
        return save.error(e).await;
    }
    // the office saw another state of the file than the one stored now
    let mut expect = None;
    if let Some(ts) = header(&h, "x-cool-wopi-timestamp").or_else(|| header(&h, "x-lool-wopi-timestamp")).filter(|t| !t.is_empty()) {
        match s.wopi_info(&ctx, &pass).await {
            Ok(i) if !i.modified.is_empty() && i.modified != ts => {
                // a lost lock comes before an outdated state (the order of the reasons): the
                // same comparison as the write's own
                let given = header(&h, "x-wopi-lock").filter(|l| !l.is_empty());
                if let Ok(cur) = s.wopi_get_lock(&ctx, &pass).await
                    && given.is_some_and(|g| g != cur)
                {
                    let text = if cur.is_empty() { "the file is not locked" } else { "the file is locked with another lock id" };
                    return save.refused(Reason::LockLost, text, &cur).await;
                }
                return save.refused(Reason::Outdated, reason_text(Reason::Outdated), "").await;
            }
            // the save is written only if the object is still at the version checked here
            Ok(i) => expect = Some(i.version),
            Err(e) => return save.error(e).await,
        }
    }
    let lock = header(&h, "x-wopi-lock").filter(|l| !l.is_empty());
    match s.wopi_put(&ctx, &pass, lock, &body, autosave && !exit, expect).await {
        Ok(PutResult::Saved(v)) => {
            if regular {
                if let Err(e) = s.wopi_pass_saved(&pass, v).await {
                    tracing::warn!(object = %id, error = %e.error_id, "the version of the office pass was not moved");
                }
                // the person overwrote with exactly the bytes kept apart before: that case ends
                use sha2::Digest;
                let sha = hex::encode(sha2::Sha256::digest(&body));
                if let Err(e) = s.end_case_by_save(&ctx, id, pass.id, &sha).await {
                    tracing::warn!(object = %id, error = %e.error_id, "the save conflict of the pass did not end with its save");
                }
            }
            let modified = s.wopi_info(&ctx, &pass).await.map(|i| i.modified).unwrap_or_default();
            let mut r = Json(json!({"LastModifiedTime": modified})).into_response();
            r.headers_mut().insert("x-wopi-itemversion", HeaderValue::from(v));
            r
        }
        Ok(PutResult::Stale) => save.refused(Reason::Outdated, reason_text(Reason::Outdated), "").await,
        Ok(PutResult::Conflict(cur)) => {
            let text = if cur.is_empty() { "the file is not locked" } else { "the file is locked with another lock id" };
            save.refused(Reason::LockLost, text, &cur).await
        }
        Err(e) if e.error_id == "lock.held" => save.refused(Reason::LockLost, "the file is locked through the API", "").await,
        Err(e) => save.error(e).await,
    }
}

#[derive(Deserialize)]
pub(crate) struct SessionBody {
    mode: String,
}

/// `POST /v1/objects/{id}/wopi-session`: a pass for the office.
pub(crate) async fn open_session(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(b): Json<SessionBody>,
) -> R<Json<serde_json::Value>> {
    let r = auth(&s, &h).await?;
    // only a person's own account edits in the office (before the object is looked at)
    s.wopi_check_person(&r.ctx).await?;
    if b.mode != "view" && b.mode != "edit" {
        return Err(BaseError::invalid("wopi.bad_mode", "the mode of a WOPI session is `view` or `edit`").into());
    }
    let cfg = config()?;
    let wopi_src = format!("{}/wopi/files/{id}", cfg.public_url);
    // the office page for the file's extension and the mode, chosen before a pass exists: edit
    // falls back to view when the office only views this format; view falls back to the edit
    // page, which a view pass opens read-only (the kernel refuses every write of a view pass)
    // a frozen object, or one the caller may read but not write, opens for viewing only,
    // whatever was asked for (frozen or the right withdrawn between this check and the pass, the
    // edit page opens with a view pass: read-only, the answer says `view`)
    let mode = if b.mode == "edit" && !s.wopi_editable(&r.ctx, id).await? { "view" } else { b.mode.as_str() };
    let name = s
        .wopi_info(&r.ctx, &Pass { tenant: r.ctx.tenant, account: r.ctx.me(), object: id, mode: "view".into(), ..Default::default() })
        .await?
        .name;
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let pick = |n: &str| cfg.actions.iter().find(|a| a.ext == ext && a.name == n);
    let action = if mode == "edit" {
        pick("edit").or_else(|| pick("view"))
    } else {
        pick("view").or_else(|| pick("embedview")).or_else(|| pick("edit"))
    };
    let Some(action) = action else {
        return Err(BaseError::not_found("wopi.no_action", "the online office does not open this file type").with("extension", ext).into());
    };
    let shown = display_name(&s, &r.ctx, id).await;
    let (token, ttl, mode) = s.wopi_open(&r.ctx, id, mode, Some(shown.as_str()).filter(|n| !n.is_empty())).await?;
    let url = action_url(&action.urlsrc, &wopi_src);
    Ok(Json(
        json!({"access_token": token, "access_token_ttl": ttl, "wopiSrc": wopi_src, "actionUrl": url, "action": action.name, "mode": mode}),
    ))
}

/// `GET /v1/office`: whether an online office is set up, its origin and the extensions it
/// opens per action (for the office module's UI).
pub(crate) async fn office_info(State(s): State<Store>, h: HeaderMap) -> R<Json<serde_json::Value>> {
    let _ = auth(&s, &h).await?;
    let Ok(cfg) = config() else {
        return Ok(Json(json!({"configured": false})));
    };
    let mut ext: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = Default::default();
    for a in &cfg.actions {
        ext.entry(a.ext.clone()).or_default().insert(a.name.clone());
    }
    let origin = cfg.actions.first().and_then(|a| origin_of(&a.urlsrc));
    Ok(Json(json!({"configured": !cfg.actions.is_empty(), "origin": origin, "extensions": ext})))
}

/// `GET /v1/objects/{id}/wopi-buffer`: the autosave buffer (bytes; `X-I3cm-Buffer-Updated`,
/// `X-I3cm-Buffer-Locked`).
pub(crate) async fn get_buffer(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let (b, body) = s.wopi_buffer(&r.ctx, id).await?;
    let info =
        i3cm_store::uploads::ContentInfo { body, media_type: b.media_type.clone(), filename: None, sha256: b.sha256.clone(), size: b.size };
    let mut resp = files::stream(&h, info, true).await?;
    if let Ok(v) = HeaderValue::from_str(&b.updated) {
        resp.headers_mut().insert("x-i3cm-buffer-updated", v);
    }
    resp.headers_mut().insert("x-i3cm-buffer-locked", HeaderValue::from_static(if b.locked { "true" } else { "false" }));
    Ok(resp)
}

/// `POST /v1/objects/{id}/wopi-buffer/adopt`: the buffer becomes the new version.
pub(crate) async fn adopt_buffer(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<serde_json::Value>> {
    let r = auth(&s, &h).await?;
    let txn = s.wopi_adopt_buffer(&r.ctx, id).await?;
    Ok(Json(json!({"txn": txn})))
}

/// `DELETE /v1/objects/{id}/wopi-buffer`.
pub(crate) async fn drop_buffer(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<StatusCode> {
    let r = auth(&s, &h).await?;
    s.wopi_drop_buffer(&r.ctx, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_with_doctype_is_refused() {
        let xml = r#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY e SYSTEM "file:///etc/passwd">]><wopi-discovery><proof-key modulus="&e;" exponent="AQAB"/></wopi-discovery>"#;
        assert!(parse_discovery(xml).unwrap_err().contains("document type"));
    }

    #[test]
    fn discovery_keys_are_read() {
        let xml = r#"<wopi-discovery><net-zone/><proof-key oldvalue="" oldmodulus="AQID" oldexponent="AQAB" value="x" modulus="BAUG" exponent="AQAB"/></wopi-discovery>"#;
        let (cur, old) = parse_discovery(xml).unwrap();
        assert_eq!(cur.unwrap().modulus, vec![4, 5, 6]);
        assert_eq!(old.unwrap().modulus, vec![1, 2, 3]);
    }

    #[test]
    fn enforce_needs_the_public_url() {
        assert!(check_mode(ProofMode::Enforce, None).unwrap_err().contains("I3CM_PUBLIC_URL"));
        assert!(check_mode(ProofMode::Enforce, Some("https://erp.example.com")).is_ok());
        // the office calls and signs the external URL in both modes
        assert!(check_mode(ProofMode::Log, None).is_err());
        assert!(check_mode(ProofMode::Enforce, Some("erp.example.com")).is_err());
    }

    #[test]
    fn actions_and_office_page() {
        let xml = r#"<wopi-discovery><net-zone name="external-http"><app name="writer"><action ext="DOCX" name="edit" urlsrc="http://o:9980/browser/h/cool.html?"/><action ext="odt" name="view" urlsrc="https://o/x?&lt;ui=UI_LLCC&amp;&gt;&lt;rs=DC_LLCC&amp;&gt;"/><action ext="bad" name="edit" urlsrc="javascript:alert(1)"/></app></net-zone></wopi-discovery>"#;
        let a = parse_actions(xml).unwrap();
        assert_eq!(a.len(), 2, "{a:?}");
        assert_eq!(a[0].ext, "docx");
        assert_eq!(
            action_url(&a[0].urlsrc, "https://h/wopi/files/1"),
            "http://o:9980/browser/h/cool.html?WOPISrc=https%3A%2F%2Fh%2Fwopi%2Ffiles%2F1"
        );
        assert_eq!(action_url(&a[1].urlsrc, "https://h/w"), "https://o/x?WOPISrc=https%3A%2F%2Fh%2Fw");
        assert_eq!(origin_of("http://o:9980/browser/x"), Some("http://o:9980".into()));
        assert_eq!(origin_of("HTTPS://Office.Example.com:443/x"), Some("https://office.example.com".into()));
        assert_eq!(origin_of("http://o:80/x"), origin_of("http://o/y"));
        assert_ne!(origin_of("https://o:80/x"), origin_of("https://o/x"));
        assert!(parse_actions(r#"<!DOCTYPE x><wopi-discovery/>"#).is_err());
        // only the discovery's origin (the one the CSP allows)
        let kept = same_origin(a.clone(), allowed_origin("http://o:9980/hosting/discovery", None));
        assert_eq!(kept.iter().map(|x| x.ext.as_str()).collect::<Vec<_>>(), vec!["docx"]);
    }

    /// The reader follows a changed discovery behind the same URL (offers switched): the first
    /// read configures, an unchanged one changes nothing, another office's replaces the actions.
    #[tokio::test]
    async fn a_changed_discovery_replaces_the_settings() {
        // the WOPI settings are global to the process: one test at a time changes them, and the
        // previous settings come back afterwards (also when the test fails)
        static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _turn = TURN.lock().await;
        struct Restore(Option<WopiConfig>);
        impl Drop for Restore {
            fn drop(&mut self) {
                if let Ok(mut g) = CONFIG.write() {
                    *g = self.0.take();
                }
            }
        }
        let _restore = Restore(CONFIG.read().ok().and_then(|g| g.clone()));
        let doc = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = doc.clone();
        let app = axum::Router::new().route(
            "/hosting/discovery",
            axum::routing::get(move || {
                let d = served.lock().unwrap().clone();
                async move { d }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let office = |app: &str, ext: &str| {
            format!(
                r#"<wopi-discovery><net-zone><app name="{app}"><action ext="{ext}" name="edit" urlsrc="http://{addr}/{app}?"/></app></net-zone></wopi-discovery>"#
            )
        };
        let url = format!("http://{addr}/hosting/discovery");
        let mut last = None;
        let exts = || config().unwrap().actions.iter().map(|a| a.ext.clone()).collect::<Vec<_>>();
        *doc.lock().unwrap() = office("onlyoffice", "docx");
        assert!(refresh_discovery(&url, ProofMode::Log, "http://erp", &mut last).await.unwrap(), "first read configures");
        assert_eq!(exts(), vec!["docx"]);
        assert!(!refresh_discovery(&url, ProofMode::Log, "http://erp", &mut last).await.unwrap(), "unchanged: nothing to do");
        *doc.lock().unwrap() = office("collabora", "odt");
        assert!(refresh_discovery(&url, ProofMode::Log, "http://erp", &mut last).await.unwrap(), "another office behind the same URL");
        assert_eq!(exts(), vec!["odt"]);
        assert!(config().unwrap().actions[0].urlsrc.contains("/collabora?"));
    }

    /// Origins compare safely: user information, a backslash or another scheme give none (so
    /// nothing matches), IPv6 hosts keep their brackets, a trailing dot is another host, case and
    /// the default port do not count; without a known origin no action is kept.
    #[test]
    fn origins_fail_closed() {
        let o = |u: &str| origin_of(u);
        let table: &[(&str, Option<&str>)] = &[
            ("http://web:9980/x", Some("http://web:9980")),
            ("HTTP://WEB:9980/X", Some("http://web:9980")),
            ("https://Office.Example.com:443/x", Some("https://office.example.com")),
            ("http://[::1]:9980/x", Some("http://[::1]:9980")),
            ("http://[::1]:80/x", Some("http://[::1]")),
            ("http://[::1]/x", Some("http://[::1]")),
            ("http://web.:9980/x", Some("http://web.:9980")),
            ("http://user@web:9980/x", None),
            ("http://user:pw@web:9980/x", None),
            ("http://web:9980@evil.example/x", None),
            ("http://evil.example\\@web:9980/x", None),
            ("http://web :9980/x", None),
            ("javascript://web:9980/x", None),
            ("ftp://web:9980/x", None),
            ("http://web:99999/", None),
            ("http://web:65536/", None),
            ("http://web:abc/", None),
            ("http://web:0/", None),
            ("http://web:00/", None),
            ("http://web:+80/", None),
            ("http://web:-1/", None),
            ("http://web:/", None),
            ("http://web:80:80/", None),
            ("http://::1/", None),
            ("http://[]/", None),
            ("http://[::1]x/", None),
            ("http://web:080/x", Some("http://web")),
            ("http://web:09980/x", Some("http://web:9980")),
            ("https://web:65535/", Some("https://web:65535")),
            ("web:9980/x", None),
        ];
        for (url, want) in table {
            assert_eq!(o(url).as_deref(), *want, "{url}");
        }
        assert_ne!(o("http://web.:9980/"), o("http://web:9980/"), "a trailing dot is another host");
        let actions = parse_actions(
            r#"<wopi-discovery><net-zone><app name="w">
            <action ext="docx" name="edit" urlsrc="http://web:9980/a?"/>
            <action ext="odt" name="edit" urlsrc="http://user@web:9980/a?"/>
            <action ext="xlsx" name="edit" urlsrc="http://web.:9980/a?"/>
            <action ext="pptx" name="edit" urlsrc="HTTP://WEB:9980/a?"/>
            </app></net-zone></wopi-discovery>"#,
        )
        .unwrap();
        let kept = same_origin(actions.clone(), allowed_origin("http://web:9981/hosting/discovery", Some("http://web:9980")));
        // the parser already drops an action whose scheme is not lowercase http(s): fail closed
        assert_eq!(kept.iter().map(|a| a.ext.as_str()).collect::<Vec<_>>(), vec!["docx"]);
        assert!(same_origin(actions, None).is_empty(), "no known origin: nothing kept");
        assert_eq!(allowed_origin("not a url", Some("user@evil")), None);
    }

    /// The offers read the discovery on a port of the proxy that is not published (9981); its
    /// actions name the office's origin (9980). They are kept when that is the configured office
    /// origin; actions on any other origin are still left out.
    #[test]
    fn discovery_on_another_port_keeps_the_office_origin() {
        let xml = r#"<wopi-discovery><net-zone><app name="writer">
            <action ext="docx" name="edit" urlsrc="http://web:9980/hosting/wopi/word/edit?"/>
            <action ext="odt" name="edit" urlsrc="http://evil.example/x?"/>
            <action ext="xlsx" name="edit" urlsrc="http://web:9981/hosting/wopi/cell/edit?"/>
            </app></net-zone></wopi-discovery>"#;
        let a = parse_actions(xml).unwrap();
        let kept = same_origin(a.clone(), allowed_origin("http://web:9981/hosting/discovery", Some("http://web:9980")));
        assert_eq!(kept.iter().map(|x| x.ext.as_str()).collect::<Vec<_>>(), vec!["docx"], "the office's origin only");
        // https behind a TLS proxy: the default port does not count
        assert_eq!(
            allowed_origin("http://web:9981/hosting/discovery", Some("https://office.example.com/")),
            Some("https://office.example.com".into())
        );
        // without a configured origin, the discovery's own origin (the earlier behaviour)
        assert!(same_origin(a, allowed_origin("http://web:9981/hosting/discovery", Some(" "))).iter().all(|x| x.ext == "xlsx"));
    }

    #[test]
    fn proof_input_layout() {
        let v = proof_input("tok", "https://h/wopi/files/1?access_token=tok", 5);
        assert_eq!(&v[0..4], &3u32.to_be_bytes());
        assert_eq!(&v[4..7], b"tok");
        assert!(v.ends_with(&5i64.to_be_bytes()));
    }
}

//! Client for the i3cm core, cut to what drones need.
//!
//! * uploads with an upload token to the core's upload address: one request
//!   up to [`SINGLE_LIMIT`], above that a session with parts; an interrupted
//!   session resumes with the missing parts only. A finished upload gives a
//!   pickup ticket (`tk_…`) that one operation consumes (`{"ticket": …}`);
//!   the token is renewed when it is old or refused;
//! * idempotent calls: every write carries a key derived from business
//!   facts ([`idempotency_key`]), so a retry after a break carries the same key;
//! * error classes: decided on `error_id`, never on the HTTP status alone
//!   ([`Error`]);
//! * locks (leases) by filter: one lock per object (`limit: 1`), presented with
//!   `I3cm-Lock`, released on commit or with `DELETE /v1/locks/{id}`;
//! * the bearer token can be swapped while the drone runs
//!   ([`Client::reload_token_file`], [`Client::set_token`]) for the client and
//!   all its clones; the previous token is held until
//!   [`Client::confirm_token`] had a good answer with the new one, and a token
//!   the core refused ([`is_token_refusal`]) is not taken again;
//! * filter events (long-poll): the call follows the published contract and
//!   its answer is read tolerantly until the core ships it; until then the
//!   drone polls the filter after a pause.
//!
//! Synchronous on purpose (`ureq`): a drone does one thing at a time per
//! thread, and a blocking client keeps it simple to reason about.

// The closures hand back `ureq::Error`, which is large; it is ureq's type.
#![allow(clippy::result_large_err)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Stand-in for the core for tests of this crate and of the drones.
#[cfg(any(test, feature = "mock"))]
pub mod mock;

/// Files up to this size go in one request (`?single=1`).
pub const SINGLE_LIMIT: u64 = 64 * 1024 * 1024;
/// Part size for larger files.
pub const PART_SIZE: u64 = 16 * 1024 * 1024;
/// Attempts for one call when the trouble is the network or the server.
pub const RETRIES: u32 = 3;

/// An upload token older than this is renewed before use (the core's
/// default lifetime is one hour).
pub const TOKEN_RENEW: Duration = Duration::from_secs(30 * 60);

/// The longest `Retry-After` a request waits for before it tries again.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// `Retry-After` in seconds (the core sends it with 503 `tenant.syncing`,
/// for example); the HTTP-date form is not used by the core and is ignored.
fn retry_after(resp: &ureq::Response) -> Option<Duration> {
    resp.header("Retry-After")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// What [`Client::reload_token_file`] and [`Client::set_token`] did with a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    /// The token was taken; it is pending until [`Client::confirm_token`].
    Taken,
    /// The token is the current one (or the file is empty): nothing changed.
    Unchanged,
    /// The core refused this token at an earlier [`Client::confirm_token`]:
    /// it is not taken again until another one comes.
    Refused,
}

/// The outcome of [`Client::confirm_token`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenCheck {
    /// The core took the token (or none was pending); the previous one is dropped.
    Confirmed,
    /// The core refused the new token; the client is back on the previous one.
    RolledBack,
    /// The token changed during the call (another thread swapped or rolled
    /// back); this answer changed nothing. Check [`Client::token_pending`]:
    /// a newer token may still wait for its own confirmation.
    Superseded,
}

/// Why a call did not succeed.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Network, 5xx (also `tenant.syncing` after a core start), 408, 429,
    /// `server.busy`, `upload.too_many` (concurrent uploads of one token), and
    /// the account's limits (`upload.staging_full`, `ticket.too_many`, which
    /// free up as tickets are consumed or expire):
    /// nothing is known to be written; try again later. Never counts against
    /// the item.
    Infra(String),
    /// 401/403, and refusals that hold for every item (`rights.denied` comes
    /// as 404, `module.inactive`, `module.unknown_operation`): stop the drone,
    /// book nothing.
    Auth {
        status: u16,
        error_id: String,
        description: String,
    },
    /// A refusal of this very request (4xx with an `error_id`, or without one).
    Refused {
        status: u16,
        error_id: String,
        description: String,
        params: Value,
        hint: String,
    },
}

impl Error {
    /// The `error_id` of a refusal or auth error, empty otherwise.
    pub fn error_id(&self) -> &str {
        match self {
            Error::Infra(_) => "",
            Error::Auth { error_id, .. } | Error::Refused { error_id, .. } => error_id,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Infra(m) => write!(f, "infrastructure: {m}"),
            Error::Auth {
                status,
                error_id,
                description,
            } => write!(f, "HTTP {status} {error_id}: {description}"),
            Error::Refused {
                status,
                error_id,
                description,
                hint,
                ..
            } => {
                write!(f, "HTTP {status} {error_id}: {description}")?;
                if !hint.is_empty() {
                    write!(f, " ({hint})")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {}

/// Refusals that say nothing about the item but about the drone's account or
/// setup; the core sends `rights.denied` as 404. `mail.kernel_too_old`: the
/// core cannot let mail take the drone's upload (cores before 0.11.1).
pub const STOP_IDS: &[&str] = &[
    "rights.denied",
    "module.inactive",
    "module.unknown_operation",
    "auth.invalid_token",
    "auth.expired_token",
    "auth.revoked_token",
    "mail.kernel_too_old",
];

/// Classifies an HTTP error answer. Module errors come as 400 with an
/// `error_id`, flat or under `error`; the class follows the id first.
pub fn classify(status: u16, body: &str) -> Error {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let err = v.get("error").filter(|e| e.is_object()).unwrap_or(&v);
    let s = |k: &str| {
        err.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let error_id = s("error_id");
    let description = if error_id.is_empty() {
        body.chars().take(300).collect()
    } else {
        s("description")
    };
    let mut hint = s("hint");
    if hint.is_empty() {
        hint = err
            .pointer("/params/hint")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
    }
    if [
        "server.busy",
        "order.retry",
        "tenant.busy",
        "tenant.syncing",
        "upload.too_many",
        "upload.staging_full",
        "ticket.too_many",
    ]
    .contains(&error_id.as_str())
        || status >= 500
        || status == 408
        || status == 429
    {
        return Error::Infra(
            format!("HTTP {status} {error_id} {description}")
                .trim()
                .to_string(),
        );
    }
    if status == 401 || status == 403 || STOP_IDS.contains(&error_id.as_str()) {
        return Error::Auth {
            status,
            error_id,
            description,
        };
    }
    Error::Refused {
        status,
        error_id,
        description,
        params: err.get("params").cloned().unwrap_or(Value::Null),
        hint,
    }
}

/// Whether a refusal holds for every item of this account, so the drone
/// stops: the token (401, `auth.*`), the module (inactive, unknown
/// operation), mail's `kernel_too_old`. A refusal of rights (403,
/// `rights.denied`) may concern one object only and does not stop by itself.
pub fn stops_all(e: &Error) -> bool {
    match e {
        Error::Auth {
            status, error_id, ..
        } => {
            *status == 401
                || error_id.starts_with("auth.")
                || [
                    "module.inactive",
                    "module.unknown_operation",
                    "mail.kernel_too_old",
                    "upload.kernel_too_old",
                    "upload.bad_address",
                ]
                .contains(&error_id.as_str())
        }
        _ => false,
    }
}

/// The core refused the drone's own (bearer) token because it expired or was
/// revoked, as a rotation or the operator's bridge does: a new token may be
/// on its way in the token file. Upload-token refusals (`upload.*`) are not
/// this; the client renews those itself.
pub fn is_bearer_refused(e: &Error) -> bool {
    matches!(e, Error::Auth { status: 401, error_id, .. } if error_id == "auth.revoked_token" || error_id == "auth.expired_token")
}

/// The core refused the bearer token itself: 401 with `auth.invalid_token`,
/// `auth.revoked_token` or `auth.expired_token`. Only these make
/// [`Client::confirm_token`] go back to the previous token; other `auth.*`
/// refusals (`auth.account_inactive`, `auth.unused_token`) say nothing about
/// a token just swapped in.
///
/// A work thread that gets such a refusal compares [`Client::token_generation`]
/// read before its request with the value after it. When the generation moved
/// (a rollback or a swap by another thread), it repeats its request once;
/// otherwise it treats the refusal as before (it is in [`STOP_IDS`]).
pub fn is_token_refusal(e: &Error) -> bool {
    matches!(e, Error::Auth { status: 401, error_id, .. } if ["auth.invalid_token", "auth.revoked_token", "auth.expired_token"].contains(&error_id.as_str()))
}

/// Consecutive refusals of rights on single items after which a drone stops:
/// a token that may read the filter but none of its items would otherwise
/// fetch and refuse the same items until its deadline.
pub const MAX_DENIED_IN_A_ROW: u32 = 20;

/// Distinct items refused for rights since the last success. A drone stops
/// when it reaches [`MAX_DENIED_IN_A_ROW`]: one item refused again and again
/// does not count more than once. Shared by all threads of a drone.
#[derive(Default)]
pub struct Denials(std::sync::Mutex<std::collections::HashSet<String>>);

impl Denials {
    /// Records a refusal for `item`; true when the drone should stop.
    pub fn denied(&self, item: &str) -> bool {
        let mut s = self.0.lock().unwrap();
        s.insert(item.to_string());
        s.len() as u32 >= MAX_DENIED_IN_A_ROW
    }

    /// A success: the count starts again.
    pub fn ok(&self) {
        self.0.lock().unwrap().clear();
    }
}

/// A refusal of rights on one item (403, `rights.denied`): not `stops_all`.
pub fn is_denied(e: &Error) -> bool {
    matches!(e, Error::Auth { .. }) && !stops_all(e)
}

/// Infrastructure that lasts hours, not seconds: the account's limits free
/// up only as tickets are consumed or expire. A request does not repeat
/// itself for these; the caller decides when to come back.
pub fn is_lasting(e: &Error) -> bool {
    matches!(e, Error::Infra(m) if m.contains("upload.staging_full") || m.contains("ticket.too_many"))
}

/// The ticket of an operation is unknown, consumed, expired or from another
/// tenant (`ticket.invalid`): final for this call. Upload again, or ask for
/// a new ticket of an object's content.
pub fn is_ticket_invalid(e: &Error) -> bool {
    e.error_id() == "ticket.invalid"
}

/// The upload token was refused as malformed or too old: renew it once.
/// `upload.wrong_tenant` is not renewed: the address came from the core, so it
/// says the core or the way to it is set up wrong, and it stops the drone
/// like every 401.
fn is_token_refused(e: &Error) -> bool {
    ["upload.bad_token", "upload.token_expired"].contains(&e.error_id())
}

/// Idempotency key from business facts: 32 hex characters of SHA-256 over
/// the parts joined with NUL. Same facts, same key, also after a restart.
pub fn idempotency_key(parts: &[&str]) -> String {
    let h = Sha256::digest(parts.join("\0"));
    h.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of a file as hex, streamed.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The bearer token with its swap count and, until the new one had a good
/// answer, the previous one.
struct Bearer {
    cur: String,
    generation: u64,
    previous: Option<String>,
    /// The last token the core refused after a swap: not taken again until
    /// the file holds something else.
    refused: Option<String>,
}

impl Bearer {
    /// Takes `new` if it differs; the token before it is kept as `previous`
    /// unless one is already held (the oldest unconfirmed good one wins).
    fn swap(&mut self, new: String) -> Reload {
        if self.cur == new {
            return Reload::Unchanged;
        }
        if self.refused.as_deref() == Some(new.as_str()) {
            return Reload::Refused;
        }
        self.refused = None;
        let old = std::mem::replace(&mut self.cur, new);
        if self.previous.is_none() {
            self.previous = Some(old);
        } else if self.previous.as_deref() == Some(self.cur.as_str()) {
            // back to the previous token: nothing is pending any more
            self.previous = None;
        }
        self.generation += 1;
        Reload::Taken
    }
}

/// A token as read from a file: trimmed, not empty, no whitespace or control
/// characters inside (the error never names the token).
fn plausible_token(raw: &str) -> std::io::Result<String> {
    let t = raw.trim();
    if t.is_empty() || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "token: empty or with whitespace or control characters",
        ));
    }
    Ok(t.to_string())
}

/// Refuses a secrets or token file that group or others can access.
pub fn check_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} is readable by others (mode {:o}); run: chmod 600 {}",
                path.display(),
                mode & 0o777,
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Writes a file atomically (temp file, rename) with mode 600.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(tmp, path)
}

/// One worker per state file: an exclusive `flock(2)` on `<state>.lock`.
/// The kernel drops it when the process ends in any way (also SIGKILL, also
/// as PID 1 in a container), so there is no stale lock to take over.
pub struct StateLock {
    _file: std::fs::File,
}

impl StateLock {
    pub fn take(state: &Path) -> Result<StateLock, String> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        let p = state.with_extension("lock");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&p)
            .map_err(|e| format!("lock {}: {e}", p.display()))?;
        // SAFETY: flock on a file descriptor we own.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(format!(
                "another importer works on {} (lock {})",
                state.display(),
                p.display()
            ));
        }
        Ok(StateLock { _file: f })
    }
}

/// Answer of a successful call.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
    /// `Idempotent-Replay: true`: the core answered from its store.
    pub replay: bool,
}

/// A finished upload (or a new ticket for an object's content): the pickup
/// ticket that one operation consumes with `{"ticket": …}`, valid 24 hours
/// by default and only in its tenant. Once consumed it is gone: an operation
/// repeated after its success needs a new ticket ([`Client::content_ticket`]
/// of the object it made, or a new upload).
#[derive(Debug, Clone, PartialEq)]
pub struct Uploaded {
    pub ticket: String,
    pub sha256: String,
    pub size: u64,
}

/// An upload token: where uploads go (the path below the core's base) and the
/// token sent with them as `Authorization: Upload …`.
#[derive(Clone)]
struct UploadToken {
    path: String,
    token: String,
    got: Instant,
    life: Duration,
}

/// A password in a secrets file: plain, or bound to the hosts it may be sent
/// to. Server and credential reference of a mailbox come from the core, so a
/// bound entry keeps someone who may edit a mailbox from steering another
/// mailbox's password to a host of their choice.
#[derive(Clone, serde::Deserialize)]
#[serde(untagged)]
pub enum Secret {
    Plain(String),
    Bound {
        password: String,
        hosts: Vec<String>,
    },
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The password never shows up in logs.
        match self {
            Secret::Plain(_) => f.write_str("Secret(plain)"),
            Secret::Bound { hosts, .. } => f
                .debug_struct("Secret")
                .field("hosts", hosts)
                .finish_non_exhaustive(),
        }
    }
}

/// Reads a secrets file (`{reference: password | {password, hosts}}`, mode
/// 600 or stricter).
pub fn load_secrets(path: &Path) -> Result<std::collections::BTreeMap<String, Secret>, String> {
    check_private(path).map_err(|e| e.to_string())?;
    let m: std::collections::BTreeMap<String, Secret> =
        serde_json::from_slice(&std::fs::read(path).map_err(|_| "secrets unreadable".to_string())?)
            .map_err(|_| "secrets malformed".to_string())?;
    Ok(m)
}

/// The password for `reference`, to be sent to `host`; never part of an
/// error. Missing and not bound give the same text, so whoever may edit a
/// mailbox cannot probe which references the file holds. A binding is by
/// host, not by port.
///
/// `host_from_core`: the host was named by the core, so whoever may edit the
/// mailbox could point it at a host of their own; an unbound password then
/// draws a warning (once per reference and host in a process), or is
/// refused with `I3CM_BOUND_SECRETS_ONLY` set (any value but empty or `0`).
pub fn password_for(
    secrets: &std::collections::BTreeMap<String, Secret>,
    reference: &str,
    host: &str,
    host_from_core: bool,
) -> Result<String, String> {
    match secrets.get(reference) {
        None => Err(format!(
            "credential {reference:?} not usable for host {host:?}"
        )),
        Some(Secret::Plain(_))
            if host_from_core
                && std::env::var_os("I3CM_BOUND_SECRETS_ONLY")
                    .is_some_and(|v| !v.is_empty() && v != "0") =>
        {
            Err(format!(
                "credential {reference:?} not usable for host {host:?}"
            ))
        }
        Some(Secret::Plain(p)) => {
            static WARNED: std::sync::Mutex<Option<std::collections::HashSet<(String, String)>>> =
                std::sync::Mutex::new(None);
            let first = host_from_core
                && WARNED
                    .lock()
                    .map(|mut w| {
                        w.get_or_insert_with(Default::default)
                            .insert((reference.to_string(), host.to_string()))
                    })
                    .unwrap_or(true);
            if first {
                eprintln!(
                    "warning: credential {reference:?} is not bound to a host and goes to {host:?}, which the core names; bind it ({{\"password\", \"hosts\"}})"
                );
            }
            Ok(p.clone())
        }
        Some(Secret::Bound { password, hosts })
            if hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) =>
        {
            Ok(password.clone())
        }
        Some(Secret::Bound { .. }) => Err(format!(
            "credential {reference:?} not usable for host {host:?}"
        )),
    }
}

/// One object handed out with its own lock.
#[derive(Debug, Clone, PartialEq)]
pub struct Granted {
    pub object: String,
    pub lock: String,
    pub expires_at: String,
}

/// A worker package as the core hands it out.
#[derive(Debug, Clone)]
pub struct WorkerPackage {
    pub bytes: Vec<u8>,
    pub signature: Option<String>,
    pub version: Option<String>,
}

/// One filter event: `{"seq", "kind", "id", "filter"}` (`id` is the object).
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub seq: String,
    pub object: String,
    /// `enter` or `leave`.
    pub kind: String,
}

/// An answer of the long poll: the events and the cursor to continue from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Events {
    pub events: Vec<Event>,
    pub next: Option<String>,
}

#[derive(Clone)]
pub struct Client {
    base: String,
    /// Shared by all clones, so a swap reaches every thread at once.
    token: Arc<RwLock<Bearer>>,
    agent: ureq::Agent,
    /// Pause before retry n is `backoff * 2^n`; tests set it to zero.
    pub backoff: Duration,
    pub part_size: u64,
    pub single_limit: u64,
    upload_token: Arc<Mutex<Option<UploadToken>>>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The token never shows up in logs.
        f.debug_struct("Client")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(base: &str, token: &str) -> Self {
        Client {
            base: base.trim_end_matches('/').to_string(),
            token: Arc::new(RwLock::new(Bearer {
                cur: token.trim().to_string(),
                generation: 0,
                previous: None,
                refused: None,
            })),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(600))
                .redirects(0)
                .build(),
            backoff: Duration::from_secs(2),
            part_size: PART_SIZE,
            single_limit: SINGLE_LIMIT,
            upload_token: Arc::new(Mutex::new(None)),
        }
    }

    /// Reads the token from a file that only its owner can read (mode 600 or
    /// stricter); never from argv.
    pub fn from_token_file(base: &str, path: &Path) -> std::io::Result<Self> {
        check_private(path)?;
        Ok(Client::new(base, &std::fs::read_to_string(path)?))
    }

    /// How often the bearer token was swapped, a rollback in
    /// [`Client::confirm_token`] included (going back to the previous token
    /// counts as a swap too). A thread reads it before a call; when the call
    /// is refused with [`is_token_refusal`] and the generation has moved on
    /// meanwhile, another thread already took another token and the call is
    /// repeated once.
    pub fn token_generation(&self) -> u64 {
        self.token
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .generation
    }

    /// Whether a swapped-in token still waits for its first good answer
    /// (the previous token is held until then).
    pub fn token_pending(&self) -> bool {
        self.token
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .previous
            .is_some()
    }

    /// Acknowledges a swapped-in token with one request
    /// (`GET /v1/drones/me`). Until then the previous token is held, so a
    /// token file with a wrong or half-written token does not cut the drone
    /// off. Going back only helps while the previous token still works:
    /// `POST /v1/drones/{id}/rotate-token` revokes the drone's other tokens
    /// at once, and after such a rotation the previous token is usually
    /// refused as well.
    ///
    /// * [`TokenCheck::Confirmed`]: the core answered (2xx, or 404
    ///   `drone.not_a_drone` for an account that is no drone); the previous
    ///   token is dropped. Also without a pending token, then without a
    ///   request.
    /// * [`TokenCheck::RolledBack`]: the core refused the new token
    ///   ([`is_token_refusal`]); the client is back on the previous one (one
    ///   more swap, so the generation goes up), and the refused token is not
    ///   taken again ([`Reload::Refused`]) until another one comes.
    /// * [`TokenCheck::Superseded`]: the token changed during the call; this
    ///   answer changed nothing. Check [`Client::token_pending`].
    /// * `Err`: any other answer (infrastructure errors, a 401 with another
    ///   or no `auth.*` id such as `auth.account_inactive`, 403, other
    ///   refusals, which may come from a relay that never reached the core)
    ///   keeps both tokens; so does a token refusal when another call
    ///   confirmed the token meanwhile and there is nothing to go back to.
    ///   The caller keeps working and tries again at its next tick; the
    ///   client does not stop the drone for this, the caller's own time limit
    ///   decides.
    ///
    /// Calling it after every swap is mandatory: only this call confirms or
    /// rolls back, requests of the work threads change nothing. The caller
    /// repeats it on every tick while [`Client::token_pending`]. The request
    /// goes through the client's retries, so the call blocks for as long as
    /// they take (up to [`RETRIES`] attempts with their pauses).
    ///
    /// The refused token is remembered in memory only. Should the core later
    /// refuse the token the client went back to as well, while the file still
    /// holds the refused one, the drone stops on that refusal as before and
    /// a restart reads the file anew.
    pub fn confirm_token(&self) -> Result<TokenCheck, Error> {
        let Some(generation) = ({
            let b = self.token.read().unwrap_or_else(|p| p.into_inner());
            b.previous.as_ref().map(|_| b.generation)
        }) else {
            return Ok(TokenCheck::Confirmed);
        };
        let res = self.get("/v1/drones/me");
        let mut b = self.token.write().unwrap_or_else(|p| p.into_inner());
        if b.generation != generation {
            // swapped again meanwhile: that newer token is confirmed on its own
            return Ok(TokenCheck::Superseded);
        }
        match res {
            Ok(_) => {
                b.previous = None;
                Ok(TokenCheck::Confirmed)
            }
            Err(Error::Refused {
                status: 404,
                ref error_id,
                ..
            }) if error_id == "drone.not_a_drone" => {
                b.previous = None;
                Ok(TokenCheck::Confirmed)
            }
            Err(ref e) if is_token_refusal(e) && b.previous.is_some() => {
                let prev = b.previous.take().unwrap_or_default();
                let bad = std::mem::replace(&mut b.cur, prev);
                b.refused = Some(bad);
                b.generation += 1;
                Ok(TokenCheck::RolledBack)
            }
            // a token refusal when another call confirmed this token meanwhile (nothing to
            // go back to) is handed on like any other refusal; the token stays
            Err(e) => Err(e),
        }
    }

    /// Replaces the bearer token for this client and all its clones and
    /// says what it did ([`Reload`]). Refuses an empty token or one with
    /// whitespace or control characters. The current token
    /// ([`Reload::Unchanged`]) and the last refused one ([`Reload::Refused`],
    /// see [`Client::confirm_token`]) change nothing. A taken token must be
    /// confirmed with [`Client::confirm_token`].
    pub fn set_token(&self, token: &str) -> std::io::Result<Reload> {
        let t = plausible_token(token)?;
        Ok(self
            .token
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .swap(t))
    }

    /// Reads the token file again (same checks as [`Client::from_token_file`])
    /// and takes its token as [`Client::set_token`] does: [`Reload::Taken`]
    /// when it differs from the current one, [`Reload::Unchanged`] when it is
    /// the current one or the file is empty (a replacement in progress), and
    /// [`Reload::Refused`] when the core refused this token before. A
    /// missing, unreadable, too open or implausible file gives an `Err` and
    /// changes nothing; to the caller that means "no new token there yet": it
    /// keeps working with the current token and reads again later. The file
    /// need not be replaced atomically: a half-written but plausible token is
    /// taken, the core refuses it at [`Client::confirm_token`], the client
    /// goes back to the previous token, and the complete token, being other
    /// content, is taken at a later read. The token is never returned or
    /// printed.
    pub fn reload_token_file(&self, path: &Path) -> std::io::Result<Reload> {
        check_private(path)?;
        let raw = std::fs::read_to_string(path)?;
        if raw.trim().is_empty() {
            return Ok(Reload::Unchanged);
        }
        let new = plausible_token(&raw)?;
        Ok(self
            .token
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .swap(new))
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn req(&self, method: &str, path: &str) -> ureq::Request {
        self.agent.request(method, &self.url(path)).set(
            "Authorization",
            &format!(
                "Bearer {}",
                self.token.read().unwrap_or_else(|p| p.into_inner()).cur
            ),
        )
    }

    /// Pause before retry `attempt`: `backoff * 2^attempt`, or the server's
    /// `Retry-After` when that is longer (at most [`MAX_RETRY_AFTER`]).
    fn pause(&self, attempt: u32, retry_after: Option<Duration>) {
        let own = self.backoff * (1 << attempt);
        std::thread::sleep(
            retry_after
                .map(|r| r.min(MAX_RETRY_AFTER))
                .filter(|r| *r > own)
                .unwrap_or(own),
        );
    }

    /// Runs `send` up to [`RETRIES`] times while the trouble is infrastructure
    /// or `idempotency.in_progress`; anything else is final.
    fn with_retries(
        &self,
        send: impl FnMut() -> Result<ureq::Response, ureq::Error>,
    ) -> Result<Reply, Error> {
        self.retrying(true, send)
    }

    /// As [`Self::with_retries`], but for a request whose repetition is not
    /// harmless (an upload that gives a new ticket each time): after a break
    /// once the request may have reached the core, it is not sent again.
    /// An answer of the core (a status) still allows a retry: nothing was
    /// written then.
    fn retrying(
        &self,
        repeatable: bool,
        mut send: impl FnMut() -> Result<ureq::Response, ureq::Error>,
    ) -> Result<Reply, Error> {
        let mut last = Error::Infra("no attempt".into());
        let mut hint = None;
        for attempt in 0..RETRIES {
            if attempt > 0 {
                self.pause(attempt, hint.take());
            }
            match send() {
                Ok(resp) if (300..400).contains(&resp.status()) => {
                    // redirects are not followed (the token stays put); a
                    // proxy's 3xx is no success
                    return Err(Error::Infra(format!(
                        "HTTP {} redirect not followed",
                        resp.status()
                    )));
                }
                Ok(resp) => {
                    let status = resp.status();
                    let replay = resp
                        .header("Idempotent-Replay")
                        .map(|v| v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false);
                    let text = resp
                        .into_string()
                        .map_err(|e| Error::Infra(format!("read answer: {e}")))?;
                    let body = if text.trim().is_empty() {
                        Value::Null
                    } else {
                        serde_json::from_str(&text).unwrap_or(Value::String(text))
                    };
                    return Ok(Reply {
                        status,
                        body,
                        replay,
                    });
                }
                Err(ureq::Error::Status(code, resp)) => {
                    hint = retry_after(&resp);
                    let e = classify(code, &resp.into_string().unwrap_or_default());
                    // A request that must not run twice is repeated only when
                    // the core itself said it did not take it; a bare 5xx or a
                    // proxy's 502/504 may come after the core wrote.
                    let core_said_no = [
                        "server.busy",
                        "upload.too_many",
                        "tenant.busy",
                        "tenant.syncing",
                        "order.retry",
                    ]
                    .iter()
                    .any(|id| matches!(&e, Error::Infra(m) if m.contains(id)));
                    match &e {
                        _ if is_lasting(&e) => return Err(e),
                        Error::Infra(_) if !repeatable && !core_said_no => return Err(e),
                        Error::Infra(_) => last = e,
                        Error::Refused { error_id, .. }
                            if error_id == "idempotency.in_progress" =>
                        {
                            last = e
                        }
                        _ => return Err(e),
                    }
                }
                Err(e) => {
                    let unsent = matches!(&e, ureq::Error::Transport(t) if matches!(t.kind(), ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed));
                    last = Error::Infra(e.to_string().chars().take(300).collect());
                    if !repeatable && !unsent {
                        return Err(last);
                    }
                }
            }
        }
        Err(last)
    }

    /// GET returning JSON.
    pub fn get(&self, path: &str) -> Result<Reply, Error> {
        self.with_retries(|| self.req("GET", path).call())
    }

    /// POST with a JSON body and an optional idempotency key.
    pub fn post(&self, path: &str, body: &Value, key: Option<&str>) -> Result<Reply, Error> {
        self.with_retries(|| {
            let mut r = self.req("POST", path);
            if let Some(k) = key {
                r = r.set("Idempotency-Key", k);
            }
            r.send_json(body.clone())
        })
    }

    pub fn delete(&self, path: &str) -> Result<Reply, Error> {
        self.with_retries(|| self.req("DELETE", path).call())
    }

    /// `POST /v1/modules/{module}/ops/{op}` with a key; `lock` goes as
    /// `I3cm-Lock` header (open question K-D1 to the core).
    pub fn module_op(
        &self,
        module: &str,
        op: &str,
        body: &Value,
        key: &str,
        lock: Option<(&str, bool)>,
    ) -> Result<Reply, Error> {
        let path = format!("/v1/modules/{module}/ops/{op}");
        self.with_retries(|| {
            let mut r = self.req("POST", &path).set("Idempotency-Key", key);
            if let Some((l, release)) = lock {
                r = r.set("I3cm-Lock", l);
                if release {
                    r = r.set("I3cm-Lock-Release", "true");
                }
            }
            r.send_json(body.clone())
        })
    }

    /// A valid upload token: the cached one unless it is old or `fresh` is
    /// asked for. The address the core names is used for its path only; the
    /// request goes to this client's base (a drone may reach the core through
    /// a relay under another name, and the token is not sent elsewhere).
    /// `refused` is a token the upload endpoint refused: renewed only if it
    /// is still the cached one, so threads that hit the same old token get
    /// one new token between them.
    fn upload_token(&self, refused: Option<&str>) -> Result<UploadToken, Error> {
        let mut cache = self.upload_token.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(t) = cache
            .as_ref()
            .filter(|t| refused.is_none_or(|r| r != t.token) && t.got.elapsed() < t.life)
        {
            return Ok(t.clone());
        }
        let stop = |id: &str, d: String| Error::Auth {
            status: 0,
            error_id: id.into(),
            description: d,
        };
        let r = match self.post("/v1/upload-tokens", &json!({}), None) {
            // a core before 0.12 has no upload tokens: no item can go up
            Err(Error::Refused { status: 404, .. }) => {
                return Err(stop(
                    "upload.kernel_too_old",
                    "the core has no upload tokens (before 0.12)".into(),
                ));
            }
            r => r?,
        };
        let s = |k: &str| {
            r.body
                .get(k)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };
        if s("url").is_empty() {
            return Err(Error::Infra("upload token: no address in answer".into()));
        }
        let path = upload_path(&s("url")).ok_or_else(|| {
            stop(
                "upload.bad_address",
                format!("upload address {:?} is not /upload/<tenant>", s("url")),
            )
        })?;
        let token = s("token");
        if token.is_empty() {
            return Err(Error::Infra("upload token: no token in answer".into()));
        }
        // renewed after half its remaining life when the core names it,
        // at the latest after TOKEN_RENEW
        let life = unix_of(&s("expires"))
            .and_then(|e| {
                e.checked_sub(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?
                        .as_secs(),
                )
            })
            .map(|left| Duration::from_secs(left / 2).clamp(Duration::from_secs(30), TOKEN_RENEW))
            .unwrap_or(TOKEN_RENEW);
        let t = UploadToken {
            path,
            token,
            got: Instant::now(),
            life,
        };
        *cache = Some(t.clone());
        Ok(t)
    }

    fn up_req(&self, method: &str, t: &UploadToken, rest: &str) -> ureq::Request {
        self.agent
            .request(method, &format!("{}{}{rest}", self.base, t.path))
            .set("Authorization", &format!("Upload {}", t.token))
    }

    /// Runs `call` with the upload token; a refused token is renewed once.
    fn with_upload_token<T>(
        &self,
        mut call: impl FnMut(&UploadToken) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let t = self.upload_token(None)?;
        match call(&t) {
            Err(e) if is_token_refused(&e) => call(&self.upload_token(Some(&t.token))?),
            r => r,
        }
    }

    /// Uploads a file and returns its pickup ticket. All threads of a client
    /// share one upload token, and the core allows a few concurrent uploads
    /// per token (`upload.too_many`, retried). A single upload and the
    /// completion of a session are not repeated after a break once sent (a
    /// second one would give a second ticket); the caller retries later. `resume` is the session
    /// of an earlier, interrupted upload of the same file: only the parts the
    /// core lacks are sent. `on_open` hears the session id of a new session,
    /// so the caller can keep it for a resume. `filename` goes in
    /// `X-Filename` (UTF-8, percent-encoded), `media_type` in the address (both optional; the
    /// operation that consumes the ticket may name them as well).
    pub fn upload(
        &self,
        path: &Path,
        sha256: &str,
        media_type: Option<&str>,
        filename: Option<&str>,
        resume: Option<&str>,
        on_open: &mut dyn FnMut(&str),
    ) -> Result<Uploaded, Error> {
        let size = std::fs::metadata(path)
            .map_err(|e| Error::Infra(format!("{}: {e}", path.display())))?
            .len();
        let meta = |mut r: ureq::Request| {
            if let Some(f) = filename.filter(|f| !f.is_empty()) {
                // UTF-8, percent-encoded: a header carries ASCII only.
                r = r.set("X-Filename", &query_escape(f));
            }
            r
        };
        if size <= self.single_limit && resume.is_none() {
            let bytes = std::fs::read(path)
                .map_err(|e| Error::Infra(format!("{}: {e}", path.display())))?;
            let q = match media_type {
                Some(m) => format!("?single=1&mediaType={}", query_escape(m)),
                None => "?single=1".into(),
            };
            let r = self.with_upload_token(|t| {
                self.retrying(false, || {
                    meta(self.up_req("POST", t, &q)).send_bytes(&bytes)
                })
            })?;
            return uploaded_of(&r.body, sha256, size);
        }
        let part = self.part_size.max(1);
        let parts = size.div_ceil(part).max(1);
        // Open, or look up what an earlier attempt already sent.
        let resume = resume.filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        let (session, have, resumed) = match resume {
            Some(s) => match self.with_upload_token(|t| {
                self.with_retries(|| self.up_req("GET", t, &format!("/sessions/{s}")).call())
            }) {
                Ok(r) if r.body.get("ticket").is_some() => {
                    return uploaded_of(&r.body, sha256, size);
                }
                // a session the core lists as over is not written into
                Ok(r)
                    if matches!(
                        r.body.get("state").and_then(|x| x.as_str()),
                        Some("expired" | "complete" | "consumed")
                    ) =>
                {
                    let (s, h) = self.open_session(media_type, &meta, on_open)?;
                    (s, h, false)
                }
                // only parts of the size this attempt sends count (another part size, or a
                // shorter last part, is sent again)
                Ok(r) => (
                    s.to_string(),
                    parts_matching(&r.body, part, parts, size),
                    true,
                ),
                Err(Error::Refused { .. }) => {
                    let (s, h) = self.open_session(media_type, &meta, on_open)?;
                    (s, h, false)
                }
                Err(e) => return Err(e),
            },
            None => {
                let (s, h) = self.open_session(media_type, &meta, on_open)?;
                (s, h, false)
            }
        };
        let mut complete = json!({"parts": parts, "sha256": sha256});
        if let Some(m) = media_type {
            complete["mediaType"] = json!(m);
        }
        match self.send_session(path, &session, &have, part, parts, &complete, &meta) {
            // a resumed session that has gone (expired, or completed with
            // its answer lost): once more, anew
            // or that holds other bytes than this file (the file changed between attempts):
            // completing it again would fail the same way
            Err(e @ Error::Refused { .. })
                if resumed && (session_gone(&e) || e.error_id() == "upload.checksum_mismatch") =>
            {
                let (session, _) = self.open_session(media_type, &meta, on_open)?;
                let r = self.send_session(path, &session, &[], part, parts, &complete, &meta)?;
                uploaded_of(&r.body, sha256, size)
            }
            r => uploaded_of(&r?.body, sha256, size),
        }
    }

    /// Sends the parts a session lacks and completes it.
    #[allow(clippy::too_many_arguments)]
    fn send_session(
        &self,
        path: &Path,
        session: &str,
        have: &[u64],
        part: u64,
        parts: u64,
        complete: &Value,
        meta: &dyn Fn(ureq::Request) -> ureq::Request,
    ) -> Result<Reply, Error> {
        let mut f = std::fs::File::open(path).map_err(|e| Error::Infra(e.to_string()))?;
        let mut buf = Vec::with_capacity(part as usize);
        for n in 1..=parts {
            if have.contains(&n) {
                continue;
            }
            buf.clear();
            f.seek(SeekFrom::Start((n - 1) * part))
                .map_err(|e| Error::Infra(e.to_string()))?;
            (&mut f)
                .take(part)
                .read_to_end(&mut buf)
                .map_err(|e| Error::Infra(e.to_string()))?;
            let p = format!("/sessions/{session}/parts/{n}");
            self.with_upload_token(|t| {
                self.with_retries(|| self.up_req("PUT", t, &p).send_bytes(&buf))
            })?;
        }
        let p = format!("/sessions/{session}/complete");
        // the file name goes with completion as well as with the opening
        self.with_upload_token(|t| {
            self.retrying(false, || {
                meta(self.up_req("POST", t, &p)).send_json(complete.clone())
            })
        })
    }

    fn open_session(
        &self,
        media_type: Option<&str>,
        meta: &dyn Fn(ureq::Request) -> ureq::Request,
        on_open: &mut dyn FnMut(&str),
    ) -> Result<(String, Vec<u64>), Error> {
        let body = match media_type {
            Some(m) => json!({"mediaType": m}),
            None => json!({}),
        };
        let r = self.with_upload_token(|t| {
            self.with_retries(|| meta(self.up_req("POST", t, "/sessions")).send_json(body.clone()))
        })?;
        let id = ["session", "id"]
            .iter()
            .find_map(|k| r.body.get(*k).and_then(|x| x.as_str()))
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .ok_or_else(|| Error::Infra("upload: no session in answer".into()))?
            .to_string();
        on_open(&id);
        Ok((id, Vec::new()))
    }

    /// A new pickup ticket for the content of a readable object
    /// (`POST /v1/objects/{id}/content/ticket`), to attach the same content
    /// elsewhere without moving the bytes.
    pub fn content_ticket(&self, object: &str) -> Result<Uploaded, Error> {
        let path = format!("/v1/objects/{object}/content/ticket");
        let r = self.retrying(false, || self.req("POST", &path).send_json(json!({})))?;
        uploaded_of(&r.body, "", 0)
    }

    /// Streams the content of an object into `out`; returns the bytes written.
    pub fn download(&self, object: &str, out: &mut dyn Write) -> Result<u64, Error> {
        self.download_path(&format!("/v1/objects/{object}/content"), out)
    }

    /// A text of an object (`GET /v1/objects/{id}/texts/{type}`) as it is stored.
    pub fn download_text(
        &self,
        object: &str,
        text_type: &str,
        out: &mut dyn Write,
    ) -> Result<u64, Error> {
        self.download_path(&format!("/v1/objects/{object}/texts/{text_type}"), out)
    }

    fn download_path(&self, path: &str, out: &mut dyn Write) -> Result<u64, Error> {
        let object = path;
        let mut hint = None;
        for attempt in 0..RETRIES {
            if attempt > 0 {
                self.pause(attempt, hint.take());
            }
            match self.req("GET", path).call() {
                Ok(resp) if (300..400).contains(&resp.status()) => {
                    return Err(Error::Infra(format!(
                        "HTTP {} redirect not followed",
                        resp.status()
                    )));
                }
                Ok(resp) => {
                    return std::io::copy(&mut resp.into_reader(), out)
                        .map_err(|e| Error::Infra(format!("download: {e}")));
                }
                Err(ureq::Error::Status(code, resp)) => {
                    hint = retry_after(&resp);
                    let e = classify(code, &resp.into_string().unwrap_or_default());
                    if !matches!(e, Error::Infra(_)) || is_lasting(&e) {
                        return Err(e);
                    }
                }
                Err(_) => {}
            }
        }
        Err(Error::Infra(format!("download {object}: no answer")))
    }

    /// The drone's own entry (`GET /v1/drones/me`): configuration
    /// (`config.filters`, `config.worker`, …), state, errors, queue.
    pub fn drone_me(&self) -> Result<Value, Error> {
        self.get("/v1/drones/me").map(|r| r.body)
    }

    /// A worker package (`GET /v1/workers/{name}/package`): the bytes, the
    /// signature (`I3cm-Signature`, hex) and the version, as the core has them.
    /// The caller verifies the signature.
    pub fn worker_package(&self, name: &str) -> Result<WorkerPackage, Error> {
        let path = format!("/v1/workers/{name}/package");
        let mut hint = None;
        for attempt in 0..RETRIES {
            if attempt > 0 {
                self.pause(attempt, hint.take());
            }
            match self.req("GET", &path).call() {
                Ok(resp) if (300..400).contains(&resp.status()) => {
                    return Err(Error::Infra(format!(
                        "HTTP {} redirect not followed",
                        resp.status()
                    )));
                }
                Ok(resp) => {
                    let signature = resp
                        .header("I3cm-Signature")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let version = resp.header("I3cm-Worker-Version").map(String::from);
                    let mut bytes = Vec::new();
                    resp.into_reader()
                        .take(64 << 20)
                        .read_to_end(&mut bytes)
                        .map_err(|e| Error::Infra(format!("worker package: {e}")))?;
                    return Ok(WorkerPackage {
                        bytes,
                        signature,
                        version,
                    });
                }
                Err(ureq::Error::Status(code, resp)) => {
                    hint = retry_after(&resp);
                    let e = classify(code, &resp.into_string().unwrap_or_default());
                    if !matches!(e, Error::Infra(_)) || is_lasting(&e) {
                        return Err(e);
                    }
                }
                Err(_) => {}
            }
        }
        Err(Error::Infra(format!("worker package {name}: no answer")))
    }

    /// `POST /v1/locks {"filter", "limit": 1, "mode": "write", "ttl"}`, up to
    /// `limit` times: one lock per object, so that releasing one object when
    /// its result is written (`I3cm-Lock-Release`) leaves the others held.
    /// Stops early when the filter has nothing more to give.
    pub fn lock_by_filter(
        &self,
        filter: &str,
        limit: u32,
        ttl_s: u32,
    ) -> Result<Vec<Granted>, Error> {
        let mut out = Vec::new();
        for _ in 0..limit.max(1) {
            let r = match self.post(
                "/v1/locks",
                &json!({"filter": filter, "limit": 1, "mode": "write", "ttl": ttl_s}),
                None,
            ) {
                Ok(r) => r,
                Err(e) if out.is_empty() => return Err(e),
                Err(_) => break,
            };
            let got = granted_of(&r.body);
            // Nothing free (or, defensively, an object granted twice): done.
            if got.is_empty()
                || got
                    .iter()
                    .any(|g| out.iter().any(|o: &Granted| o.object == g.object))
            {
                break;
            }
            out.extend(got);
        }
        Ok(out)
    }

    /// `POST /v1/locks {"objects": [id], "mode": "write", "ttl"}`: one named
    /// object (all or nothing; `lock.held` if someone else holds it).
    pub fn lock_object(&self, object: &str, ttl_s: u32) -> Result<Vec<Granted>, Error> {
        let r = self.post(
            "/v1/locks",
            &json!({"objects": [object], "mode": "write", "ttl": ttl_s}),
            None,
        )?;
        Ok(granted_of(&r.body))
    }

    pub fn refresh_lock(&self, lock: &str, ttl_s: u32) -> Result<(), Error> {
        self.post(
            &format!("/v1/locks/{lock}/refresh"),
            &json!({"ttl": ttl_s}),
            None,
        )
        .map(|_| ())
    }

    /// Frees a lock without writing (`DELETE /v1/locks/{id}`), e.g. when the
    /// work failed on infrastructure.
    pub fn release_lock(&self, lock: &str) -> Result<(), Error> {
        self.delete(&format!("/v1/locks/{lock}")).map(|_| ())
    }

    /// Long poll for events of a named filter:
    /// `GET /v1/filters/{ns:name}/events?after=<seq>&wait=<s>` (wait at most 60).
    /// Without `after` the answer starts at the current end (no events, only
    /// `next`). An old cursor is refused with `events.gone`: start again
    /// without `after` and read the filter.
    pub fn wait_events(
        &self,
        filter: &str,
        after: Option<&str>,
        wait_s: u32,
    ) -> Result<Events, Error> {
        let name = filter.trim_start_matches('@');
        let wait_s = wait_s.min(60);
        let mut path = format!("/v1/filters/{name}/events?wait={wait_s}");
        if let Some(a) = after {
            path.push_str(&format!("&after={a}"));
        }
        let r = self
            .req("GET", &path)
            .timeout(Duration::from_secs(wait_s as u64 + 30));
        match r.call() {
            Ok(resp) if (300..400).contains(&resp.status()) => Err(Error::Infra(format!(
                "HTTP {} redirect not followed",
                resp.status()
            ))),
            Ok(resp) => Ok(events_of(&resp.into_json().unwrap_or(Value::Null))),
            Err(ureq::Error::Status(code, resp)) => {
                Err(classify(code, &resp.into_string().unwrap_or_default()))
            }
            Err(e) => Err(Error::Infra(e.to_string())),
        }
    }
}

fn uploaded_of(body: &Value, sha256: &str, size: u64) -> Result<Uploaded, Error> {
    let ticket = body
        .get("ticket")
        .and_then(|x| x.as_str())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| Error::Infra("upload: no ticket in answer".into()))?;
    let got = body
        .get("sha256")
        .and_then(|x| x.as_str())
        .unwrap_or(sha256);
    let got_size = body.get("size").and_then(|x| x.as_u64()).unwrap_or(size);
    if (!sha256.is_empty() && got != sha256) || (size > 0 && got_size != size) {
        return Err(Error::Refused {
            status: 200,
            error_id: "upload.checksum_mismatch".into(),
            description: format!(
                "core has {got} ({got_size} bytes), file has {sha256} ({size} bytes)"
            ),
            params: Value::Null,
            hint: String::new(),
        });
    }
    Ok(Uploaded {
        ticket: ticket.to_string(),
        sha256: got.to_string(),
        size: got_size,
    })
}

/// A refusal that says the session is over (unknown, expired, finished):
/// ids as the core uses them for uploads, or 404/410.
fn session_gone(e: &Error) -> bool {
    matches!(
        e,
        Error::Refused {
            status: 404 | 410,
            ..
        }
    ) || [
        "upload.session_not_found",
        "upload.not_found",
        "upload.expired",
        "upload.consumed",
    ]
    .contains(&e.error_id())
}

/// Part numbers of a session whose size fits parts of `part` bytes of a file of `size` bytes in
/// `parts` parts (a part listed without its size counts).
fn parts_matching(body: &Value, part: u64, parts: u64, size: u64) -> Vec<u64> {
    let want = |n: u64| {
        if n < parts {
            part
        } else {
            size - part * (parts - 1)
        }
    };
    body.get("parts")
        .and_then(|p| p.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let n = p
                        .as_u64()
                        .or_else(|| p.get("part").and_then(|n| n.as_u64()))?;
                    match p.get("size").and_then(|z| z.as_u64()) {
                        Some(z) if n == 0 || n > parts || z != want(n) => None,
                        _ => Some(n),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The path of the upload address the core names: `/upload/<tenant>`, from a
/// full URL or a path; anything else is refused.
fn upload_path(url: &str) -> Option<String> {
    let path = match url.split_once("://") {
        Some((scheme, rest)) if scheme == "http" || scheme == "https" => &rest[rest.find('/')?..],
        Some(_) => return None,
        None => url,
    };
    let tenant = path.strip_prefix("/upload/")?.trim_end_matches('/');
    (!tenant.is_empty()
        && tenant
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then(|| format!("/upload/{tenant}"))
}

/// Seconds since 1970 of an RFC 3339 time in UTC (`2026-12-05T18:00:00Z`,
/// fractions ignored); `None` for anything else.
fn unix_of(t: &str) -> Option<u64> {
    let b = t.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || !(t.ends_with('Z') || t.ends_with("+00:00"))
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days * 86400 + hh * 3600 + mm * 60 + ss).ok()
}

/// Percent-encoding for a query value.
fn query_escape(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Reads a lock grant: `{"lock", "mode", "objects": ["<id>", ...], "expires"}`
/// (an empty `lock` means nothing was free). Object entries may also be
/// `{"id"|"object", "lock"?}`, and a bare list of such entries is accepted.
fn granted_of(body: &Value) -> Vec<Granted> {
    let s = |v: &Value, ks: &[&str]| {
        ks.iter()
            .find_map(|k| v.get(*k).and_then(|x| x.as_str()))
            .filter(|x| !x.is_empty())
            .map(String::from)
    };
    let lock = s(body, &["lock", "lockId"]);
    let expires = s(body, &["expires", "expiresAt"]).unwrap_or_default();
    let list = body
        .as_array()
        .or_else(|| {
            ["objects", "items", "locks"]
                .iter()
                .find_map(|k| body.get(*k).and_then(|v| v.as_array()))
        })
        .cloned()
        .unwrap_or_default();
    list.iter()
        .filter_map(|g| {
            let (object, own_lock, own_exp) = match g.as_str() {
                Some(id) => (id.to_string(), None, None),
                None => (
                    s(g, &["object", "objectId", "id"])?,
                    s(g, &["lock", "lockId"]),
                    s(g, &["expires", "expiresAt"]),
                ),
            };
            Some(Granted {
                object,
                lock: own_lock.or_else(|| lock.clone())?,
                expires_at: own_exp.unwrap_or_else(|| expires.clone()),
            })
        })
        .collect()
}

fn events_of(body: &Value) -> Events {
    // `seq` and `next` are numbers; kept as text, they go back into the URL as they came.
    let text = |v: Option<&Value>| {
        v.and_then(|x| {
            x.as_str()
                .map(String::from)
                .or_else(|| x.as_u64().map(|n| n.to_string()))
        })
    };
    let list = body
        .get("events")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let events = list
        .iter()
        .filter_map(|e| {
            Some(Event {
                seq: text(e.get("seq")).unwrap_or_default(),
                object: text(e.get("id"))?,
                kind: text(e.get("kind")).unwrap_or_default(),
            })
        })
        .collect();
    Events {
        events,
        next: text(body.get("next")),
    }
}

#[cfg(test)]
mod tests {
    use super::mock::Mock;
    use super::*;

    fn client(m: &Mock) -> Client {
        let mut c = Client::new(&m.base(), "t0ken");
        c.backoff = Duration::ZERO;
        c
    }

    #[test]
    fn classify_follows_error_id_first() {
        assert!(
            matches!(classify(400, r#"{"error_id":"mail.duplicate","params":{"existing":"m1"}}"#), Error::Refused { error_id, .. } if error_id == "mail.duplicate")
        );
        assert!(
            matches!(classify(409, r#"{"error":{"error_id":"lock.held"}}"#), Error::Refused { error_id, .. } if error_id == "lock.held")
        );
        assert!(matches!(
            classify(503, r#"{"error_id":"server.busy"}"#),
            Error::Infra(_)
        ));
        assert!(matches!(
            classify(409, r#"{"error_id":"order.retry"}"#),
            Error::Infra(_)
        ));
        assert!(matches!(
            classify(409, r#"{"error_id":"tenant.busy"}"#),
            Error::Infra(_)
        ));
        assert!(matches!(classify(502, "bad gateway"), Error::Infra(_)));
        assert!(matches!(
            classify(503, r#"{"error_id":"tenant.syncing"}"#),
            Error::Infra(_)
        ));
        assert!(matches!(
            classify(
                409,
                r#"{"error_id":"upload.too_many","params":{"limit":"8"}}"#
            ),
            Error::Infra(_)
        ));
        assert!(matches!(
            classify(409, r#"{"error_id":"upload.staging_full"}"#),
            Error::Infra(_)
        ));
        for (st, b) in [
            (401, r#"{"error_id":"auth.invalid_token"}"#),
            (400, r#"{"error_id":"module.inactive"}"#),
            (400, r#"{"error_id":"mail.kernel_too_old"}"#),
        ] {
            assert!(
                stops_all(&classify(st, b)) && !is_denied(&classify(st, b)),
                "{st} {b}"
            );
        }
        for (st, b) in [(404, r#"{"error_id":"rights.denied"}"#), (403, "")] {
            assert!(
                !stops_all(&classify(st, b)) && is_denied(&classify(st, b)),
                "{st} {b}"
            );
        }
        assert!(!stops_all(&classify(503, "")) && !is_denied(&classify(503, "")));
        assert!(matches!(
            classify(401, r#"{"error_id":"auth.invalid_token"}"#),
            Error::Auth { status: 401, .. }
        ));
        let e = classify(
            400,
            r#"{"error_id":"dms.duplicate","params":{"hint":"nothing to do"}}"#,
        );
        assert_eq!(e.error_id(), "dms.duplicate");
        assert!(e.to_string().contains("nothing to do"));
    }

    #[test]
    fn a_syncing_tenant_is_waited_for_as_it_asks() {
        let m = Mock::start();
        let c = client(&m);
        m.answer(
            "GET /v1/drones/me",
            503,
            r#"{"error_id":"tenant.syncing","description":"catalog sync"}"#,
            false,
        );
        let t = std::time::Instant::now();
        assert!(
            matches!(c.drone_me(), Err(Error::Infra(_))),
            "not a failure of anything"
        );
        assert!(
            t.elapsed() >= Duration::from_secs(2),
            "Retry-After wins over a shorter own pause"
        );
        assert_eq!(
            m.log()
                .iter()
                .filter(|l| l.starts_with("GET /v1/drones/me"))
                .count(),
            RETRIES as usize
        );
    }

    #[test]
    fn upload_limits_are_not_repeated_by_the_request() {
        let m = Mock::start();
        let mut c = Client::new(&m.base(), "t0ken");
        c.backoff = Duration::from_secs(5);
        m.answer(
            "GET /v1/drones/me",
            409,
            r#"{"error_id":"upload.staging_full"}"#,
            false,
        );
        let t = std::time::Instant::now();
        let e = c.drone_me().unwrap_err();
        assert!(is_lasting(&e), "{e}");
        assert!(t.elapsed() < Duration::from_secs(2), "returned at once");
        assert_eq!(
            m.log()
                .iter()
                .filter(|l| l.starts_with("GET /v1/drones/me"))
                .count(),
            1
        );
        assert!(!is_lasting(&classify(
            503,
            r#"{"error_id":"tenant.syncing"}"#
        )));
    }

    #[test]
    fn denials_count_distinct_items_until_a_success() {
        let d = Denials::default();
        for _ in 0..50 {
            assert!(!d.denied("same"), "one item never stops by itself");
        }
        for i in 1..MAX_DENIED_IN_A_ROW - 1 {
            assert!(!d.denied(&format!("o{i}")));
        }
        assert!(d.denied("last"));
        d.ok();
        assert!(!d.denied("again"));
    }

    #[test]
    fn account_level_refusals_stop() {
        assert!(matches!(
            classify(404, r#"{"error_id":"rights.denied"}"#),
            Error::Auth { status: 404, .. }
        ));
        assert!(matches!(
            classify(400, r#"{"error_id":"module.inactive"}"#),
            Error::Auth { .. }
        ));
        assert!(matches!(
            classify(404, r#"{"error_id":"object.not_found"}"#),
            Error::Refused { .. }
        ));
    }

    #[test]
    fn private_files_and_flock() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("cc-priv-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("token");
        std::fs::write(&f, "t").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Client::from_token_file("http://x", &f).is_err());
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Client::from_token_file("http://x", &f).is_ok());
        let st = d.join("state.json");
        write_private(&st, b"{}").unwrap();
        assert_eq!(
            std::fs::metadata(&st).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let l = StateLock::take(&st).unwrap();
        assert!(StateLock::take(&st).is_err(), "second taker refused");
        drop(l);
        // A lock file left behind by a dead process does not block.
        assert!(StateLock::take(&st).is_ok());
    }

    #[test]
    fn a_bound_password_goes_only_to_its_hosts() {
        let s: std::collections::BTreeMap<String, Secret> = serde_json::from_str(
            r#"{"a": "pa", "b": {"password": "pb", "hosts": ["imap.example.org"]}}"#,
        )
        .unwrap();
        assert_eq!(password_for(&s, "a", "anywhere", true).unwrap(), "pa");
        assert_eq!(
            password_for(&s, "b", "IMAP.example.org", true).unwrap(),
            "pb"
        );
        let e = password_for(&s, "b", "evil.example", true).unwrap_err();
        assert!(!e.contains("pb"), "{e}");
        // the same words for missing and not bound
        assert_eq!(
            password_for(&s, "c", "evil.example", true).unwrap_err(),
            e.replace("\"b\"", "\"c\"")
        );
        assert!(!format!("{:?}", s).contains("pa") && !format!("{:?}", s).contains("pb"));
    }

    #[test]
    fn keys_are_stable_and_distinct() {
        let a = idempotency_key(&["i3cm-scan", "src", "abc"]);
        assert_eq!(a.len(), 32);
        assert_eq!(a, idempotency_key(&["i3cm-scan", "src", "abc"]));
        assert_ne!(a, idempotency_key(&["i3cm-scan", "srcabc", ""]));
    }

    #[test]
    fn token_stays_out_of_debug() {
        assert!(!format!("{:?}", Client::new("http://x", "secret-token")).contains("secret"));
    }

    fn file(name: &str, data: &[u8]) -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("cc-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(name);
        std::fs::write(&f, data).unwrap();
        let sha = sha256_file(&f).unwrap();
        (f, sha)
    }

    #[test]
    fn small_file_goes_in_one_request_and_gives_a_ticket() {
        let m = Mock::start();
        let (f, sha) = file("a.pdf", b"%PDF-1.4 small");
        let u = client(&m)
            .upload(
                &f,
                &sha,
                Some("application/pdf"),
                Some("Rechnung März.pdf"),
                None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!((u.sha256.as_str(), u.size), (sha.as_str(), 14));
        assert!(u.ticket.starts_with("tk_"));
        assert_eq!(m.assembled(&u.ticket), b"%PDF-1.4 small");
        let log = m.log();
        assert!(
            log[0].starts_with("POST /v1/upload-tokens") && log[0].contains("auth=Bearer t0ken")
        );
        let up: Vec<&String> = log
            .iter()
            .filter(|r| r.starts_with("POST /upload/t1?single=1&mediaType=application%2Fpdf "))
            .collect();
        assert_eq!(up.len(), 1, "{log:?}");
        assert!(
            up[0].contains("auth=Upload utok_") && !up[0].contains("t0ken"),
            "the bearer token stays with the core's API"
        );
        assert!(
            up[0].contains("filename=Rechnung%20M%C3%A4rz.pdf"),
            "{}",
            up[0]
        );
    }

    #[test]
    fn the_token_is_reused_and_renewed_when_refused() {
        let m = Mock::start();
        let (f, sha) = file("b.txt", b"hello");
        let c = client(&m);
        c.upload(&f, &sha, None, None, None, &mut |_| {}).unwrap();
        c.upload(&f, &sha, None, None, None, &mut |_| {}).unwrap();
        let tokens = |m: &Mock| {
            m.log()
                .iter()
                .filter(|r| r.starts_with("POST /v1/upload-tokens"))
                .count()
        };
        assert_eq!(tokens(&m), 1, "one token for both");
        m.expire_upload_tokens();
        let u = c.upload(&f, &sha, None, None, None, &mut |_| {}).unwrap();
        assert_eq!(tokens(&m), 2, "renewed after upload.token_expired");
        assert_eq!(m.assembled(&u.ticket), b"hello");
    }

    #[test]
    fn times_and_stops() {
        assert_eq!(unix_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_of("2026-12-05T18:00:00.123Z"), Some(1_796_493_600));
        assert_eq!(unix_of("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(unix_of("2024-02-29T12:00:00+00:00"), Some(1_709_208_000));
        for bad in [
            "",
            "2026-12-05",
            "2026-13-01T00:00:00Z",
            "2026-12-05T18:00:00+01:00",
        ] {
            assert_eq!(unix_of(bad), None, "{bad}");
        }
        let m = Mock::start();
        m.answer("POST /v1/upload-tokens", 404, "", false);
        let (f, sha) = file("g.txt", b"old core");
        let e = client(&m)
            .upload(&f, &sha, None, None, None, &mut |_| {})
            .unwrap_err();
        assert!(
            stops_all(&e) && e.error_id() == "upload.kernel_too_old",
            "{e:?}"
        );
        let m = Mock::start();
        m.set_token_url("https://h/elsewhere");
        let e = client(&m)
            .upload(&f, &sha, None, None, None, &mut |_| {})
            .unwrap_err();
        assert!(
            stops_all(&e) && e.error_id() == "upload.bad_address",
            "{e:?}"
        );
        let m = Mock::start();
        m.answer("GET /v1/drones/me", 302, "", false);
        assert!(matches!(client(&m).drone_me(), Err(Error::Infra(_))));
    }

    #[test]
    fn a_bare_gateway_error_does_not_repeat_a_single_upload() {
        let m = Mock::start();
        let (f, sha) = file("i.txt", b"gateway");
        let c = client(&m);
        m.queue("POST /upload/t1", 504, "<html>gateway timeout</html>");
        assert!(matches!(
            c.upload(&f, &sha, None, None, None, &mut |_| {}),
            Err(Error::Infra(_))
        ));
        assert_eq!(
            m.log()
                .iter()
                .filter(|r| r.starts_with("POST /upload/t1?single=1"))
                .count(),
            1
        );
        m.queue("POST /upload/t1", 503, r#"{"error_id":"upload.too_many"}"#);
        c.upload(&f, &sha, None, None, None, &mut |_| {}).unwrap();
        assert_eq!(
            m.log()
                .iter()
                .filter(|r| r.starts_with("POST /upload/t1?single=1"))
                .count(),
            3,
            "the core's own no is retried"
        );
    }

    #[test]
    fn a_refusal_of_other_kind_does_not_reupload() {
        let m = Mock::start();
        let data = vec![1u8; 3000];
        let (f, sha) = file("j.bin", &data);
        let mut c = client(&m);
        c.single_limit = 1000;
        c.part_size = 2000;
        m.answer("GET /upload/t1/sessions/s_x", 200, r#"{"parts":[]}"#, false);
        m.answer(
            "PUT /upload/t1/sessions/s_x/parts/1",
            413,
            r#"{"error_id":"upload.part_too_large"}"#,
            false,
        );
        let mut opened = 0;
        let e = c
            .upload(&f, &sha, None, None, Some("s_x"), &mut |_| opened += 1)
            .unwrap_err();
        assert_eq!((e.error_id(), opened), ("upload.part_too_large", 0));
    }

    #[test]
    fn an_expired_session_is_opened_anew() {
        let m = Mock::start();
        let data = vec![2u8; 3000];
        let (f, sha) = file("k.bin", &data);
        let mut c = client(&m);
        c.single_limit = 1000;
        c.part_size = 2000;
        m.answer(
            "GET /upload/t1/sessions/s_old",
            200,
            r#"{"state":"expired","parts":[]}"#,
            false,
        );
        let mut opened = 0;
        let u = c
            .upload(&f, &sha, None, None, Some("s_old"), &mut |_| opened += 1)
            .unwrap();
        assert_eq!((opened, m.assembled(&u.ticket)), (1, data.clone()));
        m.answer(
            "GET /upload/t1/sessions/s_old2",
            200,
            r#"{"state":"open","parts":[]}"#,
            false,
        );
        m.answer(
            "PUT /upload/t1/sessions/s_old2/parts/1",
            400,
            r#"{"error_id":"upload.expired"}"#,
            false,
        );
        let mut opened = 0;
        let u = c
            .upload(&f, &sha, None, None, Some("s_old2"), &mut |_| opened += 1)
            .unwrap();
        assert_eq!((opened, m.assembled(&u.ticket)), (1, data));
    }

    #[test]
    fn a_vanished_session_is_opened_anew() {
        let m = Mock::start();
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 7) as u8).collect();
        let (f, sha) = file("h.bin", &data);
        let mut c = client(&m);
        c.single_limit = 1000;
        c.part_size = 2000;
        m.answer(
            "GET /upload/t1/sessions/s_gone",
            200,
            r#"{"session":"s_gone","parts":[{"part":1,"size":2000}]}"#,
            false,
        );
        let mut opened = Vec::new();
        let u = c
            .upload(&f, &sha, None, None, Some("s_gone"), &mut |s| {
                opened.push(s.to_string())
            })
            .unwrap();
        assert_eq!(
            opened.len(),
            1,
            "one new session after the old one was refused"
        );
        assert_eq!(m.assembled(&u.ticket), data);
    }

    #[test]
    fn threads_on_one_old_token_get_one_new_token() {
        let m = Mock::start();
        let (f, sha) = file("d.txt", b"many");
        let c = client(&m);
        c.upload(&f, &sha, None, None, None, &mut |_| {}).unwrap();
        m.expire_upload_tokens();
        let hs: Vec<_> = (0..4)
            .map(|_| {
                let (c, f, sha) = (c.clone(), f.clone(), sha.clone());
                std::thread::spawn(move || {
                    c.upload(&f, &sha, None, None, None, &mut |_| {}).unwrap()
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(
            m.log()
                .iter()
                .filter(|r| r.starts_with("POST /v1/upload-tokens"))
                .count(),
            2
        );
    }

    #[test]
    fn a_single_upload_is_not_sent_twice_after_a_break() {
        // a server that reads the request and closes without an answer
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h2 = hits.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let mut r = std::io::BufReader::new(c.try_clone().unwrap());
                let mut line = String::new();
                std::io::BufRead::read_line(&mut r, &mut line).unwrap();
                if line.starts_with("POST /v1/upload-tokens") {
                    let b = format!(r#"{{"url":"{}/upload/t1","token":"utok_1"}}"#, "http://x");
                    let _ = write!(
                        &c,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    );
                } else {
                    h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    drop(c);
                }
            }
        });
        let mut c = Client::new(&base, "t0ken");
        c.backoff = Duration::ZERO;
        let (f, sha) = file("e.txt", b"once");
        assert!(matches!(
            c.upload(&f, &sha, None, None, None, &mut |_| {}),
            Err(Error::Infra(_))
        ));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn uploads_go_to_the_clients_base_whatever_host_the_core_names() {
        let m = Mock::start();
        m.set_token_url("https://i3cm.example.org/upload/t1");
        let (f, sha) = file("c.txt", b"via relay");
        let u = client(&m)
            .upload(&f, &sha, None, None, None, &mut |_| {})
            .unwrap();
        assert_eq!(m.assembled(&u.ticket), b"via relay");
        for bad in [
            "",
            "ftp://h/upload/t1",
            "https://h/v1/objects",
            "/upload/",
            "/upload/t1/../x",
            "https://h",
        ] {
            assert_eq!(upload_path(bad), None, "{bad}");
        }
        assert_eq!(upload_path("/upload/t1/").as_deref(), Some("/upload/t1"));
    }

    #[test]
    fn large_file_resumes_with_missing_parts_only() {
        let m = Mock::start();
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let (f, sha) = file("big.bin", &data);
        let mut c = client(&m);
        c.single_limit = 1000;
        c.part_size = 3000; // 4 parts
        // First attempt dies after part 2.
        m.fail_put_after(2);
        let mut opened = String::new();
        let e = c
            .upload(&f, &sha, None, None, None, &mut |id| {
                opened = id.to_string()
            })
            .unwrap_err();
        assert!(matches!(e, Error::Infra(_)), "{e:?}");
        assert!(opened.starts_with("s_"));
        m.fail_put_after(u32::MAX);
        let u = c
            .upload(&f, &sha, None, None, Some(&opened), &mut |_| {
                panic!("must not reopen")
            })
            .unwrap();
        assert_eq!(u.size, 10_000);
        let puts: Vec<String> = m
            .log()
            .into_iter()
            .filter(|r| r.starts_with("PUT"))
            .collect();
        // parts 1, 2 once; part 3 failed RETRIES times; then 3 and 4 once more.
        assert_eq!(puts.iter().filter(|r| r.contains("/parts/1 ")).count(), 1);
        assert_eq!(puts.iter().filter(|r| r.contains("/parts/2 ")).count(), 1);
        assert_eq!(puts.iter().filter(|r| r.contains("/parts/4 ")).count(), 1);
        assert!(
            puts.iter()
                .all(|r| r.starts_with(&format!("PUT /upload/t1/sessions/{opened}/parts/")))
        );
        assert_eq!(m.assembled(&u.ticket), data);
        let mut reopened = false;
        c.upload(&f, &sha, None, None, Some("../../v1/x"), &mut |_| {
            reopened = true
        })
        .unwrap();
        assert!(
            reopened,
            "a resume id that is no session id opens a new session"
        );
    }

    #[test]
    fn a_ticket_for_an_objects_content_and_an_invalid_ticket() {
        let m = Mock::start();
        let u = client(&m).content_ticket("obj1").unwrap();
        assert!(u.ticket.starts_with("tk_"));
        m.answer(
            "POST /v1/modules/dms/ops/addParts",
            409,
            r#"{"error_id":"ticket.invalid"}"#,
            false,
        );
        let e = client(&m)
            .module_op("dms", "addParts", &json!({"ticket": u.ticket}), "k", None)
            .unwrap_err();
        assert!(is_ticket_invalid(&e) && !stops_all(&e), "{e:?}");
        assert!(is_lasting(&classify(
            409,
            r#"{"error_id":"ticket.too_many"}"#
        )));
        assert!(matches!(
            classify(409, r#"{"error_id":"upload.too_many"}"#),
            Error::Infra(_)
        ));
    }

    #[test]
    fn replay_is_success_and_refusal_is_final() {
        let m = Mock::start();
        let c = client(&m);
        m.answer(
            "POST /v1/modules/dms/ops/import",
            200,
            r#"{"id":"d1"}"#,
            true,
        );
        let r = c
            .module_op("dms", "import", &json!({"upload": "u"}), "k", None)
            .unwrap();
        assert!(r.replay);
        assert_eq!(r.body["id"], "d1");
        m.answer(
            "POST /v1/modules/dms/ops/import",
            400,
            r#"{"error_id":"dms.duplicate","description":"x"}"#,
            false,
        );
        let e = c
            .module_op("dms", "import", &json!({}), "k", None)
            .unwrap_err();
        assert_eq!(e.error_id(), "dms.duplicate");
        // A refusal is not retried.
        assert_eq!(
            m.log()
                .iter()
                .filter(|r| r.starts_with("POST /v1/modules/dms/ops/import"))
                .count(),
            2
        );
    }

    #[test]
    fn infra_is_retried_then_given_up() {
        let m = Mock::start();
        let c = client(&m);
        m.answer(
            "POST /v1/modules/mail/ops/import",
            503,
            r#"{"error_id":"server.busy"}"#,
            false,
        );
        let e = c
            .module_op("mail", "import", &json!({}), "k", None)
            .unwrap_err();
        assert!(matches!(e, Error::Infra(_)));
        assert_eq!(m.log().len(), RETRIES as usize);
    }

    #[test]
    fn lock_header_and_grants() {
        let m = Mock::start();
        let c = client(&m);
        m.answer(
            "POST /v1/locks",
            200,
            r#"{"lock":"lk_1","mode":"write","objects":["o1"],"expires":"t"}"#,
            false,
        );
        let g = c.lock_by_filter("@dms:needsMdOcr", 3, 600).unwrap();
        assert_eq!(g.len(), 1, "an object granted again ends the round");
        assert_eq!(
            (
                g[0].object.as_str(),
                g[0].lock.as_str(),
                g[0].expires_at.as_str()
            ),
            ("o1", "lk_1", "t")
        );
        let body: Value = serde_json::from_slice(&m.bodies("POST /v1/locks")[0]).unwrap();
        assert_eq!(body["limit"], 1, "one lock per object");
        m.answer(
            "POST /v1/locks",
            200,
            r#"{"lock":"","mode":"write","objects":[],"expires":"t"}"#,
            false,
        );
        assert!(
            c.lock_by_filter("@dms:needsMdOcr", 3, 600)
                .unwrap()
                .is_empty()
        );
        c.release_lock("lk_1").ok();
        assert!(
            m.log()
                .iter()
                .any(|l| l.starts_with("DELETE /v1/locks/lk_1"))
        );
        m.answer(
            "POST /v1/modules/dms/ops/render",
            200,
            r#"{"id":"o1","tries":1}"#,
            false,
        );
        c.module_op("dms", "render", &json!({}), "k", Some(("lck_1", true)))
            .unwrap();
        let last = m.log().pop().unwrap();
        assert!(
            last.contains("lock=lck_1") && last.contains("release=true"),
            "{last}"
        );
    }

    #[test]
    fn events_long_poll() {
        let m = Mock::start();
        let c = client(&m);
        m.answer("GET /v1/filters/dms:needsMdOcr/events", 200, r#"{"events":[{"seq":41,"kind":"enter","id":"o1","filter":"dms:needsMdOcr"}],"next":42}"#, false);
        let e = c.wait_events("@dms:needsMdOcr", Some("40"), 90).unwrap();
        assert_eq!(e.next.as_deref(), Some("42"));
        assert_eq!(
            (
                e.events[0].seq.as_str(),
                e.events[0].object.as_str(),
                e.events[0].kind.as_str()
            ),
            ("41", "o1", "enter")
        );
        let last = m.log().pop().unwrap();
        assert!(
            last.contains("wait=60") && last.contains("after=40"),
            "{last}"
        );
        m.answer(
            "GET /v1/filters/dms:needsMdOcr/events",
            400,
            r#"{"error_id":"events.gone"}"#,
            false,
        );
        assert_eq!(
            c.wait_events("@dms:needsMdOcr", Some("1"), 5)
                .unwrap_err()
                .error_id(),
            "events.gone"
        );
    }

    #[test]
    fn drone_me_and_worker_package() {
        let m = Mock::start();
        let c = client(&m);
        m.answer(
            "GET /v1/drones/me",
            200,
            r#"{"name":"ocr-1","config":{"filters":["dms:needsMdOcr"],"worker":"ocrmypdf"}}"#,
            false,
        );
        assert_eq!(
            c.drone_me().unwrap()["config"]["filters"][0],
            "dms:needsMdOcr"
        );
        m.answer("GET /v1/workers/mdplain/package", 200, "PKGBYTES", false);
        let p = c.worker_package("mdplain").unwrap();
        assert_eq!(
            (p.bytes.as_slice(), p.signature.as_deref()),
            (b"PKGBYTES".as_slice(), None)
        );
        m.answer(
            "GET /v1/workers/nope/package",
            404,
            r#"{"error_id":"worker.not_found"}"#,
            false,
        );
        assert_eq!(
            c.worker_package("nope").unwrap_err().error_id(),
            "worker.not_found"
        );
        m.answer(
            "GET /v1/drones/me",
            404,
            r#"{"error_id":"drone.not_a_drone"}"#,
            false,
        );
        assert_eq!(c.drone_me().unwrap_err().error_id(), "drone.not_a_drone");
    }

    #[test]
    fn bearer_token_is_swapped_for_every_clone() {
        use std::os::unix::fs::PermissionsExt;
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let m = Mock::start();
        let c = client(&m);
        let other = c.clone();
        m.revoke_bearer("t0ken");
        let e = c.drone_me().unwrap_err();
        assert!(is_bearer_refused(&e) && stops_all(&e), "{e}");
        let dir = Dir(std::env::temp_dir().join(format!("i3cm-cc-token-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let f = dir.0.join("token");
        std::fs::write(&f, "t0ken\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            c.reload_token_file(&f).unwrap(),
            Reload::Unchanged,
            "same token: no swap"
        );
        std::fs::write(&f, "").unwrap();
        assert_eq!(
            c.reload_token_file(&f).unwrap(),
            Reload::Unchanged,
            "empty file: no swap"
        );
        std::fs::write(&f, "half written\n").unwrap();
        assert!(
            c.reload_token_file(&f).is_err(),
            "a token with a blank is refused"
        );
        assert_eq!(c.token_generation(), 0);
        std::fs::write(&f, "n3w\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            c.reload_token_file(&f).is_err(),
            "a file others can read is refused"
        );
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(c.reload_token_file(&f).unwrap(), Reload::Taken);
        assert_eq!(other.token_generation(), 1, "the clone sees the swap");
        m.answer("GET /v1/drones/me", 200, r#"{"name":"d"}"#, false);
        assert_eq!(
            other.drone_me().unwrap()["name"],
            "d",
            "the clone uses the new token"
        );
        assert!(m.log().last().unwrap().contains("auth=Bearer n3w"));
        c.set_token("s3t").unwrap();
        assert!(c.set_token("").is_err() && c.set_token("a b").is_err());
        assert_eq!(c.token_generation(), 2);
        m.expire_bearer("s3t");
        assert_eq!(
            other.drone_me().unwrap_err().error_id(),
            "auth.expired_token"
        );
    }

    #[test]
    fn bearer_refusals_are_told_apart() {
        assert!(is_bearer_refused(&classify(
            401,
            r#"{"error_id":"auth.expired_token"}"#
        )));
        assert!(is_bearer_refused(&classify(
            401,
            r#"{"error_id":"auth.revoked_token"}"#
        )));
        for (st, b) in [
            (401, r#"{"error_id":"auth.invalid_token"}"#),
            (401, r#"{"error_id":"upload.token_expired"}"#),
            (401, r#"{"error_id":"upload.wrong_tenant"}"#),
            (403, r#"{"error_id":"auth.expired_token"}"#),
        ] {
            assert!(!is_bearer_refused(&classify(st, b)), "{st} {b}");
        }
        assert!(STOP_IDS.contains(&"auth.expired_token") && !STOP_IDS.contains(&"auth.expired"));
    }

    #[test]
    fn mock_knows_frozen_objects() {
        let m = Mock::start();
        let c = client(&m);
        assert_eq!(c.get("/v1/objects/o1").unwrap().body["frozen"], false);
        m.freeze("o1");
        assert_eq!(c.get("/v1/objects/o1").unwrap().body["frozen"], true);
        let img = serde_json::json!({"id": "o1", "outcome": "ok", "md": "x", "images": [{"ticket": "tk_1"}]});
        let e = c.module_op("dms", "render", &img, "k1", None).unwrap_err();
        assert_eq!(e.error_id(), "object.frozen");
        assert!(matches!(&e, Error::Refused { status: 409, params, .. } if params["id"] == "o1"));
        assert!(!stops_all(&e));
        let texts = serde_json::json!({"id": "o1", "outcome": "ok", "md": "x"});
        assert!(
            c.module_op("dms", "render", &texts, "k2", None)
                .is_err_and(|e| e.error_id() == "route.not_found"),
            "texts pass the frozen check"
        );
        assert_eq!(
            c.module_op(
                "dms",
                "unpack",
                &serde_json::json!({"id": "o1"}),
                "k3",
                None
            )
            .unwrap_err()
            .error_id(),
            "object.frozen"
        );
        m.unfreeze("o1");
        assert_eq!(c.get("/v1/objects/o1").unwrap().body["frozen"], false);
    }

    #[test]
    fn a_new_token_is_confirmed_or_rolled_back() {
        let m = Mock::start();
        let c = client(&m);
        assert!(
            c.confirm_token().unwrap() == TokenCheck::Confirmed && !c.token_pending(),
            "nothing pending: no request"
        );
        assert!(!m.log().iter().any(|l| l.contains("/v1/drones/me")));
        m.answer("GET /v1/drones/me", 200, r#"{"name":"d"}"#, false);
        // accepted: the previous token is dropped
        c.set_token("n3w").unwrap();
        assert!(c.token_pending());
        assert!(c.confirm_token().unwrap() == TokenCheck::Confirmed && !c.token_pending());
        assert!(m.log().last().unwrap().contains("auth=Bearer n3w"));
        // refused before its first good answer: back to the previous one
        c.set_token("bad").unwrap();
        m.revoke_bearer("bad");
        let g = c.token_generation();
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::RolledBack);
        assert!(!c.token_pending() && c.token_generation() == g + 1);
        assert_eq!(c.drone_me().unwrap()["name"], "d");
        assert!(
            m.log().last().unwrap().contains("auth=Bearer n3w"),
            "the previous token works on"
        );
        // two swaps before a confirmation keep the oldest good token
        c.set_token("a1").unwrap();
        c.set_token("a2").unwrap();
        m.expire_bearer("a2");
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::RolledBack);
        assert_eq!(c.drone_me().unwrap()["name"], "d");
        assert!(m.log().last().unwrap().contains("auth=Bearer n3w"));
        // a refused token still in the file is not taken again
        let dir = std::env::temp_dir().join(format!("i3cm-cc-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("token");
        std::fs::write(&f, "a2\n").unwrap();
        std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        let (g, calls) = (c.token_generation(), m.log().len());
        assert_eq!(c.reload_token_file(&f).unwrap(), Reload::Refused);
        assert!(!c.token_pending() && c.token_generation() == g);
        assert_eq!(m.log().len(), calls, "no request for a known refused token");
        std::fs::write(&f, "a3\n").unwrap();
        assert_eq!(c.reload_token_file(&f).unwrap(), Reload::Taken);
        assert!(c.token_pending());
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::Confirmed);
        let _ = std::fs::remove_dir_all(&dir);
        // 404 drone.not_a_drone confirms: the core took the token
        c.set_token("nd").unwrap();
        m.answer(
            "GET /v1/drones/me",
            404,
            r#"{"error_id":"drone.not_a_drone"}"#,
            false,
        );
        assert!(c.confirm_token().unwrap() == TokenCheck::Confirmed && !c.token_pending());
        // an infrastructure error keeps both for a later try
        c.set_token("b1").unwrap();
        m.answer(
            "GET /v1/drones/me",
            503,
            r#"{"error_id":"server.busy"}"#,
            false,
        );
        assert!(c.confirm_token().is_err() && c.token_pending());
        // a 401 without auth.* or a 403 may come from a relay: keep both
        m.answer("GET /v1/drones/me", 401, "{}", false);
        assert!(c.confirm_token().is_err() && c.token_pending());
        m.answer(
            "GET /v1/drones/me",
            403,
            r#"{"error_id":"rights.denied"}"#,
            false,
        );
        assert!(c.confirm_token().is_err() && c.token_pending());
        m.answer("GET /v1/drones/me", 200, r#"{"name":"d"}"#, false);
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::Confirmed);
        assert!(!c.token_pending());
        // an unknown token is refused like a revoked one
        c.set_token("unk").unwrap();
        m.unknown_bearer("unk");
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::RolledBack);
        assert!(m.log().last().unwrap().contains("auth=Bearer unk"));
        // swapped again while the acknowledgement is in flight: nothing
        // changes, the newer token stays pending and is confirmed next
        c.set_token("s1").unwrap();
        let c2 = c.clone();
        m.before("GET /v1/drones/me", move || {
            assert_eq!(c2.set_token("s2").unwrap(), Reload::Taken)
        });
        let g = c.token_generation();
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::Superseded);
        assert!(c.token_pending() && c.token_generation() == g + 1);
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::Confirmed);
        assert!(m.log().last().unwrap().contains("auth=Bearer s2"));
    }

    fn bearer(c: &Client) -> (String, Option<String>, Option<String>) {
        let b = c.token.read().unwrap();
        (b.cur.clone(), b.previous.clone(), b.refused.clone())
    }

    #[test]
    fn a_401_after_another_confirmation_keeps_the_token() {
        let m = Mock::start();
        let c = client(&m);
        c.set_token("n3w").unwrap();
        // another thread confirms while this call is in flight (same generation): it gets the
        // first queued answer, this call the 401 after it
        m.queue("GET /v1/drones/me", 200, r#"{"name":"d"}"#);
        m.queue(
            "GET /v1/drones/me",
            401,
            r#"{"error_id":"auth.invalid_token"}"#,
        );
        let c2 = c.clone();
        m.before("GET /v1/drones/me", move || {
            assert_eq!(c2.confirm_token().unwrap(), TokenCheck::Confirmed)
        });
        let g = c.token_generation();
        let e = c.confirm_token().unwrap_err();
        assert_eq!(e.error_id(), "auth.invalid_token");
        assert_eq!(
            bearer(&c),
            ("n3w".to_string(), None, None),
            "nothing to go back to: the token stays"
        );
        assert!(!c.token_pending() && c.token_generation() == g);
    }

    #[test]
    fn other_answers_keep_both_tokens() {
        let m = Mock::start();
        let c = client(&m);
        c.set_token("n3w").unwrap();
        m.answer(
            "GET /v1/drones/me",
            404,
            r#"{"error_id":"route.not_found"}"#,
            false,
        );
        assert_eq!(c.confirm_token().unwrap_err().error_id(), "route.not_found");
        assert_eq!(
            bearer(&c),
            ("n3w".to_string(), Some("t0ken".to_string()), None)
        );
        // other 401 auth.* ids say nothing about the new token
        m.answer(
            "GET /v1/drones/me",
            401,
            r#"{"error_id":"auth.account_inactive"}"#,
            false,
        );
        assert_eq!(
            c.confirm_token().unwrap_err().error_id(),
            "auth.account_inactive"
        );
        assert_eq!(
            bearer(&c),
            ("n3w".to_string(), Some("t0ken".to_string()), None)
        );
        // no core at all (the discard port, nothing listens): a network error after the retries
        let mut dead = Client::new("http://127.0.0.1:9", "t0ken");
        dead.backoff = Duration::ZERO;
        dead.set_token("n3w").unwrap();
        assert!(matches!(dead.confirm_token(), Err(Error::Infra(_))));
        assert_eq!(
            bearer(&dead),
            ("n3w".to_string(), Some("t0ken".to_string()), None)
        );
    }

    #[test]
    fn swaps_back_and_refused_tokens() {
        let m = Mock::start();
        let c = client(&m);
        // back to the previous token: nothing pending any more
        assert_eq!(c.set_token("n3w").unwrap(), Reload::Taken);
        assert_eq!(c.set_token("t0ken").unwrap(), Reload::Taken);
        assert_eq!(c.set_token("t0ken").unwrap(), Reload::Unchanged);
        assert_eq!(bearer(&c), ("t0ken".to_string(), None, None));
        assert!(!c.token_pending() && c.token_generation() == 2);
        // a refused token is not taken again by set_token either
        c.set_token("bad").unwrap();
        m.revoke_bearer("bad");
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::RolledBack);
        let g = c.token_generation();
        assert_eq!(c.set_token("bad").unwrap(), Reload::Refused);
        assert_eq!(
            bearer(&c),
            ("t0ken".to_string(), None, Some("bad".to_string()))
        );
        assert_eq!(c.token_generation(), g);
        // a missing token file is an error that changes nothing
        let missing = std::env::temp_dir()
            .join(format!("i3cm-cc-missing-{}", std::process::id()))
            .join("token");
        assert!(c.reload_token_file(&missing).is_err());
        assert_eq!(
            bearer(&c),
            ("t0ken".to_string(), None, Some("bad".to_string()))
        );
        assert_eq!(c.token_generation(), g);
    }

    #[test]
    fn token_refusals_are_told_apart() {
        for id in [
            "auth.invalid_token",
            "auth.revoked_token",
            "auth.expired_token",
        ] {
            assert!(
                is_token_refusal(&classify(401, &format!(r#"{{"error_id":"{id}"}}"#))),
                "{id}"
            );
        }
        for (st, b) in [
            (401, r#"{"error_id":"auth.account_inactive"}"#),
            (401, r#"{"error_id":"auth.unused_token"}"#),
            (401, "{}"),
            (403, r#"{"error_id":"auth.invalid_token"}"#),
        ] {
            assert!(!is_token_refusal(&classify(st, b)), "{st} {b}");
        }
    }

    #[test]
    fn a_refusal_of_the_old_token_after_a_swap_is_superseded() {
        let m = Mock::start();
        let c = client(&m);
        c.set_token("s1").unwrap();
        m.unknown_bearer("s1");
        // the confirmation of s1 is in flight when s2 comes; the 401 for s1 changes nothing
        let c2 = c.clone();
        m.before("GET /v1/drones/me", move || {
            assert_eq!(c2.set_token("s2").unwrap(), Reload::Taken)
        });
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::Superseded);
        assert_eq!(
            bearer(&c),
            ("s2".to_string(), Some("t0ken".to_string()), None)
        );
        assert!(c.token_pending());
    }

    #[test]
    fn two_refused_confirmations_roll_back_once() {
        let m = Mock::start();
        let c = client(&m);
        c.set_token("bad").unwrap();
        m.unknown_bearer("bad");
        let g = c.token_generation();
        // a second thread confirms while this call is in flight; both get the 401
        let (tx, rx) = std::sync::mpsc::channel();
        let c2 = c.clone();
        m.before("GET /v1/drones/me", move || {
            tx.send(c2.confirm_token()).unwrap()
        });
        let outer = c.confirm_token();
        assert_eq!(
            rx.recv().unwrap(),
            Ok(TokenCheck::RolledBack),
            "the first to finish rolls back"
        );
        assert_eq!(outer, Ok(TokenCheck::Superseded));
        assert_eq!(c.token_generation(), g + 1, "one step");
        assert_eq!(
            bearer(&c),
            ("t0ken".to_string(), None, Some("bad".to_string()))
        );
    }

    #[test]
    fn a_half_written_token_file_is_survived() {
        use std::os::unix::fs::PermissionsExt;
        let m = Mock::start();
        let c = client(&m);
        m.answer("GET /v1/drones/me", 200, r#"{"name":"d"}"#, false);
        let dir = std::env::temp_dir().join(format!("i3cm-cc-half-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("token");
        // the writer got as far as half the new token
        std::fs::write(&f, "n3w_ha").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        m.unknown_bearer("n3w_ha");
        assert_eq!(c.reload_token_file(&f).unwrap(), Reload::Taken);
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::RolledBack);
        assert_eq!(
            c.drone_me().unwrap()["name"],
            "d",
            "work goes on with the previous token"
        );
        assert!(m.log().last().unwrap().contains("auth=Bearer t0ken"));
        assert_eq!(
            c.reload_token_file(&f).unwrap(),
            Reload::Refused,
            "the half token is not taken again"
        );
        // the writer finishes
        std::fs::write(&f, "n3w_half_written\n").unwrap();
        assert_eq!(c.reload_token_file(&f).unwrap(), Reload::Taken);
        assert_eq!(c.confirm_token().unwrap(), TokenCheck::Confirmed);
        assert_eq!(bearer(&c), ("n3w_half_written".to_string(), None, None));
        assert_eq!(c.drone_me().unwrap()["name"], "d");
        assert!(
            m.log()
                .last()
                .unwrap()
                .contains("auth=Bearer n3w_half_written")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

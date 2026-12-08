//! A small stand-in for the core, std only, for unit tests: upload tokens,
//! uploads to `/upload/t1` in one request or a session with parts, pickup
//! tickets (state kept in memory), canned answers per "METHOD /path", a log
//! of every request with its relevant headers, frozen objects (`frozen` in
//! `GET /v1/objects/{id}`, `object.frozen` for module ops on them) and
//! revoked, expired and unknown bearer tokens (`auth.*`) and hooks run
//! before an answer.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct State {
    log: Vec<String>,
    bodies: Vec<(String, Vec<u8>)>,
    canned: BTreeMap<String, (u16, String, bool)>,
    queued: BTreeMap<String, std::collections::VecDeque<(u16, String)>>,
    raw: BTreeMap<String, (u16, Vec<u8>)>,
    sessions: BTreeMap<String, BTreeMap<u64, Vec<u8>>>,
    /// Content by ticket.
    tickets: BTreeMap<String, Vec<u8>>,
    tokens: Vec<String>,
    /// The address named with a token (a test may set a foreign host).
    token_url: String,
    next: u32,
    puts_ok: u32,
    fail_put_after: u32,
    frozen: BTreeSet<String>,
    revoked: BTreeSet<String>,
    expired: BTreeSet<String>,
    unknown: BTreeSet<String>,
    /// Run once before the next answer to "METHOD /path", outside the lock.
    before: BTreeMap<String, Box<dyn FnOnce() + Send>>,
}

pub struct Mock {
    port: u16,
    st: Arc<Mutex<State>>,
}

impl Mock {
    pub fn start() -> Mock {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let st = Arc::new(Mutex::new(State {
            fail_put_after: u32::MAX,
            token_url: format!("http://127.0.0.1:{port}/upload/t1"),
            ..Default::default()
        }));
        let s2 = st.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let s = s2.clone();
                std::thread::spawn(move || serve(c, &s));
            }
        });
        Mock { port, st }
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn log(&self) -> Vec<String> {
        self.st.lock().unwrap().log.clone()
    }

    /// Bodies of all requests to "METHOD /path" (query ignored), in order.
    pub fn bodies(&self, route: &str) -> Vec<Vec<u8>> {
        self.st
            .lock()
            .unwrap()
            .bodies
            .iter()
            .filter(|(r, _)| r == route)
            .map(|(_, b)| b.clone())
            .collect()
    }

    /// A fixed answer for every request to "METHOD /path" (query ignored).
    pub fn answer(&self, route: &str, status: u16, body: &str, replay: bool) {
        self.st
            .lock()
            .unwrap()
            .canned
            .insert(route.to_string(), (status, body.to_string(), replay));
    }

    /// A fixed answer of raw bytes (a download) for "METHOD /path".
    pub fn answer_bytes(&self, route: &str, status: u16, body: &[u8]) {
        self.st
            .lock()
            .unwrap()
            .raw
            .insert(route.to_string(), (status, body.to_vec()));
    }

    /// One answer for the next request to "METHOD /path", before any fixed
    /// one; queued answers are given in order, once each.
    pub fn queue(&self, route: &str, status: u16, body: &str) {
        self.st
            .lock()
            .unwrap()
            .queued
            .entry(route.to_string())
            .or_default()
            .push_back((status, body.to_string()));
    }

    /// Runs `f` once, before the next request to "METHOD /path" is answered
    /// (for example to swap a token while a call is in flight).
    pub fn before(&self, route: &str, f: impl FnOnce() + Send + 'static) {
        self.st
            .lock()
            .unwrap()
            .before
            .insert(route.to_string(), Box::new(f));
    }

    /// The core does not know this bearer token: 401 `auth.invalid_token`
    /// for every request with it, as for revoked ones.
    pub fn unknown_bearer(&self, token: &str) {
        self.st.lock().unwrap().unknown.insert(token.to_string());
    }

    /// Part uploads fail with 503 once this many have succeeded.
    pub fn fail_put_after(&self, n: u32) {
        let mut s = self.st.lock().unwrap();
        s.fail_put_after = n;
        s.puts_ok = 0;
    }

    /// The content behind a ticket.
    pub fn assembled(&self, ticket: &str) -> Vec<u8> {
        self.st
            .lock()
            .unwrap()
            .tickets
            .get(ticket)
            .cloned()
            .unwrap_or_default()
    }

    /// Every token handed out so far is refused from now on as expired.
    pub fn expire_upload_tokens(&self) {
        self.st.lock().unwrap().tokens.clear();
    }

    /// Freezes an object. Without a canned answer for the route,
    /// `GET /v1/objects/{id}` shows `frozen: true` (with `_version`, no
    /// content), and a module op naming it as `id` in its body is refused
    /// with 409 `object.frozen` (`params.id`), except a `render` without
    /// `images`: texts on a frozen object pass, as with the right `derive`.
    /// Canned and queued answers win over all of this; a test that cans
    /// `GET /v1/objects/{id}` puts `frozen` into its own body.
    pub fn freeze(&self, id: &str) {
        self.st.lock().unwrap().frozen.insert(id.to_string());
    }

    /// Thaws an object frozen with [`Mock::freeze`].
    pub fn unfreeze(&self, id: &str) {
        self.st.lock().unwrap().frozen.remove(id);
    }

    /// Revokes a bearer token: every request with it gets 401
    /// `auth.revoked_token`, canned answers and raw downloads included.
    pub fn revoke_bearer(&self, token: &str) {
        self.st.lock().unwrap().revoked.insert(token.to_string());
    }

    /// Lets a bearer token expire: every request with it gets 401 `auth.expired_token`.
    pub fn expire_bearer(&self, token: &str) {
        self.st.lock().unwrap().expired.insert(token.to_string());
    }

    /// The upload address named with new tokens.
    pub fn set_token_url(&self, url: &str) {
        self.st.lock().unwrap().token_url = url.to_string();
    }
}

fn sha(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn serve(c: TcpStream, st: &Mutex<State>) {
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut line = String::new();
    if r.read_line(&mut line).is_err() || line.is_empty() {
        return;
    }
    let mut it = line.split_whitespace();
    let (method, target) = (
        it.next().unwrap_or("").to_string(),
        it.next().unwrap_or("").to_string(),
    );
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).is_err() || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).ok();
    let path = target.split('?').next().unwrap_or("").to_string();
    let h = |k: &str| headers.get(k).cloned().unwrap_or_default();
    let entry = format!(
        "{method} {target} auth={} idem={} lock={} release={} filename={}",
        h("authorization"),
        h("idempotency-key"),
        h("i3cm-lock"),
        h("i3cm-lock-release"),
        h("x-filename")
    );
    let hook = st
        .lock()
        .unwrap()
        .before
        .remove(&format!("{method} {path}"));
    if let Some(f) = hook {
        f();
    }
    let (status, out, replay) = {
        let mut s = st.lock().unwrap();
        s.log.push(entry);
        s.bodies.push((format!("{method} {path}"), body.clone()));
        let bearer = h("authorization")
            .strip_prefix("Bearer ")
            .map(str::to_string)
            .unwrap_or_default();
        let refused = if s.revoked.contains(&bearer) {
            Some("auth.revoked_token")
        } else if s.expired.contains(&bearer) {
            Some("auth.expired_token")
        } else if s.unknown.contains(&bearer) {
            Some("auth.invalid_token")
        } else {
            None
        };
        match s
            .raw
            .get(&format!("{method} {path}"))
            .filter(|_| refused.is_none())
        {
            Some((st, b)) => (*st, b.clone(), false),
            None => {
                let (st, b, rp) =
                    handle(&mut s, &method, &target, &path, &body, &h("authorization"));
                (st, b.into_bytes(), rp)
            }
        }
    };
    let reason = if status < 400 { "OK" } else { "ERR" };
    let mut w = c;
    let mut extra = if replay {
        "Idempotent-Replay: true\r\n"
    } else {
        ""
    }
    .to_string();
    // As the core after a start: a tenant still syncing asks to come back.
    if status == 503 && String::from_utf8_lossy(&out).contains("tenant.syncing") {
        extra.push_str("Retry-After: 1\r\n");
    }
    let _ = write!(
        w,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        out.len()
    );
    let _ = w.write_all(&out);
}

fn handle(
    s: &mut State,
    method: &str,
    target: &str,
    path: &str,
    body: &[u8],
    auth: &str,
) -> (u16, String, bool) {
    if let Some(t) = auth.strip_prefix("Bearer ") {
        if s.revoked.contains(t) {
            return (
                401,
                r#"{"error_id":"auth.revoked_token","description":"the token was revoked"}"#.into(),
                false,
            );
        }
        if s.expired.contains(t) {
            return (
                401,
                r#"{"error_id":"auth.expired_token","description":"the token has expired"}"#.into(),
                false,
            );
        }
        if s.unknown.contains(t) {
            return (
                401,
                r#"{"error_id":"auth.invalid_token","description":"unknown token"}"#.into(),
                false,
            );
        }
    }
    if let Some((st, b)) = s
        .queued
        .get_mut(&format!("{method} {path}"))
        .and_then(|q| q.pop_front())
    {
        return (st, b, false);
    }
    if let Some((st, b, rp)) = s.canned.get(&format!("{method} {path}")) {
        return (*st, b.clone(), *rp);
    }
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if method == "POST" && seg.len() == 5 && seg[..2] == ["v1", "modules"] && seg[3] == "ops" {
        let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
        let texts_only = seg[4] == "render"
            && v.get("images")
                .and_then(|i| i.as_array())
                .is_none_or(|i| i.is_empty());
        if let Some(id) = v
            .get("id")
            .and_then(|x| x.as_str())
            .filter(|id| s.frozen.contains(*id) && !texts_only)
        {
            return (
                409,
                format!(
                    r#"{{"error_id":"object.frozen","description":"the object is frozen","params":{{"id":"{id}"}}}}"#
                ),
                false,
            );
        }
    }
    if seg.first() == Some(&"upload") {
        let tok = auth.strip_prefix("Upload ").unwrap_or("");
        if !tok.starts_with("utok_") {
            return (401, r#"{"error_id":"upload.bad_token"}"#.into(), false);
        }
        if !s.tokens.iter().any(|t| t == tok) {
            return (401, r#"{"error_id":"upload.token_expired"}"#.into(), false);
        }
        if seg.get(1) != Some(&"t1") {
            return (401, r#"{"error_id":"upload.wrong_tenant"}"#.into(), false);
        }
    }
    let ticket = |s: &mut State, content: Vec<u8>| {
        s.next += 1;
        let t = format!("tk_{}", s.next);
        let out = format!(
            r#"{{"sha256":"{}","size":{},"ticket":"{t}"}}"#,
            sha(&content),
            content.len()
        );
        s.tickets.insert(t, content);
        (200, out, false)
    };
    match (method, seg.as_slice()) {
        ("POST", ["v1", "upload-tokens"]) => {
            s.next += 1;
            let t = format!("utok_{}", s.next);
            s.tokens.push(t.clone());
            (
                200,
                format!(
                    r#"{{"url":"{}","token":"{t}","expires":"2099-01-01T00:00:00Z"}}"#,
                    s.token_url
                ),
                false,
            )
        }
        ("POST", ["upload", _]) if target.contains("single=1") => ticket(s, body.to_vec()),
        ("POST", ["upload", _, "sessions"]) => {
            s.next += 1;
            let id = format!("s_{}", s.next);
            s.sessions.insert(id.clone(), BTreeMap::new());
            (200, format!(r#"{{"session":"{id}"}}"#), false)
        }
        ("PUT", ["upload", _, "sessions", id, "parts", n]) => {
            if s.puts_ok >= s.fail_put_after {
                return (503, r#"{"error_id":"server.busy"}"#.into(), false);
            }
            s.puts_ok += 1;
            let n: u64 = n.parse().unwrap_or(0);
            match s.sessions.get_mut(*id) {
                Some(u) => {
                    u.insert(n, body.to_vec());
                    (200, format!(r#"{{"part":{n}}}"#), false)
                }
                None => (
                    404,
                    r#"{"error_id":"upload.session_not_found"}"#.into(),
                    false,
                ),
            }
        }
        ("GET", ["upload", _, "sessions", id]) => match s.sessions.get(*id) {
            Some(u) => {
                let parts: Vec<String> = u.keys().map(|n| n.to_string()).collect();
                (
                    200,
                    format!(r#"{{"session":"{id}","parts":[{}]}}"#, parts.join(",")),
                    false,
                )
            }
            None => (
                404,
                r#"{"error_id":"upload.session_not_found"}"#.into(),
                false,
            ),
        },
        ("POST", ["upload", _, "sessions", id, "complete"]) => {
            let Some(u) = s.sessions.get(*id) else {
                return (
                    404,
                    r#"{"error_id":"upload.session_not_found"}"#.into(),
                    false,
                );
            };
            let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let want = v
                .get("parts")
                .and_then(|p| p.as_u64())
                .unwrap_or(u.len() as u64);
            let missing: Vec<String> = (1..=want)
                .filter(|n| !u.contains_key(n))
                .map(|n| n.to_string())
                .collect();
            if !missing.is_empty() {
                return (
                    400,
                    format!(
                        r#"{{"error_id":"upload.incomplete","params":{{"missing":"{}"}}}}"#,
                        missing.join(",")
                    ),
                    false,
                );
            }
            let all: Vec<u8> = u.values().flatten().copied().collect();
            let id = id.to_string();
            s.sessions.remove(&id);
            ticket(s, all)
        }
        ("GET", ["v1", "objects", id]) => (
            200,
            format!(
                r#"{{"id":"{id}","_version":1,"frozen":{}}}"#,
                s.frozen.contains(*id)
            ),
            false,
        ),
        ("POST", ["v1", "objects", id, "content", "ticket"]) => {
            ticket(s, format!("content of {id}").into_bytes())
        }
        _ => (404, r#"{"error_id":"route.not_found"}"#.into(), false),
    }
}

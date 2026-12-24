//! Blocking client for the parts of the API the program uses.

use crate::config::Config;
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

pub struct Api {
    http: reqwest::blocking::Client,
    base: String,
    token: String,
    lang: String,
}

/// An entry of `GET /v1/aspects/{a}/children`.
#[derive(Debug, Clone, Deserialize)]
pub struct Child {
    pub node: String,
    pub file: bool,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default)]
    pub name: String,
    /// Name by the aspect's fallback rule, used when names collide.
    #[serde(rename = "fallbackName")]
    pub fallback_name: Option<String>,
    pub id: Option<String>,
    pub size: Option<u64>,
    #[serde(rename = "changedAt")]
    pub changed_at: Option<String>,
    pub ino: Option<u64>,
}

/// A token for uploads and the last part of its `url` (`/upload/{tenant}`).
pub struct UploadToken {
    token: String,
    tenant: String,
}

/// Why an order failed.
#[derive(Debug)]
pub struct OrderError {
    pub message: String,
    /// It is not known whether the order was written.
    pub uncertain: bool,
}

/// How a message begins when no answer came from the server.
const UNREACHABLE: &str = "server not reachable";

/// A call without a usable answer.
struct Failure {
    message: String,
    /// Status and `error_id` of the answer; none when no answer came.
    status: Option<u16>,
    error_id: Option<String>,
    /// No connection was made, so nothing was sent.
    unsent: bool,
}

impl Failure {
    fn lost(e: reqwest::Error) -> Failure {
        Failure { unsent: e.is_connect(), message: format!("{UNREACHABLE}: {e}"), status: None, error_id: None }
    }

    /// What an answer like this says about an order. After an earlier attempt `lost` its answer, only
    /// a refusal that comes after the server looked up the `Idempotency-Key` says anything about that
    /// attempt.
    fn outcome(&self, lost: bool) -> Outcome {
        let id = self.error_id.as_deref();
        let unknown = match self.status {
            None => lost || !self.unsent,
            // nothing was written, and the server asks to repeat it
            Some(_) if id == Some("order.retry") => return Outcome::Again,
            Some(_) if matches!(id, Some("tenant.busy" | "server.busy")) && !lost => return Outcome::Again,
            Some(_) if matches!(id, Some("tenant.busy" | "server.busy")) => true,
            Some(_) if id == Some("idempotency.in_progress") => true,
            // an internal error may come after the order was written
            Some(500) => true,
            // a gateway in between gave up waiting, or the server was stopped
            Some(s) if id.is_none() && (s >= 500 || s == 408) => true,
            // a server of another version may read the same order differently
            Some(_) if id == Some("idempotency.conflict") => lost,
            Some(s) => lost && (s >= 500 || s == 401 || s == 429 || id.is_none()),
        };
        if unknown { Outcome::Unknown } else { Outcome::Refused }
    }

    /// Whether an upload is worth another attempt: no answer, a passing error of the server or a
    /// gateway, or too many uploads at once.
    fn upload_again(&self) -> bool {
        self.status.is_none_or(|s| s >= 500 || s == 408 || s == 429) || self.error_id.as_deref() == Some("upload.too_many")
    }
}

/// What is known about an order that was not answered with success.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// Nothing was written, and a repeat would change nothing.
    Refused,
    /// Nothing was written; a repeat may go through.
    Again,
    /// It may have been written, or still be running.
    Unknown,
}

/// Seconds between the attempts of an order (a minute in all) and of an upload.
const ORDER_PAUSES: &[u64] = &[1, 2, 4, 8, 15, 15, 15];
const UPLOAD_PAUSES: &[u64] = &[1, 2, 4];
/// No further attempt starts after this time, when the attempts themselves take long.
const REPEAT_BUDGET: Duration = Duration::from_secs(90);

/// The pause before attempt `n` + 2, or `None` when it is time to give up.
fn pause(pauses: &[u64], n: usize, elapsed: Duration) -> Option<Duration> {
    pauses.get(n).map(|s| Duration::from_secs(*s)).filter(|p| elapsed + *p <= REPEAT_BUDGET)
}

/// Waits before the next attempt; false when it is time to give up. The unit tests get two repeats
/// without a pause.
fn wait(pauses: &[u64], n: usize, since: std::time::Instant) -> bool {
    let p = if cfg!(test) { (n < 2).then_some(Duration::ZERO) } else { pause(pauses, n, since.elapsed()) };
    p.inspect(|p| std::thread::sleep(*p)).is_some()
}

/// Longest time for one request, and for one upload (64 MiB over a slow line).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// How long one call keeps repeating while the server answers 503 with `Retry-After`.
const RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

impl Api {
    pub fn new(c: &Config) -> Api {
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("http client");
        Api { http, base: c.server.trim_end_matches('/').to_string(), token: c.token.clone(), lang: c.lang.clone() }
    }

    fn req(&self, m: reqwest::Method, path: &str) -> reqwest::blocking::RequestBuilder {
        self.http
            .request(m, format!("{}/v1{path}", self.base))
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT_LANGUAGE, &self.lang)
    }

    fn send(rb: reqwest::blocking::RequestBuilder) -> Result<reqwest::blocking::Response, String> {
        Self::attempt(rb).map_err(|f| f.message)
    }

    fn attempt(rb: reqwest::blocking::RequestBuilder) -> Result<reqwest::blocking::Response, Failure> {
        // a tenant still brought to the installed module versions answers 503 with Retry-After:
        // repeated after that time, for at most a minute per call (the file system waits instead
        // of failing with an I/O error right after a deploy)
        let start = std::time::Instant::now();
        let mut rb = rb;
        let r = loop {
            let again = rb.try_clone();
            let r = rb.send().map_err(Failure::lost)?;
            let wait = (r.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE)
                .then(|| {
                    r.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok())
                })
                .flatten()
                .map(|s| std::time::Duration::from_secs(s.clamp(1, 30)));
            match (wait, again) {
                (Some(w), Some(next)) if start.elapsed() + w <= RETRY_BUDGET => {
                    std::thread::sleep(w);
                    rb = next;
                }
                _ => break r,
            }
        };
        if r.status().is_success() {
            return Ok(r);
        }
        let status = r.status().as_u16();
        let v: Value = r.json().unwrap_or(Value::Null);
        let mut msg = format!("{} ({status} {})", v["description"].as_str().unwrap_or("error"), v["error_id"].as_str().unwrap_or(""));
        if let Some(s) = v["params"]["supported"].as_array() {
            msg = format!(
                "{} (supported: {})",
                v["description"].as_str().unwrap_or(""),
                s.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")
            );
        }
        Err(Failure { message: msg, status: Some(status), error_id: v["error_id"].as_str().map(String::from), unsent: false })
    }

    pub fn get_json(&self, path: &str, q: &[(&str, &str)]) -> Result<Value, String> {
        Self::send(self.req(reqwest::Method::GET, path).query(q))?.json().map_err(|e| e.to_string())
    }

    pub fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
        Self::send(self.req(reqwest::Method::POST, path).json(body))?.json().map_err(|e| e.to_string())
    }

    /// Run an operation of a module (`POST /v1/modules/{module}/ops/{op}`) with the caller's
    /// token; `idempotency_key` goes as the header `Idempotency-Key`. The answer may carry a
    /// secret (an operation marked `secretResult`): it is handed back, never logged here.
    pub fn op(&self, module: &str, op: &str, params: &Value, idempotency_key: Option<&str>) -> Result<Value, String> {
        let mut rb = self.req(reqwest::Method::POST, &format!("/modules/{module}/ops/{op}")).json(params);
        if let Some(k) = idempotency_key {
            rb = rb.header("Idempotency-Key", k);
        }
        Self::send(rb)?.json().map_err(|e| e.to_string())
    }

    pub fn delete_json(&self, path: &str) -> Result<Value, String> {
        Self::send(self.req(reqwest::Method::DELETE, path))?.json().map_err(|e| e.to_string())
    }

    pub fn get_bytes(&self, path: &str, q: &[(&str, &str)]) -> Result<Vec<u8>, String> {
        Ok(Self::send(self.req(reqwest::Method::GET, path).query(q))?.bytes().map_err(|e| e.to_string())?.to_vec())
    }

    /// Upload the bytes of a file in one request (at most 64 MiB) with an upload token
    /// ([`Api::upload_token`]); the answer is the pickup ticket for a `content` operation. The
    /// server checks the bytes against `sha256` (lowercase hex). Repeated a few times when no answer
    /// comes or the error may pass; each attempt gets a ticket of its own.
    pub fn upload(&self, token: &UploadToken, data: &[u8], media_type: &str, sha256: &str) -> Result<String, String> {
        let start = std::time::Instant::now();
        for n in 0.. {
            // the server of the configuration, not the one in the token's `url`: this program may
            // reach it under another address than the public one
            let rb = self
                .http
                .post(format!("{}/upload/{}", self.base, token.tenant))
                .timeout(UPLOAD_TIMEOUT)
                .query(&[("single", "1"), ("mediaType", media_type), ("sha256", sha256)])
                .header(reqwest::header::AUTHORIZATION, format!("Upload {}", token.token))
                .header(reqwest::header::ACCEPT_LANGUAGE, &self.lang)
                .body(data.to_vec());
            match Self::attempt(rb).and_then(|r| r.json::<Value>().map_err(Failure::lost)) {
                Ok(v) => {
                    return v["ticket"].as_str().map(String::from).ok_or_else(|| "the server answered an upload without a ticket".into());
                }
                Err(f) if f.upload_again() && wait(UPLOAD_PAUSES, n, start) => {}
                Err(f) => return Err(f.message),
            }
        }
        unreachable!("the loop ends with an answer")
    }

    /// One order (`POST /v1/orders`) with a fresh `Idempotency-Key`. While its outcome is not known (no
    /// answer, a gateway or internal error, the first attempt still running) or the server asks to
    /// repeat it (`order.retry`, `tenant.busy`, `server.busy`), it is sent again with the same key, for
    /// about a minute, so it never runs twice.
    pub fn order(&self, ops: &[Value]) -> Result<Value, OrderError> {
        let key = uuid::Uuid::new_v4().to_string();
        let body = json!({ "ops": ops });
        let mut lost = false;
        let mut since = None;
        for n in 0.. {
            let r = Self::attempt(self.req(reqwest::Method::POST, "/orders").header("Idempotency-Key", &key).json(&body));
            let f = match r.and_then(|r| {
                let unread = |e| Failure {
                    unsent: false,
                    message: format!("the answer to the order could not be read: {e}"),
                    status: None,
                    error_id: None,
                };
                r.json().map_err(unread)
            }) {
                Ok(v) => return Ok(v),
                Err(f) => f,
            };
            lost = match f.outcome(lost) {
                Outcome::Refused => return Err(OrderError { message: f.message, uncertain: false }),
                Outcome::Again => false,
                Outcome::Unknown => true,
            };
            if !wait(ORDER_PAUSES, n, *since.get_or_insert_with(std::time::Instant::now)) {
                let message = match (lost, f.error_id.as_deref()) {
                    (false, _) => f.message,
                    (true, Some("idempotency.in_progress")) => {
                        format!("{} (the order is still running; wait before you check or repeat it)", f.message)
                    }
                    (true, _) => format!("{} (the order may have gone through all the same)", f.message),
                };
                return Err(OrderError { message, uncertain: lost });
            }
        }
        unreachable!("the loop ends with an answer")
    }

    /// A token for uploads (`POST /v1/upload-tokens`), good for an hour and any number of files.
    pub fn upload_token(&self) -> Result<UploadToken, String> {
        let v = self.post_json("/upload-tokens", &json!({}))?;
        let tenant = v["url"].as_str().and_then(|u| u.trim_end_matches('/').rsplit('/').next()).filter(|t| !t.is_empty());
        match (v["token"].as_str(), tenant) {
            (Some(token), Some(tenant)) => Ok(UploadToken { token: token.into(), tenant: tenant.into() }),
            _ => Err("the server answered no upload token".into()),
        }
    }

    /// Give up a ticket no order attached. A ticket an order did attach is not touched by this.
    pub fn release_ticket(&self, ticket: &str) -> Result<(), String> {
        self.post_json("/tickets/release", &json!({ "ticket": ticket })).map(|_| ())
    }

    pub fn me(&self) -> Result<Value, String> {
        self.get_json("/me", &[])
    }

    pub fn aspects(&self) -> Result<Vec<Value>, String> {
        Ok(self.get_json("/aspects", &[])?.as_array().cloned().unwrap_or_default())
    }

    /// The complete listing of a node (paged internally).
    pub fn children(&self, aspect: &str, node: &str) -> Result<Vec<Child>, String> {
        let mut all = vec![];
        let mut offset = 0;
        loop {
            let o = offset.to_string();
            let v = self.get_json(&format!("/aspects/{aspect}/children"), &[("node", node), ("offset", &o), ("limit", "1000")])?;
            let page: Vec<Child> = serde_json::from_value(v).map_err(|e| e.to_string())?;
            let n = page.len();
            all.extend(page);
            if n < 1000 {
                return Ok(all);
            }
            offset += 1000;
        }
    }

    pub fn entry(&self, aspect: &str, node: &str, name: &str) -> Result<Child, String> {
        serde_json::from_value(self.get_json(&format!("/aspects/{aspect}/entry"), &[("node", node), ("name", name)])?)
            .map_err(|e| e.to_string())
    }

    pub fn file(&self, aspect: &str, node: &str, name: &str) -> Result<Vec<u8>, String> {
        self.get_bytes(&format!("/aspects/{aspect}/file"), &[("node", node), ("name", name)])
    }

    pub fn index(&self, aspect: &str, node: &str, dir: &str) -> Result<Vec<u8>, String> {
        self.get_bytes(&format!("/aspects/{aspect}/index"), &[("node", node), ("name", dir)])
    }

    fn put(&self, m: reqwest::Method, path: &str, q: &[(&str, &str)], data: Vec<u8>) -> Result<(), String> {
        Self::send(self.req(m, path).query(q).body(data)).map(|_| ())
    }

    /// Replace the content of an object (`PUT /v1/objects/{id}/content`).
    pub fn put_content(&self, id: &str, data: Vec<u8>, media_type: &str, file_name: &str) -> Result<(), String> {
        Self::send(
            self.req(reqwest::Method::PUT, &format!("/objects/{id}/content"))
                .header(reqwest::header::CONTENT_TYPE, media_type)
                .header("X-Filename", file_name)
                .body(data),
        )
        .map(|_| ())
    }

    /// Write a file of a view node (one order on the server).
    pub fn put_file(&self, aspect: &str, node: &str, name: &str, data: Vec<u8>) -> Result<(), String> {
        self.put(reqwest::Method::PUT, &format!("/aspects/{aspect}/file"), &[("node", node), ("name", name)], data)
    }

    /// Write the index of an object node (attributes in the front matter).
    pub fn put_index(&self, aspect: &str, node: &str, data: Vec<u8>) -> Result<(), String> {
        self.put(reqwest::Method::PUT, &format!("/aspects/{aspect}/index"), &[("node", node)], data)
    }

    /// A new file in a folder with `dropType`.
    pub fn drop_file(&self, aspect: &str, folder: &str, name: &str, data: Vec<u8>) -> Result<(), String> {
        self.put(reqwest::Method::POST, &format!("/aspects/{aspect}/drop"), &[("node", folder), ("name", name)], data)
    }

    /// Several files at once: items `{"node", "name"}` or `{"node", "index": true, "name"}`.
    pub fn files(&self, aspect: &str, items: &[Value]) -> Result<Vec<Option<Vec<u8>>>, String> {
        let v = self.post_json(&format!("/aspects/{aspect}/files"), &json!({"items": items}))?;
        Ok(v.as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|x| x["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()))
            .collect())
    }

    pub fn tool(&self, call: &i3cm_tools::Call) -> Result<i3cm_tools::Response, String> {
        let v = self.post_json(&format!("/tools/{}", call.tool.name()), &serde_json::to_value(&call.req).unwrap_or_default())?;
        serde_json::from_value(v).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::*;

    #[test]
    fn what_an_answer_says_about_an_order() {
        use Outcome::*;
        // status, error_id; the outcome for a first attempt, and after an attempt without an answer
        let cases = [
            (None, "", Unknown, Unknown),
            (Some(400), "order.bad_local", Refused, Refused),
            (Some(401), "auth.invalid", Refused, Unknown),
            (Some(403), "", Refused, Unknown),
            (Some(408), "", Unknown, Unknown),
            (Some(409), "lock.held", Refused, Refused),
            (Some(409), "order.retry", Again, Again),
            (Some(409), "tenant.busy", Again, Unknown),
            (Some(409), "server.busy", Again, Unknown),
            (Some(409), "idempotency.in_progress", Unknown, Unknown),
            (Some(409), "idempotency.conflict", Refused, Unknown),
            (Some(413), "", Refused, Unknown),
            (Some(429), "", Refused, Unknown),
            (Some(500), "internal", Unknown, Unknown),
            (Some(502), "", Unknown, Unknown),
            (Some(503), "tenant.syncing", Refused, Unknown),
            (Some(504), "", Unknown, Unknown),
        ];
        for (status, id, first, after) in cases {
            let error_id = (!id.is_empty()).then(|| id.to_string());
            let f = Failure { message: String::new(), status, error_id, unsent: false };
            assert_eq!((f.outcome(false), f.outcome(true)), (first, after), "{status:?} {id}");
        }
        let f = Failure { message: String::new(), status: None, error_id: None, unsent: true };
        assert_eq!((f.outcome(false), f.outcome(true)), (Refused, Unknown), "nothing was sent");
    }

    #[test]
    fn repeats_last_about_a_minute() {
        let mut waited = Duration::ZERO;
        let mut n = 0;
        while let Some(p) = pause(ORDER_PAUSES, n, waited) {
            waited += p;
            n += 1;
        }
        assert_eq!((n, waited), (7, Duration::from_secs(60)), "quick answers");
        // attempts that run into the timeout: the second is the last
        assert!(pause(ORDER_PAUSES, 0, Duration::ZERO).is_some());
        assert_eq!(pause(ORDER_PAUSES, 1, REQUEST_TIMEOUT + Duration::from_secs(1)), None);
    }
}

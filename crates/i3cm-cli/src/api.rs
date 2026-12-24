//! Blocking client for the parts of the API the program uses.

use crate::config::Config;
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};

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

/// How long one call keeps repeating while the server answers 503 with `Retry-After`.
const RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);
/// Conflicts the server asks to repeat (nothing was written): another order changed the same
/// objects at the same moment, or the tenant was briefly busy.
const REPEAT: &[&str] = &["order.retry", "tenant.busy", "server.busy", "tenant.syncing"];
/// Tries of a call answered with such a conflict, the first included.
const REPEAT_TRIES: u32 = 5;

/// Wait before repeat `n` (1, 2, …): 50 ms doubling up to 800 ms, with jitter (half to all of it),
/// so that writers that collided do not collide again.
fn repeat_wait(n: u32) -> std::time::Duration {
    let full = 50u64 << n.saturating_sub(1).min(4);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) as u64;
    std::time::Duration::from_millis(full / 2 + nanos % (full / 2 + 1))
}

/// The message of an error answer.
fn error_message(status: u16, v: &Value) -> String {
    let mut msg = format!("{} ({status} {})", v["description"].as_str().unwrap_or("error"), v["error_id"].as_str().unwrap_or(""));
    if let Some(s) = v["params"]["supported"].as_array() {
        msg = format!(
            "{} (supported: {})",
            v["description"].as_str().unwrap_or(""),
            s.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")
        );
    }
    msg
}

impl Api {
    pub fn new(c: &Config) -> Api {
        let http = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(120)).build().expect("http client");
        Api { http, base: c.server.trim_end_matches('/').to_string(), token: c.token.clone(), lang: c.lang.clone() }
    }

    fn req(&self, m: reqwest::Method, path: &str) -> reqwest::blocking::RequestBuilder {
        self.http
            .request(m, format!("{}/v1{path}", self.base))
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT_LANGUAGE, &self.lang)
    }

    fn send(rb: reqwest::blocking::RequestBuilder) -> Result<reqwest::blocking::Response, String> {
        // a tenant still brought to the installed module versions answers 503 with Retry-After:
        // repeated after that time, for at most a minute per call (the file system waits instead
        // of failing with an I/O error right after a deploy)
        // a conflict the server asks to repeat (`order.retry`) is repeated a few times
        let start = std::time::Instant::now();
        let mut rb = rb;
        let mut repeats = 0;
        let r = loop {
            let again = rb.try_clone();
            let r = rb.send().map_err(|e| format!("server not reachable: {e}"))?;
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
                (None, Some(next)) if r.status() == reqwest::StatusCode::CONFLICT && repeats + 1 < REPEAT_TRIES => {
                    let status = r.status().as_u16();
                    let v: Value = r.json().unwrap_or(Value::Null);
                    if !REPEAT.contains(&v["error_id"].as_str().unwrap_or_default()) {
                        return Err(error_message(status, &v));
                    }
                    repeats += 1;
                    std::thread::sleep(repeat_wait(repeats));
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
        Err(error_message(status, &v))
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

    /// The content of an object (`GET /v1/objects/{id}/content`).
    pub fn content(&self, id: &str) -> Result<Vec<u8>, String> {
        self.get_bytes(&format!("/objects/{id}/content"), &[])
    }

    /// The media type of an object's content, if it has one.
    pub fn content_type(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.get_json(&format!("/objects/{id}"), &[])?["content"]["mediaType"].as_str().map(String::from))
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
    /// Returns the id of the object made from the file: `created["drop0"]`, the name the server
    /// gives the one item of a drop (other objects the order creates, through hooks, stand beside
    /// it). None if the answer does not name it.
    pub fn drop_file(&self, aspect: &str, folder: &str, name: &str, data: Vec<u8>) -> Result<Option<String>, String> {
        let r = Self::send(
            self.req(reqwest::Method::POST, &format!("/aspects/{aspect}/drop")).query(&[("node", folder), ("name", name)]).body(data),
        )?;
        let v: Value = r.json().unwrap_or_default();
        Ok(v["created"]["drop0"].as_str().map(String::from))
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
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    /// A server that answers the given (status, body) pairs in turn, one connection each, and
    /// counts the requests.
    fn serve(answers: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<usize>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            let mut n = 0;
            for (status, body) in answers {
                let (s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s);
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut b = vec![0; len];
                r.read_exact(&mut b).unwrap();
                n += 1;
                let mut s = r.into_inner();
                write!(
                    s,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            n
        });
        (url, t)
    }

    fn api(url: &str) -> Api {
        Api::new(&Config { server: url.into(), tenant: "t".into(), token: "x".into(), lang: "en".into() })
    }

    #[test]
    fn a_conflict_the_server_asks_to_repeat_is_repeated() {
        let retry = r#"{"error_id":"order.retry","description":"another order is changing the same objects"}"#;
        // a hook's object comes first (in name order, too): the dropped file's is drop0
        let ok =
            r#"{"txn":1,"created":{"dms-rr-1":"0a0a0a0a-1111-4222-8333-944455556666","drop0":"6f1c3c8e-1111-4222-8333-944455556666"}}"#;
        let (url, t) = serve(vec![(409, retry), (409, retry), (200, ok)]);
        let id = api(&url).drop_file("a", "f:x:y", "p.txt", b"eins".to_vec()).unwrap();
        assert_eq!(id.as_deref(), Some("6f1c3c8e-1111-4222-8333-944455556666"));
        assert_eq!(t.join().unwrap(), 3);
    }

    #[test]
    fn a_drop_without_drop0_names_no_object() {
        let (url, t) = serve(vec![(200, r#"{"txn":1,"created":{"dms-rr-1":"0a0a0a0a-1111-4222-8333-944455556666"}}"#)]);
        assert_eq!(api(&url).drop_file("a", "f:x:y", "p.txt", vec![]).unwrap(), None);
        assert_eq!(t.join().unwrap(), 1);
    }

    #[test]
    fn repeats_end_and_other_conflicts_are_not_repeated() {
        let retry = r#"{"error_id":"order.retry","description":"busy"}"#;
        let (url, t) = serve(vec![(409, retry); REPEAT_TRIES as usize]);
        let e = api(&url).drop_file("a", "f:x:y", "p.txt", vec![]).unwrap_err();
        assert!(e.contains("order.retry"), "{e}");
        assert_eq!(t.join().unwrap(), REPEAT_TRIES as usize);
        let (url, t) = serve(vec![(409, r#"{"error_id":"version.changed","description":"changed"}"#)]);
        assert!(api(&url).drop_file("a", "f:x:y", "p.txt", vec![]).unwrap_err().contains("version.changed"));
        assert_eq!(t.join().unwrap(), 1);
    }

    #[test]
    fn repeat_waits_grow_and_stay_short() {
        for n in 1..10 {
            let w = repeat_wait(n).as_millis() as u64;
            let full = 50u64 << (n - 1).min(4);
            assert!(w >= full / 2 && w <= full, "{n}: {w}");
        }
    }
}

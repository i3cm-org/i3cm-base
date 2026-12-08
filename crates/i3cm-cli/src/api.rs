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

impl Api {
    pub fn new(c: &Config) -> Api {
        let http = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("http client");
        Api {
            http,
            base: c.server.trim_end_matches('/').to_string(),
            token: c.token.clone(),
            lang: c.lang.clone(),
        }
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
        let start = std::time::Instant::now();
        let mut rb = rb;
        let r = loop {
            let again = rb.try_clone();
            let r = rb
                .send()
                .map_err(|e| format!("server not reachable: {e}"))?;
            let wait = (r.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE)
                .then(|| {
                    r.headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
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
        let mut msg = format!(
            "{} ({status} {})",
            v["description"].as_str().unwrap_or("error"),
            v["error_id"].as_str().unwrap_or("")
        );
        if let Some(s) = v["params"]["supported"].as_array() {
            msg = format!(
                "{} (supported: {})",
                v["description"].as_str().unwrap_or(""),
                s.iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        Err(msg)
    }

    pub fn get_json(&self, path: &str, q: &[(&str, &str)]) -> Result<Value, String> {
        Self::send(self.req(reqwest::Method::GET, path).query(q))?
            .json()
            .map_err(|e| e.to_string())
    }

    pub fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
        Self::send(self.req(reqwest::Method::POST, path).json(body))?
            .json()
            .map_err(|e| e.to_string())
    }

    pub fn delete_json(&self, path: &str) -> Result<Value, String> {
        Self::send(self.req(reqwest::Method::DELETE, path))?
            .json()
            .map_err(|e| e.to_string())
    }

    pub fn get_bytes(&self, path: &str, q: &[(&str, &str)]) -> Result<Vec<u8>, String> {
        Ok(Self::send(self.req(reqwest::Method::GET, path).query(q))?
            .bytes()
            .map_err(|e| e.to_string())?
            .to_vec())
    }

    pub fn me(&self) -> Result<Value, String> {
        self.get_json("/me", &[])
    }

    pub fn aspects(&self) -> Result<Vec<Value>, String> {
        Ok(self
            .get_json("/aspects", &[])?
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// The complete listing of a node (paged internally).
    pub fn children(&self, aspect: &str, node: &str) -> Result<Vec<Child>, String> {
        let mut all = vec![];
        let mut offset = 0;
        loop {
            let o = offset.to_string();
            let v = self.get_json(
                &format!("/aspects/{aspect}/children"),
                &[("node", node), ("offset", &o), ("limit", "1000")],
            )?;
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
        serde_json::from_value(self.get_json(
            &format!("/aspects/{aspect}/entry"),
            &[("node", node), ("name", name)],
        )?)
        .map_err(|e| e.to_string())
    }

    pub fn file(&self, aspect: &str, node: &str, name: &str) -> Result<Vec<u8>, String> {
        self.get_bytes(
            &format!("/aspects/{aspect}/file"),
            &[("node", node), ("name", name)],
        )
    }

    pub fn index(&self, aspect: &str, node: &str, dir: &str) -> Result<Vec<u8>, String> {
        self.get_bytes(
            &format!("/aspects/{aspect}/index"),
            &[("node", node), ("name", dir)],
        )
    }

    fn put(
        &self,
        m: reqwest::Method,
        path: &str,
        q: &[(&str, &str)],
        data: Vec<u8>,
    ) -> Result<(), String> {
        Self::send(self.req(m, path).query(q).body(data)).map(|_| ())
    }

    /// Replace the content of an object (`PUT /v1/objects/{id}/content`).
    pub fn put_content(
        &self,
        id: &str,
        data: Vec<u8>,
        media_type: &str,
        file_name: &str,
    ) -> Result<(), String> {
        Self::send(
            self.req(reqwest::Method::PUT, &format!("/objects/{id}/content"))
                .header(reqwest::header::CONTENT_TYPE, media_type)
                .header("X-Filename", file_name)
                .body(data),
        )
        .map(|_| ())
    }

    /// Write a file of a view node (one order on the server).
    pub fn put_file(
        &self,
        aspect: &str,
        node: &str,
        name: &str,
        data: Vec<u8>,
    ) -> Result<(), String> {
        self.put(
            reqwest::Method::PUT,
            &format!("/aspects/{aspect}/file"),
            &[("node", node), ("name", name)],
            data,
        )
    }

    /// Write the index of an object node (attributes in the front matter).
    pub fn put_index(&self, aspect: &str, node: &str, data: Vec<u8>) -> Result<(), String> {
        self.put(
            reqwest::Method::PUT,
            &format!("/aspects/{aspect}/index"),
            &[("node", node)],
            data,
        )
    }

    /// A new file in a folder with `dropType`.
    pub fn drop_file(
        &self,
        aspect: &str,
        folder: &str,
        name: &str,
        data: Vec<u8>,
    ) -> Result<(), String> {
        self.put(
            reqwest::Method::POST,
            &format!("/aspects/{aspect}/drop"),
            &[("node", folder), ("name", name)],
            data,
        )
    }

    /// Several files at once: items `{"node", "name"}` or `{"node", "index": true, "name"}`.
    pub fn files(&self, aspect: &str, items: &[Value]) -> Result<Vec<Option<Vec<u8>>>, String> {
        let v = self.post_json(
            &format!("/aspects/{aspect}/files"),
            &json!({"items": items}),
        )?;
        Ok(v.as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|x| {
                x["data"]
                    .as_str()
                    .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
            })
            .collect())
    }

    pub fn tool(&self, call: &i3cm_tools::Call) -> Result<i3cm_tools::Response, String> {
        let v = self.post_json(
            &format!("/tools/{}", call.tool.name()),
            &serde_json::to_value(&call.req).unwrap_or_default(),
        )?;
        serde_json::from_value(v).map_err(|e| e.to_string())
    }
}

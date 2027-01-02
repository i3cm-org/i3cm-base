//! i3cm-client: Rust client for the i3cm REST API.
//!
//! ```no_run
//! # async fn demo() -> Result<(), i3cm_client::ClientError> {
//! use i3cm_client::{Client, Order};
//! use serde_json::json;
//! let c = Client::new("http://localhost:8480", "bt_...");
//! let rooms = c.rooms().await?;
//! let mut o = Order::new();
//! o.create("p", Some(rooms["root"]), json!({"base:Person": {"lastName": "Muster"}}));
//! let res = c.order(&o).await?;
//! let person = c.get_object(res.created["p"], None).await?;
//! # Ok(()) }
//! ```

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// How long one call keeps repeating while the server answers 503 with `Retry-After` (a tenant
/// still brought to the installed module versions after a deploy).
pub const RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

/// Sending with repetition: a 503 with `Retry-After` is repeated after the time it names (at most
/// [`RETRY_BUDGET`] per call); a request whose body cannot be repeated (a stream) is sent once.
trait SendRetry {
    async fn send_retry(self) -> std::result::Result<reqwest::Response, reqwest::Error>;
}

impl SendRetry for reqwest::RequestBuilder {
    async fn send_retry(self) -> std::result::Result<reqwest::Response, reqwest::Error> {
        let start = std::time::Instant::now();
        let mut rb = self;
        loop {
            let again = rb.try_clone();
            let resp = rb.send().await?;
            let wait = (resp.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE)
                .then(|| {
                    resp.headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
                })
                .flatten()
                .map(|s| std::time::Duration::from_secs(s.clamp(1, 30)));
            match (wait, again) {
                (Some(w), Some(next)) if start.elapsed() + w <= RETRY_BUDGET => {
                    tokio::time::sleep(w).await;
                    rb = next;
                }
                _ => return Ok(resp),
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("{status} {error_id}: {description} {params}")]
    Api { status: u16, error_id: String, description: String, params: Value },
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
}

impl ClientError {
    pub fn error_id(&self) -> Option<&str> {
        match self {
            ClientError::Api { error_id, .. } => Some(error_id),
            _ => None,
        }
    }
    pub fn status(&self) -> Option<u16> {
        match self {
            ClientError::Api { status, .. } => Some(*status),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, ClientError>;

/// An order: operations executed together in one transaction.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Order {
    pub dry_run: bool,
    pub ops: Vec<Value>,
    /// Expected version per object: the order is refused with `version.changed` if one differs.
    #[serde(rename = "expectVersions", skip_serializing_if = "BTreeMap::is_empty")]
    pub expect_versions: BTreeMap<String, i64>,
}

/// Turn an object id or local reference into the string form used in orders.
pub trait IdRef {
    fn id_ref(&self) -> String;
}
impl IdRef for Uuid {
    fn id_ref(&self) -> String {
        self.to_string()
    }
}
impl IdRef for &str {
    fn id_ref(&self) -> String {
        self.to_string()
    }
}
impl IdRef for String {
    fn id_ref(&self) -> String {
        self.clone()
    }
}

impl Order {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn dry_run(mut self) -> Self {
        self.dry_run = true;
        self
    }
    /// `types`: `{"ns:Type": {attributes...}, ...}`
    pub fn create(&mut self, local: &str, room: Option<Uuid>, types: Value) -> &mut Self {
        self.ops.push(json!({"op": "create", "ref": local, "room": room.map(|r| r.to_string()), "types": types}));
        self
    }
    pub fn update(&mut self, id: impl IdRef, types: Value) -> &mut Self {
        self.ops.push(json!({"op": "update", "id": id.id_ref(), "types": types}));
        self
    }
    pub fn attach(&mut self, id: impl IdRef, type_name: &str, values: Value) -> &mut Self {
        self.ops.push(json!({"op": "attach", "id": id.id_ref(), "type": type_name, "values": values}));
        self
    }
    pub fn detach(&mut self, id: impl IdRef, type_name: &str) -> &mut Self {
        self.ops.push(json!({"op": "detach", "id": id.id_ref(), "type": type_name}));
        self
    }
    pub fn delete(&mut self, id: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "delete", "id": id.id_ref()}));
        self
    }
    pub fn move_to(&mut self, id: impl IdRef, room: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "move", "id": id.id_ref(), "room": room.id_ref()}));
        self
    }
    pub fn link(&mut self, reference: &str, from: impl IdRef, to: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "link", "reference": reference, "from": from.id_ref(), "to": to.id_ref()}));
        self
    }
    /// A link that first ends the links at a full end (an end whose maximum is reached), as
    /// `unlink` would end them, in the same step: moves a part whose only room comes from its
    /// whole to another whole.
    pub fn link_replace(&mut self, reference: &str, from: impl IdRef, to: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "link", "reference": reference, "from": from.id_ref(), "to": to.id_ref(), "replace": true}));
        self
    }
    pub fn unlink(&mut self, reference: &str, link: Uuid) -> &mut Self {
        self.ops.push(json!({"op": "unlink", "reference": reference, "id": link}));
        self
    }
    /// New content of an object, in the same order as structure changes.
    pub fn content(&mut self, id: impl IdRef, data: &[u8], media_type: &str, filename: Option<&str>) -> &mut Self {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        self.ops.push(json!({"op": "content", "id": id.id_ref(), "mediaType": media_type, "filename": filename, "base64": b64}));
        self
    }
    /// New content of an object from a pickup ticket (`Client::upload`).
    pub fn content_ticket(&mut self, id: impl IdRef, ticket: &str, media_type: &str, filename: Option<&str>) -> &mut Self {
        self.ops.push(json!({"op": "content", "id": id.id_ref(), "mediaType": media_type, "filename": filename, "ticket": ticket}));
        self
    }

    /// The older name of `content_ticket`.
    pub fn content_upload(&mut self, id: impl IdRef, ticket: &str, media_type: &str, filename: Option<&str>) -> &mut Self {
        self.ops.push(json!({"op": "content", "id": id.id_ref(), "mediaType": media_type, "filename": filename, "ticket": ticket}));
        self
    }
    /// New version of a text of an object.
    pub fn text(&mut self, id: impl IdRef, text_type: &str, content: &str) -> &mut Self {
        self.ops.push(json!({"op": "text", "id": id.id_ref(), "textType": text_type, "content": content}));
        self
    }
    /// End a text of an object (no current version afterwards, the history stays).
    pub fn end_text(&mut self, id: impl IdRef, text_type: &str) -> &mut Self {
        self.ops.push(json!({"op": "text", "id": id.id_ref(), "textType": text_type, "content": null}));
        self
    }
    /// Clone object `id` (with its parts) into `room` (none: the root room), named `local` in
    /// the operations after it.
    pub fn clone_object(&mut self, local: &str, id: impl IdRef, room: Option<Uuid>) -> &mut Self {
        let mut op = json!({"op": "clone", "ref": local, "id": id.id_ref()});
        if let Some(r) = room {
            op["room"] = json!(r);
        }
        self.ops.push(op);
        self
    }
    /// Freeze the object with its parts at the end of the order.
    pub fn freeze(&mut self, id: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "freeze", "id": id.id_ref()}));
        self
    }
    /// Seat `holder` (an account or a group) on seat `seat` of room `room`.
    pub fn seat(&mut self, room: impl IdRef, seat: &str, holder: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "seat", "room": room.id_ref(), "seat": seat, "holder": holder.id_ref()}));
        self
    }
    /// Take `holder` off seat `seat` of room `room`.
    pub fn unseat(&mut self, room: impl IdRef, seat: &str, holder: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "unseat", "room": room.id_ref(), "seat": seat, "holder": holder.id_ref()}));
        self
    }
    /// Make group `group`, lying in room `room`, the seat group of seat `seat` (module code of the
    /// room kind's module only).
    pub fn adopt(&mut self, room: impl IdRef, seat: &str, group: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "adopt", "room": room.id_ref(), "seat": seat, "group": group.id_ref()}));
        self
    }
    /// Hide the object (with its parts): only a caller with the right `hide` reads it then.
    pub fn hide(&mut self, id: impl IdRef, reason: Option<&str>) -> &mut Self {
        let mut op = json!({"op": "hide", "id": id.id_ref()});
        if let Some(r) = reason {
            op["reason"] = json!(r);
        }
        self.ops.push(op);
        self
    }
    /// Show a hidden object again.
    pub fn unhide(&mut self, id: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "unhide", "id": id.id_ref()}));
        self
    }
    /// Protect room `room` against writing: a path through it grants only reading, earlier
    /// versions and derived texts until the protection is lifted.
    pub fn protect(&mut self, room: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "protect", "room": room.id_ref()}));
        self
    }
    /// Lift the protection of room `room`.
    pub fn unprotect(&mut self, room: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "unprotect", "room": room.id_ref()}));
        self
    }
    /// Hold the object until the order ends, without writing it (serializes orders on it).
    pub fn hold(&mut self, id: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "hold", "id": id.id_ref()}));
        self
    }
    /// Put the object into one more room.
    pub fn place(&mut self, id: impl IdRef, room: impl IdRef) -> &mut Self {
        self.ops.push(json!({"op": "place", "id": id.id_ref(), "room": room.id_ref()}));
        self
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct OrderResult {
    pub txn: i64,
    pub dry_run: bool,
    pub created: BTreeMap<String, Uuid>,
    pub links: Vec<Uuid>,
    #[serde(default)]
    pub warnings: Vec<Value>,
    /// What each clone of the order reports, by its `ref` (0.13).
    #[serde(default)]
    pub cloned: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Shown {
    #[serde(rename = "type")]
    pub type_name: String,
    pub implied: bool,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "displayDescription")]
    pub display_description: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Part {
    #[serde(rename = "type")]
    pub type_name: String,
    pub attributes: Map<String, Value>,
}

/// A room an object lies in and the origin of that placement (`own` or `whole`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Placement {
    pub room: Uuid,
    pub origin: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ObjectView {
    pub id: Uuid,
    /// The first of `rooms`; none when the reader may read none of the object's rooms (0.12).
    #[serde(default)]
    pub room: Option<Uuid>,
    /// Every room the object lies in that the reader may read (0.12).
    #[serde(default)]
    pub rooms: Vec<Uuid>,
    /// Per readable room, why the object lies there: `own` or `whole` (0.12.2).
    #[serde(default)]
    pub placements: Vec<Placement>,
    pub deleted: bool,
    pub created_by: Option<Uuid>,
    pub created_at: String,
    pub types: Vec<Shown>,
    pub parts: Vec<Part>,
    pub content: Option<Value>,
    pub texts: Vec<String>,
    #[serde(rename = "_version", default)]
    pub version: i64,
    /// Frozen: its data stay as they are (derived texts excepted; 0.12).
    #[serde(default)]
    pub frozen: bool,
    #[serde(rename = "frozenVersion", default)]
    pub frozen_version: Option<i64>,
    /// Hidden: `{at, by, onBehalfOf, reason}`, `inheritedFrom` for a part hidden through its
    /// whole (0.12.2; only a reader with the right `hide` sees a hidden object).
    #[serde(default)]
    pub hidden: Option<Value>,
    /// What the reader may do with the object now (`GET /v1/objects/{id}` without `at`; 0.13):
    /// none from older kernels and in lists, where it is unknown.
    #[serde(rename = "_may", default)]
    pub may: Option<May>,
    /// The protected room that keeps the object from being written, whoever reads it (current
    /// state only; 0.13, feature `object-protected-by`): none when it is not write-protected.
    #[serde(rename = "protectedBy", default)]
    pub protected_by: Option<Uuid>,
}

/// `_may` of an object: whether the reader may write, delete and freeze it now, and write its
/// content (an office edit session); on a frozen object all false but `delete` (a frozen object
/// may be deleted as a whole).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct May {
    pub write: bool,
    pub delete: bool,
    pub freeze: bool,
    /// None from a kernel that does not send it (unknown).
    #[serde(default)]
    pub content: Option<bool>,
    /// May clone it (readable and no type that cannot be cloned); none from a kernel before 0.13.
    #[serde(default)]
    pub clone: Option<bool>,
    /// Per explicit type the reader can see: may it write that type part now; none from a
    /// kernel that does not send it.
    #[serde(rename = "writeTypes", default)]
    pub write_types: Option<std::collections::BTreeMap<String, bool>>,
}

impl ObjectView {
    /// Attribute value from any readable part.
    pub fn attr(&self, name: &str) -> Option<&Value> {
        self.parts.iter().find_map(|p| p.attributes.get(name))
    }
    pub fn has_type(&self, t: &str) -> bool {
        self.types.iter().any(|x| x.type_name == t)
    }
    pub fn display_name(&self, t: &str) -> Option<&str> {
        self.types.iter().find(|x| x.type_name == t).map(|x| x.display_name.as_str())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Summary {
    pub id: Uuid,
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub types: Vec<String>,
    pub link: Option<Uuid>,
    pub value: Option<Value>,
    /// The version the entry shows the object in (a datum end of a frozen object, or an end
    /// read at a version).
    #[serde(default)]
    pub at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Version {
    pub version: i64,
    pub at: String,
    #[serde(default)]
    pub account: Option<Uuid>,
    /// What changed: `created`, `state`, `attributes`, `type`, `content`, `text`, `reference`,
    /// or `hidden` for a change the caller may not see in detail.
    #[serde(default)]
    pub kinds: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupCount {
    pub key: String,
    pub count: i64,
}

/// Filter for listing objects of a type by one of its own attributes.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ListQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eq: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub desc: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Uuid>,
    /// A filter in the filter language (`active = true`, `@ns:name`).
    #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
    pub where_: Option<String>,
    /// The search slot: only objects the full-text search finds with these words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// With `q`: the last word also matches as the start of a word.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub prefix: bool,
    /// `Some(false)`: seat groups are left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seats: Option<bool>,
}

/// A node of an aspect tree.
#[derive(Debug, Clone, Deserialize)]
pub struct AspectNode {
    pub node: String,
    /// A file (bytes) instead of a node (index and children).
    pub file: bool,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "displayDescription", default)]
    pub display_description: String,
    pub count: Option<i64>,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub id: Option<Uuid>,
    /// Name in paths (FUSE, tools).
    #[serde(default)]
    pub name: String,
    /// Name in paths by the aspect's fallback rule, used when names collide.
    #[serde(rename = "fallbackName", default)]
    pub fallback_name: Option<String>,
    /// Name in paths with collisions resolved as FUSE shows the entry (`Plan ~2`; 0.12.2).
    #[serde(rename = "pathName", default)]
    pub path_name: Option<String>,
    /// Bytes of the file; for a node: of its index.
    pub size: Option<u64>,
    #[serde(rename = "changedAt")]
    pub changed_at: Option<String>,
    pub ino: Option<u64>,
}

/// A full-text search (`GET /v1/search`); only `q` is needed.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SearchQuery {
    pub q: String,
    /// Types, comma separated (supertypes stand for their subtypes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<String>,
    /// Only objects placed in this room or below.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<Uuid>,
    /// A filter over the attributes of the types in `types`.
    #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
    pub where_: Option<String>,
    /// One configuration instead of all of the tenant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    /// The marker of the next page from the previous answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// The last word matches as a word start.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub prefix: bool,
    /// Also types without a default view (they do not count otherwise).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    /// `declared`: the hits' default views without view providers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub views: Option<String>,
}

/// The answer of a search: the JSON body (`hits`, `total` or `totalAtLeast`, `ranked`,
/// `complete`, …) and the marker of the next page (`I3cm-Next`).
#[derive(Debug, Clone)]
pub struct SearchPage {
    pub body: Value,
    pub next: Option<String>,
}

/// An issued token (the secret is shown once).
#[derive(Debug, Clone, Deserialize)]
pub struct IssuedToken {
    pub id: Uuid,
    pub token: String,
    #[serde(rename = "expiresAt")]
    pub expires_at: Option<String>,
}

/// A token as listed (without secret).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    pub id: Uuid,
    pub account: Uuid,
    pub label: Option<String>,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used: Option<String>,
    /// `bearer` or `device`.
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
    lang: Option<String>,
}

impl Client {
    /// The server address this client talks to (without `/v1`).
    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// The token this client sends.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// POST a JSON body to a path under `/v1`, answer as JSON.
    pub async fn post_value(&self, path: &str, body: &Value) -> Result<Value> {
        self.post(path, body).await
    }

    /// GET with query parameters, answer as JSON.
    pub async fn get_q_value(&self, path: &str, q: &[(&str, &str)]) -> Result<Value> {
        self.get_q(path, &q).await
    }

    pub fn new(base: &str, token: &str) -> Client {
        let http = reqwest::Client::builder().pool_max_idle_per_host(64).build().expect("http client");
        Client { http, base: base.trim_end_matches('/').to_string(), token: token.to_string(), lang: None }
    }

    /// Same server, other token (shares the connection pool).
    pub fn with_token(&self, token: &str) -> Client {
        Client { token: token.to_string(), ..self.clone() }
    }

    pub fn with_lang(mut self, lang: &str) -> Client {
        self.lang = Some(lang.to_string());
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}/v1{}", self.base, path)
    }

    fn req(&self, m: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut r = self.http.request(m, self.url(path)).bearer_auth(&self.token);
        if let Some(l) = &self.lang {
            r = r.header(reqwest::header::ACCEPT_LANGUAGE, l);
        }
        r
    }

    async fn check(resp: reqwest::Response) -> Result<reqwest::Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        Err(ClientError::Api {
            status,
            error_id: body["error_id"].as_str().unwrap_or("unknown").to_string(),
            description: body["description"].as_str().unwrap_or("").to_string(),
            params: body["params"].clone(),
        })
    }

    async fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        Ok(Self::check(self.req(reqwest::Method::GET, path).send_retry().await?).await?.json().await?)
    }

    async fn get_q<T: for<'de> Deserialize<'de>, Q: Serialize>(&self, path: &str, q: &Q) -> Result<T> {
        Ok(Self::check(self.req(reqwest::Method::GET, path).query(q).send_retry().await?).await?.json().await?)
    }

    async fn post<T: for<'de> Deserialize<'de>>(&self, path: &str, body: &Value) -> Result<T> {
        Ok(Self::check(self.req(reqwest::Method::POST, path).json(body).send_retry().await?).await?.json().await?)
    }

    /// Full-text search over the objects the caller may read, best first.
    pub async fn search(&self, q: &SearchQuery) -> Result<SearchPage> {
        let resp = Self::check(self.req(reqwest::Method::GET, "/search").query(q).send_retry().await?).await?;
        let next = resp.headers().get("i3cm-next").and_then(|v| v.to_str().ok()).map(str::to_string);
        Ok(SearchPage { body: resp.json().await?, next })
    }

    /// The default views of objects (at most 200), in the order asked: `{"objects": [{"id",
    /// "entries"}], "missing": [ids]}`; `all` adds the types without a default view, `aspect`
    /// takes the texts and icons of that view.
    pub async fn default_views(&self, ids: &[Uuid], all: bool, aspect: Option<&str>) -> Result<Value> {
        let mut body = serde_json::json!({ "ids": ids, "all": all });
        if let Some(a) = aspect {
            body["aspect"] = Value::String(a.to_string());
        }
        self.post("/objects/default-views", &body).await
    }

    /// Set the search configurations of the tenant (tenant administrators); the index is rebuilt.
    pub async fn set_search_configs(&self, configs: &[&str]) -> Result<Value> {
        Ok(Self::check(
            self.req(reqwest::Method::PUT, "/tenant/search-configs").json(&serde_json::json!({ "configs": configs })).send_retry().await?,
        )
        .await?
        .json()
        .await?)
    }

    /// Send an order with a fresh `Idempotency-Key` (a retry after a network error does not
    /// write twice when it reuses the key: see `order_with_key`).
    pub async fn order(&self, o: &Order) -> Result<OrderResult> {
        self.order_with_key(o, &Uuid::new_v4().to_string()).await
    }

    /// Send an order with the given `Idempotency-Key`.
    pub async fn order_with_key(&self, o: &Order, key: &str) -> Result<OrderResult> {
        let r = self.req(reqwest::Method::POST, "/orders").header("idempotency-key", key).json(&serde_json::to_value(o).unwrap());
        Ok(Self::check(r.send_retry().await?).await?.json().await?)
    }

    /// Read an object with its version (for [`Client::save`]).
    pub async fn get_versioned(&self, id: Uuid) -> Result<i3cm_sdk::Versioned> {
        let v: Value = self.get(&format!("/objects/{id}")).await?;
        i3cm_sdk::Versioned::from_json(v).ok_or_else(|| ClientError::Api {
            status: 200,
            error_id: "client.no_version".into(),
            description: "object without _id/_version".into(),
            params: Value::Null,
        })
    }

    /// Write `types` (as in an `update` operation) against the version that was read: written
    /// (the new version), or the conflict with the current state. Other errors stay errors.
    pub async fn save(&self, obj: &i3cm_sdk::Versioned, types: Value) -> Result<i3cm_sdk::Saved<i64>> {
        let mut o = Order::new();
        o.update(obj.id.as_str(), types);
        o.expect_versions.insert(obj.id.clone(), obj.version);
        match self.order(&o).await {
            Ok(r) => Ok(i3cm_sdk::Saved::Saved(r.txn)),
            Err(ClientError::Api { error_id, params, .. }) if error_id == "version.changed" => {
                i3cm_sdk::conflict_of_error(&json!({"error_id": error_id, "params": params})).map(i3cm_sdk::Saved::Conflict).ok_or_else(
                    || ClientError::Api {
                        status: 409,
                        error_id: "version.changed".into(),
                        description: "conflict without versions".into(),
                        params: Value::Null,
                    },
                )
            }
            Err(e) => Err(e),
        }
    }

    /// An upload token: `{"url", "token", "expires"}`.
    pub async fn upload_token(&self) -> Result<Value> {
        self.post("/upload-tokens", &json!({})).await
    }

    fn upload_req(&self, m: reqwest::Method, url: &str, token: &str) -> reqwest::RequestBuilder {
        self.http.request(m, url).header(reqwest::header::AUTHORIZATION, format!("Upload {token}"))
    }

    /// Upload bytes and return the pickup ticket: one request up to 8 MiB, a session in parts of
    /// 8 MiB above. Attach the ticket with `Order::content_ticket`.
    pub async fn upload(&self, data: &[u8]) -> Result<String> {
        Ok(self.upload_with(data, None, None).await?["ticket"].as_str().unwrap_or_default().to_string())
    }

    /// Upload bytes with media type and filename; answers `{"sha256", "size", "ticket"}`.
    pub async fn upload_with(&self, data: &[u8], media_type: Option<&str>, filename: Option<&str>) -> Result<Value> {
        const PART: usize = 8 << 20;
        let t = self.upload_token().await?;
        let (url, token) = (t["url"].as_str().unwrap_or_default().to_string(), t["token"].as_str().unwrap_or_default().to_string());
        let name = filename.map(|f| {
            f.bytes()
                .map(|b| if b.is_ascii_alphanumeric() || b".-_ ".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
                .collect::<String>()
        });
        if data.len() <= PART {
            let mut q = vec![("single", "1".to_string())];
            if let Some(m) = media_type {
                q.push(("mediaType", m.to_string()));
            }
            let mut r = self.upload_req(reqwest::Method::POST, &url, &token).query(&q).body(data.to_vec());
            if let Some(n) = &name {
                r = r.header("x-filename", n);
            }
            return Ok(Self::check(r.send_retry().await?).await?.json().await?);
        }
        let s: Value = Self::check(self.upload_req(reqwest::Method::POST, &format!("{url}/sessions"), &token).send_retry().await?)
            .await?
            .json()
            .await?;
        let sid = s["id"].as_str().unwrap_or_default().to_string();
        for (i, chunk) in data.chunks(PART).enumerate() {
            Self::check(
                self.upload_req(reqwest::Method::PUT, &format!("{url}/sessions/{sid}/parts/{}", i + 1), &token)
                    .body(chunk.to_vec())
                    .send_retry()
                    .await?,
            )
            .await?;
        }
        let mut r = self
            .upload_req(reqwest::Method::POST, &format!("{url}/sessions/{sid}/complete"), &token)
            .json(&json!({"parts": data.chunks(PART).count(), "mediaType": media_type}));
        if let Some(n) = &name {
            r = r.header("x-filename", n);
        }
        Ok(Self::check(r.send_retry().await?).await?.json().await?)
    }

    /// A new ticket for the content of a readable object.
    pub async fn content_ticket(&self, id: Uuid) -> Result<String> {
        let v: Value = self.post(&format!("/objects/{id}/content/ticket"), &json!({})).await?;
        Ok(v["ticket"].as_str().unwrap_or_default().to_string())
    }

    pub async fn get_object(&self, id: Uuid, at: Option<i64>) -> Result<ObjectView> {
        match at {
            Some(v) => self.get_q(&format!("/objects/{id}"), &[("at", v)]).await,
            None => self.get(&format!("/objects/{id}")).await,
        }
    }

    /// An object as it was when it hung at the datum end `end` of the frozen object `via`, in
    /// version `at` of that object (the `at` of the entry of the end).
    pub async fn get_object_via(&self, id: Uuid, at: i64, via: Uuid, end: &str) -> Result<ObjectView> {
        self.get_q(&format!("/objects/{id}"), &[("at", at.to_string()), ("via", via.to_string()), ("end", end.to_string())]).await
    }

    /// The objects at a datum end of an object in its version `at`, each in its state then.
    pub async fn ends_at(&self, id: Uuid, end: &str, at: i64) -> Result<Vec<Summary>> {
        self.get_q(&format!("/objects/{id}/ends/{end}"), &[("at", at)]).await
    }

    /// The content of an object at version `at`.
    pub async fn get_content_at(&self, id: Uuid, at: i64) -> Result<Vec<u8>> {
        Ok(Self::check(self.req(reqwest::Method::GET, &format!("/objects/{id}/content")).query(&[("at", at)]).send_retry().await?)
            .await?
            .bytes()
            .await?
            .to_vec())
    }

    /// A text of an object at version `at` (a derived text as it is now).
    pub async fn get_text_at(&self, id: Uuid, text_type: &str, at: i64) -> Result<String> {
        Ok(Self::check(
            self.req(reqwest::Method::GET, &format!("/objects/{id}/texts/{text_type}")).query(&[("at", at)]).send_retry().await?,
        )
        .await?
        .text()
        .await?)
    }

    pub async fn versions(&self, id: Uuid) -> Result<Vec<Version>> {
        self.get(&format!("/objects/{id}/versions")).await
    }

    pub async fn ends(&self, id: Uuid, end: &str, limit: i64, offset: i64) -> Result<Vec<Summary>> {
        self.get_q(&format!("/objects/{id}/ends/{end}"), &[("limit", limit), ("offset", offset)]).await
    }

    /// The objects at an end that the full-text search finds with `q` (`prefix`: the last word
    /// as a word start), paged like [`Client::ends`].
    pub async fn ends_matching(&self, id: Uuid, end: &str, q: &str, prefix: bool, limit: i64, offset: i64) -> Result<Vec<Summary>> {
        let query = [("q", q.to_string()), ("prefix", prefix.to_string()), ("limit", limit.to_string()), ("offset", offset.to_string())];
        self.get_q(&format!("/objects/{id}/ends/{end}"), &query).await
    }

    pub async fn list(&self, type_name: &str, q: &ListQuery) -> Result<Vec<Summary>> {
        self.get_q(&format!("/types/{type_name}/objects"), q).await
    }

    pub async fn group_counts(
        &self,
        type_name: &str,
        attr: &str,
        unit: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<Vec<GroupCount>> {
        let mut q = vec![("attr", attr.to_string()), ("unit", unit.to_string())];
        if let Some(f) = from {
            q.push(("from", f.to_string()));
        }
        if let Some(t) = to {
            q.push(("to", t.to_string()));
        }
        self.get_q(&format!("/types/{type_name}/groups"), &q).await
    }

    pub async fn me(&self) -> Result<ObjectView> {
        self.get("/me").await
    }
    pub async fn my_groups(&self) -> Result<Vec<Summary>> {
        self.get("/me/groups").await
    }
    pub async fn members(&self, group: Uuid, transitive: bool) -> Result<Vec<Summary>> {
        self.get_q(&format!("/groups/{group}/members"), &[("transitive", transitive)]).await
    }
    /// Module rooms by name, plus "root".
    pub async fn rooms(&self) -> Result<BTreeMap<String, Uuid>> {
        self.get("/rooms").await
    }
    pub async fn room_children(&self, room: Uuid) -> Result<Vec<Summary>> {
        self.get(&format!("/rooms/{room}/children")).await
    }
    pub async fn room_objects(&self, room: Uuid, limit: i64, offset: i64) -> Result<Vec<Summary>> {
        self.get_q(&format!("/rooms/{room}/objects"), &[("limit", limit), ("offset", offset)]).await
    }
    /// The objects in a room that the full-text search finds with `q` (`prefix`: the last word
    /// as a word start), paged like [`Client::room_objects`].
    pub async fn room_objects_matching(&self, room: Uuid, q: &str, prefix: bool, limit: i64, offset: i64) -> Result<Vec<Summary>> {
        let query = [("q", q.to_string()), ("prefix", prefix.to_string()), ("limit", limit.to_string()), ("offset", offset.to_string())];
        self.get_q(&format!("/rooms/{room}/objects"), &query).await
    }
    pub async fn room_path(&self, room: Uuid) -> Result<Vec<Summary>> {
        self.get(&format!("/rooms/{room}/path")).await
    }

    pub async fn put_content(&self, id: Uuid, data: Vec<u8>, media_type: &str, filename: Option<&str>) -> Result<i64> {
        let mut r =
            self.req(reqwest::Method::PUT, &format!("/objects/{id}/content")).header(reqwest::header::CONTENT_TYPE, media_type).body(data);
        if let Some(f) = filename {
            r = r.header("x-filename", f);
        }
        let v: Value = Self::check(r.send_retry().await?).await?.json().await?;
        Ok(v["txn"].as_i64().unwrap_or_default())
    }

    pub async fn get_content(&self, id: Uuid) -> Result<Vec<u8>> {
        Ok(Self::check(self.req(reqwest::Method::GET, &format!("/objects/{id}/content")).send_retry().await?)
            .await?
            .bytes()
            .await?
            .to_vec())
    }

    pub async fn put_text(&self, id: Uuid, text_type: &str, content: &str) -> Result<i64> {
        let r = self.req(reqwest::Method::PUT, &format!("/objects/{id}/texts/{text_type}")).body(content.to_string());
        let v: Value = Self::check(r.send_retry().await?).await?.json().await?;
        Ok(v["txn"].as_i64().unwrap_or_default())
    }

    pub async fn get_text(&self, id: Uuid, text_type: &str) -> Result<String> {
        Ok(Self::check(self.req(reqwest::Method::GET, &format!("/objects/{id}/texts/{text_type}")).send_retry().await?)
            .await?
            .text()
            .await?)
    }

    /// Evaluate a path (FHIRPath, profile views) on an object.
    pub async fn eval(&self, id: Uuid, expr: &str) -> Result<Vec<Value>> {
        self.get_q(&format!("/objects/{id}/eval"), &[("expr", expr)]).await
    }
    pub async fn aspects(&self) -> Result<Vec<Value>> {
        self.get("/aspects").await
    }
    /// Children of a node of an aspect; `""` is the entry.
    pub async fn aspect_children(&self, aspect: &str, node: &str) -> Result<Vec<AspectNode>> {
        self.get_q(&format!("/aspects/{aspect}/children"), &[("node", node)]).await
    }
    /// Children of a node with further parameters (`after`, `limit`, `offset`, the search slot
    /// `q` and `prefix`), and the node to go on after (`I3cm-Next`, `None` at the end).
    pub async fn aspect_children_query(
        &self,
        aspect: &str,
        node: &str,
        query: &[(&str, &str)],
    ) -> Result<(Vec<AspectNode>, Option<String>)> {
        let mut q = vec![("node", node)];
        q.extend_from_slice(query);
        let resp =
            Self::check(self.req(reqwest::Method::GET, &format!("/aspects/{aspect}/children")).query(&q).send_retry().await?).await?;
        let next = resp.headers().get("i3cm-next").map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        Ok((resp.json().await?, next))
    }
    /// Children of a node, one page (built-in views page their long listings).
    pub async fn aspect_children_page(&self, aspect: &str, node: &str, offset: i64, limit: i64) -> Result<Vec<AspectNode>> {
        self.get_q(
            &format!("/aspects/{aspect}/children"),
            &[("node", node), ("offset", &offset.to_string()), ("limit", &limit.to_string())],
        )
        .await
    }
    pub async fn aspect_node(&self, aspect: &str, node: &str) -> Result<Value> {
        self.get_q(&format!("/aspects/{aspect}/node"), &[("node", node)]).await
    }
    pub async fn aspect_file(&self, aspect: &str, node: &str, name: &str) -> Result<Vec<u8>> {
        let r = self.req(reqwest::Method::GET, &format!("/aspects/{aspect}/file")).query(&[("node", node), ("name", name)]);
        Ok(Self::check(r.send_retry().await?).await?.bytes().await?.to_vec())
    }

    /// Write a file of a view node (content or text behind it); one order.
    pub async fn put_aspect_file(&self, aspect: &str, node: &str, name: &str, data: Vec<u8>) -> Result<Value> {
        let r = self.req(reqwest::Method::PUT, &format!("/aspects/{aspect}/file")).query(&[("node", node), ("name", name)]).body(data);
        Ok(Self::check(r.send_retry().await?).await?.json().await?)
    }

    /// Write the index of an object node (attributes in the front matter); one order.
    pub async fn put_aspect_index(&self, aspect: &str, node: &str, text: &str) -> Result<Value> {
        let r = self.req(reqwest::Method::PUT, &format!("/aspects/{aspect}/index")).query(&[("node", node)]).body(text.to_string());
        Ok(Self::check(r.send_retry().await?).await?.json().await?)
    }

    /// Copy a new file into a folder with `dropType`: creates an object.
    pub async fn drop_file(&self, aspect: &str, folder: &str, name: &str, data: Vec<u8>) -> Result<Value> {
        let r = self.req(reqwest::Method::POST, &format!("/aspects/{aspect}/drop")).query(&[("node", folder), ("name", name)]).body(data);
        Ok(Self::check(r.send_retry().await?).await?.json().await?)
    }

    /// One tab of an object node; `query` holds `offset`, `limit`, `sort`, `desc` as needed.
    pub async fn aspect_tab(&self, aspect: &str, node: &str, tab: &str, query: &[(&str, &str)]) -> Result<Value> {
        let mut q = vec![("node", node), ("tab", tab)];
        q.extend_from_slice(query);
        self.get_q(&format!("/aspects/{aspect}/tab"), &q).await
    }
    /// All rows of a tab as `csv` or `xlsx`: (bytes, content type, content disposition).
    pub async fn aspect_tab_export(&self, aspect: &str, node: &str, tab: &str, format: &str) -> Result<(Vec<u8>, String, String)> {
        let r =
            self.req(reqwest::Method::GET, &format!("/aspects/{aspect}/tab")).query(&[("node", node), ("tab", tab), ("format", format)]);
        let r = Self::check(r.send_retry().await?).await?;
        let h = |k: reqwest::header::HeaderName| r.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let (ct, cd) = (h(reqwest::header::CONTENT_TYPE), h(reqwest::header::CONTENT_DISPOSITION));
        Ok((r.bytes().await?.to_vec(), ct, cd))
    }

    pub async fn profiles(&self) -> Result<Vec<Value>> {
        self.get("/profiles").await
    }
    pub async fn assign(&self, profile: &str, carrier: Uuid) -> Result<Uuid> {
        let v: Value = self.post("/assignments", &json!({"profile": profile, "carrier": carrier})).await?;
        Ok(serde_json::from_value(v["id"].clone()).unwrap_or_default())
    }
    /// Assign a profile in a room: its rights act from that room down.
    pub async fn assign_in(&self, profile: &str, carrier: Uuid, room: Uuid) -> Result<Uuid> {
        let v: Value = self.post("/assignments", &json!({"profile": profile, "carrier": carrier, "room": room})).await?;
        Ok(serde_json::from_value(v["id"].clone()).unwrap_or_default())
    }
    /// Current profile assignments (`carrier` filters).
    pub async fn assignments(&self, carrier: Option<Uuid>) -> Result<Vec<Value>> {
        match carrier {
            Some(c) => self.get_q("/assignments", &[("carrier", c.to_string())]).await,
            None => self.get("/assignments").await,
        }
    }
    /// End a profile assignment.
    pub async fn unassign(&self, id: Uuid) -> Result<()> {
        Self::check(self.req(reqwest::Method::DELETE, &format!("/assignments/{id}")).send_retry().await?).await?;
        Ok(())
    }
    pub async fn create_token(&self, account: Uuid) -> Result<String> {
        let v: Value = self.post("/tokens", &json!({"account": account})).await?;
        Ok(v["token"].as_str().unwrap_or_default().to_string())
    }
    /// Issue a token; `account: None` issues one for the caller. `ttl` in days.
    pub async fn issue_token(&self, account: Option<Uuid>, label: Option<&str>, ttl: Option<i64>) -> Result<IssuedToken> {
        self.post("/tokens", &json!({"account": account, "label": label, "ttl": ttl})).await
    }
    pub async fn tokens(&self) -> Result<Vec<TokenInfo>> {
        self.get("/tokens").await
    }
    pub async fn revoke_token(&self, id: Uuid) -> Result<()> {
        Self::check(self.req(reqwest::Method::DELETE, &format!("/tokens/{id}")).send_retry().await?).await?;
        Ok(())
    }
    /// Requests served so far by this server process.
    pub async fn metrics(&self) -> Result<Value> {
        self.get("/metrics").await
    }
    /// Index of a node as Markdown; `name` is the directory name relative links start from.
    pub async fn aspect_index(&self, aspect: &str, node: &str, name: Option<&str>) -> Result<String> {
        let mut q = vec![("node", node)];
        if let Some(n) = name {
            q.push(("name", n));
        }
        Ok(Self::check(self.req(reqwest::Method::GET, &format!("/aspects/{aspect}/index")).query(&q).send_retry().await?)
            .await?
            .text()
            .await?)
    }
    /// One node with metadata as in a listing.
    pub async fn aspect_entry(&self, aspect: &str, node: &str, name: Option<&str>) -> Result<AspectNode> {
        let mut q = vec![("node", node)];
        if let Some(n) = name {
            q.push(("name", n));
        }
        self.get_q(&format!("/aspects/{aspect}/entry"), &q).await
    }
    /// A tool in shell form: `{"status", "records", "stdout", "stderr"}`.
    pub async fn tool_exec(&self, cwd: &str, argv: &[&str]) -> Result<Value> {
        self.post("/tools/exec", &json!({"cwd": cwd, "argv": argv})).await
    }
    /// A tool in typed form: `{"status", "records"}`.
    pub async fn tool(&self, tool: &str, req: &Value) -> Result<Value> {
        self.post(&format!("/tools/{tool}"), req).await
    }
}

//! i3cm-api: REST API (`/v1`, JSON). Every request carries `Authorization: Bearer <token>` or the
//! device cookie of a person signed in through an invitation; the token determines tenant and `me`. Display names follow `Accept-Language`.

/// Source revision the binaries were built from (`I3CM_REV` or git).
pub const REVISION: &str = env!("I3CM_REV");

mod agents;
pub mod backup;
pub mod describe;
pub mod dev;
mod files;
mod icons;
pub mod operator;
pub mod pages;
mod pane;
pub mod session;
pub mod wopi;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::fs::FsTree;
use i3cm_store::read::ListQuery;
use i3cm_store::{Auth, Ctx, Op, Order, Store};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

pub struct ApiError(BaseError);

impl From<BaseError> for ApiError {
    fn from(e: BaseError) -> Self {
        ApiError(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0.kind {
            ErrorKind::Invalid => StatusCode::BAD_REQUEST,
            ErrorKind::Unauthenticated => StatusCode::UNAUTHORIZED,
            ErrorKind::NotFound => StatusCode::NOT_FOUND,
            ErrorKind::Conflict => StatusCode::CONFLICT,
            ErrorKind::Unprocessable => StatusCode::UNPROCESSABLE_ENTITY,
            ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            ErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorKind::TooMany => StatusCode::TOO_MANY_REQUESTS,
            ErrorKind::Forbidden => StatusCode::FORBIDDEN,
        };
        let mut e = self.0;
        // every error names the next step: the kernel's table fills what the code left open
        if e.hint.is_none() {
            e.hint = i3cm_core::hints::hint_for(&e.error_id).map(str::to_string);
        }
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!(error = %e, "internal error");
        }
        let retry = match status {
            StatusCode::SERVICE_UNAVAILABLE => {
                Some(e.params.get("retryAfter").and_then(Value::as_u64).unwrap_or(i3cm_store::sync_gate::RETRY_AFTER_SECS))
            }
            // a limit that says when to try again
            StatusCode::TOO_MANY_REQUESTS => e.params.get("retryAfter").and_then(Value::as_u64),
            _ => None,
        };
        let mut r = (status, Json(e)).into_response();
        if let Some(secs) = retry {
            r.headers_mut().insert(header::RETRY_AFTER, header::HeaderValue::from(secs));
        }
        r
    }
}

type R<T> = Result<T, ApiError>;

struct Req {
    ctx: Ctx,
    lang: String,
    auth: Auth,
}

/// Authenticate a tenant request: a tenant whose module sync for the running catalog has not
/// run yet answers `tenant.syncing` (503, `Retry-After`) and is synced ahead of the others.
async fn auth(s: &Store, h: &HeaderMap) -> R<Req> {
    let r = auth_describe(s, h).await?;
    s.tenant_gate(r.ctx.tenant).await?;
    Ok(r)
}

/// Authenticate a read-only self-description (`/v1/catalog`, `/v1/types`, `/v1/modules`,
/// `/v1/me`): answered while the tenant is still syncing.
async fn auth_describe(s: &Store, h: &HeaderMap) -> R<Req> {
    // a bearer token (machines, agents) or the device cookie (people)
    let token = match h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) {
        Some(t) => t.trim().to_string(),
        None => session::cookie_token(h)
            .ok_or_else(|| BaseError::new(ErrorKind::Unauthenticated, "auth.missing_token", "bearer token or device cookie required"))?,
    };
    let auth = s.authenticate(&token).await?;
    // an operator session counts only at the operator routes
    if auth.kind == i3cm_store::operator::SESSION_KIND {
        return Err(BaseError::new(
            ErrorKind::Unauthenticated,
            "auth.operator_session",
            "an operator session is valid only at the operator routes (/v1/operator/…)",
        )
        .into());
    }
    let mut ctx = s.ctx(auth.tenant, auth.account).await?;
    ctx.show_hidden = h.contains_key(SHOW_HIDDEN);
    // the account asks itself (not module code in its name)
    ctx.requested = true;
    ctx.session = auth.taints();
    ctx.personal_tool = auth.is_personal_tool();
    // what the order writes names the token (id and label)
    ctx.token = Some(auth.token);
    let lang = s.i18n.pick(h.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()));
    Ok(Req { ctx, lang, auth })
}

#[derive(Deserialize, Default)]
struct DryRun {
    #[serde(default)]
    dry_run: bool,
}

/// A read at an earlier version: `at`, and with `via` and `end` through a frozen object.
#[derive(Deserialize, Default)]
struct At {
    at: Option<i64>,
    via: Option<Uuid>,
    end: Option<String>,
}

impl At {
    /// `via` with its end (both or neither).
    fn via(&self) -> Result<Option<(Uuid, &str)>, BaseError> {
        match (self.via, self.end.as_deref()) {
            (None, None) => Ok(None),
            (Some(f), Some(e)) => Ok(Some((f, e))),
            _ => Err(BaseError::invalid("via.incomplete", "`via` and `end` come together, with `at`")
                .hint("take `at` from the entry of the end (`GET /v1/objects/{F}/ends/{end}`)")),
        }
    }
}

#[derive(Deserialize, Default)]
struct Page {
    limit: Option<i64>,
    offset: Option<i64>,
}

/// The search slot of a listing: `q` (words of the full-text search, blank is absent) and
/// `prefix` (the last word also matches as the start of a word).
#[derive(Deserialize, Default)]
struct SearchSlot {
    q: Option<String>,
    #[serde(default)]
    prefix: bool,
}

#[derive(Deserialize)]
struct Transitive {
    #[serde(default)]
    transitive: bool,
}

#[derive(Deserialize)]
struct GroupQuery {
    attr: String,
    unit: String,
    from: Option<String>,
    to: Option<String>,
}

#[derive(Deserialize)]
struct CreateBody {
    room: Option<String>,
    types: BTreeMap<String, Map<String, Value>>,
    #[serde(rename = "sameRoomsAs", default)]
    same_rooms_as: Option<i3cm_store::order::SameRooms>,
    #[serde(rename = "sameWholeAs", default)]
    same_whole_as: Option<String>,
}

#[derive(Deserialize)]
struct UpdateBody {
    types: BTreeMap<String, Map<String, Value>>,
}

#[derive(Deserialize)]
struct MoveBody {
    room: String,
    #[serde(default)]
    from: Option<String>,
}

#[derive(Deserialize)]
struct LinkBody {
    reference: String,
    from: String,
    to: String,
    rank: Option<i32>,
    /// End the links at a full end first (see the order operation `link`).
    #[serde(default)]
    replace: bool,
}

#[derive(Deserialize)]
struct AssignBody {
    profile: String,
    carrier: Uuid,
    /// The room the profile acts from (default: the root).
    #[serde(default)]
    room: Option<Uuid>,
    /// `read`: of the profile's rights only `read` acts.
    #[serde(default)]
    mask: Option<String>,
}

#[derive(Deserialize)]
struct TokenBody {
    account: Option<Uuid>,
    label: Option<String>,
    ttl: Option<i64>,
    /// `personal-tool`: a person's token for a tool of their own.
    purpose: Option<String>,
}

#[derive(Deserialize, Default)]
struct TokenQuery {
    account: Option<Uuid>,
}

/// Request counter (`GET /v1/metrics`), e.g. to measure what a file system walk costs.
#[derive(Default)]
pub struct Metrics {
    requests: AtomicU64,
}

async fn count(
    axum::extract::State(m): axum::extract::State<Arc<Metrics>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if req.uri().path() != "/v1/metrics" {
        m.requests.fetch_add(1, Ordering::Relaxed);
    }
    next.run(req).await
}

/// The API without module code (hooks and module operations unavailable).
pub fn router(store: Store) -> Router {
    router_with(store, None)
}

#[derive(Clone)]
struct Mods {
    store: Store,
    rt: Option<i3cm_wasm::Runtime>,
}

/// What this kernel offers, for tools that start or drive it (`GET /v1/version`): `solo-http`
/// (sign-in over local HTTP on a single-user installation), `cli-out` (`--out` of the command
/// line), `hook-report` (the `report` of a lifecycle hook's last answer, logged and in the
/// module's entry `modules` of the sync report), `host-objects` (hosts, deployments and the
/// bridge for drone tokens), `install-objects`
/// (the catalog and installs through objects), `install-dry-run` (`?dry_run=true` on
/// `POST /v1/installs` and `POST /v1/operator/modules/install`: every check, nothing kept, per
/// tenant a report `{changes, withdraws, warnings}`), `operator-tenant` (operator tenant,
/// `base:operator`, operator sessions), `ui-pages` (`GET /v1/ui/pages`), `agent-panes`
/// (`GET /v1/agents/{a}/pane`, `POST …/pane/keys`), `assignment-move` (a module's carrier, through
/// the module's code, moves an assignment of the module's own profile in the module's rooms beyond
/// its own rights; `movedFrom` of `base:Assignment`), `audit-token` (every transaction names the
/// token's id and label), `cli-audit` (an audit line per command of the command line), `cli-json`
/// (`--json` and fixed exit codes), `db-url-file` (`I3CM_DATABASE_URL_FILE`), `events` (the
/// controller's long poll `GET /v1/operator/hosts/me/events`), `failures` (`POST
/// /v1/objects/{id}/fail` with `Idempotency-Key`, a lock by filter as the right, and the failure
/// list), `folders` (`base:Structure` and `base:Folder`, the routes under `/v1/folders`, folder
/// types in `module.ts`), `folder-supertype` (`extends base:Folder` added to a type with objects
/// in an update; the module sync gives them the folder part and moves `itemsFrom` and `nameFrom`,
/// `types.supertype_added` in its report), `host-room-protection` (WIT 0.13.0: `room-protection`,
/// a room's protection against writing for module code), `host-trust-audit` (changed trusted
/// lists or runtime of a host are audited), `keys-by-prefix` (a trusted key bound to a name
/// prefix), `keys-reload` (the key file read at every check), `link-replace` (`replace: true`
/// on the order operation `link` and on `POST /v1/references`: the links at a full end end in the
/// same step), `clone` (the order operation
/// `clone`, `_may.clone`, `cloned` in the answer of `order()`), `agent-invitations`
/// (`/v1/agent-invitations`: agents a person invites with a copy of their rights),
/// `module-agents` (WIT 0.11.0: agent accounts a module makes for the person who asks, and
/// operations marked `secretResult`), `module-list` (WIT 0.12.0: `modules`, the installed
/// modules with their state and color start for module code), `module-transactions` (WIT 0.13.0:
/// explicit transactions, `fail` and `may-with` for module code, module operations by route
/// inside a transaction with `?transaction=`), `object-protected-by` (`protectedBy` on an
/// object's answer: the protected room that keeps it from being written), `pane-typed` (typing
/// into an agent's pane needs `write` on the pane type the module declares, `pane.type`, only;
/// `pane.keys` audit lines record the length, never the text), `query-room` (the filter key `room` of `query` in module code: only
/// objects placed in that room), `redact` (`i3cm-server redact` and
/// `POST /v1/operator/tenants/{id}/redact`: values replaced in every version, the object frozen),
/// `room-kind-later` (the carrier of a kind's module gives a room it created and that has no kind
/// yet that kind also outside a lifecycle hook), `room-kinds` (`roomKinds` in `module.ts`,
/// `base:Room.kind`, the kind in `GET /v1/rooms/{id}/path`), `room-protect` (rooms protected against writing: the art `protect`, the
/// order operations `protect` and `unprotect`, `GET /v1/rooms/{id}`, `room.protected`), `seats` (seats of room kinds: the order operations `seat` and
/// `unseat`, `/v1/rooms/{id}/seats`, `/v1/me/seats`, `/v1/carriers/{id}/seats`, the `seat`
/// hook, `@seat` references, WIT `seat-holders`, `seats-of` and `may-caller`), `seat-adopt`
/// (the order operation `adopt`: an existing group becomes a seat group),
/// `tenant-time` (WIT 0.12.0: `tenant-time`, now, today and wall-clock times in the tenant's zone
/// for module code), `weak-references` (`@weak` references protect no target; deleting it ends
/// their links).
pub const FEATURES: &[&str] = &[
    "agent-invitations",
    "agent-panes",
    "agents-keep-running",
    "assignment-move",
    "audit-token",
    "blockers",
    "cli-audit",
    "cli-json",
    "cli-out",
    "clone",
    "db-url-file",
    "events",
    "failures",
    "folder-supertype",
    "folders",
    "get-with",
    "hook-report",
    "host-objects",
    "host-room-protection",
    "host-trust-audit",
    "install-dry-run",
    "install-objects",
    "invitation-peek",
    "keys-by-prefix",
    "keys-reload",
    "link-replace",
    "list-search",
    "module-agents",
    "module-list",
    "module-transactions",
    "object-protected-by",
    "open-work",
    "operator-tenant",
    "pane-typed",
    "personal-tool-tokens",
    "query-room",
    "redact",
    "room-kind-later",
    "room-kinds",
    "room-protect",
    "seat-adopt",
    "seat-requester",
    "seats",
    "solo-http",
    "tenant-time",
    "ui-pages",
    "weak-references",
    "writable-filter",
];

/// The API with the WebAssembly runtime for module operations and hooks.
pub fn router_with(store: Store, rt: Option<i3cm_wasm::Runtime>) -> Router {
    router_full(store, rt, None)
}

/// The API with module code and the operator routes a person reaches; `operator_secret`: the
/// operator secret (`I3CM_OPERATOR_TOKEN`), accepted there too.
pub fn router_full(store: Store, rt: Option<i3cm_wasm::Runtime>, operator_secret: Option<String>) -> Router {
    let mods = Router::new()
        .route("/v1/orders", post(mod_order))
        .route("/v1/modules", get(modules))
        .route("/v1/modules/{m}/activate", post(activate))
        .route("/v1/modules/{m}/ops/{op}", post(module_op))
        .route("/v1/aspects/{a}/function", post(aspect_function))
        .route("/v1/agents/{a}/pane", get(pane::show))
        .route("/v1/agents/{a}/pane/keys", post(pane::keys))
        .route("/v1/modules/{m}/schedules/{op}/run", post(schedule_run))
        .route("/v1/modules/{m}/sources", get(module_sources))
        .route("/v1/modules/{m}/config", get(module_config))
        .route("/v1/settings", get(settings_all))
        .route("/v1/settings/{m}", get(settings_one).put(put_settings))
        .route("/v1/catalog/check", post(catalog_check))
        .route("/v1/workers/{name}/preview", post(worker_preview))
        .route("/v1/workers/{name}/package", get(worker_package))
        .with_state(Mods { store: store.clone(), rt })
        .layer(axum::extract::DefaultBodyLimit::max(64 << 20));
    // files from the office may be larger than other requests; the size is refused before the body is read
    let wopi_files = Router::new()
        .route("/wopi/files/{id}/contents", get(wopi::get_file).post(wopi::put_file))
        .with_state(store.clone())
        .layer(axum::extract::DefaultBodyLimit::max((i3cm_store::wopi::MAX_FILE_BYTES + 1) as usize))
        .layer(axum::middleware::from_fn(wopi::refuse_too_large));
    let bk = backup::router(store.clone(), operator_secret.clone());
    let ops = operator::router(store.clone(), operator_secret);
    base_router(store.clone())
        .merge(mods)
        .merge(bk)
        .merge(wopi_files)
        .merge(ops)
        // An explicit fallback, under the layers below: axum's default one is replaced by the
        // unlayered default of any router merged in later (the operator routes of the server),
        // and an unknown path would then answer an empty 404 instead of `request.unknown_path`.
        // A router merged in later must not bring its own custom fallback (axum panics); call
        // `reset_fallback` on it first.
        .fallback(unknown_path)
        .layer(axum::middleware::from_fn_with_state(store, agents::delegated_guard))
        .layer(axum::middleware::from_fn(session::require_request_header))
        .layer(axum::middleware::from_fn(session::solo_guard))
        .layer(axum::middleware::from_fn(json_errors))
        .layer(axum::middleware::from_fn(localize_hints))
        .layer(axum::middleware::from_fn(hidden_param))
}

/// A path no route takes: an empty 404 that `json_errors` turns into `request.unknown_path`.
async fn unknown_path() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// Internal header that carries `hidden=true` of the query string to the context of the
/// request (lists, searches and counts take in the hidden objects the caller may see); never
/// taken from the client.
const SHOW_HIDDEN: &str = "x-i3cm-internal-show-hidden";

/// `?hidden=true` on any request: lists, searches, counts and events of it take in hidden
/// objects for a caller with the right `hide`.
async fn hidden_param(mut req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    req.headers_mut().remove(SHOW_HIDDEN);
    let asked = axum::http::Uri::query(req.uri()).is_some_and(|q| q.split('&').any(|kv| kv == "hidden=true" || kv == "hidden=1"));
    if asked {
        req.headers_mut().insert(SHOW_HIDDEN, header::HeaderValue::from_static("1"));
    }
    next.run(req).await
}

/// Hints in the caller's language (`Accept-Language`): an error whose hint is the kernel's
/// table entry gets the translation, English where a language lacks it. Hints set by the code
/// or by module code stay as they are.
async fn localize_hints(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let lang = i3cm_core::hints::pick_language(req.headers().get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()));
    let res = next.run(req).await;
    if lang == "en" || res.status().as_u16() < 400 {
        return res;
    }
    let json = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("application/json"));
    if !json {
        return res;
    }
    // a large error body passes untouched (reading it would cost the body)
    let len = axum::body::HttpBody::size_hint(res.body()).upper();
    if len.is_none_or(|l| l > 1 << 20) {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
        return Response::from_parts(parts, axum::body::Body::from(Bytes::new()));
    };
    let mut v: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return Response::from_parts(parts, axum::body::Body::from(bytes)),
    };
    let mut changed = false;
    if let Some(o) = v.as_object_mut()
        && let Some(id) = o.get("error_id").and_then(Value::as_str).map(str::to_string)
    {
        let from_table = match o.get("hint").and_then(Value::as_str) {
            None | Some("") => true,
            Some(h) => i3cm_core::hints::hint_for(&id) == Some(h),
        };
        if let Some(d) = i3cm_core::hints::description_in(&id, lang) {
            o.insert("description".into(), json!(d));
            changed = true;
        }
        if from_table {
            let params = o.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
            if let Some(h) = i3cm_core::hints::hint_in(&id, lang, &params) {
                o.insert("hint".into(), json!(h));
                changed = true;
            }
        }
    }
    if !changed {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    }
    let out = serde_json::to_vec(&v).unwrap_or_default();
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(header::CONTENT_LANGUAGE, axum::http::HeaderValue::from_static(lang));
    Response::from_parts(parts, axum::body::Body::from(out))
}

/// Requests the framework refuses before a handler runs (an id that is no UUID, a body that is not
/// the expected JSON, an unknown path or method) answer in the same error format as everything
/// else, with an error id and a hint.
async fn json_errors(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let res = next.run(req).await;
    let status = res.status();
    let id = match status.as_u16() {
        400 | 422 => "request.invalid",
        404 => "request.unknown_path",
        405 => "request.method_not_allowed",
        413 => "request.too_large",
        415 => "request.unsupported_media_type",
        _ => return res,
    };
    let ct = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if ct.starts_with("application/json") || ct.starts_with("text/event-stream") || !(ct.is_empty() || ct.starts_with("text/plain")) {
        return res;
    }
    // 405 keeps its Allow header (the methods the path takes)
    let allow = res.headers().get(header::ALLOW).cloned();
    let body = axum::body::to_bytes(res.into_body(), 64 << 10).await.unwrap_or_default();
    let text = String::from_utf8_lossy(&body).trim().to_string();
    let description = if text.is_empty() { status.canonical_reason().unwrap_or("request refused").to_lowercase() } else { text };
    let code = if status.as_u16() == 422 { StatusCode::BAD_REQUEST } else { status };
    let e = BaseError::invalid(id, description);
    let mut v = serde_json::to_value(&e).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("hint".into(), json!(request_hint(id, o.get("description").and_then(Value::as_str).unwrap_or(""))));
    }
    let mut out = (code, Json(v)).into_response();
    if let Some(a) = allow {
        out.headers_mut().insert(header::ALLOW, a);
    }
    out
}

/// The hint for a request the framework refused: the table's, or a sharper one where the
/// message names a common mistake.
fn request_hint(id: &str, description: &str) -> String {
    if id == "request.invalid" && description.contains("missing field `types`") {
        return "`create` and `update` name their values by type: {\"op\": \"update\", \"id\": \"<id>\", \"types\": {\"ns:Type\": {\"attr\": …}}}; `values` belongs to `attach`; a text (such as `base:settings`) is written with {\"op\": \"text\", \"id\": \"<id>\", \"textType\": \"base:settings\", \"content\": \"…\"}".into();
    }
    i3cm_core::hints::hint_for(id).unwrap_or("").to_string()
}

fn base_router(store: Store) -> Router {
    let metrics = Arc::new(Metrics::default());
    let m = metrics.clone();
    Router::new()
        .route("/health", get(health))
        .route("/", get(|| async { ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], describe::ENTRY) }))
        .route("/guide/agents", get(|| async { ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], describe::GUIDE) }))
        .route("/openapi.json", get(|| async { Json(describe::openapi()) }))
        .route("/skill.zip", get(|| async { ([(header::CONTENT_TYPE, "application/zip")], describe::skill_zip()) }))
        .route("/v1/ui/modules/{*path}", get(module_ui_file))
        .route("/v1/ui/pages", get(ui_pages))
        .route(
            "/v1/version",
            get(|| async { Json(json!({"version": env!("CARGO_PKG_VERSION"), "revision": env!("I3CM_REV"), "features": FEATURES})) }),
        )
        .route("/v1/catalog", get(catalog))
        .route("/v1/objects", post(create))
        .route("/v1/objects/batch", post(objects_batch))
        .route("/v1/objects/default-views", post(default_views_batch))
        .route("/v1/objects/{id}/default-views", get(default_views_one))
        .route("/v1/objects/{id}", get(object).patch(update).delete(remove))
        .route("/v1/objects/{id}/types/{t}", post(attach).delete(detach))
        .route("/v1/objects/{id}/move", post(move_object))
        .route("/v1/objects/{id}/freeze", post(freeze_object))
        .route("/v1/objects/{id}/versions", get(versions))
        .route("/v1/objects/{id}/blockers", get(blockers))
        .route("/v1/objects/{id}/ends/{end}", get(ends))
        .route("/v1/objects/{id}/content", get(get_content).put(put_content))
        .route("/v1/objects/{id}/wopi-session", post(wopi::open_session))
        .route("/v1/office", get(wopi::office_info))
        .route("/v1/objects/{id}/locks", get(object_locks))
        .route("/v1/objects/{id}/fail", post(fail_attempt))
        .route("/v1/failures", get(failures))
        .route("/v1/failures/{id}/{t}/retry", post(failure_retry))
        .route("/v1/failures/{id}/{t}/discard", post(failure_discard))
        .route("/v1/save-conflicts", get(save_conflicts))
        .route("/v1/save-conflicts/{id}/accept", post(save_conflict_accept))
        .route("/v1/save-conflicts/{id}/keep", post(save_conflict_keep))
        .route("/v1/save-conflicts/{id}/discard", post(save_conflict_discard))
        .route("/v1/objects/{id}/wopi-buffer", get(wopi::get_buffer).delete(wopi::drop_buffer))
        .route("/v1/objects/{id}/wopi-buffer/adopt", post(wopi::adopt_buffer))
        .route("/wopi/files/{id}", get(wopi::check_file_info).post(wopi::file_post))
        .route("/v1/upload-tokens", post(files::upload_token))
        .route("/upload/{tenant}", post(files::upload_single))
        .route("/upload/{tenant}/sessions", post(files::upload_session))
        .route("/upload/{tenant}/sessions/{s}", get(files::upload_session_info).delete(files::upload_session_release))
        .route("/upload/{tenant}/sessions/{s}/parts/{n}", axum::routing::put(files::upload_part))
        .route("/upload/{tenant}/sessions/{s}/complete", post(files::upload_complete))
        .route("/v1/objects/{id}/content/ticket", post(files::content_ticket))
        .route("/v1/tickets/release", post(files::ticket_release))
        .route("/v1/objects/{id}/texts/{tt}", get(get_text).put(put_text).delete(delete_text))
        .route("/v1/locks", post(take_lock).get(held_locks))
        .route("/v1/transactions", post(tx_begin).get(tx_list))
        .route("/v1/transactions/{id}", get(tx_one).delete(tx_break))
        .route("/v1/transactions/{id}/resume", post(tx_resume))
        .route("/v1/transactions/{id}/locks", post(tx_locks))
        .route("/v1/transactions/{id}/objects", get(tx_objects))
        .route("/v1/transactions/{id}/end", post(tx_end))
        .route("/v1/transactions/{id}/rollback", post(tx_rollback))
        .route("/v1/drones", post(create_drone).get(drones))
        .route("/v1/drones/me", get(drone_me))
        .route("/v1/drones/{id}", get(drone))
        .route("/v1/drones/{id}/deactivate", post(drone_deactivate))
        .route("/v1/drones/{id}/activate", post(drone_activate))
        .route("/v1/drones/{id}/rotate-token", post(drone_rotate))
        .route("/v1/registry", get(registry_offered))
        .route("/v1/installs", get(installs).post(install_create))
        .route("/v1/installs/{id}", get(install_get).delete(install_delete))
        .route("/v1/workers", get(workers))
        .route("/v1/generators", post(create_generator).get(generators))
        .route("/v1/generators/notices", get(generator_notices))
        .route("/v1/generators/{id}", get(generator).patch(update_generator).delete(delete_generator))
        .route("/v1/generators/{id}/preview", get(generator_preview))
        .route("/v1/generators/{id}/resume", post(resume_generator))
        .route("/v1/generators/{id}/templates", post(add_template))
        .route("/v1/generators/{id}/templates/{tid}", axum::routing::put(put_template).delete(delete_template))
        .route("/v1/filters", get(named_filters))
        .route("/v1/filters/{name}/events", get(filter_events))
        .route("/v1/locks/{id}", delete(release_lock))
        .route("/v1/locks/{id}/refresh", post(refresh_lock))
        .route("/v1/locks/{id}/release", post(release_part))
        .route("/v1/references", post(link))
        .route("/v1/references/{reference}/{id}", delete(unlink))
        .route("/v1/me", get(me))
        .route("/v1/tenant/time-zone", axum::routing::put(set_time_zone))
        .route("/v1/tenant/search-configs", axum::routing::put(set_search_configs))
        .route("/v1/search", get(search))
        .route("/v1/me/groups", get(my_groups))
        .route("/v1/groups/{id}/members", get(members))
        .route("/v1/rooms", get(rooms))
        .route("/v1/rooms/{id}", get(room_get))
        .route("/v1/rooms/{id}/protect", post(room_protect))
        .route("/v1/rooms/{id}/unprotect", post(room_unprotect))
        .route("/v1/rooms/{id}/children", get(room_children))
        .route("/v1/rooms/{id}/objects", get(room_objects))
        .route("/v1/rooms/{id}/path", get(room_path))
        .route("/v1/rooms/{id}/seats", get(room_seats))
        .route("/v1/rooms/{id}/seats/{seat}/holders", post(seat_holder))
        .route("/v1/rooms/{id}/seats/{seat}/holders/{holder}", delete(unseat_holder))
        .route("/v1/me/seats", get(my_seats))
        .route("/v1/carriers/{id}/seats", get(carrier_seats))
        .route("/v1/folders", get(folders))
        .route("/v1/folders/{id}", get(folder).patch(folder_rename).delete(folder_delete))
        .route("/v1/folders/{id}/children", get(folder_children).post(folder_mkdir))
        .route("/v1/folders/{id}/items", get(folder_items).post(folder_file))
        .route("/v1/folders/{id}/items/{object}", delete(folder_unfile))
        .route("/v1/park/{module}/objects", get(park_objects))
        .route("/v1/park/{module}/objects/{id}", get(park_object))
        .route("/v1/types", get(types))
        .route("/v1/types/{t}", get(type_info))
        .route("/v1/types/{t}/objects", get(list))
        .route("/v1/types/{t}/groups", get(groups))
        .route("/v1/profiles", get(profiles))
        .route("/v1/assignments", post(assign).get(assignments))
        .route("/v1/assignments/{id}", delete(unassign))
        .route("/v1/tokens", post(token).get(tokens))
        .route("/v1/tokens/{id}", delete(revoke))
        .route("/v1/agent-invitations", post(agents::create).get(agents::list))
        .route("/v1/agent-invitations/{id}", delete(agents::revoke))
        .route("/v1/agent-invitations/{id}/renew", post(agents::renew))
        .route("/v1/agent-invitations/{id}/reactivate", post(agents::reactivate))
        .route("/v1/agent-invitations/{id}/assignments", get(agents::assignments).post(agents::add))
        .route("/v1/agent-invitations/{id}/assignments/{a}", delete(agents::remove))
        .route("/v1/invitations", post(session::invite).get(session::invitations))
        .route("/v1/invitations/redeem", post(session::redeem))
        .route("/v1/invitations/peek", post(session::peek))
        .route("/v1/invitations/{id}", delete(session::revoke_invitation))
        .route("/v1/devices", get(session::devices))
        .route("/v1/devices/{id}", delete(session::revoke_device))
        .route("/v1/session/signout", post(session::signout))
        .route(
            "/v1/metrics",
            get(move |State(s): State<Store>, h: HeaderMap| async move {
                auth(&s, &h).await?;
                Ok::<_, ApiError>(Json(
                    json!({"requests": m.requests.load(Ordering::Relaxed), "placementMovements": i3cm_store::order::movements_total()}),
                ))
            }),
        )
        .route("/v1/aspects/{a}/entry", get(aspect_entry))
        .route("/v1/aspects/{a}/index", get(aspect_index).put(put_aspect_index))
        .route("/v1/aspects/{a}/drop", post(aspect_drop))
        .route("/v1/aspects/{a}/files", post(aspect_files))
        // a QR request is small: a larger body is refused (413) before it is read
        .route("/v1/qr", post(qr).layer(axum::extract::DefaultBodyLimit::max(i3cm_core::qr::MAX_QR_REQUEST_BYTES)))
        .route("/v1/tools/exec", post(tool_exec))
        .route("/v1/tools/{tool}", post(tool_call))
        .route("/v1/aspects", get(aspects))
        .route("/v1/aspects/{a}/children", get(aspect_children))
        .route("/v1/aspects/{a}/node", get(aspect_node))
        .route("/v1/aspects/{a}/data", get(aspect_data))
        .route("/v1/aspects/{a}/path", get(aspect_path))
        .route("/v1/aspects/{a}/locate", post(aspect_locate))
        .route("/v1/aspects/{a}/file", get(aspect_file).put(put_aspect_file))
        .route("/v1/aspects/{a}/tab", get(aspect_tab))
        .route("/v1/objects/{id}/eval", get(eval_path))
        .layer(axum::extract::DefaultBodyLimit::max(64 << 20))
        .layer(axum::middleware::from_fn_with_state(metrics, count))
        .with_state(store)
}

/// A file of the installed modules' UI (`<modules dir>/ui/…`): templates (`<ns>.html`) and browser
/// code (`<ns>/….js`). Public like the packages they come from; the frame loads them before it has
/// a token (`import()` sends no Authorization header).
async fn module_ui_file(State(store): State<Store>, Path(path): Path<String>, h: HeaderMap) -> Response {
    let ok = !path.is_empty()
        && path
            .split('/')
            .all(|c| !c.is_empty() && !c.starts_with('.') && c.chars().all(|ch| ch.is_ascii_alphanumeric() || "-_.".contains(ch)));
    let ctype = match path.rsplit('.').next() {
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        _ => "",
    };
    let not_found = || {
        (StatusCode::NOT_FOUND, Json(json!({"error_id": "ui.not_found", "description": "no such file in the modules' UI", "hint": "module code is served as modules/<ns>/<file>.js, templates as modules/<ns>.html", "params": {"path": path}}))).into_response()
    };
    if !ok || ctype.is_empty() {
        return not_found();
    }
    // icons (`<ns>/icons/<file>.svg`) only from the catalog of the loaded modules (the base's
    // too), checked once more here; never from the disk. A strong ETag over the content.
    if let [module, "icons", file] = path.split('/').collect::<Vec<_>>()[..] {
        let Some(svg) = store
            .model
            .catalog
            .modules
            .iter()
            .find(|m| m.name == module)
            .and_then(|m| m.icons.get(file))
            .filter(|svg| icons::icon_is_safe(svg))
        else {
            return not_found();
        };
        let etag = {
            use sha2::Digest;
            let d = sha2::Sha256::digest(svg.as_bytes());
            format!("\"{}\"", d.iter().take(16).map(|b| format!("{b:02x}")).collect::<String>())
        };
        if h.get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(',').any(|x| x.trim() == etag || x.trim() == "*"))
        {
            return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
        }
        let mut resp = (
            [
                (header::CONTENT_TYPE, "image/svg+xml".to_string()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                (header::ETAG, etag),
            ],
            svg.clone(),
        )
            .into_response();
        svg_policy(&mut resp);
        return resp;
    }
    // the resolved file must stay inside the UI directory (no link pointing out of it)
    let base = dev::modules_dir().join("ui");
    let (Ok(root), Ok(file)) = (tokio::fs::canonicalize(&base).await, tokio::fs::canonicalize(base.join(&path)).await) else {
        return not_found();
    };
    if !file.starts_with(&root) {
        return not_found();
    }
    match tokio::fs::read(&file).await {
        Ok(data) if ui_file_allowed(&store.model, &path, &data) => {
            let mut resp =
                ([(header::CONTENT_TYPE, ctype), (header::CACHE_CONTROL, "no-cache"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], data)
                    .into_response();
            // an SVG never runs anything, also when opened on its own
            if ctype == "image/svg+xml" {
                svg_policy(&mut resp);
            }
            resp
        }
        _ => not_found(),
    }
}

/// The policy of every SVG served: nothing loads, nothing runs (sandbox).
fn svg_policy(resp: &mut Response) {
    resp.headers_mut().insert(header::CONTENT_SECURITY_POLICY, axum::http::HeaderValue::from_static("default-src 'none'; sandbox"));
}

/// Liveness, without a token: always 200 while the server runs. The body is the text `ok`, as
/// before; `?format=json` asks for `{"status": "ok", "failed": n}` instead, where `failed` counts
/// the tenants whose last sync in this process failed as a whole or held a module, and while the
/// start's module sync of the tenants runs, `syncing` with how many of them are done, waiting and
/// failed. Counts only, no names; from memory, never from the database: it answers also with the
/// pool exhausted.
async fn health(State(s): State<Store>, Query(q): Query<BTreeMap<String, String>>) -> Response {
    if q.get("format").map(String::as_str) != Some("json") {
        return "ok".into_response();
    }
    let mut v = json!({"status": "ok", "failed": s.sync_failing()});
    if let Some(p) = s.sync_progress() {
        v["syncing"] = p;
    }
    Json(v).into_response()
}

/// `GET /v1/ui/pages`: the pages of the user interface the caller may see, with a strong `ETag`
/// over the caller's list (`If-None-Match` answers 304).
async fn ui_pages(State(s): State<Store>, h: HeaderMap) -> R<Response> {
    let r = auth(&s, &h).await?;
    let facts = s.page_facts(&r.ctx).await?;
    let legacy = legacy_pages(&s.model);
    let list = pages::visible(&s.model, &s.i18n, &r.lang, &r.ctx, &facts, &legacy);
    Ok(pages::answer(&h, &list))
}

/// The single tool page of every loaded module that declares no pages, from its template file
/// (`ui/<module>.html`, used only as `ui_file_allowed` says). Read once per loaded catalog: a
/// module's files change only with an installation, which takes effect at the next start.
fn legacy_pages(model: &Arc<i3cm_core::Model>) -> Arc<BTreeMap<String, pages::LegacyPage>> {
    type Cached = (std::sync::Weak<i3cm_core::Model>, Arc<BTreeMap<String, pages::LegacyPage>>);
    static CACHE: std::sync::Mutex<Vec<Cached>> = std::sync::Mutex::new(Vec::new());
    let find = |c: &mut Vec<Cached>| {
        c.retain(|(w, _)| w.strong_count() > 0);
        c.iter().find(|(w, _)| std::ptr::eq(w.as_ptr(), Arc::as_ptr(model))).map(|(_, v)| v.clone())
    };
    if let Some(v) = find(&mut CACHE.lock().unwrap_or_else(|e| e.into_inner())) {
        return v;
    }
    let base = dev::modules_dir().join("ui");
    let root = std::fs::canonicalize(&base).ok();
    let mut out = BTreeMap::new();
    for m in model.catalog.modules.iter().filter(|m| m.pages.is_empty()) {
        let file = format!("{}.html", m.name);
        // like the file route: the resolved file stays inside the UI directory
        let Some(path) = root.as_ref().and_then(|r| std::fs::canonicalize(base.join(&file)).ok().filter(|f| f.starts_with(r))) else {
            continue;
        };
        let Ok(data) = std::fs::read(&path) else { continue };
        if !ui_file_allowed(model, &file, &data) {
            continue;
        }
        if let Some(p) = pages::legacy_page(&m.name, &String::from_utf8_lossy(&data)) {
            out.insert(m.name.clone(), p);
        }
    }
    let v = Arc::new(out);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(have) = find(&mut c) {
        return have;
    }
    c.push((Arc::downgrade(model), v.clone()));
    v
}

/// Whether a file of the modules' UI (`path` below the UI directory, its bytes as read) may be
/// served: it belongs to a loaded module (`<module>.html`, `<module>/…`), and a module loaded from
/// a checked package or bundle serves only its checked files, unchanged.
fn ui_file_allowed(model: &i3cm_core::Model, path: &str, data: &[u8]) -> bool {
    let first = path.split('/').next().unwrap_or_default();
    let module = if path.contains('/') { first } else { first.strip_suffix(".html").unwrap_or("") };
    if module.is_empty() || !model.catalog.modules.iter().any(|m| m.name == module) {
        return false;
    }
    match model.code.get(module) {
        // unchecked files only where nothing is checked (development, tests); on a checking
        // instance a module without checked code (also base, which brings no browser files of its
        // own on the modules volume) serves nothing
        None => {
            if model.checking {
                tracing::error!(module = %module, file = %path, "module UI file without a checked package; not served");
            }
            !model.checking
        }
        Some(code) => {
            let ok = code.ui.get(path).is_some_and(|want| *want == hex::encode(<sha2::Sha256 as sha2::Digest>::digest(data)));
            if !ok {
                tracing::error!(module = %module, file = %path, "module UI file differs from the checked package; not served");
            }
            ok
        }
    }
}

#[cfg(test)]
mod image_label_tests {
    /// The kernel image names the features of GET /v1/version in its label
    /// `org.i3cm.kernel.features` (deploy/Dockerfile): the two lists stay equal.
    #[test]
    fn the_image_label_names_the_features_of_this_kernel() {
        let file = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/Dockerfile")).unwrap();
        let label = file
            .split("org.i3cm.kernel.features=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .expect("label org.i3cm.kernel.features in deploy/Dockerfile");
        assert_eq!(label, super::FEATURES.join(","), "deploy/Dockerfile: org.i3cm.kernel.features");
        // the image declares no volume (operators mount them; no anonymous volumes)
        assert!(!file.lines().any(|l| l.trim_start().starts_with("VOLUME")), "deploy/Dockerfile declares a VOLUME");
    }
}

#[cfg(test)]
mod ui_file_tests {
    use super::ui_file_allowed;
    use i3cm_core::catalog::{Catalog, ModuleCode};

    #[test]
    fn only_files_of_loaded_modules_and_only_checked_ones_are_served() {
        let base: Catalog =
            serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog.json")).unwrap()).unwrap();
        let mut cat = base.clone();
        cat.modules.push(
            serde_json::from_value(serde_json::json!({"name": "crm", "requires": ["base"], "rooms": [], "profiles": [], "i18n": {}}))
                .unwrap(),
        );
        let mut m = i3cm_core::Model::new(cat).unwrap();
        // unchecked (development, or no check): served while the module is loaded
        assert!(ui_file_allowed(&m, "crm/a.js", b"x"));
        assert!(ui_file_allowed(&m, "crm.html", b"x"));
        assert!(!ui_file_allowed(&m, "gone/a.js", b"x"), "a module not loaded serves nothing");
        assert!(!ui_file_allowed(&m, "gone.html", b"x"));
        // checked: only the file with the checked bytes
        let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"x"));
        m.code.insert("crm".into(), ModuleCode { wasm: None, ui: [("crm/a.js".to_string(), sha)].into(), package: None });
        assert!(ui_file_allowed(&m, "crm/a.js", b"x"));
        assert!(!ui_file_allowed(&m, "crm/a.js", b"changed"), "a file changed after the check");
        assert!(!ui_file_allowed(&m, "crm/b.js", b"x"), "a file the package does not carry");
        // a checking instance serves no file of a module without checked code, base included
        m.checking = true;
        assert!(ui_file_allowed(&m, "crm/a.js", b"x"), "checked files still served");
        assert!(!ui_file_allowed(&m, "base.html", b"x"), "base brings no checked browser files");
        assert!(!ui_file_allowed(&m, "base/a.js", b"x"));
        m.code.remove("crm");
        assert!(!ui_file_allowed(&m, "crm/a.js", b"x"), "unchecked module on a checking instance");
    }
}

async fn catalog(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    auth_describe(&s, &h).await?;
    Ok(Json(serde_json::to_value(&s.model.catalog).unwrap_or_default()))
}

/// The version a client expects (`If-Match: "<version>"`); `*` asks for nothing beyond existence.
/// Anything else (several tags, not a version) is refused instead of being ignored.
fn if_match(h: &HeaderMap) -> Result<Option<i64>, BaseError> {
    let Some(v) = h.get(header::IF_MATCH) else { return Ok(None) };
    let bad = || {
        BaseError::invalid("precondition.bad_if_match", "If-Match names one version as given in ETag").hint("send If-Match: \"<_version>\"")
    };
    let v = v.to_str().map_err(|_| bad())?.trim();
    if v == "*" {
        return Ok(None);
    }
    v.trim_start_matches("W/").trim_matches('"').parse().map(Some).map_err(|_| bad())
}

/// The context of a direct write to one object: presented locks and the expected version.
fn write_ctx(h: &HeaderMap, ctx: &Ctx, id: Uuid) -> Result<Ctx, BaseError> {
    let mut c = ctx.clone();
    presented_locks(h, &mut c);
    if let Some(v) = if_match(h)? {
        c.order.expect.insert(id, v);
    }
    Ok(c)
}

/// Locks presented with a request (`I3cm-Lock: <id>[, <id>…]`, `I3cm-Lock-Release: true`).
fn presented_locks(h: &HeaderMap, ctx: &mut Ctx) {
    if let Some(v) = h.get("i3cm-lock").and_then(|v| v.to_str().ok()) {
        ctx.order.locks = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    }
    ctx.order.release =
        h.get("i3cm-lock-release").and_then(|v| v.to_str().ok()).map(|v| v.trim().eq_ignore_ascii_case("true")).unwrap_or(false);
}

/// Run a direct write, repeating it once after `order.retry` (nothing was written); errors of a
/// drone account are noted for its control panel.
async fn retried<T, F, Fut>(s: &Store, ctx: &Ctx, f: F) -> Result<T, BaseError>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, BaseError>>,
{
    let res = match f().await {
        Err(e) if e.error_id == "order.retry" => f().await,
        other => other,
    };
    if let Err(e) = &res {
        s.note_drone_error(ctx, e).await;
    }
    res
}

/// Repeat an order once when another order changed the same objects first (`order.retry`):
/// nothing was written, the repeat sees the newer state.
async fn exec_retry(
    s: &Store,
    rt: Option<&i3cm_wasm::Runtime>,
    ctx: &Ctx,
    order: &Order,
) -> Result<i3cm_store::order::OrderResult, BaseError> {
    let mut tries = 0;
    loop {
        let mut c = ctx.clone();
        c.order.locks = order.locks.clone();
        c.order.release = order.release;
        c.order.transaction = match &order.transaction {
            Some(t) => Some(i3cm_store::transactions::parse_id(t)?),
            None => None,
        };
        c.order.tx_entered = Default::default();
        c.order.expect.clear();
        for (k, v) in &order.expect {
            let id = Uuid::parse_str(k)
                .map_err(|_| BaseError::invalid("order.bad_expect", "expectVersions names objects by their id").with("id", k.clone()))?;
            c.order.expect.insert(id, *v);
        }
        let res = match rt {
            Some(rt) => rt.execute(&mut c, order).await,
            None => s.execute(&mut c, order).await,
        };
        match res {
            Err(e) if e.error_id == "order.retry" && tries == 0 => tries += 1,
            // a request of an explicit transaction: an error that is not a temporary conflict
            // aborts the transaction
            Err(e) => {
                if let (Some(t), false) = (c.order.transaction, order.dry_run) {
                    s.after_tx_error(&c, t, &e).await;
                }
                return Err(e);
            }
            other => return other,
        }
    }
}

async fn run(s: &Store, h: &HeaderMap, mut order: Order) -> R<Json<Value>> {
    let r = auth(s, h).await?;
    // a single-object shortcut: `If-Match` names the version the client read
    if let (Some(v), Some(id)) = (
        if_match(h)?,
        order.ops.first().and_then(|op| match op {
            Op::Update { id, .. } | Op::Delete { id } | Op::Attach { id, .. } | Op::Detach { id, .. } | Op::Move { id, .. } => {
                Some(id.clone())
            }
            _ => None,
        }),
    ) {
        order.expect.insert(id, v);
    }
    if order.locks.is_empty() {
        let mut c = r.ctx.clone();
        presented_locks(h, &mut c);
        order.locks = c.order.locks;
        order.release = c.order.release;
    }
    let res = exec_retry(s, None, &r.ctx, &order).await;
    if let Err(e) = &res {
        s.note_drone_error(&r.ctx, e).await;
    }
    Ok(Json(serde_json::to_value(res?).unwrap_or_default()))
}

async fn mod_order(State(m): State<Mods>, h: HeaderMap, Json(mut o): Json<Order>) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    // the key covers the order as sent; locks presented as headers are added after, so a repeat
    // without a lock that expired meanwhile still gets the recorded answer
    let idem = files::idem_start(&m.store, &r.ctx, &h, "orders", &serde_json::to_vec(&o).unwrap_or_default()).await?;
    if o.locks.is_empty() {
        let mut c = r.ctx.clone();
        presented_locks(&h, &mut c);
        o.locks = c.order.locks;
        o.release = c.order.release;
    }
    let (store, rt, mut ctx) = (m.store.clone(), m.rt.clone(), r.ctx.clone());
    // the answer is recorded in the order's own transaction
    if let files::Idem::Key(k) = &idem {
        ctx.order.idem = Some(k.clone());
    }
    files::idem_run(m.store.clone(), r.ctx, idem, async move {
        exec_retry(&store, rt.as_ref(), &ctx, &o).await.map(|res| serde_json::to_value(res).unwrap_or_default()).map_err(ApiError::from)
    })
    .await
}

async fn modules(State(m): State<Mods>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth_describe(&m.store, &h).await?;
    // the hint tells about keys and packages: for tenant administrators only
    let admin = r.ctx.subject.guardian;
    // modules whose code changed after the start check: types loaded, code refused
    let changed: Vec<String> = m.rt.as_ref().map(|rt| rt.code_changed()).unwrap_or_default();
    // version and checksum of the installed package (installer), or of the image's bundle
    let installed = m.store.installed_packages().await?;
    // the versions of every package installed (history): the one this container loaded may be an
    // earlier one than the latest
    let history = m.store.package_history().await?;
    // this container serves the tenant with an older module state than a live container started
    // later: it shows the tenant as that one left it and writes no profiles
    let stale = m.store.serves_superseded(r.ctx.tenant).then(|| {
        let e = BaseError::conflict("module.stale", "this container runs an older module state than a live container; it serves the tenant as that one left it and changes no profiles");
        json!({ "error_id": e.error_id, "description": e.description, "hint": i3cm_core::hints::hint_for("module.stale") })
    });
    // version and checksum of the package this container loaded (checked kept package); without
    // one (bundle, unchecked development load) those of the latest installed package. A loaded
    // package without a history row (deleted by hand) carries the version the module declares.
    let declared = |name: &str| m.store.model.catalog.modules.iter().find(|x| x.name == name).and_then(|x| x.version.clone());
    let loaded = |name: &str| -> Option<(String, String)> {
        match m.store.model.code.get(name).and_then(|c| c.package.clone()) {
            Some(sha) => {
                let version = history
                    .get(&(name.to_string(), sha.clone()))
                    .cloned()
                    .or_else(|| installed.get(name).filter(|v| v.1 == sha).map(|v| v.0.clone()))
                    .or_else(|| declared(name))
                    .unwrap_or_default();
                Some((version, sha))
            }
            // the image's bundle (also one that replaced a package installed earlier): the
            // version the module declares
            None if m.store.model.bundled.iter().any(|b| b == name) => None,
            None => installed.get(name).cloned(),
        }
    };
    let list: Vec<Value> = m
        .store
        .model
        .catalog
        .modules
        .iter()
        .map(|x| {
            let load_error = if changed.contains(&x.name) {
                let e = i3cm_wasm::code_changed(&x.name);
                if admin { json!({ "error_id": e.error_id, "hint": e.hint }) } else { json!({ "error_id": e.error_id }) }
            } else {
                Value::Null
            };
            json!({
                "name": x.name, "requires": x.requires, "mandatory": x.listed_mandatory(), "developmentOnly": x.development_only,
                // the module's start number in the color scheme: `{"start": n}` when it names
                // one, null when it names none (the default, 0)
                "color": x.color,
                // the types of its settings per person and of its configuration in the tenant
                "settingsType": m.store.model.settings_type(&x.name),
                "configType": m.store.model.config_type(&x.name),
                "active": !r.ctx.inactive.contains(&x.name),
                // operations a caller may start (those for hooks only are not)
                "operations": x.operations.iter().filter(|o| !o.hook_only).map(|o| o.name.clone()).collect::<Vec<_>>(),
                "code": m.rt.is_some() && !x.operations.is_empty() && !changed.contains(&x.name),
                "loadError": load_error,
                "stale": stale,
                // browser code: the entry under modules/<name>/ and the texts for t(key)
                "ui": x.ui,
                "i18n": if x.ui.is_some() { json!(x.i18n) } else { Value::Null },
                // the module brings a template file (modules/<name>.html): the frame asks only then
                "template": dev::modules_dir().join("ui").join(format!("{}.html", x.name)).is_file(),
                "loaded": true,
                // development instances load modules whose package is not trusted, marked so
                "trusted": !m.store.model.untrusted.contains(&x.name),
                // an installed package: its version and checksum; otherwise the version the module
                // declares (null if it names none); the kernel's own modules carry the kernel's
                "version": loaded(&x.name).map(|v| v.0).or_else(|| x.version.clone()).or_else(|| (x.name == "base").then(|| env!("CARGO_PKG_VERSION").to_string())),
                "sha256": loaded(&x.name).map(|v| v.1),
                // the latest installed package, when this container loaded another one (several
                // containers with their own modules volumes): mixed operation is visible
                "latest": match (loaded(&x.name), installed.get(&x.name)) {
                    (Some((_, sha)), Some((v, s))) if sha != *s => json!({ "version": v, "sha256": s }),
                    _ => Value::Null,
                },
                // loaded from the image's bundle byte for byte (not from an installed package)
                "bundled": m.store.model.bundled.contains(&x.name),
            })
        })
        .collect();
    // installed but not loaded, with the reason: nothing is switched off silently
    let mut list = list;
    list.extend(m.store.model.not_loaded.iter().map(|n| {
        let err = if admin { json!({ "error_id": n.error_id, "hint": n.hint }) } else { json!({ "error_id": n.error_id }) };
        json!({ "name": n.name, "loaded": false, "active": false, "loadError": err })
    }));
    Ok(Json(json!(list)))
}

/// `GET /v1/settings`: the caller's settings of every active module that declares some.
async fn settings_all(State(m): State<Mods>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    Ok(Json(Value::Array(m.store.settings_all(&r.ctx, &r.lang).await?)))
}

/// `GET /v1/settings/{module}`: the caller's settings of one module (`version: 0` before the
/// first write).
async fn settings_one(State(m): State<Mods>, h: HeaderMap, Path(module): Path<String>) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    Ok(Json(m.store.settings_one(&r.ctx, &module, &r.lang).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    #[serde(default)]
    values: Map<String, Value>,
    #[serde(rename = "expectVersion", default)]
    expect_version: Option<i64>,
}

/// `PUT /v1/settings/{module}`: write the caller's settings of one module, as an order of the
/// caller (hooks run; the values are checked like an update). Makes the caller's own room and
/// the settings object at the first write.
async fn put_settings(State(m): State<Mods>, h: HeaderMap, Path(module): Path<String>, Json(b): Json<SettingsBody>) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    // an unknown module answers before a room is made
    m.store.settings_one(&r.ctx, &module, &r.lang).await?;
    m.store.put_settings(&r.ctx, &module, b.values, b.expect_version).await?;
    // the rights at a room made just now come with a fresh context
    let ctx = m.store.ctx(r.ctx.tenant, r.ctx.me()).await?;
    Ok(Json(m.store.settings_one(&ctx, &module, &r.lang).await?))
}

/// `GET /v1/modules/{module}/config`: the module's configuration in the tenant, for those who
/// may read it (404 for everyone else).
async fn module_config(State(m): State<Mods>, h: HeaderMap, Path(module): Path<String>) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    Ok(Json(serde_json::to_value(m.store.module_config(&r.ctx, &module, &r.lang).await?).unwrap_or_default()))
}

/// Studio: check uploaded module sources; development tenants only, for guardians
/// or whoever may write `studio:SourceFile`.
async fn catalog_check(State(m): State<Mods>, h: HeaderMap, Json(b): Json<dev::CheckBody>) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    if !r.ctx.development {
        return Err(BaseError::invalid("check.not_development", "checking sources is only available in a development tenant").into());
    }
    // any signed-in account of a development tenant may check sources: the check writes nothing;
    // only a few run at the same time (each runs a node process)
    let _slot = dev::CHECKS.enter(r.ctx.tenant)?;
    let installed: Vec<(String, Vec<String>)> =
        m.store.model.catalog.modules.iter().map(|x| (x.name.clone(), x.requires.clone())).collect();
    Ok(Json(dev::check(b, &installed).await?))
}

/// Sources of an installed module (from its package), for modules active in the tenant or any
/// installed module in a development tenant.
async fn module_sources(State(m): State<Mods>, h: HeaderMap, Path(name): Path<String>) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    let known = m.store.model.catalog.modules.iter().any(|x| x.name == name);
    if !known || (r.ctx.inactive.contains(&name) && !r.ctx.development) {
        return Err(BaseError::not_found("module.not_installed", "module is not installed").with("module", name).into());
    }
    match dev::read_sources(&name) {
        Some(files) => Ok(Json(json!({ "module": name, "files": files }))),
        None => Err(BaseError::not_found("module.no_sources", "the package of this module carries no sources").with("module", name).into()),
    }
}

async fn activate(State(m): State<Mods>, h: HeaderMap, Path(name): Path<String>, Query(d): Query<DryRun>) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    // `?dry_run=true`: the same checks and the same answer, rolled back
    let a = m.store.activate_module_with(&r.ctx, &name, d.dry_run).await?;
    Ok(Json(serde_json::to_value(a).unwrap_or_default()))
}

/// Run a module's schedule once now: tenant administrators in development tenants.
async fn schedule_run(State(m): State<Mods>, h: HeaderMap, Path((name, op)): Path<(String, String)>) -> R<Json<Value>> {
    let r = auth(&m.store, &h).await?;
    let rt = m.rt.as_ref().ok_or_else(|| BaseError::not_found("module.no_runtime", "this server runs without module code"))?;
    Ok(Json(rt.run_schedule_now(&r.ctx, &name, &op).await?))
}

/// `?transaction=<id>` of a module operation called by route: the operation runs as a request of
/// that explicit transaction of the caller.
#[derive(Deserialize, Default)]
struct OpQuery {
    #[serde(default)]
    transaction: Option<String>,
}

async fn module_op(
    State(m): State<Mods>,
    h: HeaderMap,
    Path((name, op)): Path<(String, String)>,
    Query(q): Query<OpQuery>,
    body: Option<Json<Value>>,
) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    let rt = m.rt.as_ref().ok_or_else(|| BaseError::not_found("module.no_runtime", "this server runs without module code"))?;
    if r.ctx.inactive.contains(&name) {
        return Err(BaseError::not_found("module.inactive", "module is not active in the tenant").with("module", name).into());
    }
    let mut params = body.map(|Json(v)| v).unwrap_or(Value::Null);
    // `_context` is the kernel's, set only for a user function at its node
    if let Value::Object(o) = &mut params {
        o.remove("_context");
    }
    let idem = files::idem_start(
        &m.store,
        &r.ctx,
        &h,
        &format!("op:{name}/{op}{}", q.transaction.as_deref().map(|t| format!("?transaction={t}")).unwrap_or_default()),
        &serde_json::to_vec(&params).unwrap_or_default(),
    )
    .await?;
    let (rt, mut ctx) = (rt.clone(), r.ctx.clone());
    presented_locks(&h, &mut ctx);
    ctx.order.transaction = match q.transaction.as_deref() {
        Some(t) if !t.is_empty() => Some(i3cm_store::transactions::parse_id(t)?),
        _ => None,
    };
    let store = m.store.clone();
    // the answer is recorded in the operation's own transaction
    if let files::Idem::Key(k) = &idem {
        ctx.order.idem = Some(k.clone());
    }
    // an answer with a secret is not kept for a repeat
    let secret = rt.secret_result(&name, &op);
    files::idem_run_secret(m.store.clone(), r.ctx, idem, secret, async move {
        let res = match rt.run_op(&ctx, &name, &op, &params, Some("api")).await {
            Err(e) if e.error_id == "order.retry" => rt.run_op(&ctx, &name, &op, &params, Some("api")).await,
            other => other,
        };
        // a request of an explicit transaction: an error that is not a temporary conflict
        // aborts the transaction
        if let (Err(e), Some(t)) = (&res, ctx.order.transaction) {
            store.after_tx_error(&ctx, t, e).await;
        }
        res.map_err(ApiError::from)
    })
    .await
}

async fn create(State(s): State<Store>, h: HeaderMap, Query(d): Query<DryRun>, Json(b): Json<CreateBody>) -> R<Json<Value>> {
    run(
        &s,
        &h,
        Order {
            dry_run: d.dry_run,
            ops: vec![Op::Create {
                local: Some("new".into()),
                room: b.room,
                types: b.types,
                same_rooms_as: b.same_rooms_as,
                same_whole_as: b.same_whole_as,
            }],
            ..Default::default()
        },
    )
    .await
}

async fn object(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(at): Query<At>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let v = s.get_object_at(&r.ctx, id, at.at, at.via()?, &r.lang).await?;
    let etag = format!("\"{}\"", v.version);
    let mut o = serde_json::to_value(v).unwrap_or_default();
    // what the caller may do with the object now (only on a read of the current state); best
    // effort: when it cannot be told, the field is left out (unknown) and the read stands
    if at.at.is_none()
        && let Some(m) = o.as_object_mut()
    {
        match s.may_now(&r.ctx, id).await {
            Ok(may) => {
                m.insert("_may".into(), json!(may));
            }
            Err(e) => tracing::warn!(object = %id, error = %e, "_may left out"),
        }
    }
    Ok(([(header::ETAG, etag)], Json(o)).into_response())
}

#[derive(serde::Deserialize)]
struct BatchBody {
    ids: Vec<Uuid>,
    /// Also the references of each object (readable ends only, at most [`REFS_PER_END`] per end).
    #[serde(default)]
    references: bool,
}

/// References per end that `objects/batch` with `references: true` returns (as module queries).
const REFS_PER_END: i64 = 100;

async fn objects_batch(State(s): State<Store>, h: HeaderMap, Json(b): Json<BatchBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    if b.references && b.ids.len() > i3cm_store::read::MAX_BATCH_READ_REFS {
        return Err(BaseError::invalid("objects.too_many", "too many objects in one batch read")
            .with("limit", i3cm_store::read::MAX_BATCH_READ_REFS.to_string())
            .with("count", b.ids.len().to_string())
            .hint("with references, split the ids into batches of at most 50")
            .into());
    }
    let (objects, missing) = s.get_objects(&r.ctx, &b.ids, &r.lang).await?;
    if !b.references {
        return Ok(Json(json!({ "objects": objects, "missing": missing })));
    }
    // one call instead of one per object: each object with its readable references
    let c = s.client().await?;
    let mut out = Vec::with_capacity(objects.len());
    for v in &objects {
        let mut o = serde_json::to_value(v).unwrap_or(Value::Null);
        let refs = s.references_in(&c, &r.ctx, v.id, REFS_PER_END).await?;
        if let Some(m) = o.as_object_mut() {
            refs.put(m);
        }
        out.push(o);
    }
    Ok(Json(json!({ "objects": out, "missing": missing })))
}

/// The language of the texts in an answer (`Content-Language`).
fn content_language(resp: &mut Response, lang: &str) {
    if let Ok(v) = axum::http::HeaderValue::from_str(lang) {
        resp.headers_mut().insert(header::CONTENT_LANGUAGE, v);
    }
}

#[derive(Deserialize, Default)]
struct DefaultViewQuery {
    #[serde(default, deserialize_with = "flag")]
    all: bool,
    aspect: Option<String>,
    views: Option<String>,
}

/// `views=declared`: the default views as declared, without running view providers; any other
/// value is refused.
fn declared_views(v: Option<&str>) -> Result<bool, BaseError> {
    match v.map(str::trim) {
        None | Some("") => Ok(false),
        Some("declared") => Ok(true),
        Some(other) => Err(BaseError::invalid("value.out_of_range", "views is declared or absent").with("views", other.to_string())),
    }
}

/// A switch in a query string: `true`/`1` on, `false`/`0` or empty (`all=`) off.
fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = String::deserialize(d)?;
    match v.trim() {
        "true" | "1" => Ok(true),
        "" | "false" | "0" => Ok(false),
        other => Err(serde::de::Error::custom(format!("{other} is not true or false"))),
    }
}

/// `GET /v1/objects/{id}/default-views?all=&aspect=`: the default views of one object; an object
/// the caller may not read is `404 object.not_found`.
async fn default_views_one(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(q): Query<DefaultViewQuery>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let v = s.default_views_as(&r.ctx, &[id], q.all, q.aspect.as_deref(), &r.lang, declared_views(q.views.as_deref())?).await?;
    let Some(o) = v.objects.into_iter().next() else {
        return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()).into());
    };
    let mut resp = Json(json!({"id": o.id, "entries": o.entries})).into_response();
    content_language(&mut resp, &r.lang);
    Ok(resp)
}

#[derive(Deserialize)]
struct DefaultViewsBody {
    ids: Vec<Uuid>,
    #[serde(default)]
    all: bool,
    aspect: Option<String>,
    views: Option<String>,
}

/// `POST /v1/objects/default-views {"ids", "all"?, "aspect"?, "views"?}`: the default views of at most 200
/// objects, in the order asked; reads only.
async fn default_views_batch(State(s): State<Store>, h: HeaderMap, Json(b): Json<DefaultViewsBody>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let v = s.default_views_as(&r.ctx, &b.ids, b.all, b.aspect.as_deref(), &r.lang, declared_views(b.views.as_deref())?).await?;
    let mut resp = Json(serde_json::to_value(v).unwrap_or_default()).into_response();
    content_language(&mut resp, &r.lang);
    Ok(resp)
}

/// What the caller confirms in advance (`I3cm-Confirm: save-conflicts`, `agents`), as `confirm`
/// of an order.
fn confirmed(h: &HeaderMap) -> Vec<String> {
    h.get_all("i3cm-confirm")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

async fn update(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(d): Query<DryRun>,
    Json(b): Json<UpdateBody>,
) -> R<Json<Value>> {
    let confirm = confirmed(&h);
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![Op::Update { id: id.to_string(), types: b.types }], confirm, ..Default::default() })
        .await
}

async fn remove(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(d): Query<DryRun>) -> R<Json<Value>> {
    let confirm = confirmed(&h);
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![Op::Delete { id: id.to_string() }], confirm, ..Default::default() }).await
}

async fn attach(
    State(s): State<Store>,
    h: HeaderMap,
    Path((id, t)): Path<(Uuid, String)>,
    Query(d): Query<DryRun>,
    body: Option<Json<Map<String, Value>>>,
) -> R<Json<Value>> {
    let values = body.map(|b| b.0).unwrap_or_default();
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![Op::Attach { id: id.to_string(), type_name: t, values }], ..Default::default() })
        .await
}

async fn detach(State(s): State<Store>, h: HeaderMap, Path((id, t)): Path<(Uuid, String)>, Query(d): Query<DryRun>) -> R<Json<Value>> {
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![Op::Detach { id: id.to_string(), type_name: t }], ..Default::default() }).await
}

async fn move_object(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(d): Query<DryRun>,
    Json(b): Json<MoveBody>,
) -> R<Json<Value>> {
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![Op::Move { id: id.to_string(), room: b.room, from: b.from }], ..Default::default() })
        .await
}

async fn freeze_object(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(d): Query<DryRun>) -> R<Json<Value>> {
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![Op::Freeze { id: id.to_string() }], ..Default::default() }).await
}

async fn link(State(s): State<Store>, h: HeaderMap, Query(d): Query<DryRun>, Json(b): Json<LinkBody>) -> R<Json<Value>> {
    run(
        &s,
        &h,
        Order {
            dry_run: d.dry_run,
            ops: vec![Op::Link { reference: b.reference, from: b.from, to: b.to, rank: b.rank, replace: b.replace }],
            ..Default::default()
        },
    )
    .await
}

async fn unlink(
    State(s): State<Store>,
    h: HeaderMap,
    Path((reference, id)): Path<(String, Uuid)>,
    Query(d): Query<DryRun>,
) -> R<Json<Value>> {
    run(
        &s,
        &h,
        Order {
            dry_run: d.dry_run,
            ops: vec![Op::Unlink { reference: Some(reference), id: id.to_string(), end: None, target: None }],
            ..Default::default()
        },
    )
    .await
}

#[derive(Deserialize)]
struct VersionPage {
    limit: Option<i64>,
    after: Option<i64>,
    #[serde(default)]
    newest: bool,
}

async fn versions(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(p): Query<VersionPage>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let limit = p.limit.unwrap_or(i3cm_store::read::MAX_VERSIONS_PAGE);
    let (v, next) = s.versions_page(&r.ctx, id, p.after, limit, p.newest).await?;
    // the body stays the list; the version to pass as `after` for the next page comes in
    // `I3cm-Next` (absent at the end)
    let mut resp = Json(Value::Array(v)).into_response();
    if let Some(n) = next {
        resp.headers_mut().insert("i3cm-next", axum::http::HeaderValue::from(n));
    }
    Ok(resp)
}

#[derive(Deserialize)]
struct BlockerPage {
    limit: Option<usize>,
    after: Option<String>,
}

/// The references that stand in the way of deleting the object (`object.referenced`), page by
/// page: the anchor of the next page comes in `I3cm-Next` (absent at the end).
async fn blockers(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(p): Query<BlockerPage>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let mut ctx = r.ctx.clone();
    let limit = p.limit.unwrap_or(i3cm_store::order::REFERENCED_NAMED_MAX).clamp(1, 1000);
    let mut v = s.blockers(&mut ctx, id, p.after.as_deref(), limit).await?;
    let next = v.as_object_mut().and_then(|o| o.remove("next")).and_then(|n| n.as_str().map(str::to_string));
    let mut resp = Json(v).into_response();
    if let Some(n) = next
        && let Ok(hv) = axum::http::HeaderValue::from_str(&n)
    {
        resp.headers_mut().insert("i3cm-next", hv);
    }
    Ok(resp)
}

async fn ends(
    State(s): State<Store>,
    h: HeaderMap,
    Path((id, end)): Path<(Uuid, String)>,
    Query(p): Query<Page>,
    Query(at): Query<At>,
    Query(slot): Query<SearchSlot>,
) -> R<Response> {
    let r = auth(&s, &h).await?;
    let (v, next) = s
        .ends_page_q(
            &r.ctx,
            id,
            &end,
            at.at,
            p.limit.unwrap_or(100).clamp(1, 1000),
            p.offset.unwrap_or(0).max(0),
            slot.q.as_deref(),
            slot.prefix,
            &r.lang,
        )
        .await?;
    // the body stays the list; the offset of the next page comes in `I3cm-Next` (absent at the
    // real end): unreadable targets are left out after paging, so a short page is not the end
    let mut resp = Json(serde_json::to_value(v).unwrap_or_default()).into_response();
    if let Some(n) = next {
        resp.headers_mut().insert("i3cm-next", axum::http::HeaderValue::from(n));
    }
    Ok(resp)
}

/// `?tenant=` on the content route: the caller's own tenant, or one in the scope of a caller with
/// the right `backup`.
#[derive(Deserialize, Default)]
struct TenantQuery {
    tenant: Option<String>,
}

async fn get_content(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(at): Query<At>,
    Query(tq): Query<TenantQuery>,
) -> R<Response> {
    let r = auth(&s, &h).await?;
    if let Some(t) = tq.tenant.as_deref() {
        let not_found = || ApiError::from(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        let t = Uuid::parse_str(t).map_err(|_| not_found())?;
        if let Some(resp) = backup::content(&s, &h, &r.ctx, id, t, at.at).await? {
            return Ok(resp);
        }
        if t != r.ctx.tenant {
            return Err(not_found());
        }
    }
    let info = s.content_info_at(&r.ctx, id, at.at, at.via()?).await?;
    files::stream(&h, info, true).await
}

/// Raw content (transition): kept for small files, answers with the warning header
/// `Deprecation` and a pointer to uploads.
async fn put_content(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, body: Bytes) -> R<Response> {
    let r = auth(&s, &h).await?;
    let media = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    let filename = h.get("x-filename").and_then(|v| v.to_str().ok()).map(|s| s.to_string());
    let c = write_ctx(&h, &r.ctx, id)?;
    let txn = retried(&s, &c, || s.put_content(&c, id, &body, &media, filename.as_deref())).await?;
    let warning = json!({"warning": "content.inline_deprecated", "description": "writing content directly is deprecated; upload the file (POST /v1/upload-tokens) and attach its ticket with an order (`content` with `ticket`)"});
    let mut resp = Json(json!({"txn": txn, "warnings": [warning]})).into_response();
    resp.headers_mut().insert("deprecation", axum::http::HeaderValue::from_static("true"));
    Ok(resp)
}

async fn get_text(State(s): State<Store>, h: HeaderMap, Path((id, tt)): Path<(Uuid, String)>, Query(at): Query<At>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let (content, media) = s.get_text_at(&r.ctx, id, &tt, at.at, at.via()?).await?;
    // a name for saving it: `<id>.<text type>.md`
    let name = format!("{id}.{}.md", tt.replace([':', '/'], "-"));
    let mut resp = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, format!("{media}; charset=utf-8")),
            (header::CONTENT_DISPOSITION, files::content_disposition("inline", &name)),
        ],
        content,
    )
        .into_response();
    files::untrusted(resp.headers_mut());
    Ok(resp)
}

async fn put_text(State(s): State<Store>, h: HeaderMap, Path((id, tt)): Path<(Uuid, String)>, body: String) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let c = write_ctx(&h, &r.ctx, id)?;
    let txn = retried(&s, &c, || s.put_text(&c, id, &tt, &body)).await?;
    Ok(Json(json!({"txn": txn})))
}

async fn delete_text(State(s): State<Store>, h: HeaderMap, Path((id, tt)): Path<(Uuid, String)>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let c = write_ctx(&h, &r.ctx, id)?;
    let txn = retried(&s, &c, || s.delete_text(&c, id, &tt)).await?;
    Ok(Json(json!({"txn": txn})))
}

#[derive(Deserialize, Default)]
struct RefreshBody {
    #[serde(default)]
    ttl: Option<u64>,
}

#[derive(Deserialize, Default)]
struct BreakQ {
    #[serde(default, rename = "break")]
    brk: bool,
}

async fn take_lock(State(s): State<Store>, h: HeaderMap, Json(b): Json<i3cm_store::leases::LockRequest>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    match s.lock_objects(&r.ctx, &b).await {
        Ok(g) => Ok(Json(serde_json::to_value(g).unwrap_or_default())),
        Err(e) => {
            s.note_drone_error(&r.ctx, &e).await;
            Err(e.into())
        }
    }
}

#[derive(Deserialize)]
struct DroneBody {
    name: String,
    #[serde(default)]
    profiles: Vec<String>,
    #[serde(default)]
    ttl: Option<i64>,
}

async fn create_drone(State(s): State<Store>, h: HeaderMap, Json(b): Json<DroneBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.create_drone(&r.ctx, &r.auth, &b.name, &b.profiles, b.ttl).await?))
}

fn lang_of(h: &HeaderMap) -> &'static str {
    i3cm_core::hints::pick_language(h.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()))
}

async fn drones(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.drones(&r.ctx, lang_of(&h)).await?)))
}

async fn drone(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.drone(&r.ctx, id, lang_of(&h)).await?))
}

async fn drone_deactivate(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.set_drone_active(&r.ctx, id, false).await?;
    Ok(Json(json!({"id": id, "deactivated": true, "state": "deactivated"})))
}

async fn drone_activate(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.set_drone_active(&r.ctx, id, true).await?;
    // switched on, but active only once it is in contact again
    let state =
        s.drone(&r.ctx, id, lang_of(&h)).await.ok().and_then(|d| d["state"].as_str().map(str::to_string)).unwrap_or_else(|| "idle".into());
    Ok(Json(json!({"id": id, "deactivated": false, "state": state})))
}

async fn drone_me(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.drone_self(&r.ctx, lang_of(&h)).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewInput {
    name: String,
    #[serde(default)]
    object: Option<Uuid>,
    #[serde(default)]
    ticket: Option<String>,
    #[serde(default, rename = "mediaType")]
    media_type: Option<String>,
}

#[derive(Deserialize)]
struct PreviewBody {
    #[serde(default)]
    task: Value,
    #[serde(default)]
    inputs: Vec<Value>,
}

/// Run an installed worker on inputs the caller may read (tenant administrators); nothing is
/// stored. Inputs are object ids (content read with the caller's rights) or tickets of the
/// tenant (not taken), never checksums.
async fn worker_preview(State(m): State<Mods>, h: HeaderMap, Path(name): Path<String>, Json(b): Json<PreviewBody>) -> R<Response> {
    use i3cm_wasm::worker::{Input, MAX_INPUT_BYTES, MAX_INPUTS};
    let r = auth(&m.store, &h).await?;
    if !Store::may_preview_workers(&r.ctx) {
        return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant").into());
    }
    let rt =
        m.rt.as_ref().ok_or_else(|| BaseError::not_found("worker.unknown", "no such worker installed").with("worker", name.clone()))?;
    // before any input is read: the worker exists and needs no tools
    let roles = rt.workers().check_previewable(&name)?;
    if b.inputs.len() > MAX_INPUTS {
        return Err(BaseError::invalid("worker.too_large", "too many inputs").with("what", "inputs").with("max", MAX_INPUTS).into());
    }
    // the worker runs in one of the process's slots (`I3CM_WORKER_SLOTS`), on a thread of its own;
    // a preview over the slots waits up to 30 s, then `503 worker.busy`
    let bad = |d: &str| BaseError::invalid("worker.bad_input", d.to_string());
    let too_large = || {
        BaseError::invalid("worker.too_large", "the inputs exceed the limits of the preview")
            .with("what", "inputs")
            .with("maxBytes", MAX_INPUT_BYTES)
    };
    let read = |path: std::path::PathBuf| async move {
        tokio::fs::read(&path).await.map_err(|e| BaseError::internal(format!("file store: read: {e}")))
    };
    let mut inputs = vec![];
    let mut total: u64 = 0;
    for v in &b.inputs {
        if v.get("sha256").is_some() || v.get("content").is_some() || v.get("bytes").is_some() || v.get("base64").is_some() {
            return Err(bad("inputs are object ids or tickets, never checksums or bytes").into());
        }
        let i: PreviewInput = serde_json::from_value(v.clone()).map_err(|e| bad(&format!("not an input: {e}")))?;
        if !roles.is_empty() && !roles.contains(&i.name) {
            return Err(bad("the worker does not read an input of that name")
                .with("input", i.name.clone())
                .with("inputs", roles.clone())
                .into());
        }
        // by role: `content` is the object's content, any other declared name one of its texts
        let text_role = i.object.is_some() && !roles.is_empty() && i.name != "content";
        let (bytes, media) = match (i.object, i.ticket) {
            (Some(id), None) if text_role => {
                let (text, media) = m.store.text_by_name(&r.ctx, id, &i.name).await?;
                total += text.len() as u64;
                if total > MAX_INPUT_BYTES as u64 {
                    return Err(too_large().into());
                }
                (text.into_bytes(), media)
            }
            (Some(id), None) => {
                let info = m.store.content_info(&r.ctx, id).await?;
                total += info.size;
                if total > MAX_INPUT_BYTES as u64 {
                    return Err(too_large().into());
                }
                let data = match info.body {
                    i3cm_store::uploads::ContentBody::Bytes(b) => b,
                    i3cm_store::uploads::ContentBody::File { path, .. } => read(path).await?,
                };
                (data, info.media_type)
            }
            (None, Some(handle)) => {
                // size first, the connection back, then the file
                let (size, path) = {
                    let c = m.store.client().await?;
                    m.store.upload_file_on(&**c, &r.ctx, &handle).await?
                };
                total += size;
                if total > MAX_INPUT_BYTES as u64 {
                    return Err(too_large().into());
                }
                (read(path).await?, i.media_type.clone().unwrap_or_else(|| "application/octet-stream".into()))
            }
            _ => return Err(bad("an input names exactly one of `object` and `ticket`").into()),
        };
        inputs.push(Input { name: i.name, media_type: media, bytes });
    }
    let task = match &b.task {
        Value::Null => "{}".to_string(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    Ok(Json(rt.workers().preview(&name, &task, inputs).await?).into_response())
}

/// The installed package of a worker with its signature, for drones to verify and run (drones
/// of the tenant and tenant administrators).
async fn worker_package(State(m): State<Mods>, h: HeaderMap, Path(name): Path<String>) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    if !Store::may_fetch_workers(&r.ctx) {
        return Err(BaseError::not_found("rights.denied", "not allowed or not found").into());
    }
    let rt =
        m.rt.as_ref().ok_or_else(|| BaseError::not_found("worker.unknown", "no such worker installed").with("worker", name.clone()))?;
    let (pkg, sig, trusted, version) = rt.workers().package(&name)?;
    let mut hm = HeaderMap::new();
    hm.insert(header::CONTENT_TYPE, "application/gzip".parse().unwrap());
    hm.insert("I3cm-Worker-Version", version.parse().map_err(|_| BaseError::internal("worker version"))?);
    if let Some(s) = sig {
        hm.insert("I3cm-Signature", s.parse().map_err(|_| BaseError::internal("worker signature"))?);
        hm.insert("I3cm-Signature-Trusted", if trusted { "true" } else { "false" }.parse().unwrap());
    }
    Ok((hm, pkg).into_response())
}

#[derive(Deserialize, Default)]
struct RotateBody {
    #[serde(default)]
    ttl: Option<i64>,
}

/// `GET /v1/registry`: what the operator offers, for every signed-in caller.
async fn registry_offered(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.registry_offered(&r.ctx).await?))
}

#[derive(serde::Deserialize)]
struct InstallBody {
    name: String,
    version: Option<String>,
}

/// `POST /v1/installs` (`{"name", "version"?}`): install a module for the tenant; with
/// `?dry_run=true` (or a bare `?dry_run`) the same checks, nothing kept, and the report of what
/// the install would change in the tenant.
async fn install_create(
    State(s): State<Store>,
    h: HeaderMap,
    Query(q): Query<BTreeMap<String, String>>,
    Json(b): Json<InstallBody>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let dry = dry_run_asked(q.get("dry_run").map(String::as_str))?;
    Ok(Json(s.install_create_with(&r.ctx, &b.name, b.version.as_deref(), dry).await?))
}

/// Whether the query asks for a dry run: `dry_run` bare or `true`; `false` is none; another
/// value is refused, so that a typo never installs for real.
pub fn dry_run_asked(v: Option<&str>) -> Result<bool, BaseError> {
    match v {
        None | Some("false") => Ok(false),
        Some("" | "true") => Ok(true),
        Some(other) => Err(BaseError::invalid("install.bad_dry_run", "dry_run is true or false").with("dry_run", other.to_string())),
    }
}

/// `GET /v1/installs`: the tenant's installs.
async fn installs(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.installs(&r.ctx).await?))
}

/// `GET /v1/installs/{id}`.
async fn install_get(State(s): State<Store>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.install_get(&r.ctx, &id).await?))
}

/// `DELETE /v1/installs/{id}`: take an install back while it is not active.
async fn install_delete(State(s): State<Store>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.install_delete(&r.ctx, &id).await?))
}

async fn drone_rotate(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, b: Option<Json<RotateBody>>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let ttl = b.and_then(|Json(b)| b.ttl);
    Ok(Json(s.rotate_drone_token(&r.ctx, id, ttl).await?))
}

async fn workers(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.workers(&r.ctx).await?)))
}

async fn create_generator(State(s): State<Store>, h: HeaderMap, Json(b): Json<i3cm_store::generators::NewGenerator>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.create_generator(&r.ctx, &b).await?))
}

async fn generators(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.generators(&r.ctx).await?)))
}

async fn generator_notices(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.generator_notices(&r.ctx).await?)))
}

async fn generator(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.generator(&r.ctx, id).await?))
}

#[derive(Deserialize)]
struct PreviewQ {
    count: Option<usize>,
}

async fn generator_preview(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(q): Query<PreviewQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.generator_preview(&r.ctx, id, q.count.unwrap_or(5)).await?))
}

async fn update_generator(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(b): Json<i3cm_store::generators::GeneratorPatch>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.update_generator(&r.ctx, id, &b).await?))
}

async fn delete_generator(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.delete_generator(&r.ctx, id).await?;
    Ok(Json(json!({"deleted": id})))
}

async fn resume_generator(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.resume_generator(&r.ctx, id).await?))
}

async fn add_template(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Json(b): Json<Value>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.add_template(&r.ctx, id, &b).await?))
}

async fn put_template(State(s): State<Store>, h: HeaderMap, Path((id, tid)): Path<(Uuid, Uuid)>, Json(b): Json<Value>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.put_template(&r.ctx, id, tid, &b).await?))
}

async fn delete_template(State(s): State<Store>, h: HeaderMap, Path((id, tid)): Path<(Uuid, Uuid)>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.delete_template(&r.ctx, id, tid).await?;
    Ok(Json(json!({"deleted": tid})))
}

#[derive(Deserialize, Default)]
struct EventsQ {
    after: Option<i64>,
    wait: Option<u64>,
}

/// Events of a named filter: Server-Sent Events (`Accept: text/event-stream`, resumable with
/// `Last-Event-ID`) or a long poll (`?after=&wait=`) answering `{events, next}`.
async fn named_filters(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(json!({"filters": s.named_filters_for(&r.ctx)})))
}

/// Whether the server is stopping. The server puts it on the router (an `Extension`); open event
/// streams and long polls end as soon as it is set, so that a stopping server waits for none of
/// them. Without it (a router served by hand) they never see a stop.
#[derive(Clone, Default)]
pub struct Stopping(Option<tokio::sync::watch::Receiver<bool>>);

impl Stopping {
    /// Stopping once `rx` holds `true` (or its sender is gone).
    pub fn new(rx: tokio::sync::watch::Receiver<bool>) -> Self {
        Stopping(Some(rx))
    }

    /// Ends when the server stops; never without a receiver.
    pub async fn wait(&self) {
        match &self.0 {
            Some(rx) => {
                let mut rx = rx.clone();
                let _ = rx.wait_for(|stop| *stop).await;
            }
            None => std::future::pending().await,
        }
    }
}

async fn filter_events(
    State(s): State<Store>,
    h: HeaderMap,
    Path(name): Path<String>,
    Query(q): Query<EventsQ>,
    stopping: Option<axum::Extension<Stopping>>,
) -> R<Response> {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use futures_util::StreamExt;
    let stopping = stopping.map(|e| e.0).unwrap_or_default();
    let r = auth(&s, &h).await?;
    let (filter, _) = s.event_filter_for(&r.ctx, &name)?;
    let wait = q.wait.unwrap_or(0);
    if wait > i3cm_store::drones::MAX_EVENT_WAIT {
        return Err(BaseError::invalid("events.wait_too_long", "the wait of a long poll is too long")
            .with("limit", format!("{} s", i3cm_store::drones::MAX_EVENT_WAIT))
            .hint("poll again after the answer")
            .into());
    }
    let last_id = h.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<i64>().ok());
    let start = match last_id.or(q.after) {
        Some(a) => a,
        None => s.filter_event_head(&r.ctx, &filter).await?,
    };
    let slot = s.stream_slot(r.ctx.tenant)?;
    let sse = h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("text/event-stream"));
    let pause = std::time::Duration::from_millis(500);
    if !sse {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
        let mut cursor = start;
        let mut ctx = r.ctx.clone();
        let mut checked = std::time::Instant::now();
        loop {
            // a long poll checks token, account and rights again like an open stream does
            if checked.elapsed() >= event_recheck() {
                checked = std::time::Instant::now();
                let fresh = auth(&s, &h).await?;
                s.event_filter_for(&fresh.ctx, &filter)?;
                ctx = fresh.ctx;
            }
            let page = match s.filter_events(&mut ctx, &filter, cursor).await {
                Ok(p) => p,
                Err(e) => {
                    s.note_drone_error(&ctx, &e).await;
                    return Err(e.into());
                }
            };
            cursor = page.next;
            if !page.events.is_empty() || std::time::Instant::now() >= deadline {
                drop(slot);
                return Ok(Json(json!({"events": page.events, "next": cursor})).into_response());
            }
            if !page.more {
                // a stopping server answers at once: nothing new, poll again (elsewhere)
                tokio::select! {
                    _ = tokio::time::sleep(pause) => {}
                    _ = stopping.wait() => {
                        drop(slot);
                        return Ok(Json(json!({"events": [], "next": cursor})).into_response());
                    }
                }
            }
        }
    }
    // resumable? the first page is the start of the stream
    let mut ctx = r.ctx.clone();
    let first = match s.filter_events(&mut ctx, &filter, start).await {
        Ok(p) => p,
        Err(e) => {
            s.note_drone_error(&ctx, &e).await;
            return Err(e.into());
        }
    };
    struct St {
        s: Store,
        h: HeaderMap,
        ctx: i3cm_store::Ctx,
        filter: String,
        cursor: i64,
        more: bool,
        queue: std::collections::VecDeque<i3cm_store::drones::FilterEvent>,
        checked: std::time::Instant,
        done: bool,
        _slot: i3cm_store::drones::StreamSlot,
    }
    let st = St {
        s,
        h,
        ctx,
        filter,
        cursor: first.next,
        more: first.more,
        queue: first.events.into(),
        checked: std::time::Instant::now(),
        done: false,
        _slot: slot,
    };
    let stream = futures_util::stream::unfold(st, |mut st| async move {
        if st.done {
            // the slot is released with the state
            return None;
        }
        loop {
            // the caller's token, account and rights as they are now, not as at the start; checked
            // before queued events go out, and the queue (read with the old rights) is read again
            if st.checked.elapsed() >= event_recheck() {
                st.checked = std::time::Instant::now();
                let fresh = match auth(&st.s, &st.h).await {
                    Ok(r) => st.s.event_filter_for(&r.ctx, &st.filter).map(|_| r.ctx).map_err(ApiError::from),
                    Err(e) => Err(e),
                };
                match fresh {
                    Ok(c) => {
                        st.ctx = c;
                        if let Some(first) = st.queue.front() {
                            st.cursor = first.seq - 1;
                            st.queue.clear();
                            st.more = true;
                        }
                    }
                    Err(e) => {
                        st.done = true;
                        st.queue.clear();
                        return Some((Ok(Event::default().event("error").data(serde_json::to_string(&e.0).unwrap_or_default())), st));
                    }
                }
            }
            if let Some(e) = st.queue.pop_front() {
                let ev =
                    Event::default().id(e.seq.to_string()).event(e.kind.clone()).data(json!({"id": e.id, "filter": e.filter}).to_string());
                return Some((Ok::<_, std::convert::Infallible>(ev), st));
            }
            if !st.more {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            match st.s.filter_events(&mut st.ctx, &st.filter, st.cursor).await {
                Ok(p) => {
                    st.cursor = p.next;
                    st.more = p.more;
                    st.queue.extend(p.events);
                }
                Err(e) => {
                    // events.gone and every other error end the stream; the client reconnects
                    st.s.note_drone_error(&st.ctx, &e).await;
                    st.done = true;
                    return Some((Ok(Event::default().event("error").data(serde_json::to_string(&e).unwrap_or_default())), st));
                }
            }
        }
    });
    // a stopping server ends the stream; the client reconnects with Last-Event-ID
    let stream = stream.take_until(async move { stopping.wait().await });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15))).into_response())
}

/// How often an open event stream (and a long poll) checks the caller's token, account and
/// rights again, in seconds: 30 unless set shorter (tests).
static EVENT_RECHECK_SECS: AtomicU64 = AtomicU64::new(30);

/// Shorten the interval of the recheck of open event streams (1 to 30 s; for tests).
pub fn set_event_recheck_secs(secs: u64) {
    EVENT_RECHECK_SECS.store(secs.clamp(1, 30), Ordering::Relaxed);
}

fn event_recheck() -> std::time::Duration {
    std::time::Duration::from_secs(EVENT_RECHECK_SECS.load(Ordering::Relaxed))
}

/// The locks the caller holds.
async fn object_locks(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(json!({"locks": s.object_locks(&r.ctx, id).await?})))
}

/// A failed attempt of processing work (`base:Failure`): the kernel counts it.
/// An `Idempotency-Key` makes a repeat (a lost answer) get the first answer instead of counting
/// again.
async fn fail_attempt(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(b): Json<i3cm_store::failures::FailRequest>,
) -> R<Response> {
    let r = auth(&s, &h).await?;
    let idem = files::idem_start(&s, &r.ctx, &h, &format!("fail:{id}"), &serde_json::to_vec(&b).unwrap_or_default()).await?;
    let (store, ctx) = (s.clone(), r.ctx.clone());
    // drone errors are noted by the run, as for orders
    files::idem_run(s.clone(), r.ctx, idem, async move {
        store.fail(&ctx, id, &b).await.map(|a| serde_json::to_value(a).unwrap_or_default()).map_err(ApiError::from)
    })
    .await
}

#[derive(Deserialize)]
struct FailuresQuery {
    #[serde(default)]
    context: Option<String>,
    #[serde(rename = "type", default)]
    type_name: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

async fn failures(State(s): State<Store>, h: HeaderMap, Query(q): Query<FailuresQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.failures(&r.ctx, q.context.as_deref(), q.type_name.as_deref(), q.limit, lang_of(&h)).await?))
}

async fn failure_retry(State(s): State<Store>, h: HeaderMap, Path((id, t)): Path<(Uuid, String)>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.resolve_failure(&r.ctx, id, &t, false).await?))
}

async fn failure_discard(State(s): State<Store>, h: HeaderMap, Path((id, t)): Path<(Uuid, String)>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.resolve_failure(&r.ctx, id, &t, true).await?))
}

#[derive(Deserialize)]
struct SaveConflictsQuery {
    original: Option<Uuid>,
    since: Option<String>,
    limit: Option<i64>,
    after: Option<Uuid>,
}

/// `GET /v1/save-conflicts`: the caller's open save conflicts.
async fn save_conflicts(State(s): State<Store>, h: HeaderMap, Query(q): Query<SaveConflictsQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let mut list = s.save_conflicts(&r.ctx, q.original, q.since.as_deref(), q.limit, q.after).await?;
    // each case names its reason in the caller's language too (the catalog's text, else English)
    if let Some(cases) = list.get_mut("cases").and_then(Value::as_array_mut) {
        for case in cases {
            let text = case.get("reason").and_then(Value::as_str).and_then(|reason| {
                let key = format!("base-SaveConflict-reason-{reason}");
                s.i18n.text(&r.lang, &key).or_else(|| s.i18n.text(i3cm_core::i18n::DEFAULT_LANG, &key))
            });
            if let Some(o) = case.as_object_mut() {
                o.insert("reasonText".into(), text.map(Value::from).unwrap_or(Value::Null));
            }
        }
    }
    Ok(Json(list))
}

#[derive(Deserialize, Default)]
struct AcceptBody {
    #[serde(rename = "expectVersion")]
    expect_version: Option<i64>,
}

async fn save_conflict_accept(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    body: Option<Json<AcceptBody>>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let b = body.map(|b| b.0).unwrap_or_default();
    // the person's own lock on the original (`I3cm-Lock`), as on every writing request
    let mut ctx = r.ctx.clone();
    presented_locks(&h, &mut ctx);
    Ok(Json(s.save_conflict_accept(&ctx, id, b.expect_version).await?))
}

#[derive(Deserialize)]
struct KeepBody {
    room: String,
    #[serde(default)]
    types: Value,
    name: Option<String>,
}

async fn save_conflict_keep(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Json(b): Json<KeepBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let mut ctx = r.ctx.clone();
    presented_locks(&h, &mut ctx);
    Ok(Json(s.save_conflict_keep(&ctx, id, &b.room, &b.types, b.name.as_deref()).await?))
}

async fn save_conflict_discard(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.save_conflict_discard(&r.ctx, id).await?))
}

async fn held_locks(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(json!({"locks": s.held_locks(&r.ctx).await?})))
}

async fn refresh_lock(State(s): State<Store>, h: HeaderMap, Path(id): Path<String>, body: Option<Json<RefreshBody>>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let ttl = body.map(|b| b.0.ttl).unwrap_or_default();
    Ok(Json(json!({"lock": id, "expires": s.refresh_lock(&r.ctx, &id, ttl).await?})))
}

#[derive(Deserialize)]
struct ReleaseBody {
    ids: Vec<Uuid>,
}

/// Release some objects of a lock; the others stay locked.
async fn release_part(State(s): State<Store>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<ReleaseBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let left = s.release_objects(&r.ctx, &id, false, Some(&b.ids)).await?;
    Ok(Json(json!({"lock": id, "released": b.ids, "remaining": left})))
}

async fn release_lock(State(s): State<Store>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<BreakQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.release_lock(&r.ctx, &id, q.brk).await?;
    Ok(Json(json!({"lock": id, "released": true})))
}

async fn tx_begin(State(s): State<Store>, h: HeaderMap, body: Option<Json<i3cm_store::transactions::BeginRequest>>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let b = body.map(|b| b.0).unwrap_or_default();
    Ok(Json(s.begin_transaction(&r.ctx, &b).await?))
}

#[derive(Deserialize)]
struct TxListQ {
    #[serde(default)]
    all: bool,
    #[serde(default)]
    state: Option<String>,
}

async fn tx_list(State(s): State<Store>, h: HeaderMap, Query(q): Query<TxListQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(json!({"items": s.transactions(&r.ctx, q.all, q.state.as_deref()).await?})))
}

async fn tx_one(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.transaction_info(&r.ctx, id).await?))
}

async fn tx_resume(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.resume_transaction(&r.ctx, id).await?))
}

async fn tx_locks(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(b): Json<i3cm_store::leases::LockRequest>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.lock_for_transaction(&r.ctx, id, &b).await?).unwrap_or_default()))
}

#[derive(Deserialize)]
struct TxObjectsQ {
    #[serde(default)]
    after: Option<Uuid>,
}

async fn tx_objects(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(q): Query<TxObjectsQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.transaction_objects(&r.ctx, id, q.after, lang_of(&h)).await?))
}

async fn tx_end(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    body: Option<Json<i3cm_store::transactions::EndRequest>>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let b = body.map(|b| b.0).unwrap_or_default();
    // an end, once begun, runs to `committed` or `aborted` in a task of its own: a client that
    // closes the connection meanwhile (a long end) neither cuts it off nor leaves it `ending`;
    // it reads the outcome with `GET /v1/transactions/{id}`
    let ctx = r.ctx.clone();
    let res = tokio::spawn(async move { s.end_transaction(&ctx, id, &b).await })
        .await
        .map_err(|e| BaseError::internal(format!("the end of the transaction stopped: {e}")))??;
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

async fn tx_rollback(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.rollback_transaction(&r.ctx, id).await?))
}

async fn tx_break(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.break_transaction(&r.ctx, id).await?))
}

async fn me(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth_describe(&s, &h).await?;
    // a tenant still syncing: who the caller is and where, nothing read with rights not yet synced
    if !s.tenant_open(r.ctx.tenant).await? {
        let name = s.tenant_name(r.ctx.tenant).await?;
        return Ok(Json(json!({ "id": r.ctx.me(), "_tenant": { "id": r.ctx.tenant, "name": name, "syncing": true } })));
    }
    let mut v = serde_json::to_value(s.get_object(&r.ctx, r.ctx.me(), None, &r.lang).await?).unwrap_or_default();
    let name = s.tenant_name(r.ctx.tenant).await?;
    if let Some(o) = v.as_object_mut() {
        let since = if r.ctx.development { s.development_since(r.ctx.tenant).await? } else { None };
        o.insert("_tenant".into(), json!({ "id": r.ctx.tenant, "name": name, "development": r.ctx.development, "developmentSince": since, "timeZone": r.ctx.time_zone, "effectiveTimeZone": s.zone_of(&r.ctx).label() }));
    }
    Ok(Json(v))
}

/// `PUT /v1/tenant/time-zone {"timeZone": "Europe/Berlin" | null}`: the zone `today()` is the
/// calendar day of in this tenant (tenant administrators only).
async fn set_time_zone(State(s): State<Store>, h: HeaderMap, Json(body): Json<Value>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let zone = match body.get("timeZone") {
        Some(Value::String(z)) => Some(z.clone()),
        Some(Value::Null) | None => None,
        Some(_) => {
            return Err(BaseError::invalid("tenant.bad_time_zone", "timeZone is a time zone name or null")
                .hint("send {\"timeZone\": \"Europe/Berlin\"}")
                .into());
        }
    };
    let set = s.set_time_zone(&r.ctx, zone.as_deref()).await?;
    Ok(Json(json!({ "timeZone": set })))
}

/// `PUT /v1/tenant/search-configs {"configs": ["simple", "german_compound"] | null}`: the text
/// search configurations of the tenant (tenant administrators only); the index is rebuilt with
/// them in the background.
async fn set_search_configs(State(s): State<Store>, h: HeaderMap, Json(body): Json<Value>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let list = match body.get("configs") {
        Some(Value::Array(a)) => Some(
            a.iter()
                .map(|v| v.as_str().map(String::from).ok_or(()))
                .collect::<std::result::Result<Vec<_>, ()>>()
                .map_err(|_| BaseError::invalid("search.bad_configs", "configs is a list of names"))?,
        ),
        Some(Value::Null) | None => None,
        Some(_) => {
            return Err(BaseError::invalid("search.bad_configs", "configs is a list of names or null")
                .hint("send {\"configs\": [\"simple\", \"german_compound\"]}")
                .into());
        }
    };
    let set = s.set_search_configs(&r.ctx, list).await?;
    let (used, warnings) = s.effective_configs(&set);
    Ok(Json(json!({ "configs": set, "used": used, "warnings": warnings })))
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
    types: Option<String>,
    room: Option<String>,
    #[serde(rename = "where")]
    where_: Option<String>,
    cfg: Option<String>,
    limit: Option<i64>,
    after: Option<String>,
    #[serde(default)]
    prefix: bool,
    #[serde(default)]
    all: bool,
    /// `declared`: the hits' default views without view providers.
    views: Option<String>,
}

/// `GET /v1/search?q=…`: full-text search over the objects the caller may read, best first; the
/// marker of the next page comes in `I3cm-Next`.
async fn search(State(s): State<Store>, h: HeaderMap, Query(p): Query<SearchParams>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let room = match p.room.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
        None => None,
        Some(x) => {
            Some(Uuid::parse_str(x).map_err(|_| BaseError::invalid("object.bad_id", "room is not a UUID").with("room", x.to_string()))?)
        }
    };
    let q = i3cm_store::search::SearchQuery {
        q: p.q.unwrap_or_default(),
        types: p
            .types
            .as_deref()
            .map(|t| t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
            .unwrap_or_default(),
        room,
        where_: p.where_,
        cfg: p.cfg,
        limit: p.limit.unwrap_or(20),
        after: p.after,
        prefix: p.prefix,
        all: p.all,
        views: true,
        declared: declared_views(p.views.as_deref())?,
    };
    if !(1..=100).contains(&q.limit) {
        return Err(BaseError::invalid("value.out_of_range", "limit is 1 to 100").with("limit", q.limit).into());
    }
    let res = s.search(&r.ctx, &q, &r.lang).await?;
    let mut resp = Json(res.body).into_response();
    content_language(&mut resp, &r.lang);
    if let Some(n) = res.next.and_then(|n| axum::http::HeaderValue::from_str(&n).ok()) {
        resp.headers_mut().insert("i3cm-next", n);
    }
    Ok(resp)
}

/// A QR code as SVG for a text or a SEPA credit transfer (`{"girocode": {...}}`, EPC069-12).
/// Any signed-in caller; nothing of the tenant is read or written, so it answers while the
/// tenant still syncs. The SVG holds only paths drawn by the encoder, never text of the caller.
async fn qr(State(s): State<Store>, h: HeaderMap, body: Bytes) -> R<Response> {
    auth_describe(&s, &h).await?;
    let body = std::str::from_utf8(&body).map_err(|_| BaseError::invalid("qr.bad_request", "the body is not UTF-8"))?;
    let q = i3cm_core::qr::render(&i3cm_core::qr::parse_request(body)?)?;
    let mut resp = ([(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")], q.svg).into_response();
    files::untrusted(resp.headers_mut());
    Ok(resp)
}

async fn my_groups(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.my_groups(&r.ctx, &r.lang).await?).unwrap_or_default()))
}

async fn members(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(t): Query<Transitive>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.members(&r.ctx, id, t.transitive, &r.lang).await?).unwrap_or_default()))
}

async fn rooms(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.module_rooms(&r.ctx).await?).unwrap_or_default()))
}

async fn room_children(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.room_children(&r.ctx, id, &r.lang).await?).unwrap_or_default()))
}

async fn room_objects(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(p): Query<Page>,
    Query(slot): Query<SearchSlot>,
) -> R<Response> {
    let r = auth(&s, &h).await?;
    let (v, next) = s
        .room_objects_page_q(
            &r.ctx,
            id,
            p.limit.unwrap_or(100).clamp(1, 1000),
            p.offset.unwrap_or(0).max(0),
            slot.q.as_deref(),
            slot.prefix,
            &r.lang,
        )
        .await?;
    // the body stays the list; the offset of the next page comes in `I3cm-Next` (absent at the
    // real end), as for the ends of an object
    let mut resp = Json(serde_json::to_value(v).unwrap_or_default()).into_response();
    if let Some(n) = next {
        resp.headers_mut().insert("i3cm-next", axum::http::HeaderValue::from(n));
    }
    Ok(resp)
}

#[derive(Deserialize)]
struct ParkQuery {
    after: Option<Uuid>,
    limit: Option<i64>,
}

/// A page of the objects in a module's park room, for a tenant administrator; recorded.
async fn park_objects(State(s): State<Store>, h: HeaderMap, Path(module): Path<String>, Query(q): Query<ParkQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let page = s.park_objects(&r.ctx, &module, q.after, q.limit.unwrap_or(100).clamp(1, 1000), &r.lang).await?;
    Ok(Json(serde_json::to_value(page).unwrap_or_default()))
}

/// One object of a module's park room, for a tenant administrator; recorded.
async fn park_object(State(s): State<Store>, h: HeaderMap, Path((module, id)): Path<(String, Uuid)>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.park_object(&r.ctx, &module, id, &r.lang).await?).unwrap_or_default()))
}

#[derive(Deserialize, Default)]
struct FolderQuery {
    q: Option<String>,
    of: Option<Uuid>,
    cursor: Option<String>,
    limit: Option<i64>,
}

/// The top folders the caller reads (those without a parent folder), or with `of` the folders of
/// one object; paged by `cursor` (the `next` of the previous page).
async fn folders(State(s): State<Store>, h: HeaderMap, Query(f): Query<FolderQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let limit = f.limit.unwrap_or(i3cm_store::folders::DEFAULT_PAGE);
    let p = s.folders(&r.ctx, f.q.as_deref(), f.of, f.cursor.as_deref(), limit, &r.lang).await?;
    Ok(Json(json!({"folders": p.entries, "next": p.next, "typeTitles": p.type_titles})))
}

async fn folder(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.folder(&r.ctx, id, &r.lang).await?))
}

async fn folder_children(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(f): Query<FolderQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let limit = f.limit.unwrap_or(i3cm_store::folders::DEFAULT_PAGE);
    let p = s.folder_children(&r.ctx, id, f.cursor.as_deref(), limit, &r.lang).await?;
    Ok(Json(json!({"children": p.entries, "next": p.next, "typeTitles": p.type_titles})))
}

async fn folder_items(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(f): Query<FolderQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let limit = f.limit.unwrap_or(i3cm_store::folders::DEFAULT_PAGE);
    Ok(Json(s.folder_items(&r.ctx, id, f.cursor.as_deref(), f.q.as_deref(), limit, &r.lang).await?))
}

#[derive(Deserialize)]
struct FileBody {
    object: Uuid,
}

#[derive(Deserialize)]
struct NameBody {
    name: String,
}

#[derive(Deserialize)]
struct MkdirBody {
    name: String,
    /// The folder type of the new sub-folder (default: the parent's).
    #[serde(rename = "type")]
    type_name: Option<String>,
}

/// File an object in a folder: a link in `items` (write on the folder, read on the object).
async fn folder_file(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(d): Query<DryRun>,
    Json(b): Json<FileBody>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.orthogonal_folder(&r.ctx, id).await?;
    let op = Op::Link {
        reference: i3cm_core::catalog::FOLDER_ITEMS.into(),
        from: id.to_string(),
        to: b.object.to_string(),
        rank: None,
        replace: false,
    };
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![op], ..Default::default() }).await
}

/// Take an object out of a folder (every link that files it there); an entry the caller cannot
/// read answers as a missing one (`folder.item_unknown`).
async fn folder_unfile(
    State(s): State<Store>,
    h: HeaderMap,
    Path((id, object)): Path<(Uuid, Uuid)>,
    Query(d): Query<DryRun>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let links = s.folder_item_links(&r.ctx, id, object).await?;
    let ops = links
        .into_iter()
        .map(|l| Op::Unlink { reference: Some(i3cm_core::catalog::FOLDER_ITEMS.into()), id: l.to_string(), end: None, target: None })
        .collect();
    run(&s, &h, Order { dry_run: d.dry_run, ops, ..Default::default() }).await
}

/// A new sub-folder: in the rooms the folder lies in of its own, and a part of it.
async fn folder_mkdir(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(d): Query<DryRun>,
    Json(b): Json<MkdirBody>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.orthogonal_folder(&r.ctx, id).await?;
    let t = match b.type_name {
        Some(t) => s.check_folder_type(&r.ctx, &t)?,
        None => s.folder_type_of(&r.ctx, id).await?,
    };
    let mut values = Map::new();
    values.insert("name".into(), Value::String(b.name));
    let fallback = s.folder_room(&r.ctx, id, &t).await?.map(|r| r.to_string());
    let create = Op::Create {
        local: Some("folder".into()),
        room: None,
        types: [(t, values)].into(),
        // where the folder lies of its own, else where it lies through its whole
        same_rooms_as: Some(i3cm_store::order::SameRooms::WithFallback(i3cm_store::order::SameRoomsOf { of: id.to_string(), fallback })),
        same_whole_as: None,
    };
    let link = Op::Link {
        reference: i3cm_core::catalog::FOLDER_PARENT.into(),
        from: "folder".into(),
        to: id.to_string(),
        rank: None,
        replace: false,
    };
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![create, link], ..Default::default() }).await
}

async fn folder_rename(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(d): Query<DryRun>,
    Json(b): Json<NameBody>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.orthogonal_folder(&r.ctx, id).await?;
    let mut values = Map::new();
    values.insert("name".into(), Value::String(b.name));
    let op = Op::Update { id: id.to_string(), types: [(i3cm_core::catalog::FOLDER.to_string(), values)].into() };
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![op], ..Default::default() }).await
}

/// Delete a folder: its sub-folders and compartments go with it, what it files stays.
async fn folder_delete(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(d): Query<DryRun>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.orthogonal_folder(&r.ctx, id).await?;
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![Op::Delete { id: id.to_string() }], ..Default::default() }).await
}

async fn room_path(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let path = s.room_path(&r.ctx, id, &r.lang).await?;
    // each room with its kind (null without one)
    let kinds = s.room_kinds_of(&r.ctx, &path.iter().map(|x| x.id).collect::<Vec<_>>()).await?;
    let mut out = vec![];
    for (x, k) in path.into_iter().zip(kinds) {
        let mut v = serde_json::to_value(x).unwrap_or_default();
        v["kind"] = json!(k);
        out.push(v);
    }
    Ok(Json(Value::Array(out)))
}

/// The seats of a room with their holders (`GET /v1/rooms/{id}/seats`).
async fn room_seats(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.room_seats(&r.ctx, id, &r.lang).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HolderBody {
    holder: Uuid,
}

/// Seat a holder (`POST /v1/rooms/{id}/seats/{seat}/holders {"holder"}`): the order op `seat`.
async fn seat_holder(
    State(s): State<Store>,
    h: HeaderMap,
    Path((id, seat)): Path<(Uuid, String)>,
    Query(d): Query<DryRun>,
    Json(b): Json<HolderBody>,
) -> R<Json<Value>> {
    let op = Op::Seat { room: id.to_string(), seat, holder: b.holder.to_string() };
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![op], ..Default::default() }).await
}

/// Take a holder off a seat (`DELETE /v1/rooms/{id}/seats/{seat}/holders/{holder}`): the order
/// op `unseat`.
async fn unseat_holder(
    State(s): State<Store>,
    h: HeaderMap,
    Path((id, seat, holder)): Path<(Uuid, String, Uuid)>,
    Query(d): Query<DryRun>,
) -> R<Json<Value>> {
    let op = Op::Unseat { room: id.to_string(), seat, holder: holder.to_string() };
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![op], ..Default::default() }).await
}

/// A room's protection against writing (`GET /v1/rooms/{id}`).
async fn room_get(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.room_protection(&r.ctx, id).await?))
}

/// Protect a room against writing (`POST /v1/rooms/{id}/protect`): the order op `protect`.
async fn room_protect(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(d): Query<DryRun>) -> R<Json<Value>> {
    let op = Op::Protect { room: id.to_string() };
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![op], ..Default::default() }).await
}

/// Lift the protection of a room (`POST /v1/rooms/{id}/unprotect`): the order op `unprotect`.
async fn room_unprotect(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(d): Query<DryRun>) -> R<Json<Value>> {
    let op = Op::Unprotect { room: id.to_string() };
    run(&s, &h, Order { dry_run: d.dry_run, ops: vec![op], ..Default::default() }).await
}

/// The seats the caller holds, itself or through its groups (`GET /v1/me/seats`).
async fn my_seats(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.my_seats(&r.ctx, &r.lang).await?))
}

/// The seats a carrier holds in the rooms the caller reads (`GET /v1/carriers/{id}/seats`).
async fn carrier_seats(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.carrier_seats(&r.ctx, id, &r.lang).await?))
}

/// The types of the modules active in the tenant, in short: what a newcomer needs to write a first
/// object (required attributes, value kinds). `GET /v1/types/{t}` gives one type in full.
async fn types(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth_describe(&s, &h).await?;
    let out: Vec<Value> = s
        .model
        .catalog
        .types
        .iter()
        .filter(|t| !r.ctx.inactive.contains(&t.ns))
        .map(|t| {
            let attrs: Map<String, Value> = t.attributes.iter().map(|a| (a.name.clone(), json!(attr_kind(&a.vt)))).collect();
            let required: Vec<&str> = t.attributes.iter().filter(|a| a.required).map(|a| a.name.as_str()).collect();
            json!({"type": t.name, "abstract": t.is_abstract, "extends": t.extends, "required": required, "attributes": attrs})
        })
        .collect();
    Ok(Json(Value::Array(out)))
}

fn attr_kind(vt: &i3cm_core::catalog::ValueType) -> String {
    serde_json::to_value(vt).ok().and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string)).unwrap_or_default()
}

/// One type of an active module in full (attributes with their value types, requires, content,
/// texts) and the references that end at it.
async fn type_info(State(s): State<Store>, h: HeaderMap, Path(t): Path<String>) -> R<Json<Value>> {
    let r = auth_describe(&s, &h).await?;
    let cat = &s.model.catalog;
    let Some(def) = cat.types.iter().find(|d| d.name == t && !r.ctx.inactive.contains(&d.ns)) else {
        return Err(BaseError::not_found("type.unknown", "no such type in an active module")
            .with("type", t)
            .hint("GET /v1/types lists the types of the active modules")
            .into());
    };
    // only references of active modules whose other end is a type of an active module
    let active = |name: &str| !r.ctx.inactive.contains(name.split(':').next().unwrap_or(name));
    let refs: Vec<&i3cm_core::catalog::RefDef> = cat
        .references
        .iter()
        .filter(|x| x.holder.type_name == t || x.target.type_name == t)
        .filter(|x| active(&x.name) && active(&x.holder.type_name) && active(&x.target.type_name))
        .collect();
    // whether objects of the type can be cloned, and whether a clone leaves the type out
    let clonable = !s.model.not_clonable(&t);
    let drops = s.model.drops_on_clone(&t);
    // a reference the kernel derives from seats names them (`derived.seat`; a list for several)
    let refs: Vec<Value> = refs
        .into_iter()
        .map(|x| {
            let mut v = serde_json::to_value(x).unwrap_or_default();
            if let Some(src) = &x.seat {
                let names: Vec<String> = src.seats.iter().map(|n| format!("{}/{n}", src.kind)).collect();
                let seat = if names.len() == 1 { json!(names[0]) } else { json!(names) };
                v["derived"] = json!({"seat": seat});
            }
            v
        })
        .collect();
    Ok(Json(json!({"type": def, "references": refs, "clonable": clonable, "leftOutOnClone": drops})))
}

async fn list(State(s): State<Store>, h: HeaderMap, Path(t): Path<String>, Query(q): Query<ListQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.list(&r.ctx, &t, &q, &r.lang).await?).unwrap_or_default()))
}

async fn groups(State(s): State<Store>, h: HeaderMap, Path(t): Path<String>, Query(q): Query<GroupQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let lq = ListQuery { from: q.from, to: q.to, ..Default::default() };
    Ok(Json(Value::Array(s.group_counts(&r.ctx, &t, &q.attr, &q.unit, &lq).await?)))
}

async fn profiles(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.profiles(&r.ctx).await?)))
}

async fn assign(State(s): State<Store>, h: HeaderMap, Json(b): Json<AssignBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let id = s.assign_masked(&r.ctx, &b.profile, b.carrier, b.room, b.mask.as_deref()).await?;
    Ok(Json(json!({"id": id})))
}

#[derive(Deserialize)]
struct AssignmentQuery {
    carrier: Option<Uuid>,
}

async fn assignments(State(s): State<Store>, h: HeaderMap, Query(q): Query<AssignmentQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.assignments(&r.ctx, q.carrier).await?)))
}

async fn unassign(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let txn = s.unassign(&r.ctx, id).await?;
    Ok(Json(json!({"ended": id, "txn": txn})))
}

async fn token(State(s): State<Store>, h: HeaderMap, Json(b): Json<TokenBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let t = s.create_token_with(&r.ctx, &r.auth, b.account, b.label.as_deref(), b.ttl, b.purpose.as_deref()).await?;
    Ok(Json(serde_json::to_value(t).unwrap_or_default()))
}

async fn tokens(State(s): State<Store>, h: HeaderMap, Query(q): Query<TokenQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.tokens(&r.ctx, q.account).await?).unwrap_or_default()))
}

async fn revoke(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    s.revoke_credential(&r.ctx, id, None).await?;
    Ok(Json(json!({"revoked": id})))
}

#[derive(Deserialize, Default)]
struct NodeQ {
    #[serde(default)]
    node: String,
    name: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    /// Keyset paging: the last node id of the previous page.
    after: Option<String>,
}

#[derive(Deserialize)]
struct ExprQ {
    expr: String,
}

async fn aspects(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.aspect_list(&r.ctx, &r.lang))))
}

async fn aspect_children(
    State(s): State<Store>,
    h: HeaderMap,
    Path(a): Path<String>,
    Query(q): Query<NodeQ>,
    Query(slot): Query<SearchSlot>,
) -> R<Response> {
    let r = auth(&s, &h).await?;
    let (nodes, next) = s
        .aspect_children_q(
            &r.ctx,
            &a,
            &q.node,
            &r.lang,
            i3cm_store::aspect::Page { offset: q.offset.unwrap_or(0).max(0), limit: q.limit, after: q.after.clone() },
            slot.q.as_deref(),
            slot.prefix,
        )
        .await?;
    // the node to go on after, absent at the end of the listing
    let mut resp = Json(serde_json::to_value(nodes).unwrap_or_default()).into_response();
    if let Some(n) = next.and_then(|n| axum::http::HeaderValue::from_bytes(n.as_bytes()).ok()) {
        resp.headers_mut().insert("i3cm-next", n);
    }
    Ok(resp)
}

async fn aspect_path(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Query(q): Query<NodeQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.aspect_path(&r.ctx, &a, &q.node, &r.lang).await?).unwrap_or_default()))
}

#[derive(Deserialize)]
struct LocateBody {
    ids: Vec<Uuid>,
}

/// `POST /v1/aspects/{a}/locate` `{"ids": [...]}` (at most 100): per object the chain of nodes
/// from the top of the view down to its node, as `GET /v1/aspects/{a}/path` gives it, so a client
/// reloads the nodes above changed objects without knowing the tree; `null` for an object the
/// caller cannot read or the view does not show. An object under several groups (a list
/// attribute) is located under the first.
async fn aspect_locate(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Json(b): Json<LocateBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    // a view of a module not active in the tenant does not exist for it
    if r.ctx.inactive.contains(i3cm_core::Model::module_of(&a)) {
        return Err(BaseError::not_found("aspect.unknown", "unknown aspect").with("aspect", a).into());
    }
    if b.ids.len() > 100 {
        return Err(BaseError::invalid("aspect.too_many_ids", "at most 100 objects at once").with("max", 100).into());
    }
    let mut out = serde_json::Map::new();
    for id in b.ids {
        let chain = match s.aspect_path(&r.ctx, &a, &format!("o:{id}"), &r.lang).await {
            Ok(v) if v.last().is_some_and(|n| n.id == Some(id)) => serde_json::to_value(v).unwrap_or_default(),
            Ok(_) => Value::Null,
            // an unknown view stays an error, so does a failure; an object that cannot be shown
            // (not found, not readable) is null
            Err(e) if e.error_id == "aspect.unknown" || e.kind != i3cm_core::ErrorKind::NotFound => return Err(e.into()),
            Err(_) => Value::Null,
        };
        out.insert(id.to_string(), chain);
    }
    Ok(Json(Value::Object(out)))
}

async fn aspect_node(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Query(q): Query<NodeQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.aspect_node(&r.ctx, &a, &q.node, &r.lang).await?).unwrap_or_default()))
}

#[derive(Deserialize)]
struct FunctionQ {
    #[serde(default)]
    node: String,
    name: String,
}

/// `POST /v1/aspects/{a}/function?node=&name=`: run the user function `name` of the node: the
/// operation it names (of the aspect's module), in the caller's identity, with the body as its
/// parameters and `_context` (`aspect`, `node`, `object`, `type`) set by the kernel. The node is
/// resolved with the caller's rights first; a function the node does not declare is
/// `aspect.unknown_function`. The answer is the operation's, with `_written`.
async fn aspect_function(
    State(m): State<Mods>,
    h: HeaderMap,
    Path(a): Path<String>,
    Query(q): Query<FunctionQ>,
    body: Option<Json<Value>>,
) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    let rt = m.rt.as_ref().ok_or_else(|| BaseError::not_found("module.no_runtime", "this server runs without module code"))?;
    let detail = m.store.aspect_node(&r.ctx, &a, &q.node, &r.lang).await?;
    let unknown = || {
        BaseError::not_found("aspect.unknown_function", "the node has no such function")
            .with("aspect", a.clone())
            .with("function", q.name.clone())
    };
    let f = detail.functions.iter().find(|f| f["name"] == q.name.as_str()).ok_or_else(unknown)?;
    // a function with a url is a page of the module, not run by the kernel
    let op = f["op"]
        .as_str()
        .ok_or_else(|| unknown().hint("this function opens a page of the module (its url); the kernel runs only functions with an op"))?;
    let (module, name) = op.split_once(':').ok_or_else(unknown)?;
    let mut params = match body.map(|Json(v)| v) {
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(Value::Object(o)) => o,
        Some(_) => return Err(BaseError::invalid("aspect.bad_params", "the parameters of a function are an object").into()),
    };
    // the kernel's: a caller's own `_context` is replaced
    params
        .insert("_context".into(), json!({"aspect": a, "node": detail.node.node, "object": detail.node.id, "type": detail.node.type_name}));
    let params = Value::Object(params);
    // a repeat with the same Idempotency-Key answers the first run, as for operations
    let idem =
        files::idem_start(&m.store, &r.ctx, &h, &format!("fn:{a}/{}/{}", q.node, q.name), &serde_json::to_vec(&params).unwrap_or_default())
            .await?;
    let (rt, mut ctx) = (rt.clone(), r.ctx.clone());
    presented_locks(&h, &mut ctx);
    if let files::Idem::Key(k) = &idem {
        ctx.order.idem = Some(k.clone());
    }
    let (module, name) = (module.to_string(), name.to_string());
    let secret = rt.secret_result(&module, &name);
    files::idem_run_secret(m.store.clone(), r.ctx, idem, secret, async move {
        match rt.run_op(&ctx, &module, &name, &params, Some("api")).await {
            Err(e) if e.error_id == "order.retry" => rt.run_op(&ctx, &module, &name, &params, Some("api")).await,
            other => other,
        }
        .map_err(ApiError::from)
    })
    .await
}

/// `GET /v1/aspects/{a}/data?node=o:<id>`: the node's data as raw values, rights as the view.
async fn aspect_data(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Query(q): Query<NodeQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.aspect_data(&r.ctx, &a, &q.node).await?))
}

#[derive(Deserialize)]
struct TabQ {
    #[serde(default)]
    node: String,
    tab: String,
    offset: Option<i64>,
    limit: Option<i64>,
    sort: Option<usize>,
    #[serde(default)]
    desc: bool,
    format: Option<String>,
}

/// One tab of an object node: JSON paged (`offset`, `limit`, default 100), or every row as
/// `format=csv` / `format=xlsx` for download. Sorting by column index, done by the server.
async fn aspect_tab(
    State(s): State<Store>,
    h: HeaderMap,
    Path(a): Path<String>,
    Query(q): Query<TabQ>,
    Query(slot): Query<SearchSlot>,
) -> R<Response> {
    let r = auth(&s, &h).await?;
    let format = q.format.as_deref().unwrap_or("json");
    let page = match format {
        "json" => i3cm_store::aspect::Page { offset: q.offset.unwrap_or(0).max(0), limit: Some(q.limit.unwrap_or(100)), after: None },
        "csv" | "xlsx" => i3cm_store::aspect::Page { offset: 0, limit: None, after: None },
        _ => return Err(BaseError::invalid("tab.bad_format", "format is json, csv or xlsx").with("format", format).into()),
    };
    let t = s.aspect_tab_q(&r.ctx, &a, &q.node, &q.tab, q.sort.map(|c| (c, q.desc)), page, slot.q.as_deref(), slot.prefix, &r.lang).await?;
    if format == "json" {
        return Ok(Json(serde_json::to_value(t).unwrap_or_default()).into_response());
    }
    // a tab without columns exports the display names
    let head: Vec<String> = if t.columns.is_empty() { vec!["Name".into()] } else { t.columns.clone() };
    let rows: Vec<Vec<String>> = t
        .rows
        .iter()
        .map(|row| {
            if t.columns.is_empty() {
                vec![row.display_name.clone()]
            } else {
                row.cells.iter().map(i3cm_store::aspect::cell_text).collect()
            }
        })
        .collect();
    let file: String = t.label.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let (body, media) = if format == "csv" {
        let field = |x: &str| if x.contains([',', '"', '\n', '\r']) { format!("\"{}\"", x.replace('"', "\"\"")) } else { x.to_string() };
        let mut out = String::from("\u{feff}");
        for line in std::iter::once(&head).chain(rows.iter()) {
            out.push_str(&line.iter().map(|x| field(x)).collect::<Vec<_>>().join(","));
            out.push_str("\r\n");
        }
        (out.into_bytes(), "text/csv; charset=utf-8")
    } else {
        (
            xlsx(&t.label, &head, &rows).map_err(|e| BaseError::internal(format!("export failed: {e}")))?,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        )
    };
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, media.to_string()),
            (header::CONTENT_DISPOSITION, files::content_disposition("attachment", &format!("{file}.{format}"))),
        ],
        body,
    )
        .into_response())
}

fn xlsx(sheet: &str, head: &[String], rows: &[Vec<String>]) -> Result<Vec<u8>, rust_xlsxwriter::XlsxError> {
    use rust_xlsxwriter::{Format, Workbook};
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let name: String = sheet.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
    if !name.is_empty() {
        ws.set_name(name)?;
    }
    let bold = Format::new().set_bold();
    for (c, h) in head.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, h, &bold)?;
    }
    for (r, row) in rows.iter().enumerate() {
        for (c, x) in row.iter().enumerate() {
            ws.write_string(r as u32 + 1, c as u16, x)?;
        }
    }
    ws.set_freeze_panes(1, 0)?;
    ws.autofit();
    wb.save_to_buffer()
}

async fn aspect_file(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Query(q): Query<NodeQ>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let name = q.name.ok_or_else(|| BaseError::invalid("aspect.no_file", "name required"))?;
    match s.aspect_file_source(&r.ctx, &a, &q.node, &name).await? {
        i3cm_store::aspect::FileSource::Content(info) => files::stream(&h, info, false).await,
        i3cm_store::aspect::FileSource::Text(data, media) => {
            let mut resp = (StatusCode::OK, [(header::CONTENT_TYPE, media)], data).into_response();
            files::untrusted(resp.headers_mut());
            Ok(resp)
        }
    }
}

async fn eval_path(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Query(q): Query<ExprQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.eval_path(&r.ctx, id, &q.expr).await?)))
}

async fn aspect_entry(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Query(q): Query<NodeQ>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(serde_json::to_value(s.aspect_entry(&r.ctx, &a, &q.node, q.name.as_deref(), &r.lang).await?).unwrap_or_default()))
}

async fn write_one(s: &Store, h: &HeaderMap, item: i3cm_store::write::WriteItem) -> R<Json<Value>> {
    let r = auth(s, h).await?;
    let lang = r.lang.clone();
    // like a direct write: presented locks, `If-Match` on the object behind the node, one repeat
    let mut base = r.ctx.clone();
    presented_locks(h, &mut base);
    if let (Some(v), Some(id)) = (if_match(h)?, item.node.strip_prefix("o:").and_then(|x| Uuid::parse_str(x).ok())) {
        base.order.expect.insert(id, v);
    }
    let items = [item];
    let res = retried(s, &base, || {
        let mut c = base.clone();
        let items = &items;
        let lang = &lang;
        async move { s.write_files(&mut c, items, lang).await }
    })
    .await?;
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

/// Write a file of a view node (content or text of the object behind it).
async fn put_aspect_file(
    State(s): State<Store>,
    h: HeaderMap,
    Path(a): Path<String>,
    Query(q): Query<NodeQ>,
    body: axum::body::Bytes,
) -> R<Json<Value>> {
    let name = q.name.clone().ok_or_else(|| BaseError::invalid("aspect.no_file", "parameter name missing"))?;
    write_one(&s, &h, i3cm_store::write::WriteItem { aspect: a, node: q.node, name: Some(name), data: body.to_vec(), drop: false }).await
}

/// Write the index of an object node: changed attributes in the front matter.
async fn put_aspect_index(
    State(s): State<Store>,
    h: HeaderMap,
    Path(a): Path<String>,
    Query(q): Query<NodeQ>,
    body: axum::body::Bytes,
) -> R<Json<Value>> {
    write_one(&s, &h, i3cm_store::write::WriteItem { aspect: a, node: q.node, name: None, data: body.to_vec(), drop: false }).await
}

/// A new file in a folder with `dropType`: creates an object.
async fn aspect_drop(
    State(s): State<Store>,
    h: HeaderMap,
    Path(a): Path<String>,
    Query(q): Query<NodeQ>,
    body: axum::body::Bytes,
) -> R<Json<Value>> {
    let name = q.name.clone().ok_or_else(|| BaseError::invalid("aspect.no_file", "parameter name missing"))?;
    write_one(&s, &h, i3cm_store::write::WriteItem { aspect: a, node: q.node, name: Some(name), data: body.to_vec(), drop: true }).await
}

async fn aspect_index(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Query(q): Query<NodeQ>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let md = s.aspect_index(&r.ctx, &a, &q.node, q.name.as_deref(), &r.lang).await?;
    let mut resp = (StatusCode::OK, [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response();
    files::untrusted(resp.headers_mut());
    Ok(resp)
}

#[derive(Deserialize)]
struct FileItem {
    node: String,
    name: Option<String>,
    #[serde(default)]
    index: bool,
}

#[derive(Deserialize)]
struct FilesBody {
    items: Vec<FileItem>,
}

/// Several files and indexes in one request (base64): a file system reads a directory at once.
async fn aspect_files(State(s): State<Store>, h: HeaderMap, Path(a): Path<String>, Json(b): Json<FilesBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    if b.items.len() > 1000 {
        return Err(BaseError::invalid("aspect.too_many_files", "at most 1000 items").into());
    }
    let mut out = vec![];
    for it in b.items {
        let res = if it.index {
            s.aspect_index(&r.ctx, &a, &it.node, it.name.as_deref(), &r.lang).await.map(String::into_bytes)
        } else {
            match &it.name {
                Some(n) => s.aspect_file(&r.ctx, &a, &it.node, n).await.map(|x| x.0),
                None => Err(BaseError::invalid("aspect.no_file", "name required")),
            }
        };
        out.push(match res {
            Ok(d) => json!({"data": base64::engine::general_purpose::STANDARD.encode(d)}),
            Err(e) => json!({"error_id": e.error_id, "description": e.description}),
        });
    }
    Ok(Json(Value::Array(out)))
}

fn tool_error(e: i3cm_tools::ToolError) -> ApiError {
    ApiError(BaseError::invalid(&e.error_id, e.message).with("supported", e.supported))
}

/// Typed tool call: `{"cwd": "/", "paths": [...], "options": {...}}`.
async fn tool_call(State(s): State<Store>, h: HeaderMap, Path(t): Path<String>, Json(req): Json<i3cm_tools::Request>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let tool = i3cm_tools::TOOLS.contains(&t.as_str()).then(|| i3cm_tools::Tool::from_name(&t)).flatten().ok_or_else(|| {
        BaseError::not_found("tool.unknown", "unknown tool").with("tool", t.clone()).with("supported", i3cm_tools::TOOLS.to_vec())
    })?;
    let mut call = i3cm_tools::Call { tool, req };
    if call.req.cwd.is_empty() {
        call.req.cwd = "/".into();
    }
    i3cm_tools::check(&call).map_err(tool_error)?;
    let tree = FsTree::new(&s, &r.ctx, &r.lang);
    let res = limited(i3cm_tools::run(&tree, &call).await)?;
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

/// A tool call that reached its limit (nodes or time) answers `tools.too_large`, never a partial
/// result.
fn limited(res: i3cm_tools::Response) -> Result<i3cm_tools::Response, ApiError> {
    match &res.too_large {
        None => Ok(res),
        Some(t) => Err(BaseError::invalid("tools.too_large", "the call goes through more of the tree than one call may")
            .with("limit", t.limit.clone())
            .with("maxNodes", t.max_nodes)
            .with("maxSeconds", t.max_seconds)
            .hint("narrow it: -maxdepth N, a deeper working directory or path, or a more specific aspect")
            .into()),
    }
}

#[derive(Deserialize)]
struct ExecBody {
    #[serde(default)]
    cwd: String,
    argv: Vec<String>,
}

/// Shell form: `{"cwd": "/", "argv": ["grep", "-rn", "x", "."]}`; the answer also carries the
/// output as the tool prints it.
async fn tool_exec(State(s): State<Store>, h: HeaderMap, Json(b): Json<ExecBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let mut call = i3cm_tools::parse(&b.argv).map_err(tool_error)?;
    call.req.cwd = if b.cwd.is_empty() { "/".into() } else { b.cwd };
    let tree = FsTree::new(&s, &r.ctx, &r.lang);
    let res = limited(i3cm_tools::run(&tree, &call).await)?;
    let (out, err) = i3cm_tools::render(&res);
    Ok(Json(json!({"status": res.status, "records": res.records, "stdout": String::from_utf8_lossy(&out), "stderr": err})))
}

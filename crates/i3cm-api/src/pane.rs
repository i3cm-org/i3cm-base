//! Panes of agents through the kernel: `GET /v1/agents/{a}/pane` (a snapshot, the provider's
//! operation `show`) and `POST /v1/agents/{a}/pane/keys` (input, its operation `keys`). The
//! kernel finds the provider's object of the agent the caller reads (`pane.no_provider`
//! otherwise), asks `write` on it for input (`rights.denied`), and runs the operation in the
//! caller's identity as a request of the caller's own (the operations are `directOnly`). Every
//! input goes word for word into the audit trail (`pane.keys`, at most 1,024 characters); a
//! snapshot leaves a line without content (`pane.show`), at most one a minute per caller and agent.

use super::{auth, files, Mods, R};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use i3cm_core::BaseError;
use i3cm_store::pane::MAX_KEYS;
use i3cm_wasm::AuditLine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// One `pane.show` line per caller and agent in this time, counted per server process.
const SHOW_LINE_EVERY: Duration = Duration::from_secs(60);

/// When a snapshot of (tenant, caller, agent) was last recorded, per server process.
static SHOWN: Mutex<Option<HashMap<(Uuid, Uuid, Uuid), Instant>>> = Mutex::new(None);

/// Claim the `pane.show` line of (tenant, caller, agent) for now, under one lock: true when no
/// line was claimed in the last minute. A failed snapshot gives its claim back.
fn show_claim(key: (Uuid, Uuid, Uuid)) -> bool {
    let mut g = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 10_000 {
        m.retain(|_, t| t.elapsed() < SHOW_LINE_EVERY);
    }
    if m.get(&key).is_some_and(|t| t.elapsed() < SHOW_LINE_EVERY) {
        return false;
    }
    m.insert(key, Instant::now());
    true
}

fn show_release(key: (Uuid, Uuid, Uuid)) {
    if let Some(m) = SHOWN.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(&key);
    }
}

fn no_runtime() -> BaseError {
    BaseError::not_found("module.no_runtime", "this server runs without module code")
}

/// `GET /v1/agents/{a}/pane`: the provider's answer to `show` with `{agent, object}`.
pub(crate) async fn show(State(m): State<Mods>, h: HeaderMap, Path(agent): Path<Uuid>) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    let rt = m.rt.as_ref().ok_or_else(no_runtime)?;
    let t = m.store.pane_target(&r.ctx, agent).await?;
    let key = (r.ctx.tenant, r.ctx.me(), agent);
    let due = show_claim(key);
    let target = json!({ "agent": agent }).to_string();
    let line = due.then_some(AuditLine { action: "pane.show", target: &target });
    let params = json!({ "agent": agent, "object": t.object });
    let v = match rt.run_op_lined(&r.ctx, &t.module, &t.show, &params, Some("pane"), line).await {
        Err(e) if e.error_id == "order.retry" => rt.run_op_lined(&r.ctx, &t.module, &t.show, &params, Some("pane"), line).await,
        other => other,
    };
    if v.is_err() && due {
        show_release(key);
    }
    Ok(Json(v?).into_response())
}

#[derive(Deserialize)]
pub(crate) struct KeysBody {
    keys: String,
    #[serde(default)]
    enter: bool,
}

/// `POST /v1/agents/{a}/pane/keys`: `{"keys", "enter"?}`; the provider's answer to `keys` with
/// `{agent, object, keys, enter}`. A repeat with the same `Idempotency-Key` answers the first run.
pub(crate) async fn keys(State(m): State<Mods>, h: HeaderMap, Path(agent): Path<Uuid>, Json(b): Json<KeysBody>) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    let rt = m.rt.as_ref().ok_or_else(no_runtime)?.clone();
    let n = b.keys.chars().count();
    if n > MAX_KEYS {
        return Err(BaseError::invalid("pane.keys_too_long", "one input takes at most 1,024 characters").with("max", MAX_KEYS).with("length", n).into());
    }
    let t = m.store.pane_target(&r.ctx, agent).await?;
    if !m.store.pane_writable(&r.ctx, t.object).await? {
        return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "write").with("object", t.object.to_string()).into());
    }
    let params = json!({ "agent": agent, "object": t.object, "keys": b.keys, "enter": b.enter });
    let idem = files::idem_start(&m.store, &r.ctx, &h, &format!("pane:{agent}"), &serde_json::to_vec(&params).unwrap_or_default()).await?;
    let mut ctx = r.ctx.clone();
    if let files::Idem::Key(k) = &idem {
        ctx.order.idem = Some(k.clone());
    }
    let target = json!({ "agent": agent, "keys": b.keys, "enter": b.enter }).to_string();
    files::idem_run(m.store.clone(), r.ctx, idem, async move {
        let line = Some(AuditLine { action: "pane.keys", target: &target });
        let v: Value = match rt.run_op_lined(&ctx, &t.module, &t.keys, &params, Some("pane"), line).await {
            Err(e) if e.error_id == "order.retry" => rt.run_op_lined(&ctx, &t.module, &t.keys, &params, Some("pane"), line).await,
            other => other,
        }?;
        Ok(v)
    })
    .await
}

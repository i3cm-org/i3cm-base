//! Panes of agents through the kernel: `GET /v1/agents/{a}/pane` (a snapshot, the provider's
//! operation `show`) and `POST /v1/agents/{a}/pane/keys` (input, its operation `keys`). The
//! kernel finds the pane object the agent registered and the caller reads (`pane.no_provider`
//! otherwise), asks `write` on it for input (`rights.denied`), and runs the operation in the
//! caller's identity with the agent and object it resolved; inside the operation's order it looks
//! them up and asks the right again. The two operations run only from here
//! (`operation.pane_only`). Input takes a token that was not made in a browser session
//! (`pane.token_required`): page code of a module must not type into an agent's pane. Every input
//! goes word for word into the audit trail (`pane.keys`, at most 1,024 characters); a snapshot
//! leaves a line without content (`pane.show`), at most one a minute per caller and agent,
//! written before the snapshot is taken.

use super::{Mods, R, auth, files};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::pane::MAX_KEYS;
use i3cm_wasm::{AuditLine, PaneCheck};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// One `pane.show` line per caller and agent in this time, counted per server process.
const SHOW_LINE_EVERY: Duration = Duration::from_secs(60);

/// When a snapshot of (tenant, caller, agent) was last recorded, per server process, and when the
/// memo was last pruned.
type Shown = (HashMap<(Uuid, Uuid, Uuid), Instant>, Option<Instant>);
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

/// Claim the `pane.show` line of (tenant, caller, agent) for now, under one lock: true when no
/// line was claimed in the last minute. A claim is never given back: the line is written before
/// the snapshot is taken.
fn show_claim(key: (Uuid, Uuid, Uuid)) -> bool {
    let mut g = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let (m, pruned) = g.get_or_insert_with(|| (HashMap::new(), None));
    if pruned.is_none_or(|t| t.elapsed() >= SHOW_LINE_EVERY) {
        m.retain(|_, t| t.elapsed() < SHOW_LINE_EVERY);
        *pruned = Some(Instant::now());
    }
    if m.get(&key).is_some_and(|t| t.elapsed() < SHOW_LINE_EVERY) {
        return false;
    }
    m.insert(key, Instant::now());
    true
}

fn no_runtime() -> BaseError {
    BaseError::not_found("module.no_runtime", "this server runs without module code")
}

/// `GET /v1/agents/{a}/pane`: the provider's answer to `show` with `{agent, object}`.
pub(crate) async fn show(
    State(m): State<Mods>,
    h: HeaderMap,
    Path(agent): Path<Uuid>,
) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    let rt = m.rt.as_ref().ok_or_else(no_runtime)?;
    let t = m.store.pane_target(&r.ctx, agent).await?;
    // who looked is recorded before the snapshot is taken, in a transaction of its own
    if show_claim((r.ctx.tenant, r.ctx.me(), agent)) {
        m.store
            .audit_now(
                &r.ctx,
                &t.module,
                &t.show,
                "pane.show",
                &json!({ "agent": agent }).to_string(),
            )
            .await?;
    }
    let mut ctx = r.ctx.clone();
    ctx.pane_op = Some((t.module.clone(), t.show.clone()));
    let params = json!({ "agent": agent, "object": t.object });
    let check = Some(PaneCheck {
        agent,
        object: t.object,
        write: false,
    });
    let v = match rt
        .run_op_lined(&ctx, &t.module, &t.show, &params, Some("pane"), None, check)
        .await
    {
        Err(e) if e.error_id == "order.retry" => {
            rt.run_op_lined(&ctx, &t.module, &t.show, &params, Some("pane"), None, check)
                .await
        }
        other => other,
    }?;
    Ok(Json(v).into_response())
}

#[derive(Deserialize)]
pub(crate) struct KeysBody {
    keys: String,
    #[serde(default)]
    enter: bool,
}

/// `POST /v1/agents/{a}/pane/keys`: `{"keys", "enter"?}`; the provider's answer to `keys` with
/// `{agent, object, keys, enter}`. A repeat with the same `Idempotency-Key` answers the first run.
pub(crate) async fn keys(
    State(m): State<Mods>,
    h: HeaderMap,
    Path(agent): Path<Uuid>,
    Json(b): Json<KeysBody>,
) -> R<Response> {
    let r = auth(&m.store, &h).await?;
    // the device cookie, or a token made through it: page code of a module could send it
    if r.auth.taints() {
        return Err(BaseError::new(
            ErrorKind::Forbidden,
            "pane.token_required",
            "typing into a pane takes a token that was not made in a browser session",
        )
        .into());
    }
    let rt = m.rt.as_ref().ok_or_else(no_runtime)?.clone();
    let n = b.keys.chars().count();
    if n > MAX_KEYS {
        return Err(BaseError::invalid(
            "pane.keys_too_long",
            "one input takes at most 1,024 characters",
        )
        .with("max", MAX_KEYS)
        .with("length", n)
        .into());
    }
    let t = m.store.pane_target(&r.ctx, agent).await?;
    if !m.store.pane_writable(&r.ctx, t.object).await? {
        return Err(i3cm_store::pane::no_write(t.object).into());
    }
    let params = json!({ "agent": agent, "object": t.object, "keys": b.keys, "enter": b.enter });
    let idem = files::idem_start(
        &m.store,
        &r.ctx,
        &h,
        &format!("pane:{agent}"),
        &serde_json::to_vec(&params).unwrap_or_default(),
    )
    .await?;
    let mut ctx = r.ctx.clone();
    ctx.pane_op = Some((t.module.clone(), t.keys.clone()));
    if let files::Idem::Key(k) = &idem {
        ctx.order.idem = Some(k.clone());
    }
    let target = json!({ "agent": agent, "keys": b.keys, "enter": b.enter }).to_string();
    files::idem_run(m.store.clone(), r.ctx, idem, async move {
        let line = Some(AuditLine {
            action: "pane.keys",
            target: &target,
        });
        let check = Some(PaneCheck {
            agent,
            object: t.object,
            write: true,
        });
        let v: Value = match rt
            .run_op_lined(&ctx, &t.module, &t.keys, &params, Some("pane"), line, check)
            .await
        {
            Err(e) if e.error_id == "order.retry" => {
                rt.run_op_lined(&ctx, &t.module, &t.keys, &params, Some("pane"), line, check)
                    .await
            }
            other => other,
        }?;
        Ok(v)
    })
    .await
}

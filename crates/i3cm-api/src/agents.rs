//! Agents a person invites with a copy of their own rights (`/v1/agent-invitations`), and the
//! routes a delegated account never reaches.

use super::{R, auth};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, header};
use axum::response::{IntoResponse, Response};
use i3cm_core::BaseError;
use i3cm_store::Store;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// Whether a delegated account (an agent a person invited) is refused at this route, whatever its
/// rights: tokens, devices, invitations (not redeeming), agent invitations, assignments, drones,
/// workers, module activation, installations, generators, settings, the operator and backup
/// routes. Breaking a lock is refused where it happens.
pub fn denied_to_delegated(method: &Method, path: &str) -> bool {
    let under = |p: &str| path == p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/'));
    if path == "/v1/invitations/redeem" {
        return false;
    }
    let _ = method;
    [
        "/v1/tokens",
        "/v1/devices",
        "/v1/invitations",
        "/v1/agent-invitations",
        "/v1/assignments",
        "/v1/drones",
        "/v1/workers",
        "/v1/installs",
        "/v1/generators",
        "/v1/settings",
        "/v1/operator",
        "/v1/backup",
    ]
    .iter()
    .any(|p| under(p))
        || path
            .strip_prefix("/v1/modules/")
            .is_some_and(|r| r.split('/').nth(1) == Some("activate") && r.split('/').count() == 2)
}

/// Refuse a delegated account at the routes of [`denied_to_delegated`] (`rights.denied`), before
/// the handler runs. Other callers pass; a request that does not authenticate is the handler's.
pub async fn delegated_guard(
    State(s): State<Store>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if !denied_to_delegated(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    let h = req.headers();
    let token = match h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        Some(t) => Some(t.trim().to_string()),
        None => super::session::cookie_token(h),
    };
    if let Some(t) = token
        && let Ok(a) = s.authenticate(&t).await
        && s.is_delegated(a.tenant, a.account).await.unwrap_or(true)
    {
        return super::ApiError::from(
            BaseError::not_found("rights.denied", "not allowed or not found")
                .with("reason", "delegated")
                .hint("an agent a person invited cannot reach this route; the person can"),
        )
        .into_response();
    }
    next.run(req).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InviteBody {
    label: String,
    mode: String,
    ttl_minutes: Option<i64>,
    token_days: Option<i64>,
}

/// The address of the instance, without any secret: `I3CM_PUBLIC_URL`, else the request's host.
fn instance_url(h: &HeaderMap) -> String {
    if let Ok(u) = std::env::var("I3CM_PUBLIC_URL")
        && !u.trim().is_empty()
    {
        return u.trim().trim_end_matches('/').to_string();
    }
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    let local =
        host.starts_with("localhost") || host.starts_with("127.0.0.1") || host.starts_with("[::1]");
    let scheme = h
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or(if local { "http" } else { "https" });
    format!("{scheme}://{host}")
}

fn no_store(v: Value) -> Response {
    let mut r = Json(v).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// `POST /v1/agent-invitations`: invite an agent; the answer carries the secret once. No
/// `Idempotency-Key`: the answer is never stored.
pub async fn create(
    State(s): State<Store>,
    h: HeaderMap,
    Json(b): Json<InviteBody>,
) -> R<Response> {
    let r = auth(&s, &h).await?;
    let mut v = s
        .create_agent_invitation(&r.ctx, &b.label, &b.mode, b.ttl_minutes, b.token_days)
        .await?;
    v["url"] = json!(instance_url(&h));
    Ok(no_store(v))
}

/// `GET /v1/agent-invitations`: the caller's invitations and agents.
pub async fn list(State(s): State<Store>, h: HeaderMap) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.agent_invitations(&r.ctx).await?)))
}

/// `DELETE /v1/agent-invitations/{id}`: revoke the agent in one order.
pub async fn revoke(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.revoke_agent(&r.ctx, id).await?))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenewBody {
    token_days: Option<i64>,
}

/// `POST /v1/agent-invitations/{id}/renew`.
pub async fn renew(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    body: Option<Json<RenewBody>>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let b = body.map(|Json(b)| b).unwrap_or_default();
    Ok(Json(s.renew_agent(&r.ctx, id, b.token_days).await?))
}

/// `POST /v1/agent-invitations/{id}/reactivate`.
pub async fn reactivate(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.reactivate_agent(&r.ctx, id).await?))
}

/// `GET /v1/agent-invitations/{id}/assignments`.
pub async fn assignments(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.agent_assignments(&r.ctx, id).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddBody {
    profile: String,
    room: Option<Uuid>,
    #[serde(default)]
    profile_rooms: bool,
    mask: Option<String>,
}

/// `POST /v1/agent-invitations/{id}/assignments`.
pub async fn add(
    State(s): State<Store>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(b): Json<AddBody>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(
        s.add_agent_assignment(
            &r.ctx,
            id,
            &b.profile,
            b.room,
            b.profile_rooms,
            b.mask.as_deref(),
        )
        .await?,
    ))
}

/// `DELETE /v1/agent-invitations/{id}/assignments/{a}`.
pub async fn remove(
    State(s): State<Store>,
    h: HeaderMap,
    Path((id, a)): Path<(Uuid, Uuid)>,
) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.remove_agent_assignment(&r.ctx, id, a).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_route_list_of_delegated_accounts() {
        let m = Method::POST;
        for p in [
            "/v1/tokens",
            "/v1/tokens/x",
            "/v1/devices",
            "/v1/devices/x",
            "/v1/invitations",
            "/v1/invitations/x",
            "/v1/agent-invitations",
            "/v1/agent-invitations/x/renew",
            "/v1/assignments",
            "/v1/assignments/x",
            "/v1/drones",
            "/v1/drones/x/rotate-token",
            "/v1/workers",
            "/v1/modules/m/activate",
            "/v1/installs",
            "/v1/generators/x",
            "/v1/settings",
            "/v1/settings/m",
            "/v1/operator/tenants",
            "/v1/backup/tenants",
        ] {
            assert!(denied_to_delegated(&m, p), "{p}");
        }
        for p in [
            "/v1/invitations/redeem",
            "/v1/objects",
            "/v1/orders",
            "/v1/modules/m/ops/x",
            "/v1/tokensx",
            "/v1/modules",
            "/v1/modules/m/activate/x",
            "/v1/me",
            "/v1/locks",
        ] {
            assert!(!denied_to_delegated(&m, p), "{p}");
        }
    }
}

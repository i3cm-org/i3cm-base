//! Agents a person invites with a copy of their own rights (`/v1/agent-invitations`), and the
//! routes a delegated account never reaches.

use super::{R, auth};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, header};
use axum::response::{IntoResponse, Response};
use i3cm_core::BaseError;
use i3cm_store::Store;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// Whether a delegated account (an agent a person invited) is refused at this route, whatever its
/// rights. By prefix, so that routes added later under them are covered: tokens, devices,
/// invitations (not redeeming or looking one up), agent invitations, assignments, drones, workers, installations,
/// generators, settings, the operator, hosts and backup routes, every write under the registry,
/// module activation, and typing into a pane. Breaking a lock is refused where it happens.
pub fn denied_to_delegated(method: &Method, path: &str) -> bool {
    let under = |p: &str| path == p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/'));
    if matches!(path, "/v1/invitations/redeem" | "/v1/invitations/peek") {
        return false;
    }
    let reads = method == Method::GET || method == Method::HEAD;
    const ALL: [&str; 14] = [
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
        "/v1/hosts",
        "/v1/backup",
        "/v1/deployments",
    ];
    if ALL.iter().any(|p| under(p)) || (!reads && under("/v1/registry")) {
        return true;
    }
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    // /v1/modules/{m}/activate
    if segs.len() == 5 && segs[1] == "v1" && segs[2] == "modules" && segs[4] == "activate" {
        return true;
    }
    // /v1/agents/{a}/pane/keys: what is typed runs on someone's host
    segs.len() == 6 && segs[1] == "v1" && segs[2] == "agents" && segs[4] == "pane" && segs[5] == "keys"
}

/// What a personal tool's token may do at a route that issues or ends credentials.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolRoute {
    /// Not such a route: the token passes.
    Pass,
    /// It issues a token, device or invitation (or opens an operator session): refused.
    Refused,
    /// It revokes the token or device with this id: only the token itself.
    Revokes(Uuid),
}

/// What a personal tool's token may do at this route. Refused: issuing tokens, devices and
/// invitations (`POST /v1/tokens`, `/v1/invitations`, `/v1/agent-invitations` with their renewal
/// and reactivation, `/v1/drones` with a new token), opening an operator session, creating a
/// tenant or a host or reissuing their credentials; revoking a token or device other than itself,
/// an invitation or an invited agent.
/// Upload tokens, tickets, the token list and every other route pass.
pub fn tool_route(method: &Method, path: &str) -> ToolRoute {
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').skip(1).collect();
    let post = method == Method::POST;
    match (segs.as_slice(), post, method == Method::DELETE) {
        (["v1", "tokens"], true, _)
        | (["v1", "invitations"], true, _)
        | (["v1", "agent-invitations"], true, _)
        | (["v1", "agent-invitations", _, "renew" | "reactivate"], true, _)
        | (["v1", "drones"], true, _)
        | (["v1", "drones", _, "rotate-token"], true, _)
        | (["v1", "operator", "session" | "tenants" | "hosts"], true, _)
        | (["v1", "operator", "tenants", _, "claim"], true, _)
        | (["v1", "operator", "hosts", _, "account"], true, _) => ToolRoute::Refused,
        (["v1", "tokens" | "devices", id], _, true) => Uuid::parse_str(id).map_or(ToolRoute::Refused, ToolRoute::Revokes),
        // revoking an invitation, or an invited agent with all its tokens
        (["v1", "invitations" | "agent-invitations", _], _, true) => ToolRoute::Refused,
        _ => ToolRoute::Pass,
    }
}

/// Refuse a delegated account at the routes of [`denied_to_delegated`] (`rights.denied`), and a
/// personal tool's token at the routes of [`tool_route`] (`token.tool_cannot_issue`), before the
/// handler runs. A request without a credential, or with one that is no token of a tenant (the
/// operator secret), passes on to the handler; any other failure to authenticate (a revoked or
/// expired token, the database) is answered here (the guard fails closed).
pub async fn delegated_guard(State(s): State<Store>, req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let delegated = denied_to_delegated(req.method(), req.uri().path());
    let tool = tool_route(req.method(), req.uri().path());
    if !delegated && tool == ToolRoute::Pass {
        return next.run(req).await;
    }
    let h = req.headers();
    let token = match h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) {
        Some(t) => Some(t.trim().to_string()),
        None => super::session::cookie_token(h),
    };
    let Some(t) = token else { return next.run(req).await };
    let a = match s.authenticate(&t).await {
        Ok(a) => a,
        // no token of a tenant (the operator secret, or nothing known): the handler decides; it
        // can be neither a personal tool's token nor a delegated account's
        Err(e) if e.error_id == "auth.invalid_token" => return next.run(req).await,
        Err(e) => return super::ApiError::from(e).into_response(),
    };
    if a.is_personal_tool() {
        let refused = match tool {
            ToolRoute::Pass => false,
            ToolRoute::Refused => true,
            ToolRoute::Revokes(id) => id != a.token,
        };
        if refused {
            return super::ApiError::from(i3cm_store::credentials::tool_cannot_issue()).into_response();
        }
    }
    if delegated && s.is_delegated(a.tenant, a.account).await.unwrap_or(true) {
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
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("localhost");
    let local = host.starts_with("localhost") || host.starts_with("127.0.0.1") || host.starts_with("[::1]");
    let scheme = h.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or(if local { "http" } else { "https" });
    format!("{scheme}://{host}")
}

fn no_store(v: Value) -> Response {
    let mut r = Json(v).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// `POST /v1/agent-invitations`: invite an agent; the answer carries the secret once. No
/// `Idempotency-Key`: the answer is never stored.
pub async fn create(State(s): State<Store>, h: HeaderMap, Json(b): Json<InviteBody>) -> R<Response> {
    let r = auth(&s, &h).await?;
    let mut v = s.create_agent_invitation(&r.ctx, &b.label, &b.mode, b.ttl_minutes, b.token_days).await?;
    v["url"] = json!(instance_url(&h));
    Ok(no_store(v))
}

#[derive(Deserialize, Default)]
pub struct ListQuery {
    person: Option<Uuid>,
}

/// `GET /v1/agent-invitations[?person=<id>]`: the caller's invitations and agents; a tenant
/// administrator names another person.
pub async fn list(State(s): State<Store>, h: HeaderMap, Query(q): Query<ListQuery>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(Value::Array(s.agent_invitations(&r.ctx, q.person).await?)))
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
pub async fn renew(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, body: Option<Json<RenewBody>>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    let b = body.map(|Json(b)| b).unwrap_or_default();
    Ok(Json(s.renew_agent(&r.ctx, id, b.token_days).await?))
}

/// `POST /v1/agent-invitations/{id}/reactivate`.
pub async fn reactivate(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.reactivate_agent(&r.ctx, id).await?))
}

/// `GET /v1/agent-invitations/{id}/assignments`.
pub async fn assignments(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>) -> R<Json<Value>> {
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
pub async fn add(State(s): State<Store>, h: HeaderMap, Path(id): Path<Uuid>, Json(b): Json<AddBody>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.add_agent_assignment(&r.ctx, id, &b.profile, b.room, b.profile_rooms, b.mask.as_deref()).await?))
}

/// `DELETE /v1/agent-invitations/{id}/assignments/{a}`.
pub async fn remove(State(s): State<Store>, h: HeaderMap, Path((id, a)): Path<(Uuid, Uuid)>) -> R<Json<Value>> {
    let r = auth(&s, &h).await?;
    Ok(Json(s.remove_agent_assignment(&r.ctx, id, a).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_routes_a_personal_tool_token_may_not_take() {
        let id = Uuid::new_v4();
        for (m, p) in [
            (Method::POST, "/v1/tokens".to_string()),
            (Method::POST, "/v1/invitations".into()),
            (Method::POST, "/v1/agent-invitations".into()),
            (Method::POST, format!("/v1/agent-invitations/{id}/renew")),
            (Method::POST, format!("/v1/agent-invitations/{id}/reactivate")),
            (Method::POST, "/v1/drones".into()),
            (Method::POST, format!("/v1/drones/{id}/rotate-token")),
            (Method::POST, "/v1/operator/session".into()),
            (Method::POST, "/v1/operator/tenants".into()),
            (Method::POST, format!("/v1/operator/tenants/{id}/claim")),
            (Method::POST, "/v1/operator/hosts".into()),
            (Method::POST, format!("/v1/operator/hosts/{id}/account")),
            (Method::DELETE, "/v1/tokens/not-an-id".into()),
            (Method::DELETE, format!("/v1/invitations/{id}")),
            (Method::DELETE, format!("/v1/agent-invitations/{id}")),
        ] {
            assert_eq!(tool_route(&m, &p), ToolRoute::Refused, "{m} {p}");
        }
        assert_eq!(tool_route(&Method::DELETE, &format!("/v1/tokens/{id}")), ToolRoute::Revokes(id));
        assert_eq!(tool_route(&Method::DELETE, &format!("/v1/devices/{id}")), ToolRoute::Revokes(id));
        for (m, p) in [
            (Method::GET, "/v1/tokens".to_string()),
            (Method::POST, "/v1/upload-tokens".into()),
            (Method::POST, "/v1/tickets/release".into()),
            (Method::POST, "/v1/invitations/redeem".into()),
            (Method::DELETE, "/v1/operator/session".into()),
            (Method::DELETE, format!("/v1/agent-invitations/{id}/assignments/{id}")),
            (Method::POST, "/v1/orders".into()),
            (Method::POST, "/v1/modules/m/ops/op".into()),
        ] {
            assert_eq!(tool_route(&m, &p), ToolRoute::Pass, "{m} {p}");
        }
    }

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
            "/v1/backup",
            "/v1/operator",
            "/v1/operator/anything/new",
            "/v1/hosts",
            "/v1/hosts/h1/deployments",
            "/v1/deployments/x",
            "/v1/registry/packages",
            "/v1/agents/a/pane/keys",
        ] {
            assert!(denied_to_delegated(&m, p), "{p}");
        }
        for p in [
            "/v1/invitations/redeem",
            "/v1/invitations/peek",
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

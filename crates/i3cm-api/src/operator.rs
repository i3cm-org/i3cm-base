//! Operator routes a person holding `base:operator` reaches without the operator secret:
//! `POST /v1/operator/session`, `GET` and `POST /v1/operator/tenants`, `GET /v1/operator/ui/pages`.
//!
//! They take `Authorization: Bearer` with the operator secret (`I3CM_OPERATOR_TOKEN`, when set),
//! an operator session, or the person's own token; never the device cookie
//! (`operator.session_required`), so page code of a module running for the same person in the
//! same origin reaches none of them.

use super::{ApiError, R};
use axum::extract::State;
use axum::http::{header, HeaderMap};
use axum::routing::{get, post};
use axum::{Json, Router};
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::operator::OperatorCaller;
use i3cm_store::Store;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone)]
struct St {
    store: Store,
    /// The operator secret (`I3CM_OPERATOR_TOKEN`), if the instance has one.
    secret: Option<String>,
}

/// The routes; `secret`: the operator secret, if configured.
pub fn router(store: Store, secret: Option<String>) -> Router {
    Router::new()
        .route("/v1/operator/session", post(session))
        .route("/v1/operator/tenants", get(tenants).post(create_tenant))
        .route("/v1/operator/ui/pages", get(ui_pages))
        .with_state(St { store, secret })
}

/// Constant-time comparison of a presented secret.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Who calls: the operator secret, or a person with `base:operator` (see the module docs).
async fn caller(st: &St, h: &HeaderMap) -> R<OperatorCaller> {
    let bearer = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::trim);
    match bearer {
        Some(t) => {
            if st.secret.as_deref().is_some_and(|s| same(t, s)) {
                return Ok(OperatorCaller::Secret);
            }
            Ok(st.store.operator_person(t).await?)
        }
        None if super::session::cookie_token(h).is_some() => Err(i3cm_store::operator::session_required().into()),
        None => Err(BaseError::new(ErrorKind::Unauthenticated, "auth.missing_token", "an operator session, a token of your own or the operator secret is required").into()),
    }
}

/// `POST /v1/operator/session`: an operator session for the person whose own token the request
/// carries (the confirmation): `{"token", "id", "expiresAt"}`, valid 30 minutes and only at
/// operator routes. The page keeps it in memory and sends it only in `Authorization`.
async fn session(State(st): State<St>, h: HeaderMap) -> R<axum::response::Response> {
    use axum::response::IntoResponse;
    let c = caller(&st, &h).await?;
    let issued = st.store.open_operator_session(&c).await?;
    let mut resp = Json(json!({"token": issued.token, "id": issued.id, "expiresAt": issued.expires_at})).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    Ok(resp)
}

/// `GET /v1/operator/tenants`: id, name, `createdAt` and `operator` of every tenant.
async fn tenants(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    caller(&st, &h).await?;
    Ok(Json(json!(st.store.operator_tenants().await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewTenant {
    name: String,
    admin_login: String,
    /// SHA-256 (hex) of the secret the future administrator made with `i3cm claim new`.
    admin_claim: String,
    time_zone: Option<String>,
}

/// `POST /v1/operator/tenants` (`{"name", "adminLogin", "adminClaim", "timeZone"?}`): create a
/// tenant whose administrator redeems the claim; the answer names id and the claim's expiry,
/// never a secret.
async fn create_tenant(State(st): State<St>, h: HeaderMap, body: Result<Json<NewTenant>, axum::extract::rejection::JsonRejection>) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let Json(b) = body.map_err(|e| ApiError::from(BaseError::invalid("operator.bad_request", "the body is {\"name\", \"adminLogin\", \"adminClaim\", \"timeZone\"?}").with("detail", e.body_text())))?;
    let made = st.store.operator_create_tenant(&c, &b.name, &b.admin_login, &b.admin_claim, b.time_zone.as_deref()).await?;
    Ok(Json(json!(made)))
}

/// `GET /v1/operator/ui/pages`: the operator pages the loaded modules declare, listed only.
async fn ui_pages(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    caller(&st, &h).await?;
    let lang = st.store.i18n.pick(h.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()));
    Ok(Json(json!(super::pages::operator_pages(&st.store.model, &st.store.i18n, &lang))))
}

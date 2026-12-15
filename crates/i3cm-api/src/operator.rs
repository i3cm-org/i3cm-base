//! Operator routes a person holding `base:operator` reaches without the operator secret:
//! `POST` and `DELETE /v1/operator/session`, `GET` and `POST /v1/operator/tenants`,
//! `POST /v1/operator/tenants/{id}/claim`, `PUT /v1/operator/tenants/{id}/development`,
//! `POST /v1/operator/tenants/{id}/redact`, `GET /v1/operator/ui/pages`, hosts and deployments
//! (`/v1/operator/hosts…`, `/v1/operator/deployments…`) and the scopes of backup readers
//! (`/v1/operator/backup-scopes…`).
//!
//! The routes under `/v1/operator/hosts/me/…` are the controller's of a host (`i3cm-start`): they
//! take the token of the host's account in the operator tenant and nothing else.
//!
//! They take `Authorization: Bearer` with the operator secret (`I3CM_OPERATOR_TOKEN`, when set),
//! an operator session, or the person's own token; never the device cookie
//! (`operator.session_required`), so page code of a module running for the same person in the
//! same origin reaches none of them.

use super::{ApiError, R};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, header};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use i3cm_core::{BaseError, ErrorKind};
use i3cm_store::Store;
use i3cm_store::development::SwitchBy;
use i3cm_store::operator::OperatorCaller;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone)]
struct St {
    store: Store,
    /// The operator secret (`I3CM_OPERATOR_TOKEN`), if the instance has one.
    secret: Option<String>,
}

/// The routes; `secret`: the operator secret, if configured.
pub fn router(store: Store, secret: Option<String>) -> Router {
    Router::new()
        .route("/v1/operator/session", post(session).delete(end_session))
        .route("/v1/operator/tenants", get(tenants).post(create_tenant))
        .route("/v1/operator/tenants/{id}/claim", post(reissue_claim))
        .route("/v1/operator/tenants/{id}/development", put(set_development).delete(unset_development))
        .route("/v1/operator/tenants/{id}/redact", post(redact))
        .route("/v1/operator/ui/pages", get(ui_pages))
        .route("/v1/operator/hosts", get(hosts).post(create_host))
        .route("/v1/operator/hosts/{id}", get(host).patch(patch_host))
        .route("/v1/operator/hosts/{id}/account", post(replace_host_account))
        .route("/v1/operator/deployments", get(deployments).post(create_deployment))
        .route("/v1/operator/deployments/{id}", get(deployment).patch(patch_deployment))
        .route("/v1/operator/backup-scopes", get(backup_scopes))
        .route("/v1/operator/backup-scopes/{drone}", get(backup_scope).put(set_backup_scope).delete(end_backup_scope))
        .route("/v1/operator/hosts/me/lock", put(host_lock))
        .route("/v1/operator/hosts/me/desired", get(host_desired))
        .route("/v1/operator/hosts/me/events", get(host_events))
        .route("/v1/operator/hosts/me/report", post(host_report))
        .route("/v1/operator/hosts/me/token/renew", post(host_token_renew))
        .route("/v1/operator/hosts/me/deployments/{id}/token", post(bridge_token))
        .route("/v1/operator/hosts/me/deployments/{id}/token/ack", post(bridge_ack))
        .route("/v1/operator/registry/{source}", put(registry_put).delete(registry_reset))
        .route("/v1/operator/installs", get(operator_installs))
        .route("/v1/operator/registry/{source}/{name}/{version}", axum::routing::patch(registry_offer))
        .route("/v1/operator/installs/{id}", axum::routing::patch(install_patch))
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
        None => Err(BaseError::new(
            ErrorKind::Unauthenticated,
            "auth.missing_token",
            "an operator session, a token of your own or the operator secret is required",
        )
        .into()),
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

/// `DELETE /v1/operator/session` with the session itself: it ends at once.
async fn end_session(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let id = st.store.end_operator_session(&c).await?;
    Ok(Json(json!({"ended": id})))
}

/// `GET /v1/operator/tenants`: id, name, `createdAt` and `operator` of every tenant. A read
/// across the instance: audited in the operator tenant.
async fn tenants(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let list = st.store.operator_tenants().await?;
    st.store.operator_audit(&c, "operator.tenants_listed", &format!("{} tenants", list.len()), None).await?;
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewClaim {
    admin_claim: String,
}

/// `POST /v1/operator/tenants/{id}/claim` (`{"adminClaim"}`): a new claim for a tenant whose
/// claim nobody redeemed; the open ones end.
async fn reissue_claim(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<NewClaim>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let id = uuid::Uuid::parse_str(&id)
        .map_err(|_| ApiError::from(BaseError::not_found("tenant.unknown", "no such tenant").with("tenant", id.clone())))?;
    let Json(b) = body.map_err(|e| {
        ApiError::from(BaseError::invalid("operator.bad_request", "the body is {\"adminClaim\"}").with("detail", e.body_text()))
    })?;
    let made = st.store.operator_reissue_claim(&c, id, &b.admin_claim).await?;
    Ok(Json(json!(made)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Development {
    development: bool,
    confirm: Option<String>,
}

/// The tenant id of a path, or `tenant.not_found`.
fn tenant_id(id: &str) -> R<uuid::Uuid> {
    uuid::Uuid::parse_str(id).map_err(|_| BaseError::not_found("tenant.not_found", "unknown tenant").with("tenant", id).into())
}

/// `PUT /v1/operator/tenants/{id}/development` (`{"development": true, "confirm": "<name>"}`):
/// switch the tenant to development mode, for good; only where the instance allows development
/// tenants. `"development": false` is `tenant.development_one_way`.
async fn set_development(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Development>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let id = tenant_id(&id)?;
    let Json(b) = body.map_err(|e| {
        ApiError::from(
            BaseError::invalid("operator.bad_request", "the body is {\"development\": true, \"confirm\": \"<tenant name>\"}")
                .with("detail", e.body_text()),
        )
    })?;
    let made = st.store.switch_to_development(SwitchBy::Operator(&c), id, b.development, b.confirm.as_deref()).await?;
    Ok(Json(json!(made)))
}

/// `DELETE /v1/operator/tenants/{id}/development`: always `tenant.development_one_way`.
async fn unset_development(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    // the caller first; then refused for every tenant
    caller(&st, &h).await?;
    let id = tenant_id(&id)?;
    Err(i3cm_store::development::one_way().with("tenant", id.to_string()).into())
}

/// `POST /v1/operator/tenants/{id}/redact` (`{"object", "reason", "attributes"?, "texts"?,
/// "content"?: {"ticket", "deleteBlob"?, "mediaType"?, "filename"?}, "freezeStructure"?}`): replace
/// values of an object of the tenant in every version and freeze it, as `i3cm-server redact` does.
/// The operator tenant's audit names the request before the redaction runs
/// (`operator.redact_requested`) and its outcome after (`operator.redacted`, or
/// `operator.redact_refused` with the error id): a redaction that cannot be undone is never left
/// without a line, and one that failed is not recorded as done. The tenant's own line comes with
/// the redaction's transaction.
async fn redact(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let id = tenant_id(&id)?;
    let mut b = object_body(body, "{\"object\", \"reason\", \"attributes\"?, \"texts\"?, \"content\"?, \"freezeStructure\"?}")?;
    let confirm = match b.remove("freezeStructure") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(x)) => x,
        Some(_) => return Err(BaseError::invalid("redact.bad_input", "\"freezeStructure\" is true or false").into()),
    };
    let r = i3cm_store::redact::Redaction::parse(&Value::Object(b))?;
    let target = format!("{id}: {}", r.object);
    st.store.operator_audit(&c, "operator.redact_requested", &target, None).await?;
    match st.store.redact(id, &r, confirm, &c.actor()).await {
        Ok(made) => {
            // the redaction is in force: a failed line is logged, never turned into an error
            if let Err(e) =
                st.store.operator_audit(&c, "operator.redacted", &format!("{target} txn {}", made["redacted"]["txn"]), None).await
            {
                tracing::error!(error = %e.description, "the operator tenant's line for a redaction that is in force could not be written");
            }
            Ok(Json(made))
        }
        Err(e) => {
            let _ = st.store.operator_audit(&c, "operator.redact_refused", &format!("{target} {}", e.error_id), None).await;
            Err(e.into())
        }
    }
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
async fn create_tenant(
    State(st): State<St>,
    h: HeaderMap,
    body: Result<Json<NewTenant>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let Json(b) = body.map_err(|e| {
        ApiError::from(
            BaseError::invalid("operator.bad_request", "the body is {\"name\", \"adminLogin\", \"adminClaim\", \"timeZone\"?}")
                .with("detail", e.body_text()),
        )
    })?;
    let made = st.store.operator_create_tenant(&c, &b.name, &b.admin_login, &b.admin_claim, b.time_zone.as_deref()).await?;
    Ok(Json(json!(made)))
}

/// `GET /v1/operator/ui/pages`: the operator pages the loaded modules declare, listed only.
async fn ui_pages(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    caller(&st, &h).await?;
    let lang = st.store.i18n.pick(h.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()));
    Ok(Json(json!(super::pages::operator_pages(&st.store.model, &st.store.i18n, &lang))))
}

/// A JSON object body, or `operator.bad_request` naming the expected form.
fn object_body(body: Result<Json<Value>, axum::extract::rejection::JsonRejection>, form: &str) -> R<serde_json::Map<String, Value>> {
    match body {
        Ok(Json(Value::Object(o))) => Ok(o),
        Ok(_) => Err(BaseError::invalid("operator.bad_request", format!("the body is {form}")).into()),
        Err(e) => Err(BaseError::invalid("operator.bad_request", format!("the body is {form}")).with("detail", e.body_text()).into()),
    }
}

/// Never cached: answers that carry a token.
fn no_store(v: Value) -> axum::response::Response {
    use axum::response::IntoResponse;
    let mut resp = Json(v).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    resp
}

/// `GET /v1/operator/hosts`: the hosts with their lock and last report.
async fn hosts(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    caller(&st, &h).await?;
    Ok(Json(json!(st.store.operator_hosts().await?)))
}

/// `POST /v1/operator/hosts` (`{"name", "restartWindow"?, "confirmGeneration"?, "memoryBudgetMb"?,
/// "diskBudgetMb"?, "maxDeployments"?}`): the host and its controller's account; the answer holds
/// that account's token once (`token`).
async fn create_host(
    State(st): State<St>,
    h: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<axum::response::Response> {
    let c = caller(&st, &h).await?;
    let b = object_body(body, "{\"name\", \"restartWindow\"?, …}")?;
    let (host, issued) = st.store.operator_create_host(&c, &b).await?;
    Ok(no_store(json!({"host": host, "token": issued})))
}

/// `GET /v1/operator/hosts/{id}`.
async fn host(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    caller(&st, &h).await?;
    Ok(Json(st.store.operator_host(&id).await?))
}

/// `PATCH /v1/operator/hosts/{id}`: `restartWindow`, `confirmGeneration`, the budgets.
async fn patch_host(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let b = object_body(body, "{\"restartWindow\"?, \"confirmGeneration\"?, …}")?;
    Ok(Json(st.store.operator_patch_host(&c, &id, &b).await?))
}

/// `POST /v1/operator/hosts/{id}/account`: a new controller account for the host (the old one is
/// deactivated, its tokens and those of the host's drones revoked); the answer holds its token
/// once.
async fn replace_host_account(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R<axum::response::Response> {
    let c = caller(&st, &h).await?;
    let (host, issued) = st.store.operator_replace_host_account(&c, &id).await?;
    Ok(no_store(json!({"host": host, "token": issued})))
}

/// `GET /v1/operator/deployments`.
async fn deployments(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    caller(&st, &h).await?;
    Ok(Json(json!(st.store.operator_deployments().await?)))
}

/// `POST /v1/operator/deployments` (`{"tenant", "drone", "module", "form", "host"?}`).
async fn create_deployment(
    State(st): State<St>,
    h: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let b = object_body(body, "{\"tenant\", \"drone\", \"module\", \"form\", \"host\"?}")?;
    Ok(Json(st.store.operator_create_deployment(&c, &b).await?))
}

/// `GET /v1/operator/deployments/{id}`.
async fn deployment(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    caller(&st, &h).await?;
    Ok(Json(st.store.operator_deployment(&id).await?))
}

/// `PATCH /v1/operator/deployments/{id}`: `state` (`approved`, `stopped`), `host`, `egress`,
/// `recoverAllowed`.
async fn patch_deployment(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let b = object_body(body, "{\"state\"?, \"host\"?, \"egress\"?, \"recoverAllowed\"?}")?;
    Ok(Json(st.store.operator_patch_deployment(&c, &id, &b).await?))
}

/// `GET /v1/operator/backup-scopes`: the scopes of the backup readers.
async fn backup_scopes(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    caller(&st, &h).await?;
    Ok(Json(json!(st.store.operator_backup_scopes().await?)))
}

/// `GET /v1/operator/backup-scopes/{drone}`.
async fn backup_scope(State(st): State<St>, h: HeaderMap, Path(drone): Path<String>) -> R<Json<Value>> {
    caller(&st, &h).await?;
    Ok(Json(st.store.operator_backup_scope(&drone).await?))
}

/// `PUT /v1/operator/backup-scopes/{drone}` (`{"tenants": [...]}` or `{"allTenants": true}`):
/// set the tenants a drone account of the operator tenant with `base:backupReader` reads.
async fn set_backup_scope(
    State(st): State<St>,
    h: HeaderMap,
    Path(drone): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let b = object_body(body, "{\"tenants\": [<tenant id>, …]} or {\"allTenants\": true}")?;
    Ok(Json(st.store.operator_set_backup_scope(&c, &drone, Some(&b)).await?))
}

/// `DELETE /v1/operator/backup-scopes/{drone}`: end the scope; the drone reaches no tenant.
async fn end_backup_scope(State(st): State<St>, h: HeaderMap, Path(drone): Path<String>) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    Ok(Json(st.store.operator_set_backup_scope(&c, &drone, None).await?))
}

/// The controller of a host: the token of the host's account (never a cookie).
async fn host_caller(st: &St, h: &HeaderMap) -> R<i3cm_store::hosts::HostCaller> {
    let bearer = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::trim);
    match bearer {
        Some(t) => Ok(st.store.host_caller(t).await?),
        None => Err(BaseError::new(ErrorKind::Unauthenticated, "auth.missing_token", "the token of the host's account is required").into()),
    }
}

/// `PUT /v1/operator/hosts/me/lock` (`{"holder"?}`): take or extend the host's lock (5 minutes).
async fn host_lock(State(st): State<St>, h: HeaderMap, body: Option<Json<Value>>) -> R<Json<Value>> {
    let c = host_caller(&st, &h).await?;
    let holder = body.as_ref().and_then(|Json(v)| v.get("holder")).and_then(Value::as_str).map(String::from);
    Ok(Json(st.store.host_lock(&c, holder.as_deref()).await?))
}

/// `GET /v1/operator/hosts/me/desired`: the desired state of the host (format 1).
async fn host_desired(State(st): State<St>, h: HeaderMap) -> R<Json<Value>> {
    let c = host_caller(&st, &h).await?;
    Ok(Json(st.store.host_desired(&c).await?))
}

#[derive(Deserialize)]
struct EventsQuery {
    /// The generation the controller knows (default 0: answers at once).
    #[serde(default)]
    after: i64,
    /// Seconds to wait at most (default and limit 60).
    wait: Option<u64>,
}

/// `GET /v1/operator/hosts/me/events?after=<generation>&wait=<seconds>`: the long poll. Answers
/// `{"host", "generation", "changed"}` once the desired state's generation is above `after`, or
/// after `wait` seconds with `changed: false`.
async fn host_events(
    State(st): State<St>,
    h: HeaderMap,
    q: Result<axum::extract::Query<EventsQuery>, axum::extract::rejection::QueryRejection>,
) -> R<Json<Value>> {
    let c = host_caller(&st, &h).await?;
    let axum::extract::Query(q) = q.map_err(|e| {
        ApiError::from(
            BaseError::invalid("operator.bad_request", "the query is ?after=<generation>&wait=<seconds>").with("detail", e.body_text()),
        )
    })?;
    let wait = q.wait.unwrap_or(i3cm_store::hosts::MAX_EVENTS_WAIT_SECS);
    Ok(Json(st.store.host_events(&c, q.after, wait).await?))
}

/// `POST /v1/operator/hosts/me/report`: the host's report (never secrets).
async fn host_report(
    State(st): State<St>,
    h: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = host_caller(&st, &h).await?;
    let b = object_body(body, "a report object")?;
    Ok(Json(st.store.host_report(&c, &Value::Object(b)).await?))
}

/// `POST /v1/operator/hosts/me/token/renew`: a new token for the controller's account (once a
/// day), provisional until its first use, which ends the old one.
async fn host_token_renew(State(st): State<St>, h: HeaderMap) -> R<axum::response::Response> {
    let c = host_caller(&st, &h).await?;
    Ok(no_store(st.store.host_token_renew(&c).await?))
}

/// `POST /v1/operator/hosts/me/deployments/{id}/token` (`{"reason", "note"?}`): the bridge. The
/// answer (`{"token", "tokenId", "expires", "provisional": true, "provisionalUntil"}`) comes once;
/// it is kept nowhere, also not for an `Idempotency-Key` (a repeat is a repeat, see the docs).
async fn bridge_token(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<axum::response::Response> {
    let c = host_caller(&st, &h).await?;
    let b = object_body(body, "{\"reason\": \"start\" | \"due\" | \"replace\" | \"recover\", \"note\"?}")?;
    let reason = b.get("reason").and_then(Value::as_str).unwrap_or("");
    let note = b.get("note").and_then(Value::as_str);
    Ok(no_store(st.store.bridge_token(&c, &id, reason, note).await?))
}

/// `POST /v1/operator/hosts/me/deployments/{id}/token/ack` (`{"tokenId"}`).
async fn bridge_ack(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = host_caller(&st, &h).await?;
    let b = object_body(body, "{\"tokenId\"}")?;
    let token = b.get("tokenId").and_then(Value::as_str).unwrap_or("");
    Ok(Json(st.store.bridge_ack(&c, &id, token).await?))
}

/// `PUT /v1/operator/registry/{source}` (`{"listVersion", "entries"}`): the controller writes the
/// list of a source.
async fn registry_put(
    State(st): State<St>,
    h: HeaderMap,
    Path(source): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = host_caller(&st, &h).await?;
    let b = object_body(body, "{\"listVersion\", \"entries\"}")?;
    Ok(Json(st.store.registry_put(&c, &source, &Value::Object(b)).await?))
}

/// `PATCH /v1/operator/registry/{source}/{name}/{version}` (`{"offered"}`): an operator offers an
/// entry or takes the offer back.
async fn registry_offer(
    State(st): State<St>,
    h: HeaderMap,
    Path((source, name, version)): Path<(String, String, String)>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    let b = object_body(body, "{\"offered\": true | false}")?;
    Ok(Json(st.store.registry_offer(&c, &source, &name, &version, &b).await?))
}

/// `PATCH /v1/operator/installs/{id}`: the controller moves an install on (`{"state", "error"?,
/// "next"?}`), an operator confirms its restart (`{"confirmRestart": true}`).
async fn install_patch(
    State(st): State<St>,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> R<Json<Value>> {
    let b = object_body(body, "{\"state\", \"error\"?, \"next\"?} or {\"confirmRestart\": true}")?;
    if b.contains_key("confirmRestart") {
        let c = caller(&st, &h).await?;
        return Ok(Json(st.store.install_confirm(&c, &id, &b).await?));
    }
    let c = host_caller(&st, &h).await?;
    Ok(Json(st.store.install_progress(&c, &id, &b).await?))
}

/// `DELETE /v1/operator/registry/{source}`: an operator resets a source (its list version is
/// forgotten, its entries become withdrawn).
async fn registry_reset(State(st): State<St>, h: HeaderMap, Path(source): Path<String>) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    Ok(Json(st.store.registry_reset(&c, &source).await?))
}

#[derive(Deserialize)]
struct InstallsQuery {
    state: Option<String>,
}

/// `GET /v1/operator/installs[?state=]`: every tenant's installs, for an operator.
async fn operator_installs(State(st): State<St>, h: HeaderMap, q: axum::extract::Query<InstallsQuery>) -> R<Json<Value>> {
    let c = caller(&st, &h).await?;
    Ok(Json(st.store.operator_installs(&c, q.state.as_deref()).await?))
}

//! Failures of processing work. A processing type (a type with `@retries`) is work a drone or a
//! schedule does on an object: an order subtype attached to it, or the result type of work on a
//! frozen object. Only the kernel counts failed attempts:
//!
//! - `POST /v1/objects/{id}/fail` reports one (the drone, after its work rolled back);
//! - a lock a filter on the processing type took (`POST /v1/locks {"filter": …}`) that expires
//!   while the type still hangs on the object counts one as well (the drone crashed).
//!
//! Each attempt below the limit sets a waiting time (`retryAfter`) in which a lock by filter on
//! the processing type leaves the object out. The attempt that reaches the limit (`@retries`,
//! default 3), or one reported as `final`, attaches the failure type generated for the processing
//! type (`<Type>Failure`, a `base:Failure`, `@noFreeze`) with a `base:FailureLog` in the park room
//! of `base`. A lock by filter leaves objects with an open failure out; the object appears in the
//! failure list (`GET /v1/failures`) until an administrator retries or discards the work.
//!
//! Rights: the failure list shows the failures of a processing type to whoever holds `read` on
//! its failure type at the root room (whatever room the object lies in); `delete` there resolves
//! them. The object itself stays as readable as it is.

use crate::Store;
use crate::agents::kernel_of;
use crate::context::{Ctx, db};
use crate::order::{Op, Order};
use crate::read::types_of;
use crate::schema::type_table;
use i3cm_core::catalog::{Art, FAILURE_LOG, TypeDef};
use i3cm_core::{BaseError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Longest message of a failed attempt (characters).
pub const MAX_FAILURE_MESSAGE: usize = 1000;
/// Largest log of a failed attempt (bytes).
pub const MAX_FAILURE_LOG: usize = 64 * 1024;
/// Longest tool name or version (characters).
pub const MAX_FAILURE_TOOL: usize = 200;
/// Waiting time after the first failed attempt; it doubles with each further one up to
/// [`RETRY_MAX_SECS`].
pub const RETRY_BASE_SECS: i64 = 60;
pub const RETRY_MAX_SECS: i64 = 3600;
/// Attempts of a processing type that names no number (`@retries()`).
pub const DEFAULT_RETRIES: u32 = 3;
/// Most failures one page of the failure list shows.
pub const MAX_FAILURES_PAGE: i64 = 500;
/// The message of an attempt counted because its lock expired.
pub const LOCK_EXPIRED_MESSAGE: &str = "the lock expired before the work was done";

/// `POST /v1/objects/{id}/fail`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct FailRequest {
    /// The processing type whose work failed.
    #[serde(rename = "type")]
    pub type_name: String,
    /// A short text without content of the object.
    pub message: String,
    /// Further attempts are pointless (a damaged archive, a package above the unpacker's limits):
    /// the failure type is attached at once.
    #[serde(rename = "final", default)]
    pub is_final: bool,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(rename = "toolVersion", default)]
    pub tool_version: Option<String>,
    /// Technical details only (step, error code, ids), at most 64 KiB.
    #[serde(default)]
    pub log: Option<String>,
}

/// The answer of `fail`.
#[derive(Debug, Clone, Serialize)]
pub struct FailAnswer {
    pub attempts: i32,
    pub retries: u32,
    /// The failure type is attached now: no further attempt until the failure is resolved.
    pub failed: bool,
    #[serde(rename = "failureType")]
    pub failure_type: String,
    /// Until then a lock by filter on the processing type leaves the object out.
    #[serde(rename = "retryAfter", skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<String>,
}

fn not_processing(t: &str) -> BaseError {
    BaseError::invalid("failure.not_processing", "the type is not a processing type")
        .with("type", t.to_string())
        .hint("a processing type declares @retries; report the attempt with that type")
}

fn denied() -> BaseError {
    BaseError::not_found("rights.denied", "not allowed or not found")
}

fn now_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// A processing type is attached to the objects it works on (an order subtype), or it is the
/// object's own type (a result of work on a frozen object).
fn attachable(d: &TypeDef) -> bool {
    !d.requires.types.is_empty() || !d.imprints_on.is_empty()
}

struct Attempt<'a> {
    message: &'a str,
    is_final: bool,
    tool: Option<&'a str>,
    tool_version: Option<&'a str>,
    log: Option<&'a str>,
}

impl Store {
    fn processing_def(&self, ctx: &Ctx, t: &str) -> Result<(TypeDef, String)> {
        let d = self
            .model
            .processing(t)
            .filter(|d| !ctx.inactive.contains(i3cm_core::Model::module_of(&d.name)))
            .ok_or_else(|| not_processing(t))?;
        let ft = d.failure_type.clone().ok_or_else(|| not_processing(t))?;
        Ok((d.clone(), ft))
    }

    /// Report a failed attempt of the work of processing type `req.type_name` on object `id`.
    /// Needs `write` on the processing type at the object (the right a drone works with).
    pub async fn fail(&self, ctx: &Ctx, id: Uuid, req: &FailRequest) -> Result<FailAnswer> {
        let (def, ft) = self.processing_def(ctx, &req.type_name)?;
        let message = req.message.trim();
        if message.is_empty() || message.chars().count() > MAX_FAILURE_MESSAGE {
            return Err(BaseError::invalid("failure.bad_message", "a failed attempt needs a message of 1 to 1000 characters")
                .with("max", MAX_FAILURE_MESSAGE as u64)
                .hint("name what failed in a short text without content of the object; details go into `log`"));
        }
        for (k, v) in [("tool", &req.tool), ("toolVersion", &req.tool_version)] {
            if v.as_ref().is_some_and(|v| v.chars().count() > MAX_FAILURE_TOOL) {
                return Err(BaseError::invalid("failure.bad_message", "tool and toolVersion have at most 200 characters").with("field", k));
            }
        }
        if req.log.as_ref().is_some_and(|l| l.len() > MAX_FAILURE_LOG) {
            return Err(BaseError::invalid("failure.log_too_large", "the log of a failed attempt is too large")
                .with("max", MAX_FAILURE_LOG as u64)
                .hint("keep only technical details (step, error code, ids) in the log, never content of the object"));
        }
        let c = self.client().await?;
        let places = Self::live_places(&**c, ctx.tenant, id).await?.ok_or_else(|| denied().with("id", id.to_string()))?;
        if !ctx.subject.kernel() && !ctx.subject.may(Art::Write, &def.name, &places) {
            return Err(denied().with("art", "write").with("type", def.name.clone()).with("id", id.to_string()));
        }
        let types = types_of(&**c, ctx.tenant, id, None).await?;
        if !types.contains_key(&def.name) {
            return Err(BaseError::conflict("failure.not_attached", "the object does not carry the processing type")
                .with("type", def.name.clone())
                .with("id", id.to_string()));
        }
        if types.contains_key(&ft) {
            return Err(BaseError::conflict("failure.open", "the work already failed; the failure waits in the failure list")
                .with("type", def.name.clone())
                .with("failureType", ft)
                .hint("an administrator retries or discards it (POST /v1/failures/{id}/{type}/retry or /discard)"));
        }
        drop(c);
        let attempt = Attempt {
            message,
            is_final: req.is_final,
            tool: req.tool.as_deref(),
            tool_version: req.tool_version.as_deref(),
            log: req.log.as_deref(),
        };
        self.count_attempt(ctx, id, &def, &ft, &attempt, Some(ctx.me())).await
    }

    /// Count one attempt; at the limit (or final) attach the failure type as the kernel. `holder`:
    /// the account whose locks the kernel presents (the reporting drone still holds its lock).
    async fn count_attempt(
        &self,
        ctx: &Ctx,
        id: Uuid,
        def: &TypeDef,
        ft: &str,
        a: &Attempt<'_>,
        holder: Option<Uuid>,
    ) -> Result<FailAnswer> {
        let retries = def.retries.unwrap_or(DEFAULT_RETRIES);
        let c = self.client().await?;
        let attempts: i32 = c
            .query_one(
                "INSERT INTO failure_attempt (tenant_id, object_id, type_name, attempts, message) VALUES ($1,$2,$3,1,$4) \
                 ON CONFLICT (tenant_id, object_id, type_name) DO UPDATE SET attempts = failure_attempt.attempts + 1, message = excluded.message, at = now() \
                 RETURNING attempts",
                &[&ctx.tenant, &id, &def.name, &a.message],
            )
            .await
            .map_err(db)?
            .get(0);
        // the attempt is counted: an expiry of the same lock must not count it again
        c.execute("UPDATE lease SET work_type = NULL WHERE tenant_id=$1 AND object_id=$2 AND work_type=$3", &[&ctx.tenant, &id, &def.name])
            .await
            .map_err(db)?;
        let failed = a.is_final || attempts as u32 >= retries;
        if !failed {
            let wait = (RETRY_BASE_SECS << (attempts - 1).clamp(0, 16)).min(RETRY_MAX_SECS);
            let until: String = c
                .query_one(
                    "UPDATE failure_attempt SET retry_after = now() + make_interval(secs => $4) WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3 \
                     RETURNING to_char(retry_after AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
                    &[&ctx.tenant, &id, &def.name, &(wait as f64)],
                )
                .await
                .map_err(db)?
                .get(0);
            return Ok(FailAnswer { attempts, retries, failed: false, failure_type: ft.to_string(), retry_after: Some(until) });
        }
        c.execute(
            "UPDATE failure_attempt SET retry_after = NULL WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3",
            &[&ctx.tenant, &id, &def.name],
        )
        .await
        .map_err(db)?;
        drop(c);
        self.attach_failure(ctx, id, def, ft, attempts, a, holder).await?;
        Ok(FailAnswer { attempts, retries, failed: true, failure_type: ft.to_string(), retry_after: None })
    }

    #[allow(clippy::too_many_arguments)]
    async fn attach_failure(
        &self,
        ctx: &Ctx,
        id: Uuid,
        def: &TypeDef,
        ft: &str,
        attempts: i32,
        a: &Attempt<'_>,
        holder: Option<Uuid>,
    ) -> Result<()> {
        let context = def.failure_context.clone().unwrap_or_else(|| def.name.clone());
        let c = self.client().await?;
        let park: Uuid = c
            .query_opt("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='base:park'", &[&ctx.tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| BaseError::internal("the tenant has no park room of base yet"))?;
        let locks: Vec<String> = match holder {
            Some(h) => c
                .query(
                    "SELECT DISTINCT id FROM lease WHERE tenant_id=$1 AND object_id=$2 AND holder=$3 AND mode='write' AND expires_at > now()",
                    &[&ctx.tenant, &id, &h],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect(),
            None => vec![],
        };
        drop(c);
        // the log first, in the park room of base: an object of the kernel, read through the list
        let mut log_values = Map::new();
        log_values.insert("object".into(), Value::String(id.to_string()));
        log_values.insert("processingType".into(), Value::String(def.name.clone()));
        log_values.insert("context".into(), Value::String(context.clone()));
        if let Some(l) = a.log.filter(|l| !l.is_empty()) {
            log_values.insert("log".into(), Value::String(l.to_string()));
        }
        let mut k = kernel_of(ctx);
        let made = self
            .execute(
                &mut k,
                &Order {
                    dry_run: false,
                    ops: vec![Op::Create {
                        local: Some("log".into()),
                        room: Some(park.to_string()),
                        types: BTreeMap::from([(FAILURE_LOG.to_string(), log_values)]),
                        same_rooms_as: None,
                        same_whole_as: None,
                    }],
                    locks: vec![],
                    release: false,
                    expect: BTreeMap::new(),
                },
            )
            .await?;
        let log_id = made.created.get("log").copied().ok_or_else(|| BaseError::internal("the failure log was not created"))?;
        let mut v = Map::new();
        v.insert("message".into(), Value::String(a.message.to_string()));
        if let Some(t) = a.tool {
            v.insert("tool".into(), Value::String(t.to_string()));
        }
        if let Some(t) = a.tool_version {
            v.insert("toolVersion".into(), Value::String(t.to_string()));
        }
        v.insert("failedAt".into(), Value::String(now_utc()));
        v.insert("attempts".into(), json!(attempts));
        v.insert("final".into(), Value::Bool(a.is_final));
        v.insert("processingType".into(), Value::String(def.name.clone()));
        v.insert("context".into(), Value::String(context));
        v.insert("log".into(), Value::String(log_id.to_string()));
        let mut k = kernel_of(ctx);
        k.order.locks = locks;
        k.order.holder = holder;
        let r = self
            .execute(
                &mut k,
                &Order {
                    dry_run: false,
                    ops: vec![Op::Attach { id: id.to_string(), type_name: ft.to_string(), values: v }],
                    locks: vec![],
                    release: false,
                    expect: BTreeMap::new(),
                },
            )
            .await;
        if let Err(e) = r {
            let mut k = kernel_of(ctx);
            let _ = self
                .execute(
                    &mut k,
                    &Order {
                        dry_run: false,
                        ops: vec![Op::Delete { id: log_id.to_string() }],
                        locks: vec![],
                        release: false,
                        expect: BTreeMap::new(),
                    },
                )
                .await;
            return Err(e);
        }
        Ok(())
    }

    /// Whether a lock by filter on processing type `pt` leaves object `id` out: it carries the
    /// failure type `ft` or waits for its next attempt.
    pub(crate) async fn failure_blocked<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        id: Uuid,
        pt: &str,
        ft: &str,
    ) -> Result<bool> {
        Ok(c.query_one(
            "SELECT EXISTS (SELECT 1 FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND type_name=$4 AND valid_to IS NULL AND deleted_at IS NULL) \
             OR EXISTS (SELECT 1 FROM failure_attempt WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3 AND retry_after > now())",
            &[&tenant, &id, &pt, &ft],
        )
        .await
        .map_err(db)?
        .get(0))
    }

    /// Count an attempt for each lock by filter on a processing type that expired while the type
    /// still hangs on the object (the drone did not finish and did not report). Runs with the
    /// sweep; answers how many were counted.
    pub async fn count_expired_locks(&self) -> Result<u64> {
        let c = self.client().await?;
        let rows = c
            .query(
                "WITH x AS (SELECT tenant_id, id, object_id, work_type FROM lease WHERE work_type IS NOT NULL AND NOT part AND expires_at <= now() FOR UPDATE SKIP LOCKED), \
                 u AS (UPDATE lease l SET work_type = NULL FROM x WHERE l.tenant_id=x.tenant_id AND l.id=x.id AND l.object_id=x.object_id) \
                 SELECT tenant_id, object_id, work_type FROM x",
                &[],
            )
            .await
            .map_err(db)?;
        drop(c);
        let mut n = 0;
        for r in rows {
            let (tenant, id, pt): (Uuid, Uuid, String) = (r.get(0), r.get(1), r.get(2));
            let Some(def) = self.model.processing(&pt).cloned() else { continue };
            let Some(ft) = def.failure_type.clone() else { continue };
            let res = async {
                let k = self.kernel_ctx(tenant).await?;
                let c = self.client().await?;
                if Self::live_places(&**c, tenant, id).await?.is_none() {
                    return Ok(false);
                }
                let types = types_of(&**c, tenant, id, None).await?;
                if types.get(&pt) != Some(&false) || types.contains_key(&ft) {
                    return Ok(false);
                }
                drop(c);
                let a = Attempt { message: LOCK_EXPIRED_MESSAGE, is_final: false, tool: None, tool_version: None, log: None };
                self.count_attempt(&k, id, &def, &ft, &a, None).await.map(|_| true)
            }
            .await;
            match res {
                Ok(true) => n += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!(error = %e.description, object = %id, "counting an expired lock as a failed attempt failed"),
            }
        }
        Ok(n)
    }

    /// May the caller see (`Art::Read`) or resolve (`Art::Delete`) the failures of failure type
    /// `ft`: the right on it at the root room, whatever room the object lies in.
    fn may_failures(ctx: &Ctx, art: Art, ft: &str) -> bool {
        ctx.subject.kernel() || (!ctx.subject.drone && ctx.subject.may(art, ft, &[vec![ctx.root]]))
    }

    /// `GET /v1/failures`: the open failures the caller may see, newest first, optionally of one
    /// failure context or processing type.
    pub async fn failures(
        &self,
        ctx: &Ctx,
        context: Option<&str>,
        type_name: Option<&str>,
        limit: Option<i64>,
        lang: &str,
    ) -> Result<Value> {
        let limit = limit.unwrap_or(100).clamp(1, MAX_FAILURES_PAGE);
        let c = self.client().await?;
        let mut out: Vec<(String, Value)> = vec![];
        let mut more = false;
        for def in self.model.processing_types() {
            if ctx.inactive.contains(i3cm_core::Model::module_of(&def.name)) {
                continue;
            }
            let Some(ft) = def.failure_type.as_deref() else { continue };
            let cx = def.failure_context.clone().unwrap_or_else(|| def.name.clone());
            if context.is_some_and(|x| x != cx) || type_name.is_some_and(|x| x != def.name) || !Self::may_failures(ctx, Art::Read, ft) {
                continue;
            }
            let Some(fdef) = self.model.type_def(ft) else { continue };
            let rows = c
                .query(
                    &format!(
                        "SELECT f.object_id, to_jsonb(f) FROM {} f \
                         JOIN object_type ot ON ot.tenant_id=f.tenant_id AND ot.object_id=f.object_id AND ot.type_name=$2 AND ot.valid_to IS NULL AND ot.deleted_at IS NULL \
                         JOIN object_state s ON s.tenant_id=f.tenant_id AND s.object_id=f.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                         WHERE f.tenant_id=$1 AND f.valid_to IS NULL AND f.deleted_at IS NULL AND f.\"resolution\" IS NULL \
                         ORDER BY f.\"failedAt\" DESC, f.object_id LIMIT $3",
                        type_table(fdef)
                    ),
                    &[&ctx.tenant, &ft, &(limit + 1)],
                )
                .await
                .map_err(db)?;
            for r in rows {
                let (id, row): (Uuid, Value) = (r.get(0), r.get(1));
                let rooms: Vec<Uuid> = c
                    .query(
                        "SELECT DISTINCT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL ORDER BY room_id",
                        &[&ctx.tenant, &id],
                    )
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect();
                let mut e = Map::new();
                e.insert("id".into(), Value::String(id.to_string()));
                e.insert("rooms".into(), json!(rooms));
                e.insert("processingType".into(), Value::String(def.name.clone()));
                e.insert("failureType".into(), Value::String(ft.to_string()));
                e.insert("context".into(), Value::String(cx.clone()));
                for k in ["message", "tool", "toolVersion", "failedAt", "attempts", "final"] {
                    if let Some(v) = row.get(k).filter(|v| !v.is_null()) {
                        e.insert(k.into(), v.clone());
                    }
                }
                let types = types_of(&**c, ctx.tenant, id, None).await?;
                let main = types
                    .iter()
                    .filter(|(t, imp)| !**imp && !self.model.is_failure_type(t))
                    .map(|(t, _)| t)
                    .find(|t| self.model.type_def(t).is_some_and(|d| !attachable(d)))
                    .cloned();
                if let Some(m) = main {
                    e.insert("mainType".into(), Value::String(m));
                }
                if let Some(log) = row.get("log").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()) {
                    e.insert("log".into(), self.failure_log(&**c, ctx.tenant, log).await?);
                }
                // readable: the caller reads a type of the object beyond the failure types (the
                // right on a failure type shows the failure part, nothing else)
                let mut shown = vec![];
                if self.readable_on(&**c, ctx, id).await? {
                    let view = self.view(&**c, ctx, id, None, lang).await?;
                    shown = view.types.into_iter().filter(|t| !self.model.is_failure_type(&t.type_name)).collect();
                }
                e.insert("readable".into(), Value::Bool(!shown.is_empty()));
                if !shown.is_empty() {
                    e.insert("types".into(), serde_json::to_value(&shown).unwrap_or_default());
                }
                let at = row.get("failedAt").and_then(Value::as_str).unwrap_or_default().to_string();
                out.push((at, Value::Object(e)));
            }
        }
        out.sort_by(|a, b| b.0.cmp(&a.0));
        if out.len() as i64 > limit {
            out.truncate(limit as usize);
            more = true;
        }
        Ok(json!({"failures": out.into_iter().map(|(_, v)| v).collect::<Vec<_>>(), "more": more}))
    }

    async fn failure_log<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, log: Uuid) -> Result<Value> {
        let Some(d) = self.model.type_def(FAILURE_LOG) else { return Ok(Value::Null) };
        let row = c
            .query_opt(
                &format!("SELECT to_jsonb(l) FROM {} l WHERE l.tenant_id=$1 AND l.object_id=$2 AND l.valid_to IS NULL", type_table(d)),
                &[&tenant, &log],
            )
            .await
            .map_err(db)?;
        Ok(match row {
            Some(r) => {
                let v: Value = r.get(0);
                // a text value is stored with its format: the list gives the text
                let text = match v.get("log") {
                    Some(Value::Object(t)) => t.get("content").cloned().unwrap_or(Value::Null),
                    Some(x) => x.clone(),
                    None => Value::Null,
                };
                json!({"id": log, "log": text})
            }
            None => json!({"id": log, "log": null}),
        })
    }

    /// Resolve the failure of processing type `pt` on object `id`: `retry` takes the failure type
    /// off and sets the attempts back; `discard` takes failure and processing type off (on a result
    /// object, whose type is the processing type, the failure stays with `resolution`
    /// `discarded`). Needs `delete` on the failure type at the root room. The module's hooks run;
    /// a hook may refuse.
    pub async fn resolve_failure(&self, ctx: &Ctx, id: Uuid, pt: &str, discard: bool) -> Result<Value> {
        let (def, ft) = self.processing_def(ctx, pt)?;
        if !Self::may_failures(ctx, Art::Delete, &ft) {
            return Err(denied().with("art", "delete").with("type", ft));
        }
        let c = self.client().await?;
        let types = types_of(&**c, ctx.tenant, id, None).await?;
        let fdef = self.model.require_type(&ft)?;
        let row = c
            .query_opt(
                &format!(
                    "SELECT to_jsonb(f) FROM {} f WHERE f.tenant_id=$1 AND f.object_id=$2 AND f.valid_to IS NULL AND f.deleted_at IS NULL",
                    type_table(fdef)
                ),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .map(|r| r.get::<_, Value>(0));
        let open = types.contains_key(&ft) && row.as_ref().is_some_and(|r| r.get("resolution").is_none_or(Value::is_null));
        if !open || Self::live_places(&**c, ctx.tenant, id).await?.is_none() {
            return Err(BaseError::not_found("failure.not_found", "no open failure of this processing type on the object")
                .with("id", id.to_string())
                .with("type", def.name.clone()));
        }
        drop(c);
        let log = row.as_ref().and_then(|r| r.get("log")).and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok());
        let at = now_utc();
        let keep = discard && !(attachable(&def) && types.get(&def.name) == Some(&false));
        let resolution = if discard { "discarded" } else { "retried" };
        let mut v = Map::new();
        v.insert("resolution".into(), Value::String(resolution.into()));
        v.insert("resolvedAt".into(), Value::String(at.clone()));
        v.insert("resolvedBy".into(), Value::String(ctx.me().to_string()));
        let mut ops = vec![Op::Update { id: id.to_string(), types: BTreeMap::from([(ft.clone(), v)]) }];
        if !keep {
            ops.push(Op::Detach { id: id.to_string(), type_name: ft.clone() });
        }
        if discard && !keep {
            ops.push(Op::Detach { id: id.to_string(), type_name: def.name.clone() });
        }
        if let Some(l) = log {
            let mut lv = Map::new();
            lv.insert("resolvedAt".into(), Value::String(at));
            ops.push(Op::Update { id: l.to_string(), types: BTreeMap::from([(FAILURE_LOG.to_string(), lv)]) });
        }
        let mut k = kernel_of(ctx);
        let res = self.execute(&mut k, &Order { dry_run: false, ops, locks: vec![], release: false, expect: BTreeMap::new() }).await?;
        let c = self.client().await?;
        c.execute("DELETE FROM failure_attempt WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3", &[&ctx.tenant, &id, &def.name])
            .await
            .map_err(db)?;
        Ok(json!({"id": id, "type": def.name, "resolution": resolution, "txn": res.txn}))
    }
}

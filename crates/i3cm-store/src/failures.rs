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
use crate::session::Audit;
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
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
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
    /// The attempt was counted (`false`: the expiry of the reporter's lock counted it already).
    pub counted: bool,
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

/// Who counts an attempt: the reporter of `fail` (its own locks are claimed and presented), or
/// the sweep for one expired lock by filter.
enum Claim {
    Fail { holder: Uuid },
    Expired { lease: String, filter: Option<String> },
}

/// Text PostgreSQL stores: without NUL characters.
fn no_nul(s: &str) -> String {
    s.replace('\0', "")
}

impl Store {
    /// At every start (cheap when there are none): a failure attached anew by an earlier version
    /// kept the resolution of the failure before it, so no list, retry, discard or lock by filter
    /// reached it. A live failure whose `failedAt` lies after its `resolvedAt` is such a one: its
    /// resolution is cleared in its current version, each repair logged. A failure resolved after
    /// it failed (a discarded failure on a result object) stays as it is.
    pub(crate) async fn repair_reattached_failures<C: tokio_postgres::GenericClient>(&self, c: &C) -> Result<()> {
        for d in self.model.catalog.types.iter().filter(|d| d.failure_of.is_some()) {
            let tb = type_table(d);
            let have: bool = c.query_one("SELECT to_regclass($1) IS NOT NULL", &[&tb]).await.map_err(db)?.get(0);
            if !have {
                continue;
            }
            let rows = c
                .query(
                    &format!(
                        "UPDATE {tb} SET \"resolution\"=NULL, \"resolvedAt\"=NULL, \"resolvedBy\"=NULL \
                         WHERE valid_to IS NULL AND deleted_at IS NULL AND \"resolution\" IS NOT NULL \
                           AND \"resolvedAt\" IS NOT NULL AND \"failedAt\" > \"resolvedAt\" \
                         RETURNING tenant_id, object_id"
                    ),
                    &[],
                )
                .await
                .map_err(db)?;
            for r in rows {
                tracing::warn!(tenant = %r.get::<_, Uuid>(0), object = %r.get::<_, Uuid>(1), r#type = %d.name,
                    "a failure attached anew carried the resolution of an earlier one: the resolution is cleared, the failure is open again");
            }
        }
        Ok(())
    }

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
    /// Needs read on the object and `write` on the processing type at it (the right a drone works
    /// with) or a valid lock by filter of the caller on the object for that processing type; a
    /// valid write lock of someone else refuses it (`lock.held`).
    pub async fn fail(&self, ctx: &Ctx, id: Uuid, req: &FailRequest) -> Result<FailAnswer> {
        let (def, ft) = self.processing_def(ctx, &req.type_name)?;
        let message = no_nul(req.message.trim());
        let message = message.trim();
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
        let (tool, tool_version, log) =
            (req.tool.as_deref().map(no_nul), req.tool_version.as_deref().map(no_nul), req.log.as_deref().map(no_nul));
        let c = self.client().await?;
        let gone = || denied().with("id", id.to_string());
        let places = Self::live_places(&**c, ctx.tenant, id).await?.ok_or_else(gone)?;
        // who cannot read the object learns nothing about its state (hidden objects included)
        if !self.readable_on(&**c, ctx, id).await? {
            return Err(gone());
        }
        // `write` on the processing type, or a valid lock by filter the caller holds on the object
        // for that work (a drone that found the object through its filter)
        // a write-protected object is written under a lock only (a rule's or a whole's placement
        // outside does not lift the protection)
        let write = ctx.subject.may(Art::Write, &def.name, &places);
        let shielded = if write {
            self.object_protection(&**c, ctx, Art::Write, id).await?
        } else if ctx.subject.protecting(Art::Write, &places).is_some() {
            // refused through a protected path: the protection's refusal where the right holds
            // without it, naming the object's `protectedBy` (else the protected room on the path)
            let mut free = ctx.subject.clone();
            free.protected.clear();
            if free.may(Art::Write, &def.name, &places) {
                match self.object_protection(&**c, ctx, Art::Write, id).await? {
                    Some(room) => Some(room),
                    None => ctx.subject.protecting(Art::Write, &places),
                }
            } else {
                None
            }
        } else {
            None
        };
        if !ctx.subject.kernel() && (!write || shielded.is_some()) {
            let leased: bool = c
                .query_one(
                    &format!(
                        "SELECT EXISTS (SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id=$2 AND holder=$3 AND {} AND expires_at > now())",
                        work::is(work::Work::Taken, "$4")
                    ),
                    &[&ctx.tenant, &id, &ctx.me(), &def.name],
                )
                .await
                .map_err(db)?
                .get(0);
            if !leased {
                if let Some(room) = shielded {
                    return Err(crate::order::protected_error(room, "write").with("type", def.name.clone()).with("id", id.to_string()));
                }
                return Err(denied().with("art", "write").with("type", def.name.clone()).with("id", id.to_string()));
            }
        }
        if let Some(r) = c
            .query_opt(
                "SELECT holder, to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM lease \
                 WHERE tenant_id=$1 AND object_id=$2 AND expires_at > now() AND mode='write' AND scope='all' AND holder <> $3 LIMIT 1",
                &[&ctx.tenant, &id, &ctx.me()],
            )
            .await
            .map_err(db)?
        {
            let (holder, until): (Uuid, String) = (r.get(0), r.get(1));
            return Err(BaseError::conflict("lock.held", "the object is locked by someone else")
                .with("id", id.to_string())
                .with("holder", holder.to_string())
                .with("expires", until)
                .hint("the holder of the lock reports the failure, or wait until the lock expires"));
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
        let attempt =
            Attempt { message, is_final: req.is_final, tool: tool.as_deref(), tool_version: tool_version.as_deref(), log: log.as_deref() };
        let answer = self.count_attempt(ctx, id, &def, &ft, &attempt, Claim::Fail { holder: ctx.me() }).await?;
        answer.ok_or_else(|| BaseError::internal("a reported attempt is always answered"))
    }

    /// Count one attempt in one transaction: claim the lock it stems from, raise the counter
    /// (under a row lock) with its waiting time, and at the limit (or final) create the log and
    /// attach the failure type as the kernel. When attaching fails, the counter and the claim
    /// roll back with it. `None`: the sweep found nothing to count (the lock was claimed
    /// meanwhile, or the object no longer stands in the lock's filter).
    async fn count_attempt(
        &self,
        ctx: &Ctx,
        id: Uuid,
        def: &TypeDef,
        ft: &str,
        a: &Attempt<'_>,
        claim: Claim,
    ) -> Result<Option<FailAnswer>> {
        let retries = def.retries.unwrap_or(DEFAULT_RETRIES);
        let mut k = kernel_of(ctx);
        let sess = self.begin(&k, &Audit { module: None, function: Some("fail".into()), tool: None }).await?;
        let step = async {
            let c = sess.client();
            let tenant = ctx.tenant;
            let mut counted = true;
            match &claim {
                Claim::Expired { lease, filter } => {
                    let n = c
                        .execute(
                            &format!(
                                "UPDATE lease SET {} WHERE tenant_id=$1 AND id=$2 AND object_id=$3 AND {} AND NOT part AND expires_at <= now()",
                                work::SET_SWEPT,
                                work::is(work::Work::Open, "$4")
                            ),
                            &[&tenant, lease, &id, &def.name],
                        )
                        .await
                        .map_err(db)?;
                    if n == 0 {
                        return Ok::<_, BaseError>((None, false));
                    }
                    // still the work the lock was taken for: live, the type attached, no open
                    // failure, and in the lock's filter
                    let live = Self::live_places(c, tenant, id).await?.is_some();
                    let types = if live { types_of(c, tenant, id, None).await? } else { Default::default() };
                    let mut stands = live && types.get(&def.name) == Some(&false) && !types.contains_key(ft);
                    if stands && let Some(f) = filter {
                        stands = self.matches_named(c, ctx, f, id).await?;
                    }
                    if !stands {
                        return Ok((None, true));
                    }
                }
                Claim::Fail { holder } => {
                    let n = c
                        .execute(
                            &format!(
                                "UPDATE lease SET {} WHERE tenant_id=$1 AND object_id=$2 AND holder=$3 AND {}",
                                work::SET_CLAIMED,
                                work::is(work::Work::Open, "$4")
                            ),
                            &[&tenant, &id, holder, &def.name],
                        )
                        .await
                        .map_err(db)?;
                    if n == 0 {
                        // the sweep counted the expiry of the reporter's lock already, and the
                        // reporter holds no lock on the object any more: the same attempt; or a
                        // report of the reporter claimed its valid lock already (a repeat of
                        // a report whose answer got lost): the same attempt as well
                        let row = c
                            .query_one(
                                &format!(
                                    "SELECT EXISTS (SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id=$2 AND holder=$3 AND NOT part AND {}), \
                                            EXISTS (SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id=$2 AND holder=$3 AND expires_at > now()), \
                                            EXISTS (SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id=$2 AND holder=$3 AND NOT part AND {} AND expires_at > now())",
                                    work::is(work::Work::Swept, "$4"),
                                    work::is(work::Work::Claimed, "$4")
                                ),
                                &[&tenant, &id, holder, &def.name],
                            )
                            .await
                            .map_err(db)?;
                        let (swept, live, claimed): (bool, bool, bool) = (row.get(0), row.get(1), row.get(2));
                        counted = !(swept && !live) && !claimed;
                    }
                }
            }
            c.execute(
                "INSERT INTO failure_attempt (tenant_id, object_id, type_name, attempts, message) VALUES ($1,$2,$3,0,'') ON CONFLICT DO NOTHING",
                &[&tenant, &id, &def.name],
            )
            .await
            .map_err(db)?;
            let row = c
                .query_one(
                    "SELECT attempts, to_char(retry_after AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM failure_attempt \
                     WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3 FOR UPDATE",
                    &[&tenant, &id, &def.name],
                )
                .await
                .map_err(db)?;
            if !counted {
                let attempts: i32 = row.get(0);
                return Ok((
                    Some(FailAnswer {
                        attempts,
                        retries,
                        failed: false,
                        counted: false,
                        failure_type: ft.to_string(),
                        retry_after: row.get(1),
                    }),
                    false,
                ));
            }
            // the counter and its waiting time in one statement (the right side reads the old row)
            let row = c
                .query_one(
                    "UPDATE failure_attempt SET attempts = attempts + 1, message = $4, at = now(), \
                     retry_after = CASE WHEN $5 OR attempts + 1 >= $6 THEN NULL \
                       ELSE now() + make_interval(secs => least($7::float8 * power(2::float8, attempts::float8), $8::float8)) END \
                     WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3 \
                     RETURNING attempts, to_char(retry_after AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
                    &[&tenant, &id, &def.name, &a.message, &a.is_final, &(retries as i32), &(RETRY_BASE_SECS as f64), &(RETRY_MAX_SECS as f64)],
                )
                .await
                .map_err(db)?;
            let attempts: i32 = row.get(0);
            let failed = a.is_final || attempts as u32 >= retries;
            let answer = FailAnswer { attempts, retries, failed, counted: true, failure_type: ft.to_string(), retry_after: row.get(1) };
            Ok((Some(answer), true))
        }
        .await;
        let (answer, keep) = match step {
            Ok(x) => x,
            Err(e) => {
                sess.abort().await;
                return Err(e);
            }
        };
        let Some(answer) = answer.clone().filter(|x| x.failed) else {
            // nothing to attach: keep what was counted or claimed
            if keep {
                sess.client().batch_execute("COMMIT").await.map_err(db)?;
            }
            sess.abort().await;
            return Ok(answer);
        };
        // at the limit: the log and the failure type in the same transaction as the counter
        let context = def.failure_context.clone().unwrap_or_else(|| def.name.clone());
        let tenant = ctx.tenant;
        let prep = async {
            let c = sess.client();
            let park: Uuid = c
                .query_opt("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='base:park'", &[&tenant])
                .await
                .map_err(db)?
                .map(|r| r.get(0))
                .ok_or_else(|| BaseError::internal("the tenant has no park room of base yet"))?;
            let locks: Vec<String> = match &claim {
                Claim::Fail { holder } => c
                    .query(
                        "SELECT DISTINCT id FROM lease WHERE tenant_id=$1 AND object_id=$2 AND holder=$3 AND mode='write' AND expires_at > now() AND id NOT LIKE 'tx\\_%'",
                        &[&tenant, &id, holder],
                    )
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect(),
                Claim::Expired { .. } => vec![],
            };
            Ok::<_, BaseError>((park, locks))
        }
        .await;
        let (park, locks) = match prep {
            Ok(x) => x,
            Err(e) => {
                sess.abort().await;
                return Err(e);
            }
        };
        let mut log_values = Map::new();
        log_values.insert("object".into(), Value::String(id.to_string()));
        log_values.insert("processingType".into(), Value::String(def.name.clone()));
        log_values.insert("context".into(), Value::String(context.clone()));
        if let Some(l) = a.log.filter(|l| !l.is_empty()) {
            log_values.insert("log".into(), Value::String(l.to_string()));
        }
        let mut v = Map::new();
        v.insert("message".into(), Value::String(a.message.to_string()));
        if let Some(t) = a.tool {
            v.insert("tool".into(), Value::String(t.to_string()));
        }
        if let Some(t) = a.tool_version {
            v.insert("toolVersion".into(), Value::String(t.to_string()));
        }
        v.insert("failedAt".into(), Value::String(now_utc()));
        v.insert("attempts".into(), json!(answer.attempts));
        v.insert("final".into(), Value::Bool(a.is_final));
        v.insert("processingType".into(), Value::String(def.name.clone()));
        v.insert("context".into(), Value::String(context));
        // every attribute of the failure type is named: an earlier failure of the same type on
        // this object (retried or discarded) leaves nothing behind, above all no resolution
        if let Some(fdef) = self.model.type_def(ft) {
            for at in &fdef.attributes {
                v.entry(at.name.clone()).or_insert(Value::Null);
            }
        }
        k.order.locks = locks;
        if let Claim::Fail { holder } = &claim {
            k.order.holder = Some(*holder);
        }
        let order = Order {
            dry_run: false,
            ops: vec![
                Op::Create {
                    local: Some("log".into()),
                    room: Some(park.to_string()),
                    types: BTreeMap::from([(FAILURE_LOG.to_string(), log_values)]),
                    same_rooms_as: None,
                    same_whole_as: None,
                },
                Op::Attach { id: id.to_string(), type_name: ft.to_string(), values: v },
            ],
            locks: vec![],
            release: false,
            expect: BTreeMap::new(),
            transaction: None,
            confirm: vec![],
        };
        self.execute_in_session(sess, &mut k, &order).await?;
        Ok(Some(answer))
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

    /// The SQL condition (on the alias `x.object_id`) that leaves out objects with an open failure
    /// of processing type `pt` or waiting for their next attempt, as a lock by filter does; its
    /// two names go into `params`. `None` for a type that is no processing type.
    pub(crate) fn failure_condition(&self, pt: &str, params: &mut Vec<crate::sql::Param>) -> Option<String> {
        let ft = self.model.processing(pt)?.failure_type.clone()?;
        params.push(Box::new(ft));
        let f = params.len();
        params.push(Box::new(pt.to_string()));
        let p = params.len();
        Some(format!(
            "NOT EXISTS (SELECT 1 FROM object_type fo WHERE fo.tenant_id=x.tenant_id AND fo.object_id=x.object_id AND fo.type_name=${f} AND fo.valid_to IS NULL AND fo.deleted_at IS NULL) \
             AND NOT EXISTS (SELECT 1 FROM failure_attempt fa WHERE fa.tenant_id=x.tenant_id AND fa.object_id=x.object_id AND fa.type_name=${p} AND fa.retry_after > now())"
        ))
    }

    /// The types of object `id` that keep it from being frozen as far as failures go: those of
    /// [`types_of`] without failures already resolved (a discarded failure that stays on a result
    /// object) and without the interface `base:Failure`, which the open ones bring along.
    pub(crate) async fn freeze_types<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        id: Uuid,
    ) -> Result<BTreeMap<String, bool>> {
        let mut set = types_of(c, tenant, id, None).await?;
        set.remove(i3cm_core::catalog::FAILURE);
        let failures: Vec<String> = set.keys().filter(|t| self.model.is_failure_type(t)).cloned().collect();
        for t in failures {
            let Some(d) = self.model.type_def(&t) else { continue };
            let resolved = c
                .query_opt(
                    &format!(
                        "SELECT 1 FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL AND \"resolution\" IS NOT NULL",
                        type_table(d)
                    ),
                    &[&tenant, &id],
                )
                .await
                .map_err(db)?
                .is_some();
            if resolved {
                set.remove(&t);
            }
        }
        Ok(set)
    }

    /// Count an attempt for each lock by filter on a processing type that expired while the type
    /// still hangs on the object and the object still stands in the filter (the drone neither
    /// finished nor reported). Each lock is claimed in the transaction that counts it; when that
    /// fails, the lock stays for the next run. Runs with the sweep; answers how many were counted.
    pub async fn count_expired_locks(&self) -> Result<u64> {
        let c = self.client().await?;
        let rows = c
            .query(
                &format!(
                    "SELECT tenant_id, id, object_id, work_type, work_filter FROM lease WHERE {} AND NOT part AND expires_at <= now() LIMIT 1000",
                    work::ANY_OPEN
                ),
                &[],
            )
            .await
            .map_err(db)?;
        drop(c);
        let mut n = 0;
        for r in rows {
            let (tenant, lease, id, pt, filter): (Uuid, String, Uuid, String, Option<String>) =
                (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            let Some(def) = self.model.processing(&pt).cloned() else { continue };
            let Some(ft) = def.failure_type.clone() else { continue };
            let res = async {
                let k = self.kernel_ctx(tenant).await?;
                let a = Attempt { message: LOCK_EXPIRED_MESSAGE, is_final: false, tool: None, tool_version: None, log: None };
                self.count_attempt(&k, id, &def, &ft, &a, Claim::Expired { lease: lease.clone(), filter: filter.clone() }).await
            }
            .await;
            match res {
                Ok(Some(_)) => n += 1,
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(error = %e.description, object = %id, "counting an expired lock as a failed attempt failed; tried again by the next sweep")
                }
            }
        }
        Ok(n)
    }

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
                let mut e = Map::new();
                e.insert("id".into(), Value::String(id.to_string()));
                e.insert("processingType".into(), Value::String(def.name.clone()));
                e.insert("failureType".into(), Value::String(ft.to_string()));
                e.insert("context".into(), Value::String(cx.clone()));
                for k in ["message", "tool", "toolVersion", "failedAt", "attempts", "final"] {
                    if let Some(v) = row.get(k).filter(|v| !v.is_null()) {
                        e.insert(k.into(), v.clone());
                    }
                }
                if let Some(log) = self.failure_log(&**c, ctx.tenant, id, &def.name).await? {
                    e.insert("log".into(), log);
                }
                // readable: the caller reads a type of the object beyond the failure types (the
                // right on a failure type shows the failure part, nothing else)
                let mut shown = vec![];
                if self.readable_on(&**c, ctx, id).await? {
                    let view = self.view(&**c, ctx, id, None, lang).await?;
                    shown = view.types.into_iter().filter(|t| !self.model.is_failure_type(&t.type_name)).collect();
                }
                e.insert("readable".into(), Value::Bool(!shown.is_empty()));
                // where the object lies and what it is: only for a caller who reads the object
                if !shown.is_empty() {
                    e.insert("types".into(), serde_json::to_value(&shown).unwrap_or_default());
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
                    e.insert("rooms".into(), json!(rooms));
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

    /// The open log of the failure of processing type `pt` on object `id` (`{"id", "log"}`).
    async fn failure_log<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, pt: &str) -> Result<Option<Value>> {
        let Some(d) = self.model.type_def(FAILURE_LOG) else { return Ok(None) };
        let row = c
            .query_opt(
                &format!(
                    "SELECT l.object_id, to_jsonb(l) FROM {} l WHERE l.tenant_id=$1 AND l.\"object\"=$2 AND l.\"processingType\"=$3 \
                     AND l.\"resolvedAt\" IS NULL AND l.valid_to IS NULL AND l.deleted_at IS NULL ORDER BY l.valid_from DESC LIMIT 1",
                    type_table(d)
                ),
                &[&tenant, &id.to_string(), &pt],
            )
            .await
            .map_err(db)?;
        Ok(row.map(|r| {
            let (log, v): (Uuid, Value) = (r.get(0), r.get(1));
            // a text value is stored with its format: the list gives the text
            let text = match v.get("log") {
                Some(Value::Object(t)) => t.get("content").cloned().unwrap_or(Value::Null),
                Some(x) => x.clone(),
                None => Value::Null,
            };
            json!({"id": log, "log": text})
        }))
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
        let log = self
            .failure_log(&**c, ctx.tenant, id, &def.name)
            .await?
            .and_then(|v| v.get("id").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()));
        drop(c);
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
        // the counter goes in the same transaction as the failure
        let mut k = kernel_of(ctx);
        let sess =
            self.begin(&k, &Audit { module: None, function: Some(if discard { "discard" } else { "retry" }.into()), tool: None }).await?;
        if let Err(e) = sess
            .client()
            .execute("DELETE FROM failure_attempt WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3", &[&ctx.tenant, &id, &def.name])
            .await
            .map_err(db)
        {
            sess.abort().await;
            return Err(e);
        }
        let res = self
            .execute_in_session(
                sess,
                &mut k,
                &Order { dry_run: false, ops, locks: vec![], release: false, expect: BTreeMap::new(), transaction: None, confirm: vec![] },
            )
            .await?;
        Ok(json!({"id": id, "type": def.name, "resolution": resolution, "txn": res.txn}))
    }
}

/// What `lease.work_type` holds, and the SQL that reads and writes it: every reader goes through
/// here, so none mistakes a claimed or counted lock for open work.
///
/// * `NULL`: no lock by filter (a lock by id);
/// * the processing type: a lock by filter took the object for that work (open);
/// * `'!'` before the type: `fail` of its holder counted the attempt (claimed; a repeat of the
///   report while the lock is valid is the same attempt);
/// * `''`: the sweep counted its expiry (swept).
pub(crate) mod work {
    /// A state of the work of a lock by filter.
    #[derive(Clone, Copy)]
    pub(crate) enum Work {
        Open,
        Claimed,
        /// Open or claimed: the lock was taken for the work.
        Taken,
        Swept,
    }

    /// The condition that the lock is in state `w` for the processing type the SQL expression
    /// `ty` names (a parameter such as `$4`).
    pub(crate) fn is(w: Work, ty: &str) -> String {
        match w {
            Work::Open => format!("work_type = {ty}"),
            Work::Claimed => format!("work_type = '!' || {ty}"),
            Work::Taken => format!("work_type IN ({ty}, '!' || {ty})"),
            Work::Swept => "work_type = ''".into(),
        }
    }

    /// Locks by filter whose work is open, of any processing type.
    pub(crate) const ANY_OPEN: &str = "work_type IS NOT NULL AND work_type <> '' AND work_type NOT LIKE '!%'";
    /// Marks the open work as claimed by `fail`.
    pub(crate) const SET_CLAIMED: &str = "work_type = '!' || work_type";
    /// Marks the work as counted by the sweep.
    pub(crate) const SET_SWEPT: &str = "work_type = ''";
    /// Locks by filter in any state (a work lock).
    pub(crate) const ANY: &str = "work_type IS NOT NULL";
}

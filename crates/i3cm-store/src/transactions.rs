//! Explicit transactions: opened and ended by the caller over several requests; what they
//! write is pending until the end. The design is in `docs/developer/transactions.md`.
//!
//! - Every versioned table carries `pending_tx` and `closing_tx` (`schema::tx_ddl`). Between
//!   requests a pending version has `valid_to = valid_from` (no span of validity) and a version the
//!   transaction ends stays open: every read of the current state or of a state at a version sees
//!   the last valid state without knowing about transactions.
//! - A request of the transaction [`apply`]s it inside its own database transaction, runs like any
//!   order and [`park`]s it again before COMMIT; no other session ever sees the applied state.
//! - The end applies it, runs what an order runs at its end, and [`switch`]es everything to valid
//!   under its own transaction number in one database transaction.
//! - Rollback, abort and the deadline [`discard`] the pending work.

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::OrderResult;
use i3cm_core::catalog::{ANY, Art};
use i3cm_core::{BaseError, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Deadline of a transaction when `begin` names none.
pub const DEFAULT_TTL_SECS: i64 = 15 * 60;
/// Longest deadline of a tenant that sets none (`tenant.tx_ttl_max`).
pub const DEFAULT_MAX_TTL_SECS: i64 = 3600;
/// Longest deadline a tenant may set.
pub const MAX_TTL_SECS: i64 = 24 * 3600;
/// Objects one transaction may write (`tenant.tx_objects_max`).
pub const MAX_OBJECTS: i64 = 100_000;
/// Open transactions per account (`tenant.tx_open_max`).
pub const MAX_OPEN: i64 = 16;
/// The most a tenant's `tx_objects_max` counts for.
pub const MAX_OBJECTS_CAP: i64 = 1_000_000;
/// The most a tenant's `tx_open_max` counts for.
pub const MAX_OPEN_CAP: i64 = 256;
/// Days an ended transaction stays readable (`GET /v1/transactions/{id}`).
pub const KEEP_DAYS: i64 = 7;
/// Objects per page of `GET /v1/transactions/{id}/objects`.
pub const OBJECTS_PAGE: i64 = 200;

/// Flags of `tx_object`: what the requests of a transaction did to an object.
const CREATED: i32 = 1;
const TOUCHED: i32 = 2;
const END: i32 = 4;
const ATTACHED: i32 = 8;
const DETACHED: i32 = 16;
const SEARCHED: i32 = 32;
const FREEZE: i32 = 64;
const FREEZE_EXPLICIT: i32 = 128;
const UNNAMED: i32 = 256;
const CLONED: i32 = 512;

/// The id of the lock a transaction holds on what it writes.
pub fn lease_id(t: Uuid) -> String {
    format!("tx_{}", t.simple())
}

/// The transaction whose lock `lease` is, if it is one.
pub fn of_lease(lease: &str) -> Option<Uuid> {
    lease.strip_prefix("tx_").and_then(|s| Uuid::parse_str(s).ok())
}

/// A request of a transaction, as its session knows it.
#[derive(Debug, Clone)]
pub struct TxCall {
    pub id: Uuid,
    pub tenant: Uuid,
    /// The request is the end (`endTransaction`).
    pub end: bool,
}

/// What a request wrote, carried to the end of the transaction.
#[derive(Debug, Default, Clone)]
pub struct TxSets {
    pub created: BTreeSet<Uuid>,
    pub touched: BTreeSet<Uuid>,
    pub ends: BTreeSet<Uuid>,
    pub attached: BTreeSet<Uuid>,
    pub detached: BTreeSet<Uuid>,
    pub searched: BTreeSet<Uuid>,
    pub freeze: BTreeSet<Uuid>,
    pub freeze_explicit: BTreeSet<Uuid>,
    pub unnamed: BTreeSet<Uuid>,
    /// Objects made by a clone: their required values are checked at the end.
    pub cloned: BTreeSet<Uuid>,
}

/// `POST /v1/transactions`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BeginRequest {
    /// Seconds until the deadline.
    #[serde(default)]
    pub ttl: Option<i64>,
    /// Expected versions, checked at the end.
    #[serde(default)]
    pub expect: BTreeMap<String, i64>,
}

/// `POST /v1/transactions/{id}/end`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EndRequest {
    #[serde(default)]
    pub expect: BTreeMap<String, i64>,
    /// Run the end with its hooks and checks against the pending state, then roll it back: the
    /// transaction stays open and unchanged.
    #[serde(default)]
    pub dry_run: bool,
}

/// Errors that refuse only the one request: the transaction stays open.
pub fn is_transient(e: &BaseError) -> bool {
    matches!(e.error_id.as_str(), "lock.held" | "value.reserved" | "order.retry" | "tenant.busy")
}

/// A fault of the database or the connection (lost connection, serialization failure, shutdown,
/// out of resources): the request may be repeated, the transaction stays open.
fn db_fault(e: &BaseError) -> bool {
    if e.error_id != "internal" {
        return false;
    }
    // no connection from the pool, or the connection failed without an answer
    if matches!(e.params.get("fault").and_then(Value::as_str), Some("pool" | "connection")) {
        return true;
    }
    // lost connection (08…), serialization failure, too many connections, shutdown; not a lack of
    // resources a repeat would meet again (53200 out of shared memory, 53100 disk full)
    matches!(e.params.get("sqlstate").and_then(Value::as_str), Some(s) if s.starts_with("08") || s == "40001" || s == "53300" || s.starts_with("57P"))
}

/// Whether an error may not come again when the order is repeated: another order in the way
/// (deadlock, lock timeout, a later version), a serialization failure, a lost connection.
pub(crate) fn retryable(e: &BaseError) -> bool {
    e.error_id == "order.retry" || crate::schema_ensure::is_retryable(e) || db_fault(e)
}

/// Errors about the transaction itself (not of the work in it): nothing to abort.
fn about_tx(e: &BaseError) -> bool {
    matches!(e.error_id.as_str(), "tx.not_found" | "tx.not_open" | "tx.bad_id")
}

fn not_found() -> BaseError {
    BaseError::not_found("tx.not_found", "no such transaction")
}

fn not_open(state: &str) -> BaseError {
    BaseError::conflict("tx.not_open", "the transaction is not open").with("state", state.to_string())
}

fn expired() -> BaseError {
    BaseError::conflict("tx.expired", "the transaction passed its deadline and is rolled back")
}

/// The transaction id of an order (`"transaction"`).
pub fn parse_id(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| BaseError::invalid("tx.bad_id", "a transaction is named by its id").with("transaction", s.to_string()))
}

fn expect_map(m: &BTreeMap<String, i64>) -> Result<BTreeMap<Uuid, i64>> {
    m.iter()
        .map(|(k, v)| {
            Uuid::parse_str(k)
                .map(|id| (id, *v))
                .map_err(|_| BaseError::invalid("order.bad_expect", "expectVersions names objects by their id").with("id", k.clone()))
        })
        .collect()
}

fn expect_json(m: &BTreeMap<Uuid, i64>) -> Value {
    Value::Object(m.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
}

fn utc(col: &str) -> String {
    format!("to_char({col} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')")
}

/// The columns of a transaction as answered.
fn info_sql() -> String {
    format!(
        "SELECT id, state, owner, module, {}, objects, {}, {}, cause, error, txn, (SELECT k.seq FROM txn k WHERE k.tenant_id = tx.tenant_id AND k.id = tx.txn) FROM tx",
        utc("deadline"),
        utc("created_at"),
        utc("ended_at")
    )
}

fn info_of(r: &tokio_postgres::Row) -> Value {
    let mut v = json!({
        "id": r.get::<_, Uuid>(0),
        "state": r.get::<_, String>(1),
        "owner": r.get::<_, Uuid>(2),
        "deadline": r.get::<_, String>(4),
        "objects": r.get::<_, i64>(5),
        "created": r.get::<_, String>(6),
        "ended": r.get::<_, Option<String>>(7),
        "cause": r.get::<_, Option<String>>(8),
        "txn": r.get::<_, Option<i64>>(10),
        "seq": r.get::<_, Option<i64>>(11),
    });
    if let Some(m) = r.get::<_, Option<String>>(3) {
        v["module"] = json!(m);
    }
    if let Some(e) = r.get::<_, Option<Value>>(9) {
        v["error"] = e;
    }
    v
}

/// The limits of the tenant: (longest deadline in seconds, objects per transaction, open per
/// account).
async fn limits<C: GenericClient>(c: &C, tenant: Uuid) -> Result<(i64, i64, i64)> {
    let r = c.query_opt("SELECT tx_ttl_max, tx_objects_max, tx_open_max FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?;
    let (ttl, objects, open) = match r {
        Some(r) => (r.get::<_, Option<i32>>(0).map(i64::from), r.get::<_, Option<i64>>(1), r.get::<_, Option<i32>>(2).map(i64::from)),
        None => (None, None, None),
    };
    Ok((
        ttl.unwrap_or(DEFAULT_MAX_TTL_SECS).clamp(1, MAX_TTL_SECS),
        objects.unwrap_or(MAX_OBJECTS).clamp(1, MAX_OBJECTS_CAP),
        open.unwrap_or(MAX_OPEN).clamp(1, MAX_OPEN_CAP),
    ))
}

/// Whether `ctx` is the one who opened the transaction: the same account (for module code its
/// carrier), and for module code the same module.
fn owns(ctx: &Ctx, owner: Uuid, module: Option<&str>) -> bool {
    owner == ctx.me() && module == ctx.order.module.as_deref()
}

/// Start of a request of transaction `t` (in [`Store::begin`]): its row stays locked until the
/// request ends, so the requests of one transaction run one after the other. Records the expected
/// versions the request brings.
pub(crate) async fn enter(_store: &Store, c: &tokio_postgres::Client, ctx: &Ctx, t: Uuid) -> Result<TxCall> {
    let r = c
        .query_opt("SELECT owner, module, state, deadline > now() FROM tx WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &t])
        .await
        .map_err(db)?
        .ok_or_else(not_found)?;
    let (owner, module, state, live): (Uuid, Option<String>, String, bool) = (r.get(0), r.get(1), r.get(2), r.get(3));
    if !owns(ctx, owner, module.as_deref()) {
        return Err(not_found());
    }
    ctx.order.tx_entered.store(true, std::sync::atomic::Ordering::SeqCst);
    // the end marks the transaction `ending` before it begins; its dry run leaves it open
    let want = if ctx.order.tx_end && !ctx.order.tx_dry { "ending" } else { "open" };
    if state != want {
        return Err(not_open(&state));
    }
    if !live {
        return Err(expired());
    }
    if !ctx.order.expect.is_empty() {
        c.execute(
            "UPDATE tx SET expect = $3::jsonb || expect WHERE tenant_id=$1 AND id=$2",
            &[&ctx.tenant, &t, &expect_json(&ctx.order.expect)],
        )
        .await
        .map_err(db)?;
    }
    Ok(TxCall { id: t, tenant: ctx.tenant, end: ctx.order.tx_end })
}

async fn shift<C: GenericClient>(store: &Store, c: &C, t: &TxCall, step: &str, n: i64) -> Result<()> {
    let tables = crate::schema::versioned_tables(&store.model);
    c.execute("SELECT i3cm_tx_shift($1, $2, $3, $4, $5)", &[&t.tenant, &t.id, &step, &n, &tables]).await.map_err(db)?;
    Ok(())
}

/// Make the pending work of `t` current within the open request (`txn` closes the versions it
/// ends), then mark every row the request writes as pending.
pub(crate) async fn apply(store: &Store, c: &tokio_postgres::Client, t: &TxCall, txn: i64) -> Result<()> {
    shift(store, c, t, "apply", txn).await?;
    c.execute("SELECT set_config('i3cm.tx', $1, true)", &[&t.id.to_string()]).await.map_err(db)?;
    Ok(())
}

/// What the earlier requests of `t` left for its end.
pub(crate) async fn sets_of(c: &tokio_postgres::Client, t: &TxCall) -> Result<TxSets> {
    let mut s = TxSets::default();
    for r in c.query("SELECT object_id, flags FROM tx_object WHERE tenant_id=$1 AND tx=$2", &[&t.tenant, &t.id]).await.map_err(db)? {
        let (id, f): (Uuid, i32) = (r.get(0), r.get(1));
        for (bit, set) in [
            (CREATED, &mut s.created),
            (TOUCHED, &mut s.touched),
            (END, &mut s.ends),
            (ATTACHED, &mut s.attached),
            (DETACHED, &mut s.detached),
            (SEARCHED, &mut s.searched),
            (FREEZE, &mut s.freeze),
            (FREEZE_EXPLICIT, &mut s.freeze_explicit),
            (UNNAMED, &mut s.unnamed),
            (CLONED, &mut s.cloned),
        ] {
            if f & bit != 0 {
                set.insert(id);
            }
        }
    }
    Ok(s)
}

/// The objects transaction `t` wrote so far.
pub(crate) async fn objects_of<C: GenericClient>(c: &C, t: &TxCall) -> Result<Vec<Uuid>> {
    Ok(c.query("SELECT object_id FROM tx_object WHERE tenant_id=$1 AND tx=$2 ORDER BY object_id", &[&t.tenant, &t.id])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
}

/// End of a request of `t` (before COMMIT): park the pending work again and keep what the end
/// needs. The request's change rows, its versions of `last_txn` and its search index wait for the
/// end; the existing objects it wrote get the transaction's lock.
pub(crate) async fn park(
    store: &Store,
    c: &tokio_postgres::Client,
    ctx: &Ctx,
    t: &TxCall,
    txn: i64,
    sets: &TxSets,
    changes: Option<&Value>,
) -> Result<()> {
    let tenant = t.tenant;
    shift(store, c, t, "park", txn).await?;
    // what the request did, per object
    let mut flags: BTreeMap<Uuid, i32> = BTreeMap::new();
    for (bit, set) in [
        (CREATED, &sets.created),
        (TOUCHED, &sets.touched),
        (END, &sets.ends),
        (ATTACHED, &sets.attached),
        (DETACHED, &sets.detached),
        (SEARCHED, &sets.searched),
        (FREEZE, &sets.freeze),
        (FREEZE_EXPLICIT, &sets.freeze_explicit),
        (UNNAMED, &sets.unnamed),
        (CLONED, &sets.cloned),
    ] {
        for id in set {
            *flags.entry(*id).or_default() |= bit;
        }
    }
    for r in c.query("SELECT id FROM object WHERE tenant_id=$1 AND created_txn=$2", &[&tenant, &txn]).await.map_err(db)? {
        *flags.entry(r.get(0)).or_default() |= CREATED;
    }
    let (ids, bits): (Vec<Uuid>, Vec<i32>) = flags.into_iter().unzip();
    c.execute(
        "INSERT INTO tx_object AS o (tenant_id, tx, object_id, flags) SELECT $1, $2, x, f FROM unnest($3::uuid[], $4::int[]) AS u(x, f) \
         ON CONFLICT (tenant_id, tx, object_id) DO UPDATE SET flags = o.flags | EXCLUDED.flags",
        &[&tenant, &t.id, &ids, &bits],
    )
    .await
    .map_err(db)?;
    // the request's change rows wait for the end
    c.execute(
        "INSERT INTO tx_object AS o (tenant_id, tx, object_id, kinds) SELECT $1, $2, object_id, array_agg(DISTINCT kind) FROM object_change \
         WHERE tenant_id=$1 AND txn=$3 GROUP BY object_id \
         ON CONFLICT (tenant_id, tx, object_id) DO UPDATE SET kinds = ARRAY(SELECT DISTINCT k FROM unnest(o.kinds || EXCLUDED.kinds) k ORDER BY k)",
        &[&tenant, &t.id, &txn],
    )
    .await
    .map_err(db)?;
    c.execute("DELETE FROM object_change WHERE tenant_id=$1 AND txn=$2", &[&tenant, &txn]).await.map_err(db)?;
    // the version others see stays the one before the transaction
    c.execute(
        "UPDATE object o SET last_txn = b.before FROM tx_object b WHERE b.tenant_id=$1 AND b.tx=$2 AND b.before_set AND b.flags & $3 = 0 \
         AND o.tenant_id=b.tenant_id AND o.id=b.object_id AND o.last_txn IS DISTINCT FROM b.before",
        &[&tenant, &t.id, &CREATED],
    )
    .await
    .map_err(db)?;
    // everything existing the transaction wrote is locked for it until it ends; what it only
    // links to (or holds) gets a delete lock: others still write it, but it stays (no delete, no
    // detaching the type a pending link needs) until the end. A lock it held weaker becomes a
    // write lock once it writes the object.
    c.execute(
        "INSERT INTO lease AS l (tenant_id, id, object_id, mode, holder, expires_at) \
         SELECT b.tenant_id, x.lease, b.object_id, \
           CASE WHEN b.flags & ~$4::int = 0 AND b.flags & $5 <> 0 AND b.kinds = '{}' AND NOT b.before_set THEN 'delete' ELSE 'write' END, x.owner, x.deadline \
         FROM tx_object b JOIN tx x ON x.tenant_id=b.tenant_id AND x.id=b.tx \
         WHERE b.tenant_id=$1 AND b.tx=$2 AND b.flags & $3 = 0 \
         ON CONFLICT (tenant_id, id, object_id) DO UPDATE SET mode = 'write' WHERE EXCLUDED.mode = 'write' AND l.mode <> 'write'",
        &[&tenant, &t.id, &CREATED, &(END | UNNAMED), &END],
    )
    .await
    .map_err(db)?;
    c.execute(
        "INSERT INTO tx_call (tenant_id, tx, txn, changes) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        &[&tenant, &t.id, &txn, &changes],
    )
    .await
    .map_err(db)?;
    let n: i64 = c
        .query_one(
            "UPDATE tx SET objects = (SELECT count(*) FROM tx_object WHERE tenant_id=$1 AND tx=$2) WHERE tenant_id=$1 AND id=$2 RETURNING objects",
            &[&tenant, &t.id],
        )
        .await
        .map_err(db)?
        .get(0);
    let (_, max, _) = limits(c, ctx.tenant).await?;
    if n > max {
        return Err(BaseError::conflict("tx.too_large", "the transaction writes too many objects").with("max", max).with("objects", n));
    }
    Ok(())
}

/// The end of `t`, right before its search index and its commit number (in
/// [`crate::session::Session::finish`]): every pending version becomes valid from `txn`, every
/// version it ends closes at `txn`, in this one database transaction. The backup lists all of it
/// under the end's `seq`; nothing is rewritten after.
pub(crate) async fn switch(store: &Store, c: &tokio_postgres::Client, t: &TxCall, txn: i64) -> Result<()> {
    let tenant = t.tenant;
    shift(store, c, t, "switch", txn).await?;
    c.execute(
        "INSERT INTO object_change (tenant_id, object_id, txn, kind) SELECT b.tenant_id, b.object_id, $3, k FROM tx_object b, unnest(b.kinds) k \
         WHERE b.tenant_id=$1 AND b.tx=$2 ON CONFLICT DO NOTHING",
        &[&tenant, &t.id, &txn],
    )
    .await
    .map_err(db)?;
    c.execute(
        "UPDATE object o SET created_txn = $3, last_txn = NULL FROM tx_object b WHERE b.tenant_id=$1 AND b.tx=$2 AND b.flags & $4 <> 0 \
         AND o.tenant_id=b.tenant_id AND o.id=b.object_id",
        &[&tenant, &t.id, &txn, &CREATED],
    )
    .await
    .map_err(db)?;
    c.execute(
        "UPDATE object o SET last_txn = $3 FROM tx_object b WHERE b.tenant_id=$1 AND b.tx=$2 AND b.before_set AND b.flags & $4 = 0 \
         AND o.tenant_id=b.tenant_id AND o.id=b.object_id",
        &[&tenant, &t.id, &txn, &CREATED],
    )
    .await
    .map_err(db)?;
    // the audit lines of the requests become lines of the end
    c.execute(
        "INSERT INTO txn_audit (tenant_id, txn, seq, depth, module, function, identity, action, target, on_behalf_of) \
         SELECT a.tenant_id, $3, (SELECT coalesce(max(e.seq), 0) FROM txn_audit e WHERE e.tenant_id=$1 AND e.txn=$3) + row_number() OVER (ORDER BY a.txn, a.seq), \
           a.depth, a.module, a.function, a.identity, a.action, a.target, a.on_behalf_of \
         FROM txn_audit a JOIN tx_call k ON k.tenant_id=a.tenant_id AND k.txn=a.txn WHERE k.tenant_id=$1 AND k.tx=$2 AND a.txn <> $3",
        &[&tenant, &t.id, &txn],
    )
    .await
    .map_err(db)?;
    c.execute(
        "DELETE FROM txn_audit a USING tx_call k WHERE k.tenant_id=a.tenant_id AND k.txn=a.txn AND k.tenant_id=$1 AND k.tx=$2 AND a.txn <> $3",
        &[&tenant, &t.id, &txn],
    )
    .await
    .map_err(db)?;
    // the attempts of work its requests detached, or of objects they deleted, go now (an order of
    // its own drops them at once; a rollback keeps them)
    c.execute(
        "DELETE FROM failure_attempt f USING tx_object b WHERE b.tenant_id=$1 AND b.tx=$2 AND f.tenant_id=b.tenant_id AND f.object_id=b.object_id \
         AND (NOT EXISTS (SELECT 1 FROM object_type y WHERE y.tenant_id=f.tenant_id AND y.object_id=f.object_id AND y.type_name=f.type_name \
           AND y.valid_to IS NULL AND y.deleted_at IS NULL) \
         OR EXISTS (SELECT 1 FROM object_state s WHERE s.tenant_id=f.tenant_id AND s.object_id=f.object_id AND s.valid_to IS NULL \
           AND s.deleted_at IS NOT NULL))",
        &[&tenant, &t.id],
    )
    .await
    .map_err(db)?;
    c.execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2", &[&tenant, &lease_id(t.id)]).await.map_err(db)?;
    // the tickets its requests attached are used now
    c.execute("DELETE FROM pickup WHERE tenant_id=$1 AND held_tx=$2", &[&tenant, &t.id]).await.map_err(db)?;
    c.execute("DELETE FROM tx_object WHERE tenant_id=$1 AND tx=$2", &[&tenant, &t.id]).await.map_err(db)?;
    c.execute("UPDATE tx_call SET changes = NULL WHERE tenant_id=$1 AND tx=$2 AND changes IS NOT NULL", &[&tenant, &t.id])
        .await
        .map_err(db)?;
    c.execute("UPDATE tx SET state='committed', ended_at=now(), txn=$3 WHERE tenant_id=$1 AND id=$2", &[&tenant, &t.id, &txn])
        .await
        .map_err(db)?;
    Ok(())
}

/// Throw transaction `t` away in a database transaction of its own (`rolledBack` by its owner
/// while it is open, `aborted` by the kernel or an administrator also while it ends): pending
/// versions, objects it created and its locks go. Returns whether it was thrown away (false: it
/// had ended already).
pub(crate) async fn discard(store: &Store, tenant: Uuid, t: Uuid, state: &str, cause: Option<&str>, error: Option<Value>) -> Result<bool> {
    discard_in(store, tenant, t, state, cause, error, false).await
}

/// [`discard`]; with `skip` a transaction whose row another request holds (a long end) is left
/// for a later round instead of waited for.
async fn discard_in(
    store: &Store,
    tenant: Uuid,
    t: Uuid,
    state: &str,
    cause: Option<&str>,
    error: Option<Value>,
    skip: bool,
) -> Result<bool> {
    let c = store.client().await?;
    c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
    // the clean-up after a side request ran into its deadline is not bound by that deadline
    if crate::context::side_statement_ms().is_some() {
        c.batch_execute("SET LOCAL statement_timeout TO DEFAULT").await.map_err(db)?;
    }
    let res = async {
        let lock = if skip { "FOR UPDATE SKIP LOCKED" } else { "FOR UPDATE" };
        let Some(r) =
            c.query_opt(&format!("SELECT state FROM tx WHERE tenant_id=$1 AND id=$2 {lock}"), &[&tenant, &t]).await.map_err(db)?
        else {
            return Ok(false);
        };
        let now: String = r.get(0);
        if !(now == "open" || (now == "ending" && state == "aborted")) {
            return Ok(false);
        }
        let call = TxCall { id: t, tenant, end: false };
        shift(store, &**c, &call, "discard", 0).await?;
        // the objects it created go with everything keyed on them (as a purge does)
        let created: Vec<Uuid> = c
            .query("SELECT object_id FROM tx_object WHERE tenant_id=$1 AND tx=$2 AND flags & $3 <> 0", &[&tenant, &t, &CREATED])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if !created.is_empty() {
            // uploads of a created object as an account cannot exist yet: it was never valid
            crate::purge::purge_rows(&**c, tenant, &created).await?;
        }
        c.execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2", &[&tenant, &lease_id(t)]).await.map_err(db)?;
        // the tickets its requests attached are valid again (as far as they have not expired)
        c.execute("UPDATE pickup SET held_tx = NULL WHERE tenant_id=$1 AND held_tx=$2", &[&tenant, &t]).await.map_err(db)?;
        c.execute("DELETE FROM tx_object WHERE tenant_id=$1 AND tx=$2", &[&tenant, &t]).await.map_err(db)?;
        c.execute("UPDATE tx_call SET changes = NULL WHERE tenant_id=$1 AND tx=$2 AND changes IS NOT NULL", &[&tenant, &t])
            .await
            .map_err(db)?;
        c.execute(
            "UPDATE tx SET state=$3, cause=$4, error=$5, ended_at=now() WHERE tenant_id=$1 AND id=$2",
            &[&tenant, &t, &state, &cause, &error],
        )
        .await
        .map_err(db)?;
        Ok(true)
    }
    .await;
    match res {
        Ok(v) => {
            c.batch_execute("COMMIT").await.map_err(db)?;
            Ok(v)
        }
        Err(e) => {
            let _ = c.batch_execute("ROLLBACK").await;
            Err(e)
        }
    }
}

/// The end of a transaction without module code: apply, then finish as an order does.
pub async fn end_plain(store: &Store, mut session: crate::session::Session, ctx: &mut Ctx) -> Result<OrderResult> {
    if let Err(e) = session.tx_apply(store).await {
        session.abort().await;
        return Err(e);
    }
    // the hook phase `transaction` runs here: on the end state, before the kernel's checks
    let commit = !ctx.order.tx_dry;
    session.finish(store, ctx, commit).await
}

/// Step 0 of the end: the expected versions against the valid ones (objects the transaction did
/// not write are checked too); the objects stay share-locked until the end commits.
async fn check_expected(store: &Store, c: &tokio_postgres::Client, ctx: &Ctx, t: Uuid) -> Result<()> {
    let v: Value = c.query_one("SELECT expect FROM tx WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &t]).await.map_err(db)?.get(0);
    let expect: BTreeMap<Uuid, i64> =
        v.as_object().into_iter().flatten().filter_map(|(k, v)| Some((Uuid::parse_str(k).ok()?, v.as_i64()?))).collect();
    if expect.is_empty() {
        return Ok(());
    }
    versions_against(store, c, ctx, t, &expect).await
}

/// Expected versions an order of transaction `t` brings while it runs (module code's `order` with
/// `expectVersions`): in a request they join those of the transaction, checked at its end (the
/// first one per object counts); in the end itself they are checked at once against the valid
/// versions, and the objects stay share-locked until it commits.
pub(crate) async fn record_expected(
    store: &Store,
    c: &tokio_postgres::Client,
    ctx: &Ctx,
    t: &TxCall,
    expect: &BTreeMap<Uuid, i64>,
) -> Result<()> {
    if expect.is_empty() {
        return Ok(());
    }
    if !t.end {
        c.execute("UPDATE tx SET expect = $3::jsonb || expect WHERE tenant_id=$1 AND id=$2", &[&t.tenant, &t.id, &expect_json(expect)])
            .await
            .map_err(db)?;
        return Ok(());
    }
    versions_against(store, c, ctx, t.id, expect).await
}

/// The objects the end of `t` locks before its checks and hooks, in id order, with whether it
/// locks them for update (`true`: what the transaction wrote) or shares them (`false`: the ends
/// of the links it makes or removes, what it only links to, the objects of its expected versions).
/// Objects it created are left out: nobody else can reach them.
pub(crate) async fn end_locks(store: &Store, c: &tokio_postgres::Client, t: &TxCall) -> Result<Vec<(Uuid, bool)>> {
    let mut want: BTreeMap<Uuid, bool> = BTreeMap::new();
    let mut created = BTreeSet::new();
    // as `park` gives its locks: what it only links to (or holds) is shared, the rest written
    for r in c
        .query(
            "SELECT object_id, flags & $3 <> 0, NOT (flags & ~$4::int = 0 AND flags & $5 <> 0 AND kinds = '{}' AND NOT before_set) \
             FROM tx_object WHERE tenant_id=$1 AND tx=$2",
            &[&t.tenant, &t.id, &CREATED, &(END | UNNAMED), &END],
        )
        .await
        .map_err(db)?
    {
        let (id, new, write): (Uuid, bool, bool) = (r.get(0), r.get(1), r.get(2));
        if new {
            created.insert(id);
        } else {
            want.insert(id, write);
        }
    }
    for r in &store.model.catalog.references {
        let tb = crate::schema::ref_table(r);
        let sql = format!(
            "SELECT a_id, b_id FROM {tb} WHERE tenant_id=$1 AND pending_tx=$2 UNION SELECT a_id, b_id FROM {tb} WHERE tenant_id=$1 AND closing_tx=$2"
        );
        for row in c.query(&sql, &[&t.tenant, &t.id]).await.map_err(db)? {
            for id in [row.get::<_, Uuid>(0), row.get::<_, Uuid>(1)] {
                if !created.contains(&id) {
                    want.entry(id).or_insert(false);
                }
            }
        }
    }
    let v: Value = c.query_one("SELECT expect FROM tx WHERE tenant_id=$1 AND id=$2", &[&t.tenant, &t.id]).await.map_err(db)?.get(0);
    for id in v.as_object().into_iter().flatten().filter_map(|(k, _)| Uuid::parse_str(k).ok()) {
        if !created.contains(&id) {
            want.entry(id).or_insert(false);
        }
    }
    Ok(want.into_iter().collect())
}

/// Expected versions against the valid ones of transaction `t`'s objects (for an object it wrote,
/// the version before it), share-locking them; any difference refuses with `version.changed`.
async fn versions_against(store: &Store, c: &tokio_postgres::Client, ctx: &Ctx, t: Uuid, expect: &BTreeMap<Uuid, i64>) -> Result<()> {
    let ids: Vec<Uuid> = expect.keys().copied().collect();
    let rows = c
        .query(
            "SELECT o.id, CASE WHEN b.before_set THEN coalesce(b.before, o.created_txn) ELSE coalesce(o.last_txn, o.created_txn) END \
             FROM object o LEFT JOIN tx_object b ON b.tenant_id=o.tenant_id AND b.tx=$3 AND b.object_id=o.id \
             WHERE o.tenant_id=$1 AND o.id = ANY($2) ORDER BY o.id FOR SHARE OF o",
            &[&ctx.tenant, &ids, &t],
        )
        .await
        .map_err(db)?;
    let found: BTreeMap<Uuid, i64> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    let changed: Vec<(Uuid, i64, i64)> = expect
        .iter()
        .filter_map(|(id, e)| {
            let cur = found.get(id).copied().unwrap_or(-1);
            (cur != *e).then_some((*id, *e, cur))
        })
        .collect();
    let Some(&(id, expected, current)) = changed.first() else { return Ok(()) };
    for (oid, _, _) in &changed {
        if !store.readable_on(c, ctx, *oid).await? {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
        }
    }
    Err(BaseError::conflict("version.changed", "the object was changed since it was read")
        .with("id", id.to_string())
        .with("expected", expected.to_string())
        .with("current", current.to_string())
        .with("objects", Value::Array(changed.iter().map(|(o, e, c)| json!({"id": o, "expected": e, "current": c})).collect())))
}

/// `order.retry` of an end: the end is repeated (it takes no `Idempotency-Key`).
fn end_hint(e: BaseError) -> BaseError {
    if e.error_id == "order.retry" {
        e.hint("repeat the end of the transaction (POST /v1/transactions/{id}/end with the same body); it is still open")
    } else {
        e
    }
}

/// A tenant administrator: may grant rights in the root room.
fn is_admin(ctx: &Ctx) -> bool {
    ctx.delegated.is_none() && ctx.subject.may(Art::Grant, ANY, &[vec![ctx.root]])
}

impl Store {
    /// `POST /v1/transactions`: open an explicit transaction for the caller.
    pub async fn begin_transaction(&self, ctx: &Ctx, req: &BeginRequest) -> Result<Value> {
        let expect = expect_map(&req.expect)?;
        let c = self.client().await?;
        let (max_ttl, _, max_open) = limits(&**c, ctx.tenant).await?;
        let ttl = req.ttl.unwrap_or(DEFAULT_TTL_SECS.min(max_ttl));
        if ttl < 1 || ttl > max_ttl {
            return Err(BaseError::invalid("tx.bad_ttl", "the deadline is out of range").with("min", 1).with("max", max_ttl));
        }
        let owner = ctx.me();
        let id = Uuid::new_v4();
        // count and insert under one lock per account: parallel begins do not both pass the limit
        c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
        let res = async {
            c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm.tx.open:' || $1::uuid::text || ':' || $2::uuid::text, 0))", &[&ctx.tenant, &owner])
                .await
                .map_err(db)?;
            let open: i64 = c
                .query_one(
                    "SELECT count(*) FROM tx WHERE tenant_id=$1 AND owner=$2 AND state IN ('open', 'ending') AND deadline > now()",
                    &[&ctx.tenant, &owner],
                )
                .await
                .map_err(db)?
                .get(0);
            if open >= max_open {
                return Err(BaseError::conflict("tx.too_many", "this account has too many open transactions").with("max", max_open));
            }
            c.execute(
                "INSERT INTO tx (tenant_id, id, owner, module, state, deadline, expect, lease) VALUES ($1, $2, $3, $4, 'open', now() + make_interval(secs => $5), $6, $7)",
                &[&ctx.tenant, &id, &owner, &ctx.order.module, &(ttl as f64), &expect_json(&expect), &lease_id(id)],
            )
            .await
            .map_err(db)?;
            Ok(())
        }
        .await;
        match res {
            Ok(()) => c.batch_execute("COMMIT").await.map_err(db)?,
            Err(e) => {
                let _ = c.batch_execute("ROLLBACK").await;
                return Err(e);
            }
        }
        drop(c);
        self.transaction_info(ctx, id).await
    }

    /// `GET /v1/transactions/{id}`: one transaction of the caller (any of the tenant for an
    /// administrator).
    pub async fn transaction_info(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let c = self.client().await?;
        let r = c
            .query_opt(&format!("{} WHERE tenant_id=$1 AND id=$2", info_sql()), &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .ok_or_else(not_found)?;
        let (owner, module): (Uuid, Option<String>) = (r.get(2), r.get(3));
        if !owns(ctx, owner, module.as_deref()) && !is_admin(ctx) {
            return Err(not_found());
        }
        Ok(info_of(&r))
    }

    /// `GET /v1/transactions`: the caller's transactions (for module code: those of its carrier
    /// and module), or with `all` (administrators) every one of the tenant; newest first,
    /// `state` narrows them.
    pub async fn transactions(&self, ctx: &Ctx, all: bool, state: Option<&str>) -> Result<Vec<Value>> {
        if all && !is_admin(ctx) {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
        }
        let c = self.client().await?;
        let rows = c
            .query(
                &format!(
                    "{} WHERE tenant_id=$1 AND ($2 OR (owner=$3 AND module IS NOT DISTINCT FROM $4)) AND ($5::text IS NULL OR state=$5) ORDER BY created_at DESC LIMIT 1000",
                    info_sql()
                ),
                &[&ctx.tenant, &all, &ctx.me(), &ctx.order.module, &state],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(info_of).collect())
    }

    /// The transaction as its owner may go on with it (open, before its deadline).
    async fn owned_open(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let v = self.transaction_info(ctx, id).await?;
        let owner = v["owner"].as_str().and_then(|o| Uuid::parse_str(o).ok()).unwrap_or_default();
        if !owns(ctx, owner, v["module"].as_str()) {
            return Err(not_found());
        }
        if v["state"] != "open" {
            return Err(not_open(v["state"].as_str().unwrap_or("")));
        }
        let c = self.client().await?;
        let live: bool =
            c.query_one("SELECT deadline > now() FROM tx WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &id]).await.map_err(db)?.get(0);
        if !live {
            discard(self, ctx.tenant, id, "aborted", Some("expired"), None).await?;
            return Err(expired());
        }
        Ok(v)
    }

    /// How long transaction `t` has until its deadline, now (zero when it passed; no limit for a
    /// transaction not found): what the kernel's own work at its end may take.
    pub async fn tx_time_left(&self, c: &tokio_postgres::Client, tenant: Uuid, t: Uuid) -> Result<std::time::Duration> {
        let left: Option<f64> = c
            .query_opt(
                "SELECT greatest(extract(epoch FROM deadline - clock_timestamp()), 0)::float8 FROM tx WHERE tenant_id=$1 AND id=$2",
                &[&tenant, &t],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        Ok(left.map(|l| std::time::Duration::from_secs_f64(l.min(1e9))).unwrap_or(std::time::Duration::MAX))
    }

    /// `POST /v1/transactions/{id}/resume`: whether the caller can go on with it.
    pub async fn resume_transaction(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        self.owned_open(ctx, id).await
    }

    /// `POST /v1/transactions/{id}/rollback`: the owner throws it away.
    /// A slot for a side request of module code (see [`crate::context::side_request`]): waits at
    /// most [`crate::SIDE_SLOT_WAIT_SECS`], then `server.busy`. The slot is held while the side
    /// request runs.
    pub async fn side_slot(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        match tokio::time::timeout(std::time::Duration::from_secs(crate::SIDE_SLOT_WAIT_SECS), self.side_slots.clone().acquire_owned())
            .await
        {
            Ok(Ok(p)) => Ok(p),
            _ => Err(BaseError::conflict("server.busy", "too many requests of module code beside their orders run at the moment")
                .hint("repeat the request")),
        }
    }

    /// The objects transaction `t` holds pending work of.
    pub async fn pending_objects(&self, tenant: Uuid, t: Uuid) -> Result<Vec<Uuid>> {
        let c = self.client().await?;
        objects_of(&**c, &TxCall { id: t, tenant, end: false }).await
    }

    pub async fn rollback_transaction(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        self.owned_open(ctx, id).await?;
        if !discard(self, ctx.tenant, id, "rolledBack", None, None).await? {
            let v = self.transaction_info(ctx, id).await?;
            return Err(not_open(v["state"].as_str().unwrap_or("")));
        }
        self.transaction_info(ctx, id).await
    }

    /// `DELETE /v1/transactions/{id}`: an administrator aborts a transaction (as breaking a lock).
    pub async fn break_transaction(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        if !is_admin(ctx) {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
        }
        self.transaction_info(ctx, id).await?;
        if !discard(self, ctx.tenant, id, "aborted", Some("broken"), Some(json!({"by": ctx.me()}))).await? {
            let v = self.transaction_info(ctx, id).await?;
            return Err(not_open(v["state"].as_str().unwrap_or("")));
        }
        self.transaction_info(ctx, id).await
    }

    /// A lock of transaction `t` was broken (`grant`): the transaction is aborted with it.
    pub(crate) async fn lock_broken(&self, ctx: &Ctx, t: Uuid) -> Result<()> {
        discard(self, ctx.tenant, t, "aborted", Some("broken"), Some(json!({"by": ctx.me()}))).await?;
        Ok(())
    }

    /// `POST /v1/transactions/{id}/locks`: lock objects for the transaction (what it reads for its
    /// decision, or will write later); the lock ends with it.
    pub async fn lock_for_transaction(&self, ctx: &Ctx, id: Uuid, req: &crate::leases::LockRequest) -> Result<crate::leases::LockGrant> {
        self.owned_open(ctx, id).await?;
        // a lock by filter is a work lock: its expiry counts an attempt of the work, which a
        // transaction's deadline must not do
        if req.filter.is_some() {
            return Err(BaseError::invalid("tx.unsupported", "a lock by filter cannot be taken for a transaction")
                .with("detail", "lock by filter")
                .hint("take the work lock with POST /v1/locks and present it with the orders of the transaction; lock objects by id for the transaction"));
        }
        let mut tc = ctx.clone();
        tc.order.transaction = Some(id);
        let mut g = self.lock_objects(&tc, req).await?;
        let Some(lk) = g.lock.clone() else { return Ok(g) };
        let c = self.client().await?;
        c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
        let res = async {
            c.execute(
                "INSERT INTO lease (tenant_id, id, object_id, mode, holder, expires_at, part) \
                 SELECT l.tenant_id, x.lease, l.object_id, l.mode, x.owner, x.deadline, l.part FROM lease l JOIN tx x ON x.tenant_id=l.tenant_id AND x.id=$3 \
                 WHERE l.tenant_id=$1 AND l.id=$2 \
                 ON CONFLICT (tenant_id, id, object_id) DO UPDATE SET mode = CASE WHEN 'write' IN (lease.mode, EXCLUDED.mode) THEN 'write' WHEN 'read' IN (lease.mode, EXCLUDED.mode) THEN 'read' ELSE 'delete' END",
                &[&ctx.tenant, &lk, &id],
            )
            .await
            .map_err(db)?;
            // what the transaction holds now on these objects (a read lock it had becomes a
            // write lock when asked for; a write lock stays one)
            // a work lock (taken by filter for a processing type) stays what it is
            let work: bool = c
                .query_one(
                    &format!("SELECT EXISTS (SELECT 1 FROM lease WHERE tenant_id=$1 AND id=$2 AND {})", crate::failures::work::ANY),
                    &[&ctx.tenant, &lk],
                )
                .await
                .map_err(db)?
                .get(0);
            if work {
                return Err(BaseError::invalid("tx.unsupported", "a work lock cannot be moved into a transaction").with("detail", "work lock"));
            }
            let modes: Vec<String> = c
                .query("SELECT DISTINCT b.mode FROM lease b JOIN lease l ON l.tenant_id=b.tenant_id AND l.object_id=b.object_id AND l.id=$2 WHERE b.tenant_id=$1 AND b.id=$3", &[&ctx.tenant, &lk, &lease_id(id)])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            c.execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &lk]).await.map_err(db)?;
            let until: String =
                c.query_one(&format!("SELECT {} FROM tx WHERE tenant_id=$1 AND id=$2", utc("deadline")), &[&ctx.tenant, &id]).await.map_err(db)?.get(0);
            Ok::<_, BaseError>((until, modes))
        }
        .await;
        match res {
            Ok((until, modes)) => {
                c.batch_execute("COMMIT").await.map_err(db)?;
                g.mode = if !modes.is_empty() && modes.iter().all(|m| m == "write") { "write".into() } else { "read".into() };
                g.lock = Some(lease_id(id));
                g.expires = Some(until);
                Ok(g)
            }
            Err(e) => {
                let _ = c.batch_execute("ROLLBACK").await;
                // the lock just taken does not outlive the refusal
                let _ = c.execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &lk]).await;
                Err(e)
            }
        }
    }

    /// `GET /v1/transactions/{id}/objects`: the objects the transaction wrote, as it sees them
    /// (pending state; `null` for one it deleted), a page of [`OBJECTS_PAGE`] after `after`.
    /// Nothing is written: the request applies the transaction and rolls back.
    pub async fn transaction_objects(&self, ctx: &Ctx, id: Uuid, after: Option<Uuid>, lang: &str) -> Result<Value> {
        let mut c = ctx.clone();
        c.order.transaction = Some(id);
        c.order.tx_end = false;
        c.order.tx_entered = Default::default();
        let sess = self.begin(&c, &crate::session::Audit { function: Some("transactionObjects".into()), ..Default::default() }).await?;
        let res = async {
            let rows = sess
                .client()
                .query(
                    "SELECT object_id, flags & $3 <> 0 FROM tx_object WHERE tenant_id=$1 AND tx=$2 AND object_id > coalesce($4, '00000000-0000-0000-0000-000000000000'::uuid) ORDER BY object_id LIMIT $5",
                    &[&c.tenant, &id, &CREATED, &after, &(OBJECTS_PAGE + 1)],
                )
                .await
                .map_err(db)?;
            let mut items = vec![];
            for r in rows.iter().take(OBJECTS_PAGE as usize) {
                let (oid, created): (Uuid, bool) = (r.get(0), r.get(1));
                // `null`: deleted in the transaction; `readable: false`: the caller may not read
                // it (any other failure answers as such)
                match self.view_in(sess.client(), &c, oid, lang).await {
                    Ok(v) => items.push(json!({"id": oid, "created": created, "readable": true, "object": v})),
                    Err(e) if e.error_id == "object.not_found" || e.error_id == "rights.denied" => {
                        // the view answers alike for both: the pending state tells them apart
                        let live = sess
                            .client()
                            .query_opt(
                                "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                                &[&c.tenant, &oid],
                            )
                            .await
                            .map_err(db)?
                            .is_some();
                        if live {
                            items.push(json!({"id": oid, "created": created, "readable": false}));
                        } else {
                            items.push(json!({"id": oid, "created": created, "readable": true, "object": null}));
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            let next = (rows.len() as i64 > OBJECTS_PAGE).then(|| rows[OBJECTS_PAGE as usize - 1].get::<_, Uuid>(0));
            Ok::<_, BaseError>(json!({"items": items, "next": next}))
        }
        .await;
        sess.abort().await;
        res
    }

    /// `POST /v1/transactions/{id}/end`: make the transaction valid (see the module docs). Once
    /// begun, the end leads to `committed` or `aborted`, or back to `open` when it ran into a lock
    /// (`order.retry`) before anything of it could stay.
    pub async fn end_transaction(&self, ctx: &Ctx, id: Uuid, req: &EndRequest) -> Result<OrderResult> {
        let mut c = ctx.clone();
        c.order.expect = expect_map(&req.expect)?;
        self.owned_open(&c, id).await?;
        // a dry run: the end runs against the pending state and is rolled back; a failure only
        // answers, the transaction stays open
        if req.dry_run {
            c.order.transaction = Some(id);
            c.order.tx_end = true;
            c.order.tx_dry = true;
            return self.end_in_locked(&mut c, id, &mut false).await.map_err(end_hint);
        }
        {
            let k = self.client().await?;
            let n = k
                .execute("UPDATE tx SET state='ending' WHERE tenant_id=$1 AND id=$2 AND state='open'", &[&ctx.tenant, &id])
                .await
                .map_err(db)?;
            if n == 0 {
                return Err(not_open("ending"));
            }
        }
        c.order.transaction = Some(id);
        c.order.tx_end = true;
        let mut reopen = false;
        let side = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let res = crate::context::watch_side_requests(side.clone(), self.end_in_locked(&mut c, id, &mut reopen)).await;
        // a lock the end ran into (a deadlock, the lock wait, an object committed meanwhile) rolled
        // all of it back: the transaction stays open for the end to be repeated, unless a side
        // request of module code committed something during the end
        let reopen =
            reopen || (res.as_ref().is_err_and(|e| e.error_id == "order.retry") && !side.load(std::sync::atomic::Ordering::SeqCst));
        if res.is_err() && reopen {
            let back = async {
                let k = self.client().await?;
                k.execute("UPDATE tx SET state='open' WHERE tenant_id=$1 AND id=$2 AND state='ending'", &[&ctx.tenant, &id])
                    .await
                    .map_err(db)
            }
            .await;
            match back {
                Ok(1) => return res.map_err(end_hint),
                // ended meanwhile (committed, or aborted by the deadline): its state answers
                Ok(_) => return res,
                Err(x) => {
                    tracing::warn!(error = %x, tx = %id, "reopening a transaction after its end ran into a lock failed; aborting it");
                }
            }
        }
        if let Err(e) = &res {
            let (cause, error) = if e.error_id == "tx.expired" {
                ("expired", None)
            } else {
                ("rejected", Some(json!({"error_id": e.error_id, "description": e.description, "params": e.params})))
            };
            if let Err(x) = discard(self, ctx.tenant, id, "aborted", Some(cause), error).await {
                tracing::warn!(error = %x, tx = %id, "aborting a transaction failed; the deadline sweep will retry");
            }
        }
        res
    }

    /// The end in its database transaction. Before its checks and hooks it locks what the
    /// transaction wrote for update and what it links to (or expects a version of) shared, in id
    /// order, until it commits: two ends, or an end and an order, on the same objects run one
    /// after the other, and the later one checks the state the earlier one left. Not getting
    /// these locks within the lock wait (or a fault of the database meanwhile) sets `reopen`:
    /// nothing of the end happened.
    async fn end_in_locked(&self, c: &mut Ctx, id: Uuid, reopen: &mut bool) -> Result<OrderResult> {
        let audit = crate::session::Audit { function: Some("endTransaction".into()), ..Default::default() };
        let mut sess = self.begin(c, &audit).await?;
        if let Err(e) = sess.lock_tx_end(self).await {
            *reopen = is_transient(&e) || db_fault(&e);
            sess.abort().await;
            return Err(e);
        }
        if let Err(e) = check_expected(self, sess.client(), c, id).await {
            sess.abort().await;
            return Err(e);
        }
        let call = TxCall { id, tenant: c.tenant, end: true };
        let objects = match objects_of(sess.client(), &call).await {
            Ok(o) => o,
            Err(e) => {
                sess.abort().await;
                return Err(e);
            }
        };
        // expected versions were checked against the valid state; locks of the end do not again
        c.order.expect.clear();
        match self.order_runner() {
            Some(r) => r.end_transaction(self, sess, c, objects).await,
            None => end_plain(self, sess, c).await,
        }
    }

    /// After a request of transaction `t` failed with `e`: a temporary conflict leaves it open,
    /// a request after the deadline aborts it as expired, any other error as rejected.
    pub async fn after_tx_error(&self, ctx: &Ctx, t: Uuid, e: &BaseError) {
        // an error before the request entered the transaction as its owner never touches it
        if !ctx.order.tx_entered.load(std::sync::atomic::Ordering::SeqCst) || is_transient(e) || about_tx(e) || db_fault(e) {
            return;
        }
        let (cause, error) = if e.error_id == "tx.expired" {
            ("expired", None)
        } else {
            ("rejected", Some(json!({"error_id": e.error_id, "description": e.description, "params": e.params})))
        };
        if let Err(x) = discard(self, ctx.tenant, t, "aborted", Some(cause), error).await {
            tracing::warn!(error = %x, tx = %t, "aborting a transaction failed; the deadline sweep will retry");
        }
    }

    /// Abort the open (or ending) transactions past their deadline and forget the ended ones
    /// after [`KEEP_DAYS`] (run every minute). Returns the number aborted.
    pub async fn sweep_transactions(&self) -> Result<u64> {
        let c = self.client().await?;
        let due = c
            .query("SELECT tenant_id, id FROM tx WHERE state IN ('open', 'ending') AND deadline <= now() LIMIT 1000", &[])
            .await
            .map_err(db)?;
        drop(c);
        let mut n = 0;
        for r in due {
            let (tenant, id): (Uuid, Uuid) = (r.get(0), r.get(1));
            match discard_in(self, tenant, id, "aborted", Some("expired"), None, true).await {
                Ok(true) => n += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!(error = %e, tx = %id, "aborting an expired transaction failed; the next round retries"),
            }
        }
        let c = self.client().await?;
        c.execute(
            "DELETE FROM tx_call k USING tx x WHERE x.tenant_id=k.tenant_id AND x.id=k.tx AND x.state NOT IN ('open', 'ending') AND x.ended_at < now() - make_interval(days => $1)",
            &[&(KEEP_DAYS as i32)],
        )
        .await
        .map_err(db)?;
        c.execute(
            "DELETE FROM tx WHERE state NOT IN ('open', 'ending') AND ended_at < now() - make_interval(days => $1)",
            &[&(KEEP_DAYS as i32)],
        )
        .await
        .map_err(db)?;
        Ok(n)
    }
}

//! `i3cm-server upgrade-012`: the check-and-report run over the migration a server of this version
//! makes at its start.
//!
//! The start stays the way in: `Store::connect` brings the schema up to date, turns rooms into
//! placements, counts blobs per tenant, moves assignments, tokens, invitations and generators
//! (with their templates, runs and notices) into objects, and the module sync brings every tenant
//! to the installed modules. This module adds what the start does not do and says what it did:
//!
//! * [`check`] reads, never writes (one read-only transaction on a connection of its own, no
//!   schema change): what the start would do or has done, per tenant its state, what is left;
//! * [`Store::upgrade_apply`] completes what the start leaves out, each step idempotent and per
//!   tenant in a transaction of its own: the `seq` of transactions written before it was
//!   counted, the history index `object_change` for old versions, and the module sync of tenants
//!   not yet synced for the running catalog (its `frozenSkipped`, `requiresUnmet` and `partsWidened` kept), and
//!   the move of the generators the start makes, for tenants it left (the same code);
//! * [`Store::upgrade_finish`] removes what one release kept: the renamed tables (by exact
//!   name, and the generator tables renamed with a time stamp by a strict pattern), the former
//!   table `assignment`, and the blob files of the shared layout once every blob a tenant names
//!   has its own checked file; it cannot be undone (only a backup brings them back);
//! * [`Store::upgrade_accept`] records the operator's consent to profiles whose assignments give
//!   another set of rights than before (`--accept-dropped`).

use crate::Store;
use crate::context::db;
use crate::schema::{ref_table, type_table};
use i3cm_core::catalog::Side;
use i3cm_core::{BaseError, ErrorKind, Model, Result};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Data migrations the start makes once per database, by their name in `kern_migration`.
pub const START_MIGRATIONS: &[&str] = &["rooms-0.12", "blob-count-0.12", "assignment-objects"];

/// Former tables whose rows the start moves into objects, each with the type it moves them into:
/// a table counts as waiting only when the loaded catalog has the type (a kernel that does not
/// move the table yet keeps using it).
const MOVED_AT_START: &[(&str, &str)] = &[("token", "base:Token"), ("invitation", "base:Invitation")];

/// The tables the start renamed after moving their rows into objects, kept for one release to
/// look rows up: by exact name (and the generator tables renamed with a time stamp, by the strict
/// pattern of [`stamped_generator_table`]); nothing else is ever dropped.
const KEPT_TABLES: &[&str] =
    &["token_moved", "invitation_moved", "generator_moved", "generator_template_moved", "generator_run_moved", "generator_notice_moved"];

/// The tables of rows a move could not take, by exact name.
const UNMOVED_TABLES: &[&str] = &["credentials_unmoved", "generators_unmoved"];

/// The type the start moves the former generator tables into: they count as waiting only when
/// the loaded catalog has it.
const GENERATOR_TYPE: &str = "base:Generator";

/// A former generator table the start renamed with a time stamp because `<t>_moved` was taken:
/// exactly `^generator(_template|_run|_notice)?_moved_[0-9]{14}$`.
fn stamped_generator_table(name: &str) -> bool {
    crate::generators::OLD_TABLES.iter().any(|t| {
        name.strip_prefix(t)
            .and_then(|r| r.strip_prefix("_moved_"))
            .is_some_and(|stamp| stamp.len() == 14 && stamp.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Error id of `--apply`, `--finish` and `--accept-dropped` while a serving instance of the
/// database is live.
pub const SERVER_RUNNING: &str = "upgrade.server_running";
/// Error id of a writing run when the database records no heartbeats (a database of 0.11.0, no
/// table `server_instance`) and `--servers-stopped` was not given.
pub const SERVERS_UNKNOWN: &str = "upgrade.servers_unknown";
/// Error id of a writing run while another one holds the upgrade lock, and of a server start
/// while a writing run holds it.
pub const RUNNING: &str = "upgrade.running";
/// Error id of `--finish` while a tenant is not done or the instance not ready.
pub const NOT_FINISHED: &str = "upgrade.not_finished";
/// Error id of `--finish` while a module is held or active but not loaded in a tenant
/// (`--accept-dropped` does not clear it).
pub const MODULE_UNRESOLVED: &str = "upgrade.module_unresolved";
/// Error id of `--finish` without a data directory.
pub const NO_DATA_DIR: &str = "upgrade.no_data_dir";
/// Error id of `--apply` while a module active in a tenant is not loaded.
pub const MODULES_NOT_READY: &str = "upgrade.modules_not_ready";

/// The advisory lock a writing run holds for its whole run (on a connection of its own); a
/// server does not start while it is held.
pub const LOCK_KEY: i64 = 0x6933_636d_7570_6731;

/// What a run does besides reading.
#[derive(Debug, Default, Clone)]
pub struct Scope {
    /// Only this tenant (by name).
    pub tenant: Option<String>,
}

async fn tables<C: GenericClient>(c: &C) -> Result<BTreeSet<String>> {
    Ok(c
        .query("SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname=current_schema() AND c.relkind IN ('r','p')", &[])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
}

async fn has_column<C: GenericClient>(c: &C, table: &str, column: &str) -> Result<bool> {
    Ok(c
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name=$1 AND column_name=$2)",
            &[&table, &column],
        )
        .await
        .map_err(db)?
        .get(0))
}

async fn count<C: GenericClient>(c: &C, sql: &str, params: &[&(dyn tokio_postgres::types::ToSql + Sync)]) -> Result<i64> {
    Ok(c.query_one(sql, params).await.map_err(db)?.get(0))
}

/// Names of the tables the loaded catalog maps types and references to: never kept or dropped
/// tables, whatever their name.
fn catalog_tables(model: &Model) -> BTreeSet<String> {
    model.catalog.types.iter().map(type_table).chain(model.catalog.references.iter().map(ref_table)).collect()
}

/// A name the upgrade may drop: one of the exact names given, never a type or reference table.
fn legacy(name: &str, mapped: &BTreeSet<String>) -> bool {
    !name.starts_with("t_") && !name.starts_with("r_") && !mapped.contains(name)
}

/// The renamed tables one release keeps that exist: the exact names, then the generator tables
/// renamed with a time stamp ([`stamped_generator_table`]).
fn moved_tables(have: &BTreeSet<String>, mapped: &BTreeSet<String>) -> Vec<String> {
    let exact = KEPT_TABLES.iter().filter(|t| have.contains(**t) && legacy(t, mapped)).map(|t| t.to_string());
    let stamped = have.iter().filter(|t| stamped_generator_table(t) && legacy(t, mapped)).cloned();
    exact.chain(stamped).collect()
}

/// The tables of rows a move could not take that exist (exact names only).
fn unmoved_tables(have: &BTreeSet<String>, mapped: &BTreeSet<String>) -> Vec<String> {
    UNMOVED_TABLES.iter().filter(|t| have.contains(**t) && legacy(t, mapped)).map(|t| t.to_string()).collect()
}

/// The pairs (object, transaction, kind) the history index `object_change` names for the
/// versioned rows of a tenant (`$1`): the creation, every row opened or closed of the object's
/// state, types, attributes, content and texts, links where the object holds a datum end (kind
/// 0), and its placements (kind 1). Only tables that exist take part.
fn change_sources(model: &Model, have: &BTreeSet<String>) -> String {
    let mut parts: Vec<String> = vec![];
    let mut add = |table: &str, sql: String| {
        if have.contains(table) {
            parts.push(sql);
        }
    };
    add("object", "SELECT id AS o, created_txn AS t, 0::smallint AS k FROM object WHERE tenant_id=$1".into());
    add("object_state", "SELECT object_id, valid_from, 0::smallint FROM object_state WHERE tenant_id=$1".into());
    for (tb, k) in [("object_type", 0), ("content", 0), ("text_part", 0), ("object_room", 1)] {
        add(tb, format!("SELECT object_id, valid_from, {k}::smallint FROM {tb} WHERE tenant_id=$1"));
        add(tb, format!("SELECT object_id, valid_to, {k}::smallint FROM {tb} WHERE tenant_id=$1 AND valid_to IS NOT NULL"));
    }
    for t in &model.catalog.types {
        let tb = type_table(t);
        add(&tb, format!("SELECT object_id, valid_from, 0::smallint FROM {tb} WHERE tenant_id=$1"));
        add(&tb, format!("SELECT object_id, valid_to, 0::smallint FROM {tb} WHERE tenant_id=$1 AND valid_to IS NOT NULL"));
    }
    for r in &model.catalog.references {
        let tb = ref_table(r);
        let mut ends = vec!["a_id"];
        if r.is_datum(Side::Target) {
            ends.push("b_id");
        }
        for e in ends {
            add(&tb, format!("SELECT {e}, valid_from, 0::smallint FROM {tb} WHERE tenant_id=$1"));
            add(&tb, format!("SELECT {e}, valid_to, 0::smallint FROM {tb} WHERE tenant_id=$1 AND valid_to IS NOT NULL"));
        }
    }
    if parts.is_empty() {
        return "SELECT NULL::uuid AS o, NULL::bigint AS t, 0::smallint AS k WHERE false".into();
    }
    parts.join(" UNION ")
}

/// The transactions of a tenant (`$1`) written before 0.12 first started on the database (its
/// first migration, `rooms-0.12`; all while it has not run): the kernel since then names in the
/// history index what it needs itself, so only these are completed.
fn before_012(have: &BTreeSet<String>) -> &'static str {
    if have.contains("kern_migration") {
        "x.t IN (SELECT id FROM txn WHERE tenant_id=$1 AND at < coalesce((SELECT done_at FROM kern_migration WHERE name='rooms-0.12'), 'infinity'::timestamptz))"
    } else {
        "true"
    }
}

/// Pairs of [`change_sources`] missing in `object_change` (without its column `kind`, a database
/// of an earlier version, by object and transaction alone).
async fn changes_missing<C: GenericClient>(c: &C, model: &Model, have: &BTreeSet<String>, kind: bool, tenant: Uuid) -> Result<i64> {
    if !have.contains("object_change") {
        return count(
            c,
            &format!("SELECT count(*) FROM ({}) x WHERE x.t IS NOT NULL AND {}", change_sources(model, have), before_012(have)),
            &[&tenant],
        )
        .await;
    }
    let k = if kind { " AND c.kind=x.k" } else { "" };
    count(
        c,
        &format!(
            "SELECT count(*) FROM ({}) x WHERE x.t IS NOT NULL AND {} AND NOT EXISTS (SELECT 1 FROM object_change c WHERE c.tenant_id=$1 AND c.object_id=x.o AND c.txn=x.t{k})",
            change_sources(model, have),
            before_012(have)
        ),
        &[&tenant],
    )
    .await
}

/// How many serving instances of the database are live: their heartbeat younger than the
/// liveness each instance recorded for itself (`I3CM_INSTANCE_ALIVE` of that server; the default
/// for rows of servers that did not record it). `None` when the database records no heartbeats
/// (no table `server_instance`, a database of 0.11.0): servers cannot be seen then.
pub async fn serving<C: GenericClient>(c: &C, have: &BTreeSet<String>) -> Result<Option<i64>> {
    if !have.contains("server_instance") {
        return Ok(None);
    }
    let default = crate::sync_gate::ALIVE_SECS as f64;
    let alive = if has_column(c, "server_instance", "alive_secs").await? { "coalesce(alive_secs::float8, $1)" } else { "$1" };
    Ok(Some(
        count(
            c,
            &format!("SELECT count(*) FROM server_instance WHERE last_seen > clock_timestamp() - make_interval(secs => {alive})"),
            &[&default],
        )
        .await?,
    ))
}

/// Whether a writing run of `upgrade-012` holds the upgrade lock now.
pub async fn running<C: GenericClient>(c: &C) -> Result<bool> {
    let free: bool = c.query_one("SELECT pg_try_advisory_lock_shared($1)", &[&LOCK_KEY]).await.map_err(db)?.get(0);
    if free {
        c.execute("SELECT pg_advisory_unlock_shared($1)", &[&LOCK_KEY]).await.map_err(db)?;
    }
    Ok(!free)
}

fn upgrade_running() -> BaseError {
    BaseError::new(ErrorKind::Conflict, RUNNING, "upgrade-012 is running on this database")
        .hint("wait for upgrade-012 to end, then start the server")
}

/// Refuse a server start while a writing run of `upgrade-012` holds its lock (a connection of
/// its own; called before the server opens the store).
pub async fn refuse_while_running(url: &str) -> Result<()> {
    let (client, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.map_err(db)?;
    let task = tokio::spawn(conn);
    let res = running(&client).await;
    drop(client);
    let _ = task.await;
    if res? {
        return Err(upgrade_running());
    }
    Ok(())
}

/// The upgrade lock of a writing run, held on a connection of its own until dropped.
pub struct UpgradeLock {
    _client: tokio_postgres::Client,
    _task: tokio::task::JoinHandle<std::result::Result<(), tokio_postgres::Error>>,
}

/// Take the upgrade lock for a writing run; refused while another run holds it. A server that
/// starts afterwards refuses to serve (it checks the lock before it opens the store and again
/// after it recorded its heartbeat); the run looks for live servers after taking it.
pub async fn lock(url: &str) -> Result<UpgradeLock> {
    let (client, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.map_err(db)?;
    let task = tokio::spawn(conn);
    let got: bool = client.query_one("SELECT pg_try_advisory_lock($1)", &[&LOCK_KEY]).await.map_err(db)?.get(0);
    if !got {
        return Err(BaseError::new(ErrorKind::Conflict, RUNNING, "another upgrade-012 run holds the upgrade lock")
            .hint("wait for the other run to end"));
    }
    Ok(UpgradeLock { _client: client, _task: task })
}

pub(crate) fn upgrade_running_error() -> BaseError {
    upgrade_running()
}

/// A profile of a tenant as its rows say: a condition, a minus right, a block.
#[derive(Default, Clone, Copy)]
struct ProfileRows {
    condition: bool,
    minus: bool,
    block: bool,
}

/// Profiles assigned in a tenant whose rights, or some of them, do not act as before: the
/// profile or one it includes carries a condition or a minus right (it gives nothing until its
/// module's new package is synced, and then gives its rights without the condition), or belongs
/// to a module that is not loaded (it gives nothing). One entry per such profile: `profile`,
/// `reason` (`condition`, `minus`, `block_removed`, `module_not_loaded`), `assignments` (live assignments reaching
/// it), `blocks` (it carried a block or a minus right: dropping it gives other profiles more),
/// `afterSync` (`acts_without_condition` when the loaded package defines it without the
/// condition, `replaced` when a sync did so already, `gives_nothing` otherwise),
/// `needsAcceptance` (it blocked, or its assignments act without the condition), `accepted`.
async fn dropped_profiles<C: GenericClient>(
    c: &C,
    model: &Model,
    have: &BTreeSet<String>,
    migrated: bool,
    tenant: Uuid,
) -> Result<Vec<Value>> {
    let assigned: Vec<(String, i64)> = if migrated && have.contains("room_grant") {
        c.query("SELECT profile, count(*) FROM room_grant WHERE tenant_id=$1 GROUP BY profile ORDER BY profile", &[&tenant])
            .await
            .map_err(db)?
    } else if have.contains("assignment") {
        c.query(
            "SELECT profile, count(*) FROM assignment WHERE tenant_id=$1 AND valid_to IS NULL GROUP BY profile ORDER BY profile",
            &[&tenant],
        )
        .await
        .map_err(db)?
    } else {
        vec![]
    }
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect();
    if assigned.is_empty() || !have.contains("profile_right") {
        return Ok(vec![]);
    }
    let cond = has_column(c, "profile_right", "cond").await?;
    let sql = format!("SELECT profile, sign, {} FROM profile_right WHERE tenant_id=$1", if cond { "cond IS NOT NULL" } else { "false" });
    let mut rows: BTreeMap<String, ProfileRows> = BTreeMap::new();
    for r in c.query(&sql, &[&tenant]).await.map_err(db)? {
        let e = rows.entry(r.get(0)).or_default();
        match r.get::<_, String>(1).as_str() {
            "-" => e.minus = true,
            "block" => e.block = true,
            _ => {}
        }
        if r.get::<_, bool>(2) {
            e.condition = true;
        }
    }
    let includes: Vec<(String, String)> = if have.contains("profile_include") {
        c.query("SELECT profile, includes FROM profile_include WHERE tenant_id=$1", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect()
    } else {
        vec![]
    };
    let accepted: BTreeSet<String> = if have.contains("upgrade_accept") {
        c.query("SELECT profile FROM upgrade_accept WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| r.get(0)).collect()
    } else {
        BTreeSet::new()
    };
    let replaced: BTreeMap<String, (String, bool)> = if have.contains("profile_replaced") {
        c.query("SELECT profile, reason, blocks FROM profile_replaced WHERE tenant_id=$1", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), (r.get(1), r.get(2))))
            .collect()
    } else {
        BTreeMap::new()
    };
    // as the rights are computed: a module installed but left out gives nothing (a module not
    // installed at all keeps its rows)
    let loaded: BTreeSet<&str> = model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
    let not_loaded: BTreeSet<&str> = model.not_loaded.iter().map(|n| n.name.as_str()).filter(|n| !loaded.contains(n)).collect();
    let defined: BTreeSet<&str> = model.catalog.modules.iter().flat_map(|m| m.profiles.iter().map(|p| p.name.as_str())).collect();
    let off = |p: &str| not_loaded.contains(Model::module_of(p));
    // every profile reached from an assignment, with the assignments reaching it
    let mut reach: BTreeMap<String, i64> = BTreeMap::new();
    for (p, n) in &assigned {
        let mut set: BTreeSet<String> = [p.clone()].into();
        loop {
            let more: Vec<String> =
                includes.iter().filter(|(a, b)| set.contains(a) && !off(a) && !set.contains(b)).map(|(_, b)| b.clone()).collect();
            if more.is_empty() {
                break;
            }
            set.extend(more);
        }
        for x in set {
            *reach.entry(x).or_default() += n;
        }
    }
    let mut out = vec![];
    for (p, n) in reach {
        let r = rows.get(&p).copied().unwrap_or_default();
        let (reason, blocks, after) = if off(&p) {
            ("module_not_loaded", r.block || r.minus, "gives_nothing")
        } else if r.condition || r.minus {
            let after = if defined.contains(p.as_str()) { "acts_without_condition" } else { "gives_nothing" };
            (if r.condition { "condition" } else { "minus" }, r.block || r.minus, after)
        } else if let Some((why, b)) = replaced.get(&p) {
            // a sync replaced its rows already: its assignments act without the condition
            (why.as_str(), *b, "replaced")
        } else {
            continue;
        };
        let needs = blocks || after != "gives_nothing";
        out.push(json!({"profile": p, "reason": reason, "assignments": n, "blocks": blocks, "afterSync": after, "needsAcceptance": needs, "accepted": accepted.contains(&p)}));
    }
    Ok(out)
}

/// The modules a tenant would bring to a new version at its next sync (recorded version below
/// the loaded one), whose parts its whole's rights then reach (`partsWidened`).
async fn pending_upgrades<C: GenericClient>(c: &C, model: &Model, have: &BTreeSet<String>, tenant: Uuid) -> Result<Vec<String>> {
    if !have.contains("module_version") {
        return Ok(vec![]);
    }
    let recorded: BTreeMap<String, Option<String>> = c
        .query("SELECT name, version FROM module_version WHERE tenant_id=$1", &[&tenant])
        .await
        .map_err(db)?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    Ok(model
        .catalog
        .modules
        .iter()
        .filter(|m| match recorded.get(&m.name) {
            Some(v) if *v != m.version => {
                !matches!(crate::tenant::version_order(v.as_deref(), m.version.as_deref()), Some(std::cmp::Ordering::Greater))
            }
            _ => false,
        })
        .map(|m| m.name.clone())
        .collect())
}

/// The files of the shared blob layout before blobs were kept per tenant
/// (`blobs/<aa>/<bb>/<sha256>`): path, hash, size.
fn shared_blob_files(root: &Path) -> Vec<(PathBuf, String, u64)> {
    let mut out = vec![];
    let hex2 = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let Ok(top) = std::fs::read_dir(root.join("blobs")) else { return out };
    for a in top.flatten() {
        let an = a.file_name().to_string_lossy().to_string();
        if !hex2(&an) || !a.path().is_dir() {
            continue;
        }
        let Ok(mid) = std::fs::read_dir(a.path()) else { continue };
        for b in mid.flatten() {
            let bn = b.file_name().to_string_lossy().to_string();
            if !hex2(&bn) || !b.path().is_dir() {
                continue;
            }
            let Ok(files) = std::fs::read_dir(b.path()) else { continue };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                let Ok(md) = f.metadata() else { continue };
                if md.is_file() && name.len() == 64 && name.bytes().all(|x| x.is_ascii_hexdigit()) {
                    out.push((f.path(), name, md.len()));
                }
            }
        }
    }
    out
}

/// The blobs a tenant's rows name, by hash and size: the counted blobs, or on a database of an
/// earlier version the content rows.
async fn named_blobs<C: GenericClient>(c: &C, have: &BTreeSet<String>) -> Result<Vec<(Uuid, String, i64)>> {
    let sql = if have.contains("tenant_blob") {
        "SELECT tenant_id, sha256, size FROM tenant_blob".to_string()
    } else {
        let mut parts = vec![];
        for tb in ["content", "wopi_buffer"] {
            if have.contains(tb) {
                parts.push(format!("SELECT tenant_id, sha256, size FROM {tb}"));
            }
        }
        if parts.is_empty() {
            return Ok(vec![]);
        }
        parts.join(" UNION ")
    };
    Ok(c.query(&sql, &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
}

/// What the data directory holds of the shared layout, and which named blobs have no file of
/// their tenant yet (and whether the shared layout has one for them).
async fn blob_report<C: GenericClient>(c: &C, have: &BTreeSet<String>, root: &Path) -> Result<Value> {
    let fs = crate::files::FileStore::at(root);
    let shared = shared_blob_files(root);
    let bytes: u64 = shared.iter().map(|(_, _, n)| *n).sum();
    let mut unlinked = 0u64;
    let mut linkable = 0u64;
    let mut missing = 0u64;
    for (t, sha, size) in named_blobs(c, have).await? {
        if fs.tenant_blob_path(t, &sha, size).is_file() {
            continue;
        }
        unlinked += 1;
        let old = fs.blob_path(&sha);
        if std::fs::metadata(&old).map(|m| m.is_file() && m.len() as i64 == size).unwrap_or(false) {
            linkable += 1;
        } else {
            missing += 1;
        }
    }
    Ok(json!({"sharedFiles": shared.len(), "sharedBytes": bytes, "withoutTenantFile": unlinked, "linkable": linkable, "missing": missing}))
}

/// Read what the start would do or has done, without writing: a connection of its own, one
/// read-only transaction, no schema change. `files`: the data directory (blob files), if known.
pub async fn check(url: &str, model: &Model, files: Option<&Path>, scope: &Scope) -> Result<Value> {
    let (client, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.map_err(db)?;
    let task = tokio::spawn(conn);
    client.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await.map_err(db)?;
    let res = check_on(&client, model, files, scope).await;
    let _ = client.batch_execute("ROLLBACK").await;
    drop(client);
    let _ = task.await;
    res
}

/// [`check`] inside an open (read-only) transaction.
pub async fn check_on<C: GenericClient>(c: &C, model: &Model, files: Option<&Path>, scope: &Scope) -> Result<Value> {
    let started = Instant::now();
    let have = tables(c).await?;
    if !have.contains("tenant") {
        return Err(BaseError::invalid("upgrade.no_database", "the database holds no i3cm instance (no table tenant)"));
    }
    let catalog = crate::sync_gate::fingerprint(model);
    // the instance: schema, data migrations, tables moved and kept
    // current: every statement of this schema is recorded, or an earlier version recorded this
    // very schema under one fingerprint (the next start adopts it, see `schema_ensure::adopt`)
    let ddl = crate::schema::catalog_ddl(model);
    let mut stmts = crate::schema::statements(crate::schema::SYSTEM);
    stmts.extend(ddl.iter().cloned());
    let whole = crate::schema_ensure::whole_hash(crate::schema::SYSTEM, &ddl);
    let schema_current = have.contains("schema_state")
        && (count(c, "SELECT count(*) FROM schema_state WHERE hash=$1", &[&whole]).await? > 0
            || !Box::pin(crate::schema_ensure::due(c, &stmts)).await?);
    let mut migrations = Map::new();
    let done_names: BTreeSet<String> = if have.contains("kern_migration") {
        c.query("SELECT name FROM kern_migration", &[]).await.map_err(db)?.iter().map(|r| r.get(0)).collect()
    } else {
        BTreeSet::new()
    };
    for m in START_MIGRATIONS {
        migrations.insert(m.to_string(), json!(done_names.contains(*m)));
    }
    let assignments_moved = done_names.contains("assignment-objects");
    let legacy_whole = have.contains("object_room")
        && count(c, "SELECT count(*) FROM object_room WHERE origin='whole' AND valid_to IS NULL", &[]).await? > 0;
    let waiting_tables: Vec<&str> =
        MOVED_AT_START.iter().filter(|(tb, ty)| have.contains(*tb) && model.type_def(ty).is_some()).map(|(tb, _)| *tb).collect();
    let mut start_pending: Vec<String> = vec![];
    if !schema_current {
        start_pending.push("schema".into());
    }
    for m in START_MIGRATIONS {
        if !done_names.contains(*m) {
            start_pending.push(m.to_string());
        }
    }
    if legacy_whole {
        start_pending.push("whole-placements".into());
    }
    let mut old = vec![];
    for t in moved_tables(&have, &catalog_tables(model)) {
        let n = count(c, &format!("SELECT count(*) FROM {t}"), &[]).await?;
        old.push(json!({"table": t, "rows": n}));
    }
    if assignments_moved && have.contains("assignment") {
        let n = count(c, "SELECT count(*) FROM assignment", &[]).await?;
        old.push(json!({"table": "assignment", "rows": n}));
    }
    let mut unmoved = Map::new();
    for t in unmoved_tables(&have, &catalog_tables(model)) {
        let n = count(c, &format!("SELECT count(*) FROM {t}"), &[]).await?;
        unmoved.insert(t, json!(n));
    }
    let db_blobs = if have.contains("blob") { count(c, "SELECT count(*) FROM blob", &[]).await? } else { 0 };
    let blobs = match files {
        Some(root) => {
            let mut b = blob_report(c, &have, root).await?;
            b["inDatabase"] = json!(db_blobs);
            b
        }
        None => json!({"inDatabase": db_blobs, "files": "not checked: no data directory given"}),
    };
    // modules: loaded, left out (and where they are active: activated, or brought in by a sync,
    // as a mandatory module is without an activation of its own)
    let mut active: BTreeSet<(Uuid, String)> = BTreeSet::new();
    for t in ["module_active", "module_version"] {
        if have.contains(t) {
            active
                .extend(c.query(&format!("SELECT tenant_id, name FROM {t}"), &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))));
        }
    }
    let names: BTreeMap<Uuid, String> =
        c.query("SELECT id, name FROM tenant", &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
    // the former generator tables: tenants with rows and no record of their move wait for it
    // (at the start, or after the tenant's sync when it has no park room yet); once none waits,
    // the start renames the tables
    let generators_old = have.contains("generator") && have.contains("generator_template") && model.type_def(GENERATOR_TYPE).is_some();
    let generators_waiting: BTreeSet<Uuid> = if generators_old {
        c.query("SELECT tenant_id FROM generator UNION SELECT tenant_id FROM generator_template", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get::<_, Uuid>(0))
            .filter(|t| !done_names.contains(&crate::generators::moved_marker(*t)))
            .collect()
    } else {
        BTreeSet::new()
    };
    if generators_old && !generators_waiting.iter().any(|t| names.contains_key(t)) {
        start_pending.push("generator-tables".into());
    }
    let loaded: BTreeSet<&str> = model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
    let not_loaded: Vec<Value> = model
        .not_loaded
        .iter()
        .filter(|n| !loaded.contains(n.name.as_str()))
        .map(|n| {
            let mut ts: Vec<&str> =
                active.iter().filter(|(_, m)| *m == n.name).filter_map(|(t, _)| names.get(t).map(String::as_str)).collect();
            ts.sort();
            json!({"module": n.name, "errorId": n.error_id, "hint": n.hint, "activeIn": ts})
        })
        .collect();
    let off: BTreeSet<&str> = model.not_loaded.iter().map(|n| n.name.as_str()).filter(|n| !loaded.contains(n)).collect();
    let instances = serving(c, &have).await?;

    // per tenant
    let seq_col = have.contains("txn") && has_column(c, "txn", "seq").await?;
    let kind_col = have.contains("object_change") && has_column(c, "object_change", "kind").await?;
    let report_col = have.contains("tenant_sync") && has_column(c, "tenant_sync", "report").await?;
    let state_col = have.contains("tenant_sync") && has_column(c, "tenant_sync", "state").await?;
    let mut list: Vec<(Uuid, String)> = names.iter().map(|(i, n)| (*i, n.clone())).collect();
    list.sort_by(|a, b| a.1.cmp(&b.1));
    if let Some(want) = &scope.tenant {
        list.retain(|(_, n)| n == want);
        if list.is_empty() {
            return Err(BaseError::not_found("tenant.not_found", "no such tenant").with("tenant", want.as_str()));
        }
    }
    let mut tenants = vec![];
    let (mut done, mut objects_total) = (0usize, 0i64);
    for (id, name) in &list {
        let t0 = Instant::now();
        // objects an open transaction created are not there yet
        let objects = if have.contains("object") && have.contains("tx_object") {
            count(
                c,
                "SELECT count(*) FROM object o WHERE o.tenant_id=$1 \
                 AND NOT EXISTS (SELECT 1 FROM tx_object b WHERE b.tenant_id=o.tenant_id AND b.object_id=o.id AND b.flags & 1 <> 0)",
                &[id],
            )
            .await?
        } else if have.contains("object") {
            count(c, "SELECT count(*) FROM object WHERE tenant_id=$1", &[id]).await?
        } else {
            0
        };
        objects_total += objects;
        let txns = if have.contains("txn") { count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1", &[id]).await? } else { 0 };
        let without_seq =
            if seq_col { count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[id]).await? } else { txns };
        // numbering the old ones first moves the numbers the others have
        let seq_shifted = if without_seq > 0 { txns - without_seq } else { 0 };
        let missing = changes_missing(c, model, &have, kind_col, *id).await?;
        let mut outstanding: Vec<String> = vec![];
        let mut attention: Vec<String> = vec![];
        if !start_pending.is_empty() {
            outstanding.push("start".into());
        }
        let mut moves = Map::new();
        for tb in &waiting_tables {
            let n = count(c, &format!("SELECT count(*) FROM {tb} WHERE tenant_id=$1"), &[id]).await?;
            if n > 0 {
                outstanding.push(format!("{tb}.waiting"));
                moves.insert(tb.to_string(), json!(n));
            }
        }
        if generators_waiting.contains(id) {
            outstanding.push("generator.waiting".into());
            for tb in ["generator", "generator_template"] {
                let n = count(c, &format!("SELECT count(*) FROM {tb} WHERE tenant_id=$1"), &[id]).await?;
                if n > 0 {
                    moves.insert(tb.to_string(), json!(n));
                }
            }
        }
        let mut unmoved_here = Map::new();
        for t in unmoved_tables(&have, &catalog_tables(model)) {
            let n = count(c, &format!("SELECT count(*) FROM {t} WHERE tenant_id=$1"), &[id]).await?;
            unmoved_here.insert(t, json!(n));
        }
        if without_seq > 0 {
            outstanding.push("seq".into());
        }
        if missing > 0 {
            outstanding.push("object_change".into());
        }
        // the module sync for the running catalog
        let (sync_state, synced_at, kept): (Option<String>, Option<String>, Option<Value>) = if have.contains("tenant_sync") {
            let sql = format!(
                "SELECT {}, to_char(synced_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), {} FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2",
                if state_col { "state" } else { "CASE WHEN complete THEN 'complete' ELSE 'stale' END" },
                if report_col { "report" } else { "NULL::jsonb" }
            );
            match c.query_opt(&sql, &[id, &catalog]).await.map_err(db)? {
                Some(r) => (r.get(0), r.get(1), r.get(2)),
                None => (None, None, None),
            }
        } else {
            (None, None, None)
        };
        match sync_state.as_deref() {
            Some("complete") => {}
            Some("held_modules") => {}
            _ => outstanding.push("sync".into()),
        }
        let held: Vec<Value> = if have.contains("module_held") {
            c.query("SELECT module, error_id FROM module_held WHERE tenant_id=$1 AND catalog=$2 ORDER BY module", &[id, &catalog])
                .await
                .map_err(db)?
                .iter()
                .map(|r| json!({"module": r.get::<_, String>(0), "errorId": r.get::<_, String>(1)}))
                .collect()
        } else {
            vec![]
        };
        for h in &held {
            attention.push(format!("module.held:{}", h["module"].as_str().unwrap_or("")));
        }
        for (t, m) in &active {
            if t == id && off.contains(m.as_str()) {
                attention.push(format!("module.not_loaded:{m}"));
            }
        }
        // rights: profiles whose assignments give less or more than before
        let dropped = dropped_profiles(c, model, &have, assignments_moved, *id).await?;
        for d in &dropped {
            if d["needsAcceptance"] == json!(true) && d["accepted"] != json!(true) {
                attention.push(format!("dropped:{}", d["profile"].as_str().unwrap_or("")));
            }
        }
        // parts whose whole's rights reach them: what the next sync brings, and what the last
        // sync for the catalog reported
        let mut widened: Vec<Value> = vec![];
        for m in pending_upgrades(c, model, &have, *id).await? {
            widened.extend(crate::tenant::parts_widened_of(model, Some(&m)));
        }
        let mut frozen = Map::new();
        let mut unmet = Map::new();
        if let Some(k) = &kept {
            for p in k.get("partsWidened").and_then(Value::as_array).into_iter().flatten() {
                if !widened.contains(p) {
                    widened.push(p.clone());
                }
            }
            if let Some(f) = k.get("frozenSkipped").and_then(Value::as_object) {
                frozen = f.clone();
            }
            if let Some(f) = k.get("requiresUnmet").and_then(Value::as_object) {
                unmet = f.clone();
            }
        }
        let state = if !outstanding.is_empty() {
            "pending"
        } else if !attention.is_empty() {
            "attention"
        } else {
            done += 1;
            "done"
        };
        tenants.push(json!({
            "tenant": name,
            "id": id,
            "state": state,
            "outstanding": outstanding,
            "attention": attention,
            "objects": objects,
            "transactions": txns,
            "withoutSeq": without_seq,
            "seqShifted": seq_shifted,
            "objectChangeMissing": missing,
            "waitingMove": moves,
            "unmoved": unmoved_here,
            "sync": {"state": sync_state, "syncedAt": synced_at, "held": held},
            "partsWidened": widened,
            "frozenSkipped": frozen,
            "requiresUnmet": unmet,
            "dropped": dropped,
            "seconds": t0.elapsed().as_secs_f64(),
        }));
    }
    // what --finish needs: the start done, every tenant done, no row left unmoved, no blob
    // without a file, no live server; and a data directory
    let unmoved_rows: i64 = unmoved.values().filter_map(Value::as_i64).sum();
    let blobs_missing = blobs["missing"].as_i64().unwrap_or(0);
    let mut blockers: Vec<String> = vec![];
    if !start_pending.is_empty() {
        blockers.push("the start has not run".into());
    }
    if done != tenants.len() {
        blockers.push("tenants not done".into());
    }
    if unmoved_rows > 0 {
        blockers.push("rows not moved".into());
    }
    if blobs_missing > 0 {
        blockers.push("blobs without a file".into());
    }
    if instances.unwrap_or(0) > 0 {
        blockers.push("a serving instance is live".into());
    }
    let ready = blockers.is_empty();
    let mut finish_blockers = blockers.clone();
    if files.is_none() {
        finish_blockers.push("no data directory".into());
    }
    Ok(json!({
        "mode": "check",
        "catalog": catalog,
        "schema": {"current": schema_current, "migrations": migrations},
        "startPending": start_pending,
        "servingInstances": instances,
        "heartbeats": instances.is_some(),
        "modules": {
            "loaded": model.catalog.modules.iter().map(|m| json!({"module": m.name, "version": m.version})).collect::<Vec<_>>(),
            "notLoaded": not_loaded,
        },
        "partsWidened": crate::tenant::parts_widened_of(model, None),
        "oldTables": old,
        "unmoved": unmoved,
        "blobs": blobs,
        "tenants": tenants,
        "objects": objects_total,
        "ready": ready,
        "notReady": blockers,
        "finish": {"possible": finish_blockers.is_empty(), "blockers": finish_blockers},
        "seconds": started.elapsed().as_secs_f64(),
    }))
}

/// A short summary of a report for people (the JSON is the full answer).
pub fn summary(r: &Value) -> String {
    let mut out = vec![];
    let tenants = r["tenants"].as_array().cloned().unwrap_or_default();
    let by = |s: &str| tenants.iter().filter(|t| t["state"] == json!(s)).count();
    out.push(format!(
        "upgrade-012 {}: {} tenant(s): {} done, {} pending, {} need attention; {} object(s)",
        r["mode"].as_str().unwrap_or("check"),
        tenants.len(),
        by("done"),
        by("pending"),
        by("attention"),
        r["objects"]
    ));
    if let Some(p) = r["startPending"].as_array().filter(|p| !p.is_empty()) {
        out.push(format!("  the start still has to: {}", p.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")));
    }
    for m in r["modules"]["notLoaded"].as_array().into_iter().flatten() {
        let active = m["activeIn"].as_array().map(|a| a.len()).unwrap_or(0);
        out.push(format!(
            "  module {} not loaded ({}), active in {active} tenant(s)",
            m["module"].as_str().unwrap_or(""),
            m["errorId"].as_str().unwrap_or("")
        ));
    }
    for t in &tenants {
        let name = t["tenant"].as_str().unwrap_or("");
        let mut bits: Vec<String> = vec![];
        let steps: Vec<&str> = t["outstanding"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(t["attention"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect();
        if !steps.is_empty() {
            bits.push(steps.join(", "));
        }
        let w = t["partsWidened"].as_array().map(|a| a.len()).unwrap_or(0);
        if w > 0 {
            bits.push(format!("{w} part reference(s) widened"));
        }
        let f: u64 = t["frozenSkipped"].as_object().map(|m| m.values().filter_map(Value::as_u64).sum()).unwrap_or(0);
        if f > 0 {
            bits.push(format!("{f} write(s) to frozen objects skipped"));
        }
        let r: u64 = t["requiresUnmet"].as_object().map(|m| m.values().filter_map(Value::as_u64).sum()).unwrap_or(0);
        if r > 0 {
            bits.push(format!("{r} object(s) missing a required type"));
        }
        let u: i64 = t["unmoved"].as_object().map(|m| m.values().filter_map(Value::as_i64).sum()).unwrap_or(0);
        if u > 0 {
            bits.push(format!("{u} row(s) not moved"));
        }
        if let Some(n) = t["seqShifted"].as_i64().filter(|n| *n > 0) {
            bits.push(format!("{n} transaction number(s) shift"));
        }
        if let Some(a) = t.get("applied") {
            bits.push(format!("{:.2} s", a["seconds"].as_f64().unwrap_or(0.0)));
        }
        out.push(format!(
            "  {name}: {}{}",
            t["state"].as_str().unwrap_or(""),
            if bits.is_empty() { String::new() } else { format!(" ({})", bits.join("; ")) }
        ));
    }
    let old: Vec<String> =
        r["oldTables"].as_array().into_iter().flatten().filter_map(|t| t["table"].as_str().map(str::to_string)).collect();
    if !old.is_empty() {
        out.push(format!("  kept for one release: {} (removed by --finish)", old.join(", ")));
    }
    if let Some(n) = r["blobs"]["sharedFiles"].as_u64().filter(|n| *n > 0) {
        out.push(format!("  {n} blob file(s) in the shared layout (removed by --finish)"));
    }
    if r["heartbeats"] == json!(false) {
        out.push("  this database records no heartbeats (0.11.0): servers cannot be seen; stop every server yourself, then give --servers-stopped".into());
    }
    if r["ready"] == json!(true) {
        out.push("  ready: every tenant is done".into());
    } else if let Some(n) = r["notReady"].as_array().filter(|n| !n.is_empty()) {
        out.push(format!("  not ready: {}", n.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")));
    }
    out.join("\n")
}

/// What [`renumber`] did in a tenant.
#[derive(Default)]
struct Numbered {
    /// Transactions that had no number.
    numbered: i64,
    /// Transactions whose number moved (they had one, and the old ones come first).
    shifted: i64,
    /// How the old ones were ordered: `commit time` (PostgreSQL keeps commit timestamps,
    /// `track_commit_timestamp`) or `id` (the order they were opened in).
    order: &'static str,
}

/// Per tenant in a transaction of its own: number the transactions written before `seq` was
/// counted, those first (by commit time where PostgreSQL kept it, otherwise by id: the order they
/// were opened in), then the others in their order, which moves their numbers; the tenant's clock
/// to the last. Nothing when every transaction has its number.
async fn renumber<C: GenericClient>(c: &C, tenant: Uuid) -> Result<Numbered> {
    if count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[&tenant]).await? == 0 {
        return Ok(Numbered::default());
    }
    let commit_ts: bool = c.query_one("SELECT current_setting('track_commit_timestamp') = 'on'", &[]).await.map_err(db)?.get(0);
    c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
    let res = async {
        // the tenant's write turn: writers of the tenant wait meanwhile (see `session::clock`)
        c.execute("INSERT INTO tenant_clock (tenant_id, seq) VALUES ($1, 0) ON CONFLICT DO NOTHING", &[&tenant]).await.map_err(db)?;
        c.execute("SELECT seq FROM tenant_clock WHERE tenant_id=$1 FOR UPDATE", &[&tenant]).await.map_err(db)?;
        let open = count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[&tenant]).await?;
        if open == 0 {
            return Ok(Numbered::default());
        }
        let shifted = count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NOT NULL", &[&tenant]).await?;
        // commit times of the old ones, where PostgreSQL still has them (an error, for
        // transactions older than the kept range, falls back to the id)
        let mut order = "id";
        let mut key = "NULL::timestamptz".to_string();
        if commit_ts {
            c.batch_execute("SAVEPOINT commit_ts").await.map_err(db)?;
            match c.query_one("SELECT count(pg_xact_commit_timestamp(xmin)) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[&tenant]).await {
                Ok(r) if r.get::<_, i64>(0) == open => {
                    c.batch_execute("RELEASE SAVEPOINT commit_ts").await.map_err(db)?;
                    order = "commit time";
                    key = "pg_xact_commit_timestamp(xmin)".into();
                }
                Ok(_) => c.batch_execute("RELEASE SAVEPOINT commit_ts").await.map_err(db)?,
                Err(_) => c.batch_execute("ROLLBACK TO SAVEPOINT commit_ts").await.map_err(db)?,
            }
        }
        // out of the way of the unique index first (negative numbers never meet positive ones)
        c.execute("UPDATE txn SET seq = -seq WHERE tenant_id=$1 AND seq IS NOT NULL", &[&tenant]).await.map_err(db)?;
        c.execute(
            &format!(
                "UPDATE txn t SET seq = o.n FROM (SELECT id, row_number() OVER (ORDER BY (seq IS NOT NULL), CASE WHEN seq IS NULL THEN {key} END, CASE WHEN seq IS NULL THEN id END, -seq) AS n \
                 FROM txn WHERE tenant_id=$1) o WHERE t.tenant_id=$1 AND t.id=o.id"
            ),
            &[&tenant],
        )
        .await
        .map_err(db)?;
        c.execute("UPDATE tenant_clock SET seq = (SELECT coalesce(max(seq), 0) FROM txn WHERE tenant_id=$1) WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?;
        Ok::<_, BaseError>(Numbered { numbered: open, shifted, order })
    }
    .await;
    match res {
        Ok(n) => {
            c.batch_execute("COMMIT").await.map_err(db)?;
            Ok(n)
        }
        Err(e) => {
            let _ = c.batch_execute("ROLLBACK").await;
            Err(e)
        }
    }
}

/// Per tenant in a transaction of its own: the rows of `object_change` missing for versions
/// written before 0.12 (see [`before_012`]). Returns how many were added.
async fn backfill<C: GenericClient>(c: &C, model: &Model, tenant: Uuid) -> Result<u64> {
    let have = tables(c).await?;
    c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
    let res = c
        .execute(
            &format!("INSERT INTO object_change (tenant_id, object_id, txn, kind) SELECT $1, x.o, x.t, x.k FROM ({}) x WHERE x.t IS NOT NULL AND {} ON CONFLICT DO NOTHING", change_sources(model, &have), before_012(&have)),
            &[&tenant],
        )
        .await
        .map_err(db);
    match res {
        Ok(n) => {
            c.batch_execute("COMMIT").await.map_err(db)?;
            Ok(n)
        }
        Err(e) => {
            let _ = c.batch_execute("ROLLBACK").await;
            Err(e)
        }
    }
}

fn refused(id: &str, text: &str) -> BaseError {
    BaseError::new(ErrorKind::Conflict, id, text)
}

fn hash_file(path: &Path) -> std::io::Result<(String, u64)> {
    crate::files::FileStore::file_sha256(path)
}

/// Make a directory entry durable (after a link into it).
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

/// The modules a report names as held or active but not loaded, per tenant: `--accept-dropped`
/// does not clear these; the module has to load (or be deactivated or removed).
fn unresolved_modules(report: &Value) -> Vec<String> {
    let mut out = vec![];
    for t in report["tenants"].as_array().into_iter().flatten() {
        for a in t["attention"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(m) = a.strip_prefix("module.held:").or_else(|| a.strip_prefix("module.not_loaded:")) {
                out.push(format!("{} in {}", m, t["tenant"].as_str().unwrap_or("")));
            }
        }
    }
    out
}

impl Store {
    /// Refuse while a serving instance of the database is live: `--apply` and `--finish` run with
    /// the servers stopped. A database without heartbeats passes (the caller asked for
    /// `--servers-stopped` then).
    async fn upgrade_alone(&self) -> Result<()> {
        let c = self.client().await?;
        let have = tables(&**c).await?;
        if let Some(n) = serving(&**c, &have).await?.filter(|n| *n > 0) {
            return Err(refused(SERVER_RUNNING, "a server of this database is running")
                .with("instances", n.to_string())
                .hint("stop every server of the instance first, then run upgrade-012 again"));
        }
        Ok(())
    }

    /// The run with `--apply` on a store that has made the start migration (`Store::connect`):
    /// per tenant (all, or `scope.tenant`) the numbering of old transactions, the history index
    /// for old versions and the module sync if the tenant is not synced for the running catalog
    /// (module code must be loaded for its hooks); then the move of the generators the start
    /// makes (`migrate_generators`, the same code) for tenants it left (all tenants, whatever the
    /// scope; `generators`, with its `error` if it failed). Every step finds what an earlier,
    /// aborted run wrote and does only the rest. A step that fails in a tenant is reported with it
    /// (`error`, or the sync's `failed`) and the run goes on with the next tenant; `failed` lists
    /// such tenants. Returns per tenant what it did and how long it took; `progress` gets one
    /// line per tenant.
    pub async fn upgrade_apply(&self, scope: &Scope, progress: &(dyn Fn(&str) + Sync)) -> Result<Value> {
        self.upgrade_alone().await?;
        let c = self.client().await?;
        let mut list: Vec<(Uuid, String)> =
            c.query("SELECT id, name FROM tenant ORDER BY name", &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
        drop(c);
        if let Some(want) = &scope.tenant {
            list.retain(|(_, n)| n == want);
            if list.is_empty() {
                return Err(BaseError::not_found("tenant.not_found", "no such tenant").with("tenant", want.as_str()));
            }
        }
        let started = Instant::now();
        let mut out = Map::new();
        let mut failed = vec![];
        for (id, name) in list {
            let t0 = Instant::now();
            let mut entry = Map::new();
            let mut error: Option<BaseError> = None;
            let c = self.client().await?;
            let s0 = Instant::now();
            match renumber(&**c, id).await {
                Ok(n) => {
                    entry.insert("seqNumbered".into(), json!(n.numbered));
                    entry.insert("seqShifted".into(), json!(n.shifted));
                    if n.numbered > 0 {
                        entry.insert("seqOrder".into(), json!(n.order));
                    }
                }
                Err(e) => error = Some(e),
            }
            entry.insert("seqSeconds".into(), json!(s0.elapsed().as_secs_f64()));
            let b0 = Instant::now();
            if error.is_none() {
                match backfill(&**c, &self.model, id).await {
                    Ok(n) => {
                        entry.insert("objectChangeAdded".into(), json!(n));
                    }
                    Err(e) => error = Some(e),
                }
            }
            entry.insert("objectChangeSeconds".into(), json!(b0.elapsed().as_secs_f64()));
            let complete: bool = c
                .query_opt(
                    "SELECT 1 FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2 AND state IN ('complete','held_modules')",
                    &[&id, &self.gate.catalog],
                )
                .await
                .map_err(db)?
                .is_some();
            drop(c);
            let y0 = Instant::now();
            let mut sync_failed = false;
            let sync = if complete || error.is_some() {
                json!({"ran": false})
            } else {
                match self.sync_modules(id).await {
                    Ok(s) => {
                        sync_failed = !s.failed.is_empty();
                        json!({"ran": true, "failed": s.failed, "frozenSkipped": s.frozen_skipped, "requiresUnmet": s.requires_unmet, "partsWidened": s.parts_widened, "changes": s.changes.len()})
                    }
                    Err(e) => {
                        sync_failed = true;
                        json!({"ran": true, "error": e})
                    }
                }
            };
            let sync_secs = y0.elapsed().as_secs_f64();
            let secs = t0.elapsed().as_secs_f64();
            let numbered = entry.get("seqNumbered").cloned().unwrap_or(json!(0));
            let added = entry.get("objectChangeAdded").cloned().unwrap_or(json!(0));
            let line = match &error {
                Some(e) => format!("tenant {name}: failed ({}: {}); {secs:.2} s", e.error_id, e.description),
                None => format!(
                    "tenant {name}: {numbered} transaction(s) numbered ({:.2} s), {added} history row(s) added ({:.2} s), sync {} ({sync_secs:.2} s); {secs:.2} s",
                    entry["seqSeconds"].as_f64().unwrap_or(0.0),
                    entry["objectChangeSeconds"].as_f64().unwrap_or(0.0),
                    if complete {
                        "not needed"
                    } else if sync_failed {
                        "failed"
                    } else {
                        "ran"
                    }
                ),
            };
            progress(&line);
            if let Some(e) = error {
                entry.insert("error".into(), json!(e));
                failed.push(name.clone());
            } else if sync_failed {
                failed.push(name.clone());
            }
            entry.insert("sync".into(), sync);
            entry.insert("syncSeconds".into(), json!(sync_secs));
            entry.insert("seconds".into(), json!(secs));
            out.insert(name, Value::Object(entry));
        }
        // the move of the generators the start makes, with the same code: tenants it left (one
        // whose park room came with its sync above has been moved by that sync already), and the
        // renaming of the former tables once no tenant waits; a tenant that fails stays waiting
        // and is named by the check
        let g0 = Instant::now();
        let generators = match self.migrate_generators_now().await {
            Ok(()) => json!({"ran": true, "seconds": g0.elapsed().as_secs_f64()}),
            Err(e) => {
                progress(&format!("generators: the move failed ({}: {})", e.error_id, e.description));
                json!({"ran": true, "error": e, "seconds": g0.elapsed().as_secs_f64()})
            }
        };
        Ok(json!({"tenants": out, "failed": failed, "generators": generators, "seconds": started.elapsed().as_secs_f64()}))
    }

    /// Record the operator's consent for a tenant (by name): every profile the check lists for it
    /// as needing acceptance is accepted (recorded with who and why). Returns the profiles.
    pub async fn upgrade_accept(&self, tenant: &str, who: &str) -> Result<Vec<Value>> {
        let c = self.client().await?;
        let id: Uuid = c
            .query_opt("SELECT id FROM tenant WHERE name=$1", &[&tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| BaseError::not_found("tenant.not_found", "no such tenant").with("tenant", tenant))?;
        let have = tables(&**c).await?;
        let dropped = dropped_profiles(&**c, &self.model, &have, true, id).await?;
        let mut out = vec![];
        for d in dropped.into_iter().filter(|d| d["needsAcceptance"] == json!(true)) {
            let profile = d["profile"].as_str().unwrap_or("").to_string();
            let reason = d["reason"].as_str().unwrap_or("").to_string();
            c.execute(
                "INSERT INTO upgrade_accept (tenant_id, profile, reason, accepted_by) VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id, profile) DO UPDATE SET reason=EXCLUDED.reason, accepted_by=EXCLUDED.accepted_by, accepted_at=now()",
                &[&id, &profile, &reason, &who],
            )
            .await
            .map_err(db)?;
            out.push(d);
        }
        Ok(out)
    }

    /// The run with `--finish`, once the instance is ready (`report`, from [`check`] after the
    /// start): content still held in the database goes to files; every blob a tenant names gets
    /// the file of its tenant (a link to the shared file), each checked by its SHA-256 and size
    /// and made durable; only when every one is there, and no server came up meanwhile, the files
    /// of the shared layout go and the tables one release kept are dropped (what their rows
    /// counted in the tenants' blobs taken out first). A blob without a file, or with other
    /// bytes, stops it before anything is removed (`stopped`). Refused while a tenant is not done,
    /// a module is unresolved, there is no data directory, or a server runs.
    pub async fn upgrade_finish(&self, report: &Value) -> Result<Value> {
        let Some(fs) = self.files_opt() else {
            return Err(BaseError::invalid(NO_DATA_DIR, "--finish needs the data directory of the instance")
                .hint("set I3CM_DATA_DIR (or --data-dir) to the instance's data directory"));
        };
        self.upgrade_alone().await?;
        let unresolved = unresolved_modules(report);
        if !unresolved.is_empty() {
            return Err(refused(MODULE_UNRESOLVED, "modules are held or active but not loaded")
                .with("modules", unresolved.join("; "))
                .hint("install a version of the module that loads, or deactivate or remove it in the tenant; --accept-dropped does not clear this"));
        }
        if report["ready"] != json!(true) {
            let open: Vec<String> = report["tenants"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t["state"] != json!("done"))
                .map(|t| format!("{}: {}", t["tenant"].as_str().unwrap_or(""), t["state"].as_str().unwrap_or("")))
                .collect();
            let why: Vec<&str> = report["notReady"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            return Err(refused(NOT_FINISHED, "the instance is not ready")
                .with("notReady", why.join(", "))
                .with("tenants", open.join("; "))
                .hint("run upgrade-012 --apply, then --accept-dropped <tenant> for tenants with dropped profiles; see notReady"));
        }
        let mut out = Map::new();
        // content held in the database (an instance that ran without a data directory)
        let moved = self.migrate_blobs().await?;
        out.insert("movedFromDatabase".into(), json!(moved));
        // every named blob gets the file of its tenant, checked
        let c = self.client().await?;
        let have = tables(&**c).await?;
        let named = named_blobs(&**c, &have).await?;
        drop(c);
        let (mut linked, mut missing, mut damaged) = (0u64, vec![], vec![]);
        let mut verified: BTreeSet<String> = BTreeSet::new();
        for (t, sha, size) in &named {
            let dst = fs.tenant_blob_path(*t, sha, *size);
            if !dst.is_file() {
                let old = fs.blob_path(sha);
                if !old.is_file() {
                    missing.push(json!({"tenant": t, "sha256": sha, "size": size}));
                    continue;
                }
                match hash_file(&old) {
                    Ok((h, n)) if h == *sha && n as i64 == *size => {}
                    Ok((h, n)) => {
                        damaged.push(json!({"tenant": t, "sha256": sha, "size": size, "file": old.display().to_string(), "fileSha256": h, "fileSize": n}));
                        continue;
                    }
                    Err(e) => {
                        damaged.push(
                            json!({"tenant": t, "sha256": sha, "size": size, "file": old.display().to_string(), "error": e.to_string()}),
                        );
                        continue;
                    }
                }
                fs.link_tenant(&old, *t, sha, *size)?;
                if let Some(dir) = dst.parent() {
                    sync_dir(dir).map_err(|e| BaseError::internal(format!("sync {}: {e}", dir.display())))?;
                }
                linked += 1;
            }
            match hash_file(&dst) {
                Ok((h, n)) if h == *sha && n as i64 == *size => {
                    verified.insert(sha.clone());
                }
                Ok((h, n)) => damaged.push(
                    json!({"tenant": t, "sha256": sha, "size": size, "file": dst.display().to_string(), "fileSha256": h, "fileSize": n}),
                ),
                Err(e) => damaged
                    .push(json!({"tenant": t, "sha256": sha, "size": size, "file": dst.display().to_string(), "error": e.to_string()})),
            }
        }
        let stopped = !missing.is_empty() || !damaged.is_empty();
        let mut blobs = json!({"linked": linked, "missing": missing, "damaged": damaged});
        if stopped {
            // nothing removed, nothing dropped: the shared files may be the only copy
            blobs["sharedRemoved"] = json!(0);
            out.insert("blobs".into(), blobs);
            out.insert("stopped".into(), json!("blobs without a file, or with other bytes: no shared file removed, no table dropped"));
            out.insert("droppedTables".into(), json!([]));
            return Ok(Value::Object(out));
        }
        // a server that came up since the start of the run would write into the shared layout
        self.upgrade_alone().await?;
        let (mut removed, mut bytes, mut errors) = (0u64, 0u64, vec![]);
        let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
        for (p, _sha, n) in shared_blob_files(fs.root()) {
            match std::fs::remove_file(&p) {
                Ok(()) => {
                    removed += 1;
                    bytes += n;
                    if let Some(d) = p.parent() {
                        dirs.insert(d.to_path_buf());
                    }
                }
                Err(e) => errors.push(json!({"file": p.display().to_string(), "error": e.to_string()})),
            }
        }
        // empty directories of the shared layout (`blobs/aa/bb`, then `blobs/aa`)
        for d in &dirs {
            let _ = std::fs::remove_dir(d);
            if let Some(up) = d.parent() {
                let _ = std::fs::remove_dir(up);
            }
        }
        blobs["sharedRemoved"] = json!(removed);
        blobs["sharedBytes"] = json!(bytes);
        blobs["removeErrors"] = json!(errors);
        blobs["verified"] = json!(verified.len());
        out.insert("blobs".into(), blobs);
        // the tables one release kept, by exact name; the tables of unmoved rows when empty
        let mut c = self.client().await?;
        let have = tables(&**c).await?;
        let mapped = catalog_tables(&self.model);
        let mut drop_list = moved_tables(&have, &mapped);
        for t in unmoved_tables(&have, &mapped) {
            if count(&**c, &format!("SELECT count(*) FROM {t}"), &[]).await? == 0 {
                drop_list.push(t);
            }
        }
        let assignments_moved: bool =
            c.query_one("SELECT EXISTS (SELECT 1 FROM kern_migration WHERE name='assignment-objects')", &[]).await.map_err(db)?.get(0);
        if assignments_moved && have.contains("assignment") && legacy("assignment", &mapped) {
            drop_list.push("assignment".into());
        }
        let mut dropped = vec![];
        for t in drop_list {
            let tx = c.transaction().await.map_err(db)?;
            let rows = count(&*tx, &format!("SELECT count(*) FROM {t}"), &[]).await?;
            // rows a trigger counted in the tenants' blobs (a table renamed with its trigger)
            // are taken out of the counters, as the trigger would on a delete; dropping the
            // table fires nothing
            let counted: bool = tx
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM pg_trigger g JOIN pg_proc p ON p.oid=g.tgfoid WHERE g.tgrelid = to_regclass($1::text) AND p.proname='tenant_blob_count')",
                    &[&t],
                )
                .await
                .map_err(db)?
                .get(0);
            if counted {
                if has_column(&*tx, &t, "data").await? {
                    tx.execute(&format!("SELECT tenant_blob_adjust(tenant_id, data->'content'->>'sha256', (data->'content'->>'size')::bigint, -1) FROM {t}"), &[]).await.map_err(db)?;
                } else if has_column(&*tx, &t, "sha256").await? && has_column(&*tx, &t, "size").await? {
                    tx.execute(&format!("SELECT tenant_blob_adjust(tenant_id, sha256, size, -1) FROM {t}"), &[]).await.map_err(db)?;
                }
            }
            tx.batch_execute(&format!("DROP TABLE {t}")).await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            dropped.push(json!({"table": t, "rows": rows}));
        }
        out.insert("droppedTables".into(), json!(dropped));
        c.execute("INSERT INTO kern_migration (name) VALUES ('upgrade-012-finish') ON CONFLICT (name) DO UPDATE SET done_at=now()", &[])
            .await
            .map_err(db)?;
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_known_tables_are_kept_or_dropped() {
        let mapped: BTreeSet<String> = ["t_sample_moved".to_string()].into();
        let have: BTreeSet<String> = [
            "token_moved",
            "invitation_moved",
            "generator_moved",
            "generator_template_moved",
            "generator_run_moved",
            "generator_notice_moved",
            "generator_run_moved_20261209120000",
            "generator_moved_2026120912000",
            "generator_other_moved",
            "t_sample_moved",
            "r_sample_foo_moved",
            "credentials_unmoved",
            "generators_unmoved",
            "x_unmoved",
            "object",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            moved_tables(&have, &mapped),
            vec![
                "token_moved",
                "invitation_moved",
                "generator_moved",
                "generator_template_moved",
                "generator_run_moved",
                "generator_notice_moved",
                "generator_run_moved_20261209120000"
            ]
        );
        assert_eq!(unmoved_tables(&have, &mapped), vec!["credentials_unmoved", "generators_unmoved"]);
        assert!(!legacy("t_sample_moved", &mapped) && !legacy("r_sample_foo_moved", &mapped) && legacy("token_moved", &mapped));
        assert!(!legacy("token_moved", &["token_moved".to_string()].into()), "a table the catalog maps is never dropped");
    }

    #[test]
    fn generator_tables_with_a_stamp_match_strictly() {
        for yes in [
            "generator_moved_20261209120000",
            "generator_template_moved_20261209120000",
            "generator_run_moved_00000000000000",
            "generator_notice_moved_99991231235959",
        ] {
            assert!(stamped_generator_table(yes), "{yes}");
        }
        for no in [
            "generator_moved",
            "generator_moved_",
            "generator_moved_2026120912000",
            "generator_moved_202612091200000",
            "generator_moved_2026120912000a",
            "generator_moved_20261209120000_x",
            "xgenerator_moved_20261209120000",
            "generator_other_moved_20261209120000",
            "generators_moved_20261209120000",
            "token_moved_20261209120000",
            "generator_moved_\u{ff12}0261209120000",
        ] {
            assert!(!stamped_generator_table(no), "{no}");
        }
        // a table the catalog maps is never kept or dropped, whatever its name
        let have: BTreeSet<String> = ["generator_moved_20261209120000".to_string()].into();
        assert!(moved_tables(&have, &have).is_empty());
    }
}

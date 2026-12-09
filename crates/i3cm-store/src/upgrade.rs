//! `i3cm-server upgrade-012`: the check-and-report run over the migration a server of this version
//! makes at its start.
//!
//! The start stays the way in: `Store::connect` brings the schema up to date, turns rooms into
//! placements, counts blobs per tenant, moves assignments, tokens and invitations (and, with
//! later versions, generators) into objects, and the module sync brings every tenant to the
//! installed modules. This module adds what the start does not do and says what it did:
//!
//! * [`check`] reads, never writes (one read-only transaction on a connection of its own, no
//!   schema change): what the start would do or has done, per tenant its state, what is left;
//! * [`Store::upgrade_apply`] completes what the start leaves out, each step idempotent and per
//!   tenant in a transaction of its own: the `seq` of transactions written before it was
//!   counted, the history index `object_change` for old versions, and the module sync of tenants
//!   not yet synced for the running catalog (its `frozenSkipped` and `partsWidened` kept);
//! * [`Store::upgrade_finish`] removes what one release kept for the way back: the renamed
//!   tables (`*_moved`), the former table `assignment`, and the blob files of the shared layout
//!   once every tenant has its own link;
//! * [`Store::upgrade_accept`] records the operator's consent to profiles whose assignments give
//!   another set of rights than before (`--accept-dropped`).

use crate::context::db;
use crate::schema::{ref_table, type_table};
use crate::Store;
use i3cm_core::catalog::Side;
use i3cm_core::{BaseError, ErrorKind, Model, Result};
use serde_json::{json, Map, Value};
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
const MOVED_AT_START: &[(&str, &str)] = &[
    ("token", "base:Token"),
    ("invitation", "base:Invitation"),
    ("generator", "base:Generator"),
    ("generator_template", "base:GeneratorTemplate"),
    ("generator_run", "base:Generator"),
    ("generator_notice", "base:Generator"),
];

/// Error id of `--apply` and `--finish` while a serving instance of the database is live.
pub const SERVER_RUNNING: &str = "upgrade.server_running";
/// Error id of `--finish` while a tenant is not done.
pub const NOT_FINISHED: &str = "upgrade.not_finished";
/// Error id of `--apply` while a module active in a tenant is not loaded.
pub const MODULES_NOT_READY: &str = "upgrade.modules_not_ready";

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

/// The renamed tables one release keeps (`<table>_moved`, `<table>_moved_<mark>`).
fn moved_tables(have: &BTreeSet<String>) -> Vec<String> {
    have.iter()
        .filter(|t| {
            let Some(i) = t.rfind("_moved") else { return false };
            let (head, rest) = (&t[..i], &t[i + "_moved".len()..]);
            !head.is_empty() && (rest.is_empty() || (rest.starts_with('_') && rest.len() > 1 && rest[1..].chars().all(|c| c.is_ascii_alphanumeric())))
        })
        .cloned()
        .collect()
}

/// The tables of rows a move could not take (`credentials_unmoved`, `generators_unmoved`).
fn unmoved_tables(have: &BTreeSet<String>) -> Vec<String> {
    have.iter().filter(|t| t.ends_with("_unmoved")).cloned().collect()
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
        return count(c, &format!("SELECT count(*) FROM ({}) x WHERE x.t IS NOT NULL AND {}", change_sources(model, have), before_012(have)), &[&tenant]).await;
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

/// Whether a serving instance of the database is live (its heartbeat younger than
/// `I3CM_INSTANCE_ALIVE`): how many.
async fn serving<C: GenericClient>(c: &C, have: &BTreeSet<String>) -> Result<i64> {
    if !have.contains("server_instance") {
        return Ok(0);
    }
    let alive = crate::sync_gate::env_secs("I3CM_INSTANCE_ALIVE", crate::sync_gate::ALIVE_SECS) as f64;
    count(c, "SELECT count(*) FROM server_instance WHERE last_seen > clock_timestamp() - make_interval(secs => $1)", &[&alive]).await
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
/// `reason` (`condition`, `minus`, `module_not_loaded`), `assignments` (live assignments reaching
/// it), `blocks` (it carried a block or a minus right: dropping it gives other profiles more),
/// `afterSync` (`acts_without_condition` when the loaded package defines it without the
/// condition, `replaced` when a sync did so already, `gives_nothing` otherwise),
/// `needsAcceptance` (it blocked, or its assignments act without the condition), `accepted`.
async fn dropped_profiles<C: GenericClient>(c: &C, model: &Model, have: &BTreeSet<String>, migrated: bool, tenant: Uuid) -> Result<Vec<Value>> {
    let assigned: Vec<(String, i64)> = if migrated && have.contains("room_grant") {
        c.query("SELECT profile, count(*) FROM room_grant WHERE tenant_id=$1 GROUP BY profile ORDER BY profile", &[&tenant]).await.map_err(db)?
    } else if have.contains("assignment") {
        c.query("SELECT profile, count(*) FROM assignment WHERE tenant_id=$1 AND valid_to IS NULL GROUP BY profile ORDER BY profile", &[&tenant]).await.map_err(db)?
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
        c.query("SELECT profile, includes FROM profile_include WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect()
    } else {
        vec![]
    };
    let accepted: BTreeSet<String> = if have.contains("upgrade_accept") {
        c.query("SELECT profile FROM upgrade_accept WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| r.get(0)).collect()
    } else {
        BTreeSet::new()
    };
    let replaced: BTreeMap<String, (String, bool)> = if have.contains("profile_replaced") {
        c.query("SELECT profile, reason, blocks FROM profile_replaced WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| (r.get(0), (r.get(1), r.get(2)))).collect()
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
            let more: Vec<String> = includes.iter().filter(|(a, b)| set.contains(a) && !off(a) && !set.contains(b)).map(|(_, b)| b.clone()).collect();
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
    let recorded: BTreeMap<String, Option<String>> =
        c.query("SELECT name, version FROM module_version WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
    Ok(model
        .catalog
        .modules
        .iter()
        .filter(|m| match recorded.get(&m.name) {
            Some(v) if *v != m.version => !matches!(crate::tenant::version_order(v.as_deref(), m.version.as_deref()), Some(std::cmp::Ordering::Greater)),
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
    let hash = crate::schema::schema_hash(&crate::schema::catalog_ddl(model));
    let schema_current = have.contains("schema_state") && count(c, "SELECT count(*) FROM schema_state WHERE hash=$1", &[&hash]).await? > 0;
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
    let legacy_whole = have.contains("object_room") && count(c, "SELECT count(*) FROM object_room WHERE origin='whole' AND valid_to IS NULL", &[]).await? > 0;
    let waiting_tables: Vec<&str> = MOVED_AT_START.iter().filter(|(tb, ty)| have.contains(*tb) && model.type_def(ty).is_some()).map(|(tb, _)| *tb).collect();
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
    for t in moved_tables(&have) {
        let n = count(c, &format!("SELECT count(*) FROM {t}"), &[]).await?;
        old.push(json!({"table": t, "rows": n}));
    }
    if assignments_moved && have.contains("assignment") {
        let n = count(c, "SELECT count(*) FROM assignment", &[]).await?;
        old.push(json!({"table": "assignment", "rows": n}));
    }
    let mut unmoved = Map::new();
    for t in unmoved_tables(&have) {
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
            active.extend(c.query(&format!("SELECT tenant_id, name FROM {t}"), &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))));
        }
    }
    let names: BTreeMap<Uuid, String> = c.query("SELECT id, name FROM tenant", &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
    let loaded: BTreeSet<&str> = model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
    let not_loaded: Vec<Value> = model
        .not_loaded
        .iter()
        .filter(|n| !loaded.contains(n.name.as_str()))
        .map(|n| {
            let mut ts: Vec<&str> = active.iter().filter(|(_, m)| *m == n.name).filter_map(|(t, _)| names.get(t).map(String::as_str)).collect();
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
        let objects = if have.contains("object") { count(c, "SELECT count(*) FROM object WHERE tenant_id=$1", &[id]).await? } else { 0 };
        objects_total += objects;
        let txns = if have.contains("txn") { count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1", &[id]).await? } else { 0 };
        let without_seq = if seq_col { count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[id]).await? } else { txns };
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
        let mut unmoved_here = Map::new();
        for t in unmoved_tables(&have) {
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
        if let Some(k) = &kept {
            for p in k.get("partsWidened").and_then(Value::as_array).into_iter().flatten() {
                if !widened.contains(p) {
                    widened.push(p.clone());
                }
            }
            if let Some(f) = k.get("frozenSkipped").and_then(Value::as_object) {
                frozen = f.clone();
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
            "objectChangeMissing": missing,
            "waitingMove": moves,
            "unmoved": unmoved_here,
            "sync": {"state": sync_state, "syncedAt": synced_at, "held": held},
            "partsWidened": widened,
            "frozenSkipped": frozen,
            "dropped": dropped,
            "seconds": t0.elapsed().as_secs_f64(),
        }));
    }
    let ready = start_pending.is_empty() && done == tenants.len();
    let mut finish_blockers: Vec<String> = vec![];
    if !ready {
        finish_blockers.push("tenants not done".into());
    }
    if instances > 0 {
        finish_blockers.push("a serving instance is live".into());
    }
    Ok(json!({
        "mode": "check",
        "catalog": catalog,
        "schema": {"current": schema_current, "migrations": migrations},
        "startPending": start_pending,
        "servingInstances": instances,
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
        out.push(format!("  module {} not loaded ({}), active in {active} tenant(s)", m["module"].as_str().unwrap_or(""), m["errorId"].as_str().unwrap_or("")));
    }
    for t in &tenants {
        let name = t["tenant"].as_str().unwrap_or("");
        let mut bits: Vec<String> = vec![];
        let steps: Vec<&str> = t["outstanding"].as_array().into_iter().flatten().chain(t["attention"].as_array().into_iter().flatten()).filter_map(Value::as_str).collect();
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
        let u: i64 = t["unmoved"].as_object().map(|m| m.values().filter_map(Value::as_i64).sum()).unwrap_or(0);
        if u > 0 {
            bits.push(format!("{u} row(s) not moved"));
        }
        if let Some(a) = t.get("applied") {
            bits.push(format!("{:.2} s", a["seconds"].as_f64().unwrap_or(0.0)));
        }
        out.push(format!("  {name}: {}{}", t["state"].as_str().unwrap_or(""), if bits.is_empty() { String::new() } else { format!(" ({})", bits.join("; ")) }));
    }
    let old: Vec<String> = r["oldTables"].as_array().into_iter().flatten().filter_map(|t| t["table"].as_str().map(str::to_string)).collect();
    if !old.is_empty() {
        out.push(format!("  kept for one release: {} (removed by --finish)", old.join(", ")));
    }
    if let Some(n) = r["blobs"]["sharedFiles"].as_u64().filter(|n| *n > 0) {
        out.push(format!("  {n} blob file(s) in the shared layout (removed by --finish)"));
    }
    if r["ready"] == json!(true) {
        out.push("  every tenant is done".into());
    }
    out.join("\n")
}

/// Per tenant in a transaction of its own: number the transactions written before `seq` was
/// counted (those first, by their id, then the others in their order), the tenant's clock to
/// the last. Returns how many were numbered anew (0 when every transaction had its number).
async fn renumber<C: GenericClient>(c: &C, tenant: Uuid) -> Result<i64> {
    if count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[&tenant]).await? == 0 {
        return Ok(0);
    }
    c.batch_execute("BEGIN").await.map_err(db)?;
    let res = async {
        // the tenant's write turn: writers of the tenant wait meanwhile (see `session::clock`)
        c.execute("INSERT INTO tenant_clock (tenant_id, seq) VALUES ($1, 0) ON CONFLICT DO NOTHING", &[&tenant]).await.map_err(db)?;
        c.execute("SELECT seq FROM tenant_clock WHERE tenant_id=$1 FOR UPDATE", &[&tenant]).await.map_err(db)?;
        let open = count(c, "SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[&tenant]).await?;
        if open == 0 {
            return Ok(0);
        }
        // out of the way of the unique index first (negative numbers never meet positive ones)
        c.execute("UPDATE txn SET seq = -seq WHERE tenant_id=$1 AND seq IS NOT NULL", &[&tenant]).await.map_err(db)?;
        c.execute(
            "UPDATE txn t SET seq = o.n FROM (SELECT id, row_number() OVER (ORDER BY (seq IS NOT NULL), CASE WHEN seq IS NULL THEN id END, -seq) AS n FROM txn WHERE tenant_id=$1) o \
             WHERE t.tenant_id=$1 AND t.id=o.id",
            &[&tenant],
        )
        .await
        .map_err(db)?;
        c.execute("UPDATE tenant_clock SET seq = (SELECT coalesce(max(seq), 0) FROM txn WHERE tenant_id=$1) WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?;
        Ok::<_, BaseError>(open)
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
    c.batch_execute("BEGIN").await.map_err(db)?;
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

impl Store {
    /// Refuse while a serving instance of the database is live: `--apply` and `--finish` run with
    /// the servers stopped.
    async fn upgrade_alone(&self) -> Result<()> {
        let c = self.client().await?;
        let have = tables(&**c).await?;
        let n = serving(&**c, &have).await?;
        if n > 0 {
            return Err(refused(SERVER_RUNNING, "a server of this database is running").with("instances", n.to_string()).hint("stop every server of the instance first, then run upgrade-012 again"));
        }
        Ok(())
    }

    /// The run with `--apply` on a store that has made the start migration (`Store::connect`):
    /// per tenant (all, or `scope.tenant`) the numbering of old transactions, the history index
    /// for old versions and the module sync if the tenant is not synced for the running catalog
    /// (module code must be loaded for its hooks). Every step finds what an earlier, aborted run
    /// wrote and does only the rest. Returns per tenant what it did and how long it took;
    /// `progress` gets one line per tenant.
    pub async fn upgrade_apply(&self, scope: &Scope, progress: &(dyn Fn(&str) + Sync)) -> Result<Value> {
        self.upgrade_alone().await?;
        let c = self.client().await?;
        let mut list: Vec<(Uuid, String)> = c.query("SELECT id, name FROM tenant ORDER BY name", &[]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
        drop(c);
        if let Some(want) = &scope.tenant {
            list.retain(|(_, n)| n == want);
            if list.is_empty() {
                return Err(BaseError::not_found("tenant.not_found", "no such tenant").with("tenant", want.as_str()));
            }
        }
        let started = Instant::now();
        let mut out = Map::new();
        for (id, name) in list {
            let t0 = Instant::now();
            let c = self.client().await?;
            let s0 = Instant::now();
            let numbered = renumber(&**c, id).await?;
            let seq_secs = s0.elapsed().as_secs_f64();
            let b0 = Instant::now();
            let added = backfill(&**c, &self.model, id).await?;
            let change_secs = b0.elapsed().as_secs_f64();
            let complete: bool = c
                .query_opt("SELECT 1 FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2 AND state IN ('complete','held_modules')", &[&id, &self.gate.catalog])
                .await
                .map_err(db)?
                .is_some();
            drop(c);
            let y0 = Instant::now();
            let sync = if complete {
                json!({"ran": false})
            } else {
                match self.sync_modules(id).await {
                    Ok(s) => json!({"ran": true, "failed": s.failed, "frozenSkipped": s.frozen_skipped, "partsWidened": s.parts_widened, "changes": s.changes.len()}),
                    Err(e) => json!({"ran": true, "error": e}),
                }
            };
            let sync_secs = y0.elapsed().as_secs_f64();
            let secs = t0.elapsed().as_secs_f64();
            progress(&format!(
                "tenant {name}: {numbered} transaction(s) numbered ({seq_secs:.2} s), {added} history row(s) added ({change_secs:.2} s), sync {} ({sync_secs:.2} s); {secs:.2} s",
                if complete { "not needed" } else if sync.get("error").is_some() { "failed" } else { "ran" }
            ));
            out.insert(
                name,
                json!({"seqNumbered": numbered, "seqSeconds": seq_secs, "objectChangeAdded": added, "objectChangeSeconds": change_secs, "sync": sync, "syncSeconds": sync_secs, "seconds": secs}),
            );
        }
        Ok(json!({"tenants": out, "seconds": started.elapsed().as_secs_f64()}))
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

    /// The run with `--finish`: once every tenant is done (`report`, from [`check`] after the
    /// start), the content still held in the database goes to files, every blob a row names gets
    /// the file of its tenant (a link to the shared file), the shared files go, and the tables one
    /// release kept are dropped (what their rows counted in the tenants' blobs taken out first).
    /// Refused while a tenant is not done or a server runs.
    pub async fn upgrade_finish(&self, report: &Value) -> Result<Value> {
        self.upgrade_alone().await?;
        if report["ready"] != json!(true) {
            let open: Vec<String> = report["tenants"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t["state"] != json!("done"))
                .map(|t| format!("{}: {}", t["tenant"].as_str().unwrap_or(""), t["state"].as_str().unwrap_or("")))
                .collect();
            return Err(refused(NOT_FINISHED, "not every tenant is done").with("tenants", open.join("; ")).hint("run upgrade-012 --apply, and --accept-dropped NAME where a tenant needs attention"));
        }
        let mut out = Map::new();
        // content held in the database (an instance that ran without a data directory)
        if let Some(fs) = self.files_opt() {
            let moved = self.migrate_blobs().await?;
            out.insert("movedFromDatabase".into(), json!(moved));
            // every named blob gets the file of its tenant
            let c = self.client().await?;
            let have = tables(&**c).await?;
            let (mut linked, mut missing) = (0u64, vec![]);
            let named = named_blobs(&**c, &have).await?;
            for (t, sha, size) in &named {
                if fs.tenant_blob_path(*t, sha, *size).is_file() {
                    continue;
                }
                let old = fs.blob_path(sha);
                if std::fs::metadata(&old).map(|m| m.is_file() && m.len() as i64 == *size).unwrap_or(false) {
                    fs.link_tenant(&old, *t, sha, *size)?;
                    linked += 1;
                } else {
                    missing.push(json!({"tenant": t, "sha256": sha, "size": size}));
                }
            }
            // the shared files: removed when no named blob of that hash is without its own file
            let keep: BTreeSet<&str> = missing.iter().filter_map(|m| m["sha256"].as_str()).collect();
            let (mut removed, mut bytes) = (0u64, 0u64);
            for (p, sha, n) in shared_blob_files(fs.root()) {
                if keep.contains(sha.as_str()) {
                    continue;
                }
                if std::fs::remove_file(&p).is_ok() {
                    removed += 1;
                    bytes += n;
                }
            }
            out.insert("blobs".into(), json!({"linked": linked, "missing": missing, "sharedRemoved": removed, "sharedBytes": bytes}));
        } else {
            out.insert("blobs".into(), json!("not touched: no data directory given"));
        }
        // the tables one release kept
        let mut c = self.client().await?;
        let have = tables(&**c).await?;
        let mut drop_list = moved_tables(&have);
        let assignments_moved: bool = c.query_one("SELECT EXISTS (SELECT 1 FROM kern_migration WHERE name='assignment-objects')", &[]).await.map_err(db)?.get(0);
        if assignments_moved && have.contains("assignment") {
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
        c.execute("INSERT INTO kern_migration (name) VALUES ('upgrade-012-finish') ON CONFLICT (name) DO UPDATE SET done_at=now()", &[]).await.map_err(db)?;
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_and_unmoved_tables_are_told_apart() {
        let have: BTreeSet<String> =
            ["token_moved", "invitation_moved", "generator_run_moved_1765000000", "credentials_unmoved", "generators_unmoved", "moved", "_moved", "object", "x_moved_"].iter().map(|s| s.to_string()).collect();
        assert_eq!(moved_tables(&have), vec!["generator_run_moved_1765000000", "invitation_moved", "token_moved"]);
        assert_eq!(unmoved_tables(&have), vec!["credentials_unmoved", "generators_unmoved"]);
    }
}

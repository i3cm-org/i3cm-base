//! Backup of tenants: the committed transactions of a tenant in commit order (`txn.seq`), read
//! without writing anything, and the right and scope of the drones that read them. The restore
//! that plays such rows back is in [`crate::restore`].
//!
//! - The right `backup` comes only from the profile `base:backupReader`, assigned in the operator
//!   tenant, at its root, to a drone account, by a person holding `base:operator`
//!   (`grant.reserved` otherwise). The joker `*` never includes it, and it counts only at the
//!   backup routes and for contents named with `tenant`.
//! - What such a drone reads is an object `base:BackupScope` of the operator tenant (in the park
//!   room of `base`, written only through the operator routes): the drone, a list of tenant ids or
//!   `allTenants`. Without a scope it reaches no tenant.
//! - A token of an account holding the right expires within 90 days (`token.ttl_required`).
//!
//! Every table of the schema is named once in [`TABLES`] (in the backup, in this order) or in
//! [`NOT_IN_BACKUP`] (with the reason); the reader and the restore both work from these lists.

use crate::Store;
use crate::context::{Ctx, db};
use crate::hosts::Actor;
use crate::operator::OperatorCaller;
use crate::order::Op;
use i3cm_core::catalog::{Art, Sign};
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// The profile that carries the right `backup`.
pub const BACKUP_PROFILE: &str = "base:backupReader";
/// Largest `maxRows` of one answer of `changes`.
pub const MAX_ROWS: i64 = 100_000;
/// `maxRows` when the caller names none.
pub const DEFAULT_ROWS: i64 = 10_000;
/// Longest lifetime of a token of an account that holds the right `backup`.
pub const TOKEN_DAYS: i64 = 90;

/// The type of a backup reader's scope (objects of the operator tenant).
pub const BACKUP_SCOPE: &str = "base:BackupScope";

/// A numbered transaction of the kernel for writes outside orders (the restore, rows stamped at
/// the start): taken right before the commit, as orders take theirs; returns its id. `c` must be
/// inside a database transaction that also stamps the rows it wrote with the id.
pub(crate) async fn kernel_txn<C: GenericClient>(c: &C, tenant: Uuid, account: Option<Uuid>, function: &str) -> Result<i64> {
    let (txn, seq) = crate::session::clock(c, tenant).await?;
    c.execute(
        "INSERT INTO txn (tenant_id, id, seq, account, module, function) VALUES ($1,$2,$3,$4,'base',$5)",
        &[&tenant, &txn, &seq, &account, &function],
    )
    .await
    .map_err(db)?;
    Ok(txn)
}

/// How the backup finds the rows of a table for a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The head of a transaction (`txn` with its `txn_audit` rows).
    Txn,
    /// Written once when an object is created (`object.created_txn`).
    Object,
    /// One row per object and transaction, never closed (`object_change`).
    Change,
    /// Versioned rows of objects, found through the objects the transaction changed.
    PerObject,
    /// Every type table (`t_*`), at this place in the order, by table name.
    TypeTables,
    /// Every reference table (`r_*`), at this place in the order, by table name.
    RefTables,
    /// Rows that name the transaction that wrote them last (`txn` column); the row as it is now.
    State,
    /// Entries of `purge_log` with their transaction.
    Purge,
}

/// One table of the backup: its name (`t_*`, `r_*` for the generated tables), how its rows are
/// found and the columns that identify a row within the tenant.
pub struct TableSpec {
    pub name: &'static str,
    pub part: Part,
    pub key: &'static [&'static str],
}

/// The tables of the backup in the order their rows come within a transaction (after the head).
pub static TABLES: &[TableSpec] = &[
    TableSpec { name: "txn", part: Part::Txn, key: &["id"] },
    TableSpec { name: "object", part: Part::Object, key: &["id"] },
    TableSpec { name: "object_change", part: Part::Change, key: &["object_id", "txn", "kind"] },
    TableSpec { name: "object_state", part: Part::PerObject, key: &["object_id", "valid_from"] },
    TableSpec { name: "object_type", part: Part::PerObject, key: &["object_id", "type_name", "valid_from"] },
    TableSpec { name: "t_*", part: Part::TypeTables, key: &["object_id", "valid_from"] },
    TableSpec { name: "object_room", part: Part::PerObject, key: &["object_id", "room_id", "origin", "valid_from"] },
    TableSpec { name: "content", part: Part::PerObject, key: &["object_id", "valid_from"] },
    TableSpec { name: "text_part", part: Part::PerObject, key: &["object_id", "text_type", "valid_from"] },
    TableSpec { name: "r_*", part: Part::RefTables, key: &["id", "valid_from"] },
    TableSpec { name: "module_active", part: Part::State, key: &["name"] },
    TableSpec { name: "module_room", part: Part::State, key: &["name"] },
    TableSpec { name: "module_carrier", part: Part::State, key: &["name"] },
    TableSpec { name: "module_version", part: Part::State, key: &["name"] },
    TableSpec { name: "purge_log", part: Part::Purge, key: &["id"] },
];

/// The tables of the schema that are not in the backup, and why.
pub const NOT_IN_BACKUP: &[(&str, &str)] = &[
    ("tenant", "listed by the tenants route; the restore creates the row"),
    ("txn_audit", "carried in the head of its transaction"),
    ("tenant_clock", "derived: the restore sets it to the last seq"),
    ("room_anc", "derived: the restore recomputes it from the placements of rooms"),
    ("room_grant", "derived: the restore recomputes it from the assignments"),
    ("token_hash", "derived: the restore rebuilds it from the tokens and invitations"),
    ("person_room", "derived: the restore finds each person's own room by the assignment of base:self"),
    ("object_hidden", "derived: the restore replays the lines hide and unhide of the audit trail"),
    ("room_protect", "derived: the restore replays the lines protect and unprotect of the audit trail"),
    (
        "rules_deferred",
        "derived: objects a placement rule passed over at a protected room; the next write of such an object or a rules run decides again",
    ),
    ("search_doc", "derived: the search index, built anew"),
    ("search_state", "derived: the progress of building the search index"),
    ("assignment", "former table: its rows were moved into objects base:Assignment"),
    ("token_moved", "former table: its rows were moved into objects base:Token"),
    ("invitation_moved", "former table: its rows were moved into objects base:Invitation"),
    ("credentials_unmoved", "former tokens and invitations that could not be moved into objects; kept for the operator"),
    ("profile", "derived: the module sync writes it from the catalog"),
    ("profile_right", "derived: the module sync writes it from the catalog"),
    ("profile_include", "derived: the module sync writes it from the catalog"),
    ("tenant_blob", "derived: counted by the content rows the restore writes"),
    ("tenant_sync", "derived: the module sync after the restore records it"),
    ("module_held", "volatile: state of a module sync"),
    ("generator", "former table: its rows are moved into objects base:Generator"),
    ("generator_template", "former table: its rows are moved into objects base:GeneratorTemplate"),
    ("generator_run", "former table: runs are versions of their base:Generator"),
    ("generator_notice", "former table: notices are versions of their base:Generator"),
    ("generator_moved", "former table: its rows were moved into objects base:Generator"),
    ("generator_template_moved", "former table: its rows were moved into objects base:GeneratorTemplate"),
    ("generator_run_moved", "former table: runs were moved into versions of their base:Generator"),
    ("generator_notice_moved", "former table: notices were moved into versions of their base:Generator"),
    ("generators_unmoved", "former generators that could not be moved into objects; kept for the operator"),
    ("profile_replaced", "upgrade-012: what a module sync of this instance reported"),
    ("upgrade_accept", "upgrade-012: what the operator accepted on this instance"),
    ("lease", "volatile: locks"),
    ("tx", "volatile: explicit transactions; what they write is in the backup once they end"),
    ("tx_object", "volatile: what an open transaction wrote, for its end"),
    ("tx_call", "volatile: the requests of explicit transactions"),
    ("lease_break", "no longer written; breaks are transactions"),
    ("wopi_session", "volatile: office sessions"),
    ("wopi_buffer", "volatile: office autosaves"),
    ("upload", "volatile: uploads"),
    ("upload_part", "volatile: uploads"),
    ("upload_session", "volatile: uploads"),
    ("pickup", "volatile: tickets"),
    ("idempotency", "volatile: answers of repeated requests"),
    ("token_use", "volatile: when a token was last used"),
    ("invitation_attempt", "volatile: redemption attempts after an agent invitation was used"),
    ("filter_event", "volatile: events for drones, which start anew after a restore"),
    ("filter_event_pruned", "volatile: events for drones"),
    ("filter_event_gone", "volatile: events for drones"),
    ("drone_error", "volatile: errors reported by drones"),
    (
        "failure_attempt",
        "volatile: attempts of processing work under the limit; after a restore the work is tried anew (failures that reached the limit are objects)",
    ),
    ("schedule_run", "volatile: runs of schedules"),
    ("install_request", "volatile: installs waiting for the controller of a host"),
    ("bridge_token", "instance: tokens the bridge issued, per deployment"),
    ("host_renewal", "instance: renewals of a controller's token"),
    ("host_state", "instance: lock and report of a host's controller"),
    ("host_generation", "instance: generation of the desired state of the hosts"),
    ("registry_source", "instance: list versions of the catalog's sources"),
    ("restore_pending", "state of a restore on this instance: contents still to load"),
    ("blob", "instance: contents of earlier versions, read through the content route"),
    ("kern_migration", "instance"),
    ("schema_state", "instance"),
    ("module_install", "instance"),
    ("module_install_history", "instance"),
    ("server_instance", "instance"),
    ("instance_secret", "instance"),
];

/// The entry of a table in [`TABLES`] (type and reference tables by their prefix).
pub fn spec_of(table: &str) -> Option<&'static TableSpec> {
    TABLES.iter().find(|s| s.name == table).or_else(|| {
        let prefix = if table.starts_with("t_") {
            "t_*"
        } else if table.starts_with("r_") {
            "r_*"
        } else {
            return None;
        };
        TABLES.iter().find(|s| s.name == prefix)
    })
}

/// The place of a table in the order of [`TABLES`].
pub fn rank_of(table: &str) -> usize {
    spec_of(table).and_then(|s| TABLES.iter().position(|x| x.name == s.name)).unwrap_or(usize::MAX)
}

/// A column name as it appears in the rows of the backup: `object_id` → `objectId`;
/// attribute names (`lastName`) stay as they are.
pub fn camel(col: &str) -> String {
    let mut out = String::with_capacity(col.len());
    let mut up = false;
    for ch in col.chars() {
        if ch == '_' && !out.is_empty() {
            up = true;
        } else if up {
            out.extend(ch.to_uppercase());
            up = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn quote(c: &str) -> String {
    format!("\"{}\"", c.replace('"', "\"\""))
}

/// SQL for a JSON object of the columns of `alias` (camel case names); `null` columns are given
/// as null. `jsonb_build_object` takes at most 100 arguments: longer rows are joined with `||`.
fn obj(alias: &str, cols: &[String], skip: &[&str], null: &[&str]) -> String {
    let pairs: Vec<String> = cols
        .iter()
        .filter(|c| !skip.contains(&c.as_str()))
        .map(|c| {
            let k = camel(c).replace('\'', "''");
            if null.contains(&c.as_str()) { format!("'{k}', NULL") } else { format!("'{k}', {alias}.{}", quote(c)) }
        })
        .collect();
    if pairs.is_empty() {
        return "'{}'::jsonb".to_string();
    }
    pairs.chunks(40).map(|ch| format!("jsonb_build_object({})", ch.join(", "))).collect::<Vec<_>>().join(" || ")
}

/// The columns of every table of the schema, in table order.
pub(crate) async fn columns<C: GenericClient>(c: &C) -> Result<HashMap<String, Vec<String>>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for r in c.query("SELECT table_name::text, column_name::text FROM information_schema.columns WHERE table_schema = current_schema() ORDER BY table_name, ordinal_position", &[]).await.map_err(db)? {
        out.entry(r.get(0)).or_default().push(r.get(1));
    }
    Ok(out)
}

/// What a caller with the right `backup` reaches.
#[derive(Debug, Clone, Default)]
pub struct BackupScope {
    pub all: bool,
    pub tenants: BTreeSet<Uuid>,
}

impl BackupScope {
    pub fn covers(&self, tenant: Uuid) -> bool {
        self.all || self.tenants.contains(&tenant)
    }

    /// Whether it reaches no tenant (an ended scope).
    pub fn is_empty(&self) -> bool {
        !self.all && self.tenants.is_empty()
    }
}

/// Rows fetched from the database at a time while `changes` streams.
const CHUNK: i32 = 500;

/// The query behind `changes`: every row of the transactions with `seq` in `($2, $3]` of tenant
/// `$1` as (seq, rank, table, key, op order, op, row, download), in the order of the answer:
/// by `seq`, then the order of [`TABLES`], the table name, the key, `closed` before `opened`.
/// Type and reference tables are taken from the schema, so none is missed. No list of ids is
/// sent: the transactions and the objects they changed are joined in the database.
fn changes_sql(cols: &HashMap<String, Vec<String>>) -> String {
    let none = Vec::new();
    let cols_of = |t: &str| cols.get(t).unwrap_or(&none);
    let lit = |t: &str| format!("'{}'::text", t.replace('\'', "''"));
    let mut parts = vec![format!(
        "SELECT r.seq, 0, 'txn'::text, NULL::jsonb, 0, 'head'::text, ({} || jsonb_build_object('audit', coalesce((SELECT jsonb_agg({} ORDER BY a.seq) FROM txn_audit a WHERE a.tenant_id=t.tenant_id AND a.txn=t.id), '[]'::jsonb)))::text, NULL::text \
         FROM txn t JOIN r ON r.id=t.id WHERE t.tenant_id=$1",
        obj("t", cols_of("txn"), &["tenant_id"], &[]),
        obj("a", cols_of("txn_audit"), &["tenant_id", "txn"], &[]),
    )];
    for (rank, spec) in TABLES.iter().enumerate() {
        let tables: Vec<String> = match spec.part {
            Part::Txn => continue,
            // every type and reference table of the schema (an object has rows in the tables of
            // its supertypes too; names longer than the database allows are found as it cut them)
            Part::TypeTables | Part::RefTables => {
                let set: BTreeSet<String> = cols.keys().filter(|t| spec_of(t).is_some_and(|s| s.part == spec.part)).cloned().collect();
                set.into_iter().collect()
            }
            _ => vec![spec.name.to_string()],
        };
        for table in tables {
            let tc = cols_of(&table);
            if tc.is_empty() {
                continue;
            }
            let has_to = tc.iter().any(|c| c == "valid_to");
            let key = obj("x", &spec.key.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &[], &[]);
            // `last_txn` changes after the object's creation: the restore derives it
            // the marks of explicit transactions are empty on every row a committed `seq` names
            let skip: &[&str] = if table == "object" { &["tenant_id", "last_txn"] } else { &["tenant_id", "pending_tx", "closing_tx"] };
            let full = obj("x", tc, skip, if has_to { &["valid_to"] } else { &[] });
            let (t, q) = (lit(&table), quote(&table));
            match spec.part {
                Part::Txn => {}
                Part::Object | Part::Change | Part::State | Part::Purge => {
                    let (col, op) = match spec.part {
                        Part::Object => ("created_txn", "'object'::text".to_string()),
                        Part::Change => ("txn", "'opened'::text".to_string()),
                        Part::State => ("txn", "'state'::text".to_string()),
                        _ => ("txn", "CASE WHEN x.kind='redact' THEN 'redacted' ELSE 'purged' END".to_string()),
                    };
                    // a redaction that replaced the content links its replacement: the redaction
                    // rewrote every version in place, so the newest version up to the redaction
                    // names the replacement (never the bytes before it); no link without one
                    let download = if spec.part == Part::Purge {
                        "CASE WHEN x.kind='redact' AND (x.summary->'values') ? 'content' THEN \
                         (SELECT '/v1/objects/' || x.target || '/content?at=' || max(c.valid_from) || '&tenant=' || x.tenant_id \
                          FROM content c WHERE c.tenant_id=x.tenant_id AND c.object_id=x.target::uuid AND c.valid_from <= x.txn) END"
                    } else {
                        "NULL::text"
                    };
                    parts.push(format!("SELECT r.seq, {rank}, {t}, {key}, 1, {op}, ({full})::text, {download} FROM {q} x JOIN r ON r.id=x.{col} WHERE x.tenant_id=$1"));
                }
                Part::PerObject | Part::TypeTables | Part::RefTables => {
                    // a row of an object counts for the transactions that changed the object
                    let per_object = matches!(spec.part, Part::PerObject | Part::TypeTables);
                    let by = |col: &str| {
                        if per_object {
                            format!("JOIN p ON p.object_id=x.object_id AND p.txn=x.{col} JOIN r ON r.id=x.{col}")
                        } else {
                            format!("JOIN r ON r.id=x.{col}")
                        }
                    };
                    let download = if table == "content" {
                        "'/v1/objects/' || x.object_id || '/content?at=' || x.valid_from || '&tenant=' || x.tenant_id"
                    } else {
                        "NULL::text"
                    };
                    parts.push(format!("SELECT r.seq, {rank}, {t}, {key}, 1, 'opened'::text, ({full})::text, {download} FROM {q} x {} WHERE x.tenant_id=$1", by("valid_from")));
                    if has_to {
                        parts.push(format!("SELECT r.seq, {rank}, {t}, {key}, 0, 'closed'::text, ({key})::text, NULL::text FROM {q} x {} WHERE x.tenant_id=$1", by("valid_to")));
                    }
                }
            }
        }
    }
    format!(
        "WITH r AS MATERIALIZED (SELECT id, seq FROM txn WHERE tenant_id=$1 AND seq > $2 AND seq <= $3), \
         p AS MATERIALIZED (SELECT c.object_id, c.txn FROM object_change c JOIN r ON r.id=c.txn WHERE c.tenant_id=$1 \
           UNION SELECT o.id, o.created_txn FROM object o JOIN r ON r.id=o.created_txn WHERE o.tenant_id=$1) \
         {} ORDER BY 1, 2, 3, 4, 5",
        parts.join(" UNION ALL ")
    )
}

fn line(seq: i64, table: &str, op: &str, row: &str, download: Option<String>) -> String {
    let table = serde_json::to_string(table).unwrap_or_default();
    match download {
        Some(d) => format!(
            "{{\"seq\":{seq},\"table\":{table},\"op\":\"{op}\",\"row\":{row},\"download\":{}}}",
            serde_json::to_string(&d).unwrap_or_default()
        ),
        None => format!("{{\"seq\":{seq},\"table\":{table},\"op\":\"{op}\",\"row\":{row}}}"),
    }
}

fn unknown_tenant() -> BaseError {
    BaseError::not_found("backup.tenant_unknown", "no such tenant in the scope of this backup")
        .hint("use an id from GET /v1/backup/tenants")
}

/// Whether `account` holds `base:backupReader` in `tenant` (a live assignment to the account).
async fn holds_backup<C: GenericClient>(c: &C, tenant: Uuid, account: Uuid) -> Result<bool> {
    Ok(c.query_opt(
        "SELECT 1 FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile=$3 LIMIT 1",
        &[&tenant, &account, &BACKUP_PROFILE],
    )
    .await
    .map_err(db)?
    .is_some())
}

/// Refuse a token for an account that holds the right `backup` unless it expires within
/// [`TOKEN_DAYS`] (5 minutes of margin for the time a write waits). Called for every new token
/// and every later expiry ([`crate::credentials::CredWrite::create`], `set`).
pub(crate) async fn check_backup_ttl<C: GenericClient>(
    c: &C,
    tenant: Uuid,
    account: Uuid,
    expires: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<()> {
    let limit = chrono::Utc::now() + chrono::Duration::days(TOKEN_DAYS) + chrono::Duration::minutes(5);
    if expires.is_some_and(|e| e <= limit) {
        return Ok(());
    }
    // a new token and the assignment of the profile take turns per account (each checks the other)
    c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-backup-account:' || ($1::uuid)::text, 0))", &[&account])
        .await
        .map_err(db)?;
    if holds_backup(c, tenant, account).await? {
        return Err(ttl_required());
    }
    Ok(())
}

fn ttl_required() -> BaseError {
    BaseError::conflict("token.ttl_required", "an account with the right to read backups only gets tokens that expire within 90 days")
        .with("maxDays", TOKEN_DAYS)
}

/// Refuse the right `backup` for an account that holds a valid token without expiry or with a
/// longer lifetime than [`TOKEN_DAYS`].
pub(crate) async fn check_backup_tokens<C: GenericClient>(c: &C, tenant: Uuid, account: Uuid) -> Result<()> {
    // a new token and the assignment of the profile take turns per account (each checks the other)
    c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-backup-account:' || ($1::uuid)::text, 0))", &[&account])
        .await
        .map_err(db)?;
    let n: i64 = c
        .query_one(
            &format!(
                "SELECT count(*) FROM {} t WHERE t.tenant_id=$1 AND t.account=$2 AND t.revoked_at IS NULL \
                 AND (t.expires_at IS NULL OR t.expires_at > now() + make_interval(days => $3::int) + interval '5 minutes')",
                crate::credentials::TOKENS
            ),
            &[&tenant, &account, &(TOKEN_DAYS as i32)],
        )
        .await
        .map_err(db)?
        .get(0);
    if n > 0 {
        return Err(
            ttl_required().hint("revoke the account's tokens without expiry or with a longer lifetime, then assign the profile again")
        );
    }
    Ok(())
}

/// `base:backupReader` assigned where it may not be: outside the operator tenant, away from its
/// root, by someone without `base:operator`, or to an account that is no drone.
pub(crate) fn reserved_error(room: Uuid, reason: &str) -> BaseError {
    BaseError::not_found(
        "grant.reserved",
        "base:backupReader is assigned only in the operator tenant, at its root, to a drone account, by a person who holds base:operator",
    )
    .with("profile", BACKUP_PROFILE)
    .with("room", room.to_string())
    .with("reason", reason)
}

fn right_required() -> BaseError {
    BaseError::new(ErrorKind::Forbidden, "backup.right_required", "only an account with the right to read backups may use this route")
}

fn bad_scope(d: &str) -> BaseError {
    BaseError::invalid("backup.bad_scope", d).hint("send {\"tenants\": [<tenant id>, …]} or {\"allTenants\": true}")
}

/// A scope as stored: the tenants (ids as text) and `allTenants`.
fn scope_of(v: &Value) -> BackupScope {
    let tenants = v
        .get("tenants")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).filter_map(|t| Uuid::parse_str(t).ok()).collect())
        .unwrap_or_default();
    BackupScope { all: v.get("allTenants").and_then(Value::as_bool).unwrap_or(false), tenants }
}

impl Store {
    /// Whether the caller holds the right `backup`, and the tenants it reaches. The one place
    /// this right is checked: a plus right `backup` at the root room of the operator tenant,
    /// held by the account itself (`base:backupReader`; never through the guardian role or the
    /// joker `*`), and the scope object of the account.
    pub async fn backup_right(&self, ctx: &Ctx) -> Result<BackupScope> {
        let holds = ctx.operator
            && ctx
                .subject
                .rights
                .get(&ctx.me())
                .is_some_and(|rs| rs.iter().any(|r| r.sign == Sign::Plus && r.room == ctx.root && r.arts.contains(&Art::Backup)));
        if !holds {
            return Err(right_required());
        }
        let c = self.client().await?;
        // the right counts only from base:backupReader itself, assigned at the root: a module
        // profile naming the art `backup`, or one that includes the profile, gives nothing
        let from_profile = c
            .query_opt(
                "SELECT 1 FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile=$3 AND room_id=$4 LIMIT 1",
                &[&ctx.tenant, &ctx.me(), &BACKUP_PROFILE, &ctx.root],
            )
            .await
            .map_err(db)?
            .is_some();
        if !from_profile {
            return Err(right_required());
        }
        let rows = self.live_rows(&**c, ctx.tenant, BACKUP_SCOPE, "x.\"drone\"=$2", &[&ctx.me().to_string()]).await?;
        Ok(rows.first().map(|(_, v)| scope_of(v)).unwrap_or_default())
    }

    /// The scopes of the instance's backup readers: per object its id, the drone, the tenants and
    /// `allTenants` (operator routes).
    pub async fn operator_backup_scopes(&self) -> Result<Vec<Value>> {
        let (tenant, _) = self.op_tenant().await?;
        let c = self.client().await?;
        Ok(self
            .live_rows(&**c, tenant, BACKUP_SCOPE, "true", &[])
            .await?
            .into_iter()
            .filter(|(_, v)| !scope_of(v).is_empty())
            .map(|(id, v)| scope_view(id, &v))
            .collect())
    }

    /// The scope of drone `drone` (operator routes); `backup.no_scope` without one.
    pub async fn operator_backup_scope(&self, drone: &str) -> Result<Value> {
        let (tenant, _) = self.op_tenant().await?;
        let c = self.client().await?;
        // stored as the canonical form of the id
        let key = Uuid::parse_str(drone).map(|d| d.to_string()).unwrap_or_else(|_| drone.to_string());
        self.live_rows(&**c, tenant, BACKUP_SCOPE, "x.\"drone\"=$2", &[&key])
            .await?
            .first()
            .filter(|(_, v)| !scope_of(v).is_empty())
            .map(|(id, v)| scope_view(*id, v))
            .ok_or_else(|| no_scope(drone))
    }

    /// Set (`Some`: the body `{"tenants": [...]}` or `{"allTenants": true}`) or end (`None`) the
    /// scope of the drone account `drone` of the operator tenant (operator routes): the object
    /// `base:BackupScope` is created, changed or deleted in an order of the kernel. Audited in
    /// the operator tenant (the caller) and, as granted or ended, in every tenant the drone gains
    /// or loses (`operator:<login>`); a line that cannot be written there is a warning.
    pub async fn operator_set_backup_scope(
        &self,
        caller: &OperatorCaller,
        drone: &str,
        body: Option<&Map<String, Value>>,
    ) -> Result<Value> {
        let (tenant, root) = self.op_tenant().await?;
        let drone_id = Uuid::parse_str(drone).map_err(|_| {
            BaseError::invalid("backup.not_a_drone", "a backup scope belongs to a drone account of the operator tenant")
                .with("drone", drone.to_string())
        })?;
        let scope = match body {
            None => None,
            Some(b) => {
                if b.keys().any(|k| k != "tenants" && k != "allTenants") {
                    return Err(bad_scope("the body has tenants or allTenants, nothing else"));
                }
                let all = match b.get("allTenants") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(x)) => *x,
                    Some(_) => return Err(bad_scope("allTenants is true or false")),
                };
                let tenants: Vec<Uuid> = match b.get("tenants") {
                    None | Some(Value::Null) => vec![],
                    Some(Value::Array(a)) => a
                        .iter()
                        .map(|x| x.as_str().and_then(|x| Uuid::parse_str(x).ok()))
                        .collect::<Option<Vec<_>>>()
                        .ok_or_else(|| bad_scope("tenants is a list of tenant ids"))?,
                    Some(_) => return Err(bad_scope("tenants is a list of tenant ids")),
                };
                if all && !tenants.is_empty() {
                    return Err(bad_scope("allTenants covers every tenant: send no list with it"));
                }
                if !all && tenants.is_empty() {
                    return Err(bad_scope("a scope names tenants or allTenants; end it with DELETE"));
                }
                Some((tenants.into_iter().collect::<BTreeSet<Uuid>>(), all))
            }
        };
        let actor = Actor::Operator(caller);
        let mut w = self.op_begin(tenant, root, &actor).await?;
        // one scope per drone, also when two requests come at once
        w.sess
            .client()
            .execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-backup-scope:' || ($1::uuid)::text, 0))", &[&drone_id])
            .await
            .map_err(db)?;
        let set = crate::read::types_of(w.sess.client(), tenant, drone_id, None).await?;
        if !self.model.set_is_a(set.keys(), "base:DroneAccount") {
            return Err(BaseError::invalid("backup.not_a_drone", "a backup scope belongs to a drone account of the operator tenant")
                .with("drone", drone.to_string()));
        }
        // an ended scope stays as an object without tenants (the drone is unique among the
        // objects, deleted ones included), and a new scope changes it
        let old =
            self.live_rows(w.sess.client(), tenant, BACKUP_SCOPE, "x.\"drone\"=$2", &[&drone_id.to_string()]).await?.into_iter().next();
        if scope.is_none() && old.as_ref().is_none_or(|(_, v)| scope_of(v).is_empty()) {
            return Err(no_scope(drone));
        }
        // only tenants of this instance
        if let Some((ts, false)) = &scope {
            let list: Vec<Uuid> = ts.iter().copied().collect();
            let unknown: Vec<Uuid> = w
                .sess
                .client()
                .query_one("SELECT array(SELECT unnest($1::uuid[]) EXCEPT SELECT id FROM tenant)", &[&list])
                .await
                .map_err(db)?
                .get(0);
            if !unknown.is_empty() {
                return Err(unknown_tenant().with("tenants", unknown.iter().map(Uuid::to_string).collect::<Vec<_>>()));
            }
        }
        let all_now = || async { all_tenants(self).await };
        let old_set: BTreeSet<Uuid> = match old.as_ref().map(|(_, v)| scope_of(v)) {
            Some(s) if s.all => all_now().await?,
            Some(s) => s.tenants,
            None => BTreeSet::new(),
        };
        let new_set: BTreeSet<Uuid> = match &scope {
            Some((_, true)) => all_now().await?,
            Some((ts, false)) => ts.clone(),
            None => BTreeSet::new(),
        };
        let (action, id) = match (&scope, &old) {
            (Some((ts, all)), None) => {
                let park = self.base_park(w.sess.client(), tenant).await?;
                let mut v = Map::new();
                v.insert("drone".into(), json!(drone_id.to_string()));
                v.insert("tenants".into(), json!(ts.iter().map(Uuid::to_string).collect::<Vec<_>>()));
                v.insert("allTenants".into(), json!(all));
                let id = w
                    .sess
                    .apply(
                        self,
                        &mut w.ctx,
                        &Op::Create {
                            local: None,
                            room: Some(park.to_string()),
                            types: [(BACKUP_SCOPE.to_string(), v)].into(),
                            same_rooms_as: None,
                            same_whole_as: None,
                        },
                    )
                    .await?
                    .ok_or_else(|| BaseError::internal("backup scope not created"))?;
                ("backup.scope_set", id)
            }
            (Some((ts, all)), Some((id, _))) => {
                let mut v = Map::new();
                v.insert("tenants".into(), json!(ts.iter().map(Uuid::to_string).collect::<Vec<_>>()));
                v.insert("allTenants".into(), json!(all));
                w.sess.apply(self, &mut w.ctx, &Op::Update { id: id.to_string(), types: [(BACKUP_SCOPE.to_string(), v)].into() }).await?;
                ("backup.scope_set", *id)
            }
            (None, Some((id, _))) => {
                let mut v = Map::new();
                v.insert("tenants".into(), json!([]));
                v.insert("allTenants".into(), json!(false));
                w.sess.apply(self, &mut w.ctx, &Op::Update { id: id.to_string(), types: [(BACKUP_SCOPE.to_string(), v)].into() }).await?;
                ("backup.scope_ended", *id)
            }
            (None, None) => unreachable!("checked above"),
        };
        let target = json!({"drone": drone_id, "scope": scope.as_ref().map(|(t, a)| json!({"tenants": t, "allTenants": a}))}).to_string();
        self.op_end(w, &actor, action, &target).await?;
        let (granted, ended): (Vec<Uuid>, Vec<Uuid>) =
            (new_set.difference(&old_set).copied().collect(), old_set.difference(&new_set).copied().collect());
        // the scope is changed: a line that cannot be written is a warning in the answer, not an
        // error (a tenant removed meanwhile gets none); the operator tenant has its line already
        let who = caller.actor();
        let line = format!("drone {drone_id} of the operator tenant ({who})");
        let mut warnings = vec![];
        for (list, act) in [(&granted, "backup.scope_granted"), (&ended, "backup.scope_ended")] {
            // tenants purged meanwhile get no line (they reach nothing)
            let live: Vec<Uuid> =
                self.client().await?.query_one("SELECT array(SELECT id FROM tenant WHERE id = ANY($1))", &[list]).await.map_err(db)?.get(0);
            for t in list.iter().filter(|t| **t != tenant && live.contains(t)) {
                if let Err(e) = self.audit_line(*t, "backup-scope", act, &line, &who).await {
                    warnings.push(json!({"tenant": t, "action": act, "error": e}));
                }
            }
        }
        let scope_now = if scope.is_some() { self.operator_backup_scope(drone).await? } else { Value::Null };
        let mut out = json!({"id": id, "drone": drone_id, "scope": scope_now, "granted": granted, "ended": ended});
        if !warnings.is_empty() {
            out["warnings"] = json!(warnings);
        }
        Ok(out)
    }

    /// A transaction of its own in `tenant` with one line in its audit (acts of the operator
    /// that concern the tenant), written by the kernel's function `function`.
    pub(crate) async fn audit_line(&self, tenant: Uuid, function: &str, action: &str, target: &str, who: &str) -> Result<()> {
        let _turn = self.write_turn(tenant).await;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        // a tenant that is gone gets no line (no clock, no transaction for nobody)
        if tx.query_opt("SELECT 1 FROM tenant WHERE id=$1 FOR SHARE", &[&tenant]).await.map_err(db)?.is_none() {
            return Err(unknown_tenant());
        }
        let (txn, seq) = crate::session::clock(&*tx, tenant).await?;
        tx.execute(
            "INSERT INTO txn (tenant_id, id, seq, module, function, tool) VALUES ($1,$2,$3,'base',$4,$5)",
            &[&tenant, &txn, &seq, &function, &who],
        )
        .await
        .map_err(db)?;
        tx.execute(
            "INSERT INTO txn_audit (tenant_id, txn, seq, depth, module, function, identity, action, target) VALUES ($1,$2,1,0,'base',$3,$4,$5,$6)",
            &[&tenant, &txn, &function, &Uuid::nil(), &action, &target],
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// A new or restored tenant is in the scope of every drone with `allTenants`, and of every
    /// scope that names its id: one audit line each.
    pub(crate) async fn note_backup_scopes(&self, tenant: Uuid) -> Result<()> {
        let Ok((op, _)) = self.op_tenant().await else { return Ok(()) };
        if op == tenant {
            return Ok(());
        }
        let rows = {
            let c = self.client().await?;
            self.live_rows(&**c, op, BACKUP_SCOPE, "true", &[]).await?
        };
        // every scope that reaches the tenant: allTenants, or its id in the list (a tenant
        // restored under its id rejoins the scopes that still name it)
        for (_, v) in rows {
            let sc = scope_of(&v);
            if !sc.covers(tenant) {
                continue;
            }
            let drone = v.get("drone").and_then(Value::as_str).unwrap_or_default().to_string();
            let how = if sc.all { "all tenants" } else { "named in its scope" };
            self.audit_line(
                tenant,
                "backup-scope",
                "backup.scope_granted",
                &format!("drone {drone} of the operator tenant ({how})"),
                "kernel",
            )
            .await?;
        }
        Ok(())
    }

    /// Every tenant of the instance (id, name, root room, creation, highest `seq` and its commit
    /// time, the life id that changes when the tenant is created or restored anew, whether it
    /// waits for the contents of a restore) and the tenants purged for good (from `purge_log`,
    /// once each, and not while a tenant of the same id lives again).
    pub async fn backup_tenants(&self) -> Result<Vec<Value>> {
        let c = self.client().await?;
        let mut out = vec![];
        for r in c
            .query(
                "SELECT t.id, t.name, t.root_room, t.created_at, t.development, t.time_zone, coalesce(k.seq, 0), EXISTS (SELECT 1 FROM restore_pending p WHERE p.tenant_id=t.id), \
                 t.life_id, (SELECT x.at FROM txn x WHERE x.tenant_id=t.id AND x.seq=k.seq), t.development_since, t.operator \
                 FROM tenant t LEFT JOIN tenant_clock k ON k.tenant_id=t.id ORDER BY t.name",
                &[],
            )
            .await
            .map_err(db)?
        {
            let mut v = json!({
                "id": r.get::<_, Uuid>(0), "name": r.get::<_, String>(1), "rootRoom": r.get::<_, Option<Uuid>>(2),
                "createdAt": r.get::<_, chrono::DateTime<chrono::Utc>>(3), "development": r.get::<_, bool>(4),
                "timeZone": r.get::<_, Option<String>>(5), "seq": r.get::<_, i64>(6),
                "lastSeqAt": r.get::<_, Option<chrono::DateTime<chrono::Utc>>>(9), "lifeId": r.get::<_, Uuid>(8),
                "developmentSince": r.get::<_, Option<chrono::DateTime<chrono::Utc>>>(10), "operator": r.get::<_, bool>(11),
            });
            if r.get::<_, bool>(7) {
                v["contentsPending"] = json!(true);
            }
            out.push(v);
        }
        for r in c.query("SELECT * FROM (SELECT DISTINCT ON (p.tenant_id) p.tenant_id, p.target, p.at FROM purge_log p WHERE p.kind='tenant' AND NOT EXISTS (SELECT 1 FROM tenant t WHERE t.id=p.tenant_id) ORDER BY p.tenant_id, p.at DESC, p.id DESC) x ORDER BY at, tenant_id", &[]).await.map_err(db)? {
            out.push(json!({"id": r.get::<_, Uuid>(0), "name": r.get::<_, String>(1), "purged": true, "purgedAt": r.get::<_, chrono::DateTime<chrono::Utc>>(2)}));
        }
        Ok(out)
    }

    /// The rows of the transactions of `tenant` after `after`, in `seq` order, whole
    /// transactions only: the answer ends after the first transaction with which `max_rows` is
    /// reached, followed by the end line. Streamed: a task reads one snapshot and sends the lines
    /// as it goes; the first item is `Ok("")` once the request was found valid, or the error.
    /// An error later ends the stream without the end line. Reads only, writes nothing.
    pub async fn backup_changes(&self, tenant: Uuid, after: i64, max_rows: i64) -> Result<tokio::sync::mpsc::Receiver<Result<String>>> {
        if !(1..=MAX_ROWS).contains(&max_rows) {
            return Err(BaseError::invalid("backup.max_rows_invalid", "maxRows must lie between 1 and 100000")
                .with("maxRows", max_rows)
                .with("max", MAX_ROWS));
        }
        let (send, mut recv) = tokio::sync::mpsc::channel::<Result<String>>(256);
        let store = self.clone();
        tokio::spawn(async move {
            if let Err(e) = store.changes_into(tenant, after, max_rows, &send).await {
                let _ = send.send(Err(e)).await;
            }
        });
        match recv.recv().await {
            Some(Ok(_)) => Ok(recv),
            Some(Err(e)) => Err(e),
            None => Err(BaseError::internal("the reading of changes ended early")),
        }
    }

    async fn changes_into(&self, tenant: Uuid, after: i64, max_rows: i64, send: &tokio::sync::mpsc::Sender<Result<String>>) -> Result<()> {
        let mut c = self.client().await?;
        let tx = c
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await
            .map_err(db)?;
        let highest: i64 = tx
            .query_opt("SELECT coalesce(k.seq, 0) FROM tenant t LEFT JOIN tenant_clock k ON k.tenant_id=t.id WHERE t.id=$1", &[&tenant])
            .await
            .map_err(db)?
            .ok_or_else(unknown_tenant)?
            .get(0);
        if after < 0 || after > highest {
            return Err(BaseError::invalid("backup.after_invalid", "after lies beyond the last transaction of the tenant")
                .with("after", after)
                .with("seq", highest));
        }
        // the caller went away: stop reading
        let gone = || BaseError::internal("the reader of changes went away");
        send.send(Ok(String::new())).await.map_err(|_| gone())?;
        let cols = columns(&*tx).await?;
        let stmt = tx.prepare(&changes_sql(&cols)).await.map_err(db)?;
        // whole transactions: the answer ends with the transaction in which `max_rows` is
        // reached. Memory stays bounded whatever the size of a transaction: the rows of a range
        // of transactions come ordered from one portal, CHUNK rows at a time.
        let mut seq = after;
        let mut rows: i64 = 0;
        let mut span: i64 = 16;
        'all: while seq < highest {
            let hi = (seq + span).min(highest);
            let portal = tx.bind(&stmt, &[&tenant, &seq, &hi]).await.map_err(db)?;
            let mut current = seq;
            loop {
                let chunk = tx.query_portal(&portal, CHUNK).await.map_err(db)?;
                let n = chunk.len();
                for r in chunk {
                    let s: i64 = r.get(0);
                    if s != current {
                        // the transaction before is complete
                        if rows >= max_rows {
                            seq = current;
                            break 'all;
                        }
                        current = s;
                    }
                    let (table, op, row, download): (String, String, String, Option<String>) = (r.get(2), r.get(5), r.get(6), r.get(7));
                    let text = if op == "head" { format!("{{\"seq\":{s},\"txn\":{row}}}") } else { line(s, &table, &op, &row, download) };
                    rows += 1;
                    send.send(Ok(text)).await.map_err(|_| gone())?;
                }
                if (n as i32) < CHUNK {
                    break;
                }
            }
            seq = hi;
            if rows >= max_rows {
                break;
            }
            span = (span * 2).min(1024);
        }
        tx.commit().await.map_err(db)?;
        let _ = send.send(Ok(json!({"end": true, "seq": seq, "more": seq < highest}).to_string())).await;
        Ok(())
    }

    /// The content of an object of a tenant in the scope of a backup reader: of the version
    /// `at` (any version, also of a deleted object not yet purged), else the current one.
    pub async fn backup_content(&self, tenant: Uuid, id: Uuid, at: Option<i64>) -> Result<crate::uploads::ContentInfo> {
        let c = self.client().await?;
        let r = c
            .query_opt(
                "SELECT sha256, media_type, filename, size FROM content WHERE tenant_id=$1 AND object_id=$2 \
                 AND (CASE WHEN $3::bigint IS NULL THEN valid_to IS NULL ELSE valid_from <= $3 AND (valid_to IS NULL OR valid_to > $3) END)",
                &[&tenant, &id, &at],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()))?;
        let (sha, size): (String, i64) = (r.get(0), r.get(3));
        let body = self.body_of(&**c, tenant, &sha, size as u64).await?;
        Ok(crate::uploads::ContentInfo { body, media_type: r.get(1), filename: r.get(2), sha256: sha, size: size as u64 })
    }
}

async fn all_tenants(s: &Store) -> Result<BTreeSet<Uuid>> {
    let c = s.client().await?;
    Ok(c.query("SELECT id FROM tenant", &[]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
}

fn no_scope(drone: &str) -> BaseError {
    BaseError::not_found("backup.no_scope", "the drone has no backup scope").with("drone", drone.to_string())
}

/// A scope as the operator routes show it.
fn scope_view(id: Uuid, v: &Value) -> Value {
    json!({"id": id, "drone": v.get("drone"), "tenants": v.get("tenants").cloned().unwrap_or(json!([])), "allTenants": v.get("allTenants").and_then(Value::as_bool).unwrap_or(false), "since": v.get("valid_from")})
}

/// The columns of a table keyed by their names in the backup (camel case).
pub(crate) fn camel_map(cols: &[String]) -> BTreeMap<String, String> {
    cols.iter().map(|c| (camel(c), c.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camel_case_of_columns() {
        assert_eq!(camel("object_id"), "objectId");
        assert_eq!(camel("valid_from"), "validFrom");
        assert_eq!(camel("sha256"), "sha256");
        assert_eq!(camel("lastName"), "lastName");
        assert_eq!(camel("a_id"), "aId");
    }

    #[test]
    fn every_table_named_once() {
        let mut seen = BTreeSet::new();
        for t in TABLES.iter().map(|t| t.name).chain(NOT_IN_BACKUP.iter().map(|(t, _)| *t)) {
            assert!(seen.insert(t), "{t} named twice");
        }
        assert_eq!(rank_of("t_x_y"), rank_of("t_*"));
        assert!(rank_of("txn") < rank_of("object") && rank_of("object") < rank_of("purge_log"));
    }
}

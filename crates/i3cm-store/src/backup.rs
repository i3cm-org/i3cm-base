//! Backup of tenants: the committed transactions of a tenant in commit order (`txn.seq`), read
//! without writing anything, and the right and scope of the drones that read them. The restore
//! that plays such rows back is in [`crate::restore`].
//!
//! Every table of the schema is named once in [`TABLES`] (in the backup, in this order) or in
//! [`NOT_IN_BACKUP`] (with the reason); the reader and the restore both work from these lists.

use crate::Store;
use crate::context::{Ctx, db};
use crate::schema::ref_table;
use i3cm_core::catalog::{Art, Sign};
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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

/// A numbered transaction of the kernel for writes outside orders (tokens, devices,
/// invitations): taken right before the commit, as orders take theirs; returns its id. `c` must
/// be inside a database transaction that also stamps the rows it wrote with the id.
pub(crate) async fn kernel_txn<C: GenericClient>(c: &C, tenant: Uuid, account: Option<Uuid>, function: &str) -> Result<i64> {
    let (txn, seq) = crate::session::clock(c, tenant).await?;
    c.execute("INSERT INTO txn (tenant_id, id, seq, account, module, function) VALUES ($1,$2,$3,$4,'base',$5)", &[&tenant, &txn, &seq, &account, &function]).await.map_err(db)?;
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
    /// Versioned rows found by their own validity (`valid_from`, `valid_to`).
    Versioned,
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
    TableSpec { name: "assignment", part: Part::Versioned, key: &["id", "valid_from"] },
    TableSpec { name: "backup_scope", part: Part::Versioned, key: &["drone", "valid_from"] },
    TableSpec { name: "module_active", part: Part::State, key: &["name"] },
    TableSpec { name: "module_room", part: Part::State, key: &["name"] },
    TableSpec { name: "module_carrier", part: Part::State, key: &["name"] },
    TableSpec { name: "module_version", part: Part::State, key: &["name"] },
    TableSpec { name: "token", part: Part::State, key: &["id"] },
    TableSpec { name: "invitation", part: Part::State, key: &["id"] },
    TableSpec { name: "purge_log", part: Part::Purge, key: &["id"] },
];

/// The tables of the schema that are not in the backup, and why.
pub const NOT_IN_BACKUP: &[(&str, &str)] = &[
    ("tenant", "listed by the tenants route; the restore creates the row"),
    ("txn_audit", "carried in the head of its transaction"),
    ("tenant_clock", "derived: the restore sets it to the last seq"),
    ("room_anc", "derived: the restore recomputes it from the placements of rooms"),
    ("profile", "derived: the module sync writes it from the catalog"),
    ("profile_right", "derived: the module sync writes it from the catalog"),
    ("profile_include", "derived: the module sync writes it from the catalog"),
    ("tenant_blob", "derived: counted by the content rows the restore writes"),
    ("tenant_sync", "derived: the module sync after the restore records it"),
    ("module_held", "volatile: state of a module sync"),
    ("generator", "not an object yet (planned)"),
    ("generator_template", "not an object yet (planned)"),
    ("generator_run", "volatile: runs of generators"),
    ("generator_notice", "volatile: notices of generators"),
    ("lease", "volatile: locks"),
    ("lease_break", "no longer written; breaks are transactions"),
    ("wopi_session", "volatile: office sessions"),
    ("wopi_buffer", "volatile: office autosaves"),
    ("upload", "volatile: uploads"),
    ("upload_part", "volatile: uploads"),
    ("upload_session", "volatile: uploads"),
    ("pickup", "volatile: tickets"),
    ("idempotency", "volatile: answers of repeated requests"),
    ("filter_event", "volatile: events for drones, which start anew after a restore"),
    ("filter_event_pruned", "volatile: events for drones"),
    ("filter_event_gone", "volatile: events for drones"),
    ("drone_error", "volatile: errors reported by drones"),
    ("schedule_run", "volatile: runs of schedules"),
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

/// One part of a key, ordered numbers before texts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum KeyPart {
    Null,
    Int(i64),
    Text(String),
}

fn key_parts(key: &Value, cols: &[&str]) -> Vec<KeyPart> {
    cols.iter()
        .map(|c| match key.get(camel(c)) {
            Some(Value::Number(n)) => n.as_i64().map(KeyPart::Int).unwrap_or_else(|| KeyPart::Text(n.to_string())),
            Some(Value::String(s)) => KeyPart::Text(s.clone()),
            Some(Value::Bool(b)) => KeyPart::Int(*b as i64),
            Some(Value::Null) | None => KeyPart::Null,
            Some(v) => KeyPart::Text(v.to_string()),
        })
        .collect()
}

/// A row of the answer before it is ordered.
struct Entry {
    order: (usize, String, Vec<KeyPart>, u8),
    line: String,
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
}

fn line(seq: i64, table: &str, op: &str, row: &str, download: Option<String>) -> String {
    let table = serde_json::to_string(table).unwrap_or_default();
    match download {
        Some(d) => format!("{{\"seq\":{seq},\"table\":{table},\"op\":\"{op}\",\"row\":{row},\"download\":{}}}", serde_json::to_string(&d).unwrap_or_default()),
        None => format!("{{\"seq\":{seq},\"table\":{table},\"op\":\"{op}\",\"row\":{row}}}"),
    }
}

fn unknown_tenant() -> BaseError {
    BaseError::not_found("backup.tenant_unknown", "no such tenant in the scope of this backup").hint("use an id from GET /v1/backup/tenants")
}

/// Refuse a token for an account that holds the right `backup` unless it expires within
/// [`TOKEN_DAYS`].
pub(crate) async fn check_backup_ttl<C: GenericClient>(c: &C, tenant: Uuid, account: Uuid, expires: Option<chrono::DateTime<chrono::Utc>>) -> Result<()> {
    let holds = c.query_opt("SELECT 1 FROM assignment WHERE tenant_id=$1 AND carrier=$2 AND profile=$3 AND valid_to IS NULL", &[&tenant, &account, &BACKUP_PROFILE]).await.map_err(db)?.is_some();
    let limit = chrono::Utc::now() + chrono::Duration::days(TOKEN_DAYS) + chrono::Duration::minutes(1);
    if holds && expires.is_none_or(|e| e > limit) {
        return Err(ttl_required());
    }
    Ok(())
}

fn ttl_required() -> BaseError {
    BaseError::conflict("token.ttl_required", "an account with the right to read backups only gets tokens that expire within 90 days").with("maxDays", TOKEN_DAYS)
}

/// Refuse the right `backup` for an account that holds a valid token without expiry or with a
/// longer lifetime than [`TOKEN_DAYS`].
pub(crate) async fn check_backup_tokens<C: GenericClient>(c: &C, tenant: Uuid, account: Uuid) -> Result<()> {
    let n: i64 = c
        .query_one(
            "SELECT count(*) FROM token WHERE tenant_id=$1 AND account=$2 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now() + make_interval(days => $3::int) + interval '1 minute')",
            &[&tenant, &account, &(TOKEN_DAYS as i32)],
        )
        .await
        .map_err(db)?
        .get(0);
    if n > 0 {
        return Err(ttl_required().hint("revoke the account's tokens without expiry or with a longer lifetime, then assign the profile again"));
    }
    Ok(())
}

impl Store {
    /// Whether the caller may read the backup overview (`GET /v1/backup/tenants`), and the
    /// tenants it shows: the right `backup` or, later, the operator right. Today only `backup`
    /// counts. Rows and contents keep requiring `backup` (`backup_right`).
    pub async fn backup_overview_right(&self, ctx: &Ctx) -> Result<BackupScope> {
        self.backup_right(ctx).await
    }

    /// Whether the caller holds the right `backup`, and the tenants it reaches. The one place
    /// this right is checked: today a plus right `backup` at the root room of the caller's own
    /// tenant (a guardian has it only through such a right, never through being a guardian).
    pub async fn backup_right(&self, ctx: &Ctx) -> Result<BackupScope> {
        let holds = ctx.subject.rights.get(&ctx.me()).is_some_and(|rs| rs.iter().any(|r| r.sign == Sign::Plus && r.room == ctx.root && r.arts.contains(&Art::Backup)));
        if !holds {
            return Err(BaseError::new(ErrorKind::Forbidden, "backup.right_required", "only an account with the right to read backups may use this route"));
        }
        let c = self.client().await?;
        let row = c.query_opt("SELECT tenants, all_tenants FROM backup_scope WHERE tenant_id=$1 AND drone=$2 AND valid_to IS NULL", &[&ctx.tenant, &ctx.me()]).await.map_err(db)?;
        Ok(match row {
            Some(r) => BackupScope { all: r.get(1), tenants: r.get::<_, Vec<Uuid>>(0).into_iter().collect() },
            None => BackupScope::default(),
        })
    }

    /// Every tenant of the instance (id, name, root room, creation, highest `seq` and its commit
    /// time, the life id that changes when the tenant is created or restored anew, whether it
    /// waits for the contents of a restore) and the tenants purged for good (from `purge_log`).
    pub async fn backup_tenants(&self) -> Result<Vec<Value>> {
        let c = self.client().await?;
        let mut out = vec![];
        for r in c
            .query(
                "SELECT t.id, t.name, t.root_room, t.created_at, t.development, t.time_zone, coalesce(k.seq, 0), EXISTS (SELECT 1 FROM restore_pending p WHERE p.tenant_id=t.id), \
                 t.life_id, (SELECT x.at FROM txn x WHERE x.tenant_id=t.id AND x.seq=k.seq) \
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
            });
            if r.get::<_, bool>(7) {
                v["contentsPending"] = json!(true);
            }
            out.push(v);
        }
        for r in c.query("SELECT tenant_id, target, at FROM purge_log WHERE kind='tenant' ORDER BY at, id", &[]).await.map_err(db)? {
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
            return Err(BaseError::invalid("backup.max_rows_invalid", "maxRows must lie between 1 and 100000").with("maxRows", max_rows).with("max", MAX_ROWS));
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
        let tx = c.build_transaction().isolation_level(tokio_postgres::IsolationLevel::RepeatableRead).read_only(true).start().await.map_err(db)?;
        let highest: i64 =
            tx.query_opt("SELECT coalesce(k.seq, 0) FROM tenant t LEFT JOIN tenant_clock k ON k.tenant_id=t.id WHERE t.id=$1", &[&tenant]).await.map_err(db)?.ok_or_else(unknown_tenant)?.get(0);
        if after < 0 || after > highest {
            return Err(BaseError::invalid("backup.after_invalid", "after lies beyond the last transaction of the tenant").with("after", after).with("seq", highest));
        }
        // the caller went away: stop reading
        let gone = || BaseError::internal("the reader of changes went away");
        send.send(Ok(String::new())).await.map_err(|_| gone())?;
        let cols = columns(&*tx).await?;
        let mut seq = after;
        let mut rows: i64 = 0;
        let mut batch: i64 = 16;
        'all: while seq < highest {
            let txns: Vec<(i64, i64)> = tx
                .query("SELECT id, seq FROM txn WHERE tenant_id=$1 AND seq > $2 AND seq <= $3 ORDER BY seq LIMIT $4", &[&tenant, &seq, &highest, &batch])
                .await
                .map_err(db)?
                .iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect();
            if txns.is_empty() {
                break;
            }
            let seqs: HashMap<i64, i64> = txns.iter().copied().collect();
            let mut per = self.batch_rows(&*tx, tenant, &seqs, &cols).await?;
            for (id, s) in &txns {
                let mut es = per.remove(id).unwrap_or_default();
                es.sort_by(|a, b| a.order.cmp(&b.order));
                rows += es.len() as i64;
                for e in es {
                    send.send(Ok(e.line)).await.map_err(|_| gone())?;
                }
                seq = *s;
                if rows >= max_rows {
                    break 'all;
                }
            }
            batch = (batch * 2).min(1024);
        }
        tx.commit().await.map_err(db)?;
        let _ = send.send(Ok(json!({"end": true, "seq": seq, "more": seq < highest}).to_string())).await;
        Ok(())
    }

    /// The rows of a batch of transactions (id → seq), per transaction, unordered.
    async fn batch_rows<C: GenericClient>(&self, c: &C, tenant: Uuid, seqs: &HashMap<i64, i64>, cols: &HashMap<String, Vec<String>>) -> Result<HashMap<i64, Vec<Entry>>> {
        let txns: Vec<i64> = seqs.keys().copied().collect();
        let txn_set: HashSet<i64> = txns.iter().copied().collect();
        let mut out: HashMap<i64, Vec<Entry>> = HashMap::new();
        let none = Vec::new();
        let cols_of = |t: &str| cols.get(t).unwrap_or(&none);
        // heads
        let head = format!(
            "SELECT t.id, ({} || jsonb_build_object('audit', coalesce((SELECT jsonb_agg({} ORDER BY a.seq) FROM txn_audit a WHERE a.tenant_id=t.tenant_id AND a.txn=t.id), '[]'::jsonb)))::text FROM txn t WHERE t.tenant_id=$1 AND t.id = ANY($2)",
            obj("t", cols_of("txn"), &["tenant_id"], &[]),
            obj("a", cols_of("txn_audit"), &["tenant_id", "txn"], &[]),
        );
        for r in c.query(&head, &[&tenant, &txns]).await.map_err(db)? {
            let id: i64 = r.get(0);
            let seq = seqs[&id];
            let text: String = r.get(1);
            out.entry(id).or_default().push(Entry { order: (0, String::new(), vec![], 0), line: format!("{{\"seq\":{seq},\"txn\":{text}}}") });
        }
        // the objects each transaction changed or created
        let pairs: HashSet<(Uuid, i64)> = c
            .query(
                "SELECT object_id, txn FROM object_change WHERE tenant_id=$1 AND txn = ANY($2) UNION SELECT id, created_txn FROM object WHERE tenant_id=$1 AND created_txn = ANY($2)",
                &[&tenant, &txns],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let ids: Vec<Uuid> = pairs.iter().map(|(o, _)| *o).collect::<BTreeSet<_>>().into_iter().collect();
        let push = |out: &mut HashMap<i64, Vec<Entry>>, txn: i64, table: &str, spec: &TableSpec, op: &str, key: &Value, row: &str, download: Option<String>| {
            let seq = seqs[&txn];
            let op_rank = if op == "closed" { 0 } else { 1 };
            out.entry(txn).or_default().push(Entry { order: (rank_of(table), table.to_string(), key_parts(key, spec.key), op_rank), line: line(seq, table, op, row, download) });
        };
        for spec in TABLES {
            let tables: Vec<String> = match spec.part {
                Part::Txn => continue,
                Part::TypeTables => {
                    if ids.is_empty() {
                        continue;
                    }
                    // every type table: an object has rows in the tables of its supertypes too
                    let set: BTreeSet<String> = cols.keys().filter(|t| spec_of(t).is_some_and(|s| s.part == Part::TypeTables)).cloned().collect();
                    set.into_iter().collect()
                }
                Part::RefTables => {
                    let set: BTreeSet<String> = self.model.catalog.references.iter().map(ref_table).filter(|t| cols.contains_key(t)).collect();
                    set.into_iter().collect()
                }
                _ => vec![spec.name.to_string()],
            };
            for table in tables {
                let tc = cols_of(&table);
                let has_to = tc.iter().any(|c| c == "valid_to");
                let key = obj("x", &spec.key.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &[], &[]);
                // `last_txn` changes after the object's creation: the restore derives it
                let skip: &[&str] = if table == "object" { &["tenant_id", "last_txn"] } else { &["tenant_id"] };
                let full = obj("x", tc, skip, if has_to { &["valid_to"] } else { &[] });
                match spec.part {
                    Part::Txn => {}
                    Part::Object | Part::Change | Part::State | Part::Purge => {
                        let (col, extra) = match spec.part {
                            Part::Object => ("created_txn", ""),
                            Part::Purge => ("txn", ", x.kind"),
                            _ => ("txn", ""),
                        };
                        let extra = if extra.is_empty() { ", NULL::text".to_string() } else { extra.to_string() };
                        let sql = format!("SELECT x.{col}, {key}, ({full})::text{extra} FROM {} x WHERE x.tenant_id=$1 AND x.{col} = ANY($2)", quote(&table));
                        for r in c.query(&sql, &[&tenant, &txns]).await.map_err(db)? {
                            let txn: i64 = r.get(0);
                            let k: Value = r.get(1);
                            let row: String = r.get(2);
                            let op = match spec.part {
                                Part::Object => "object",
                                Part::Change => "opened",
                                Part::State => "state",
                                _ if r.get::<_, Option<String>>(3).as_deref() == Some("redact") => "redacted",
                                _ => "purged",
                            };
                            push(&mut out, txn, &table, spec, op, &k, &row, None);
                        }
                    }
                    Part::PerObject | Part::TypeTables | Part::Versioned | Part::RefTables => {
                        let per_object = matches!(spec.part, Part::PerObject | Part::TypeTables);
                        if per_object && ids.is_empty() {
                            continue;
                        }
                        let filter = if per_object { "AND x.object_id = ANY($3)" } else { "" };
                        let obj_col = if per_object { "x.object_id" } else { "NULL::uuid" };
                        let sql = format!(
                            "SELECT x.valid_from, x.valid_to, {obj_col}, {key}, ({full})::text FROM {} x WHERE x.tenant_id=$1 AND (x.valid_from = ANY($2) OR x.valid_to = ANY($2)) {filter}",
                            quote(&table)
                        );
                        let rs = if per_object { c.query(&sql, &[&tenant, &txns, &ids]).await } else { c.query(&sql, &[&tenant, &txns]).await }.map_err(db)?;
                        for r in rs {
                            let (from, to, o): (i64, Option<i64>, Option<Uuid>) = (r.get(0), r.get(1), r.get(2));
                            let k: Value = r.get(3);
                            let row: String = r.get(4);
                            // a row of an object counts for the transactions that changed the object
                            let of = |t: i64| txn_set.contains(&t) && o.is_none_or(|o| pairs.contains(&(o, t)));
                            if of(from) {
                                let download = (table == "content").then(|| format!("/v1/objects/{}/content?at={from}&tenant={tenant}", k.get("objectId").and_then(Value::as_str).unwrap_or_default()));
                                push(&mut out, from, &table, spec, "opened", &k, &row, download);
                            }
                            if let Some(t) = to.filter(|t| of(*t)) {
                                push(&mut out, t, &table, spec, "closed", &k, &k.to_string(), None);
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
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

    /// The scope of a drone (`null` without one).
    pub async fn backup_scope(&self, tenant_name: &str, drone: Uuid) -> Result<Value> {
        let tenant = self.tenant_by_name(tenant_name).await?;
        let c = self.client().await?;
        let row = c.query_opt("SELECT tenants, all_tenants, valid_from FROM backup_scope WHERE tenant_id=$1 AND drone=$2 AND valid_to IS NULL", &[&tenant, &drone]).await.map_err(db)?;
        Ok(match row {
            Some(r) => {
                json!({"drone": drone, "tenants": r.get::<_, Vec<Uuid>>(0), "allTenants": r.get::<_, bool>(1), "txn": r.get::<_, i64>(2)})
            }
            None => Value::Null,
        })
    }

    /// Set (`Some`) or end (`None`) the scope of a drone account of `tenant_name`: the tenants
    /// it reads with the right `backup` (`all`: every tenant, also later ones). Recorded in the
    /// drone's tenant and, as "granted" or "ended", in every tenant it gains or loses.
    pub async fn set_backup_scope(&self, tenant_name: &str, drone: Uuid, scope: Option<(Vec<Uuid>, bool)>, who: &str) -> Result<Value> {
        let tenant = self.tenant_by_name(tenant_name).await?;
        let (granted, ended, txn) = {
            let _turn = self.write_turn(tenant).await;
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            tx.query("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &drone]).await.map_err(db)?;
            let types = crate::read::types_of(&*tx, tenant, drone, None).await?;
            if !self.model.set_is_a(types.keys(), "base:DroneAccount") {
                return Err(BaseError::invalid("backup.not_a_drone", "a backup scope belongs to a drone account").with("drone", drone.to_string()));
            }
            let old = tx.query_opt("SELECT tenants, all_tenants FROM backup_scope WHERE tenant_id=$1 AND drone=$2 AND valid_to IS NULL", &[&tenant, &drone]).await.map_err(db)?;
            let old_set: BTreeSet<Uuid> = match &old {
                Some(r) if r.get::<_, bool>(1) => all_tenants(&*tx).await?,
                Some(r) => r.get::<_, Vec<Uuid>>(0).into_iter().collect(),
                None => BTreeSet::new(),
            };
            let new_set: BTreeSet<Uuid> = match &scope {
                Some((_, true)) => all_tenants(&*tx).await?,
                Some((ts, false)) => ts.iter().copied().collect(),
                None => BTreeSet::new(),
            };
            if old.is_none() && scope.is_none() {
                return Err(BaseError::not_found("backup.no_scope", "the drone has no backup scope").with("drone", drone.to_string()));
            }
            let (txn, seq) = crate::session::clock(&*tx, tenant).await?;
            tx.execute("INSERT INTO txn (tenant_id, id, seq, module, function, tool) VALUES ($1,$2,$3,'base','backup-scope',$4)", &[&tenant, &txn, &seq, &who]).await.map_err(db)?;
            tx.execute("UPDATE backup_scope SET valid_to=$3 WHERE tenant_id=$1 AND drone=$2 AND valid_to IS NULL", &[&tenant, &drone, &txn]).await.map_err(db)?;
            let action = match &scope {
                Some((ts, all)) => {
                    tx.execute("INSERT INTO backup_scope (tenant_id, drone, tenants, all_tenants, valid_from) VALUES ($1,$2,$3,$4,$5)", &[&tenant, &drone, ts, all, &txn]).await.map_err(db)?;
                    "backup.scope_set"
                }
                None => "backup.scope_ended",
            };
            let target = json!({"drone": drone, "scope": scope.as_ref().map(|(t, a)| json!({"tenants": t, "allTenants": a}))}).to_string();
            tx.execute(
                "INSERT INTO txn_audit (tenant_id, txn, seq, depth, module, function, identity, action, target) VALUES ($1,$2,1,0,'base','backup-scope',$3,$4,$5)",
                &[&tenant, &txn, &Uuid::nil(), &action, &target],
            )
            .await
            .map_err(db)?;
            tx.commit().await.map_err(db)?;
            (new_set.difference(&old_set).copied().collect::<Vec<_>>(), old_set.difference(&new_set).copied().collect::<Vec<_>>(), txn)
        };
        let target = format!("drone {drone} of tenant {tenant_name} ({who})");
        for t in &granted {
            self.audit_line(*t, "backup-scope", "backup.scope_granted", &target, who).await?;
        }
        for t in &ended {
            self.audit_line(*t, "backup-scope", "backup.scope_ended", &target, who).await?;
        }
        Ok(json!({"drone": drone, "txn": txn, "scope": self.backup_scope(tenant_name, drone).await?, "granted": granted, "ended": ended}))
    }

    /// A transaction of its own in `tenant` with one line in its audit (acts of the operator
    /// that concern the tenant), written by the kernel's function `function`.
    pub(crate) async fn audit_line(&self, tenant: Uuid, function: &str, action: &str, target: &str, who: &str) -> Result<()> {
        let _turn = self.write_turn(tenant).await;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let (txn, seq) = crate::session::clock(&*tx, tenant).await?;
        tx.execute("INSERT INTO txn (tenant_id, id, seq, module, function, tool) VALUES ($1,$2,$3,'base',$4,$5)", &[&tenant, &txn, &seq, &function, &who]).await.map_err(db)?;
        tx.execute(
            "INSERT INTO txn_audit (tenant_id, txn, seq, depth, module, function, identity, action, target) VALUES ($1,$2,1,0,'base',$3,$4,$5,$6)",
            &[&tenant, &txn, &function, &Uuid::nil(), &action, &target],
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// A new tenant is in the scope of every drone with `allTenants`: one audit line each.
    pub(crate) async fn note_backup_scopes(&self, tenant: Uuid) -> Result<()> {
        let rows = {
            let c = self.client().await?;
            c.query("SELECT s.drone, t.name FROM backup_scope s JOIN tenant t ON t.id=s.tenant_id WHERE s.valid_to IS NULL AND s.all_tenants", &[]).await.map_err(db)?
        };
        for r in rows {
            let (drone, name): (Uuid, String) = (r.get(0), r.get(1));
            self.audit_line(tenant, "backup-scope", "backup.scope_granted", &format!("drone {drone} of tenant {name} (all tenants)"), "kernel").await?;
        }
        Ok(())
    }
}

async fn all_tenants<C: GenericClient>(c: &C) -> Result<BTreeSet<Uuid>> {
    Ok(c.query("SELECT id FROM tenant", &[]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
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

//! Restore tenants from what a backup reader fetched (`i3cm-server restore`).
//!
//! The directory holds `export.json` (`{"exportId": <uuid>, "createdAt"}`, written by the reader),
//! `tenants.json` (the answer of `GET /v1/backup/tenants`, or its list),
//! `changes/<tenant id>/<first seq, 20 digits>.ndjson` (the rows of `changes` without the end
//! line, ascending and without gaps from seq 1) and `blobs/<aa>/<bb>/<sha256>` (the contents).
//!
//! Two phases per tenant: `rows` writes every row up to `--until` (heads, objects, all versions,
//! module tables, purges applied and later ones listed), derives what follows from them and runs
//! the module sync; the tenant is usable afterwards, its contents
//! answer `content.not_restored` until `contents` has put the blobs in place (current versions first, checked against their
//! hashes). `contents` writes no rows: it is repeatable and may run while the tenant works.

use crate::Store;
use crate::backup::{Part, TABLES, camel_map, columns, spec_of};
use crate::context::db;
use i3cm_core::{BaseError, Result};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Which part of a tenant a run restores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Rows,
    Contents,
    All,
}

impl Phase {
    pub fn parse(s: &str) -> Option<Phase> {
        match s {
            "rows" => Some(Phase::Rows),
            "contents" => Some(Phase::Contents),
            "all" => Some(Phase::All),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Phase::Rows => "rows",
            Phase::Contents => "contents",
            Phase::All => "all",
        }
    }
}

/// What to restore.
#[derive(Debug, Clone)]
pub struct RestoreOptions {
    pub from: PathBuf,
    /// Ids or names from `tenants.json`; empty: every tenant of the directory.
    pub tenants: Vec<String>,
    /// `OLD=NEW`: the tenant OLD (id or name) is restored under the name NEW with a new id.
    pub renames: Vec<(String, String)>,
    pub until: Option<i64>,
    pub phase: Phase,
    /// Phase `contents` is the last one: afterwards the tenants no longer wait, and contents
    /// still missing answer `content.lost`. Phase `all` always is.
    pub complete: bool,
    /// The export the tenants waiting for their contents came from, when the directory now
    /// given replaces the one phase rows read (its `export.json` names another id).
    pub export_id: Option<Uuid>,
    /// Revoke every token and open invitation of the restored tenants (phases rows and all),
    /// not only those of backup readers.
    pub revoke_credentials: bool,
}

/// A line of `changes`: a head (`txn`) or a row (`table`, `op`, `row`).
#[derive(Deserialize)]
struct Line {
    seq: Option<i64>,
    #[serde(default)]
    txn: Option<Box<RawValue>>,
    #[serde(default)]
    table: Option<String>,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    row: Option<Box<RawValue>>,
    #[serde(default)]
    end: Option<bool>,
}

fn invalid(id: &str, d: impl Into<String>) -> BaseError {
    BaseError::invalid(id, d)
}

fn io(path: &Path, e: std::io::Error) -> BaseError {
    invalid("restore.bad_input", format!("cannot read {}: {e}", path.display())).with("path", path.display().to_string())
}

/// A row ready for the staging table.
struct Staged {
    seq: i64,
    txn: i64,
    tbl: String,
    op: String,
    key: String,
    cols: String,
    data: String,
}

/// The tenants of the directory: `tenants.json` as the route answers it or as its list.
fn read_tenants(dir: &Path) -> Result<Vec<Value>> {
    let p = dir.join("tenants.json");
    let text = std::fs::read_to_string(&p).map_err(|e| io(&p, e))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| invalid("restore.bad_input", format!("tenants.json: {e}")))?;
    let list = match v {
        Value::Array(a) => a,
        Value::Object(mut o) => match o.remove("tenants") {
            Some(Value::Array(a)) => a,
            _ => {
                return Err(invalid("restore.bad_input", "tenants.json: no list of tenants"));
            }
        },
        _ => {
            return Err(invalid("restore.bad_input", "tenants.json: no list of tenants"));
        }
    };
    Ok(list.into_iter().filter(|t| t.get("purged").and_then(Value::as_bool) != Some(true)).collect())
}

fn matches(t: &Value, sel: &str) -> bool {
    t.get("id").and_then(Value::as_str) == Some(sel) || t.get("name").and_then(Value::as_str) == Some(sel)
}

/// Whether `sha` is a hash as contents are named by: 64 lowercase hex digits.
pub(crate) fn valid_sha(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The path of a blob in the directory; `None` for a name that is no hash.
fn blob_path(dir: &Path, sha: &str) -> Option<PathBuf> {
    valid_sha(sha).then(|| dir.join("blobs").join(&sha[0..2]).join(&sha[2..4]).join(sha))
}

/// The origin of a directory: the `exportId` of its `export.json`, written by the reader that
/// fetched it. Phase `rows` records it with the source tenant's id; phase `contents` finds the
/// tenants by it.
fn dir_origin(dir: &Path) -> Result<String> {
    let p = dir.join("export.json");
    let text = std::fs::read_to_string(&p).map_err(|e| {
        invalid("restore.export_missing", format!("the directory has no readable export.json: {e}")).with("path", p.display().to_string())
    })?;
    let v: Value = serde_json::from_str(&text).map_err(|e| invalid("restore.export_missing", format!("export.json: {e}")))?;
    let id = v
        .get("exportId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| invalid("restore.export_missing", "export.json without an exportId (a UUID)"))?;
    Ok(id.to_string())
}

/// The one tenant of `tenants.json` a selector (id or name) names.
fn pick(all: &[Value], sel: &str) -> Result<Value> {
    let found: Vec<&Value> = all.iter().filter(|t| matches(t, sel)).collect();
    match found.len() {
        0 => Err(invalid("restore.tenant_unknown", "no such tenant in tenants.json").with("tenant", sel.to_string())),
        1 => Ok(found[0].clone()),
        _ => Err(invalid("restore.tenant_ambiguous", "the name or id names more than one tenant in tenants.json; give the id")
            .with("tenant", sel.to_string())),
    }
}

impl Store {
    /// Restore the selected tenants; one report per tenant. A tenant that cannot be restored
    /// (it exists already, its rows do not fit this instance, its module sync failed) gets an
    /// error in its report and counts in `failed`; the others go on.
    pub async fn restore(&self, opt: &RestoreOptions) -> Result<Value> {
        // options that only one phase knows
        let only = |flag: &str, phases: &str| {
            invalid("restore.option_invalid", format!("{flag} applies to --phase {phases} only"))
                .with("option", flag.to_string())
                .with("phase", opt.phase.as_str())
        };
        if opt.phase != Phase::Contents {
            if opt.export_id.is_some() {
                return Err(only("--export-id", "contents"));
            }
            if opt.complete {
                return Err(only("--complete", "contents"));
            }
        }
        if opt.phase == Phase::Contents && opt.until.is_some() {
            return Err(only("--until", "rows or all"));
        }
        if opt.phase == Phase::Contents && opt.revoke_credentials {
            return Err(only("--revoke-credentials", "rows or all"));
        }
        let all = read_tenants(&opt.from)?;
        let origin = match opt.export_id {
            Some(id) => id.to_string(),
            None => dir_origin(&opt.from)?,
        };
        let mut chosen: Vec<Value> = vec![];
        for sel in &opt.tenants {
            let t = pick(&all, sel)?;
            if !chosen.iter().any(|c| c["id"] == t["id"]) {
                chosen.push(t);
            }
        }
        if opt.tenants.is_empty() {
            chosen = all.clone();
        }
        let mut renames: Vec<(Value, String)> = vec![];
        for (old, new) in &opt.renames {
            let t = pick(&all, old)?;
            if !chosen.iter().any(|c| c["id"] == t["id"]) {
                return Err(invalid("restore.tenant_unknown", "the tenant to rename is not restored").with("tenant", old.clone()));
            }
            if renames.iter().any(|(id, _)| *id == t["id"]) {
                return Err(invalid("restore.option_invalid", "--as names this tenant twice")
                    .with("option", "--as")
                    .with("tenant", old.clone()));
            }
            // a name as a new tenant takes it: trimmed, 1 to 100 characters, no control characters
            if new.trim() != new || new.is_empty() || new.chars().count() > 100 || new.chars().any(char::is_control) {
                return Err(invalid(
                    "restore.option_invalid",
                    "--as gives a tenant name of 1 to 100 characters, without spaces around it or control characters",
                )
                .with("option", "--as")
                .with("name", new.chars().take(120).collect::<String>()));
            }
            renames.push((t["id"].clone(), new.clone()));
        }
        if opt.until.is_some() && chosen.len() > 1 {
            return Err(
                invalid("restore.until_invalid", "--until restores one tenant: name it with --tenant").with("tenants", chosen.len())
            );
        }
        if opt.phase == Phase::Contents {
            return self.restore_contents_run(opt, &chosen, &renames, &origin).await;
        }
        let mut reports = vec![];
        let mut failed = 0;
        for t in &chosen {
            let rename = renames.iter().find(|(id, _)| *id == t["id"]).map(|(_, new)| new.clone());
            let name = t["name"].as_str().unwrap_or_default().to_string();
            match self.restore_tenant(opt, t, rename.as_deref(), &origin).await {
                Ok(r) => {
                    // rows written, but the module sync did not finish: the tenant is not usable
                    // or its contents failed
                    if r.get("sync").and_then(|s| s.get("error")).is_some() || r.get("contents").and_then(|s| s.get("error")).is_some() {
                        failed += 1;
                    }
                    reports.push(r)
                }
                Err(e) => {
                    failed += 1;
                    reports.push(json!({"tenant": name, "id": t["id"], "as": rename, "error": e}));
                }
            }
        }
        let lost: i64 = reports.iter().map(|r| r["lost"].as_i64().unwrap_or(0)).sum();
        Ok(json!({"phase": opt.phase.as_str(), "tenants": reports, "failed": failed, "lost": lost}))
    }

    /// Phase `contents` alone: the tenants phase `rows` restored from this directory and whose
    /// contents are not complete yet, found by the directory's origin. `--tenant` and `--as`
    /// narrow the choice; they are not needed.
    async fn restore_contents_run(
        &self,
        opt: &RestoreOptions,
        chosen: &[Value],
        renames: &[(Value, String)],
        origin: &str,
    ) -> Result<Value> {
        let pending = {
            let c = self.client().await?;
            // markers of tenants removed in the meantime go
            c.execute("DELETE FROM restore_pending p WHERE NOT EXISTS (SELECT 1 FROM tenant t WHERE t.id=p.tenant_id)", &[])
                .await
                .map_err(db)?;
            c.query("SELECT p.tenant_id, t.name, p.origin_tenant FROM restore_pending p JOIN tenant t ON t.id=p.tenant_id WHERE p.origin=$1 ORDER BY t.name", &[&origin]).await.map_err(db)?
        };
        let mut reports = vec![];
        let mut failed = 0;
        for r in pending {
            let (tenant, name, src): (Uuid, String, Option<Uuid>) = (r.get(0), r.get(1), r.get(2));
            let src_id = json!(src.map(|s| s.to_string()));
            if !opt.tenants.is_empty() && !chosen.iter().any(|t| t["id"] == src_id) {
                continue;
            }
            if let Some((_, new)) = renames.iter().find(|(id, _)| *id == src_id)
                && *new != name
            {
                continue;
            }
            match self.restore_contents(&opt.from, tenant, opt.complete).await {
                Ok(c) => {
                    reports.push(json!({"tenant": name, "id": tenant, "from": src, "phase": "contents", "lost": c["lost"], "contents": c}))
                }
                Err(e) => {
                    failed += 1;
                    reports.push(json!({"tenant": name, "id": tenant, "from": src, "phase": "contents", "error": e}));
                }
            }
        }
        if reports.is_empty() {
            return Err(invalid(
                "restore.not_pending",
                "no tenant restored from this export (and named by --tenant or --as) waits for its contents",
            )
            .with("exportId", origin.to_string()));
        }
        let lost: i64 = reports.iter().map(|r| r["lost"].as_i64().unwrap_or(0)).sum();
        Ok(json!({"phase": "contents", "tenants": reports, "failed": failed, "lost": lost}))
    }

    async fn restore_tenant(&self, opt: &RestoreOptions, t: &Value, rename: Option<&str>, origin: &str) -> Result<Value> {
        let src: Uuid = t["id"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| invalid("restore.bad_input", "tenants.json: a tenant without id"))?;
        let src_name = t["name"].as_str().ok_or_else(|| invalid("restore.bad_input", "tenants.json: a tenant without name"))?.to_string();
        let name = rename.unwrap_or(&src_name).to_string();
        let mut report = json!({"tenant": src_name, "id": src, "as": rename.map(|n| json!({"name": n})), "phase": opt.phase.as_str()});
        let (tenant, rows) = self.restore_rows(opt, t, src, &name, rename.is_some(), origin).await?;
        if let Some(o) = report.as_object_mut() {
            o.extend(rows.as_object().cloned().unwrap_or_default());
        }
        if rename.is_some() {
            report["as"]["id"] = json!(tenant);
        }
        // a failure of the contents keeps the report of the rows written; the tenant waits for
        // its contents, a later run of phase contents goes on
        if opt.phase == Phase::All {
            match self.restore_contents(&opt.from, tenant, true).await {
                Ok(c) => {
                    report["lost"] = c["lost"].clone();
                    report["contents"] = c;
                }
                Err(e) => report["contents"] = json!({"error": e}),
            }
        }
        Ok(report)
    }

    /// Phase `rows`: the tenant with every row up to `--until`; nothing is written when a check
    /// fails. Returns the tenant's id and the report.
    async fn restore_rows(
        &self,
        opt: &RestoreOptions,
        t: &Value,
        src: Uuid,
        name: &str,
        renamed: bool,
        origin: &str,
    ) -> Result<(Uuid, Value)> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let clash =
            tx.query_opt("SELECT id, name FROM tenant WHERE name=$1 OR ($2 AND id=$3)", &[&name, &!renamed, &src]).await.map_err(db)?;
        if let Some(r) = clash {
            return Err(BaseError::conflict("restore.tenant_exists", "the instance has a tenant with this id or name already")
                .with("tenant", r.get::<_, String>(1))
                .with("id", r.get::<_, Uuid>(0).to_string()));
        }
        let tenant = if renamed { Uuid::new_v4() } else { src };
        let cols = columns(&*tx).await?;
        tx.batch_execute(
            "CREATE TEMP TABLE restore_row (n bigserial, seq bigint NOT NULL, txn bigint NOT NULL, tbl text NOT NULL, op text NOT NULL, key text NOT NULL, cols text NOT NULL, data jsonb NOT NULL, valid_to bigint) ON COMMIT DROP",
        )
        .await
        .map_err(db)?;
        // read and check every line before anything is written
        let (last, later, switched) = self.stage(&tx, &opt.from, src, opt.until, &cols).await?;
        let until = opt.until.unwrap_or(last);
        if until > last || until < 1 {
            return Err(invalid("restore.until_invalid", "--until lies outside the transactions of the directory")
                .with("until", until)
                .with("last", last));
        }
        tx.batch_execute(
            "CREATE INDEX ON restore_row (tbl, key); \
             UPDATE restore_row o SET valid_to = c.txn FROM restore_row c WHERE c.op='closed' AND o.op='opened' AND o.tbl=c.tbl AND o.key=c.key; \
             DELETE FROM restore_row WHERE op='closed'; \
             DELETE FROM restore_row r WHERE r.op='state' AND EXISTS (SELECT 1 FROM restore_row q WHERE q.op='state' AND q.tbl=r.tbl AND q.key=r.key AND q.n > r.n);",
        )
        .await
        .map_err(db)?;
        // redactions up to --until: their values replace those of the earlier versions
        let redactions = self.apply_redactions(&tx, &cols).await?;
        // a content names its file by hash and size: only 64 lowercase hex digits and a size of
        // 0 or more, so no row (also after a redaction) points outside the blob stores
        if let Some(r) = tx
            .query_opt(
                "SELECT seq, data->>'sha256', data->>'size' FROM restore_row WHERE tbl='content' AND op='opened' \
                 AND (coalesce(data->>'sha256', '') !~ '^[0-9a-f]{64}$' OR coalesce(data->>'size', '') !~ '^[0-9]+$') LIMIT 1",
                &[],
            )
            .await
            .map_err(db)?
        {
            let (seq, sha, size): (i64, Option<String>, Option<String>) = (r.get(0), r.get(1), r.get(2));
            return Err(invalid(
                "restore.bad_input",
                "a content row names its file with a hash that is not 64 lowercase hex digits, or with no size of 0 or more",
            )
            .with("seq", seq)
            .with("sha256", sha.unwrap_or_default().chars().take(80).collect::<String>())
            .with("size", size.unwrap_or_default()));
        }
        // purges up to --until: the rows of the purged objects go
        let mut purges = vec![];
        let mut purged_ids: Vec<String> = vec![];
        for r in tx.query("SELECT seq, data FROM restore_row WHERE op='purged' ORDER BY seq", &[]).await.map_err(db)? {
            let d: Value = r.get(1);
            purged_ids.extend(d["summary"]["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from));
            purges.push(json!({"seq": r.get::<_, i64>(0), "target": d["target"], "who": d["who"], "at": d["at"]}));
        }
        if !purged_ids.is_empty() {
            tx.execute(
                "DELETE FROM restore_row r WHERE r.op NOT IN ('purged','redacted','txn','audit') AND (r.data->>'object_id' = ANY($1) OR (r.tbl='object' AND r.data->>'id' = ANY($1)) \
                 OR r.data->>'a_id' = ANY($1) OR r.data->>'b_id' = ANY($1))",
                &[&purged_ids],
            )
            .await
            .map_err(db)?;
        }
        // under a new name the copy's tokens and invitations get hashes nobody's secret has (the
        // same in every version of an object): the original keeps working and its hashes stay
        // unique in the instance; the copy's are revoked below
        if renamed {
            let tables: Vec<String> = [crate::credentials::TOKEN, crate::credentials::INVITATION]
                .iter()
                .map(|t| self.model.require_type(t).map(crate::schema::type_table))
                .collect::<Result<_>>()?;
            tx.execute(
                "UPDATE restore_row SET data = data || jsonb_build_object('hash', 'restored:' || md5((data->>'object_id') || $1::text)) WHERE tbl = ANY($2) AND data ? 'hash'",
                &[&name, &tables],
            )
            .await
            .map_err(db)?;
        }
        self.check_modules(&tx).await?;
        // with both phases in one run, contents need a data directory (missing files do not stop it)
        if opt.phase == Phase::All
            && self.files_opt().is_none()
            && tx.query_one("SELECT EXISTS (SELECT 1 FROM restore_row WHERE tbl='content')", &[]).await.map_err(db)?.get::<_, bool>(0)
        {
            return Err(invalid("restore.no_data_dir", "contents need the data directory of the instance"));
        }
        let ts = |k: &str| t.get(k).cloned().unwrap_or(Value::Null);
        let root: Option<Uuid> = ts("rootRoom").as_str().and_then(|s| Uuid::parse_str(s).ok());
        let created: Option<chrono::DateTime<chrono::Utc>> =
            ts("createdAt").as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc));
        // development mode is one way: on when the tenant had it at the time of the backup
        // (tenants.json) or switched it on in any transaction of the directory, also one after
        // --until; it never comes back off
        let parse_at =
            |v: &Value| v.as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc));
        let development = ts("development").as_bool().unwrap_or(false) || switched.is_some();
        let since: Option<chrono::DateTime<chrono::Utc>> =
            parse_at(&ts("developmentSince")).or_else(|| switched.as_ref().and_then(parse_at));
        let zone: Option<String> = ts("timeZone").as_str().map(String::from);
        // the operator tenant comes back as such only while the instance has none
        let was_operator = ts("operator").as_bool().unwrap_or(false);
        let operator = was_operator && tx.query_opt("SELECT 1 FROM tenant WHERE operator", &[]).await.map_err(db)?.is_none();
        tx.execute(
            "INSERT INTO tenant (id, name, root_room, created_at, development, development_since, time_zone, operator) VALUES ($1,$2,$3,coalesce($4, now()),$5,CASE WHEN $5 THEN coalesce($6, now()) END,$7,$8)",
            &[&tenant, &name, &root, &created, &development, &since, &zone, &operator],
        )
        .await
        .map_err(db)?;
        // a tenant purged earlier under this id left its entries in `purge_log`: the backup
        // brings them again (the entry for the tenant itself stays, as the record of its purge)
        tx.execute("DELETE FROM purge_log WHERE tenant_id=$1 AND kind <> 'tenant'", &[&tenant]).await.map_err(db)?;
        let marked = self.mark_deleted(&tx).await?;
        if marked > 0 {
            tracing::info!(%tenant, rows = marked, "restore: rows of deleted objects marked, as the upgrade does");
        }
        let rows = self.write_rows(&tx, tenant).await?;
        // an earlier state (--until, or a directory that ends before the backup): a module whose
        // version was recorded again later has no version row up to here. Its version is not
        // known; recorded as unknown, the module sync runs its upgrade hooks instead of treating
        // it as new
        let behind = t.get("seq").and_then(Value::as_i64).is_none_or(|s| last < s);
        let unknown_versions: Vec<String> = if opt.until.is_some() || behind {
            tx.query(
                "INSERT INTO module_version (tenant_id, name, version, txn) SELECT $1, a.name, NULL, a.txn FROM module_active a \
                 WHERE a.tenant_id=$1 AND NOT EXISTS (SELECT 1 FROM module_version v WHERE v.tenant_id=$1 AND v.name=a.name) RETURNING name",
                &[&tenant],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect()
        } else {
            vec![]
        };
        let derived = self.derive(&tx, tenant, until, &cols).await?;
        // tenants.json is checked against the rows: its root room is a room of the tenant, and
        // an operator tenant holds an assignment of base:operator
        let root_ok = match root {
            Some(r) => tx
                .query_opt("SELECT 1 FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND type_name='base:Room' AND valid_to IS NULL AND deleted_at IS NULL", &[&tenant, &r])
                .await
                .map_err(db)?
                .is_some(),
            None => false,
        };
        if !root_ok {
            return Err(invalid("restore.bad_input", "rootRoom in tenants.json names no room of the tenant's rows")
                .with("rootRoom", ts("rootRoom")));
        }
        if operator
            && tx
                .query_opt(
                    "SELECT 1 FROM room_grant WHERE tenant_id=$1 AND profile=$2 LIMIT 1",
                    &[&tenant, &crate::operator::OPERATOR_PROFILE],
                )
                .await
                .map_err(db)?
                .is_none()
        {
            return Err(invalid("restore.bad_input", "tenants.json names an operator tenant whose rows assign base:operator to nobody"));
        }
        // contents follow in phase contents; until then they answer `content.not_restored`
        if rows.get("content").copied().unwrap_or(0) > 0 {
            tx.execute(
                "INSERT INTO restore_pending (tenant_id, until, origin_tenant, origin) VALUES ($1,$2,$3,$4)",
                &[&tenant, &until, &src, &origin],
            )
            .await
            .map_err(db)?;
        }
        // tokens, devices and invitations come back with the rows (objects). Revoked by this
        // restore, in a transaction of its own after the restored ones: every token and open
        // invitation under a new name, when cut at --until, or when the directory ends before the
        // backup did (its last transaction is below the tenant's `seq` in tenants.json, or that
        // `seq` is missing); otherwise the tokens of backup readers, which are set up anew. The
        // tokens of modules' carriers always (a carrier gets none).
        let all_credentials = renamed || opt.until.is_some() || behind || opt.revoke_credentials;
        let reason = if opt.revoke_credentials {
            "asked with --revoke-credentials"
        } else if renamed {
            "restored under a new name"
        } else if opt.until.is_some() {
            "restored to an earlier transaction"
        } else if behind {
            "the directory ends before the backup"
        } else {
            "backup readers set up anew"
        };
        use crate::credentials::{CredWrite, INVITATIONS, TOKENS};
        let tokens: Vec<Uuid> = tx
            .query(
                &format!(
                    "SELECT k.id FROM {TOKENS} k WHERE k.tenant_id=$1 AND k.revoked_at IS NULL \
                     AND ($2 OR EXISTS (SELECT 1 FROM room_grant g WHERE g.tenant_id=k.tenant_id AND g.holder=k.account AND g.profile=$3) \
                     OR EXISTS (SELECT 1 FROM module_carrier m WHERE m.tenant_id=k.tenant_id AND m.account=k.account)) ORDER BY k.id"
                ),
                &[&tenant, &all_credentials, &crate::backup::BACKUP_PROFILE],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let invitations: Vec<Uuid> = if all_credentials {
            tx.query(
                &format!(
                    "SELECT i.id FROM {INVITATIONS} i WHERE i.tenant_id=$1 AND i.used_at IS NULL AND i.revoked_at IS NULL ORDER BY i.id"
                ),
                &[&tenant],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect()
        } else {
            vec![]
        };
        let (mut revoked, mut withdrawn) = (0, 0);
        if !tokens.is_empty() || !invitations.is_empty() {
            let mut w = CredWrite::new(tenant, Uuid::nil());
            revoked = w.revoke_tokens(&*tx, &self.model, &tokens).await?;
            withdrawn = w.revoke_invitations(&*tx, &self.model, &invitations).await?;
            if let Some(txn) = w.txn() {
                let target = json!({"tokens": revoked, "invitations": withdrawn, "reason": reason}).to_string();
                crate::session::audit_line(
                    &*tx,
                    tenant,
                    txn,
                    0,
                    Some("base"),
                    Some("restore"),
                    Uuid::nil(),
                    "restore.tokens_revoked",
                    Some(&target),
                )
                .await?;
            }
        }
        // the index of hashes from the objects as they are now
        let (hashes, _, conflicts) = self.rebuild_token_hash_on(&*tx, Some(tenant)).await?;
        if conflicts > 0 {
            return Err(BaseError::conflict("restore.rows_conflict", "rows of the backup meet rows already in this instance")
                .with("table", "token_hash")
                .with("skipped", conflicts as i64));
        }
        let restored: i64 =
            tx.query_one(&format!("SELECT count(*) FROM {TOKENS} k WHERE k.tenant_id=$1"), &[&tenant]).await.map_err(db)?.get(0);
        // who can act in the tenant after the restore: the tokens that work, and the holders of
        // the profiles that rule it (to compare with what the operator expects)
        let usable: i64 = tx
            .query_one(&format!("SELECT count(*) FROM {TOKENS} k WHERE k.tenant_id=$1 AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at > now())"), &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        let mut access = serde_json::Map::new();
        access.insert("usableTokens".into(), json!(usable));
        for p in [crate::operator::OPERATOR_PROFILE, "base:admin", crate::backup::BACKUP_PROFILE] {
            let holders: Vec<Uuid> = tx
                .query("SELECT DISTINCT holder FROM room_grant WHERE tenant_id=$1 AND profile=$2 ORDER BY holder", &[&tenant, &p])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            access.insert(p.to_string(), json!(holders));
        }
        tx.commit().await.map_err(db)?;
        drop(c);
        // readable now by every backup reader with allTenants: a line in the tenant's audit
        if let Err(e) = self.note_backup_scopes(tenant).await {
            tracing::warn!(%tenant, error = %e.description, "audit lines for backup scopes not written");
        }
        // the ordinary module sync brings the tenant to the modules of this instance and opens
        // it (its sync record); a failure is repeated at the next start of the server
        let sync = match self.sync_modules_named(name).await {
            Ok(s) => serde_json::to_value(&s).unwrap_or_default(),
            Err(e) => json!({"error": e}),
        };
        Ok((
            tenant,
            json!({
                "until": until, "last": last, "rows": rows, "derived": derived,
                "purges": {"applied": purges, "later": later}, "redactions": redactions,
                "tokens": {"restored": restored, "revoked": revoked, "invitationsRevoked": withdrawn, "hashes": hashes, "reason": reason}, "moduleVersionsUnknown": unknown_versions, "exportId": origin,
                "operator": was_operator.then_some(operator),
                "access": access,
                "sync": sync,
            }),
        ))
    }

    /// Phase `contents`: the blobs every content row of the tenant names, current versions
    /// first, each checked against its hash. A blob missing in the directory or not matching its
    /// hash is reported, never a reason to stop. Only a `complete` run ends the wait: the
    /// missing blobs go to the tenant's audit, and a content still missing answers
    /// `content.lost`. Otherwise the run can be repeated while the directory still fills.
    /// Writes no rows of the tenant's data.
    async fn restore_contents(&self, dir: &Path, tenant: Uuid, complete: bool) -> Result<Value> {
        let rows = {
            let c = self.client().await?;
            c.query(
                "SELECT sha256, size, bool_or(valid_to IS NULL), array_agg(object_id ORDER BY object_id, valid_from), array_agg(valid_from ORDER BY object_id, valid_from) \
                 FROM content WHERE tenant_id=$1 GROUP BY sha256, size ORDER BY 3 DESC, 1, 2",
                &[&tenant],
            )
            .await
            .map_err(db)?
        };
        let fs = match self.files_opt() {
            Some(fs) => Some(fs),
            None if rows.is_empty() => None,
            None => return Err(invalid("restore.no_data_dir", "contents need the data directory of the instance")),
        };
        let (mut loaded, mut present) = (0, 0);
        // per object and version; the hash only for the report file
        let mut missing: Vec<Value> = vec![];
        for r in &rows {
            let (sha, size): (String, i64) = (r.get(0), r.get(1));
            let Some(fs) = fs else { break };
            // rows are checked when written; a name that is no hash is never looked up
            let Some(src) = blob_path(dir, &sha).filter(|_| size >= 0) else {
                let (objects, versions): (Vec<Uuid>, Vec<i64>) = (r.get(3), r.get(4));
                for (o, v) in objects.iter().zip(versions) {
                    missing.push(json!({"objectId": o, "version": v, "size": size, "problem": "name"}));
                }
                continue;
            };
            if fs.tenant_blob_path(tenant, &sha, size).is_file() {
                present += 1;
                continue;
            }
            // copied and checked in one pass: the instance never shares a file with the directory
            match fs.copy_tenant_checked(&src, tenant, &sha, size)? {
                Ok(()) => loaded += 1,
                Err(why) => {
                    let (objects, versions): (Vec<Uuid>, Vec<i64>) = (r.get(3), r.get(4));
                    for (o, v) in objects.iter().zip(versions) {
                        missing.push(json!({"objectId": o, "version": v, "size": size, "problem": why, "sha256": sha}));
                    }
                }
            }
        }
        // a tenant without contents (removed meanwhile) waits for nothing
        let done = complete || rows.is_empty();
        let mut lost = 0;
        if done {
            if complete && !missing.is_empty() {
                lost = missing.len();
                let contents: Vec<Value> = missing.iter().map(|m| json!({"objectId": m["objectId"], "version": m["version"]})).collect();
                let target = json!({"count": lost, "contents": contents}).to_string();
                self.audit_line(tenant, "restore", "restore.contents_missing", &target, "restore").await?;
            }
            self.client().await?.execute("DELETE FROM restore_pending WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?;
        }
        Ok(json!({"loaded": loaded, "present": present, "missing": missing.len(), "problems": missing, "complete": done, "lost": lost}))
    }

    /// Read the files of a tenant into the staging table: heads, rows and their keys, the
    /// column names of this instance. Stage the rows of the directory up to `until`; returns the last transaction of the
    /// directory, the purges and redactions after `until`, and the time of the first switch to
    /// development mode in any transaction of the directory.
    async fn stage(
        &self,
        tx: &tokio_postgres::Transaction<'_>,
        dir: &Path,
        src: Uuid,
        until: Option<i64>,
        cols: &HashMap<String, Vec<String>>,
    ) -> Result<(i64, Vec<Value>, Option<Value>)> {
        let base = dir.join("changes").join(src.to_string());
        let mut files: Vec<PathBuf> = std::fs::read_dir(&base)
            .map_err(|e| io(&base, e))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "ndjson"))
            .collect();
        files.sort();
        let maps: HashMap<String, BTreeMap<String, String>> = cols.iter().map(|(t, c)| (t.clone(), camel_map(c))).collect();
        // the tables of rooms and of structures, when structures hold the names
        let names: Option<(String, String)> =
            match (self.model.type_def(i3cm_core::catalog::ROOM), self.model.type_def(i3cm_core::catalog::STRUCTURE)) {
                (Some(r), Some(st)) if st.attributes.iter().any(|a| a.name == "name") => {
                    Some((crate::schema::type_table(r), crate::schema::type_table(st)))
                }
                _ => None,
            };
        let mut buf: Vec<Staged> = vec![];
        let mut later = vec![];
        let mut last: i64 = 0;
        let mut cur_txn: Option<i64> = None;
        let mut switched: Option<Value> = None;
        let gap = |expected: i64, found: i64| {
            invalid("restore.gap", "the transactions of the directory are not complete and ascending")
                .with("expected", expected)
                .with("found", found)
        };
        for f in &files {
            let reader = std::io::BufReader::new(std::fs::File::open(f).map_err(|e| io(f, e))?);
            for (i, l) in reader.lines().enumerate() {
                let l = l.map_err(|e| io(f, e))?;
                if l.trim().is_empty() {
                    continue;
                }
                let bad = |m: String| invalid("restore.bad_input", m).with("file", f.display().to_string()).with("line", i + 1);
                let line: Line = serde_json::from_str(&l).map_err(|e| bad(format!("not a row of changes: {e}")))?;
                if line.end == Some(true) {
                    continue;
                }
                let seq = line.seq.ok_or_else(|| bad("a row without seq".into()))?;
                if let Some(head) = &line.txn {
                    if seq != last + 1 {
                        return Err(gap(last + 1, seq));
                    }
                    last = seq;
                    if switched.is_none() && head.get().contains(crate::development::ACTION) {
                        let h: Value = serde_json::from_str(head.get()).unwrap_or(Value::Null);
                        if h["audit"].as_array().is_some_and(|a| a.iter().any(|x| x["action"] == crate::development::ACTION)) {
                            switched = Some(h["at"].clone());
                        }
                    }
                    if until.is_some_and(|u| seq > u) {
                        cur_txn = None;
                        continue;
                    }
                    let mut m: BTreeMap<String, Box<RawValue>> = serde_json::from_str(head.get()).map_err(|e| bad(format!("head: {e}")))?;
                    let audit = m.remove("audit");
                    let id: i64 = m.get("id").and_then(|v| v.get().parse().ok()).ok_or_else(|| bad("head without id".into()))?;
                    cur_txn = Some(id);
                    buf.push(staged(&maps, "txn", "txn", seq, id, m, &["id"])?);
                    if let Some(a) = audit {
                        let list: Vec<BTreeMap<String, Box<RawValue>>> =
                            serde_json::from_str(a.get()).map_err(|e| bad(format!("audit: {e}")))?;
                        for mut row in list {
                            row.insert("txn".into(), RawValue::from_string(id.to_string()).map_err(|e| bad(e.to_string()))?);
                            buf.push(staged(&maps, "txn_audit", "audit", seq, id, row, &["txn", "seq"])?);
                        }
                    }
                } else {
                    if seq != last || last == 0 {
                        return Err(gap(last, seq));
                    }
                    let table = line.table.as_deref().ok_or_else(|| bad("a row without table".into()))?;
                    let op = line.op.as_deref().ok_or_else(|| bad("a row without op".into()))?;
                    let row = line.row.as_ref().ok_or_else(|| bad("a row without row".into()))?;
                    let Some(txn) = cur_txn else {
                        // after --until: only purges and redactions are listed
                        if matches!(op, "purged" | "redacted") {
                            let v: Value = serde_json::from_str(row.get()).unwrap_or(Value::Null);
                            later.push(json!({"seq": seq, "op": op, "target": v["target"], "at": v["at"]}));
                        }
                        continue;
                    };
                    let spec = spec_of(table).filter(|s| s.part != Part::Txn).ok_or_else(|| {
                        invalid("restore.unknown_table", "a row names a table this instance does not back up").with("table", table)
                    })?;
                    if !["opened", "closed", "object", "state", "purged", "redacted"].contains(&op) {
                        return Err(bad(format!("unknown op {op}")));
                    }
                    let mut m: BTreeMap<String, Box<RawValue>> = serde_json::from_str(row.get()).map_err(|e| bad(format!("row: {e}")))?;
                    // a backup of an earlier version holds the name of a room in the rows of
                    // `base:Room`: it goes to those of `base:Structure`, which declares it now
                    if let Some((room, structure)) = &names
                        && table == room.as_str()
                        && m.contains_key("name")
                        && let Some(smap) = maps.get(structure)
                    {
                        let name = m.remove("name");
                        let mut sm: BTreeMap<String, Box<RawValue>> =
                            m.iter().filter(|(k, _)| *k != "name" && smap.contains_key(*k)).map(|(k, v)| (k.clone(), v.clone())).collect();
                        if let Some(n) = name {
                            sm.insert("name".into(), n);
                        }
                        let sspec = spec_of(structure).ok_or_else(|| {
                            invalid("restore.unknown_table", "no backup of the structures").with("table", structure.clone())
                        })?;
                        buf.push(staged(&maps, structure, op, seq, txn, sm, sspec.key)?);
                    }
                    buf.push(staged(&maps, table, op, seq, txn, m, spec.key)?);
                }
                if buf.len() >= 1000 {
                    flush(tx, &mut buf).await?;
                }
            }
        }
        flush(tx, &mut buf).await?;
        if last == 0 {
            return Err(invalid("restore.bad_input", "no transactions for the tenant in the directory").with("tenant", src.to_string()));
        }
        Ok((last, later, switched))
    }

    /// Every module the rows name is installed here, in the same or a newer version.
    /// Every module the rows name (active, with a version, with carriers) must be installed
    /// here, in the recorded version or a newer one.
    async fn check_modules(&self, tx: &tokio_postgres::Transaction<'_>) -> Result<()> {
        for r in tx
            .query(
                "SELECT CASE WHEN r.tbl='module_carrier' THEN r.data->>'module' ELSE r.data->>'name' END, max(CASE WHEN r.tbl='module_version' THEN r.data->>'version' END) \
                 FROM restore_row r WHERE r.tbl IN ('module_active','module_version','module_carrier') GROUP BY 1",
                &[],
            )
            .await
            .map_err(db)?
        {
            let (module, version): (String, Option<String>) = (r.get(0), r.get(1));
            let Some(m) = self.model.catalog.modules.iter().find(|m| m.name == module) else {
                return Err(invalid("restore.module_missing", "the tenant uses a module this instance does not have").with("module", module));
            };
            if crate::tenant::version_order(version.as_deref(), m.version.as_deref()) == Some(std::cmp::Ordering::Greater) {
                return Err(invalid("restore.module_older", "this instance has an older version of a module the tenant uses")
                    .with("module", module)
                    .with("recorded", version.unwrap_or_default())
                    .with("installed", m.version.clone().unwrap_or_default()));
            }
        }
        Ok(())
    }

    /// Apply the redactions staged up to `--until`, in order: each names an object (`target`)
    /// and per table the columns with the values (`summary.values`, columns in camel case) that
    /// replace those of every version of the object opened before it, and per text the
    /// replacement (`summary.texts`; null ends the text in those versions). A replaced content
    /// points to its replacement, so phase `contents` loads only that. Returns what was applied.
    async fn apply_redactions(&self, tx: &tokio_postgres::Transaction<'_>, cols: &HashMap<String, Vec<String>>) -> Result<Vec<Value>> {
        let mut out = vec![];
        for r in tx.query("SELECT seq, data FROM restore_row WHERE op='redacted' ORDER BY n", &[]).await.map_err(db)? {
            let (seq, d): (i64, Value) = (r.get(0), r.get(1));
            let target = d["target"].as_str().unwrap_or_default().to_string();
            if Uuid::parse_str(&target).is_err() {
                return Err(invalid("restore.bad_input", "a redaction without the id of its object").with("seq", seq));
            }
            let mut tables = vec![];
            for (table, patch) in d["summary"]["values"].as_object().into_iter().flatten() {
                let spec = spec_of(table).filter(|s| matches!(s.part, Part::PerObject | Part::TypeTables));
                let map = cols.get(table).filter(|_| spec.is_some()).map(|c| camel_map(c)).ok_or_else(|| {
                    invalid("restore.unknown_table", "a redaction names a table this instance cannot redact").with("table", table.clone())
                })?;
                let mut set = serde_json::Map::new();
                for (k, v) in patch.as_object().into_iter().flatten() {
                    let col = map
                        .get(k)
                        .filter(|c| !["tenant_id", "object_id", "valid_from", "valid_to"].contains(&c.as_str()))
                        .ok_or_else(|| {
                            invalid("restore.unknown_column", "a redaction names a column this instance does not have")
                                .with("table", table.clone())
                                .with("column", k.clone())
                        })?;
                    set.insert(col.clone(), v.clone());
                }
                let n = tx
                    .execute(
                        "UPDATE restore_row SET data = data || (SELECT coalesce(jsonb_object_agg(e.k, e.v), '{}'::jsonb) FROM jsonb_each($1::jsonb) e(k, v) WHERE restore_row.data ? e.k) \
                         WHERE tbl=$2 AND op='opened' AND seq < $3 AND data->>'object_id' = $4",
                        &[&Value::Object(set), &table, &seq, &target],
                    )
                    .await
                    .map_err(db)?;
                tables.push(json!({"table": table, "versions": n}));
            }
            // the texts: a string replaces the content of every earlier version, null ends the
            // text in every earlier version, as the redaction did in the rows it found
            let mut texts = vec![];
            for (name, v) in d["summary"]["texts"].as_object().into_iter().flatten() {
                let n = match v {
                    Value::Null => tx
                        .execute(
                            "DELETE FROM restore_row WHERE tbl='text_part' AND op='opened' AND seq < $1 AND data->>'object_id' = $2 AND data->>'text_type' = $3",
                            &[&seq, &target, name],
                        )
                        .await
                        .map_err(db)?,
                    Value::String(s) => tx
                        .execute(
                            "UPDATE restore_row SET data = jsonb_set(data, '{content}', to_jsonb($4::text)) \
                             WHERE tbl='text_part' AND op='opened' AND seq < $1 AND data->>'object_id' = $2 AND data->>'text_type' = $3",
                            &[&seq, &target, name, s],
                        )
                        .await
                        .map_err(db)?,
                    _ => {
                        return Err(invalid("restore.bad_input", "the replacement of a text in a redaction is a string or null")
                            .with("seq", seq)
                            .with("text", name.clone()));
                    }
                };
                texts.push(json!({"text": name, "versions": n}));
            }
            out.push(json!({"seq": seq, "target": target, "tables": tables, "texts": texts}));
        }
        Ok(out)
    }

    /// Give the staged current rows of type tables the deletion mark of their object, by the rule
    /// of [`crate::schema::deleted_rows_backfill`]. An earlier version deleted objects without
    /// marking these rows; the schema marked them in place, which no transaction carries, so a
    /// backup begun before still holds them unmarked. Unmarked they would keep unique values taken,
    /// or meet the object that has the value by now (`restore.rows_conflict`).
    async fn mark_deleted(&self, tx: &tokio_postgres::Transaction<'_>) -> Result<u64> {
        // a temporary table has no statistics of its own: without them the join of a large tenant
        // may be planned as a nested loop
        tx.batch_execute("ANALYZE restore_row").await.map_err(db)?;
        // `write_rows` takes the columns from `cols`: a row that did not name the mark gets it there
        tx.execute(
            "UPDATE restore_row x SET data = x.data || jsonb_build_object('deleted_at', s.data->'deleted_at'), \
             cols = CASE WHEN x.data ? 'deleted_at' THEN x.cols ELSE x.cols || ',deleted_at' END FROM restore_row s \
             WHERE s.tbl='object_state' AND s.op='opened' AND s.valid_to IS NULL AND s.data->>'deleted_at' IS NOT NULL \
             AND x.tbl LIKE 't\\_%' AND x.op='opened' AND x.valid_to IS NULL AND x.data->>'deleted_at' IS NULL \
             AND x.data->>'object_id' = s.data->>'object_id'",
            &[],
        )
        .await
        .map_err(db)
    }

    /// Write the staged rows into the tables, per table and set of columns.
    async fn write_rows(&self, tx: &tokio_postgres::Transaction<'_>, tenant: Uuid) -> Result<BTreeMap<String, u64>> {
        let groups: Vec<(String, String)> = tx
            .query("SELECT DISTINCT tbl, cols FROM restore_row ORDER BY 1, 2", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        for (tbl, cols) in groups {
            // entries of `purge_log` get a number of this instance
            let list: Vec<&str> = cols.split(',').filter(|c| !c.is_empty() && !(tbl == "purge_log" && *c == "id")).collect();
            let q = |c: &str| format!("\"{}\"", c.replace('"', "\"\""));
            let target = std::iter::once("tenant_id".to_string()).chain(list.iter().map(|c| q(c))).collect::<Vec<_>>().join(", ");
            let values = std::iter::once("$1".to_string())
                .chain(list.iter().map(|c| if *c == "valid_to" { "r.valid_to".to_string() } else { format!("p.{}", q(c)) }))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "INSERT INTO {t} ({target}) SELECT {values} FROM restore_row r, jsonb_populate_record(NULL::{t}, r.data) p WHERE r.tbl=$2 AND r.cols=$3 ORDER BY r.n ON CONFLICT DO NOTHING",
                t = q(&tbl)
            );
            let n = tx.execute(&sql, &[&tenant, &tbl, &cols]).await.map_err(db)?;
            // a row that meets one already there (ids and secrets unique in the instance) is
            // never dropped in silence: the tenant is refused, nothing written
            let staged: i64 =
                tx.query_one("SELECT count(*) FROM restore_row WHERE tbl=$1 AND cols=$2", &[&tbl, &cols]).await.map_err(db)?.get(0);
            if (n as i64) < staged {
                return Err(BaseError::conflict("restore.rows_conflict", "rows of the backup meet rows already in this instance")
                    .with("table", tbl.clone())
                    .with("skipped", staged - n as i64));
            }
            *counts.entry(tbl).or_default() += n;
        }
        Ok(counts)
    }

    /// What follows from the rows: ancestors of rooms, versions of objects, the tenant's clock,
    /// the numbers of the instance.
    async fn derive(
        &self,
        tx: &tokio_postgres::Transaction<'_>,
        tenant: Uuid,
        until: i64,
        cols: &HashMap<String, Vec<String>>,
    ) -> Result<Value> {
        let rooms = tx
            .execute(
                "INSERT INTO room_anc (tenant_id, room_id, anc_id, depth) \
                 WITH RECURSIVE rooms AS (SELECT DISTINCT object_id AS id FROM object_type WHERE tenant_id=$1 AND type_name='base:Room' AND valid_to IS NULL), \
                 up(room_id, anc_id, depth) AS (SELECT id, id, 0 FROM rooms \
                   UNION ALL SELECT u.room_id, p.room_id, u.depth + 1 FROM up u JOIN object_room p ON p.tenant_id=$1 AND p.object_id=u.anc_id AND p.origin='' AND p.valid_to IS NULL \
                   JOIN rooms x ON x.id=p.room_id WHERE u.depth < 64 AND p.room_id <> u.room_id) \
                 SELECT $1, room_id, anc_id, min(depth) FROM up GROUP BY room_id, anc_id ON CONFLICT DO NOTHING",
                &[&tenant],
            )
            .await
            .map_err(db)?;
        // the rights from the assignments; each person's own room from the assignment of
        // base:self the kernel made there
        let grants = crate::order::rebuild_room_grant_on(tx, &self.model, tenant).await?;
        let own_rooms = tx
            .execute(
                "INSERT INTO person_room (tenant_id, account, room_id) SELECT DISTINCT ON (g.holder) $1, g.holder, g.room_id FROM room_grant g \
                 WHERE g.tenant_id=$1 AND g.profile=$2 ORDER BY g.holder, g.room_id ON CONFLICT DO NOTHING",
                &[&tenant, &i3cm_core::catalog::SELF_PROFILE],
            )
            .await
            .map_err(db)?;
        // hidden objects: the last line hide or unhide of the audit trail per object (the reason
        // given when hiding is not in the trail and stays empty)
        let hidden = tx
            .execute(
                "INSERT INTO object_hidden (tenant_id, object_id, at, by_account, on_behalf_of) \
                 SELECT $1, x.object_id, x.at, x.identity, x.on_behalf_of FROM ( \
                   SELECT DISTINCT ON (a.target) a.target::uuid AS object_id, a.action, t.at, a.identity, a.on_behalf_of FROM txn_audit a \
                   JOIN txn t ON t.tenant_id=a.tenant_id AND t.id=a.txn \
                   WHERE a.tenant_id=$1 AND a.action IN ('hide', 'unhide') AND a.module IS NULL AND a.function IS NULL \
                   AND a.target ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' \
                   ORDER BY a.target, t.seq DESC, a.seq DESC) x \
                 JOIN object o ON o.tenant_id=$1 AND o.id=x.object_id WHERE x.action='hide' ON CONFLICT DO NOTHING",
                &[&tenant],
            )
            .await
            .map_err(db)?;
        // protected rooms: the last line protect or unprotect of the audit trail per room
        let protected = tx
            .execute(
                "INSERT INTO room_protect (tenant_id, room_id, at, by_account, on_behalf_of) \
                 SELECT $1, x.room_id, x.at, x.identity, x.on_behalf_of FROM ( \
                   SELECT DISTINCT ON (a.target) a.target::uuid AS room_id, a.action, t.at, a.identity, a.on_behalf_of FROM txn_audit a \
                   JOIN txn t ON t.tenant_id=a.tenant_id AND t.id=a.txn \
                   WHERE a.tenant_id=$1 AND a.action IN ('protect', 'unprotect') AND a.module IS NULL AND a.function IS NULL \
                   AND a.target ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' \
                   ORDER BY a.target, t.seq DESC, a.seq DESC) x \
                 JOIN object o ON o.tenant_id=$1 AND o.id=x.room_id WHERE x.action='protect' ON CONFLICT DO NOTHING",
                &[&tenant],
            )
            .await
            .map_err(db)?;
        tx.execute(
            "UPDATE object o SET last_txn = m.t FROM (SELECT object_id, max(txn) t FROM object_change WHERE tenant_id=$1 AND kind=0 GROUP BY object_id) m WHERE o.tenant_id=$1 AND o.id=m.object_id",
            &[&tenant],
        )
        .await
        .map_err(db)?;
        tx.execute(
            "INSERT INTO tenant_clock (tenant_id, seq) VALUES ($1,$2) ON CONFLICT (tenant_id) DO UPDATE SET seq=EXCLUDED.seq",
            &[&tenant, &until],
        )
        .await
        .map_err(db)?;
        let top: i64 = tx.query_one("SELECT coalesce(max(id), 0) FROM txn WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.get(0);
        advance_seq(tx, "txn_seq", top).await?;
        // reference tables as the schema has them (the serial `seq` of their rows)
        let mut refs: Vec<&String> =
            cols.iter().filter(|(t, c)| t.starts_with("r_") && c.iter().any(|c| c == "seq")).map(|(t, _)| t).collect();
        refs.sort();
        for tb in refs {
            let q = format!("\"{}\"", tb.replace('"', "\"\""));
            let r = tx
                .query_one(&format!("SELECT pg_get_serial_sequence($1, 'seq'), (SELECT coalesce(max(seq), 0) FROM {q})"), &[&q])
                .await
                .map_err(db)?;
            if let Some(name) = r.get::<_, Option<String>>(0) {
                advance_seq(tx, &name, r.get(1)).await?;
            }
        }
        Ok(json!({"roomAncestors": rooms, "roomGrants": grants, "ownRooms": own_rooms, "hidden": hidden, "protected": protected}))
    }
}

/// Move a sequence forward so that it hands out numbers above `target`; never backwards, also
/// while other sessions draw from it. A short way is walked with `nextval`; a long one is set,
/// past the value just drawn and never below the sequence's last value. (The walk's aggregate names the series' `g`, so it belongs to the subquery.)
async fn advance_seq(tx: &tokio_postgres::Transaction<'_>, seq: &str, target: i64) -> Result<()> {
    tx.query_one(
        "SELECT CASE WHEN a.t <= b.c THEN b.c WHEN a.t - b.c <= 10000 THEN (SELECT max(nextval(a.s) + 0 * g) FROM generate_series(1, a.t - b.c) g) ELSE setval(a.s, GREATEST(a.t, pg_sequence_last_value(a.s))) END \
         FROM (SELECT $1::text::regclass AS s, $2::bigint AS t) a, LATERAL (SELECT nextval(a.s) AS c) b",
        &[&seq, &target],
    )
    .await
    .map_err(db)?;
    Ok(())
}

/// A row with its column names of this instance, its key and its set of columns; unknown
/// columns refuse the restore before anything is written.
fn staged(
    maps: &HashMap<String, BTreeMap<String, String>>,
    table: &str,
    op: &str,
    seq: i64,
    txn: i64,
    row: BTreeMap<String, Box<RawValue>>,
    key: &[&str],
) -> Result<Staged> {
    let map = maps
        .get(table)
        .ok_or_else(|| invalid("restore.unknown_table", "a row names a table this instance does not have").with("table", table))?;
    let mut out: BTreeMap<String, Box<RawValue>> = BTreeMap::new();
    for (k, v) in row {
        let col = map.get(&k).ok_or_else(|| {
            invalid("restore.unknown_column", "a row names a column this instance does not have")
                .with("table", table)
                .with("column", k.clone())
        })?;
        if col == "tenant_id" {
            continue;
        }
        out.insert(col.clone(), v);
    }
    let key_text =
        key.iter().map(|k| out.get(*k).map(|v| v.get().to_string()).unwrap_or_else(|| "null".into())).collect::<Vec<_>>().join("|");
    let cols = out.keys().cloned().collect::<Vec<_>>().join(",");
    let data = serde_json::to_string(&out).map_err(|e| BaseError::internal(e.to_string()))?;
    Ok(Staged { seq, txn, tbl: table.to_string(), op: op.to_string(), key: key_text, cols, data })
}

async fn flush(tx: &tokio_postgres::Transaction<'_>, buf: &mut Vec<Staged>) -> Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    let seq: Vec<i64> = buf.iter().map(|s| s.seq).collect();
    let txn: Vec<i64> = buf.iter().map(|s| s.txn).collect();
    let tbl: Vec<&str> = buf.iter().map(|s| s.tbl.as_str()).collect();
    let op: Vec<&str> = buf.iter().map(|s| s.op.as_str()).collect();
    let key: Vec<&str> = buf.iter().map(|s| s.key.as_str()).collect();
    let cols: Vec<&str> = buf.iter().map(|s| s.cols.as_str()).collect();
    let data: Vec<&str> = buf.iter().map(|s| s.data.as_str()).collect();
    tx.execute(
        "INSERT INTO restore_row (seq, txn, tbl, op, key, cols, data) SELECT a, b, c, d, e, f, g::jsonb FROM unnest($1::bigint[], $2::bigint[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[]) WITH ORDINALITY AS u(a, b, c, d, e, f, g, o) ORDER BY o",
        &[&seq, &txn, &tbl, &op, &key, &cols, &data],
    )
    .await
    .map_err(db)?;
    buf.clear();
    Ok(())
}

/// The table list of the backup names every table of a schema (`tables`), or the names that
/// miss: used by the tests against a live schema.
pub fn unlisted<'a>(tables: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let listed: BTreeSet<&str> = TABLES.iter().map(|t| t.name).chain(crate::backup::NOT_IN_BACKUP.iter().map(|(t, _)| *t)).collect();
    tables.into_iter().filter(|t| !listed.contains(t) && spec_of(t).is_none()).map(String::from).collect()
}

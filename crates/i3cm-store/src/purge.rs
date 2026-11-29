//! Operator commands that remove data for good: a whole tenant, one object with its history and
//! parts, and file store blobs nothing refers to any more. They bypass versioning on purpose and
//! record who removed what and when, never the content.

use crate::context::db;
use crate::schema::ref_table;
use crate::Store;
use i3cm_core::{BaseError, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use uuid::Uuid;

/// Blobs younger than this are kept by `gc_blobs`: an order may be about to commit them. Storing
/// bytes that already exist refreshes the age.
pub const GC_MIN_AGE_SECS: u64 = 3600;

/// Advisory lock between `gc_blobs` (exclusive) and transactions that write content rows
/// (shared, held to their commit): the collector sees every committed reference.
pub const GC_LOCK: i64 = 0x6933_636d_6763_0001;

/// Tables of the current schema that carry all of the given columns.
async fn tables_with<C: tokio_postgres::GenericClient>(c: &C, cols: &[&str]) -> Result<Vec<String>> {
    let cols: Vec<String> = cols.iter().map(|s| s.to_string()).collect();
    let rows = c
        .query(
            "SELECT table_name::text FROM information_schema.columns WHERE table_schema = current_schema() AND column_name = ANY($1) \
             GROUP BY table_name HAVING count(DISTINCT column_name) = $2 ORDER BY table_name",
            &[&cols, &(cols.len() as i64)],
        )
        .await
        .map_err(db)?;
    Ok(rows.iter().map(|r| r.get(0)).collect())
}

fn quote(t: &str) -> String {
    format!("\"{}\"", t.replace('"', "\"\""))
}

impl Store {
    /// Remove a tenant with all its data, history, uploads, idempotent answers and events; then
    /// the blobs nothing refers to any more. Only a development tenant, or with `confirm` equal to
    /// its name.
    pub async fn purge_tenant(&self, name: &str, confirm: Option<&str>, who: &str) -> Result<Value> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let row = tx
            .query_opt("SELECT id, development FROM tenant WHERE name=$1 FOR UPDATE", &[&name])
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("tenant.unknown", "no such tenant").with("tenant", name))?;
        let (tenant, development): (Uuid, bool) = (row.get(0), row.get(1));
        if !development && confirm != Some(name) {
            return Err(BaseError::invalid("purge.not_confirmed", "only development tenants are purged without confirmation")
                .with("tenant", name)
                .hint("repeat with --confirm <tenant name>"));
        }
        // files of its uploads (staging) go after the commit
        let uploads: Vec<String> = tx.query("SELECT id FROM upload WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        tx.execute("DELETE FROM upload_part WHERE upload_id = ANY($1)", &[&uploads]).await.map_err(db)?;
        let mut counts = BTreeMap::new();
        for t in tables_with(&*tx, &["tenant_id"]).await? {
            if t == "purge_log" {
                continue;
            }
            let n = tx.execute(&format!("DELETE FROM {} WHERE tenant_id=$1", quote(&t)), &[&tenant]).await.map_err(db)?;
            if n > 0 {
                counts.insert(t, n);
            }
        }
        tx.execute("DELETE FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?;
        let summary = json!({"tenant": name, "id": tenant, "rows": counts, "uploads": uploads.len()});
        tx.execute("INSERT INTO purge_log (tenant_id, kind, target, who, summary) VALUES ($1,'tenant',$2,$3,$4)", &[&tenant, &name, &who, &summary])
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        if let Some(fs) = self.files_opt() {
            for u in &uploads {
                fs.remove_staging(u);
            }
        }
        let gc = self.gc_blobs(GC_MIN_AGE_SECS).await?;
        Ok(json!({"purged": summary, "gc": gc}))
    }

    /// Remove an object with all its versions, its parts (transitively, also former ones), its
    /// references, content and texts for good. The log records who, when and which ids, no
    /// content. Only in a development tenant, or with `confirm` equal to the tenant's name.
    pub async fn purge_object(&self, tenant_name: &str, id: Uuid, confirm: Option<&str>, who: &str) -> Result<Value> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let row = tx
            .query_opt("SELECT id, development FROM tenant WHERE name=$1", &[&tenant_name])
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("tenant.unknown", "no such tenant").with("tenant", tenant_name))?;
        let (tenant, development): (Uuid, bool) = (row.get(0), row.get(1));
        if !development && confirm != Some(tenant_name) {
            return Err(BaseError::invalid("purge.not_confirmed", "objects are purged without confirmation only in development tenants")
                .with("tenant", tenant_name)
                .hint("repeat with --confirm <tenant name> (operator surface: \"confirm\")"));
        }
        let exists = tx.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &id]).await.map_err(db)?.is_some();
        if !exists {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        // the object and every part it ever had
        let mut all = BTreeSet::from([id]);
        let mut todo = vec![id];
        while let Some(x) = todo.pop() {
            for r in self.model.catalog.references.iter().filter(|r| r.part_of) {
                for row in tx.query(&format!("SELECT DISTINCT a_id FROM {} WHERE tenant_id=$1 AND b_id=$2", ref_table(r)), &[&tenant, &x]).await.map_err(db)? {
                    let p: Uuid = row.get(0);
                    if all.insert(p) {
                        todo.push(p);
                    }
                }
            }
        }
        let ids: Vec<Uuid> = all.iter().copied().collect();
        let rooms: i64 = tx.query_one("SELECT count(*) FROM module_room WHERE tenant_id=$1 AND room_id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?.get(0);
        let root: Option<Uuid> = tx.query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.get(0);
        if rooms > 0 || root.is_some_and(|r| all.contains(&r)) {
            return Err(BaseError::invalid("purge.room_in_use", "the root room and rooms of modules cannot be purged"));
        }
        let mut counts = BTreeMap::new();
        for t in tables_with(&*tx, &["tenant_id", "object_id"]).await? {
            let n = tx.execute(&format!("DELETE FROM {} WHERE tenant_id=$1 AND object_id = ANY($2)", quote(&t)), &[&tenant, &ids]).await.map_err(db)?;
            if n > 0 {
                counts.insert(t, n);
            }
        }
        for t in tables_with(&*tx, &["tenant_id", "a_id", "b_id"]).await? {
            let n = tx.execute(&format!("DELETE FROM {} WHERE tenant_id=$1 AND (a_id = ANY($2) OR b_id = ANY($2))", quote(&t)), &[&tenant, &ids]).await.map_err(db)?;
            if n > 0 {
                counts.insert(t, n);
            }
        }
        let n = tx.execute("DELETE FROM assignment WHERE tenant_id=$1 AND carrier = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
        if n > 0 {
            counts.insert("assignment".into(), n);
        }
        tx.execute("DELETE FROM token WHERE tenant_id=$1 AND account = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
        // generators owned by or running as a purged account go with it
        let gens: Vec<Uuid> = tx
            .query("SELECT id FROM generator WHERE tenant_id=$1 AND (owner = ANY($2) OR identity = ANY($2))", &[&tenant, &ids])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if !gens.is_empty() {
            for t in ["generator_template", "generator_run", "generator_notice"] {
                tx.execute(&format!("DELETE FROM {t} WHERE tenant_id=$1 AND generator_id = ANY($2)"), &[&tenant, &gens]).await.map_err(db)?;
            }
            let n = tx.execute("DELETE FROM generator WHERE tenant_id=$1 AND id = ANY($2)", &[&tenant, &gens]).await.map_err(db)?;
            counts.insert("generator".into(), n);
        }
        tx.execute("DELETE FROM object WHERE tenant_id=$1 AND id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
        let summary = json!({"tenant": tenant_name, "ids": ids, "rows": counts});
        tx.execute("INSERT INTO purge_log (tenant_id, kind, target, who, summary) VALUES ($1,'object',$2,$3,$4)", &[&tenant, &id.to_string(), &who, &summary])
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        let gc = self.gc_blobs(GC_MIN_AGE_SECS).await?;
        Ok(json!({"purged": summary, "gc": gc}))
    }

    /// Remove blobs (file store and database) that no content version and no unassigned upload
    /// refers to; blobs younger than `min_age_secs` stay. Runs under the exclusive [`GC_LOCK`], so
    /// no content row can be committed between finding the references and deleting.
    pub async fn gc_blobs(&self, min_age_secs: u64) -> Result<Value> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        tx.execute("SELECT pg_advisory_xact_lock($1)", &[&GC_LOCK]).await.map_err(db)?;
        let mut keep: HashSet<String> = HashSet::new();
        for r in tx.query("SELECT DISTINCT sha256 FROM content", &[]).await.map_err(db)? {
            keep.insert(r.get(0));
        }
        // templates of generators keep the content they clone
        for r in tx.query("SELECT DISTINCT data->'content'->>'sha256' FROM generator_template WHERE data ? 'content'", &[]).await.map_err(db)? {
            if let Some(h) = r.get::<_, Option<String>>(0) {
                keep.insert(h);
            }
        }
        for r in tx.query("SELECT DISTINCT sha256 FROM upload WHERE sha256 IS NOT NULL AND state IN ('complete','completing','consumed')", &[]).await.map_err(db)? {
            keep.insert(r.get(0));
        }
        let keep_list: Vec<String> = keep.iter().cloned().collect();
        let age = min_age_secs as f64;
        let db_removed = tx
            .execute("DELETE FROM blob WHERE NOT (sha256 = ANY($1)) AND stored_at < now() - make_interval(secs => $2)", &[&keep_list, &age])
            .await
            .map_err(db)?;
        let mut files_removed = 0u64;
        let mut bytes = 0u64;
        if let Some(fs) = self.files_opt() {
            let root = fs.root().join("blobs");
            let min_age = std::time::Duration::from_secs(min_age_secs);
            let now = std::time::SystemTime::now();
            let mut dirs = vec![root];
            while let Some(d) = dirs.pop() {
                let Ok(rd) = std::fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    let Ok(md) = e.metadata() else { continue };
                    if md.is_dir() {
                        dirs.push(p);
                        continue;
                    }
                    let name = e.file_name().to_string_lossy().to_string();
                    if keep.contains(&name) {
                        continue;
                    }
                    let old = md.modified().ok().and_then(|m| now.duration_since(m).ok()).is_some_and(|a| a >= min_age);
                    if old && std::fs::remove_file(&p).is_ok() {
                        files_removed += 1;
                        bytes += md.len();
                    }
                }
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(json!({"databaseBlobs": db_removed, "files": files_removed, "bytes": bytes}))
    }
}

//! Operator commands that remove data for good: a whole tenant, one object with its history and
//! parts, and file store blobs nothing refers to any more. They bypass versioning on purpose and
//! record who removed what and when, never the content.

use crate::Store;
use crate::context::db;
use crate::schema::ref_table;
use i3cm_core::{BaseError, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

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
        // a tenant with an approved or running deployment stays until an operator stops it
        if let Some(d) = self.active_deployment_of(&*tx, tenant, None).await? {
            return Err(crate::hosts::deployment_active(d));
        }
        let mut counts = BTreeMap::new();
        // the global lock order: objects, then admins, then leases, then the tenant clock; the tenant's object
        // rows are locked first so running orders of the tenant finish or wait
        tx.query("SELECT id FROM object WHERE tenant_id=$1 ORDER BY id FOR UPDATE", &[&tenant]).await.map_err(db)?;
        // uploads with their parts: the rows deleted are exactly the ones whose parts go (an upload
        // opened meanwhile cannot keep parts without its row); their staging files go after the commit
        let uploads: Vec<String> = tx
            .query("DELETE FROM upload WHERE tenant_id=$1 RETURNING id", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        tx.execute("DELETE FROM upload_part WHERE upload_id = ANY($1)", &[&uploads]).await.map_err(db)?;
        if !uploads.is_empty() {
            counts.insert("upload".to_string(), uploads.len() as u64);
        }
        let mut tables = tables_with(&*tx, &["tenant_id"]).await?;
        // objects, then everything else (admins among it), then leases, then the clock
        let rank = |t: &str| match t {
            "object" => 0,
            "lease" => 2,
            "tenant_clock" => 3,
            _ => 1,
        };
        tables.sort_by_key(|t| (rank(t), t.clone()));
        for t in tables {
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
        tx.execute(
            "INSERT INTO purge_log (tenant_id, kind, target, who, summary) VALUES ($1,'tenant',$2,$3,$4)",
            &[&tenant, &name, &who, &summary],
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        if let Some(fs) = self.files_opt() {
            for u in &uploads {
                fs.remove_staging(u);
            }
        }
        // the tenant's blobs lie in its own directory: they go as a whole
        if let Some(fs) = self.files_opt() {
            let dir = fs.tenant_blob_dir(tenant);
            if let Err(e) = std::fs::remove_dir_all(&dir)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::error!(tenant = %tenant, error = %e, "removing the blobs of a purged tenant failed; remove the directory by hand");
            }
        }
        Ok(json!({"purged": summary}))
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
        let exists = tx.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id]).await.map_err(db)?.is_some();
        if !exists {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        // the object and every part it ever had, locked in id order (the order every writer
        // locks in); parts attached meanwhile are found by the next round. An account takes its
        // own room along, with everything that ever lay there (its settings, the assignment of
        // `base:self`)
        let mut all = BTreeSet::from([id]);
        let mut locked: BTreeSet<Uuid> = BTreeSet::new();
        loop {
            let rooms: Vec<Uuid> = tx
                .query(
                    "SELECT room_id FROM person_room WHERE tenant_id=$1 AND account = ANY($2)",
                    &[&tenant, &all.iter().copied().collect::<Vec<Uuid>>()],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            for row in tx
                .query("SELECT DISTINCT object_id FROM object_room WHERE tenant_id=$1 AND room_id = ANY($2)", &[&tenant, &rooms])
                .await
                .map_err(db)?
            {
                all.insert(row.get(0));
            }
            all.extend(rooms);
            let mut todo: Vec<Uuid> = all.iter().copied().collect();
            while let Some(x) = todo.pop() {
                use crate::parts::{By, Other, Valid};
                for l in crate::parts::links(&*tx, &self.model, tenant, By::Whole, &[x], Other::Any, Valid::Ever).await? {
                    if all.insert(l.part) {
                        todo.push(l.part);
                    }
                }
            }
            let new: Vec<Uuid> = all.difference(&locked).copied().collect();
            if new.is_empty() {
                break;
            }
            tx.query("SELECT id FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&tenant, &new])
                .await
                .map_err(db)?;
            locked.extend(new);
        }
        let mut ids: Vec<Uuid> = all.iter().copied().collect();
        let rooms: i64 = tx.query_one("SELECT (SELECT count(*) FROM module_room WHERE tenant_id=$1 AND room_id = ANY($2)) + (SELECT count(*) FROM person_room WHERE tenant_id=$1 AND room_id = ANY($2) AND NOT (account = ANY($2)))", &[&tenant, &ids]).await.map_err(db)?.get(0);
        let root: Option<Uuid> = tx.query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.get(0);
        if rooms > 0 || root.is_some_and(|r| all.contains(&r)) {
            return Err(BaseError::invalid(
                "purge.room_in_use",
                "the root room, rooms of modules and the own rooms of people cannot be purged (a person's room goes with the account)",
            )
            .hint("purge the objects inside instead"));
        }
        // a room that still holds objects or rooms (other than the purged ones) stays
        let inside: i64 = tx
            .query_one(
                "SELECT count(DISTINCT p.object_id) FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE p.tenant_id=$1 AND p.room_id = ANY($2) AND NOT (p.object_id = ANY($2)) AND p.valid_to IS NULL",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .get(0);
        if inside > 0 {
            return Err(BaseError::invalid("purge.room_in_use", "the room still holds objects")
                .with("objects", inside.to_string())
                .hint("move or purge the objects inside the room first"));
        }
        // a room with child rooms stays: the children would lose their parent and become
        // unreachable (a child room is never a part, so it is not in the purged set)
        let children: i64 = tx
            .query_one(
                "SELECT count(*) FROM room_anc a JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.room_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE a.tenant_id=$1 AND a.anc_id = ANY($2) AND a.depth=1 AND NOT (a.room_id = ANY($2))",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .get(0);
        if children > 0 {
            return Err(BaseError::invalid("purge.room_in_use", "the room still holds rooms")
                .with("rooms", children.to_string())
                .hint("move or purge the rooms inside the room first"));
        }
        // a frozen object stays, and so does a frozen part: frozen objects keep their data
        if let Some(row) = tx
            .query_opt(
                "SELECT object_id FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND frozen ORDER BY (object_id = $3) DESC, object_id LIMIT 1",
                &[&tenant, &ids, &id],
            )
            .await
            .map_err(db)?
        {
            return Err(BaseError::conflict("object.frozen", "an object the purge would remove (the object, a part of it, or for an account an object in its room) is frozen: purging is for objects that are not frozen")
                .with("id", row.get::<_, Uuid>(0).to_string())
                .hint("frozen objects keep their data and cannot be purged"));
        }
        // what a frozen object points to through a datum end stays (as for a delete)
        for r in &self.model.catalog.references {
            let mut sides = vec![("b_id", "a_id")];
            if r.is_datum(i3cm_core::catalog::Side::Target) {
                sides.push(("a_id", "b_id"));
            }
            for (here, there) in sides {
                let sql = format!(
                    "SELECT x.{there} FROM {} x JOIN object_state f ON f.tenant_id=x.tenant_id AND f.object_id=x.{there} AND f.valid_to IS NULL AND f.frozen \
                     WHERE x.tenant_id=$1 AND x.{here} = ANY($2) AND NOT (x.{there} = ANY($2)) AND x.valid_to IS NULL LIMIT 1",
                    ref_table(r)
                );
                if let Some(row) = tx.query_opt(&sql, &[&tenant, &ids]).await.map_err(db)? {
                    return Err(BaseError::conflict("object.frozen", "a frozen object points to the object")
                        .with("id", row.get::<_, Uuid>(0).to_string())
                        .hint("frozen objects keep their data, and what they point to stays"));
                }
            }
        }
        let carriers: i64 = tx
            .query_one("SELECT count(*) FROM module_carrier WHERE tenant_id=$1 AND account = ANY($2)", &[&tenant, &ids])
            .await
            .map_err(db)?
            .get(0);
        if carriers > 0 {
            return Err(BaseError::invalid("purge.carrier_in_use", "a carrier account of a module cannot be purged")
                .hint("carriers belong to their module; remove the module from the tenant instead"));
        }
        // the tokens and invitations of a purged account go with it: their objects and hashes
        let creds: Vec<Uuid> = tx
            .query("SELECT object_id FROM token_hash WHERE tenant_id=$1 AND account = ANY($2) AND NOT (object_id = ANY($2)) ORDER BY object_id", &[&tenant, &ids])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        tx.query("SELECT id FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&tenant, &creds])
            .await
            .map_err(db)?;
        ids.extend(creds);
        // generators owned by or running as a purged account go with it, with their templates
        let have_gens: bool = tx
            .query_one("SELECT to_regclass('t_base_generator') IS NOT NULL AND to_regclass('t_base_generatortemplate') IS NOT NULL", &[])
            .await
            .map_err(db)?
            .get(0);
        let gens: Vec<Uuid> = if have_gens {
            tx.query(
                "SELECT DISTINCT object_id FROM t_base_generator WHERE tenant_id=$1 AND (\"owner\"::uuid = ANY($2) OR \"identity\"::uuid = ANY($2)) AND NOT (object_id = ANY($2)) ORDER BY object_id",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect()
        } else {
            vec![]
        };
        if !gens.is_empty() {
            let mut gen_objects = gens.clone();
            for r in tx
                .query(
                    "SELECT DISTINCT object_id FROM t_base_generatortemplate WHERE tenant_id=$1 AND \"generator\"::uuid = ANY($2)",
                    &[&tenant, &gens],
                )
                .await
                .map_err(db)?
            {
                gen_objects.push(r.get(0));
            }
            // with the content the kernel kept for their templates
            let have_kept: bool = tx.query_one("SELECT to_regclass('t_base_templatecontent') IS NOT NULL", &[]).await.map_err(db)?.get(0);
            if have_kept {
                for r in tx
                    .query(
                        "SELECT DISTINCT object_id FROM t_base_templatecontent WHERE tenant_id=$1 AND \"template\"::uuid = ANY($2)",
                        &[&tenant, &gen_objects],
                    )
                    .await
                    .map_err(db)?
                {
                    gen_objects.push(r.get(0));
                }
            }
            gen_objects.sort();
            gen_objects.dedup();
            tx.query("SELECT id FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&tenant, &gen_objects])
                .await
                .map_err(db)?;
            ids.extend(gen_objects);
        }
        let mut counts = BTreeMap::new();
        if !gens.is_empty() {
            counts.insert("generator".to_string(), gens.len() as u64);
        }
        // an object an open transaction wrote waits for its end (or its rollback)
        if let Some(r) = tx
            .query_opt(
                "SELECT b.object_id, b.tx FROM tx_object b JOIN tx x ON x.tenant_id=b.tenant_id AND x.id=b.tx \
                 WHERE b.tenant_id=$1 AND b.object_id = ANY($2) AND x.state IN ('open', 'ending') LIMIT 1",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
        {
            let (oid, t): (Uuid, Uuid) = (r.get(0), r.get(1));
            return Err(BaseError::conflict("purge.in_transaction", "an open transaction has written the object")
                .with("id", oid.to_string())
                .with("transaction", t.to_string()));
        }
        let (rows, uploads) = purge_rows(&*tx, tenant, &ids).await?;
        counts.extend(rows);
        let summary = json!({"tenant": tenant_name, "ids": ids, "rows": counts});
        // a transaction of its own, numbered in the tenant (the clock last, after the objects):
        // the backup reads the purge as an event of the tenant
        let (txn, seq) = crate::session::clock(&*tx, tenant).await?;
        tx.execute("INSERT INTO txn (tenant_id, id, seq, function, tool) VALUES ($1,$2,$3,'purge',$4)", &[&tenant, &txn, &seq, &who])
            .await
            .map_err(db)?;
        tx.execute(
            "INSERT INTO purge_log (tenant_id, kind, target, who, summary, txn) VALUES ($1,'object',$2,$3,$4,$5)",
            &[&tenant, &id.to_string(), &who, &summary, &txn],
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        if let Some(fs) = self.files_opt() {
            for u in &uploads {
                fs.remove_staging(u);
            }
        }
        // blobs nobody names any more go with the next run of the collector (after its grace period)
        Ok(json!({"purged": summary}))
    }
}

/// Remove every row of `ids` and every row keyed on them (placements, versions of all tables
/// with an object id, references, rights derived from them, what they held as accounts) and the
/// objects themselves. Returns the rows removed per table and the uploads removed (their staging
/// files go after the commit). Also used to throw away the objects an explicit transaction
/// created.
pub(crate) async fn purge_rows<C: tokio_postgres::GenericClient>(
    tx: &C,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<(BTreeMap<String, u64>, Vec<String>)> {
    let mut counts = BTreeMap::new();
    // the room tree and placements in purged rooms (of objects deleted earlier) go with them
    tx.execute("DELETE FROM room_anc WHERE tenant_id=$1 AND room_id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
    tx.execute("DELETE FROM object_room WHERE tenant_id=$1 AND room_id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
    for t in tables_with(tx, &["tenant_id", "object_id"]).await? {
        let n = tx
            .execute(&format!("DELETE FROM {} WHERE tenant_id=$1 AND object_id = ANY($2)", quote(&t)), &[&tenant, &ids])
            .await
            .map_err(db)?;
        if n > 0 {
            counts.insert(t, n);
        }
    }
    for t in tables_with(tx, &["tenant_id", "a_id", "b_id"]).await? {
        let n = tx
            .execute(&format!("DELETE FROM {} WHERE tenant_id=$1 AND (a_id = ANY($2) OR b_id = ANY($2))", quote(&t)), &[&tenant, &ids])
            .await
            .map_err(db)?;
        if n > 0 {
            counts.insert(t, n);
        }
    }
    // rights derived from assignments of or for the purged objects
    let n = tx
        .execute(
            "DELETE FROM room_grant WHERE tenant_id=$1 AND (holder = ANY($2) OR assignment_id = ANY($2) OR room_id = ANY($2))",
            &[&tenant, &ids],
        )
        .await
        .map_err(db)?;
    if n > 0 {
        counts.insert("room_grant".into(), n);
    }
    let n = tx.execute("DELETE FROM person_room WHERE tenant_id=$1 AND account = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
    if n > 0 {
        counts.insert("person_room".into(), n);
    }
    // the protection of a purged room goes with it
    let n = tx.execute("DELETE FROM room_protect WHERE tenant_id=$1 AND room_id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
    if n > 0 {
        counts.insert("room_protect".into(), n);
    }
    let n = tx
        .execute("DELETE FROM rules_deferred WHERE tenant_id=$1 AND (room_id = ANY($2) OR object_id = ANY($2))", &[&tenant, &ids])
        .await
        .map_err(db)?;
    if n > 0 {
        counts.insert("rules_deferred".into(), n);
    }
    // what a purged account still held or left: locks, uploads (files after the commit),
    // drone errors, idempotent answers
    let uploads: Vec<String> = tx
        .query("SELECT id FROM upload WHERE tenant_id=$1 AND account = ANY($2)", &[&tenant, &ids])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect();
    tx.execute("DELETE FROM upload_part WHERE upload_id = ANY($1)", &[&uploads]).await.map_err(db)?;
    for (t, col) in [
        ("lease", "holder"),
        ("upload", "account"),
        ("drone_error", "account"),
        ("idempotency", "account"),
        ("wopi_session", "account"),
        ("wopi_buffer", "account"),
        ("failure_attempt", "object_id"),
    ] {
        let n = tx.execute(&format!("DELETE FROM {t} WHERE tenant_id=$1 AND {col} = ANY($2)"), &[&tenant, &ids]).await.map_err(db)?;
        if n > 0 {
            *counts.entry(t.to_string()).or_insert(0) += n;
        }
    }
    tx.execute("DELETE FROM object WHERE tenant_id=$1 AND id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
    Ok((counts, uploads))
}

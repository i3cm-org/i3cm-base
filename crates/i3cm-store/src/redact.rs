//! Redaction by the operator: values of one object replaced in every version, in place, without
//! new ids. Attributes, texts and the content of the object get the replacement the operator
//! names; references, types, placements and ids stay. The object is frozen afterwards (also one
//! whose type is never frozen otherwise, which the operator confirms), and the transaction is
//! recorded in `purge_log` with the replacements, never with the old values. The search index
//! rows and the stored idempotent answers that name the object go in the same transaction.

use crate::Store;
use crate::context::db;
use crate::read::types_of;
use crate::schema::{col, ref_table, type_table};
use crate::sql::{Param, param, refs};
use i3cm_core::values::{Col, to_val};
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The longest name of a table the database keeps: longer names are cut, and the backup names a
/// table as the database does.
const MAX_NAME: usize = 63;

/// The longest reason the log keeps.
const MAX_REASON: usize = 2000;

/// What one redaction replaces (the body of `i3cm-server redact --file` and of the operator route).
#[derive(Debug, Clone)]
pub struct Redaction {
    pub object: Uuid,
    pub reason: String,
    /// `"ns:Type.attribute"` → the replacement (`null` removes the value in every version).
    pub attributes: Map<String, Value>,
    /// Text type → the replacement (`null` ends the text in every version).
    pub texts: Map<String, Value>,
    pub content: Option<ContentReplacement>,
}

/// The replacement of the content: a pickup ticket of the tenant; with `delete_blob` the replaced
/// blobs go at once where nothing else names them.
#[derive(Debug, Clone)]
pub struct ContentReplacement {
    pub ticket: String,
    pub delete_blob: bool,
    /// The media type and file name of the replacement; otherwise those the upload was sent with.
    pub media_type: Option<String>,
    pub filename: Option<String>,
}

/// The longest name of who is responsible.
const MAX_WHO: usize = 200;

fn bad(msg: &str) -> BaseError {
    BaseError::invalid(
        "redact.bad_input",
        format!(
            "the redaction is {{\"object\", \"reason\", \"attributes\"?, \"texts\"?, \"content\"?: {{\"ticket\", \"deleteBlob\"?, \"mediaType\"?, \"filename\"?}}}}: {msg}"
        ),
    )
}

fn unknown(what: &str, name: &str) -> BaseError {
    BaseError::invalid("redact.unknown_attribute", format!("no such {what}, or the object carried no type with it in any version"))
        .with("attribute", name)
}

impl Redaction {
    /// Read a redaction from its JSON form.
    pub fn parse(v: &Value) -> Result<Redaction> {
        let o = v.as_object().ok_or_else(|| bad("an object is expected"))?;
        if let Some(k) = o.keys().find(|k| !["object", "reason", "attributes", "texts", "content"].contains(&k.as_str())) {
            return Err(bad("unknown field").with("field", k.clone()));
        }
        let object = o
            .get("object")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| bad("\"object\" names the id of the object"))?;
        let reason = o.get("reason").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string();
        if reason.is_empty() || reason.chars().count() > MAX_REASON {
            return Err(BaseError::invalid("redact.reason_required", "a redaction names its reason (1 to 2000 characters)"));
        }
        let map = |k: &str| -> Result<Map<String, Value>> {
            match o.get(k) {
                None | Some(Value::Null) => Ok(Map::new()),
                Some(Value::Object(m)) => Ok(m.clone()),
                Some(_) => Err(bad(&format!("\"{k}\" is an object"))),
            }
        };
        let (attributes, texts) = (map("attributes")?, map("texts")?);
        let content = match o.get("content") {
            None | Some(Value::Null) => None,
            Some(Value::Object(c)) => {
                if let Some(k) = c.keys().find(|k| !["ticket", "deleteBlob", "mediaType", "filename"].contains(&k.as_str())) {
                    return Err(bad("unknown field in \"content\"").with("field", k.clone()));
                }
                let ticket = c
                    .get("ticket")
                    .and_then(Value::as_str)
                    .ok_or_else(|| bad("\"content\" names the ticket of the replacement"))?
                    .to_string();
                let delete_blob = match c.get("deleteBlob") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err(bad("\"deleteBlob\" is true or false")),
                };
                let text = |k: &str| -> Result<Option<String>> {
                    match c.get(k) {
                        None | Some(Value::Null) => Ok(None),
                        Some(Value::String(x)) => Ok(Some(x.clone())),
                        Some(_) => Err(bad(&format!("\"{k}\" is a string"))),
                    }
                };
                let (media_type, filename) = (text("mediaType")?, text("filename")?);
                crate::blobs::UploadMeta { media_type: media_type.clone(), filename: filename.clone() }.check()?;
                Some(ContentReplacement { ticket, delete_blob, media_type, filename })
            }
            Some(_) => return Err(bad("\"content\" is an object")),
        };
        if attributes.is_empty() && texts.is_empty() && content.is_none() {
            return Err(bad("it names nothing to replace"));
        }
        Ok(Redaction { object, reason, attributes, texts, content })
    }
}

/// A column in camel case, as the backup names it.
fn camel(col: &str) -> String {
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

/// A table as the database names it (cut to its longest name in bytes, at a character boundary).
fn db_name(t: &str) -> String {
    let mut end = t.len().min(MAX_NAME);
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    t[..end].to_string()
}

/// Whether a media type fits the one a type declares for its content (`type/*` for a family).
fn media_fits(declared: &str, m: &str) -> bool {
    match declared.strip_suffix("/*") {
        Some(family) => m.split('/').next() == Some(family),
        None => crate::order::normalize_media_type(declared) == m,
    }
}

/// The refusal for an object that is never frozen otherwise, without the confirmation.
fn structure_error(id: Uuid, t: &str) -> BaseError {
    BaseError::conflict(
        "redact.freeze_structure",
        "a redaction freezes the object, and this one carries a type that is never frozen otherwise (for example an account, group or room): it stays unchangeable for good. It can no longer be purged (deleting it as a whole stays possible), an account can no longer be deactivated through its attributes, and what it points to through data ends can no longer be purged",
    )
    .with("id", id.to_string())
    .with("type", t)
}

impl Store {
    /// Redact one object of `tenant` (see the module docs) in one transaction; `freeze_structure`
    /// confirms freezing an object whose type is never frozen otherwise. `who` is recorded in the
    /// log and the transaction. The answer names the transaction, what was frozen, the versions
    /// changed per table, and for `deleteBlob` whether a replaced blob is still used elsewhere
    /// (`blobShared`); never a hash.
    pub async fn redact(&self, tenant: Uuid, r: &Redaction, freeze_structure: bool, who: &str) -> Result<Value> {
        let id = r.object;
        let who = who.trim();
        if who.is_empty() || who.chars().count() > MAX_WHO {
            return Err(BaseError::invalid("redact.who_required", "name who is responsible for the redaction (1 to 200 characters)"));
        }
        let _turn = self.write_turn(tenant).await;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        tx.batch_execute(&format!("SET LOCAL lock_timeout = '{}s'", crate::session::LOCK_WAIT_SECS)).await.map_err(db)?;
        let name: String = tx
            .query_opt("SELECT name FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("tenant.not_found", "unknown tenant").with("tenant", tenant.to_string()))?
            .get(0);
        if tx.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id]).await.map_err(db)?.is_none() {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        // the object and its current parts, locked in id order (the order every writer locks
        // in). A part attached before a round's lock is found by the next round; once the whole
        // is locked no part can be attached (linking a part locks its whole), so the last round
        // that finds nothing new sees every part
        let mut all = BTreeSet::from([id]);
        let mut locked: BTreeSet<Uuid> = BTreeSet::new();
        loop {
            let mut todo: Vec<Uuid> = all.iter().copied().collect();
            while let Some(x) = todo.pop() {
                for rd in self.model.catalog.references.iter().filter(|r| r.part_of) {
                    let sql = format!(
                        "SELECT x.a_id FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                         WHERE x.tenant_id=$1 AND x.b_id=$2 AND x.valid_to IS NULL",
                        ref_table(rd)
                    );
                    for row in tx.query(&sql, &[&tenant, &x]).await.map_err(db)? {
                        let p: Uuid = row.get(0);
                        if all.insert(p) {
                            todo.push(p);
                        }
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
        let ids: Vec<Uuid> = all.iter().copied().collect();
        let frozen: BTreeSet<Uuid> = tx
            .query(
                "SELECT object_id FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND frozen",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let to_freeze: Vec<Uuid> = ids.iter().copied().filter(|x| !frozen.contains(x)).collect();
        // only the redaction freezes a type that is never frozen otherwise, and only confirmed
        if !freeze_structure {
            for x in &to_freeze {
                let set = self.freeze_types(&*tx, tenant, *x).await?;
                if let Some(t) = self.model.no_freeze(set.keys()) {
                    return Err(structure_error(*x, &t));
                }
            }
        }

        // attributes: per table the columns with their new values, checked like a write
        let mut per_table: BTreeMap<String, Vec<(String, Param)>> = BTreeMap::new();
        let mut unique_room: BTreeSet<(String, String)> = BTreeSet::new();
        let mut columns: Vec<(String, String)> = vec![];
        for (key, v) in &r.attributes {
            let (tname, aname) = key.rsplit_once('.').ok_or_else(|| unknown("attribute", key))?;
            let def = self.model.type_def(tname).ok_or_else(|| unknown("attribute", key))?;
            let owner = self.model.defining_type(&def.name, aname).ok_or_else(|| unknown("attribute", key))?;
            let a = owner.attributes.iter().find(|x| x.name == aname).ok_or_else(|| unknown("attribute", key))?;
            let tb = type_table(owner);
            if columns.iter().any(|(t, n)| *t == tb && *n == a.name) {
                return Err(bad("two names for the same attribute").with("attribute", key.clone()));
            }
            let has: bool = tx
                .query_one(&format!("SELECT EXISTS (SELECT 1 FROM {tb} WHERE tenant_id=$1 AND object_id=$2)"), &[&tenant, &id])
                .await
                .map_err(db)?
                .get(0);
            if !has {
                return Err(unknown("attribute", key));
            }
            let val = to_val(a, v).map_err(|e| match e.error_id.as_str() {
                "value.required" => BaseError::invalid("redact.required", "a required attribute needs a replacement, not null")
                    .with("attribute", key.clone()),
                _ => {
                    let mut x = BaseError::invalid("redact.invalid_value", "the replacement does not fit the attribute")
                        .with("attribute", key.clone());
                    if let Some(why) = e.params.get("reason") {
                        x = x.with("reason", why.clone());
                    }
                    x
                }
            })?;
            per_table.entry(tb.clone()).or_default().push((col(&a.name), param(&val, Col::of(&a.vt), a.list)));
            columns.push((tb, a.name.clone()));
            if a.unique_in.as_deref() == Some("room") && !a.list {
                unique_room.insert((owner.name.clone(), a.name.clone()));
            }
            for t in &self.model.catalog.types {
                if t.unique_in_room.iter().any(|x| x == aname)
                    && self.model.defining_type(&t.name, aname).is_some_and(|o| o.name == owner.name)
                {
                    unique_room.insert((owner.name.clone(), a.name.clone()));
                }
            }
        }
        let mut versions: BTreeMap<String, u64> = BTreeMap::new();
        for (tb, sets) in per_table {
            let mut params: Vec<Param> = vec![Box::new(tenant), Box::new(id)];
            let mut assigns = vec![];
            for (c, p) in sets {
                params.push(p);
                assigns.push(format!("{c}=${}", params.len()));
            }
            let n = tx
                .execute(&format!("UPDATE {tb} SET {} WHERE tenant_id=$1 AND object_id=$2", assigns.join(", ")), &refs(&params))
                .await
                .map_err(db)?;
            versions.insert(db_name(&tb), n);
        }
        if let Some((t, a, _)) = crate::order::unique_in_room_conflict(&self.model, &*tx, tenant, id, &unique_room).await? {
            return Err(BaseError::conflict("integrity.not_unique", "another object in a room of this one has the replacement")
                .with("type", t)
                .with("attribute", a)
                .with("id", id.to_string()));
        }

        // texts: the replacement in every version, or none at all
        let mut texts = Map::new();
        for (name, v) in &r.texts {
            if self.model.text_type(name).is_none() {
                return Err(unknown("text", name));
            }
            let has: bool = tx
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3)",
                    &[&tenant, &id, name],
                )
                .await
                .map_err(db)?
                .get(0);
            if !has {
                return Err(unknown("text", name));
            }
            let n = match v {
                Value::Null => tx
                    .execute("DELETE FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3", &[&tenant, &id, name])
                    .await
                    .map_err(db)?,
                Value::String(s) => tx
                    .execute(
                        "UPDATE text_part SET content=$4 WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3",
                        &[&tenant, &id, name, s],
                    )
                    .await
                    .map_err(db)?,
                _ => {
                    return Err(BaseError::invalid("redact.invalid_value", "the replacement of a text is a string or null")
                        .with("attribute", name.clone()));
                }
            };
            *versions.entry("text_part".into()).or_default() += n;
            texts.insert(name.clone(), v.clone());
        }

        // the content: every version names the replacement; tickets on the replaced blobs and the
        // object's autosaves go with them
        let mut replaced: Vec<(String, i64)> = vec![];
        let mut content_values = None;
        let (mut tickets, mut autosaves) = (0u64, 0u64);
        if let Some(cr) = &r.content {
            let old: Vec<(String, i64)> = tx
                .query("SELECT DISTINCT sha256, size FROM content WHERE tenant_id=$1 AND object_id=$2", &[&tenant, &id])
                .await
                .map_err(db)?
                .iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect();
            if old.is_empty() {
                return Err(unknown("content", "content"));
            }
            // the rules an order follows: a type of the object with content now, a media type, and
            // the media type that type declares
            let set = types_of(&*tx, tenant, id, None).await?;
            let tables = self.model.table_types(&set.keys().cloned().collect());
            let ctype = tables.iter().filter_map(|t| self.model.type_def(t)).find(|d| d.content.is_some()).ok_or_else(|| {
                BaseError::invalid("type.no_such_part", "the object has no type with content now; its content cannot be replaced")
            })?;
            let picked = self.take_ticket(&*tx, tenant, &cr.ticket).await?;
            let given = cr.media_type.clone().or(picked.media_type.clone()).ok_or_else(|| {
                BaseError::invalid("content.media_type_missing", "the replacement needs a media type")
                    .hint("give \"mediaType\" in \"content\" or with the upload")
            })?;
            let media = crate::order::normalize_media_type(&given);
            if let Some(declared) = ctype.content.as_ref().and_then(|c| c.media_type.as_deref())
                && !media_fits(declared, &media)
            {
                return Err(BaseError::invalid(
                    "redact.invalid_value",
                    "the replacement's media type is not the one the type declares for its content",
                )
                .with("attribute", "content")
                .with("mediaType", media.clone())
                .with("allowed", declared));
            }
            let filename = cr.filename.clone().or(picked.filename.clone());
            let n = tx
                .execute(
                    "UPDATE content SET sha256=$3, size=$4, media_type=$5, filename=$6 WHERE tenant_id=$1 AND object_id=$2",
                    &[&tenant, &id, &picked.sha256, &picked.size, &media, &filename],
                )
                .await
                .map_err(db)?;
            versions.insert("content".into(), n);
            self.ensure_blob(tenant, &picked.sha256, picked.size, None)?;
            replaced = old.into_iter().filter(|(s, z)| !(*s == picked.sha256 && *z == picked.size)).collect();
            for (sha, size) in &replaced {
                tickets += tx
                    .execute("DELETE FROM pickup WHERE tenant_id=$1 AND sha256=$2 AND size=$3", &[&tenant, sha, size])
                    .await
                    .map_err(db)?;
            }
            autosaves = tx.execute("DELETE FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2", &[&tenant, &id]).await.map_err(db)?;
            content_values = Some(json!({"sha256": picked.sha256, "size": picked.size, "mediaType": media, "filename": filename}));
        }

        // the transaction of its own, numbered in the tenant (the clock last, after the objects)
        let (txn, seq) = crate::session::clock(&*tx, tenant).await?;
        tx.execute(
            "INSERT INTO txn (tenant_id, id, seq, module, function, tool) VALUES ($1,$2,$3,'base','redact',$4)",
            &[&tenant, &txn, &seq, &who],
        )
        .await
        .map_err(db)?;
        // frozen: a new state row per object not frozen yet; every object of the redaction gets a
        // version (`_version` rises, the history lists it)
        for x in &to_freeze {
            tx.execute(
                "WITH old AS (UPDATE object_state SET valid_to=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL RETURNING *) \
                 INSERT INTO object_state (tenant_id, object_id, deleted_at, frozen, valid_from) SELECT tenant_id, object_id, deleted_at, true, $3 FROM old",
                &[&tenant, x, &txn],
            )
            .await
            .map_err(db)?;
        }
        let bumped: Vec<Uuid> = std::iter::once(id).chain(to_freeze.iter().copied()).collect::<BTreeSet<_>>().into_iter().collect();
        tx.execute("UPDATE object SET last_txn=$3 WHERE tenant_id=$1 AND id = ANY($2)", &[&tenant, &bumped, &txn]).await.map_err(db)?;
        tx.execute("INSERT INTO object_change (tenant_id, object_id, txn, kind) SELECT $1, x, $3, 0 FROM unnest($2::uuid[]) x ON CONFLICT DO NOTHING", &[&tenant, &bumped, &txn])
            .await
            .map_err(db)?;
        crate::session::audit_line(
            &*tx,
            tenant,
            txn,
            0,
            Some("base"),
            Some("redact"),
            Uuid::nil(),
            "object.redacted",
            Some(&id.to_string()),
        )
        .await?;

        // the log: per table the columns (camel case) with their replacements as the rows now
        // hold them, the texts, the reason; never an old value
        let mut values = Map::new();
        for (tb, name) in &columns {
            let v: Option<Value> = tx
                .query_one(
                    &format!("SELECT to_jsonb(x.{}) FROM {tb} x WHERE x.tenant_id=$1 AND x.object_id=$2 LIMIT 1", col(name)),
                    &[&tenant, &id],
                )
                .await
                .map_err(db)?
                .get(0);
            let entry = values.entry(db_name(tb)).or_insert_with(|| Value::Object(Map::new()));
            entry[camel(name)] = v.unwrap_or(Value::Null);
        }
        if let Some(cv) = content_values {
            values.insert("content".into(), cv);
        }
        let summary = json!({"values": values, "texts": texts, "reason": r.reason, "frozen": to_freeze});
        tx.execute(
            "INSERT INTO purge_log (tenant_id, kind, target, who, summary, txn) VALUES ($1,'redact',$2,$3,$4,$5)",
            &[&tenant, &id.to_string(), &who, &summary, &txn],
        )
        .await
        .map_err(db)?;
        // the full-text index: every row of the object and its parts goes (also those of a deleted
        // object or of a type detached earlier, which a rebuild leaves alone), then the live ones
        // are built from the redacted state
        tx.execute("DELETE FROM search_doc WHERE tenant_id=$1 AND object_id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
        let ctx = self.kernel_ctx(tenant).await?;
        self.index_written(&*tx, &ctx, &ids.iter().copied().collect(), &BTreeSet::new(), txn).await?;
        // stored answers of idempotent orders that name the object or a part (they may hold its
        // values): the order is no longer answered from them
        let pattern: Vec<String> = ids.iter().map(|x| format!("%{x}%")).collect();
        let answers = tx
            .execute("DELETE FROM idempotency WHERE tenant_id=$1 AND response::text LIKE ANY($2)", &[&tenant, &pattern])
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        self.note_commit();

        let mut out = json!({
            "tenant": name, "object": id, "txn": txn, "seq": seq, "versions": versions, "frozen": to_freeze, "alreadyFrozen": frozen.contains(&id),
            "ticketsDropped": tickets, "autosavesDropped": autosaves, "answersDropped": answers,
        });
        // after the commit: a failure here leaves the redaction in force; it is reported, not
        // raised, so the caller keeps the transaction and the counts
        if r.content.as_ref().is_some_and(|c| c.delete_blob) {
            let (mut deleted, mut shared, mut warnings) = (0u64, false, vec![]);
            for (sha, size) in &replaced {
                match self.delete_blob_now(tenant, sha, *size).await {
                    Ok(true) => deleted += 1,
                    Ok(false) => shared = true,
                    Err(e) => {
                        tracing::error!(tenant = %tenant, txn, error = %e.description, "removing a replaced file after a redaction failed; the collector removes it later");
                        warnings.push(json!({"warning": "redact.delete_blob_failed", "description": "a replaced file could not be removed now; the redaction is in force, the collector removes the file after its grace period", "txn": txn}));
                    }
                }
            }
            out["blobsDeleted"] = json!(deleted);
            out["blobShared"] = json!(shared);
            if !warnings.is_empty() {
                out["warnings"] = json!(warnings);
            }
        }
        Ok(json!({"redacted": out}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redaction_is_read_strictly() {
        let id = Uuid::new_v4();
        let ok = Redaction::parse(&json!({"object": id, "reason": " court order ", "attributes": {"f:File.title": "xxx"}, "content": {"ticket": "tk_1", "deleteBlob": true}})).unwrap();
        assert_eq!((ok.object, ok.reason.as_str(), ok.content.as_ref().map(|c| c.delete_blob)), (id, "court order", Some(true)));
        let err = |v: Value| Redaction::parse(&v).unwrap_err().error_id;
        assert_eq!(err(json!({"object": id, "attributes": {"a.b": 1}})), "redact.reason_required");
        assert_eq!(err(json!({"object": id, "reason": "  ", "attributes": {"a.b": 1}})), "redact.reason_required");
        assert_eq!(err(json!({"object": id, "reason": "r"})), "redact.bad_input", "nothing to replace");
        assert_eq!(err(json!({"object": "x", "reason": "r", "texts": {"t": null}})), "redact.bad_input");
        assert_eq!(err(json!({"object": id, "reason": "r", "texts": {"t": null}, "extra": 1})), "redact.bad_input");
        assert_eq!(err(json!({"object": id, "reason": "r", "content": {"ticket": "tk", "deleteBlob": "yes"}})), "redact.bad_input");
        assert_eq!(err(json!({"object": id, "reason": "r", "content": {"deleteBlob": true}})), "redact.bad_input");
    }

    #[test]
    fn names_as_the_backup_has_them() {
        assert_eq!(camel("media_type"), "mediaType");
        assert_eq!(camel("lastName"), "lastName");
        assert_eq!(db_name(&"t".repeat(70)).len(), MAX_NAME);
    }
}

//! Types that become folder types in an update: a module's new version declares `extends
//! base:Folder` for a type that has objects already (the one change of supertypes an install
//! allows for a type with objects, see `install.supertype_changed`).
//!
//! Before the module's own sync in a tenant, the kernel gives every existing object of such a
//! type the parts `base:Folder` and `base:Structure` with the same id, and moves what the folder
//! type's `itemsFrom` and `nameFrom` name: the links of the reference the type's own part held
//! under `itemsFrom` become links of `base:Folder.items`, the value of its column `nameFrom`
//! becomes `base:Structure.name`, and the old values are ended (links) or emptied (the column) in
//! the same step. The schema no longer names them, so nothing reads them before (an old strong
//! reference protects nothing any more either).
//!
//! The move goes in pages of [`PAGE`] objects, each a transaction of its own (`function`
//! `migration` in the history, the kernel as the account), while the tenant is closed for the
//! running catalog. A page that fails fails the module's sync; the next sync takes up the objects
//! that still lack the folder part. Every object moved gets a version; its kinds in the version
//! list name `migration`. A frozen object is moved too: its content stays as it was, so the new
//! rows and links keep the versions of the values they replace (a frozen object's datum ends are
//! read as at its freezing). An object that is a room never becomes a folder this way
//! (`folder.attach_room`, the module's sync fails).

use crate::Store;
use crate::context::{begin_sql, db};
use crate::schema::{col, ident, ref_table, type_table};
use i3cm_core::catalog::{FOLDER, FOLDER_ITEMS, FolderTypeDef, Module, ROOM, STRUCTURE};
use i3cm_core::{BaseError, Model, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Objects per transaction of the move.
pub const PAGE: i64 = 500;

/// The id of the report entry.
pub const SUPERTYPE_ADDED: &str = "types.supertype_added";

/// What the move did for one type.
#[derive(Debug, Clone, Default)]
pub(crate) struct Moved {
    pub objects: i64,
    pub frozen: i64,
    pub items: u64,
    pub names: u64,
}

/// The table of the reference a folder type's own part held under `end` before.
fn old_ref_table(folder_type: &str, end: &str) -> String {
    format!("r_{}", ident(&format!("{folder_type}.{end}").replace([':', '.'], "_")))
}

fn attach_room(id: Uuid, t: &str) -> BaseError {
    BaseError::conflict("folder.attach_room", "a room becomes a folder only when it is created as one")
        .with("id", id.to_string())
        .with("type", t.to_string())
        .hint("a type whose objects are rooms does not get base:Folder later; give the new version of the module another folder type")
}

impl Store {
    /// The folder types of module `module` (its types below `base:Folder`): the types whose
    /// objects the move looks at.
    fn module_folder_types(&self, module: &str) -> Vec<String> {
        self.model
            .catalog
            .types
            .iter()
            .filter(|t| t.name != FOLDER && Model::module_of(&t.name) == module && self.model.is_a(&t.name, FOLDER))
            .map(|t| t.name.clone())
            .collect()
    }

    /// Whether the move may be due for module `m` in a tenant: it has folder types, and the
    /// tenant has not recorded this version of the module (a version recorded is synced, the
    /// move came before; a module without version is always looked at).
    async fn folder_move_due<C: GenericClient>(&self, c: &C, tenant: Uuid, m: &Module) -> Result<bool> {
        if self.module_folder_types(&m.name).is_empty() {
            return Ok(false);
        }
        let Some(want) = &m.version else { return Ok(true) };
        let had: Option<String> = c
            .query_opt("SELECT version FROM module_version WHERE tenant_id=$1 AND name=$2", &[&tenant, &m.name])
            .await
            .map_err(db)?
            .and_then(|r| r.get(0));
        Ok(had.as_ref() != Some(want))
    }

    /// The statement that finds objects of the types `$2` without a current `base:Folder` row,
    /// after `$3` in id order, at most `$4`.
    fn late_folder_sql(&self) -> Result<String> {
        let ftb = type_table(self.model.require_type(FOLDER)?);
        Ok(format!(
            "SELECT DISTINCT o.object_id FROM object_type o WHERE o.tenant_id=$1 AND o.type_name = ANY($2) AND o.valid_to IS NULL AND o.pending_tx IS NULL \
             AND o.object_id > $3 AND NOT EXISTS (SELECT 1 FROM {ftb} f WHERE f.tenant_id=o.tenant_id AND f.object_id=o.object_id AND f.valid_to IS NULL) \
             ORDER BY o.object_id LIMIT $4"
        ))
    }

    /// Per type of module `m`: how many objects the move would give the folder part (a dry run).
    pub(crate) async fn late_folder_counts<C: GenericClient>(&self, c: &C, tenant: Uuid, m: &Module) -> Result<BTreeMap<String, i64>> {
        if !self.folder_move_due(c, tenant, m).await? {
            return Ok(BTreeMap::new());
        }
        let types = self.module_folder_types(&m.name);
        let ftb = type_table(self.model.require_type(FOLDER)?);
        let rows = c
            .query(
                &format!(
                    "SELECT o.type_name, count(DISTINCT o.object_id) FROM object_type o WHERE o.tenant_id=$1 AND o.type_name = ANY($2) AND o.valid_to IS NULL AND o.pending_tx IS NULL \
                     AND NOT EXISTS (SELECT 1 FROM {ftb} f WHERE f.tenant_id=o.tenant_id AND f.object_id=o.object_id AND f.valid_to IS NULL) GROUP BY o.type_name"
                ),
                &[&tenant, &types],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    /// The report entries of a dry run: what the move would do.
    pub(crate) fn late_folder_dry_entries(module: &str, counts: &BTreeMap<String, i64>) -> Vec<Value> {
        counts
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(t, n)| {
                json!({"id": SUPERTYPE_ADDED, "params": {"module": module, "type": t, "supertype": FOLDER, "objects": n},
                    "description": format!("{module}: {t} extends {FOLDER} now; {n} objects get the folder part and their items and name moved")})
            })
            .collect()
    }

    /// Give every object of a folder type of module `m` that lacks it the folder part and move
    /// its items and name (see the module documentation), page by page; the report entries.
    pub(crate) async fn move_late_folders(&self, tenant: Uuid, m: &Module) -> Result<Vec<Value>> {
        {
            let c = self.client().await?;
            if !self.folder_move_due(&**c, tenant, m).await? {
                return Ok(vec![]);
            }
        }
        let types = self.module_folder_types(&m.name);
        let mut tally: BTreeMap<String, Moved> = BTreeMap::new();
        let mut after = Uuid::nil();
        while let Some(last) = self.move_page(tenant, &m.name, &types, after, &mut tally).await? {
            after = last;
        }
        Ok(tally
            .iter()
            .map(|(t, x)| {
                json!({"id": SUPERTYPE_ADDED,
                    "params": {"module": m.name, "type": t, "supertype": FOLDER, "objects": x.objects, "frozen": x.frozen, "items": x.items, "names": x.names},
                    "description": format!("{}: {t} extends {FOLDER} now; {} objects got the folder part ({} of them frozen), {} filed items and {} names moved",
                        m.name, x.objects, x.frozen, x.items, x.names)})
            })
            .collect())
    }

    /// One page of the move in a transaction of its own; the last object it went over, `None`
    /// when there was none left.
    async fn move_page(
        &self,
        tenant: Uuid,
        module: &str,
        types: &[String],
        after: Uuid,
        tally: &mut BTreeMap<String, Moved>,
    ) -> Result<Option<Uuid>> {
        let c = self.client().await?;
        c.batch_execute(begin_sql()).await.map_err(db)?;
        let mut page = BTreeMap::new();
        let res = self.move_page_in(&**c, tenant, module, types, after, &mut page).await;
        match res {
            Ok(Some(last)) => {
                c.batch_execute("COMMIT").await.map_err(db)?;
                for (t, x) in page {
                    let e: &mut Moved = tally.entry(t).or_default();
                    e.objects += x.objects;
                    e.frozen += x.frozen;
                    e.items += x.items;
                    e.names += x.names;
                }
                Ok(Some(last))
            }
            Ok(None) => {
                let _ = c.batch_execute("ROLLBACK").await;
                Ok(None)
            }
            Err(e) => {
                let _ = c.batch_execute("ROLLBACK").await;
                Err(e)
            }
        }
    }

    async fn move_page_in<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        module: &str,
        types: &[String],
        after: Uuid,
        tally: &mut BTreeMap<String, Moved>,
    ) -> Result<Option<Uuid>> {
        let m = &self.model;
        let ids: Vec<Uuid> =
            c.query(&self.late_folder_sql()?, &[&tenant, &types, &after, &PAGE]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        let Some(last) = ids.last().copied() else { return Ok(None) };
        // the objects first (in id order), then the tenant's write turn, as every writer locks
        c.query("SELECT id FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&tenant, &ids]).await.map_err(db)?;
        let mut carried: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
        for r in c
            .query(
                "SELECT object_id, type_name FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND pending_tx IS NULL",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
        {
            carried.entry(r.get(0)).or_default().insert(r.get(1));
        }
        for (id, ts) in &carried {
            if let Some(t) = ts.iter().find(|t| m.is_a(t, ROOM)) {
                let own = ts.iter().find(|x| types.contains(x)).unwrap_or(t);
                return Err(attach_room(*id, own));
            }
        }
        let (txn, seq) = crate::session::clock(c, tenant).await?;
        c.execute(
            "INSERT INTO txn (tenant_id, id, account, module, function, seq) VALUES ($1,$2,$3,$4,'migration',$5)",
            &[&tenant, &txn, &Uuid::nil(), &module, &seq],
        )
        .await
        .map_err(db)?;
        let states: BTreeMap<Uuid, (bool, Option<chrono::DateTime<chrono::Utc>>)> = c
            .query(
                "SELECT object_id, frozen, deleted_at FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), (r.get(1), r.get(2))))
            .collect();
        let stb = type_table(m.require_type(STRUCTURE)?);
        let ftb = type_table(m.require_type(FOLDER)?);
        let items = m.ref_def(FOLDER_ITEMS).ok_or_else(|| BaseError::internal("catalog lacks base:Folder.items"))?;
        let ntb = ref_table(items);
        // per folder type: the table of its own part, the column of the name and the table of
        // the items it stored before, where the database still has them
        let mut olds: BTreeMap<String, (String, Option<String>, Option<String>)> = BTreeMap::new();
        for id in &ids {
            let ts = carried.get(id).cloned().unwrap_or_default();
            let Some(t) = ts.iter().find(|x| types.contains(x)).cloned() else { continue };
            let (frozen, deleted) = states.get(id).copied().unwrap_or((false, None));
            let def: Option<&FolderTypeDef> = m.folder_types().map(|(_, f)| f).find(|f| m.set_is_a(&ts, &f.type_name));
            let old = match def {
                Some(f) => {
                    if !olds.contains_key(&f.type_name) {
                        let tb = type_table(m.require_type(&f.type_name)?);
                        let name = match &f.name_from {
                            Some(n) if has_column(c, &tb, n).await? => Some(n.clone()),
                            _ => None,
                        };
                        let links = match &f.items_from {
                            Some(e) => {
                                let r = old_ref_table(&f.type_name, e);
                                let there: bool = c.query_one("SELECT to_regclass($1) IS NOT NULL", &[&r]).await.map_err(db)?.get(0);
                                there.then_some(r)
                            }
                            None => None,
                        };
                        olds.insert(f.type_name.clone(), (tb, name, links));
                    }
                    olds.get(&f.type_name).cloned()
                }
                None => None,
            };
            // a frozen object keeps the versions of its values: the new rows stand where the
            // rows of its own part stand
            let from: i64 = match (&old, frozen) {
                (Some((tb, _, _)), true) => c
                    .query_opt(
                        &format!("SELECT valid_from FROM {tb} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
                        &[&tenant, id],
                    )
                    .await
                    .map_err(db)?
                    .map(|r| r.get(0))
                    .unwrap_or(txn),
                _ => txn,
            };
            let name: Option<String> = match &old {
                Some((tb, Some(n), _)) => c
                    .query_opt(
                        &format!("SELECT ({})::text FROM {tb} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", col(n)),
                        &[&tenant, id],
                    )
                    .await
                    .map_err(db)?
                    .and_then(|r| r.get(0)),
                _ => None,
            };
            let mut x = Moved { objects: 1, frozen: frozen as i64, ..Default::default() };
            // a current row of a part already there is left as it is
            let fresh = |tb: &str, extra: &str, vals: &str| {
                format!(
                    "INSERT INTO {tb} (tenant_id, object_id, valid_from, deleted_at{extra}) SELECT $1::uuid, $2::uuid, $3::bigint, $4::timestamptz{vals} \
                     WHERE NOT EXISTS (SELECT 1 FROM {tb} y WHERE y.tenant_id=$1 AND y.object_id=$2 AND y.valid_to IS NULL) ON CONFLICT DO NOTHING"
                )
            };
            let named = c
                .execute(&fresh(&stb, &format!(", {}", col("name")), ", $5::text"), &[&tenant, id, &from, &deleted, &name])
                .await
                .map_err(db)?;
            if named > 0 && name.is_some() {
                x.names += 1;
            }
            c.execute(&fresh(&ftb, "", ""), &[&tenant, id, &from, &deleted]).await.map_err(db)?;
            if let Some((tb, Some(n), _)) = &old {
                c.execute(
                    &format!(
                        "UPDATE {tb} SET {0} = NULL WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND {0} IS NOT NULL",
                        col(n)
                    ),
                    &[&tenant, id],
                )
                .await
                .map_err(db)?;
            }
            if let Some((_, _, Some(otb))) = &old {
                // `@weak`: a link to an object deleted since ends, except at a frozen folder; an
                // object is filed once
                x.items += c
                    .execute(
                        &format!(
                            "INSERT INTO {ntb} (tenant_id, id, a_id, b_id, valid_from) \
                             SELECT DISTINCT ON (l.b_id) $1, gen_random_uuid(), l.a_id, l.b_id, CASE WHEN $4 THEN l.valid_from ELSE $3 END FROM {otb} l \
                             WHERE l.tenant_id=$1 AND l.a_id=$2 AND l.valid_to IS NULL AND l.pending_tx IS NULL \
                             AND ($4 OR NOT EXISTS (SELECT 1 FROM object_state s WHERE s.tenant_id=l.tenant_id AND s.object_id=l.b_id AND s.valid_to IS NULL AND s.deleted_at IS NOT NULL)) \
                             AND NOT EXISTS (SELECT 1 FROM {ntb} n WHERE n.tenant_id=l.tenant_id AND n.a_id=l.a_id AND n.b_id=l.b_id AND n.valid_to IS NULL) \
                             ORDER BY l.b_id, l.valid_from"
                        ),
                        &[&tenant, id, &txn, &frozen],
                    )
                    .await
                    .map_err(db)?;
                c.execute(
                    &format!("UPDATE {otb} SET valid_to=$3 WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL AND pending_tx IS NULL"),
                    &[&tenant, id, &txn],
                )
                .await
                .map_err(db)?;
            }
            let e = tally.entry(t).or_default();
            e.objects += x.objects;
            e.frozen += x.frozen;
            e.items += x.items;
            e.names += x.names;
        }
        // a version of each object moved, named `migration` by the function of its transaction
        c.execute("UPDATE object SET last_txn=$3 WHERE tenant_id=$1 AND id = ANY($2)", &[&tenant, &ids, &txn]).await.map_err(db)?;
        c.execute(
            "INSERT INTO object_change (tenant_id, object_id, txn, kind) SELECT $1, x, $3, 0 FROM unnest($2::uuid[]) x ON CONFLICT DO NOTHING",
            &[&tenant, &ids, &txn],
        )
        .await
        .map_err(db)?;
        Ok(Some(last))
    }
}

/// Whether table `tb` has the column `name` (an attribute an earlier version declared).
async fn has_column<C: GenericClient>(c: &C, tb: &str, name: &str) -> Result<bool> {
    Ok(c.query_opt(
        "SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1) AND attname = $2 AND attnum > 0 AND NOT attisdropped",
        &[&tb, &name],
    )
    .await
    .map_err(db)?
    .is_some())
}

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
//! running catalog (an activation takes the tenant's sync lock for it). A page that fails fails
//! the module's sync; the next sync takes up the objects that still need the move. Whether the
//! move is due is decided by the data, not by the module version the tenant recorded: an object of
//! the type without a `base:Folder` row (current, or pending in an open transaction), or with a
//! value left in the old name column or a live link left in the old items table. An object that is a folder already through another type
//! is moved as well: the items are added to the ones it files (each object once), the name only
//! where it has none. An open explicit transaction with rows of the type or of the old name
//! column's table or the old items table (an object it created, a pending link or unlink), or
//! one that wrote or holds an object the move takes (`tx_object`), fails the module's sync with
//! `folder.move_blocked`; the next sync, after the transaction ended, moves
//! the objects. Every object moved gets a version; its kinds in the version
//! list name `migration`. A frozen object is moved too: its content stays as it was, so the new
//! rows and links keep the versions of the values they replace (a frozen object's datum ends are
//! read as at its freezing). A room without the folder part never becomes a folder this way
//! (`folder.attach_room`, the module's sync fails); a coincident room and folder is merged like
//! any other folder.

use crate::Store;
use crate::context::{begin_sql, db};
use crate::schema::{col, ident, ref_table, type_table};
use i3cm_core::catalog::{FOLDER, FOLDER_ITEMS, Module, ROOM, STRUCTURE};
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

    /// Where the folder type definitions that apply to `types` (one of them or one of their
    /// subtypes or supertypes) kept items and name before, keyed by the type they name: its own
    /// table, the column `nameFrom` and the table of the reference `itemsFrom`, where the database
    /// still has them.
    async fn folder_olds<C: GenericClient>(&self, c: &C, types: &[String]) -> Result<BTreeMap<String, Old>> {
        let m = &self.model;
        let mut out = BTreeMap::new();
        for (_, f) in m.folder_types() {
            if out.contains_key(&f.type_name) || !types.iter().any(|t| m.is_a(t, &f.type_name) || m.is_a(&f.type_name, t)) {
                continue;
            }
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
            out.insert(f.type_name.clone(), Old { tb, name, links });
        }
        Ok(out)
    }

    /// The condition on an object `o` that it still needs the move: no current `base:Folder` row
    /// (a pending one of an open transaction counts), or a value left in an old name column, or a
    /// live link left in an old items table (an object that got the folder part through another
    /// type meanwhile).
    fn late_cond(&self, olds: &BTreeMap<String, Old>) -> Result<String> {
        let ftb = type_table(self.model.require_type(FOLDER)?);
        let mut why = vec![format!(
            "NOT EXISTS (SELECT 1 FROM {ftb} f WHERE f.tenant_id=o.tenant_id AND f.object_id=o.object_id AND (f.valid_to IS NULL OR f.pending_tx IS NOT NULL))"
        )];
        for old in olds.values() {
            if let Some(n) = &old.name {
                why.push(format!(
                    "EXISTS (SELECT 1 FROM {} n WHERE n.tenant_id=o.tenant_id AND n.object_id=o.object_id AND n.valid_to IS NULL AND n.{} IS NOT NULL)",
                    old.tb,
                    col(n)
                ));
            }
            if let Some(l) = &old.links {
                why.push(format!(
                    "EXISTS (SELECT 1 FROM {l} l WHERE l.tenant_id=o.tenant_id AND l.a_id=o.object_id AND l.valid_to IS NULL)"
                ));
            }
        }
        Ok(format!("({})", why.join(" OR ")))
    }

    /// The statement that finds the objects of type `t` that need the move (rows not pending in
    /// an open transaction, see [`Self::late_cond`]). `paged`: after `$2` in id order, at most
    /// `$3`; otherwise all of them.
    fn late_folder_sql(&self, t: &str, olds: &BTreeMap<String, Old>, paged: bool) -> Result<String> {
        let ttb = type_table(self.model.require_type(t)?);
        let page = if paged { " AND o.object_id > $2 ORDER BY o.object_id LIMIT $3" } else { "" };
        Ok(format!(
            "SELECT o.object_id FROM {ttb} o WHERE o.tenant_id=$1 AND o.valid_to IS NULL AND o.pending_tx IS NULL AND {}{page}",
            self.late_cond(olds)?
        ))
    }

    /// Whether an open explicit transaction holds rows the move would miss or take half: a
    /// pending or ending row of type `t` of an object that needs the move (one created in the
    /// transaction included), an object that needs the move and that the transaction wrote or
    /// holds (`tx_object`: pending rows of its folder or structure part, say, when it is a folder
    /// already), a pending or ending link in an old items table, a pending or ending row with a
    /// value in an old name column.
    async fn move_held<C: GenericClient>(&self, c: &C, tenant: Uuid, t: &str, olds: &BTreeMap<String, Old>) -> Result<bool> {
        const OPEN: &str = "(o.pending_tx IS NOT NULL OR o.closing_tx IS NOT NULL)";
        let ttb = type_table(self.model.require_type(t)?);
        let late = self.late_cond(olds)?;
        let sql = format!(
            "SELECT 1 FROM {ttb} o WHERE o.tenant_id=$1 AND ({OPEN} OR (o.valid_to IS NULL AND EXISTS \
             (SELECT 1 FROM tx_object b WHERE b.tenant_id=o.tenant_id AND b.object_id=o.object_id))) AND {late} LIMIT 1"
        );
        if c.query_opt(&sql, &[&tenant]).await.map_err(db)?.is_some() {
            return Ok(true);
        }
        for old in olds.values() {
            if let Some(l) = &old.links
                && has_column(c, l, "pending_tx").await?
                && c.query_opt(&format!("SELECT 1 FROM {l} o WHERE o.tenant_id=$1 AND {OPEN} LIMIT 1"), &[&tenant])
                    .await
                    .map_err(db)?
                    .is_some()
            {
                return Ok(true);
            }
            if let Some(n) = &old.name {
                let sql = format!("SELECT 1 FROM {} o WHERE o.tenant_id=$1 AND {OPEN} AND o.{} IS NOT NULL LIMIT 1", old.tb, col(n));
                if c.query_opt(&sql, &[&tenant]).await.map_err(db)?.is_some() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Whether the move is due for module `m` in a tenant: an object of one of its folder types
    /// still needs it, or an open transaction holds one (the move then fails with
    /// `folder.move_blocked`). Decided by the data, not by the version the tenant recorded (a
    /// package built again under the same version moves too): a few probes per folder type, on
    /// the current rows of the type's own table.
    pub(crate) async fn folder_move_due<C: GenericClient>(&self, c: &C, tenant: Uuid, m: &Module) -> Result<bool> {
        let types = self.module_folder_types(&m.name);
        if types.is_empty() {
            return Ok(false);
        }
        let olds = self.folder_olds(c, &types).await?;
        for t in &types {
            let sql = self.late_folder_sql(t, &olds, true)?;
            if c.query_opt(&sql, &[&tenant, &Uuid::nil(), &1i64]).await.map_err(db)?.is_some()
                || self.move_held(c, tenant, t, &olds).await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Per type of module `m`: how many objects the move would give the folder part or move items
    /// or a name of (a dry run).
    pub(crate) async fn late_folder_counts<C: GenericClient>(&self, c: &C, tenant: Uuid, m: &Module) -> Result<BTreeMap<String, i64>> {
        let types = self.module_folder_types(&m.name);
        if types.is_empty() {
            return Ok(BTreeMap::new());
        }
        let olds = self.folder_olds(c, &types).await?;
        let mut out = BTreeMap::new();
        for t in &types {
            let sql = format!("SELECT count(*) FROM ({}) x", self.late_folder_sql(t, &olds, false)?);
            let n: i64 = c.query_one(&sql, &[&tenant]).await.map_err(db)?.get(0);
            out.insert(t.clone(), n);
        }
        Ok(out)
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
        let olds = {
            let c = self.client().await?;
            self.folder_olds(&**c, &types).await?
        };
        let mut tally: BTreeMap<String, Moved> = BTreeMap::new();
        for t in &types {
            let mut after = Uuid::nil();
            while let Some(last) = self.move_page(tenant, &m.name, t, &olds, after, &mut tally).await? {
                after = last;
            }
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
        t: &str,
        olds: &BTreeMap<String, Old>,
        after: Uuid,
        tally: &mut BTreeMap<String, Moved>,
    ) -> Result<Option<Uuid>> {
        let c = self.client().await?;
        c.batch_execute(&begin_sql()).await.map_err(db)?;
        let mut page = BTreeMap::new();
        let res = self.move_page_in(&**c, tenant, module, t, olds, after, &mut page).await;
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

    #[allow(clippy::too_many_arguments)]
    async fn move_page_in<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        module: &str,
        t: &str,
        olds: &BTreeMap<String, Old>,
        after: Uuid,
        tally: &mut BTreeMap<String, Moved>,
    ) -> Result<Option<Uuid>> {
        let m = &self.model;
        // an open explicit transaction with rows the move would miss or take half: the module's
        // sync fails and is tried again
        if self.move_held(c, tenant, t, olds).await? {
            return Err(move_blocked(module, t));
        }
        let ids: Vec<Uuid> =
            c.query(&self.late_folder_sql(t, olds, true)?, &[&tenant, &after, &PAGE]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        let Some(last) = ids.last().copied() else { return Ok(None) };
        let types = [t.to_string()];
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
        // a room that is a folder already (a coincident structure) gets the merge like any other
        // folder; one without the folder part never becomes one this way
        let ftb = type_table(m.require_type(FOLDER)?);
        let folders: BTreeSet<Uuid> = c
            .query(
                &format!("SELECT object_id FROM {ftb} WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL"),
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for (id, ts) in &carried {
            if folders.contains(id) {
                continue;
            }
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
        let items = m.ref_def(FOLDER_ITEMS).ok_or_else(|| BaseError::internal("catalog lacks base:Folder.items"))?;
        let ntb = ref_table(items);
        for id in &ids {
            let ts = carried.get(id).cloned().unwrap_or_default();
            let (frozen, deleted) = states.get(id).copied().unwrap_or((false, None));
            // every folder type definition the object carries: each one's old items and name
            let mine: Vec<&Old> = olds.iter().filter(|(ft, _)| m.set_is_a(&ts, ft)).map(|(_, o)| o).collect();
            // a frozen object keeps the versions of its values: the new rows stand where the
            // rows of its own part stand
            let from: i64 = match (mine.first(), frozen) {
                (Some(o), true) => c
                    .query_opt(
                        &format!("SELECT valid_from FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", o.tb),
                        &[&tenant, id],
                    )
                    .await
                    .map_err(db)?
                    .map(|r| r.get(0))
                    .unwrap_or(txn),
                _ => txn,
            };
            // the first name found that is not empty
            let mut name: Option<String> = None;
            for o in &mine {
                let Some(n) = &o.name else { continue };
                if name.is_some() {
                    break;
                }
                name = c
                    .query_opt(
                        &format!("SELECT ({})::text FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", col(n), o.tb),
                        &[&tenant, id],
                    )
                    .await
                    .map_err(db)?
                    .and_then(|r| r.get::<_, Option<String>>(0))
                    .filter(|v| !v.is_empty());
            }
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
            } else if named == 0
                && let Some(n) = name.as_deref()
            {
                // the object is a structure already (through another type): the name only where
                // it has none
                x.names += set_empty_name(c, m, &stb, tenant, *id, n, txn, frozen).await?;
            }
            c.execute(&fresh(&ftb, "", ""), &[&tenant, id, &from, &deleted]).await.map_err(db)?;
            for o in &mine {
                if let Some(n) = &o.name {
                    c.execute(
                        &format!(
                            "UPDATE {} SET {1} = NULL WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND {1} IS NOT NULL",
                            o.tb,
                            col(n)
                        ),
                        &[&tenant, id],
                    )
                    .await
                    .map_err(db)?;
                }
                let Some(otb) = &o.links else { continue };
                // `@weak`: a link to an object deleted since ends, except at a frozen folder; an
                // object is filed once (also one the folder files already)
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
            let e = tally.entry(t.to_string()).or_default();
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

/// Where a folder type kept its items and name before: the table of its own part, the column
/// `nameFrom` and the table of the reference `itemsFrom` (each where the database still has it).
#[derive(Debug, Clone)]
pub(crate) struct Old {
    tb: String,
    name: Option<String>,
    links: Option<String>,
}

/// `folder.move_blocked`: an open explicit transaction holds rows of a type that becomes a
/// folder type, or of what the move takes over.
fn move_blocked(module: &str, t: &str) -> BaseError {
    BaseError::conflict("folder.move_blocked", "an open transaction holds objects of a type that becomes a folder type")
        .with("module", module.to_string())
        .with("type", t.to_string())
        .hint("end or let expire the open transactions of the tenant; the next module sync moves the objects")
}

/// Set the name of the current `base:Structure` row of `id` (table `stb`) to `name` where it has
/// none: a new version of the row in transaction `txn`, in place for a frozen object (its values
/// keep their versions). 1 when the name was set.
#[allow(clippy::too_many_arguments)]
async fn set_empty_name<C: GenericClient>(
    c: &C,
    m: &Model,
    stb: &str,
    tenant: Uuid,
    id: Uuid,
    name: &str,
    txn: i64,
    frozen: bool,
) -> Result<u64> {
    let n = col("name");
    let empty = format!("({n} IS NULL OR ({n})::text = '')");
    if frozen {
        return c
            .execute(
                &format!("UPDATE {stb} SET {n} = $3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND {empty}"),
                &[&tenant, &id, &name],
            )
            .await
            .map_err(db);
    }
    let def = m.require_type(STRUCTURE)?;
    let mut cols = vec!["tenant_id".to_string(), "object_id".into(), "valid_from".into(), "deleted_at".into()];
    let mut exprs = vec!["tenant_id".to_string(), "object_id".into(), "$3".into(), "deleted_at".into()];
    for a in &def.attributes {
        let c = col(&a.name);
        exprs.push(if c == n { "$4".to_string() } else { c.clone() });
        cols.push(c);
    }
    c.execute(
        &format!(
            "WITH old AS (UPDATE {stb} SET valid_to=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND {empty} RETURNING *) \
             INSERT INTO {stb} ({}) SELECT {} FROM old",
            cols.join(","),
            exprs.join(",")
        ),
        &[&tenant, &id, &txn, &name],
    )
    .await
    .map_err(db)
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

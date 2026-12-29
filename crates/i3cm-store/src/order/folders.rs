//! Folders (`base:Folder`) in orders. A folder orders objects without giving rights: filing is a
//! link in `items`, a sub-folder is a part of its parent folder (`parent`), a top folder may be a
//! part of the object it belongs to (`of`, or a narrower `@partOf` reference of a module's folder
//! type). The rules the kernel keeps:
//!
//! - folders form trees over `parent`: no cycle (`folder.cycle`), no depth limit;
//! - a folder has at most one whole: `parent`, `of` or a module's own part reference
//!   (`folder.two_wholes`);
//! - a coincident structure (an object with `base:Room` and `base:Folder`) is created as one;
//!   `base:Folder` is never attached to an existing room (`folder.attach_room`); the kernel keeps
//!   its `parent` equal to the room's parent where that is a folder too, and refuses any other
//!   (`folder.coincident_parent`); its content are its placements, never `items`
//!   (`folder.coincident_items`); an orthogonal folder is not a sub-folder of one (a sub-folder of
//!   a coincident structure is a sub-room);
//! - the compartments of a folder type are created with each new folder of the type, and are
//!   neither renamed, moved nor deleted on their own (`folder.compartment_fixed`);
//! - a folder type's `accepts` limits what is filed in its folders and those below
//!   (`folder.type_not_accepted`).

use super::Exec;
use crate::context::db;
use crate::read::types_of;
use crate::schema::{col, ref_table, type_table};
use i3cm_core::catalog::{ANY, FOLDER, FOLDER_ITEMS, FOLDER_PARENT, ROOM, RefDef, STRUCTURE};
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The attribute of `base:Folder` that names the compartment a folder is.
const COMPARTMENT: &str = "compartment";

pub(crate) fn compartment_fixed(id: Uuid) -> BaseError {
    BaseError::conflict("folder.compartment_fixed", "a compartment is neither renamed, moved nor deleted on its own")
        .with("id", id.to_string())
        .hint("a compartment goes with its folder; file into it, or create a sub-folder in it")
}

fn coincident_parent(id: Uuid) -> BaseError {
    BaseError::conflict("folder.coincident_parent", "the parent folder of a coincident structure is the parent of its room")
        .with("id", id.to_string())
        .hint("move the room: the kernel sets the folder's parent with it; a sub-folder of a coincident structure is a sub-room, created with base:Room and base:Folder")
}

impl Exec<'_> {
    /// Whether object `id` carries `base:Room`, and whether it carries `base:Folder` (or a
    /// subtype).
    pub(super) async fn structure_of(&self, id: Uuid) -> Result<(bool, bool)> {
        let t = types_of(self.tx, self.tenant(), id, None).await?;
        Ok((t.contains_key(ROOM), self.m.set_is_a(t.keys(), FOLDER)))
    }

    /// The compartment key of folder `id`, if it is a compartment.
    pub(super) async fn compartment_of(&self, id: Uuid) -> Result<Option<String>> {
        let Some(def) = self.m.type_def(FOLDER) else { return Ok(None) };
        let sql = format!(
            "SELECT {} FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
            col(COMPARTMENT),
            type_table(def)
        );
        Ok(self.tx.query_opt(&sql, &[&self.tenant(), &id]).await.map_err(db)?.and_then(|r| r.get::<_, Option<String>>(0)))
    }

    /// The current parent folder of folder `id`.
    pub(super) async fn folder_parent_of(&self, id: Uuid) -> Result<Option<Uuid>> {
        let Some(def) = self.m.ref_def(FOLDER_PARENT) else { return Ok(None) };
        let sql = format!("SELECT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", ref_table(def));
        Ok(self.tx.query_opt(&sql, &[&self.tenant(), &id]).await.map_err(db)?.map(|r| r.get(0)))
    }

    /// Whether `anc` is object `id` itself or a whole above it, over any part reference (any
    /// depth).
    async fn whole_at_or_above(&self, id: Uuid, anc: Uuid) -> Result<bool> {
        if id == anc {
            return Ok(true);
        }
        let links: Vec<String> = self
            .m
            .catalog
            .references
            .iter()
            .filter(|r| r.part_of)
            .map(|r| format!("SELECT a_id, b_id FROM {} WHERE tenant_id=$1 AND valid_to IS NULL", ref_table(r)))
            .collect();
        if links.is_empty() {
            return Ok(false);
        }
        let sql = format!(
            "WITH RECURSIVE up(id) AS (SELECT $2::uuid UNION SELECT l.b_id FROM up JOIN ({}) l ON l.a_id=up.id) SELECT 1 FROM up WHERE id=$3 LIMIT 1",
            links.join(" UNION ALL ")
        );
        Ok(self.tx.query_opt(&sql, &[&self.tenant(), &id, &anc]).await.map_err(db)?.is_some())
    }

    /// The first part reference other than `except` over which `id` is a part now.
    async fn other_whole(&self, id: Uuid, except: &str) -> Result<Option<String>> {
        for r in self.m.catalog.references.iter().filter(|r| r.part_of && r.name != except) {
            let sql = format!("SELECT 1 FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL LIMIT 1", ref_table(r));
            if self.tx.query_opt(&sql, &[&self.tenant(), &id]).await.map_err(db)?.is_some() {
                return Ok(Some(r.name.clone()));
            }
        }
        Ok(None)
    }

    /// The types an object needs one of to be filed in folder `id`: those of the folder type of
    /// `id`, or of the nearest folder above it that has a folder type (none: any).
    async fn accepted_types(&self, id: Uuid) -> Result<Vec<String>> {
        let mut seen = BTreeSet::new();
        let mut cur = Some(id);
        while let Some(x) = cur {
            if !seen.insert(x) {
                break;
            }
            let types = types_of(self.tx, self.tenant(), x, None).await?;
            if let Some(f) = types.keys().find_map(|t| self.m.folder_type(t)) {
                return Ok(f.accepts.clone());
            }
            cur = self.folder_parent_of(x).await?;
        }
        Ok(vec![])
    }

    /// The rules for a link held by a folder, checked after the rights to link (see the module
    /// documentation).
    pub(super) async fn check_folder_link(
        &self,
        def: &RefDef,
        a: Uuid,
        b: Uuid,
        ta: &BTreeMap<String, bool>,
        tb: &BTreeMap<String, bool>,
    ) -> Result<()> {
        if self.kernel_folders || !self.m.set_is_a(ta.keys(), FOLDER) {
            return Ok(());
        }
        let coincident = ta.contains_key(ROOM);
        if def.name == FOLDER_ITEMS {
            if coincident {
                return Err(BaseError::conflict(
                    "folder.coincident_items",
                    "a coincident structure holds what lies in its room, it files nothing in items",
                )
                .with("folder", a.to_string())
                .hint("place the object in the room"));
            }
            let accepts = self.accepted_types(a).await?;
            if !accepts.is_empty() && !accepts.iter().any(|t| t == ANY || self.m.set_is_a(tb.keys(), t)) {
                return Err(BaseError::conflict("folder.type_not_accepted", "the folder does not take objects of this type")
                    .with("folder", a.to_string())
                    .with("accepts", accepts));
            }
            return Ok(());
        }
        if !def.part_of {
            return Ok(());
        }
        if def.name == FOLDER_PARENT {
            if coincident || tb.contains_key(ROOM) {
                return Err(coincident_parent(a));
            }
            if !self.new_objects.contains(&a) && self.compartment_of(a).await?.is_some() {
                return Err(compartment_fixed(a));
            }
            // a new sub-folder changes its parent folder: write on it, and not frozen
            if !self.new_objects.contains(&b) {
                let (_, pb) = self.live(b).await?;
                if !self.store.may_obj(self.tx, self.ctx, i3cm_core::catalog::Art::Write, FOLDER, &pb, b).await? {
                    return Err(super::denied(i3cm_core::catalog::Art::Write, FOLDER).with("id", b.to_string()));
                }
                self.not_frozen(b, None).await?;
            }
        }
        if def.name != FOLDER_PARENT && coincident {
            // a coincident structure is a part of nothing: it lies in its room's parent
            return Err(BaseError::conflict("folder.two_wholes", "a coincident structure lies in the parent of its room and is no part")
                .with("folder", a.to_string())
                .with("reference", def.name.clone()));
        }
        // no cycle over any part reference: a folder is no part of itself, nor of a part below it
        if self.whole_at_or_above(b, a).await? {
            return Err(BaseError::conflict("folder.cycle", "folders must form a tree")
                .with("folder", a.to_string())
                .hint("a folder cannot be placed in itself, in a folder below it, or at an object that is a part of it"));
        }
        if let Some(other) = self.other_whole(a, &def.name).await? {
            return Err(BaseError::conflict("folder.two_wholes", "a folder is a part of one whole only: its parent folder or its object")
                .with("folder", a.to_string())
                .with("reference", def.name.clone())
                .with("other", other)
                .hint("sub-folders hang only over parent; a top folder belongs to its object over of (or its folder type's reference)"));
        }
        Ok(())
    }

    /// The rules for ending a link held by a folder: the parent of a coincident structure is the
    /// kernel's, a compartment keeps its folder.
    pub(super) async fn check_folder_unlink(&self, def: &RefDef, a: Uuid) -> Result<()> {
        if self.kernel_folders || def.name != FOLDER_PARENT {
            return Ok(());
        }
        // the holder goes with a delete in this order: nothing to keep
        if crate::read::state_of(self.tx, self.tenant(), a, None).await?.is_none_or(|s| s.deleted.is_some()) {
            return Ok(());
        }
        if types_of(self.tx, self.tenant(), a, None).await?.contains_key(ROOM) {
            return Err(coincident_parent(a));
        }
        if self.compartment_of(a).await?.is_some() {
            return Err(compartment_fixed(a));
        }
        Ok(())
    }

    /// Values an order writes on folders (per defining type): `compartment` is the kernel's, and
    /// a compartment keeps its name. `id` is the object written, `new` whether this order created
    /// it.
    pub(super) async fn check_folder_values(&self, id: Uuid, values: &BTreeMap<String, Map<String, Value>>, new: bool) -> Result<()> {
        if self.kernel_folders {
            return Ok(());
        }
        if values.get(FOLDER).is_some_and(|v| v.contains_key(COMPARTMENT)) {
            return Err(compartment_fixed(id).with("attribute", COMPARTMENT));
        }
        if !new && values.get(STRUCTURE).is_some_and(|v| v.contains_key("name")) && self.compartment_of(id).await?.is_some() {
            return Err(compartment_fixed(id).with("attribute", "name"));
        }
        Ok(())
    }

    /// The parent folder of coincident structure `id` follows the parent of its room: that room,
    /// when it is a folder too, else none. Written by the kernel, without rights of the caller.
    pub(super) async fn sync_coincident_parent(&mut self, id: Uuid) -> Result<()> {
        let Some(def) = self.m.ref_def(FOLDER_PARENT) else { return Ok(()) };
        let (room, folder) = self.structure_of(id).await?;
        if !room || !folder {
            return Ok(());
        }
        let tenant = self.tenant();
        let up: Option<Uuid> = self
            .tx
            .query_opt("SELECT anc_id FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND depth=1", &[&tenant, &id])
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        let want = match up {
            Some(p) if self.structure_of(p).await?.1 => Some(p),
            _ => None,
        };
        if self.folder_parent_of(id).await? == want {
            return Ok(());
        }
        let tb = ref_table(def);
        // a link of this order goes without trace, an older one ends now
        self.tx
            .execute(
                &format!("DELETE FROM {tb} WHERE tenant_id=$1 AND a_id=$2 AND valid_from=$3 AND valid_to IS NULL"),
                &[&tenant, &id, &self.txn],
            )
            .await
            .map_err(db)?;
        self.tx
            .execute(
                &format!("UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL"),
                &[&tenant, &id, &self.txn],
            )
            .await
            .map_err(db)?;
        if let Some(p) = want {
            let rid = Uuid::new_v4();
            self.tx
                .execute(
                    &format!("INSERT INTO {tb} (tenant_id, id, a_id, b_id, valid_from) VALUES ($1,$2,$3,$4,$5)"),
                    &[&tenant, &rid, &id, &p, &self.txn],
                )
                .await
                .map_err(db)?;
            self.links.push(rid);
        }
        self.touched.insert(id);
        Ok(())
    }

    /// A sub-folder created in this order and linked to its parent folder lies where the parent
    /// lies: the placements of its own in rooms it now lies in through the parent end, so it
    /// moves with the parent alone (a placement of its own in another room stays).
    pub(super) async fn drop_own_placements_below(&mut self, id: Uuid) -> Result<()> {
        let here = self.placements(id).await?;
        for (r, _) in here.iter().filter(|(r, o)| o.is_empty() && here.iter().any(|(q, w)| q == r && w.starts_with("whole"))) {
            self.close_placement(id, *r, "").await?;
        }
        Ok(())
    }

    /// Placing a compartment in a room, taking it out of one or moving it: refused, it lies
    /// where its folder lies (`folder.compartment_fixed`).
    pub(super) async fn check_placing_folder(&self, id: Uuid) -> Result<()> {
        if self.kernel_folders || !self.structure_of(id).await?.1 || self.compartment_of(id).await?.is_none() {
            return Ok(());
        }
        if !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
            return Err(super::not_found(id));
        }
        Err(compartment_fixed(id))
    }

    /// Detaching a type from a folder: `base:Folder` stays on a coincident structure (its parent
    /// is the kernel's, `folder.coincident_fixed`) and on a compartment
    /// (`folder.compartment_fixed`). `cur` are the types before, `closure` after.
    pub(super) async fn check_folder_detach(&self, id: Uuid, cur: &BTreeMap<String, bool>, closure: &BTreeSet<String>) -> Result<()> {
        if self.kernel_folders || !cur.contains_key(FOLDER) || closure.contains(FOLDER) {
            return Ok(());
        }
        if cur.contains_key(ROOM) {
            return Err(BaseError::conflict("folder.coincident_fixed", "a coincident structure stays a folder until it is deleted")
                .with("id", id.to_string())
                .hint("delete the coincident structure instead"));
        }
        if self.compartment_of(id).await?.is_some() {
            return Err(compartment_fixed(id));
        }
        Ok(())
    }

    /// After a folder type was detached from folder `id` (`cur` the types before, `closure`
    /// after): its compartments that the folder type in force no longer declares become free
    /// sub-folders (their content stays), as when an update of the module drops a compartment.
    pub(super) async fn release_compartments(&mut self, id: Uuid, cur: &BTreeMap<String, bool>, closure: &BTreeSet<String>) -> Result<()> {
        let before = cur.keys().find_map(|t| self.m.folder_type(t)).map(|f| f.type_name.clone());
        let after = closure.iter().find_map(|t| self.m.folder_type(t));
        if before.is_none() || after.map(|f| &f.type_name) == before.as_ref() {
            return Ok(());
        }
        let keep: BTreeSet<String> = after.map(|f| f.compartments.iter().map(|c| c.key.clone()).collect()).unwrap_or_default();
        let Some(def) = self.m.ref_def(FOLDER_PARENT) else { return Ok(()) };
        let sql = format!("SELECT a_id FROM {} WHERE tenant_id=$1 AND b_id=$2 AND valid_to IS NULL", ref_table(def));
        let kids: Vec<Uuid> = self.tx.query(&sql, &[&self.tenant(), &id]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        for k in kids {
            if self.compartment_of(k).await?.is_some_and(|key| !keep.contains(&key)) {
                let mut v = Map::new();
                v.insert(COMPARTMENT.into(), Value::Null);
                self.version_type_row(k, FOLDER, &v, None).await?;
                self.touched.insert(k);
            }
        }
        Ok(())
    }

    /// The compartments of the folder type of folder `id` (orthogonal only, new or one the type
    /// was attached to), created by the kernel as its sub-folders where the folder lies (only
    /// those it has no compartment for yet): `compartment` is the key, `name` the title
    /// (English, else any, else the key).
    pub(super) async fn create_compartments(&mut self, id: Uuid) -> Result<()> {
        let types = types_of(self.tx, self.tenant(), id, None).await?;
        if types.contains_key(ROOM) {
            return Ok(());
        }
        let Some(ft) = types.keys().find_map(|t| self.m.folder_type(t)) else { return Ok(()) };
        if ft.compartments.is_empty() {
            return Ok(());
        }
        let compartments = ft.compartments.clone();
        // created where the folder lies; linked to it, they lie there through it alone
        let mut rooms: Vec<Uuid> = self.placements(id).await?.into_iter().map(|(r, _)| r).collect();
        let mut once = BTreeSet::new();
        rooms.retain(|r| once.insert(*r));
        if rooms.is_empty() {
            return Ok(());
        }
        // the keys it has already (a folder type attached to a folder that had sub-folders)
        let mut have = BTreeSet::new();
        if let Some(def) = self.m.ref_def(FOLDER_PARENT) {
            let sql = format!("SELECT a_id FROM {} WHERE tenant_id=$1 AND b_id=$2 AND valid_to IS NULL", ref_table(def));
            let kids: Vec<Uuid> = self.tx.query(&sql, &[&self.tenant(), &id]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
            for k in kids {
                if let Some(key) = self.compartment_of(k).await? {
                    have.insert(key);
                }
            }
        }
        let before = std::mem::replace(&mut self.kernel_folders, true);
        let r = async {
            for c in compartments.iter().filter(|c| !have.contains(&c.key)) {
                let cid = Uuid::new_v4();
                let mut values = Map::new();
                values.insert("name".into(), Value::String(c.title_in("en")));
                values.insert(COMPARTMENT.into(), Value::String(c.key.clone()));
                let types: BTreeMap<String, Map<String, Value>> = [(FOLDER.to_string(), values)].into();
                Box::pin(self.create_in(cid, &rooms, &types)).await?;
                Box::pin(self.link(FOLDER_PARENT, &cid.to_string(), &id.to_string(), &None)).await?;
            }
            Ok(())
        }
        .await;
        self.kernel_folders = before;
        r
    }
}

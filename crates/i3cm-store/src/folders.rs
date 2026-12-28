//! Reading folders (`base:Folder`): the top folders a caller reads, one folder with its
//! compartments and path, its sub-folders and what it files. A folder gives no rights: every
//! entry is an object the caller reads on its own rights; of what is filed the caller learns only
//! how many entries it cannot read (`hidden`), never which.
//!
//! A coincident structure (an object with `base:Room` and `base:Folder`) holds what lies in its
//! room instead of `items`. Its folder operations are those of its room kind, which come later:
//! until then it lists its content but takes no folder operation (`folder.coincident`).

use crate::Store;
use crate::context::{Ctx, db};
use crate::read::{state_of, types_of};
use crate::schema::{col, ref_table, type_table};
use i3cm_core::catalog::{Art, FOLDER, FOLDER_ITEMS, FOLDER_PARENT, Model, ROOM, STRUCTURE};
use i3cm_core::{BaseError, Result};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use tokio_postgres::GenericClient;
use tokio_postgres::types::ToSql;
use uuid::Uuid;

/// Most entries of one page of a folder list.
pub const MAX_PAGE: i64 = 500;
/// Entries of a page when the caller names no limit.
pub const DEFAULT_PAGE: i64 = 100;

/// The answer for a folder that does not exist or that the caller cannot read.
pub fn folder_unknown(id: Uuid) -> BaseError {
    BaseError::not_found("object.not_found", "object not found").with("id", id.to_string())
}

/// The refusal of a folder operation on a coincident structure: its room kind brings the
/// operations (`folderOperations`); without them the folder routes take none.
pub fn coincident(id: Uuid) -> BaseError {
    BaseError::conflict("folder.coincident", "a coincident structure is changed through its room, or the operations of its room kind")
        .with("folder", id.to_string())
        .hint("place the object in the room or take it out of it (place, remove, move); a room kind may offer folder operations")
}

/// The answer for an entry a caller wants to take out of a folder that is not filed there, or
/// that it cannot read: the same for both.
pub fn item_unknown(folder: Uuid, object: Uuid) -> BaseError {
    BaseError::not_found("folder.item_unknown", "the folder files no such object")
        .with("folder", folder.to_string())
        .with("object", object.to_string())
}

/// One page of entries and where the next one starts (`None`: the last page).
pub struct Page {
    pub entries: Vec<Value>,
    pub next: Option<Uuid>,
}

/// The kinds of objects a coincident structure does not show as its content: rooms below it are
/// its sub-folders, and what shapes rights is no file.
const NOT_CONTENT: [&str; 4] = [ROOM, "base:Group", "base:GroupMembership", "base:Assignment"];

impl Store {
    /// Whether `id` is a live folder the caller reads; with its types.
    async fn readable_folder<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<std::collections::BTreeMap<String, bool>> {
        let types = types_of(c, ctx.tenant, id, None).await?;
        if !self.model.set_is_a(types.keys(), FOLDER) || !self.readable_on(c, ctx, id).await? {
            return Err(folder_unknown(id));
        }
        Ok(types)
    }

    /// Whether object `id` is frozen.
    async fn frozen<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<bool> {
        Ok(c.query_opt("SELECT frozen FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&tenant, &id])
            .await
            .map_err(db)?
            .is_some_and(|r| r.get::<_, bool>(0)))
    }

    /// The current name of structure `id`.
    async fn structure_name<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<String>> {
        let Some(def) = self.model.type_def(STRUCTURE) else { return Ok(None) };
        let sql = format!("SELECT \"name\" FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", type_table(def));
        Ok(c.query_opt(&sql, &[&tenant, &id]).await.map_err(db)?.and_then(|r| r.get::<_, Option<String>>(0)))
    }

    /// The compartment key of folder `id`, if it is one.
    async fn compartment_key<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<String>> {
        let Some(def) = self.model.type_def(FOLDER) else { return Ok(None) };
        let sql =
            format!("SELECT {} FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", col("compartment"), type_table(def));
        Ok(c.query_opt(&sql, &[&tenant, &id]).await.map_err(db)?.and_then(|r| r.get::<_, Option<String>>(0)))
    }

    /// The parent folder of folder `id`.
    async fn parent_folder<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<Uuid>> {
        let Some(def) = self.model.ref_def(FOLDER_PARENT) else { return Ok(None) };
        let sql = format!("SELECT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", ref_table(def));
        Ok(c.query_opt(&sql, &[&tenant, &id]).await.map_err(db)?.map(|r| r.get(0)))
    }

    /// The folder type in force at folder `id`: its own, else the nearest folder's above it.
    async fn folder_type_at<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<&i3cm_core::catalog::FolderTypeDef>> {
        let mut seen = BTreeSet::new();
        let mut cur = Some(id);
        while let Some(x) = cur {
            if !seen.insert(x) {
                break;
            }
            let types = types_of(c, tenant, x, None).await?;
            if let Some(f) = types.keys().find_map(|t| self.model.folder_type(t)) {
                return Ok(Some(f));
            }
            cur = self.parent_folder(c, tenant, x).await?;
        }
        Ok(None)
    }

    /// The title of folder `id` for the caller: a compartment's title in the caller's language
    /// (from the folder type above it), else its name.
    async fn folder_title<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, lang: &str) -> Result<String> {
        if let Some(key) = self.compartment_key(c, tenant, id).await?
            && let Some(p) = self.parent_folder(c, tenant, id).await?
            && let Some(f) = self.folder_type_at(c, tenant, p).await?
            && let Some(k) = f.compartments.iter().find(|k| k.key == key)
        {
            return Ok(k.title_in(lang));
        }
        Ok(self.structure_name(c, tenant, id).await?.unwrap_or_default())
    }

    /// The live sub-folders of folder `id`, in the order of their names, after `after`.
    async fn child_ids<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, after: Option<Uuid>, limit: i64) -> Result<Vec<Uuid>> {
        let (Some(def), Some(st)) = (self.model.ref_def(FOLDER_PARENT), self.model.type_def(STRUCTURE)) else { return Ok(vec![]) };
        let sql = format!(
            "SELECT l.a_id FROM {} l JOIN object_state s ON s.tenant_id=l.tenant_id AND s.object_id=l.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             LEFT JOIN {} n ON n.tenant_id=l.tenant_id AND n.object_id=l.a_id AND n.valid_to IS NULL \
             WHERE l.tenant_id=$1 AND l.b_id=$2 AND l.valid_to IS NULL \
             AND ($3::uuid IS NULL OR (lower(coalesce(n.\"name\", '')), l.a_id) > (SELECT lower(coalesce(m.\"name\", '')), $3::uuid FROM {} m WHERE m.tenant_id=$1 AND m.object_id=$3 AND m.valid_to IS NULL)) \
             ORDER BY lower(coalesce(n.\"name\", '')), l.a_id LIMIT $4",
            ref_table(def),
            type_table(st),
            type_table(st)
        );
        Ok(c.query(&sql, &[&tenant, &id, &after, &limit]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// Whether folder `id` has a sub-folder the caller reads.
    async fn has_children<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        let mut after = None;
        loop {
            let ids = self.child_ids(c, ctx.tenant, id, after, 50).await?;
            for k in &ids {
                if self.readable_on(c, ctx, *k).await? {
                    return Ok(true);
                }
            }
            if ids.len() < 50 {
                return Ok(false);
            }
            after = ids.last().copied();
        }
    }

    /// The whole folder `id` is a part of over `of` or a narrower reference of its folder type
    /// (not `parent`), if the caller reads it.
    async fn folder_whole<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<Option<Uuid>> {
        for r in self.model.catalog.references.iter().filter(|r| r.part_of && r.name != FOLDER_PARENT && is_folder_end(&self.model, r)) {
            let sql = format!("SELECT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", ref_table(r));
            if let Some(row) = c.query_opt(&sql, &[&ctx.tenant, &id]).await.map_err(db)? {
                let w: Uuid = row.get(0);
                return Ok(if self.readable_on(c, ctx, w).await? { Some(w) } else { None });
            }
        }
        Ok(None)
    }

    /// What the caller may do with folder `id` (lying at `places`) through the folder routes.
    async fn folder_may<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, coincident: bool, compartment: bool) -> Result<Value> {
        let st = state_of(c, ctx.tenant, id, None).await?.ok_or_else(|| folder_unknown(id))?;
        let frozen = self.frozen(c, ctx.tenant, id).await?;
        // the operations of a coincident structure come with its room kind
        if coincident {
            return Ok(json!({"file": false, "unfile": false, "upload": false, "mkdir": false, "rename": false, "delete": false}));
        }
        let write = !frozen && self.may_obj(c, ctx, Art::Write, FOLDER, &st.places, id).await?;
        let rename = !frozen && !compartment && self.may_obj(c, ctx, Art::Write, STRUCTURE, &st.places, id).await?;
        let mkdir = !frozen && write && ctx.subject.may(Art::Create, FOLDER, &st.places);
        let delete = !compartment && self.whole_right(c, ctx, Art::Delete, id, false, None).await?.is_none();
        Ok(json!({"file": write, "unfile": write, "upload": false, "mkdir": mkdir, "rename": rename, "delete": delete}))
    }

    /// A folder as an entry of a list.
    async fn folder_entry<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Option<Value>> {
        let Some(s) = self.summary(c, ctx, id, lang).await? else { return Ok(None) };
        let types = types_of(c, ctx.tenant, id, None).await?;
        let coincident = types.contains_key(ROOM);
        let compartment = self.compartment_key(c, ctx.tenant, id).await?;
        let may = self.folder_may(c, ctx, id, coincident, compartment.is_some()).await?;
        Ok(Some(json!({
            "id": id,
            "name": self.structure_name(c, ctx.tenant, id).await?,
            "title": self.folder_title(c, ctx.tenant, id, lang).await?,
            "displayName": s.display_name,
            "types": s.types,
            "coincident": coincident,
            "compartment": compartment,
            "of": self.folder_whole(c, ctx, id).await?,
            "hasChildren": self.has_children(c, ctx, id).await?,
            "_may": {"rename": may["rename"], "delete": may["delete"], "mkdir": may["mkdir"]},
        })))
    }

    /// The readable folders without a parent folder (`GET /v1/folders`), in the order of their
    /// names, a page of at most `limit` after `cursor`; `q` keeps those whose name contains it
    /// (ignoring case), `of` those that are a part of that object.
    pub async fn folders(
        &self,
        ctx: &Ctx,
        q: Option<&str>,
        of: Option<Uuid>,
        cursor: Option<Uuid>,
        limit: i64,
        lang: &str,
    ) -> Result<Page> {
        let c = self.client().await?;
        let (Some(folder), Some(st)) = (self.model.type_def(FOLDER), self.model.type_def(STRUCTURE)) else {
            return Ok(Page { entries: vec![], next: None });
        };
        let parent = self.model.ref_def(FOLDER_PARENT).map(ref_table);
        let wholes: Vec<String> = self
            .model
            .catalog
            .references
            .iter()
            .filter(|r| r.part_of && r.name != FOLDER_PARENT && is_folder_end(&self.model, r))
            .map(ref_table)
            .collect();
        let limit = limit.clamp(1, MAX_PAGE);
        let pattern = q.filter(|q| !q.is_empty()).map(|q| format!("%{}%", crate::rights::like_escape(&q.to_lowercase())));
        let top = match &parent {
            Some(p) => {
                format!("AND NOT EXISTS (SELECT 1 FROM {p} l WHERE l.tenant_id=f.tenant_id AND l.a_id=f.object_id AND l.valid_to IS NULL)")
            }
            None => String::new(),
        };
        let of_cond = if wholes.is_empty() {
            "AND $4::uuid IS NULL".to_string()
        } else {
            format!(
                "AND ($4::uuid IS NULL OR {})",
                wholes
                    .iter()
                    .map(|tb| format!("EXISTS (SELECT 1 FROM {tb} w WHERE w.tenant_id=f.tenant_id AND w.a_id=f.object_id AND w.b_id=$4 AND w.valid_to IS NULL)"))
                    .collect::<Vec<_>>()
                    .join(" OR ")
            )
        };
        let sql = format!(
            "SELECT f.object_id FROM {ft} f JOIN object_state s ON s.tenant_id=f.tenant_id AND s.object_id=f.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             LEFT JOIN {stt} n ON n.tenant_id=f.tenant_id AND n.object_id=f.object_id AND n.valid_to IS NULL \
             WHERE f.tenant_id=$1 AND f.valid_to IS NULL AND f.deleted_at IS NULL {top} {of_cond} \
             AND ($3::text IS NULL OR lower(coalesce(n.\"name\", '')) LIKE $3 ESCAPE '\\') \
             AND ($2::uuid IS NULL OR (lower(coalesce(n.\"name\", '')), f.object_id) > (SELECT lower(coalesce(m.\"name\", '')), $2::uuid FROM {stt} m WHERE m.tenant_id=$1 AND m.object_id=$2 AND m.valid_to IS NULL)) \
             ORDER BY lower(coalesce(n.\"name\", '')), f.object_id LIMIT $5",
            ft = type_table(folder),
            stt = type_table(st),
        );
        let mut entries = vec![];
        let mut after = cursor;
        let batch = limit + 1;
        loop {
            let p: [&(dyn ToSql + Sync); 5] = [&ctx.tenant, &after, &pattern, &of, &batch];
            let ids: Vec<Uuid> = c.query(&sql, &p).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
            for id in &ids {
                if entries.len() as i64 == limit {
                    // a full page with more rows behind it
                    return Ok(Page { entries, next: after });
                }
                after = Some(*id);
                if let Some(e) = self.folder_entry(&**c, ctx, *id, lang).await? {
                    entries.push(e);
                }
            }
            if (ids.len() as i64) < batch {
                return Ok(Page { entries, next: None });
            }
        }
    }

    /// One folder (`GET /v1/folders/{id}`): name, title, types, whether it is coincident (then
    /// `room` is the structure itself), its compartments, its parent and the path from the top
    /// (readable steps only), the types it accepts, whether it is frozen, and what the caller
    /// may do through the folder routes.
    pub async fn folder(&self, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Value> {
        let c = self.client().await?;
        let types = self.readable_folder(&**c, ctx, id).await?;
        let s = self.summary(&**c, ctx, id, lang).await?.ok_or_else(|| folder_unknown(id))?;
        let frozen = self.frozen(&**c, ctx.tenant, id).await?;
        let coincident = types.contains_key(ROOM);
        let compartment = self.compartment_key(&**c, ctx.tenant, id).await?;
        // the path from the top folder down to this one, readable steps only
        let mut chain = vec![];
        let mut seen = BTreeSet::from([id]);
        let mut cur = self.parent_folder(&**c, ctx.tenant, id).await?;
        while let Some(p) = cur {
            if !seen.insert(p) {
                break;
            }
            chain.push(p);
            cur = self.parent_folder(&**c, ctx.tenant, p).await?;
        }
        let parent = match chain.first() {
            Some(p) if self.readable_on(&**c, ctx, *p).await? => Some(*p),
            _ => None,
        };
        let mut path = vec![];
        for p in chain.iter().rev() {
            if self.readable_on(&**c, ctx, *p).await? {
                path.push(json!({"id": p, "title": self.folder_title(&**c, ctx.tenant, *p, lang).await?}));
            }
        }
        // the compartments: sub-folders the folder type declares
        let mut compartments = vec![];
        let ft = types.keys().find_map(|t| self.model.folder_type(t));
        if let Some(ft) = ft {
            for k in self.child_ids(&**c, ctx.tenant, id, None, i64::MAX).await? {
                if let Some(key) = self.compartment_key(&**c, ctx.tenant, k).await?
                    && let Some(def) = ft.compartments.iter().find(|d| d.key == key)
                    && self.readable_on(&**c, ctx, k).await?
                {
                    compartments.push(
                        json!({"id": k, "key": key, "title": def.title_in(lang), "name": self.structure_name(&**c, ctx.tenant, k).await?}),
                    );
                }
            }
        }
        let accepts = self.folder_type_at(&**c, ctx.tenant, id).await?.map(|f| f.accepts.clone()).unwrap_or_default();
        let may = self.folder_may(&**c, ctx, id, coincident, compartment.is_some()).await?;
        Ok(json!({
            "id": id,
            "name": self.structure_name(&**c, ctx.tenant, id).await?,
            "title": self.folder_title(&**c, ctx.tenant, id, lang).await?,
            "displayName": s.display_name,
            "types": s.types,
            "coincident": coincident,
            "room": if coincident { Some(id) } else { None },
            // the room kind (later): none yet
            "kind": Value::Null,
            "compartment": compartment,
            "compartments": compartments,
            "parent": parent,
            "path": path,
            "of": self.folder_whole(&**c, ctx, id).await?,
            "accepts": accepts,
            "frozen": frozen,
            "hasChildren": self.has_children(&**c, ctx, id).await?,
            // the titles of the folder operations of a room kind (later): none yet
            "operations": {},
            "_may": may,
        }))
    }

    /// The sub-folders of folder `id` the caller reads (`GET /v1/folders/{id}/children`), in
    /// the order of their names; unreadable ones are left out and not counted.
    pub async fn folder_children(&self, ctx: &Ctx, id: Uuid, cursor: Option<Uuid>, limit: i64, lang: &str) -> Result<Page> {
        let c = self.client().await?;
        self.readable_folder(&**c, ctx, id).await?;
        let limit = limit.clamp(1, MAX_PAGE);
        let mut entries = vec![];
        let mut after = cursor;
        loop {
            let ids = self.child_ids(&**c, ctx.tenant, id, after, limit + 1).await?;
            for k in &ids {
                if entries.len() as i64 == limit {
                    return Ok(Page { entries, next: after });
                }
                after = Some(*k);
                if let Some(e) = self.folder_entry(&**c, ctx, *k, lang).await? {
                    entries.push(e);
                }
            }
            if (ids.len() as i64) <= limit {
                return Ok(Page { entries, next: None });
            }
        }
    }

    /// The objects folder `id` holds, in the order of their ids: what it files in `items`, or for
    /// a coincident structure what lies in its room (sub-rooms and what shapes rights left out).
    async fn item_ids<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, coincident: bool) -> Result<Vec<Uuid>> {
        if coincident {
            let rows = c
                .query(
                    "SELECT DISTINCT p.object_id FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL \
                     AND NOT EXISTS (SELECT 1 FROM object_type t WHERE t.tenant_id=p.tenant_id AND t.object_id=p.object_id AND t.valid_to IS NULL AND t.type_name = ANY($3)) \
                     ORDER BY p.object_id",
                    &[&tenant, &id, &NOT_CONTENT.to_vec()],
                )
                .await
                .map_err(db)?;
            return Ok(rows.iter().map(|r| r.get(0)).collect());
        }
        let Some(def) = self.model.ref_def(FOLDER_ITEMS) else { return Ok(vec![]) };
        let sql = format!("SELECT DISTINCT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL ORDER BY b_id", ref_table(def));
        Ok(c.query(&sql, &[&tenant, &id]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// What folder `id` holds (`GET /v1/folders/{id}/items`): a page of the entries the caller
    /// reads after `cursor`, in the order of their ids, each with id, title, types and what the
    /// caller may do with it; `q` keeps entries whose title contains it (ignoring case). Entries
    /// for objects deleted since (only a frozen folder keeps them) show as `deleted`, with their
    /// title only to who could read them. `hidden` is always the number of all entries of the
    /// folder the caller cannot read, whatever `q` says.
    pub async fn folder_items(&self, ctx: &Ctx, id: Uuid, cursor: Option<Uuid>, q: Option<&str>, limit: i64, lang: &str) -> Result<Value> {
        let c = self.client().await?;
        let types = self.readable_folder(&**c, ctx, id).await?;
        let coincident = types.contains_key(ROOM);
        let st = state_of(&**c, ctx.tenant, id, None).await?.ok_or_else(|| folder_unknown(id))?;
        let unfile =
            !coincident && !self.frozen(&**c, ctx.tenant, id).await? && self.may_obj(&**c, ctx, Art::Write, FOLDER, &st.places, id).await?;
        let limit = limit.clamp(1, MAX_PAGE);
        let needle = q.filter(|q| !q.is_empty()).map(|q| q.to_lowercase());
        // TODO: every entry is read once per request to count `hidden`; a large folder wants the
        // count kept with the links
        let mut hidden = 0;
        let mut entries = vec![];
        let mut next = None;
        for x in self.item_ids(&**c, ctx.tenant, id, coincident).await? {
            let live = state_of(&**c, ctx.tenant, x, None).await?.is_some_and(|s| s.deleted.is_none());
            let entry = if live {
                match self.summary(&**c, ctx, x, lang).await? {
                    Some(s) => {
                        let delete = self.whole_right(&**c, ctx, Art::Delete, x, false, None).await?.is_none();
                        Some(json!({"id": x, "title": s.display_name, "types": s.types, "_may": {"unfile": unfile, "delete": delete}}))
                    }
                    None => None,
                }
            } else if self.readable_or_was(&**c, ctx, x).await? {
                let v = self.view(&**c, ctx, x, None, lang).await.ok();
                let title = v.as_ref().and_then(|v| self.main_type(&v.types).map(|t| t.display_name.clone())).unwrap_or_default();
                let types: Vec<String> = v.map(|v| v.types.into_iter().map(|t| t.type_name).collect()).unwrap_or_default();
                Some(json!({"id": x, "title": title, "types": types, "deleted": true, "_may": {"unfile": false, "delete": false}}))
            } else {
                None
            };
            let Some(e) = entry else {
                hidden += 1;
                continue;
            };
            if cursor.is_some_and(|cur| x <= cur) || next.is_some() {
                continue;
            }
            if let Some(n) = &needle
                && !e["title"].as_str().unwrap_or_default().to_lowercase().contains(n.as_str())
            {
                continue;
            }
            if entries.len() as i64 == limit {
                next = entries.last().and_then(|l: &Value| l["id"].as_str().and_then(|s| s.parse::<Uuid>().ok()));
                continue;
            }
            entries.push(e);
        }
        Ok(json!({"items": entries, "hidden": hidden, "next": next}))
    }

    /// The link that files `object` in folder `id`, for a caller who reads the folder and the
    /// object (`folder.item_unknown` otherwise, the same for an object not filed there).
    pub async fn folder_item_link(&self, ctx: &Ctx, id: Uuid, object: Uuid) -> Result<Uuid> {
        let c = self.client().await?;
        let types = self.readable_folder(&**c, ctx, id).await?;
        if types.contains_key(ROOM) {
            return Err(coincident(id));
        }
        let Some(def) = self.model.ref_def(FOLDER_ITEMS) else { return Err(item_unknown(id, object)) };
        let sql = format!("SELECT id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND b_id=$3 AND valid_to IS NULL LIMIT 1", ref_table(def));
        let link: Option<Uuid> = c.query_opt(&sql, &[&ctx.tenant, &id, &object]).await.map_err(db)?.map(|r| r.get(0));
        match link {
            Some(l) if self.readable_or_was(&**c, ctx, object).await? => Ok(l),
            _ => Err(item_unknown(id, object)),
        }
    }

    /// Folder `id` for a change through the folder routes: a live folder the caller reads, and
    /// not coincident (whose changes are its room kind's).
    pub async fn orthogonal_folder(&self, ctx: &Ctx, id: Uuid) -> Result<()> {
        let c = self.client().await?;
        if self.readable_folder(&**c, ctx, id).await?.contains_key(ROOM) {
            return Err(coincident(id));
        }
        Ok(())
    }
}

/// Whether part reference `r` is held by a folder (`base:Folder` or a folder type).
fn is_folder_end(m: &Model, r: &i3cm_core::catalog::RefDef) -> bool {
    m.is_a(&r.holder.type_name, FOLDER)
}

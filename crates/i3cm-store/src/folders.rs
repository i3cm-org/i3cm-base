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
use crate::sql::Param;
use i3cm_core::catalog::{Art, FOLDER, FOLDER_ITEMS, FOLDER_PARENT, Model, ROOM, STRUCTURE};
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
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

/// The answer for a page marker that does not belong to the list.
pub fn bad_cursor() -> BaseError {
    BaseError::invalid("folder.bad_cursor", "the page marker does not belong to this list")
        .hint("start again without cursor, or pass the next of the previous page")
}

/// A page marker of a list in the order of names: the name (lower case) and the id of the last
/// entry, so a rename or a delete of that entry between two pages moves nothing.
fn encode_cursor(name: &str, id: Uuid) -> String {
    let hex: String = name.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("{}.{hex}", id.simple())
}

/// The name and id a page marker names.
pub fn decode_cursor(s: &str) -> Result<(String, Uuid)> {
    let (id, hex) = s.split_once('.').ok_or_else(bad_cursor)?;
    let id = Uuid::parse_str(id).map_err(|_| bad_cursor())?;
    if hex.len() % 2 != 0 {
        return Err(bad_cursor());
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("x"), 16))
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| bad_cursor())?;
    Ok((String::from_utf8(bytes).map_err(|_| bad_cursor())?, id))
}

/// One page of entries and where the next one starts (`None`: the last page).
pub struct Page {
    pub entries: Vec<Value>,
    pub next: Option<String>,
    /// The titles of the types the entries name, in the caller's language.
    pub type_titles: Map<String, Value>,
}

/// The kinds of objects a coincident structure does not show as its content: rooms below it are
/// its sub-folders, and what shapes rights is no file.
const NOT_CONTENT: [&str; 4] = [ROOM, "base:Group", "base:GroupMembership", "base:Assignment"];

impl Store {
    /// Whether the caller reads the folder part of folder `id` (carrying `types`): read on
    /// `base:Folder` or its folder type, for a coincident structure read on its room (which every
    /// assignment in it gives).
    async fn reads_folder<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, types: &BTreeMap<String, bool>) -> Result<bool> {
        let Some(st) = state_of(c, ctx.tenant, id, None).await? else { return Ok(false) };
        if st.deleted.is_some() {
            return Ok(false);
        }
        let part = if types.contains_key(ROOM) { ROOM } else { FOLDER };
        self.may_obj(c, ctx, Art::Read, part, &st.places, id).await
    }

    /// [`Store::reads_folder`] for a folder whose types are not at hand.
    async fn reads_folder_id<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        let types = types_of(c, ctx.tenant, id, None).await?;
        Ok(self.model.set_is_a(types.keys(), FOLDER) && self.reads_folder(c, ctx, id, &types).await?)
    }

    /// Whether `id` is a live folder whose folder part the caller reads; with its types.
    async fn readable_folder<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<BTreeMap<String, bool>> {
        let types = types_of(c, ctx.tenant, id, None).await?;
        if !self.model.set_is_a(types.keys(), FOLDER) || !self.reads_folder(c, ctx, id, &types).await? {
            return Err(folder_unknown(id));
        }
        Ok(types)
    }

    /// The title of type `t` in `lang` (its description message, else its local name).
    pub(crate) fn type_title(&self, lang: &str, t: &str) -> String {
        let (_, d) = self.i18n.names(lang, t, &Map::new());
        if d.is_empty() { t.split_once(':').map(|(_, l)| l.to_string()).unwrap_or_else(|| t.to_string()) } else { d }
    }

    /// `typeTitles` of an answer: the title of each type named in `entries` (their `types`) and
    /// in `extra`.
    fn type_titles<'a>(&self, lang: &str, entries: impl IntoIterator<Item = &'a Value>, extra: &[String]) -> Map<String, Value> {
        let mut names: BTreeSet<String> = extra.iter().cloned().collect();
        for e in entries {
            names.extend(e["types"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from));
        }
        names.into_iter().filter(|t| t != i3cm_core::catalog::ANY).map(|t| (t.clone(), Value::String(self.type_title(lang, &t)))).collect()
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

    /// The live sub-folders of folder `id` with their names in lower case, in the order of
    /// their names, after `after` (name and id).
    async fn child_ids<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        id: Uuid,
        after: Option<&(String, Uuid)>,
        limit: i64,
    ) -> Result<Vec<(Uuid, String)>> {
        let (Some(def), Some(st)) = (self.model.ref_def(FOLDER_PARENT), self.model.type_def(STRUCTURE)) else { return Ok(vec![]) };
        let sql = format!(
            "SELECT l.a_id, lower(coalesce(n.\"name\", '')) FROM {} l JOIN object_state s ON s.tenant_id=l.tenant_id AND s.object_id=l.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             LEFT JOIN {} n ON n.tenant_id=l.tenant_id AND n.object_id=l.a_id AND n.valid_to IS NULL \
             WHERE l.tenant_id=$1 AND l.b_id=$2 AND l.valid_to IS NULL \
             AND ($3::text IS NULL OR (lower(coalesce(n.\"name\", '')), l.a_id) > ($3::text, $4::uuid)) \
             ORDER BY lower(coalesce(n.\"name\", '')), l.a_id LIMIT $5",
            ref_table(def),
            type_table(st),
        );
        let (name, aid) = (after.map(|a| a.0.clone()), after.map(|a| a.1));
        Ok(c.query(&sql, &[&tenant, &id, &name, &aid, &limit]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    /// Whether folder `id` has a sub-folder the caller reads.
    async fn has_children<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        let mut after = None;
        loop {
            let ids = self.child_ids(c, ctx.tenant, id, after.as_ref(), 50).await?;
            for (k, _) in &ids {
                if self.reads_folder_id(c, ctx, *k).await? {
                    return Ok(true);
                }
            }
            if ids.len() < 50 {
                return Ok(false);
            }
            after = ids.last().map(|(k, n)| (n.clone(), *k));
        }
    }

    /// The object folder `id` belongs to over `of` or a narrower reference of its folder type
    /// (not `parent`): `{id, title}`, the title only when the caller reads the object.
    async fn folder_whole<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Value> {
        for r in self.model.catalog.references.iter().filter(|r| r.part_of && r.name != FOLDER_PARENT && is_folder_end(&self.model, r)) {
            let sql = format!("SELECT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", ref_table(r));
            if let Some(row) = c.query_opt(&sql, &[&ctx.tenant, &id]).await.map_err(db)? {
                let w: Uuid = row.get(0);
                return Ok(match self.summary(c, ctx, w, lang).await? {
                    Some(s) => json!({"id": w, "title": s.display_name}),
                    None => json!({"id": w}),
                });
            }
        }
        Ok(Value::Null)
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
        // as the route creates a sub-folder without a type: of the folder's child type, where
        // the folder lies (else through its whole), linked to it
        let mkdir = !frozen && write && {
            let t = self.child_folder_type(c, ctx, id).await?;
            // a create refuses an abstract type and one of an inactive module before any right
            let creatable = self.model.type_def(&t).is_some_and(|d| !d.is_abstract) && !ctx.inactive.contains(Model::module_of(&t));
            creatable && {
                let fallback = self.sub_folder_room(c, ctx, id, &t).await?;
                let closure = self.model.implied_closure_in(&[t.clone()].into(), &ctx.inactive);
                self.creates_in_rooms_of(c, ctx, id, &t, fallback, &closure).await?.is_some()
            }
        };
        let delete = !compartment && self.whole_right(c, ctx, Art::Delete, id, false, None).await?.is_none();
        Ok(json!({"file": write, "unfile": write, "upload": false, "mkdir": mkdir, "rename": rename, "delete": delete}))
    }

    /// A folder as an entry of a list (none when the caller does not read its folder part).
    async fn folder_entry<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, lang: &str) -> Result<Option<Value>> {
        let types = types_of(c, ctx.tenant, id, None).await?;
        if !self.model.set_is_a(types.keys(), FOLDER) || !self.reads_folder(c, ctx, id, &types).await? {
            return Ok(None);
        }
        let Some(s) = self.summary(c, ctx, id, lang).await? else { return Ok(None) };
        let coincident = types.contains_key(ROOM);
        let compartment = self.compartment_key(c, ctx.tenant, id).await?;
        let may = self.folder_may(c, ctx, id, coincident, compartment.is_some()).await?;
        // the first type attached of its own that the caller reads
        let first = s.types.iter().find(|t| types.get(*t) == Some(&false)).or(s.types.first()).cloned();
        Ok(Some(json!({
            "id": id,
            "name": self.structure_name(c, ctx.tenant, id).await?,
            "title": self.folder_title(c, ctx.tenant, id, lang).await?,
            "displayName": s.display_name,
            "types": s.types,
            "type": first,
            "coincident": coincident,
            "compartment": compartment,
            "folder": true,
            "of": self.folder_whole(c, ctx, id, lang).await?,
            "hasChildren": self.has_children(c, ctx, id).await?,
            "_may": {"rename": may["rename"], "delete": may["delete"], "mkdir": may["mkdir"]},
        })))
    }

    /// The readable folders without a parent folder (`GET /v1/folders`), in the order of their
    /// names, a page of at most `limit` after `cursor`; `q` keeps those whose name contains it
    /// (ignoring case), `of` those that are a part of that object. The rights on the folder part
    /// (on the room of a coincident structure) are a condition of the query.
    pub async fn folders(
        &self,
        ctx: &Ctx,
        q: Option<&str>,
        of: Option<Uuid>,
        cursor: Option<&str>,
        limit: i64,
        lang: &str,
    ) -> Result<Page> {
        let after = cursor.map(decode_cursor).transpose()?;
        let c = self.client().await?;
        let (Some(folder), Some(st)) = (self.model.type_def(FOLDER), self.model.type_def(STRUCTURE)) else {
            return Ok(Page { entries: vec![], next: None, type_titles: Map::new() });
        };
        let access = self.access(ctx, Art::Read, STRUCTURE)?;
        if access.is_empty() {
            return Ok(Page { entries: vec![], next: None, type_titles: Map::new() });
        }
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
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let mut cond = String::new();
        if let Some(p) = &parent {
            cond.push_str(&format!(
                " AND NOT EXISTS (SELECT 1 FROM {p} l WHERE l.tenant_id=x.tenant_id AND l.a_id=x.object_id AND l.valid_to IS NULL)"
            ));
        }
        if let Some(of) = of {
            if wholes.is_empty() {
                cond.push_str(" AND false");
            } else {
                params.push(Box::new(of));
                let n = params.len();
                cond.push_str(&format!(
                    " AND ({})",
                    wholes
                        .iter()
                        .map(|tb| format!("EXISTS (SELECT 1 FROM {tb} w WHERE w.tenant_id=x.tenant_id AND w.a_id=x.object_id AND w.b_id=${n} AND w.valid_to IS NULL)"))
                        .collect::<Vec<_>>()
                        .join(" OR ")
                ));
            }
        }
        if let Some(p) = pattern {
            params.push(Box::new(p));
            cond.push_str(&format!(" AND lower(coalesce(n.\"name\", '')) LIKE ${} ESCAPE '\\'", params.len()));
        }
        if let Some((name, id)) = &after {
            params.push(Box::new(name.clone()));
            params.push(Box::new(*id));
            cond.push_str(&format!(
                " AND (lower(coalesce(n.\"name\", '')), x.object_id) > (${}::text, ${}::uuid)",
                params.len() - 1,
                params.len()
            ));
        }
        let rights = self.rights_clause(&access, ctx, &mut params)?;
        params.push(Box::new(limit + 1));
        let sql = format!(
            "SELECT x.object_id, lower(coalesce(n.\"name\", '')) FROM {ft} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             LEFT JOIN {stt} n ON n.tenant_id=x.tenant_id AND n.object_id=x.object_id AND n.valid_to IS NULL \
             WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL{cond} AND {rights} \
             ORDER BY lower(coalesce(n.\"name\", '')), x.object_id LIMIT ${}",
            params.len(),
            ft = type_table(folder),
            stt = type_table(st),
        );
        let rows: Vec<(Uuid, String)> =
            c.query(&sql, &crate::sql::refs(&params)).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
        let more = rows.len() as i64 > limit;
        let mut entries = vec![];
        let mut last = None;
        for (id, name) in rows.into_iter().take(limit as usize) {
            last = Some(encode_cursor(&name, id));
            if let Some(e) = self.folder_entry(&**c, ctx, id, lang).await? {
                entries.push(e);
            }
        }
        let type_titles = self.type_titles(lang, &entries, &[]);
        Ok(Page { entries, next: if more { last } else { None }, type_titles })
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
            Some(p) if self.reads_folder_id(&**c, ctx, *p).await? => Some(*p),
            _ => None,
        };
        let mut path = vec![];
        for p in chain.iter().rev() {
            if self.reads_folder_id(&**c, ctx, *p).await? {
                path.push(json!({"id": p, "title": self.folder_title(&**c, ctx.tenant, *p, lang).await?}));
            }
        }
        // the compartments: sub-folders the folder type declares
        let mut compartments = vec![];
        let ft = types.keys().find_map(|t| self.model.folder_type(t));
        if let Some(ft) = ft {
            for (k, _) in self.child_ids(&**c, ctx.tenant, id, None, i64::MAX).await? {
                if let Some(key) = self.compartment_key(&**c, ctx.tenant, k).await?
                    && let Some(def) = ft.compartments.iter().find(|d| d.key == key)
                    && self.reads_folder_id(&**c, ctx, k).await?
                {
                    compartments.push(
                        json!({"id": k, "key": key, "title": def.title_in(lang), "name": self.structure_name(&**c, ctx.tenant, k).await?}),
                    );
                }
            }
        }
        let accepts = self.folder_type_at(&**c, ctx.tenant, id).await?.map(|f| f.accepts.clone()).unwrap_or_default();
        let may = self.folder_may(&**c, ctx, id, coincident, compartment.is_some()).await?;
        let kind = if coincident { self.room_kind_on(&**c, ctx.tenant, id).await? } else { None };
        let mut operations = Map::new();
        if let Some((_, k)) = kind.as_deref().and_then(|k| self.model.room_kind(k)) {
            for (key, o) in &k.folder_operations {
                operations
                    .insert(key.clone(), json!({"title": i3cm_core::catalog::title_in(&o.title, lang).unwrap_or_else(|| key.clone())}));
            }
        }
        let mut titled: Vec<String> = accepts.clone();
        titled.extend(s.types.iter().cloned());
        // the first type attached of its own that the caller reads
        let first = s.types.iter().find(|t| types.get(*t) == Some(&false)).or(s.types.first()).cloned();
        Ok(json!({
            "id": id,
            "name": self.structure_name(&**c, ctx.tenant, id).await?,
            "title": self.folder_title(&**c, ctx.tenant, id, lang).await?,
            "displayName": s.display_name,
            "types": s.types,
            "type": first,
            "coincident": coincident,
            "room": if coincident { Some(id) } else { None },
            // the room kind of a coincident structure
            "kind": kind,
            "compartment": compartment,
            "compartments": compartments,
            "parent": parent,
            "path": path,
            "of": self.folder_whole(&**c, ctx, id, lang).await?,
            "accepts": accepts,
            "typeTitles": self.type_titles(lang, [], &titled),
            "frozen": frozen,
            "hasChildren": self.has_children(&**c, ctx, id).await?,
            // the folder operations of its room kind, by key, with their titles
            // TODO(folder operations): the folder routes on a coincident structure run them
            "operations": operations,
            "_may": may,
        }))
    }

    /// The sub-folders of folder `id` the caller reads (`GET /v1/folders/{id}/children`), in
    /// the order of their names; unreadable ones are left out and not counted.
    pub async fn folder_children(&self, ctx: &Ctx, id: Uuid, cursor: Option<&str>, limit: i64, lang: &str) -> Result<Page> {
        let mut after = cursor.map(decode_cursor).transpose()?;
        let c = self.client().await?;
        self.readable_folder(&**c, ctx, id).await?;
        let limit = limit.clamp(1, MAX_PAGE);
        let mut entries = vec![];
        loop {
            let ids = self.child_ids(&**c, ctx.tenant, id, after.as_ref(), limit + 1).await?;
            for (k, name) in &ids {
                if entries.len() as i64 == limit {
                    let next = after.map(|(n, i)| encode_cursor(&n, i));
                    let type_titles = self.type_titles(lang, &entries, &[]);
                    return Ok(Page { entries, next, type_titles });
                }
                after = Some((name.clone(), *k));
                if let Some(e) = self.folder_entry(&**c, ctx, *k, lang).await? {
                    entries.push(e);
                }
            }
            if (ids.len() as i64) <= limit {
                let type_titles = self.type_titles(lang, &entries, &[]);
                return Ok(Page { entries, next: None, type_titles });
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
                     AND NOT EXISTS (SELECT 1 FROM object_type t WHERE t.tenant_id=p.tenant_id AND t.object_id=p.object_id AND t.valid_to IS NULL AND t.deleted_at IS NULL AND t.type_name = ANY($3)) \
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
    /// reads after `cursor`, in the order of their ids, each with id, title, types, whether it is
    /// a folder itself and what the caller may do with it; `q` keeps entries whose title contains
    /// it (ignoring case). Entries for objects deleted since (only a frozen folder keeps them)
    /// show as `deleted`, with their title only to who could read them. `hidden` is always the
    /// number of all entries of the folder the caller cannot read, whatever `q` says.
    pub async fn folder_items(&self, ctx: &Ctx, id: Uuid, cursor: Option<&str>, q: Option<&str>, limit: i64, lang: &str) -> Result<Value> {
        let cursor = cursor.map(|c| Uuid::parse_str(c).map_err(|_| bad_cursor())).transpose()?;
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
            // a folder of any folder type (its types bring base:Folder)
            let is_folder = |ts: &[String]| ts.iter().any(|t| self.model.is_a(t, FOLDER));
            let entry = if live {
                match self.summary(&**c, ctx, x, lang).await? {
                    Some(s) => {
                        let delete = self.whole_right(&**c, ctx, Art::Delete, x, false, None).await?.is_none();
                        let own = types_of(&**c, ctx.tenant, x, None).await?;
                        // the first type attached of its own that the caller reads
                        let first = s.types.iter().find(|t| own.get(*t) == Some(&false)).or(s.types.first()).cloned();
                        let all: Vec<String> = own.into_keys().collect();
                        Some(json!({"id": x, "title": s.display_name, "types": s.types, "type": first, "folder": is_folder(&all),
                            "_may": {"unfile": unfile, "delete": delete}}))
                    }
                    None => None,
                }
            } else if self.readable_or_was(&**c, ctx, x).await? {
                let v = self.view(&**c, ctx, x, None, lang).await.ok();
                let title = v.as_ref().and_then(|v| self.main_type(&v.types).map(|t| t.display_name.clone())).unwrap_or_default();
                let types: Vec<String> = v.map(|v| v.types.into_iter().map(|t| t.type_name).collect()).unwrap_or_default();
                let folder = is_folder(&types);
                Some(
                    json!({"id": x, "title": title, "type": types.first(), "types": types, "folder": folder, "deleted": true, "_may": {"unfile": false, "delete": false}}),
                )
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
                next = entries.last().and_then(|l: &Value| l["id"].as_str().map(String::from));
                continue;
            }
            entries.push(e);
        }
        let type_titles = self.type_titles(lang, &entries, &[]);
        Ok(json!({"items": entries, "hidden": hidden, "next": next, "typeTitles": type_titles}))
    }

    /// The links that file `object` in folder `id` (all of them), for a caller who reads the
    /// folder and the object (`folder.item_unknown` otherwise, the same for an object not filed
    /// there).
    pub async fn folder_item_links(&self, ctx: &Ctx, id: Uuid, object: Uuid) -> Result<Vec<Uuid>> {
        let c = self.client().await?;
        let types = self.readable_folder(&**c, ctx, id).await?;
        if types.contains_key(ROOM) {
            return Err(coincident(id));
        }
        let Some(def) = self.model.ref_def(FOLDER_ITEMS) else { return Err(item_unknown(id, object)) };
        let sql = format!("SELECT id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND b_id=$3 AND valid_to IS NULL ORDER BY id", ref_table(def));
        let links: Vec<Uuid> = c.query(&sql, &[&ctx.tenant, &id, &object]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        if links.is_empty() || !self.readable_or_was(&**c, ctx, object).await? {
            return Err(item_unknown(id, object));
        }
        Ok(links)
    }

    /// How many folders the caller reads file one of `ids` (`items`): named in the dry run of a
    /// delete and in `object.referenced` (`params.folders`). Inside the order that deletes them,
    /// `txn` is its number: the filings it ended count as well.
    pub(crate) async fn filed_in<C: GenericClient>(&self, c: &C, ctx: &Ctx, ids: &[Uuid], txn: Option<i64>) -> Result<u64> {
        let Some(def) = self.model.ref_def(FOLDER_ITEMS) else { return Ok(0) };
        if ids.is_empty() {
            return Ok(0);
        }
        let sql = format!(
            "SELECT DISTINCT a_id FROM {} WHERE tenant_id=$1 AND b_id = ANY($2) AND (valid_to IS NULL OR valid_to = $3) AND ($3::bigint IS NULL OR valid_from < $3)",
            ref_table(def)
        );
        let mut n = 0;
        for r in c.query(&sql, &[&ctx.tenant, &ids, &txn]).await.map_err(db)? {
            if self.reads_folder_id(c, ctx, r.get(0)).await? {
                n += 1;
            }
        }
        Ok(n)
    }

    /// The folder type a new sub-folder of folder `id` gets by default: the most specific of the
    /// folder's own types that bring `base:Folder`, else `base:Folder`.
    pub async fn folder_type_of(&self, ctx: &Ctx, id: Uuid) -> Result<String> {
        let c = self.client().await?;
        self.child_folder_type(&**c, ctx, id).await
    }

    /// [`Store::folder_type_of`] on client `c`.
    async fn child_folder_type<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<String> {
        let types = types_of(c, ctx.tenant, id, None).await?;
        let own: Vec<&String> = types.iter().filter(|(t, implied)| !**implied && self.model.is_a(t, FOLDER)).map(|(t, _)| t).collect();
        let t = own.iter().find(|t| !own.iter().any(|u| u != *t && self.model.is_a(u, t))).map(|t| t.to_string());
        // a folder type names the type of its sub-folders (`children`), else they are of its own
        if let Some(c) = t.as_deref().and_then(|t| self.model.folder_type(t)).and_then(|f| f.children.clone()) {
            return Ok(c);
        }
        Ok(t.unwrap_or_else(|| FOLDER.to_string()))
    }

    /// A room folder `id` lies in, for a new sub-folder when the folder lies in no room of its
    /// own (a sub-folder lies where its parent lies, through it): one where the caller may create
    /// folders if there is one.
    pub async fn folder_room(&self, ctx: &Ctx, id: Uuid, t: &str) -> Result<Option<Uuid>> {
        let c = self.client().await?;
        self.sub_folder_room(&**c, ctx, id, t).await
    }

    /// [`Store::folder_room`] on client `c`.
    async fn sub_folder_room<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, t: &str) -> Result<Option<Uuid>> {
        let Some(st) = state_of(c, ctx.tenant, id, None).await? else { return Ok(None) };
        // where the folder lies of its own first, then where it lies through its whole (where the
        // whole lies of its own), placements by rules last
        let rank = |o: &[String]| {
            if o.iter().any(|x| x.is_empty()) {
                0
            } else if o.iter().any(|x| x.starts_with("whole")) {
                1
            } else {
                2
            }
        };
        let mut rooms: Vec<(usize, Uuid)> = st.rooms.iter().zip(&st.origins).map(|(r, o)| (rank(o), *r)).collect();
        rooms.sort();
        for (_, r) in &rooms {
            let path = crate::read::anc_path(c, ctx.tenant, *r).await?;
            if ctx.subject.may(Art::Create, t, &i3cm_core::rights::one(&path)) {
                return Ok(Some(*r));
            }
        }
        Ok(rooms.first().map(|(_, r)| *r))
    }

    /// A type a caller names for a new sub-folder: a type of an active module that is
    /// `base:Folder` or derives from it, not abstract, no room (`folder.not_a_folder_type`).
    pub fn check_folder_type(&self, ctx: &Ctx, t: &str) -> Result<String> {
        let ok = self.model.type_def(t).is_some_and(|d| !d.is_abstract)
            && self.model.is_a(t, FOLDER)
            && !self.model.is_a(t, ROOM)
            && !ctx.inactive.contains(Model::module_of(t));
        if !ok {
            return Err(BaseError::invalid("folder.not_a_folder_type", "a sub-folder is of base:Folder or a folder type").with("type", t));
        }
        Ok(t.to_string())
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

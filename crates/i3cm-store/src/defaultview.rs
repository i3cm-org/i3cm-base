//! Default views: how objects show in a mixed list (`GET /v1/objects/{id}/default-views`,
//! `POST /v1/objects/default-views`, `defaultViews` of the search hits).
//!
//! An object gets one entry per carried type the caller may read that has a default view
//! (`@defaultView`, own or inherited), with `all` also one per other readable type in the general
//! view (no icon, no description, no views). An entry has the icon, the display name (Fluent
//! `-name`), the description (Fluent `--view-description`, Markdown, attribute values masked) and
//! the views that would show the object to the caller themselves. Objects the caller may read no
//! type of, deleted and unknown objects are `missing`, without telling which.
//!
//! The number of queries does not depend on the number of objects: one for the types of all
//! objects, one per type part for their attributes (with the rights in SQL), one per view named
//! for the visibility. Everything runs with the caller's rights; no module code runs and nothing
//! is written.

use crate::context::{db, Ctx};
use crate::schema::type_table;
use crate::sql::{refs, Param};
use crate::Store;
use i3cm_core::catalog::Art;
use i3cm_core::{BaseError, Model, Result};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Most objects one `POST /v1/objects/default-views` asks for.
pub const MAX_DEFAULT_VIEWS: usize = 200;

/// A view an object can be opened in: the aspect, its display name, the node and the link of the
/// frame (`#a=<aspect>&n=o:<id>`).
#[derive(Debug, Clone, Serialize)]
pub struct ViewLink {
    pub aspect: String,
    pub label: String,
    pub node: String,
    pub href: String,
}

/// One entry of an object: a carried type in its default view (or, with `all`, in the general view).
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    #[serde(rename = "type")]
    pub type_name: String,
    pub implied: bool,
    pub general: bool,
    /// Address of the icon (`/v1/ui/modules/<ns>/icons/<file>`); none in the general view.
    pub icon: Option<String>,
    #[serde(rename = "iconWeight")]
    pub icon_weight: i64,
    #[serde(rename = "displayName")]
    pub display_name: String,
    /// Markdown (paragraphs, lists, emphasis, code); empty without a description.
    pub description: String,
    pub views: Vec<ViewLink>,
}

/// The entries of one object, highest icon weight first, then by type name.
#[derive(Debug, Clone, Serialize)]
pub struct ObjectEntries {
    pub id: Uuid,
    pub entries: Vec<Entry>,
}

/// The answer for several objects: those found in the order asked, and the ids that are missing.
#[derive(Debug, Clone, Serialize)]
pub struct DefaultViews {
    pub objects: Vec<ObjectEntries>,
    pub missing: Vec<Uuid>,
}

impl Store {
    /// The default views of objects (at most [`MAX_DEFAULT_VIEWS`]); `aspect` gives the texts and
    /// icons of that view as context.
    pub async fn default_views(&self, ctx: &Ctx, ids: &[Uuid], all: bool, aspect: Option<&str>, lang: &str) -> Result<DefaultViews> {
        if ids.len() > MAX_DEFAULT_VIEWS {
            return Err(BaseError::invalid("objects.too_many", "too many objects in one request")
                .with("limit", MAX_DEFAULT_VIEWS.to_string())
                .with("count", ids.len().to_string())
                .hint("split the ids into batches of at most 200"));
        }
        let c = self.client().await?;
        self.default_views_on(&**c, ctx, ids, all, aspect, lang).await
    }

    /// As [`Store::default_views`], on a given connection.
    pub async fn default_views_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, ids: &[Uuid], all: bool, aspect: Option<&str>, lang: &str) -> Result<DefaultViews> {
        let aspect = match aspect.map(str::trim).filter(|a| !a.is_empty()) {
            None => None,
            Some(a) if crate::aspect::is_builtin(a) => Some(a),
            Some(a) if self.model.aspect(a).is_some() && !ctx.inactive.contains(Model::module_of(a)) => Some(a),
            Some(a) => return Err(BaseError::not_found("aspect.unknown", "unknown aspect").with("aspect", a)),
        };
        // objects asked for by id: a hidden one counts for a caller who may see it hidden
        let by_id;
        let ctx = if ctx.hides && !ctx.show_hidden {
            by_id = Ctx { show_hidden: true, ..ctx.clone() };
            &by_id
        } else {
            ctx
        };
        let mut order: Vec<Uuid> = vec![];
        let mut seen = HashSet::new();
        for id in ids {
            if seen.insert(*id) {
                order.push(*id);
            }
        }
        if order.is_empty() {
            return Ok(DefaultViews { objects: vec![], missing: vec![] });
        }
        // the carried types of the objects that exist and are not deleted (types of inactive
        // modules do not exist for the tenant)
        crate::read::trip();
        let rows = c
            .query(
                "SELECT ot.object_id, ot.type_name, ot.implied FROM object_type ot \
                 JOIN object_state s ON s.tenant_id=ot.tenant_id AND s.object_id=ot.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE ot.tenant_id=$1 AND ot.object_id = ANY($2) AND ot.valid_to IS NULL AND ot.deleted_at IS NULL",
                &[&ctx.tenant, &order],
            )
            .await
            .map_err(db)?;
        let mut carried: HashMap<Uuid, BTreeMap<String, bool>> = HashMap::new();
        for r in &rows {
            let t: String = r.get(1);
            if ctx.inactive.contains(Model::module_of(&t)) || self.model.type_def(&t).is_none() {
                continue;
            }
            carried.entry(r.get(0)).or_default().insert(t, r.get(2));
        }
        // the readable type parts with their attributes: one query per part type for all objects
        let mut by_part: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for (id, set) in &carried {
            for t in self.model.table_types(&set.keys().cloned().collect()) {
                by_part.entry(t).or_default().push(*id);
            }
        }
        let me = ctx.me();
        let mut readable: HashMap<Uuid, BTreeMap<String, Map<String, Value>>> = HashMap::new();
        for (t, part_ids) in &by_part {
            for (id, attrs) in self.rows_json_readable(c, ctx, part_ids, t).await? {
                readable.entry(id).or_default().insert(t.clone(), attrs);
            }
            // the caller may always read the login parts of its own object
            if part_ids.contains(&me) && self.model.is_a(t, "base:Carrier") && !readable.get(&me).is_some_and(|p| p.contains_key(t)) {
                for (id, attrs) in self.rows_json(c, ctx.tenant, &[me], t).await? {
                    readable.entry(id).or_default().insert(t.clone(), attrs);
                }
            }
        }
        // the entries, views still unchecked
        struct Pending {
            entry: Entry,
            views: Vec<String>,
        }
        let mut found: HashMap<Uuid, Vec<Pending>> = HashMap::new();
        let mut asked: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        let empty = BTreeMap::new();
        for id in &order {
            let Some(set) = carried.get(id) else { continue };
            let parts = readable.get(id).unwrap_or(&empty);
            let mut list: Vec<Pending> = vec![];
            let mut any = false;
            let mut shown: HashSet<String> = HashSet::new();
            for (carried_type, carried_implied) in set {
                // an entry only for a type whose own part the caller may read: where only a
                // supertype part is readable, the entry is the supertype's, so the answer does not
                // tell that the object carries the subtype (nor that it was brought along)
                let Some(t) = self.model.ancestors(carried_type).iter().map(|a| a.name.clone()).find(|a| parts.contains_key(a)) else {
                    continue;
                };
                any = true;
                if !shown.insert(t.clone()) {
                    continue;
                }
                let implied = &(*carried_implied && &t == carried_type);
                let t = &t;
                let chain = self.model.ancestors(t);
                let dv = self.model.default_view(t);
                if dv.is_none() && !all {
                    continue;
                }
                let mut merged = Map::new();
                for a in &chain {
                    if let Some(x) = parts.get(&a.name) {
                        merged.extend(x.clone());
                    }
                }
                for h in self.model.path_types(t) {
                    if let Some(x) = parts.get(&h.name) {
                        for (k, v) in x {
                            merged.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
                self.fill_missing(t, &mut merged);
                for h in self.model.path_types(t) {
                    self.fill_missing(&h.name, &mut merged);
                }
                let (name, _) = self.i18n.names_in(aspect, lang, t, &merged);
                let weight = self.model.icon_weight(t);
                let Some((owner, dv)) = dv else {
                    let name = if self.i18n.has_name(lang, t) || self.i18n.has_name(i3cm_core::i18n::DEFAULT_LANG, t) { name } else { format!("{t} {}", &id.simple().to_string()[..8]) };
                    list.push(Pending {
                        entry: Entry { type_name: t.clone(), implied: *implied, general: true, icon: None, icon_weight: weight, display_name: name, description: String::new(), views: vec![] },
                        views: vec![],
                    });
                    continue;
                };
                let names: Vec<&str> = chain.iter().map(|a| a.name.as_str()).collect();
                let description = self.i18n.view_description(aspect, lang, &names, &merged);
                let icon = self.icon_of(aspect, t, owner.name.as_str(), dv, &merged);
                let views: Vec<String> = dv.views.iter().filter(|v| self.model.aspect(v).is_some() && !ctx.inactive.contains(Model::module_of(v))).cloned().collect();
                for v in &views {
                    asked.entry(v.clone()).or_default().push(*id);
                }
                list.push(Pending {
                    entry: Entry { type_name: t.clone(), implied: *implied, general: false, icon: Some(icon), icon_weight: weight, display_name: name, description, views: vec![] },
                    views,
                });
            }
            if any {
                found.insert(*id, list);
            }
        }
        // the views: per view one query over all objects that name it
        let mut visible: HashSet<(String, Uuid)> = HashSet::new();
        for (a, a_ids) in &asked {
            for id in self.shown_in(c, ctx, a, a_ids).await? {
                visible.insert((a.clone(), id));
            }
        }
        let mut out = DefaultViews { objects: vec![], missing: vec![] };
        for id in order {
            let Some(list) = found.remove(&id) else {
                out.missing.push(id);
                continue;
            };
            let mut entries: Vec<Entry> = list
                .into_iter()
                .map(|p| {
                    let mut e = p.entry;
                    e.views = p
                        .views
                        .into_iter()
                        .filter(|v| visible.contains(&(v.clone(), id)))
                        .map(|v| ViewLink { label: self.aspect_display(&v, lang), node: format!("o:{id}"), href: format!("#a={v}&n=o:{id}"), aspect: v })
                        .collect();
                    e
                })
                .collect();
            entries.sort_by(|a, b| b.icon_weight.cmp(&a.icon_weight).then_with(|| a.type_name.cmp(&b.type_name)));
            out.objects.push(ObjectEntries { id, entries });
        }
        Ok(out)
    }

    /// The icon of a type's default view: the aspect's icon for the type (or a supertype) when
    /// asked in an aspect that names one, else the one `iconRule` picks by the attribute's value,
    /// else the default icon of the declaring type's module.
    fn icon_of(&self, aspect: Option<&str>, t: &str, owner: &str, dv: &i3cm_core::catalog::DefaultViewDef, attrs: &Map<String, Value>) -> String {
        let url = |module: &str, file: &str| format!("/v1/ui/modules/{module}/icons/{file}");
        if let Some(a) = aspect.and_then(|a| self.model.aspect(a)) {
            if let Some(f) = self.model.ancestors(t).iter().find_map(|x| a.icons.get(&x.name)) {
                return url(Model::module_of(&a.name), f);
            }
        }
        let file = dv
            .icon_rule
            .as_ref()
            .and_then(|r| attrs.get(&r.attr).and_then(Value::as_str).and_then(|v| r.map.get(v)))
            .unwrap_or(&dv.icon);
        url(Model::module_of(owner), file)
    }

    /// The objects of `ids` that aspect `a` would show the caller as nodes: carrying its entry type
    /// (or a subtype), matching its `entry.where`, readable, not deleted (one query).
    async fn shown_in<C: GenericClient>(&self, c: &C, ctx: &Ctx, a: &str, ids: &[Uuid]) -> Result<BTreeSet<Uuid>> {
        let Some(def) = self.model.aspect(a) else { return Ok(BTreeSet::new()) };
        let t = &def.entry.type_name;
        let Some(td) = self.model.type_def(t) else { return Ok(BTreeSet::new()) };
        let access = self.access(ctx, Art::Read, t)?;
        if access.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant), Box::new(ids.to_vec())];
        let mut cond = String::new();
        if let Some(w) = &def.entry.filter {
            let f = i3cm_core::paths::filter_in(&self.model, t, w, i3cm_core::paths::Origin::Catalog, Model::module_of(a), &ctx.inactive)?;
            cond = format!(" AND {}", self.filter_sql(&f, t, ctx, &mut params)?);
        }
        // objects asked for by id: a hidden one counts for a caller who may see it hidden
        let by_id;
        let rctx = if ctx.hides && !ctx.show_hidden {
            by_id = Ctx { show_hidden: true, ..ctx.clone() };
            &by_id
        } else {
            ctx
        };
        let rights = self.rights_clause(&access, rctx, &mut params)?;
        let sql = format!(
            "SELECT x.object_id FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.object_id = ANY($2) AND x.valid_to IS NULL AND x.deleted_at IS NULL{cond} AND {rights}",
            type_table(td)
        );
        crate::read::trip();
        Ok(c.query(&sql, &refs(&params)).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }
}

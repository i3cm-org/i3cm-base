//! References protect their target. Deleting is a mark: the links of a deleted object stay. In
//! exchange an order deletes nothing that a live reference from outside what it deletes still
//! points at (`object.referenced`). The check runs at the end of the order, after the `delete`
//! hooks, over everything the order deleted (the objects it deleted and what went with them:
//! parts, and the groups, memberships, assignments and settings that end with them).
//!
//! What does not count: references between objects of the deleted set, references held by
//! deleted or frozen objects, placements (they are no references), references marked `@weak`
//! (the delete ends their links) and the references of the kernel listed in [`NOT_PROTECTING`]. References of hidden objects count. A pending reference of
//! another open transaction counts as live and is reported with its transaction.

use super::Exec;
use crate::context::db;
use crate::schema::ref_table;
use base64::Engine as _;
use i3cm_core::catalog::Art;
use i3cm_core::{BaseError, Model, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// References of the kernel that never protect their target. The room tree (a room is deleted
/// only when empty), the references to modules (switching a module off settles them), the person
/// who invited an agent and the person of a delegation (the kernel settles the agent in the same
/// order; the reference stays as a record) and the kernel records that end with the object they
/// point at (assignments, memberships, settings, the agent of a delegation).
pub(crate) const NOT_PROTECTING: [&str; 11] = [
    "base:Room.parent",
    "base:Module.park",
    "base:Profile.module",
    "base:Registered.module",
    "base:AgentAccount.sponsor",
    "base:Delegation.person",
    "base:Delegation.agent",
    "base:Assignment.holder",
    "base:GroupMembership.group",
    "base:GroupMembership.member",
    "base:PersonSettings.person",
];

/// Kernel references that end (at both ends) when either of their objects is deleted: who holds
/// which rights, and the module records. All other links of a deleted object stay.
pub(crate) const ENDED_WITH_OBJECT: [&str; 8] = [
    "base:Module.park",
    "base:Profile.module",
    "base:Registered.module",
    "base:Delegation.agent",
    "base:Assignment.holder",
    "base:GroupMembership.group",
    "base:GroupMembership.member",
    "base:PersonSettings.person",
];

/// References an `object.referenced` refusal names at most.
pub const NAMED_MAX: usize = 100;

/// Blockers an answer counts at most: `total` stops there and `total_capped` says so.
pub const COUNT_MAX: usize = 1000;

/// Holders one answer looks at at most (each costs a rights check); beyond, the answer is
/// `total_capped` and has no next page.
pub const HOLDERS_MAX: usize = 2 * COUNT_MAX;

/// References per table and direction the blockers route reads at most.
pub const ROUTE_ROWS_MAX: usize = 10 * COUNT_MAX;

/// One reference in the way of a delete: `object` holds it in `field` (an end of `reference`
/// declared by `holder_type`)
/// and points at `target`, which the order deletes; `transaction`: it is pending in that open
/// transaction.
#[derive(Clone, Debug)]
pub(crate) struct Blocker {
    pub field: String,
    /// The type that declares the referencing end (`field`).
    pub holder_type: String,
    pub reference: String,
    pub object: Uuid,
    pub target: Uuid,
    pub transaction: Option<Uuid>,
}

impl Blocker {
    fn key(&self) -> (&str, Uuid, &str, Uuid) {
        (&self.field, self.object, &self.reference, self.target)
    }

    /// What an anchor names of it: the target stays out (the caller may not read it).
    fn group(&self) -> (&str, Uuid, &str) {
        (&self.field, self.object, &self.reference)
    }
}

/// The anchor of a page of blockers: field, holder and reference of the last entry of the page
/// before, and its position among the entries of that holder at that field (its targets are
/// not named: the caller may not read them).
fn anchor_of(g: (&str, Uuid, &str), pos: usize) -> String {
    let raw = json!([g.0, g.1, g.2, pos]).to_string();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
}

fn bad_anchor() -> BaseError {
    BaseError::invalid("query.bad_after", "not an anchor of the blockers of an object")
}

/// The group and position an anchor names.
fn parse_anchor(s: &str) -> Result<(String, Uuid, String, usize)> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).map_err(|_| bad_anchor())?;
    let v: (String, Uuid, String, usize) = serde_json::from_slice(&raw).map_err(|_| bad_anchor())?;
    Ok(v)
}

/// The statement for the references of one table in one direction (`from` holds, `to` is
/// pointed at): `$1` tenant, `$2` the targets, `$3` the deleted set (holders inside do not
/// count), `$4` the most rows (NULL: all), `$5` the other open transactions (only with
/// `pending`). Live links come through the partial indexes on `valid_to IS NULL`, pending links
/// of other open transactions through the index on `pending_tx`.
fn direction_sql(tb: &str, from: &str, to: &str, live: bool, pending: bool) -> String {
    // the holder: unknown (pending in another transaction) or live and not frozen
    let holder = format!(
        "LEFT JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{from} AND s.valid_to IS NULL \
         WHERE (s.object_id IS NULL OR (s.deleted_at IS NULL AND NOT s.frozen)) AND x.tenant_id=$1"
    );
    let mut branches = vec![];
    if live {
        branches.push(format!(
            "SELECT x.{from} AS h, x.{to} AS t, NULL::uuid AS p FROM {tb} x {holder} \
             AND x.{to} = ANY($2) AND x.{from} <> ALL($3) AND x.valid_to IS NULL"
        ));
    }
    if pending {
        branches.push(format!(
            "SELECT x.{from} AS h, x.{to} AS t, x.pending_tx AS p FROM {tb} x {holder} \
             AND x.pending_tx = ANY($5) AND x.valid_to IS NOT NULL AND x.{to} = ANY($2) AND x.{from} <> ALL($3)"
        ));
    }
    format!("SELECT y.h, y.t, y.p FROM ({}) y ORDER BY y.h, y.t LIMIT $4", branches.join(" UNION ALL "))
}

/// The open transactions of the tenant other than `mine`.
async fn other_open<C: GenericClient>(c: &C, tenant: Uuid, mine: Option<Uuid>) -> Result<Vec<Uuid>> {
    Ok(c.query(
        "SELECT id FROM tx WHERE tenant_id=$1 AND state IN ('open', 'ending') AND deadline > now() AND id IS DISTINCT FROM $2",
        &[&tenant, &mine],
    )
    .await
    .map_err(db)?
    .iter()
    .map(|r| r.get(0))
    .collect())
}

/// The references in the way of deleting `set` that point at `targets` (live ones with `live`,
/// and the pending ones of other open transactions), sorted by field, object, reference and
/// target; at most `limit` per table and direction, and whether one had more.
#[allow(clippy::too_many_arguments)]
async fn blocker_rows<C: GenericClient>(
    c: &C,
    m: &Model,
    tenant: Uuid,
    set: &[Uuid],
    targets: &[Uuid],
    mine: Option<Uuid>,
    live: bool,
    limit: Option<usize>,
) -> Result<(Vec<Blocker>, bool)> {
    let mut out = vec![];
    let mut more = false;
    if set.is_empty() || targets.is_empty() {
        return Ok((out, more));
    }
    let others = other_open(c, tenant, mine).await?;
    if !live && others.is_empty() {
        return Ok((out, more));
    }
    let rows_max: Option<i64> = limit.map(|l| l as i64 + 1);
    for r in m.catalog.references.iter().filter(|r| !r.weak && !NOT_PROTECTING.contains(&r.name.as_str())) {
        let mut dirs = vec![("a_id", "b_id", &r.holder.end, &r.holder.type_name)];
        if r.mutual {
            dirs.push(("b_id", "a_id", &r.target.end, &r.target.type_name));
        }
        for (from, to, field, holder_type) in dirs {
            let sql = direction_sql(&ref_table(r), from, to, live, !others.is_empty());
            let rows = if others.is_empty() {
                c.query(&sql, &[&tenant, &targets, &set, &rows_max]).await
            } else {
                c.query(&sql, &[&tenant, &targets, &set, &rows_max, &others]).await
            }
            .map_err(db)?;
            let n = rows.len();
            for row in rows.into_iter().take(limit.unwrap_or(usize::MAX)) {
                out.push(Blocker {
                    field: field.clone(),
                    holder_type: holder_type.clone(),
                    reference: r.name.clone(),
                    object: row.get(0),
                    target: row.get(1),
                    transaction: row.get(2),
                });
            }
            more |= limit.is_some_and(|l| n > l);
        }
    }
    out.sort_by(|a, b| a.key().cmp(&b.key()));
    out.dedup_by(|a, b| a.key() == b.key());
    Ok((out, more))
}

impl crate::Store {
    /// The reference check of an order that deletes `set` (in tenant `tenant`, outside any
    /// transaction), as the end of an order runs it: the number of blockers found, and the
    /// query plan of every statement. For measurements.
    #[doc(hidden)]
    pub async fn reference_check_probe(&self, tenant: Uuid, set: &[Uuid]) -> Result<(usize, Vec<(String, String)>)> {
        let c = self.client().await?;
        let (found, _) = blocker_rows(&**c, &self.model, tenant, set, set, None, true, Some(COUNT_MAX)).await?;
        let others = other_open(&**c, tenant, None).await?;
        let rows_max = Some(COUNT_MAX as i64 + 1);
        let mut plans = vec![];
        for r in self.model.catalog.references.iter().filter(|r| !r.weak && !NOT_PROTECTING.contains(&r.name.as_str())) {
            let sql = format!("EXPLAIN {}", direction_sql(&ref_table(r), "a_id", "b_id", true, !others.is_empty()));
            let rows = if others.is_empty() {
                c.query(&sql, &[&tenant, &set, &set, &rows_max]).await
            } else {
                c.query(&sql, &[&tenant, &set, &set, &rows_max, &others]).await
            }
            .map_err(db)?;
            plans.push((r.name.clone(), rows.iter().map(|x| x.get::<_, String>(0)).collect::<Vec<_>>().join("\n")));
        }
        Ok((found.len(), plans))
    }
}

/// References in the way that the caller may not see: any at all, and whether one of them is held
/// by a person's own settings (`base:PersonSettings`, in a personal room only that person reads).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Hidden {
    pub any: bool,
    pub settings: bool,
}

/// One page of blockers as the caller may see them.
pub(crate) struct Page {
    pub refs: Vec<Value>,
    /// The visible blockers, counted up to [`COUNT_MAX`].
    pub total: usize,
    /// `total` is a lower bound: counting stopped at [`COUNT_MAX`] or not every reference was
    /// looked at.
    pub capped: bool,
    pub hidden: Hidden,
    pub next: Option<String>,
}

/// `object.referenced`: the references the caller may see (`blockers`, at most [`NAMED_MAX`]),
/// their number (`total`, `total_capped` when it is a lower bound), and `more_hidden` whether
/// there are others (`hidden_settings` when one of those is held by a person's own settings).
pub(crate) fn referenced_error(p: Page) -> BaseError {
    let pending = p.refs.iter().any(|r| r.get("transaction").is_some());
    let hidden = p.hidden;
    let mut e = BaseError::conflict("object.referenced", "live references point at what the order deletes")
        .with("blockers", Value::Array(p.refs))
        .with("total", p.total)
        .with("more_hidden", hidden.any);
    if p.capped {
        e = e.with("total_capped", true);
    }
    if hidden.settings {
        e = e.with("hidden_settings", true);
    }
    let mut hint = String::from(
        "remove the references first: unlink them, or delete the referencing objects in the same order; a required reference (such as the account of another module's member record) cannot be unlinked, so delete or end the referencing object; for objects only their module writes, do it through an operation of the module the referencing object belongs to; GET /v1/objects/{id}/blockers lists them all",
    );
    if pending {
        hint.push_str("; a reference of an open transaction (`transaction`) counts until the transaction ends or is rolled back");
    }
    if hidden.any {
        hint.push_str("; references you cannot read are not named: a tenant administrator sees more of them");
    }
    if hidden.settings {
        hint.push_str(", but not those of a person's own settings (`hidden_settings`), which only that person reads: ask the people who use the object to choose something else in their settings");
    }
    e.hint(hint)
}

/// `object.deleted`: a new link to deleted object `id`.
pub(crate) fn object_deleted(id: Uuid) -> BaseError {
    BaseError::conflict("object.deleted", "the object is deleted: nothing new may point at it")
        .with("id", id.to_string())
        .hint("link to an object that is not deleted")
}

/// For a deleted object: whether the caller could read it just before its delete (`Some`);
/// `None` for one that is not deleted (or unknown). Asks the read right on its last placements
/// and types, not the right `history`.
pub(crate) async fn deleted_known<C: GenericClient>(
    store: &crate::Store,
    c: &C,
    ctx: &crate::context::Ctx,
    id: Uuid,
) -> Result<Option<bool>> {
    let row = c
        .query_opt(
            "SELECT valid_from FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NOT NULL",
            &[&ctx.tenant, &id],
        )
        .await
        .map_err(db)?;
    match row {
        None => Ok(None),
        Some(r) => Ok(Some(readable_at(store, c, ctx, id, r.get::<_, i64>(0) - 1).await?)),
    }
}

/// Whether the caller may read `id` as it lay at version `at` (its rooms and types then): the
/// read right on one of its types there, and for a hidden object the right to see it hidden.
async fn readable_at<C: GenericClient>(store: &crate::Store, c: &C, ctx: &crate::context::Ctx, id: Uuid, at: i64) -> Result<bool> {
    let Some(st) = crate::read::state_of(c, ctx.tenant, id, Some(at)).await? else { return Ok(false) };
    if st.deleted.is_some() {
        return Ok(false);
    }
    let types = crate::read::types_of(c, ctx.tenant, id, Some(at)).await?;
    for t in store.model.table_types(&types.keys().cloned().collect()) {
        if ctx.inactive.contains(Model::module_of(&t)) {
            continue;
        }
        if store.may_obj_raw(c, ctx, Art::Read, &t, &st.places, id).await? {
            return store.hidden_seen(c, ctx, id, &st.places).await;
        }
    }
    Ok(false)
}

impl Exec<'_> {
    /// What this order deleted: the objects among those it wrote whose current state, written by
    /// this order, carries the mark (at the end of an explicit transaction: by any of its requests).
    pub(crate) async fn deleted_in_order(&self) -> Result<Vec<Uuid>> {
        let ids: Vec<Uuid> = self.touched.iter().copied().collect();
        if ids.is_empty() {
            return Ok(vec![]);
        }
        Ok(self
            .tx
            .query(
                "SELECT object_id FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND valid_from=$3 AND deleted_at IS NOT NULL",
                &[&self.tenant(), &ids, &self.txn],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect())
    }

    /// Every reference in the way of deleting `set` that points at `targets` (all of `set` when
    /// `None`), sorted by field, object, reference and target: held by a live, not frozen object
    /// outside the set (pending ones of other open transactions too). A `@mutual` reference
    /// points both ways. At most `limit` per table and direction, and whether one had more.
    pub(crate) async fn blockers_of(&self, set: &[Uuid], targets: Option<&[Uuid]>, limit: Option<usize>) -> Result<(Vec<Blocker>, bool)> {
        let targets = targets.unwrap_or(set);
        blocker_rows(self.tx, self.m, self.tenant(), set, targets, self.ctx.order.transaction, true, limit).await
    }

    /// The pending references of other open transactions to objects of `set` (from outside it).
    pub(crate) async fn pending_blockers_of(&self, set: &[Uuid]) -> Result<Vec<Blocker>> {
        Ok(blocker_rows(self.tx, self.m, self.tenant(), set, set, self.ctx.order.transaction, false, None).await?.0)
    }

    /// Whether the caller may read `id` as it was before it was deleted (now, if it is not
    /// deleted); an object this order created always.
    pub(crate) async fn readable_as_if_live(&self, id: Uuid) -> Result<bool> {
        if self.new_objects.contains(&id) {
            return Ok(true);
        }
        match deleted_known(self.store, self.tx, self.ctx, id).await? {
            None => self.store.readable_on(self.tx, self.ctx, id).await,
            Some(known) => Ok(known),
        }
    }

    /// The part of `all` the caller may see: up to `limit` entries after the anchor `after`, the
    /// number of the visible ones (up to [`COUNT_MAX`]), whether others exist, and the anchor of
    /// the next page. A reference is named only when the caller may read the object holding it;
    /// its target only when the caller may read it (as if it were not deleted). Holders are
    /// looked at only until the page, the anchor of the next one and the count are known; `more`:
    /// `all` is not all there is.
    pub(crate) async fn blocker_page(&self, all: &[Blocker], more: bool, after: Option<&str>, limit: usize) -> Result<Page> {
        let after = after.map(parse_anchor).transpose()?;
        let mut holders: BTreeMap<Uuid, bool> = BTreeMap::new();
        let mut targets: BTreeMap<Uuid, bool> = BTreeMap::new();
        let mut unseen: Vec<Uuid> = vec![];
        let mut p = Page { refs: vec![], total: 0, capped: more, hidden: Hidden::default(), next: None };
        let (mut last, mut group, mut pos) = (None, None, 0usize);
        for (i, b) in all.iter().enumerate() {
            let full = p.refs.len() == limit;
            if full && p.next.is_some() && p.total >= COUNT_MAX {
                // the rest is not looked at
                p.capped |= i < all.len();
                break;
            }
            if group != Some(b.group()) {
                group = Some(b.group());
                pos = 0;
            }
            pos += 1;
            let seen = match holders.get(&b.object) {
                Some(v) => *v,
                None => {
                    if holders.len() >= HOLDERS_MAX {
                        // the rest is not looked at: no next page, the count is a lower bound
                        p.capped = true;
                        p.next = None;
                        break;
                    }
                    let v = self.new_objects.contains(&b.object) || self.store.readable_on(self.tx, self.ctx, b.object).await?;
                    holders.insert(b.object, v);
                    if !v {
                        unseen.push(b.object);
                    }
                    v
                }
            };
            if !seen {
                p.hidden.any = true;
                continue;
            }
            if p.total < COUNT_MAX {
                p.total += 1;
            } else {
                p.capped = true;
            }
            let past = after.as_ref().is_none_or(|(f, o, r, k)| {
                let g = b.group();
                let a = (f.as_str(), *o, r.as_str());
                g > a || (g == a && pos > *k)
            });
            if !past {
                continue;
            }
            if full {
                if p.next.is_none() {
                    p.next = last.clone();
                }
                continue;
            }
            // a reference any object may hold (`base:clonedFrom`): the holder's own type, as the
            // caller reads it
            let ty = if b.holder_type == i3cm_core::catalog::ANY { self.holder_type_shown(b.object).await? } else { b.holder_type.clone() };
            let mut e = json!({"object": b.object, "type": ty, "field": b.field});
            let readable = match targets.get(&b.target) {
                _ if self.ctx.order.named_deletes.contains(&b.target) => true,
                Some(v) => *v,
                None => {
                    let v = self.readable_as_if_live(b.target).await?;
                    targets.insert(b.target, v);
                    v
                }
            };
            e["target"] = if readable { json!(b.target) } else { Value::Null };
            if let Some(t) = b.transaction {
                e["transaction"] = json!(t);
            }
            p.refs.push(e);
            last = Some(anchor_of(b.group(), pos));
        }
        // a person's own settings: said, never named (one statement over the holders not seen)
        if !unseen.is_empty() {
            let types: Vec<String> = self
                .tx
                .query(
                    "SELECT DISTINCT type_name FROM object_type WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NULL",
                    &[&self.tenant(), &unseen],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            p.hidden.settings = types.iter().any(|t| self.m.is_a(t, "base:PersonSettings"));
        }
        Ok(p)
    }

    /// The type a blocker names for holder `id` of a reference any object may hold: the first
    /// type of the object the caller reads that is not implied (else the first it reads), `*`
    /// when it reads none.
    async fn holder_type_shown(&self, id: Uuid) -> Result<String> {
        let Ok(v) = self.store.view(self.tx, self.ctx, id, None, "en").await else { return Ok(i3cm_core::catalog::ANY.to_string()) };
        Ok(v.types
            .iter()
            .find(|t| !t.implied)
            .or_else(|| v.types.first())
            .map(|t| t.type_name.clone())
            .unwrap_or_else(|| i3cm_core::catalog::ANY.to_string()))
    }

    /// A new link to `b` when it is deleted: `object.deleted` to a caller who could read it before
    /// its delete, `object.not_found` to others (as for any unknown id).
    pub(crate) async fn not_deleted_target(&self, b: Uuid) -> Result<()> {
        match deleted_known(self.store, self.tx, self.ctx, b).await? {
            None => Ok(()),
            Some(true) => Err(object_deleted(b)),
            Some(false) => Err(BaseError::not_found("object.not_found", "object not found").with("id", b.to_string())),
        }
    }

    /// The end of an order: `object.referenced` when a live reference from outside points at
    /// something the order deleted. Reads at most [`COUNT_MAX`] references per table and
    /// direction.
    pub(crate) async fn check_referenced(&self) -> Result<()> {
        let t0 = std::time::Instant::now();
        let set = self.deleted_in_order().await?;
        let (all, more) = self.blockers_of(&set, None, Some(COUNT_MAX)).await?;
        if !set.is_empty() {
            tracing::debug!(deleted = set.len(), blockers = all.len(), micros = t0.elapsed().as_micros() as u64, "reference check");
        }
        if all.is_empty() {
            return Ok(());
        }
        Err(referenced_error(self.blocker_page(&all, more, None, NAMED_MAX).await?))
    }

    /// A request of an explicit transaction: what it deleted is checked at once against the
    /// state of the transaction (its own links included, as the end will see them), so the end
    /// does not refuse what a request let through. Objects whose references a `leave` hook may
    /// still release at the end ([`crate::context::OrderCtx::released`]) are checked there only.
    pub(crate) async fn check_referenced_in_request(&self) -> Result<()> {
        let set: Vec<Uuid> = self.deleted_in_order().await?.into_iter().filter(|x| !self.ctx.order.released.contains(x)).collect();
        if set.is_empty() {
            return Ok(());
        }
        // a holder the transaction deleted does not count (its state here carries the mark)
        let (all, more) = self.blockers_of(&set, None, Some(COUNT_MAX)).await?;
        if all.is_empty() {
            return Ok(());
        }
        Err(referenced_error(self.blocker_page(&all, more, None, NAMED_MAX).await?))
    }

    /// `GET /v1/objects/{id}/blockers` after the delete of the object was applied (and is rolled
    /// back): one page of what stands in its way.
    pub(crate) async fn blockers_answer(&self, after: Option<&str>, limit: usize, only: Option<&BTreeSet<Uuid>>) -> Result<Value> {
        let set = self.deleted_in_order().await?;
        let only: Option<Vec<Uuid>> = only.map(|o| o.iter().copied().collect());
        let (all, more) = self.blockers_of(&set, only.as_deref(), Some(ROUTE_ROWS_MAX)).await?;
        let p = self.blocker_page(&all, more, after, limit).await?;
        let mut v = json!({"blockers": p.refs, "total": p.total, "more_hidden": p.hidden.any, "next": p.next});
        if p.capped {
            v["total_capped"] = json!(true);
        }
        if p.hidden.settings {
            v["hidden_settings"] = json!(true);
        }
        Ok(v)
    }
}

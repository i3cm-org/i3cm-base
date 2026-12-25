//! References protect their target. Deleting is a mark: the links of a deleted object stay. In
//! exchange an order deletes nothing that a live reference from outside what it deletes still
//! points at (`object.referenced`). The check runs at the end of the order, after the `delete`
//! hooks, over everything the order deleted (the objects it deleted and what went with them:
//! parts, and the groups, memberships, assignments and settings that end with them).
//!
//! What does not count: references between objects of the deleted set, references held by
//! deleted or frozen objects, placements (they are no references) and the references of the
//! kernel listed in [`NOT_PROTECTING`]. References of hidden objects count. A pending reference of
//! another open transaction counts as live and is reported with its transaction.

use super::Exec;
use crate::context::db;
use crate::schema::ref_table;
use base64::Engine as _;
use i3cm_core::{BaseError, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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
}

/// The anchor of a page of blockers: the key of the last entry of the page before.
fn anchor_of(b: &Blocker) -> String {
    let raw = json!([b.field, b.object, b.reference, b.target]).to_string();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
}

fn bad_anchor() -> BaseError {
    BaseError::invalid("query.bad_after", "not an anchor of the blockers of an object")
}

/// The key an anchor names.
fn parse_anchor(s: &str) -> Result<(String, Uuid, String, Uuid)> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).map_err(|_| bad_anchor())?;
    let v: (String, Uuid, String, Uuid) = serde_json::from_slice(&raw).map_err(|_| bad_anchor())?;
    Ok(v)
}

/// References in the way that the caller may not see: any at all, and whether one of them is held
/// by a person's own settings (`base:PersonSettings`, in a personal room only that person reads).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Hidden {
    pub any: bool,
    pub settings: bool,
}

/// `object.referenced`: the references the caller may see (`blockers`, at most [`NAMED_MAX`]),
/// their number (`total`), and `more_hidden` whether there are others (`hidden_settings` when one
/// of those is held by a person's own settings).
pub(crate) fn referenced_error(blockers: Vec<Value>, total: usize, hidden: Hidden) -> BaseError {
    let pending = blockers.iter().any(|r| r.get("transaction").is_some());
    let mut e = BaseError::conflict("object.referenced", "live references point at what the order deletes")
        .with("blockers", Value::Array(blockers))
        .with("total", total)
        .with("more_hidden", hidden.any);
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
/// `None` for one that is not deleted (or unknown).
pub(crate) async fn deleted_known<C: tokio_postgres::GenericClient>(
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
        Some(r) => Ok(Some(store.view(c, ctx, id, Some(r.get::<_, i64>(0) - 1), "en").await.is_ok())),
    }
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

    /// Every reference in the way of deleting `set`, sorted by field, object, reference and
    /// target: held by a live, not frozen object outside the set (pending ones of other open
    /// transactions too), pointing at an object of the set. A `@mutual` reference points both ways.
    pub(crate) async fn blockers_of(&self, set: &[Uuid]) -> Result<Vec<Blocker>> {
        let mut out = vec![];
        if set.is_empty() {
            return Ok(out);
        }
        let mine = self.ctx.order.transaction;
        for r in self.m.catalog.references.iter().filter(|r| !NOT_PROTECTING.contains(&r.name.as_str())) {
            let mut dirs = vec![("a_id", "b_id", &r.holder.end, &r.holder.type_name)];
            if r.mutual {
                dirs.push(("b_id", "a_id", &r.target.end, &r.target.type_name));
            }
            for (from, to, field, holder_type) in dirs {
                let sql = format!(
                    "SELECT x.{from}, x.{to}, CASE WHEN x.valid_to IS NULL THEN NULL ELSE x.pending_tx END FROM {tb} x \
                     LEFT JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{from} AND s.valid_to IS NULL \
                     WHERE x.tenant_id=$1 AND x.{to} = ANY($2) AND x.{from} <> ALL($2) \
                     AND (x.valid_to IS NULL OR (x.pending_tx IS DISTINCT FROM $3 AND EXISTS (SELECT 1 FROM tx t WHERE t.tenant_id=x.tenant_id AND t.id=x.pending_tx \
                          AND t.state IN ('open', 'ending') AND t.deadline > now()))) \
                     AND (s.object_id IS NULL OR (s.deleted_at IS NULL AND NOT s.frozen))",
                    tb = ref_table(r)
                );
                for row in self.tx.query(&sql, &[&self.tenant(), &set, &mine]).await.map_err(db)? {
                    out.push(Blocker {
                        field: field.clone(),
                        holder_type: holder_type.clone(),
                        reference: r.name.clone(),
                        object: row.get(0),
                        target: row.get(1),
                        transaction: row.get(2),
                    });
                }
            }
        }
        out.sort_by(|a, b| a.key().cmp(&b.key()));
        out.dedup_by(|a, b| a.key() == b.key());
        Ok(out)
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
    /// number of all visible ones, whether others exist, and the anchor of the next page. A
    /// reference is named only when the caller may read the object holding it; its target only
    /// when the caller may read it (as if it were not deleted).
    pub(crate) async fn blocker_page(
        &self,
        all: &[Blocker],
        after: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<Value>, usize, Hidden, Option<String>)> {
        let after = after.map(parse_anchor).transpose()?;
        let mut holders: BTreeMap<Uuid, bool> = BTreeMap::new();
        let mut targets: BTreeMap<Uuid, bool> = BTreeMap::new();
        let (mut page, mut count, mut hidden, mut next, mut last) = (vec![], 0usize, Hidden::default(), None, None);
        for b in all {
            let seen = match holders.get(&b.object) {
                Some(v) => *v,
                None => {
                    let v = self.new_objects.contains(&b.object) || self.store.readable_on(self.tx, self.ctx, b.object).await?;
                    holders.insert(b.object, v);
                    // a person's own settings: said, never named
                    if !v && !hidden.settings {
                        let types = crate::read::types_of(self.tx, self.tenant(), b.object, None).await?;
                        hidden.settings = self.m.set_is_a(types.keys(), "base:PersonSettings");
                    }
                    v
                }
            };
            if !seen {
                hidden.any = true;
                continue;
            }
            count += 1;
            let past = after.as_ref().is_none_or(|(f, o, r, t)| b.key() > (f.as_str(), *o, r.as_str(), *t));
            if !past {
                continue;
            }
            if page.len() == limit {
                next = last.clone();
                continue;
            }
            let mut e = json!({"object": b.object, "type": b.holder_type, "field": b.field});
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
            page.push(e);
            last = Some(anchor_of(b));
        }
        Ok((page, count, hidden, next))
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
    /// something the order deleted.
    pub(crate) async fn check_referenced(&self) -> Result<()> {
        let t0 = std::time::Instant::now();
        let set = self.deleted_in_order().await?;
        let all = self.blockers_of(&set).await?;
        if !set.is_empty() {
            tracing::debug!(deleted = set.len(), blockers = all.len(), micros = t0.elapsed().as_micros() as u64, "reference check");
        }
        if all.is_empty() {
            return Ok(());
        }
        let (refs, count, hidden, _) = self.blocker_page(&all, None, NAMED_MAX).await?;
        Err(referenced_error(refs, count, hidden))
    }

    /// `GET /v1/objects/{id}/blockers` after the delete of the object was applied (and is rolled
    /// back): one page of what stands in its way.
    pub(crate) async fn blockers_answer(&self, after: Option<&str>, limit: usize, only: Option<&BTreeSet<Uuid>>) -> Result<Value> {
        let set = self.deleted_in_order().await?;
        let mut all = self.blockers_of(&set).await?;
        if let Some(only) = only {
            all.retain(|b| only.contains(&b.target));
        }
        let (refs, count, hidden, next) = self.blocker_page(&all, after, limit).await?;
        let mut v = json!({"blockers": refs, "total": count, "more_hidden": hidden.any, "next": next});
        if hidden.settings {
            v["hidden_settings"] = json!(true);
        }
        Ok(v)
    }
}

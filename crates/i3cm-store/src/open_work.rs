//! Open work: a module marks named filters `openWork`; an object such a filter finds (its `where`
//! and its `first` window, evaluated by the kernel without a caller, at the time of the check) is
//! work in progress. It does not become write-protected (`protect` of a room, taking away its
//! last own placement outside a protection: 409 `room.open_processing`) and it is not frozen,
//! neither on its own nor as a part (`freeze`, `@autoFreeze`: 409 `object.open_work`). An object
//! that carries a failure type is finally failed and counts as no open work. The kernel's own
//! orders are not bound, as for protection.
//!
//! Each check is one statement over its candidate set: the filters are compiled to SQL as named
//! filters in queries are, one `EXISTS` per filter.

use crate::Store;
use crate::context::{Ctx, db};
use crate::sql::Param;
use i3cm_core::catalog::FilterDef;
use i3cm_core::{BaseError, Model, Result};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// The most ids of open objects a refusal names.
const NAMED_IDS: usize = 10;

/// An open object and the names of the filters of open work that find it.
#[derive(Debug, Clone)]
pub(crate) struct Open {
    pub id: Uuid,
    pub filters: Vec<String>,
}

/// The objects a check looks at.
pub(crate) enum Among<'a> {
    /// Objects with a current placement (of any origin) in one of these rooms or below one, and
    /// the rooms themselves.
    Under(&'a [Uuid]),
    /// These objects.
    Ids(&'a [Uuid]),
    /// These objects, and those under these rooms as in `Under`.
    IdsUnder(&'a [Uuid], &'a [Uuid]),
}

/// Condition on candidate `c.object_id`: write-protected with the protected rooms in parameter
/// `q` (as [`crate::protect::protected_by`] decides it): a protected room itself, or an object
/// without an own placement outside every protected area that lies in one by any placement.
fn write_protected(q: usize) -> String {
    format!(
        "(c.object_id = ANY(${q}) OR (NOT EXISTS (SELECT 1 FROM object_room o WHERE o.tenant_id=$1 AND o.object_id=c.object_id AND o.valid_to IS NULL \
         AND o.origin NOT LIKE 'whole%' AND o.origin NOT LIKE 'rule:%' \
         AND NOT EXISTS (SELECT 1 FROM room_anc b WHERE b.tenant_id=$1 AND b.room_id=o.room_id AND b.anc_id = ANY(${q}))) \
         AND EXISTS (SELECT 1 FROM object_room o JOIN room_anc b ON b.tenant_id=o.tenant_id AND b.room_id=o.room_id AND b.anc_id = ANY(${q}) \
         WHERE o.tenant_id=$1 AND o.object_id=c.object_id AND o.valid_to IS NULL)))"
    )
}

impl Store {
    /// The filters of open work of the modules active in the tenant.
    pub(crate) fn open_work_filters(&self, ctx: &Ctx) -> Vec<&FilterDef> {
        self.model
            .catalog
            .modules
            .iter()
            .flat_map(|m| m.filters.iter())
            .filter(|f| {
                f.open_work && !ctx.inactive.contains(Model::module_of(&f.name)) && !ctx.inactive.contains(Model::module_of(&f.type_name))
            })
            .collect()
    }

    /// The open objects among `among`, by id. With `newly` `(now, before)` only those
    /// write-protected with the protected rooms `now` and not with `before`: the objects a change
    /// of the protection (or of placements) makes write-protected. One statement.
    pub(crate) async fn open_among<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        among: Among<'_>,
        newly: Option<(&[Uuid], &[Uuid])>,
    ) -> Result<Vec<Open>> {
        let filters = self.open_work_filters(ctx);
        if filters.is_empty() {
            return Ok(vec![]);
        }
        // the kernel's view: no rights of the caller, nothing hidden from it
        let mut k = ctx.clone();
        k.subject = i3cm_core::rights::Subject { guardian: true, ..Default::default() };
        k.hides = false;
        k.show_hidden = false;
        k.hide_limit = None;
        let mut params: Vec<Param> = vec![Box::new(ctx.tenant)];
        let cand = match among {
            Among::Under(rooms) => {
                params.push(Box::new(rooms.to_vec()));
                let n = params.len();
                format!(
                    "SELECT p.object_id FROM object_room p JOIN room_anc a ON a.tenant_id=p.tenant_id AND a.room_id=p.room_id AND a.anc_id = ANY(${n}) \
                     WHERE p.tenant_id=$1 AND p.valid_to IS NULL UNION SELECT unnest(${n}::uuid[])"
                )
            }
            Among::Ids(ids) => {
                params.push(Box::new(ids.to_vec()));
                format!("SELECT DISTINCT unnest(${}::uuid[])", params.len())
            }
            Among::IdsUnder(ids, rooms) => {
                params.push(Box::new(rooms.to_vec()));
                let n = params.len();
                params.push(Box::new(ids.to_vec()));
                let i = params.len();
                format!(
                    "SELECT p.object_id FROM object_room p JOIN room_anc a ON a.tenant_id=p.tenant_id AND a.room_id=p.room_id AND a.anc_id = ANY(${n}) \
                     WHERE p.tenant_id=$1 AND p.valid_to IS NULL UNION SELECT unnest(${n}::uuid[]) UNION SELECT unnest(${i}::uuid[])"
                )
            }
        };
        let mut conds: Vec<String> = vec![];
        if let Some((now, before)) = newly {
            params.push(Box::new(now.to_vec()));
            conds.push(write_protected(params.len()));
            params.push(Box::new(before.to_vec()));
            conds.push(format!("NOT {}", write_protected(params.len())));
        }
        // finally failed work blocks nothing: an unresolved failure (as `Store::freeze_types`
        // reads it; a resolved one kept on the object does not shield it)
        for d in self.model.catalog.types.iter().filter(|d| d.failure_of.is_some()) {
            conds.push(format!(
                "NOT EXISTS (SELECT 1 FROM {} ft WHERE ft.tenant_id=$1 AND ft.object_id=c.object_id AND ft.valid_to IS NULL AND ft.deleted_at IS NULL \
                 AND ft.\"resolution\" IS NULL)",
                crate::schema::type_table(d)
            ));
        }
        let mut arms = vec![];
        for f in filters {
            let filter = i3cm_core::paths::filter_in(
                &self.model,
                &f.type_name,
                &format!("@{}", f.name),
                i3cm_core::paths::Origin::Catalog,
                Model::module_of(&f.type_name),
                &k.inactive,
            )?;
            let cond = self.kernel_filter_sql(&filter, &f.type_name, &k, &mut params)?;
            let tb = crate::schema::type_table(self.model.require_type(&f.type_name)?);
            params.push(Box::new(f.name.clone()));
            arms.push(format!(
                "CASE WHEN EXISTS (SELECT 1 FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.object_id=c.object_id AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {cond}) THEN ${}::text END",
                params.len()
            ));
        }
        let wh = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join(" AND ")) };
        let sql = format!(
            "SELECT o.object_id, o.fs FROM (SELECT c.object_id, array_remove(ARRAY[{}], NULL) AS fs FROM ({cand}) c(object_id) \
             JOIN object_state s0 ON s0.tenant_id=$1 AND s0.object_id=c.object_id AND s0.valid_to IS NULL AND s0.deleted_at IS NULL {wh}) o \
             WHERE cardinality(o.fs) > 0 ORDER BY o.object_id",
            arms.join(", ")
        );
        let rows = c.query(&sql, &crate::sql::refs(&params)).await.map_err(db)?;
        Ok(rows.iter().map(|r| Open { id: r.get(0), filters: r.get(1) }).collect())
    }

    /// The open objects a protection of `rooms` would make write-protected, with `before` the
    /// protected rooms without them (those already write-protected stay as they are: an open
    /// object in a protected area is a finding, not a reason to refuse another protection).
    pub(crate) async fn open_under_protection<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        rooms: &[Uuid],
        before: &[Uuid],
    ) -> Result<Vec<Open>> {
        if rooms.is_empty() {
            return Ok(vec![]);
        }
        let mut now: Vec<Uuid> = before.iter().chain(rooms).copied().collect();
        now.sort();
        now.dedup();
        self.open_among(c, ctx, Among::Under(rooms), Some((&now, before))).await
    }

    /// The last check of a writing order, right after it took the tenant's clock row
    /// ([`crate::session::commit_seq`]): every writing order of the tenant takes that row as its
    /// last statement and holds it until its commit, so what another order committed before is
    /// visible now, and whatever commits later sees this order. `protect` checks its room when it
    /// runs; an order that made work open in that room and committed meanwhile is found here (in
    /// the rooms this order protected), and so is work this order left open in a room another
    /// order protected meanwhile (among the objects it wrote, and for a room it moved, the
    /// objects below it). The end of an explicit transaction (`tx`) counts every room protected
    /// since the transaction began: its earlier requests wrote pending rows nobody else saw,
    /// whatever the protection when the end began. All answer
    /// `room.open_processing`, naming no ids (only `count` and `filters`: no lookups under the
    /// tenant's clock row). Openness that arises only through other objects (reference paths,
    /// `first` windows) is not looked for here; the next `protect` or freeze finds it. Without
    /// filters of open work, and for the kernel, nothing is asked.
    pub(crate) async fn open_work_at_commit<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        protected_new: &[Uuid],
        written: &std::collections::BTreeSet<Uuid>,
        txn: i64,
        tx: Option<Uuid>,
    ) -> Result<()> {
        if ctx.subject.account.is_nil() || self.open_work_filters(ctx).is_empty() {
            return Ok(());
        }
        let fresh: Vec<Uuid> = c
            .query_one("SELECT ARRAY(SELECT room_id FROM room_protect WHERE tenant_id=$1 ORDER BY room_id)", &[&ctx.tenant])
            .await
            .map_err(db)?
            .get(0);
        let mine: Vec<Uuid> = protected_new.iter().filter(|r| fresh.contains(r)).copied().collect();
        if !mine.is_empty() {
            let before: Vec<Uuid> = fresh.iter().filter(|r| !mine.contains(r)).copied().collect();
            let open = self.open_under_protection(c, ctx, &mine, &before).await?;
            if !open.is_empty() {
                return Err(open_processing(&open, vec![]));
            }
        }
        if written.is_empty() || fresh.is_empty() {
            return Ok(());
        }
        // the rooms protected before: at the end of an explicit transaction those protected
        // before it began (its requests wrote pending work no later `protect` saw), else those
        // this order knew of
        let before: Vec<Uuid> = match tx {
            Some(t) => c
                .query_one(
                    "SELECT ARRAY(SELECT p.room_id FROM room_protect p JOIN tx t ON t.tenant_id=p.tenant_id AND t.id=$2 \
                     WHERE p.tenant_id=$1 AND p.at < t.created_at ORDER BY p.room_id)",
                    &[&ctx.tenant, &t],
                )
                .await
                .map_err(db)?
                .get(0),
            None => fresh.iter().filter(|r| ctx.subject.protected.contains(r) || mine.contains(r)).copied().collect(),
        };
        if fresh.iter().all(|r| before.contains(r)) {
            return Ok(());
        }
        // a room moved in this order (its parent link is new) brings the objects below it; a
        // room only written (renamed, say) does not
        let ids: Vec<Uuid> = written.iter().copied().collect();
        let moved: Vec<Uuid> = match self.model.ref_def(i3cm_core::catalog::ROOM_PARENT) {
            Some(def) => c
                .query(
                    &format!(
                        "SELECT a_id FROM {} WHERE tenant_id=$1 AND a_id = ANY($2) AND valid_to IS NULL AND valid_from=$3",
                        crate::schema::ref_table(def)
                    ),
                    &[&ctx.tenant, &ids, &txn],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect(),
            None => vec![],
        };
        let open = self.open_among(c, ctx, Among::IdsUnder(&ids, &moved), Some((&fresh, &before))).await?;
        if !open.is_empty() {
            return Err(open_processing(&open, vec![]));
        }
        Ok(())
    }

    /// 409 `room.open_processing` for the open objects `open`, naming in `ids` those of the
    /// first ten the caller may read (at most ten probes).
    pub(crate) async fn open_processing_error<C: GenericClient>(&self, c: &C, ctx: &Ctx, open: &[Open]) -> Result<BaseError> {
        let mut ids = vec![];
        for o in open.iter().take(NAMED_IDS) {
            if self.readable_on(c, ctx, o.id).await? {
                ids.push(o.id.to_string());
            }
        }
        Ok(open_processing(open, ids))
    }
}

/// 409 `room.open_processing`: objects still being worked on would become write-protected.
/// `count` counts them all, `ids` names `ids` (absent when empty), `filters` the filters of open
/// work that find them.
fn open_processing(open: &[Open], ids: Vec<String>) -> BaseError {
    let mut filters: Vec<String> = open.iter().flat_map(|o| o.filters.iter().cloned()).collect();
    filters.sort();
    filters.dedup();
    let mut e = BaseError::conflict("room.open_processing", "objects that are still being worked on would become write-protected")
        .with("count", open.len().to_string())
        .with("filters", filters.join(","));
    if !ids.is_empty() {
        e = e.with("ids", ids.join(","));
    }
    e
}

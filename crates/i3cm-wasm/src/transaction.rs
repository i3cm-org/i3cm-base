//! Transaction hooks (phase `transaction`): once at the end of a transaction, per type, with the
//! list of the objects of that type the transaction changed and the kinds of change.
//!
//! While an order runs, [`note_op`] records per object what happened to it (`create`, `update`,
//! `delete`, `attach`, `detach`, `link`, `unlink`, `content`, `text`, `freeze`) and, when a hook
//! asks for it, `part` at every whole (over all levels) a part of which was created, changed,
//! deleted or moved to another whole. At the end, [`transaction_phase`] runs the hooks of the
//! deprecated phase `commit` (per object) and then the transaction hooks: in the order of the
//! module dependencies (a required module first), within a module by type name, each as the
//! module's first carrier, read-only, in pages of [`PAGE`] objects. Any of them may refuse the
//! transaction. A type without transaction hooks costs nothing: nothing is recorded unless an
//! active module declares one.

use super::{Inner, Shared, hook_frame, hook_sees};
use i3cm_core::catalog::{HookDef, Model, TRANSACTION_PHASE};
use i3cm_core::{BaseError, Result as IResult};
use i3cm_store::context::Ctx;
use i3cm_store::order::Op;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

/// Objects per call of a transaction hook; a longer list comes in several pages.
pub(crate) const PAGE: usize = 100;

/// What a transaction did to one object.
#[derive(Default, Clone, Debug)]
pub(crate) struct Changed {
    /// The types the object carried before or after a change (a detached type counts).
    types: BTreeSet<String>,
    /// The kinds of change, each once.
    kinds: BTreeSet<&'static str>,
    /// Deleted in the transaction (and not created again).
    deleted: bool,
    /// Types attached and detached in the transaction (`attach`, `detach`).
    attached: BTreeSet<String>,
    detached: BTreeSet<String>,
    /// The accounts that wrote the changes: the identity of the frame that ran each operation
    /// (a carrier acting through `impersonate`, not the outer caller).
    by: BTreeSet<Uuid>,
}

/// The changes of a transaction, per object.
pub(crate) type Changes = BTreeMap<Uuid, Changed>;

/// The transaction hooks of the modules active in the tenant: (module, hook), in the order they
/// run (module dependencies first, then module name; within a module by type name, then
/// declaration).
pub(crate) fn hooks<'a>(model: &'a Model, inactive: &BTreeSet<String>) -> Vec<(&'a str, &'a HookDef)> {
    let mods: Vec<&i3cm_core::catalog::Module> = model.catalog.modules.iter().filter(|m| !inactive.contains(&m.name)).collect();
    let req: BTreeMap<&str, Vec<&str>> =
        model.catalog.modules.iter().map(|m| (m.name.as_str(), m.requires.iter().map(String::as_str).collect())).collect();
    let depth = module_depths(&req);
    let depth = |name: &str| depth.get(name).copied().unwrap_or(0);
    let mut out: Vec<(usize, &str, usize, &HookDef)> = vec![];
    for m in mods {
        for (i, h) in m
            .hooks
            .iter()
            .enumerate()
            .filter(|(_, h)| h.phase == TRANSACTION_PHASE && !i3cm_core::checker::is_save_conflict_type(&h.type_name))
        {
            out.push((depth(&m.name), m.name.as_str(), i, h));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)).then(a.3.type_name.cmp(&b.3.type_name)).then(a.2.cmp(&b.2)));
    out.into_iter().map(|(_, m, _, h)| (m, h)).collect()
}

/// The depth of each module in its requirements: the longest chain of `requires` below it (0
/// for a module that requires nothing known). A cycle counts its modules once.
pub(crate) fn module_depths<'a>(req: &BTreeMap<&'a str, Vec<&'a str>>) -> BTreeMap<&'a str, usize> {
    fn visit<'a>(
        m: &'a str,
        req: &BTreeMap<&'a str, Vec<&'a str>>,
        on_path: &mut BTreeSet<&'a str>,
        memo: &mut BTreeMap<&'a str, usize>,
    ) -> usize {
        if let Some(d) = memo.get(m) {
            return *d;
        }
        if !on_path.insert(m) {
            return 0;
        }
        let mut d = 0;
        for r in req.get(m).into_iter().flatten() {
            if req.contains_key(r) {
                d = d.max(visit(r, req, on_path, memo) + 1);
            }
        }
        on_path.remove(m);
        memo.insert(m, d);
        d
    }
    let mut memo = BTreeMap::new();
    for m in req.keys() {
        visit(m, req, &mut BTreeSet::new(), &mut memo);
    }
    memo
}

/// What an order has to record for transaction hooks: nothing, the objects, or the objects and
/// the wholes of changed parts (`part`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Record {
    Nothing,
    Objects,
    WithWholes,
}

pub(crate) fn record(model: &Model, inactive: &BTreeSet<String>) -> Record {
    let hs = hooks(model, inactive);
    if hs.is_empty() {
        Record::Nothing
    } else if hs.iter().any(|(_, h)| h.wants_any(["part"])) {
        Record::WithWholes
    } else {
        Record::Objects
    }
}

/// The kind of change an operation makes at its object, for transaction hooks.
fn kind_of(op: &Op) -> Option<&'static str> {
    Some(match op {
        Op::Create { .. } | Op::CloneOne { .. } => "create",
        Op::Update { .. } => "update",
        Op::Delete { .. } => "delete",
        Op::Attach { .. } => "attach",
        Op::Detach { .. } => "detach",
        Op::Content { .. } | Op::SetContent { .. } => "content",
        Op::Text { .. } | Op::SetText { .. } => "text",
        Op::Freeze { .. } => "freeze",
        _ => return None,
    })
}

/// Before an operation: what the record needs of the state before it (the types of the object it
/// changes, the wholes of the objects whose data it changes; see [`datum_ends`]).
pub(crate) struct Before {
    types: Vec<String>,
    wholes: Vec<Uuid>,
}

/// The objects a link event changes the data of: the holder always, the target when its end is a
/// datum too (mutual, part of).
pub(crate) fn datum_ends(model: &Model, links: &[super::LinkEvent]) -> Vec<Uuid> {
    let mut out = vec![];
    for (_, _, id, end, _, reference) in links {
        let Some(def) = model.ref_def(reference) else { continue };
        let holder = &def.holder.end == end;
        if holder || def.is_datum(i3cm_core::catalog::Side::Target) {
            out.push(*id);
        }
    }
    out
}

async fn types_of(shared: &Shared, ctx: &Ctx, id: Uuid) -> IResult<Vec<String>> {
    let g = shared.session.lock().await;
    let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
    shared.store.types_in(s.client(), ctx.tenant, id).await
}

async fn wholes(shared: &Shared, ctx: &Ctx, ids: &[Uuid]) -> IResult<Vec<Uuid>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let g = shared.session.lock().await;
    let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
    // per object: the holder of a link to its whole names the whole even when the whole is one
    // of `ids` itself (both ends of a part link are data)
    let out: BTreeSet<Uuid> = shared.store.wholes_deep_each(s.client(), ctx.tenant, ids).await?.into_iter().collect();
    Ok(out.into_iter().collect())
}

/// The object an operation names, resolved (objects created earlier in the order count).
async fn target(shared: &Shared, op: &Op) -> Option<Uuid> {
    let id = super::target_of(op).or(match op {
        Op::Freeze { id } => Some(id.as_str()),
        _ => None,
    })?;
    shared.session.lock().await.as_ref().and_then(|s| s.resolve_id(id))
}

/// Read what the record needs before `op` runs (only when something is recorded).
pub(crate) async fn before(rt: &Inner, shared: &Shared, ctx: &Ctx, op: &Op, links: &[super::LinkEvent]) -> IResult<Option<Before>> {
    let mode = record(&rt.model, &ctx.inactive);
    if mode == Record::Nothing {
        return Ok(None);
    }
    let t = target(shared, op).await;
    let types = match t {
        Some(id) if kind_of(op).is_some() => types_of(shared, ctx, id).await?,
        _ => vec![],
    };
    let wholes = if mode == Record::WithWholes {
        let mut ids: Vec<Uuid> = datum_ends(&rt.model, links);
        if let Some(id) = t.filter(|_| part_change(&rt.model, op)) {
            ids.push(id);
        }
        wholes(shared, ctx, &ids).await?
    } else {
        vec![]
    };
    Ok(Some(Before { types, wholes }))
}

/// Whether the operation changes its object as a part (a freeze, hide, move or a derived text
/// does not).
fn part_change(model: &Model, op: &Op) -> bool {
    match op {
        Op::Text { text_type, .. } | Op::SetText { text_type, .. } => !model.text_type(text_type).is_some_and(|d| d.derived),
        _ => !matches!(kind_of(op), None | Some("freeze")),
    }
}

/// After `op` ran (`created`: the object it created): record its changes. `freeze`: the object
/// gets frozen at the end of the order (`@autoFreeze`, or a `freeze` its hooks let through).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn note_op(
    rt: &Inner,
    shared: &Shared,
    ctx: &Ctx,
    op: &Op,
    created: Option<Uuid>,
    links: &[super::LinkEvent],
    pre: Option<Before>,
    freeze: bool,
) -> IResult<()> {
    let Some(pre) = pre else { return Ok(()) };
    let mut notes: Vec<(Uuid, Vec<String>, &'static str, bool)> = vec![];
    let t = created.or(target(shared, op).await);
    if let (Some(id), Some(kind)) = (t, kind_of(op)) {
        // `freeze` is recorded only when it goes through (the caller may freeze the object)
        if kind != "freeze" || freeze {
            let deleted = kind == "delete";
            let mut types = pre.types.clone();
            if !deleted {
                types.extend(types_of(shared, ctx, id).await?);
            }
            notes.push((id, types, kind, deleted));
            if freeze && kind == "create" {
                notes.push((id, vec![], "freeze", false));
            }
        }
    }
    for (on, types, id, _, _, _) in links {
        notes.push((*id, types.clone(), on, false));
    }
    let mut parts = pre.wholes;
    if record(&rt.model, &ctx.inactive) == Record::WithWholes {
        let mut ids = datum_ends(&rt.model, links);
        if let Some(id) = t.filter(|_| part_change(&rt.model, op) && !matches!(op, Op::Delete { .. })) {
            ids.push(id);
        }
        parts.extend(wholes(shared, ctx, &ids).await?);
    }
    parts.sort();
    parts.dedup();
    for w in parts {
        notes.push((w, types_of(shared, ctx, w).await?, "part", false));
    }
    let typed = match op {
        Op::Attach { type_name, .. } => Some((type_name.clone(), true)),
        Op::Detach { type_name, .. } => Some((type_name.clone(), false)),
        _ => None,
    };
    let mut g = shared.changes.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(id), Some((t, on))) = (t, typed) {
        let e = g.entry(id).or_default();
        if on {
            e.attached.insert(t);
        } else {
            e.detached.insert(t);
        }
    }
    let me = ctx.me();
    for (id, types, kind, deleted) in notes {
        let e = g.entry(id).or_default();
        e.by.insert(me);
        e.types.extend(types);
        e.kinds.insert(kind);
        if deleted {
            e.deleted = true;
        } else if kind == "create" {
            e.deleted = false;
        }
    }
    Ok(())
}

/// The parts a delete took along whose modules' delete hooks ran for them (see
/// `super::cascade_events`): deleted for transaction hooks as well, with the types of those
/// modules only (the cascade within the module of the object named stays as before).
pub(crate) fn note_parts_deleted(rt: &Inner, shared: &Shared, ctx: &Ctx, parts: &[super::PartEvent]) {
    if parts.is_empty() || record(&rt.model, &ctx.inactive) == Record::Nothing {
        return;
    }
    let me = ctx.me();
    let mut g = shared.changes.lock().unwrap_or_else(|e| e.into_inner());
    for p in parts {
        let e = g.entry(p.id).or_default();
        e.by.insert(me);
        e.types.extend(p.types.iter().filter(|t| p.modules.contains(Model::module_of(t))).cloned());
        e.kinds.insert("delete");
        e.deleted = true;
    }
}

/// The context a transaction hook of `module` reads with: its first carrier, in the order's
/// transaction.
async fn carrier_ctx(rt: &Inner, shared: &Shared, ctx: &Ctx, module: &str) -> IResult<Ctx> {
    let carrier = rt.model.catalog.modules.iter().find(|m| m.name == module).and_then(|m| m.carriers.first()).ok_or_else(|| {
        BaseError::invalid("module.no_carrier", "a transaction hook runs as a carrier of its module, and the module has none")
            .with("module", module)
            .hint("declare a carrier in the module (`carriers`): a transaction hook reads with its rights")
    })?;
    let g = shared.session.lock().await;
    let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
    let account = shared.store.module_carrier_on(s.client(), ctx.tenant, module, &carrier.name).await?;
    let mut c = shared.store.ctx_on(s.client(), ctx.tenant, account).await?;
    c.order.as_module = true;
    Ok(c)
}

/// The changes as a request of a long transaction keeps them until its end (`tx_call.changes`).
pub(crate) fn changes_json(c: &Changes) -> Value {
    Value::Object(
        c.iter()
            .map(|(id, x)| {
                (
                    id.to_string(),
                    json!({"types": x.types, "kinds": x.kinds, "deleted": x.deleted, "attached": x.attached, "detached": x.detached, "by": x.by}),
                )
            })
            .collect(),
    )
}

/// Add the changes a request kept (`changes_json`) to `into`: a later request adds to the sets
/// and decides `deleted`.
fn merge_changes(into: &mut Changes, v: &Value) {
    let strs = |x: &Value| -> Vec<String> { x.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect() };
    for (id, x) in v.as_object().into_iter().flatten() {
        let Ok(id) = Uuid::parse_str(id) else { continue };
        let e = into.entry(id).or_default();
        e.types.extend(strs(&x["types"]));
        e.kinds.extend(
            strs(&x["kinds"]).iter().filter_map(|k| i3cm_core::catalog::TRANSACTION_KINDS.iter().find(|s| **s == k.as_str()).copied()),
        );
        e.attached.extend(strs(&x["attached"]));
        e.detached.extend(strs(&x["detached"]));
        e.by.extend(strs(&x["by"]).iter().filter_map(|s| Uuid::parse_str(s).ok()));
        e.deleted = x["deleted"].as_bool().unwrap_or(e.deleted);
    }
}

/// A request of a long transaction (not its end): the hooks of the deprecated phase `commit` run
/// per request as for an order; the transaction hooks wait for the end, so the request keeps
/// what it changed with its pending work.
pub(crate) async fn step_phase(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx) -> IResult<()> {
    super::run_commit_hooks(rt, shared, ctx).await?;
    // the changes are kept only when an active module declares a transaction hook (one entry per
    // object); what the request deleted out of a bound filter always, for the filter hooks of the
    // end
    let mut changes = if hooks(&rt.model, &ctx.inactive).is_empty() {
        json!({})
    } else {
        changes_json(&shared.changes.lock().unwrap_or_else(|e| e.into_inner()))
    };
    let mut gone = gone_json(rt, shared);
    let mut g = shared.session.lock().await;
    let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
    if gone.values().any(|v| !v["old"].is_null()) {
        // the states the earlier requests kept count against the transaction's limit
        let kept: i64 = match s.tx_call() {
            Some((t, _)) => s
                .client()
                .query_one(
                    "SELECT count(*) FROM tx_call c, jsonb_each(c.changes->'_gone') g \
                     WHERE c.tenant_id=$1 AND c.tx=$2 AND jsonb_typeof(g.value->'old') = 'object'",
                    &[&ctx.tenant, &t],
                )
                .await
                .map_err(|e| BaseError::internal(e.to_string()))?
                .get(0),
            None => 0,
        };
        cap_old(&mut gone, TX_OLD_MAX.saturating_sub(usize::try_from(kept).unwrap_or(usize::MAX)));
    }
    if !gone.is_empty() {
        changes[GONE] = Value::Object(gone);
    }
    // the wholes the request linked new objects to: the end's answers name none of them either
    let unnamed: serde_json::Map<String, Value> =
        shared.unnamed.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(w, id)| (w.to_string(), json!(id))).collect();
    if !unnamed.is_empty() {
        changes[UNNAMED] = Value::Object(unnamed);
    }
    if changes.as_object().is_some_and(|m| m.is_empty()) {
        return Ok(());
    }
    s.set_tx_changes(changes);
    Ok(())
}

/// The most states before a delete (`old`) the requests of one long transaction keep for the
/// `leave` hooks of its end: as many objects as one delete may take with it (the parts of a
/// whole); the hooks of further deleted objects get `deleted` without `old`, the transaction
/// does not fail for it.
pub(crate) const TX_OLD_MAX: usize = 10_000;

/// Keep at most `allowed` states (`old`) in `gone`, in the order of the ids; the others become
/// `null`.
fn cap_old(gone: &mut serde_json::Map<String, Value>, allowed: usize) {
    let mut n = 0usize;
    for v in gone.values_mut() {
        if v["old"].is_null() {
            continue;
        }
        if n >= allowed {
            v["old"] = Value::Null;
        } else {
            n += 1;
        }
    }
}

/// The key in `tx_call.changes` under which a request of a long transaction keeps the wholes it
/// linked new objects to that no answer names (`Shared::unnamed`), with their generic refusal.
const UNNAMED: &str = "_unnamed";

/// At the end of a long transaction: the wholes its requests kept under [`UNNAMED`], named by no
/// answer of the end either.
pub(crate) async fn take_unnamed(shared: &Shared) -> IResult<()> {
    let kept = {
        let g = shared.session.lock().await;
        let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
        s.tx_kept_changes().await?
    };
    let mut g = shared.unnamed.lock().unwrap_or_else(|e| e.into_inner());
    for v in &kept {
        for (w, id) in v.get(UNNAMED).and_then(Value::as_object).into_iter().flatten() {
            let Ok(w) = Uuid::parse_str(w) else { continue };
            let id = super::GENERIC_REFUSALS.iter().find(|g| id.as_str() == Some(**g)).copied().unwrap_or("create.link_refused");
            g.entry(w).or_insert(id);
        }
    }
    Ok(())
}

/// The key in `tx_call.changes` under which a request of a long transaction keeps the objects it
/// deleted out of bound filters (no object id: [`merge_changes`] passes over it).
const GONE: &str = "_gone";

/// The objects this request deleted (its parts included) that belonged to bound filters when the
/// request first touched them: the filters (name and type), the object as the request could read
/// it before the delete (`old`, null if it could not, and beyond [`super::OLD_MAX`] per request
/// and [`TX_OLD_MAX`] per transaction) and its types then: what the `leave` hooks of the end
/// need, nothing else.
fn gone_json(rt: &Inner, shared: &Shared) -> serde_json::Map<String, Value> {
    let old = shared.old.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let trans = shared.trans.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let types = shared.types_before.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut out = serde_json::Map::new();
    for (id, o) in old {
        let filters: Vec<Value> =
            trans.get(&id).into_iter().flatten().filter_map(|i| rt.bound.get(*i)).map(|b| json!([b.name, b.type_name])).collect();
        if filters.is_empty() {
            continue;
        }
        out.insert(id.to_string(), json!({"filters": filters, "old": o, "types": types.get(&id)}));
    }
    out
}

/// The end of a long transaction, before it applies the transaction: an object a request deleted
/// counts as belonging, before the transaction, also to the bound filters it belonged to just
/// before that request, so it leaves them at the end (with `deleted` and `old`), also when an
/// earlier request of the transaction created it. Within one request, as within an order, out and
/// back is nothing.
pub(crate) async fn take_gone(rt: &Inner, shared: &Shared) -> IResult<()> {
    let kept = {
        let g = shared.session.lock().await;
        let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
        s.tx_kept_changes().await?
    };
    for v in &kept {
        for (id, g) in v.get(GONE).and_then(Value::as_object).into_iter().flatten() {
            let Ok(id) = Uuid::parse_str(id) else { continue };
            let filters: BTreeSet<usize> = g["filters"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| rt.bound.iter().position(|b| f[0] == json!(b.name) && f[1] == json!(b.type_name)))
                .collect();
            if filters.is_empty() {
                continue;
            }
            shared.trans.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_default().extend(filters);
            shared.old.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_insert_with(|| g["old"].clone());
            if let Some(t) = g["types"].as_array() {
                let t: Vec<String> = t.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                shared.types_before.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_insert(t);
            }
        }
    }
    Ok(())
}

/// The end of a long transaction: what its requests changed, with what the end itself changed
/// (filter hooks, placement rules), goes to the transaction hooks once, as for an order.
pub(crate) async fn end_phase(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx) -> IResult<()> {
    let kept = {
        let g = shared.session.lock().await;
        let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
        s.tx_kept_changes().await?
    };
    {
        let mut g = shared.changes.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::mem::take(&mut *g);
        for v in &kept {
            merge_changes(&mut g, v);
        }
        merge_changes(&mut g, &changes_json(&now));
    }
    transaction_phase(rt, shared, ctx).await
}

/// The end of a transaction for its hooks: the hooks of the deprecated phase `commit` (once per
/// hook and object), then the transaction hooks on the end state, with what the transaction
/// freezes frozen already. Both only read; any of them may refuse the transaction (the caller
/// aborts it). Orders of their own call it after their filter hooks and placement rules; a long
/// transaction calls it at its end the same way.
pub(crate) async fn transaction_phase(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx) -> IResult<()> {
    super::run_commit_hooks(rt, shared, ctx).await?;
    run_transaction_hooks(rt, shared, ctx).await
}

async fn run_transaction_hooks(rt: &Arc<Inner>, shared: &Arc<Shared>, ctx: &mut Ctx) -> IResult<()> {
    let hs = hooks(&rt.model, &ctx.inactive);
    if hs.is_empty() {
        return Ok(());
    }
    let changes: Changes = shared.changes.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if changes.is_empty() {
        return Ok(());
    }
    // the hooks see the end state with what the order freezes frozen
    {
        let mut g = shared.session.lock().await;
        let s = g.as_mut().ok_or_else(|| BaseError::internal("order lost its session"))?;
        s.freeze_marked(&shared.store, ctx).await?;
    }
    let mut carriers: BTreeMap<&str, Ctx> = BTreeMap::new();
    for (module, h) in hs {
        let list: Vec<Value> = changes
            .iter()
            .filter(|(_, c)| hook_sees(&rt.model, &c.types, module, &h.type_name) && h.wants_any(c.kinds.iter().copied()))
            .map(|(id, c)| {
                let mut v = json!({ "id": id, "kinds": c.kinds.iter().collect::<Vec<_>>(), "deleted": c.deleted });
                if !c.attached.is_empty() {
                    v["attached"] = json!(c.attached);
                }
                if !c.detached.is_empty() {
                    v["detached"] = json!(c.detached);
                }
                // one writer as its id, several as a list
                v["by"] = match c.by.len() {
                    1 => json!(c.by.first()),
                    _ => json!(c.by),
                };
                v
            })
            .collect();
        if list.is_empty() {
            continue;
        }
        let cctx = match carriers.get(module) {
            Some(c) => c.clone(),
            None => {
                let c = carrier_ctx(rt, shared, ctx, module).await.map_err(|e| e.with("hook", format!("{module}:{}", h.op)))?;
                carriers.insert(module, c.clone());
                c
            }
        };
        let pages = list.len().div_ceil(PAGE);
        for (i, page) in list.chunks(PAGE).enumerate() {
            let params = json!({ "phase": TRANSACTION_PHASE, "type": h.type_name, "changed": page, "page": i, "pages": pages });
            // naming no whole the kernel linked a new object to (also of an earlier request)
            // and over a part a delete took along that the caller cannot read, the generic
            // `delete.part_refused` (as for the part's delete hooks)
            if let Err(e) = hook_frame(rt, shared, &cctx, module, &h.op, 0, false, params.clone()).await {
                return Err(super::tx_hook_refusal(shared, e, &params));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{cap_old, module_depths};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    /// Beyond the allowed number the states before a delete become `null`; entries without one
    /// stay as they are and do not count.
    #[test]
    fn states_before_a_delete_are_capped() {
        let mut gone = serde_json::Map::new();
        for (k, old) in [("a", json!({"id": "a"})), ("b", Value::Null), ("c", json!({"id": "c"})), ("d", json!({"id": "d"}))] {
            gone.insert(k.into(), json!({"filters": [["m:f", "m:T"]], "old": old}));
        }
        cap_old(&mut gone, 2);
        let olds: Vec<bool> = gone.values().map(|v| v["old"].is_null()).collect();
        assert_eq!(olds, [false, true, false, true]);
        assert_eq!(gone.len(), 4, "every entry stays: its hooks still run, with deleted");
        cap_old(&mut gone, 0);
        assert!(gone.values().all(|v| v["old"].is_null() && v["filters"].is_array()));
    }

    /// R requires A, A requires B, B requires C; M requires all four directly: the longest chain
    /// decides, so M runs last, after R, although it names C directly.
    #[test]
    fn modules_run_after_everything_they_require() {
        let req: BTreeMap<&str, Vec<&str>> =
            [("R", vec!["A"]), ("A", vec!["B"]), ("B", vec!["C"]), ("C", vec![]), ("M", vec!["R", "A", "B", "C"])].into_iter().collect();
        let d = module_depths(&req);
        let mut order: Vec<&str> = req.keys().copied().collect();
        order.sort_by(|a, b| d[a].cmp(&d[b]).then(a.cmp(b)));
        assert_eq!(order, vec!["C", "B", "A", "R", "M"]);
        // a cycle ends without looping; unknown modules count nothing
        let req: BTreeMap<&str, Vec<&str>> = [("X", vec!["Y", "base"]), ("Y", vec!["X"])].into_iter().collect();
        let d = module_depths(&req);
        assert!(d["X"] <= 2 && d["Y"] <= 2, "{d:?}");
    }
}

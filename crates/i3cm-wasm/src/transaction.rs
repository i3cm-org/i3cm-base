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

use super::{Inner, Shared, foreign_settings, hook_frame};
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
}

/// The changes of a transaction, per object.
pub(crate) type Changes = BTreeMap<Uuid, Changed>;

/// The transaction hooks of the modules active in the tenant: (module, hook), in the order they
/// run (module dependencies first, then module name; within a module by type name, then
/// declaration).
pub(crate) fn hooks<'a>(model: &'a Model, inactive: &BTreeSet<String>) -> Vec<(&'a str, &'a HookDef)> {
    let mods: Vec<&i3cm_core::catalog::Module> = model.catalog.modules.iter().filter(|m| !inactive.contains(&m.name)).collect();
    // the depth of a module in its requirements: base modules first
    let depth = |name: &str| -> usize {
        let mut d = 0;
        let mut level: Vec<&str> = vec![name];
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        while !level.is_empty() && d < 64 {
            let next: Vec<&str> = level
                .iter()
                .filter_map(|n| model.catalog.modules.iter().find(|m| m.name == *n))
                .flat_map(|m| m.requires.iter().map(String::as_str))
                .filter(|r| seen.insert(r))
                .collect();
            if next.is_empty() {
                break;
            }
            d += 1;
            level = next;
        }
        d
    };
    let mut out: Vec<(usize, &str, usize, &HookDef)> = vec![];
    for m in mods {
        for (i, h) in m.hooks.iter().enumerate().filter(|(_, h)| h.phase == TRANSACTION_PHASE) {
            out.push((depth(&m.name), m.name.as_str(), i, h));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)).then(a.3.type_name.cmp(&b.3.type_name)).then(a.2.cmp(&b.2)));
    out.into_iter().map(|(_, m, _, h)| (m, h)).collect()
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
        Op::Create { .. } => "create",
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
    shared.store.wholes_deep(s.client(), ctx.tenant, ids).await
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
        if let Some(id) = t.filter(|_| part_change(op)) {
            ids.push(id);
        }
        wholes(shared, ctx, &ids).await?
    } else {
        vec![]
    };
    Ok(Some(Before { types, wholes }))
}

/// Whether the operation changes its object as a part (a freeze, hide or move does not).
fn part_change(op: &Op) -> bool {
    !matches!(kind_of(op), None | Some("freeze"))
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
        if let Some(id) = t.filter(|_| part_change(op) && !matches!(op, Op::Delete { .. })) {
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
    for (id, types, kind, deleted) in notes {
        let e = g.entry(id).or_default();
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

/// The context a transaction hook of `module` reads with: its first carrier, in the order's
/// transaction.
async fn carrier_ctx(rt: &Inner, shared: &Shared, ctx: &Ctx, module: &str) -> IResult<Ctx> {
    let carrier = rt.model.catalog.modules.iter().find(|m| m.name == module).and_then(|m| m.carriers.first()).ok_or_else(|| {
        BaseError::invalid("module.no_carrier", "a transaction hook runs as a carrier of its module, and the module has none")
            .with("module", module)
    })?;
    let g = shared.session.lock().await;
    let s = g.as_ref().ok_or_else(|| BaseError::internal("order lost its session"))?;
    let account = shared.store.module_carrier_on(s.client(), ctx.tenant, module, &carrier.name).await?;
    let mut c = shared.store.ctx_on(s.client(), ctx.tenant, account).await?;
    c.order.as_module = true;
    Ok(c)
}

/// The end of a transaction for its hooks: the hooks of the deprecated phase `commit` (once per
/// hook and object), then the transaction hooks on the end state, with what the transaction
/// freezes frozen already. Both only read; any of them may refuse the transaction (the caller
/// aborts it). Orders (way A) call it after their filter hooks and placement rules; a long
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
            .filter(|(_, c)| {
                let types: Vec<String> = c.types.iter().cloned().collect();
                c.types.iter().any(|t| t == &h.type_name || rt.model.is_a(t, &h.type_name))
                    && !foreign_settings(&rt.model, &types, module)
                    && h.wants_any(c.kinds.iter().copied())
            })
            .map(|(id, c)| {
                let mut v = json!({ "id": id, "kinds": c.kinds.iter().collect::<Vec<_>>(), "deleted": c.deleted });
                if !c.attached.is_empty() {
                    v["attached"] = json!(c.attached);
                }
                if !c.detached.is_empty() {
                    v["detached"] = json!(c.detached);
                }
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
            hook_frame(rt, shared, &cctx, module, &h.op, 0, false, params).await?;
        }
    }
    Ok(())
}

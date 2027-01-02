//! An open order: one database transaction that stays open across several steps, used by
//! plain orders and by module code (one transaction per order, writes go straight in,
//! any error aborts the whole order).

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::{Exec, Op, OrderResult};
use i3cm_core::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// Who acts in an order beyond the account: module, function and tool.
#[derive(Debug, Clone, Default)]
pub struct Audit {
    pub module: Option<String>,
    pub function: Option<String>,
    pub tool: Option<String>,
}

#[derive(Default, Clone)]
struct State {
    local: HashMap<String, Uuid>,
    new_objects: BTreeSet<Uuid>,
    touched: BTreeSet<Uuid>,
    /// Objects at lookup ends of links made or ended (no version; cardinalities checked).
    ends: BTreeSet<Uuid>,
    detached: BTreeSet<Uuid>,
    /// Existing objects a type was attached to in this order.
    attached: BTreeSet<Uuid>,
    links: Vec<Uuid>,
    /// Links ended in this order (their ids).
    unlinked: Vec<Uuid>,
    /// Whether the tenant had an administrator before the first operation that could remove one
    /// (set lazily; `None` while no such operation ran).
    admin_before: Option<bool>,
    warnings: Vec<serde_json::Value>,
    promote: Vec<(String, String)>,
    /// Existing objects this order has locked (row lock until commit).
    locked: BTreeSet<Uuid>,
    /// Locked objects whose version this order has raised (placements alone do not).
    bumped: BTreeSet<Uuid>,
    /// Objects to freeze at the end of the order.
    to_freeze: crate::order::Freezing,
    /// Groups whose membership limits this order has already checked.
    limits_checked: BTreeSet<Uuid>,
    /// Rooms and wholes taken from model objects: errors never name them.
    unnamed: BTreeSet<Uuid>,
    /// What the order found visible for an account (the read check of each operation).
    seen: crate::order::Seen,
    /// Written outside the operations (module activation): number the transaction anyway.
    marked: bool,
    /// Uploads module code created in this order: their files go if it does not commit.
    staged: Vec<String>,
    /// Accounts deactivated or deleted in this order: their locks end when it commits.
    freed: BTreeSet<Uuid>,
    /// Filter events of this order, numbered and written right after the commit number.
    events: Vec<PendingEvent>,
    /// The answer recorded for the idempotency key when it is not the order result (module
    /// operations answer with what their code returns).
    answer: Option<serde_json::Value>,
    /// Objects whose full-text index rows are rewritten at the end of the order.
    searched: BTreeSet<Uuid>,
    /// Operations ran since the placement rules were last evaluated.
    rules_dirty: bool,
    /// Placements the kernel wrote for the order (rules, parts following their wholes).
    movements: u64,
    /// Objects made by a clone (required values checked on the end state).
    cloned: BTreeSet<Uuid>,
    /// What each clone reports, by the id of the clone.
    clones: BTreeMap<Uuid, serde_json::Value>,
    /// What the kernel's ends of weak links left (holders, for `_written` and the park check).
    weak: crate::order::WeakEnded,
    /// The original types of objects the order asked placing rights for.
    originals: HashMap<Uuid, BTreeSet<String>>,
    /// Objects the order created that no part was linked to yet.
    leaves: BTreeSet<Uuid>,
    /// Changes of seating not yet handed to the `seat` hooks (see [`Session::take_seat_changes`]).
    seat_changes: Vec<crate::order::SeatChange>,
    /// Rooms whose protection the order lifted, for the objects rules passed over there.
    released: Vec<Uuid>,
    /// Rooms the order protected (see [`crate::order::Exec::protected_new`]).
    protected_new: Vec<Uuid>,
    /// Assignments a carrier created as moves, paired at the end of the order.
    pending_moves: Vec<crate::order::PendingMove>,
}

/// Work on the order's state outside a single operation.
enum ExecTask<'a> {
    /// The placement rules and assurances for what the order wrote (lifecycle order or not).
    Settle(bool),
    /// A rules run over objects for a module's rules.
    Batch(&'a str, &'a [Uuid], crate::order::RulesMode),
    /// The assurances of a module for objects.
    Assure(&'a str, &'a [Uuid]),
    /// Freeze what the order marked (before its transaction hooks).
    Freeze,
    /// Lay out a clone (`Op::Clone`) into the steps given.
    ClonePlan(&'a Op, &'a mut Vec<crate::order::CloneStep>),
    /// Lay out the links of a `create` with `sameWholeAs`.
    PlanSameWhole(&'a Op, &'a mut Option<crate::order::Reserved>),
    /// The parts a `delete` takes along, with their types.
    CascadeParts(&'a Op, &'a BTreeSet<String>, &'a mut (BTreeSet<Uuid>, Vec<crate::order::CascadePart>)),
    /// The links a `link` with `replace` ends.
    ReplacePlan(&'a Op, &'a mut Vec<(String, Uuid, Uuid, Uuid)>),
    /// One page of the references in the way of what the order deleted (anchor, size, only
    /// those pointing at these targets, answer).
    Blockers(Option<&'a str>, usize, Option<&'a BTreeSet<Uuid>>, &'a mut Option<serde_json::Value>),
    /// What the order deleted so far.
    Deleted(&'a mut Vec<Uuid>),
    /// Whether the caller may read each object (as before its delete, if deleted).
    Readable(&'a [Uuid], &'a mut Vec<bool>),
    /// The rules again for an object they passed over at a room whose protection the order
    /// lifted (room, object).
    Released(Uuid, Uuid),
}

/// What a trial in the order changes of a [`Session`], to undo it.
struct Saved {
    state: State,
    txn: i64,
    checked: Option<usize>,
    run_of: Option<Uuid>,
    kernel_off: std::collections::BTreeSet<Uuid>,
    frozen_skipped: BTreeMap<String, u64>,
    guards: u32,
    tx_changes: Option<serde_json::Value>,
}

/// The ids in an error's parameters (strings that are UUIDs, at any depth).
fn ids_in(v: &serde_json::Value, out: &mut BTreeSet<Uuid>) {
    match v {
        serde_json::Value::String(s) => {
            if let Ok(u) = Uuid::parse_str(s) {
                out.insert(u);
            }
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| ids_in(x, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| ids_in(x, out)),
        _ => {}
    }
}

/// `blockers.unavailable`: a trial delete was refused for a reason that concerns objects the
/// caller cannot read; nothing about them is named.
fn blockers_unavailable() -> i3cm_core::BaseError {
    i3cm_core::BaseError::conflict(
        "blockers.unavailable",
        "deleting these objects now would be refused for a reason that concerns objects you cannot read",
    )
}

/// A filter event recorded while an order runs (written in `before_commit`).
#[derive(Debug, Clone)]
pub struct PendingEvent {
    pub filter: String,
    pub object: Uuid,
    pub kind: String,
    pub type_name: String,
}

/// The object an operation writes (its id or local name), for counting a skipped one.
fn op_object(op: &Op) -> Option<String> {
    match op {
        Op::Update { id, .. }
        | Op::Attach { id, .. }
        | Op::Detach { id, .. }
        | Op::Delete { id }
        | Op::Freeze { id }
        | Op::Content { id, .. }
        | Op::SetContent { id, .. }
        | Op::Text { id, .. }
        | Op::SetText { id, .. } => Some(id.clone()),
        Op::Link { from, .. } => Some(from.clone()),
        Op::Unlink { id, .. } => Some(id.clone()),
        _ => None,
    }
}

/// Room for the events of one order within a tenant's commit number.
pub const EVENTS_PER_ORDER: i64 = 1_000_000;

pub struct Session {
    client: Option<deadpool_postgres::Object>,
    pub txn: i64,
    state: State,
    /// The generator whose run this order is (its claim wrote the run's version): what the run
    /// created goes into that version's `lastRun` before the commit.
    pub(crate) run_of: Option<Uuid>,
    /// Largest base64 content in this order (orders of clients; `None` for module code).
    inline_limit: Option<usize>,
    /// The order runs lifecycle hooks (activation, module sync): it may record module versions
    /// itself, so what it sees of them is not yet committed.
    lifecycle: bool,
    /// Agent accounts of modules the kernel itself deactivated in this order (module code through
    /// `deactivate-account`, or with their sponsor): any other deactivation of one is recorded as
    /// made outside the module (see [`crate::module_agents`]).
    pub(crate) kernel_off: std::collections::BTreeSet<Uuid>,
    /// The order runs `activate` or `upgrade` hooks: an operation that would fail because an
    /// object is frozen is left out and counted (per type) instead of refused.
    skip_frozen: bool,
    /// Operations left out for frozen objects, per type of the object.
    frozen_skipped: BTreeMap<String, u64>,
    /// Open guards (see [`Session::frozen_guard`]); `apply` takes no guard of its own inside one.
    guards: u32,
    /// The operation (its address) whose read check [`Session::check_before_hooks`] made: its
    /// `apply` does not ask again.
    checked: Option<usize>,
    /// The operations `create` with `sameWholeAs` (their addresses) that
    /// [`Session::reserve_create`] laid out and that did not run yet (hooks of module code
    /// between nest), with the id and links reserved for each: its `apply` makes exactly these.
    reserved: Vec<(usize, crate::order::Prepared)>,
    /// The explicit transaction this request belongs to, see [`crate::transactions`].
    tx: Option<crate::transactions::TxCall>,
    /// What a request of an explicit transaction changed, as the transaction hooks of its end
    /// need it (kept in `tx_call.changes`).
    tx_changes: Option<serde_json::Value>,
    /// The protected rooms as this order's `protect` and `unprotect` left them (`None`: it
    /// changed none): the end of the order checks against them, not against the state its caller
    /// began with (module code runs on copies of the caller's context).
    protected: Option<Vec<Uuid>>,
}

/// What an operation that may be left out at a frozen object needs to be undone: the state of
/// the order before it (none when the operation cannot fail at a frozen object).
pub struct FrozenGuard {
    saved: Option<(Box<State>, i64, Option<Vec<Uuid>>)>,
}

impl FrozenGuard {
    /// Whether the operation may still be left out (a savepoint was taken).
    pub fn active(&self) -> bool {
        self.saved.is_some()
    }
}

/// One line of the audit trail of order `txn`, numbered after the lines it has (operations of
/// the order write lines too, such as `hide`, beside those of module code).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn audit_line<C: tokio_postgres::GenericClient>(
    c: &C,
    tenant: Uuid,
    txn: i64,
    depth: i32,
    module: Option<&str>,
    function: Option<&str>,
    identity: Uuid,
    action: &str,
    target: Option<&str>,
) -> Result<()> {
    c.execute(
        "INSERT INTO txn_audit (tenant_id, txn, seq, depth, module, function, identity, action, target, on_behalf_of) \
         SELECT $1, $2, coalesce(max(seq), 0) + 1, $3, $4, $5, $6, $7, $8, (SELECT t.on_behalf_of FROM txn t WHERE t.tenant_id=$1 AND t.id=$2) FROM txn_audit WHERE tenant_id=$1 AND txn=$2",
        &[&tenant, &txn, &depth, &module, &function, &identity, &action, &target],
    )
    .await
    .map_err(db)?;
    Ok(())
}

/// The SQL that sets the transaction-local settings naming the token `$1` (a uuid): its id and its
/// label, cut to [`crate::tenant::MAX_LABEL_CHARS`] characters; a personal tool's token is named
/// `personal tool`, with its own label after a colon. The one place that knows where a token's
/// label is kept.
fn token_settings_sql() -> String {
    let tool = crate::credentials::PURPOSE_PERSONAL_TOOL;
    let shown = crate::credentials::purpose_shown(tool);
    format!(
        "set_config('i3cm.token', $1::uuid::text, true), set_config('i3cm.token_label', coalesce((SELECT left(CASE \
         WHEN x.\"purpose\" IS DISTINCT FROM '{tool}' THEN x.\"label\" \
         WHEN coalesce(x.\"label\", '') IN ('', '{shown}') THEN '{shown}' \
         ELSE '{shown}: ' || x.\"label\" END, {}) FROM t_base_token x WHERE x.object_id=$1::uuid AND x.valid_to IS NULL LIMIT 1), ''), true)",
        crate::tenant::MAX_LABEL_CHARS
    )
}

/// Name `token` (its id and label) in every row of `txn` the open transaction writes from now on
/// (the column defaults read these transaction-local settings).
pub(crate) async fn set_token<C: tokio_postgres::GenericClient>(c: &C, token: Option<Uuid>) -> Result<()> {
    if let Some(t) = token {
        c.execute(format!("SELECT {}", token_settings_sql()).as_str(), &[&t]).await.map_err(db)?;
    }
    Ok(())
}

/// Seconds an order waits for an object (or the tenant row) another order holds before it gives up
/// with `order.retry`.
pub const LOCK_WAIT_SECS: u64 = 5;

/// Number the committed writing transaction in its tenant: the last statement before COMMIT. The
/// tenant row stays locked only until the commit that follows at once, so `seq` follows commit
/// order without gaps (a failed commit undoes the step).
pub(crate) async fn commit_seq<C: tokio_postgres::GenericClient>(c: &C, tenant: Uuid, txn: i64) -> Result<i64> {
    let seq: i64 = c
        .query_one(
            "INSERT INTO tenant_clock (tenant_id, seq) VALUES ($1, 1) ON CONFLICT (tenant_id) DO UPDATE SET seq = tenant_clock.seq + 1 RETURNING seq",
            &[&tenant],
        )
        .await
        .map_err(db)?
        .get(0);
    c.execute("UPDATE txn SET seq=$3 WHERE tenant_id=$1 AND id=$2", &[&tenant, &txn, &seq]).await.map_err(db)?;
    Ok(seq)
}

/// Start the writing part of a transaction in a tenant: wait until no other writing transaction of
/// the tenant is open, then allocate the transaction number and the tenant's commit sequence.
///
/// Writes of one tenant are serialised by the row lock on `tenant_clock`, held until commit or
/// rollback, so `seq` counts the committed writing transactions of the tenant without gaps (a
/// rollback undoes the step). A writer that takes its number here gets it in commit order. An
/// order takes its number when it begins and its `seq` when it commits (`commit_seq`): across
/// different objects its number may be older than that of a write committed before it. Versions
/// of one object never go back: a write that finds the object changed under a later number takes
/// a newer one while it has written nothing, else answers `order.retry`.
/// Lock order of a transaction: objects (by id), then admins, then leases, then the tenant clock.
/// Seconds a writing transaction waits for the write turn of its tenant held in another container.
pub const WRITE_WAIT_SECS: u64 = 20;

pub(crate) async fn clock<C: tokio_postgres::GenericClient>(c: &C, tenant: Uuid) -> Result<(i64, i64)> {
    // writers of other containers queue here; give up instead of waiting forever
    c.batch_execute(&format!("SET LOCAL lock_timeout = '{}s'", WRITE_WAIT_SECS)).await.map_err(db)?;
    let seq: i64 = c
        .query_one(
            "INSERT INTO tenant_clock (tenant_id, seq) VALUES ($1, 1) ON CONFLICT (tenant_id) DO UPDATE SET seq = tenant_clock.seq + 1 RETURNING seq",
            &[&tenant],
        )
        .await
        .map_err(|e| {
            if e.as_db_error().map(|d| d.code().code() == "55P03").unwrap_or(false) {
                i3cm_core::BaseError::conflict("tenant.busy", "another writing order of this tenant is still running")
                    .with("waitedSeconds", WRITE_WAIT_SECS.to_string())
                    .hint("retry the request (with the same Idempotency-Key)")
            } else {
                db(e)
            }
        })?
        .get(0);
    c.batch_execute(crate::context::lock_timeout_sql()).await.map_err(db)?;
    let txn: i64 = c.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0);
    Ok((txn, seq))
}

impl Store {
    /// Open an order: BEGIN, allocate the transaction number, record who acts. Nothing is locked
    /// yet: each operation locks the existing objects it changes (in id order, before its checks),
    /// and the tenant's commit number is taken right before COMMIT.
    pub async fn begin(&self, ctx: &Ctx, audit: &Audit) -> Result<Session> {
        let client = self.client().await?;
        client.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
        client.batch_execute(&format!("SET LOCAL lock_timeout = '{LOCK_WAIT_SECS}s'")).await.map_err(db)?;
        let inline_limit = if audit.module.is_none() { Some(crate::files::MAX_INLINE_CONTENT) } else { None };
        let mut s = Session {
            client: Some(client),
            txn: 0,
            state: State::default(),
            run_of: None,
            inline_limit,
            lifecycle: false,
            kernel_off: Default::default(),
            skip_frozen: false,
            frozen_skipped: BTreeMap::new(),
            guards: 0,
            checked: None,
            reserved: vec![],
            tx: None,
            tx_changes: None,
            protected: None,
        };
        let c = s.client();
        // the token of the request: every row of `txn` this transaction writes names it and its
        // label (the column defaults read these settings; they end with the transaction)
        let txn: i64 = match ctx.token {
            Some(t) => {
                c.query_one(format!("SELECT nextval('txn_seq'), {}", token_settings_sql()).as_str(), &[&t]).await.map_err(db)?.get(0)
            }
            None => c.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0),
        };
        c.execute(
            "INSERT INTO txn (tenant_id, id, account, module, function, tool, on_behalf_of) VALUES ($1, $2, $3, $4, $5, $6, $7)",
            &[&ctx.tenant, &txn, &ctx.me(), &audit.module, &audit.function, &audit.tool, &ctx.delegated.as_ref().map(|d| d.person)],
        )
        .await
        .map_err(db)?;
        s.txn = txn;
        // the lock of a transaction is only usable through the transaction
        if let Some(l) = ctx.order.locks.iter().find(|l| crate::transactions::of_lease(l).is_some() && **l != ctx.order.tx_lease()) {
            return Err(i3cm_core::BaseError::invalid(
                "tx.lock_needs_transaction",
                "the lock of a transaction is used by joining the transaction",
            )
            .with("lock", l.clone())
            .hint("send the order with \"transaction\": \"<id>\" instead of presenting its lock"));
        }
        // a request of an explicit transaction: its pending work becomes visible to it (the end
        // applies it later, after it has read the state before the transaction)
        if let Some(t) = ctx.order.transaction {
            s.tx = Some(crate::transactions::enter(self, s.client(), ctx, t).await?);
            if !ctx.order.tx_end {
                s.tx_apply(self).await?;
            }
        }
        Ok(s)
    }
}

impl Session {
    pub fn client(&self) -> &tokio_postgres::Client {
        self.client.as_ref().expect("session is open")
    }

    /// Bound every further statement of the order's transaction to `ms` milliseconds (module
    /// code: the time left until its deadline; a statement past it ends with `module.timeout`),
    /// or lift the bound again (`None`: the database's own setting). In a side request the
    /// deadline of the module code that started it bounds both (see
    /// [`crate::context::side_request`]).
    pub async fn limit_statements(&self, ms: Option<u64>) -> Result<()> {
        let ms = match (ms, crate::context::side_statement_ms()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match ms {
            Some(ms) => self.client().batch_execute(&crate::context::statement_bound_sql(ms)).await.map_err(db)?,
            None => self.client().batch_execute("SET LOCAL statement_timeout TO DEFAULT").await.map_err(db)?,
        }
        Ok(())
    }

    /// The explicit transaction of this request and whether the request is its end.
    pub fn tx_call(&self) -> Option<(Uuid, bool)> {
        self.tx.as_ref().map(|t| (t.id, t.end))
    }

    /// Make the pending work of the transaction current inside this request; at its end also
    /// take over what the earlier requests left for the end (see [`crate::transactions`]).
    pub async fn tx_apply(&mut self, store: &Store) -> Result<()> {
        let Some(t) = self.tx.clone() else { return Ok(()) };
        crate::transactions::apply(store, self.client(), &t, self.txn).await?;
        if t.end {
            let sets = crate::transactions::sets_of(self.client(), &t).await?;
            let st = &mut self.state;
            st.new_objects.extend(sets.created);
            st.touched.extend(sets.touched);
            st.ends.extend(sets.ends);
            st.attached.extend(sets.attached);
            st.detached.extend(sets.detached);
            st.searched.extend(sets.searched);
            st.to_freeze.marked.extend(sets.freeze);
            st.to_freeze.explicit.extend(sets.freeze_explicit);
            st.unnamed.extend(sets.unnamed);
            st.cloned.extend(sets.cloned);
            st.marked = true;
            st.rules_dirty = true;
        }
        Ok(())
    }

    /// Keep what this request changed for the transaction hooks at the end of its transaction.
    pub fn set_tx_changes(&mut self, v: serde_json::Value) {
        self.tx_changes = Some(v);
    }

    /// What the earlier requests of the transaction kept for its transaction hooks, in order.
    pub async fn tx_kept_changes(&self) -> Result<Vec<serde_json::Value>> {
        let Some(t) = &self.tx else { return Ok(vec![]) };
        Ok(self
            .client()
            .query("SELECT changes FROM tx_call WHERE tenant_id=$1 AND tx=$2 AND changes IS NOT NULL ORDER BY txn", &[&t.tenant, &t.id])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect())
    }

    /// What this request wrote, as the end of its transaction needs it.
    fn tx_sets(&self) -> crate::transactions::TxSets {
        let st = &self.state;
        crate::transactions::TxSets {
            created: st.new_objects.clone(),
            touched: st.touched.clone(),
            ends: st.ends.clone(),
            attached: st.attached.clone(),
            detached: st.detached.clone(),
            searched: st.searched.clone(),
            freeze: st.to_freeze.marked.clone(),
            freeze_explicit: st.to_freeze.explicit.clone(),
            unnamed: st.unnamed.clone(),
            cloned: st.cloned.clone(),
        }
    }

    /// Objects created or changed so far in this session.
    pub fn written(&self) -> BTreeSet<Uuid> {
        self.state.touched.iter().chain(self.state.new_objects.iter()).copied().collect()
    }

    /// Hold the tenant's row for the rest of the transaction (module sync, tenant setup: writers of
    /// tenant-wide state that is not versioned per object).
    /// The order runs lifecycle hooks (see the field).
    pub fn mark_lifecycle(&mut self) {
        self.lifecycle = true;
    }

    /// Whether the order runs lifecycle hooks.
    pub fn is_lifecycle(&self) -> bool {
        self.lifecycle
    }

    /// Whether the order created object `id`.
    pub fn is_new(&self, id: Uuid) -> bool {
        self.state.new_objects.contains(&id)
    }

    /// The changes of seating the operations so far made (directly with `seat`/`unseat`, or when
    /// a holder was deleted), each handed out once: the `seat` hooks run on them.
    pub fn take_seat_changes(&mut self) -> Vec<crate::order::SeatChange> {
        std::mem::take(&mut self.state.seat_changes)
    }

    /// The order runs `activate` or `upgrade` hooks: operations on frozen objects are left out
    /// and counted instead of refused (see [`Session::frozen_skipped`]).
    pub fn skip_frozen(&mut self) {
        self.skip_frozen = true;
    }

    /// Operations left out so far for frozen objects, per type of the object.
    pub fn frozen_skipped(&self) -> &BTreeMap<String, u64> {
        &self.frozen_skipped
    }

    /// Take the counts over from an earlier order of the same hook (a hook in sections).
    pub fn add_frozen_skipped(&mut self, counts: BTreeMap<String, u64>) {
        for (t, n) in counts {
            *self.frozen_skipped.entry(t).or_default() += n;
        }
    }

    /// The order wrote rows outside its operations: it gets a sequence number at commit.
    pub fn mark_wrote(&mut self) {
        self.state.marked = true;
    }

    pub async fn serialize_tenant(&self, tenant: Uuid) -> Result<()> {
        self.client()
            .execute(
                "INSERT INTO tenant_clock (tenant_id, seq) VALUES ($1, 0) ON CONFLICT (tenant_id) DO UPDATE SET seq = tenant_clock.seq",
                &[&tenant],
            )
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Expected versions an order brings inside the explicit transaction of this request (see
    /// [`crate::transactions::record_expected`]); outside one nothing.
    pub async fn tx_expect(&self, store: &Store, ctx: &Ctx, expect: &BTreeMap<Uuid, i64>) -> Result<()> {
        let Some(t) = &self.tx else { return Ok(()) };
        crate::transactions::record_expected(store, self.client(), ctx, t, expect).await
    }

    /// The object an id of an operation names: a UUID or the local name of an object created
    /// earlier in this order.
    /// Expected versions of objects this order has already locked (they are not checked again
    /// when a later operation locks them): any difference refuses with `version.changed`.
    pub async fn check_expected_locked(&self, store: &Store, ctx: &Ctx, expect: &std::collections::BTreeMap<Uuid, i64>) -> Result<()> {
        let mut changed = vec![];
        for (id, expected) in expect {
            if !self.state.locked.contains(id) {
                continue;
            }
            let row = self
                .client()
                .query_opt("SELECT coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, id])
                .await
                .map_err(db)?;
            let current: i64 = row.map(|r| r.get(0)).unwrap_or(-1);
            if current != *expected {
                changed.push((*id, *expected, current));
            }
        }
        let Some(&(id, expected, current)) = changed.first() else { return Ok(()) };
        // as for every order: only a caller who may read the objects learns their versions
        let mut objects = vec![];
        for (oid, exp, cur) in &changed {
            if !store.readable_on(self.client(), ctx, *oid).await? {
                return Err(i3cm_core::BaseError::not_found("rights.denied", "not allowed or not found"));
            }
            let view = store.view(self.client(), ctx, *oid, None, "en").await?;
            objects.push(serde_json::json!({"id": oid, "expected": exp, "current": cur, "object": view}));
        }
        Err(i3cm_core::BaseError::conflict("version.changed", "the object was changed since it was read")
            .with("id", id.to_string())
            .with("expected", expected.to_string())
            .with("current", current.to_string())
            .with("objects", serde_json::Value::Array(objects)))
    }

    /// Put `names` in place of the local names of the order and return the ones it held: each
    /// frame of module code (an operation, a call, a hook) starts with its own empty table, and
    /// the outer one is put back when the frame returns.
    pub fn swap_local(&mut self, names: HashMap<String, Uuid>) -> HashMap<String, Uuid> {
        std::mem::replace(&mut self.state.local, names)
    }

    pub fn resolve_id(&self, s: &str) -> Option<Uuid> {
        self.state.local.get(s).copied().or_else(|| Uuid::parse_str(s).ok())
    }

    /// Before the `before` hooks of module code see an operation: the guards for agents a person
    /// invited that need only the operation, then the read check of the existing objects it
    /// names (`object.not_found` otherwise), as the operation itself would answer; a hook that
    /// refuses tells nothing about an object the caller cannot see. Nothing is written; `apply`
    /// of the same operation does not check again.
    pub async fn check_before_hooks(&mut self, store: &Store, ctx: &Ctx, op: &Op) -> Result<()> {
        self.checked = None;
        crate::order::check_delegated_op(&store.model, ctx, op)?;
        let client = self.client.as_ref().expect("session is open");
        let st = &mut self.state;
        crate::order::check_visible(store, client, ctx, &st.local, &st.new_objects, &mut st.seen, op).await?;
        self.checked = Some(op as *const Op as usize);
        Ok(())
    }

    /// Apply one operation immediately inside the open transaction; returns the object created
    /// by a `create` (its local name or id).
    pub async fn apply(&mut self, store: &Store, ctx: &mut Ctx, op: &Op) -> Result<Option<Uuid>> {
        if !self.skip_frozen || self.guards > 0 {
            return self.apply_op(store, ctx, op).await;
        }
        let g = self.frozen_guard(ctx, op).await?;
        let r = self.apply_op(store, ctx, op).await;
        match self.frozen_guard_end(g, ctx, op, r.as_ref().err()).await? {
            true => Ok(None),
            false => r,
        }
    }

    /// In an order of an `activate` or `upgrade` hook: start what may be left out at a frozen
    /// object (the operation with its hooks), up to [`Session::frozen_guard_end`]. Takes a
    /// savepoint and a copy of the order's state only when the operation can fail at a frozen
    /// object: one that writes only the object it names, and that object is not frozen, cannot.
    pub async fn frozen_guard(&mut self, ctx: &Ctx, op: &Op) -> Result<FrozenGuard> {
        self.guards += 1;
        if !self.skip_frozen {
            return Ok(FrozenGuard { saved: None });
        }
        let single = match op {
            Op::Update { id, .. }
            | Op::Attach { id, .. }
            | Op::Detach { id, .. }
            | Op::Content { id, .. }
            | Op::SetContent { id, .. }
            | Op::Text { id, .. }
            | Op::SetText { id, .. } => Some(id.as_str()),
            Op::Create { same_whole_as: None, .. }
            | Op::Place { .. }
            | Op::Remove { .. }
            | Op::Hide { .. }
            | Op::Unhide { .. }
            | Op::Protect { .. }
            | Op::Unprotect { .. }
            | Op::Hold { .. } => {
                return Ok(FrozenGuard { saved: None });
            }
            _ => None,
        };
        if let Some(id) = single {
            let frozen = match self.resolve_id(id) {
                Some(u) if !self.state.new_objects.contains(&u) => self
                    .client()
                    .query_opt(
                        "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND frozen",
                        &[&ctx.tenant, &u],
                    )
                    .await
                    .map_err(db)?
                    .is_some(),
                // created in this order (frozen only at its end) or unknown (the operation fails anyway)
                _ => false,
            };
            if !frozen {
                return Ok(FrozenGuard { saved: None });
            }
        }
        self.client().batch_execute("SAVEPOINT frozen_skip").await.map_err(db)?;
        Ok(FrozenGuard { saved: Some((Box::new(self.state.clone()), self.txn, self.protected.clone())) })
    }

    /// End a [`Session::frozen_guard`] with the error the operation ended in, if any. Answers
    /// whether it was left out: at `object.frozen` everything since the guard is undone and
    /// counted per type of the object; otherwise the savepoint is released.
    pub async fn frozen_guard_end(&mut self, g: FrozenGuard, ctx: &Ctx, op: &Op, err: Option<&i3cm_core::BaseError>) -> Result<bool> {
        self.guards = self.guards.saturating_sub(1);
        let Some((state, txn, protected)) = g.saved else { return Ok(false) };
        match err {
            Some(e) if e.error_id == "object.frozen" => {
                self.client().batch_execute("ROLLBACK TO SAVEPOINT frozen_skip; RELEASE SAVEPOINT frozen_skip").await.map_err(db)?;
                self.state = *state;
                self.txn = txn;
                self.protected = protected;
                let id = e
                    .params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .and_then(|v| Uuid::parse_str(v).ok())
                    .or_else(|| op_object(op).and_then(|x| self.resolve_id(&x)));
                let key = match id {
                    Some(id) => crate::read::types_of(self.client(), ctx.tenant, id, None)
                        .await?
                        .into_iter()
                        .find(|(_, implied)| !implied)
                        .map(|(t, _)| t),
                    None => None,
                };
                *self.frozen_skipped.entry(key.unwrap_or_else(|| "*".into())).or_default() += 1;
                Ok(true)
            }
            // another error aborts the order; in a failed transaction the release fails as well
            Some(_) => {
                let _ = self.client().batch_execute("RELEASE SAVEPOINT frozen_skip").await;
                Ok(false)
            }
            None => {
                self.client().batch_execute("RELEASE SAVEPOINT frozen_skip").await.map_err(db)?;
                Ok(false)
            }
        }
    }

    async fn apply_op(&mut self, store: &Store, ctx: &mut Ctx, op: &Op) -> Result<Option<Uuid>> {
        if self.state.admin_before.is_none() && self.may_remove_admin(store, ctx, op).await? {
            // read without the administrators' lock: `finish` takes it after all object locks
            // (lock order: objects, administrators, leases, clock) and checks again
            let had = store.has_admin(self.client(), ctx.tenant).await?;
            self.state.admin_before = Some(had);
        }
        let pre_checked = self.checked.take() == Some(op as *const Op as usize);
        let at = op as *const Op as usize;
        let reserved = self.reserved.iter().position(|(a, _)| *a == at).map(|i| self.reserved.remove(i).1);
        let before: BTreeSet<Uuid> = self.state.new_objects.clone();
        let st = std::mem::take(&mut self.state);
        let client = self.client.as_ref().expect("session is open");
        let admin_before = st.admin_before;
        let (marked, staged, freed_before, events, answer) = (st.marked, st.staged, st.freed, st.events, st.answer);
        let movements = st.movements;
        let mut ex = Exec {
            store,
            tx: client,
            m: &store.model,
            ctx,
            txn: self.txn,
            local: st.local,
            new_objects: st.new_objects,
            touched: st.touched,
            limits_checked: st.limits_checked,
            ends: st.ends,
            detached: st.detached,
            attached: st.attached,
            links: st.links,
            unlinked: st.unlinked,
            inline_limit: self.inline_limit,
            warnings: st.warnings,
            promote: st.promote,
            locked: st.locked,
            bumped: st.bumped,
            to_freeze: st.to_freeze,
            searched: st.searched,
            moved: std::sync::atomic::AtomicU64::new(0),
            unnamed: st.unnamed,
            seen: st.seen,
            kernel_ends: false,
            kernel_folders: false,
            lifecycle: self.lifecycle,
            seat_holders: BTreeMap::new(),
            pre_checked,
            cloned: st.cloned,
            clones: st.clones,
            weak: st.weak,
            originals: std::sync::Mutex::new(st.originals),
            leaves: st.leaves,
            seat_changes: st.seat_changes,
            reserved,
            released: st.released,
            protected_new: st.protected_new,
            pending_moves: st.pending_moves,
        };
        // boxed: the operation's future is large, and module code runs on a stack of its own
        let mut res = Box::pin(ex.apply(op)).await;
        // rights an assignment gives or ends act at once within the order (module code that runs
        // later in it, a carrier set up by an activation)
        let assigning = match op {
            Op::Link { reference, .. } => reference == crate::order::ASSIGNMENT_HOLDER,
            Op::Delete { .. } | Op::Unlink { .. } | Op::Seat { .. } | Op::Unseat { .. } | Op::Adopt { .. } => true,
            _ => false,
        };
        if res.is_ok() && assigning {
            res = ex.settle_room_grant().await;
        }
        // the order may have taken a newer number before its first write
        self.txn = ex.txn;
        // a clone creates its parts as well: it answers the clone
        let created = match op {
            Op::Clone { local, .. } => ex.local.get(local).copied(),
            _ => ex.new_objects.difference(&before).next().copied(),
        };
        let movements = movements + ex.moved.load(std::sync::atomic::Ordering::Relaxed);
        self.state = State {
            marked,
            staged,
            freed: freed_before,
            events,
            answer,
            local: ex.local,
            new_objects: ex.new_objects,
            touched: ex.touched,
            ends: ex.ends,
            detached: ex.detached,
            attached: ex.attached,
            links: ex.links,
            unlinked: ex.unlinked,
            admin_before,
            warnings: ex.warnings,
            promote: ex.promote,
            locked: ex.locked,
            bumped: ex.bumped,
            to_freeze: ex.to_freeze,
            searched: ex.searched,
            limits_checked: ex.limits_checked,
            unnamed: ex.unnamed,
            seen: ex.seen,
            rules_dirty: true,
            movements,
            cloned: ex.cloned,
            clones: ex.clones,
            weak: ex.weak,
            originals: ex.originals.into_inner().unwrap_or_else(|e| e.into_inner()),
            leaves: ex.leaves,
            seat_changes: ex.seat_changes,
            released: ex.released,
            protected_new: ex.protected_new,
            pending_moves: ex.pending_moves,
        };
        res?;
        // hiding and showing again write no version, but they change what callers may read: the
        // order gets a commit number like any write (caches keyed on it start afresh); so do
        // protecting a room and lifting its protection, which change what callers may write
        if matches!(op, Op::Hide { .. } | Op::Unhide { .. } | Op::Protect { .. } | Op::Unprotect { .. }) {
            self.state.marked = true;
        }
        if matches!(op, Op::Protect { .. } | Op::Unprotect { .. }) {
            self.protected = Some(ctx.subject.protected.clone());
        }
        // a deactivated or deleted account frees its locks at once (a stopped drone holds none)
        let freed = match op {
            Op::Update { id, types } if types.values().any(|m| m.get("deactivated") == Some(&serde_json::Value::Bool(true))) => {
                Uuid::parse_str(id).ok()
            }
            Op::Delete { id } => Uuid::parse_str(id).ok(),
            _ => None,
        };
        // released in `before_commit`, after all object locks of the order
        if let Some(a) = freed {
            self.state.freed.insert(a);
        }
        Ok(created)
    }

    /// One line of the audit trail of this order (module code: who did what at which depth).
    pub async fn audit(
        &mut self,
        ctx: &Ctx,
        depth: i32,
        module: Option<&str>,
        function: Option<&str>,
        action: &str,
        target: Option<&str>,
    ) -> Result<()> {
        audit_line(self.client(), ctx.tenant, self.txn, depth, module, function, ctx.me(), action, target).await
    }

    /// Whether `op` could take the administrator right away from the tenant's last admin: deleting
    /// an existing object (parts go with their whole), changing an existing account, group or
    /// group membership (update, attach, detach), and linking or unlinking a membership (a group
    /// can carry `-` or `block` rights).
    async fn may_remove_admin(&self, store: &Store, ctx: &Ctx, op: &Op) -> Result<bool> {
        let id = match op {
            Op::Link { reference, .. } => return Ok(reference.starts_with("base:GroupMembership.")),
            // by end, the reference is found from the object: a membership is possible
            Op::Unlink { reference, end, .. } => {
                return Ok(end.is_some() || reference.as_deref().is_some_and(|r| r.starts_with("base:GroupMembership.")));
            }
            Op::Delete { id } => return Ok(Uuid::parse_str(id).is_ok()),
            // an assignment of a profile with a block can take the right to grant away
            Op::Create { types, .. } => return Ok(types.contains_key(crate::order::ASSIGNMENT)),
            Op::Update { id, .. } | Op::Attach { id, .. } | Op::Detach { id, .. } => id,
            _ => return Ok(false),
        };
        // objects created in this order (local names) held no rights before it
        let Ok(id) = Uuid::parse_str(id) else { return Ok(false) };
        let set = crate::read::types_of(self.client(), ctx.tenant, id, None).await?;
        Ok(store.model.set_is_a(set.keys(), "base:Carrier") || store.model.set_is_a(set.keys(), crate::order::GROUP_MEMBERSHIP))
    }

    /// Evaluate the placement rules for what the order wrote since they last ran, then check the
    /// assurances (after the operations and their hooks, before commit hooks and the end-state
    /// checks). Writers of a module whose rules wait for their run are turned away
    /// (`module.upgrade_pending`), except in orders of lifecycle hooks and rules runs.
    pub async fn settle_rules(&mut self, store: &Store, ctx: &mut Ctx) -> Result<()> {
        if !self.state.rules_dirty {
            return Ok(());
        }
        let lifecycle = self.lifecycle;
        self.run_exec(store, ctx, ExecTask::Settle(lifecycle)).await?;
        self.settle_released(store, ctx).await?;
        self.state.rules_dirty = false;
        Ok(())
    }

    /// The objects placement rules passed over at rooms whose protection this order lifted (and
    /// that are not protected again): the rules look at each again, in a savepoint of its own. A
    /// rule or assurance that fails there undoes only that object (its note stays for the next
    /// time the rules look at it, it is logged); lifting the protection succeeds anyway. Errors
    /// a repeat of the order may not meet again (serialization, deadlock, lost connection) end
    /// the order as anywhere.
    async fn settle_released(&mut self, store: &Store, ctx: &mut Ctx) -> Result<()> {
        let rooms = std::mem::take(&mut self.state.released);
        if rooms.is_empty() {
            return Ok(());
        }
        let notes: Vec<(Uuid, Uuid)> = self
            .client()
            .query(
                "SELECT d.room_id, d.object_id FROM rules_deferred d WHERE d.tenant_id=$1 AND d.room_id = ANY($2) \
                 AND NOT EXISTS (SELECT 1 FROM room_protect p WHERE p.tenant_id=d.tenant_id AND p.room_id=d.room_id) \
                 ORDER BY d.room_id, d.object_id",
                &[&ctx.tenant, &rooms],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        for (room, id) in notes {
            self.client().batch_execute("SAVEPOINT rules_released").await.map_err(db)?;
            let (saved, txn) = (self.state.clone(), self.txn);
            match self.run_exec(store, ctx, ExecTask::Released(room, id)).await {
                Ok(()) => self.client().batch_execute("RELEASE SAVEPOINT rules_released").await.map_err(db)?,
                Err(e) if crate::transactions::retryable(&e) => return Err(e),
                Err(e) => {
                    self.client()
                        .batch_execute("ROLLBACK TO SAVEPOINT rules_released; RELEASE SAVEPOINT rules_released")
                        .await
                        .map_err(db)?;
                    self.state = saved;
                    self.txn = txn;
                    let rule = e.params.get("rule").and_then(serde_json::Value::as_str).unwrap_or("");
                    tracing::warn!(room = %room, object = %id, rule = %rule, error = %e.error_id, "the placement rules failed again for an object passed over at a room whose protection was lifted; the object stays as it was");
                }
            }
        }
        Ok(())
    }

    /// A rules run over `ids` for the rules of `module`, with the module's carrier as `ctx`.
    pub(crate) async fn rules_batch(
        &mut self,
        store: &Store,
        ctx: &mut Ctx,
        module: &str,
        ids: &[Uuid],
        mode: crate::order::RulesMode,
    ) -> Result<()> {
        self.run_exec(store, ctx, ExecTask::Batch(module, ids, mode)).await?;
        self.state.rules_dirty = false;
        Ok(())
    }

    /// Check the assurances of `module` for the objects `ids` (a rules run).
    pub(crate) async fn assure_batch(&mut self, store: &Store, ctx: &mut Ctx, module: &str, ids: &[Uuid]) -> Result<()> {
        self.run_exec(store, ctx, ExecTask::Assure(module, ids)).await?;
        self.state.rules_dirty = false;
        Ok(())
    }

    /// Freeze what the order marked for freezing now, before its transaction hooks read the end
    /// state (the end-state check finds it frozen and does nothing more). Placement rules that
    /// were settled stay settled.
    pub async fn freeze_marked(&mut self, store: &Store, ctx: &mut Ctx) -> Result<()> {
        let dirty = self.state.rules_dirty;
        let res = self.run_exec(store, ctx, ExecTask::Freeze).await;
        self.state.rules_dirty = dirty;
        res
    }

    /// Lay out the clone of `op` (`Op::Clone`, after [`Session::check_before_hooks`]): one
    /// `Op::CloneOne` per object, parents first, each applied with its hooks. Nothing is written.
    pub async fn clone_plan(&mut self, store: &Store, ctx: &mut Ctx, op: &Op) -> Result<Vec<Op>> {
        let dirty = self.state.rules_dirty;
        let mut steps = vec![];
        let res = self.run_exec(store, ctx, ExecTask::ClonePlan(op, &mut steps)).await;
        self.state.rules_dirty = dirty;
        res?;
        Ok(steps.into_iter().map(|step| Op::CloneOne { step: Box::new(step) }).collect())
    }

    /// Before a `create` with `sameWholeAs` runs with its hooks (after
    /// [`Session::check_before_hooks`]): reserve the id of the new object and lay out its links to
    /// the model object's wholes, as `apply` of this very operation then makes them. Answers the
    /// id and the links (reference, whole) for the link hooks; `None` for any other operation, or
    /// when the links cannot be made (the operation refuses then, where it would have). Nothing
    /// is written.
    pub async fn reserve_create(&mut self, store: &Store, ctx: &mut Ctx, op: &Op) -> Result<Option<(Uuid, Vec<(String, Uuid)>)>> {
        self.drop_reserved(op);
        if !matches!(op, Op::Create { same_whole_as: Some(_), .. }) {
            return Ok(None);
        }
        let dirty = self.state.rules_dirty;
        let mut out = None;
        let res = self.run_exec(store, ctx, ExecTask::PlanSameWhole(op, &mut out)).await;
        self.state.rules_dirty = dirty;
        res?;
        let Some(r) = out else { return Ok(None) };
        let planned = r.1.as_ref().ok().map(|l| (r.0, l.clone()));
        self.reserved.push((op as *const Op as usize, crate::order::Prepared::SameWhole(r)));
        Ok(planned)
    }

    /// Before a `delete` runs with its hooks: the parts it takes along (not the object named)
    /// that run the delete hooks of modules of `watching` (see [`crate::order::cascade_fires`]),
    /// with their types. The delete then refuses (`delete.parts_changed`) a part that is not
    /// among those it takes now (linked meanwhile) or whose hooks would be others now. Nothing is
    /// written.
    pub async fn cascade_parts(
        &mut self,
        store: &Store,
        ctx: &mut Ctx,
        op: &Op,
        watching: &BTreeSet<String>,
    ) -> Result<Vec<crate::order::CascadePart>> {
        self.drop_reserved(op);
        if !matches!(op, Op::Delete { .. }) {
            return Ok(vec![]);
        }
        let dirty = self.state.rules_dirty;
        let mut out = Default::default();
        let res = self.run_exec(store, ctx, ExecTask::CascadeParts(op, watching, &mut out)).await;
        self.state.rules_dirty = dirty;
        res?;
        let (seen, parts) = out;
        let fired = crate::order::fired_types(&parts);
        self.reserved.push((op as *const Op as usize, crate::order::Prepared::DeleteParts { seen, watching: watching.clone(), fired }));
        Ok(parts)
    }

    /// Before a `link` with `replace` runs with its hooks: the links it ends (reference, link,
    /// holder, target), so their unlink hooks can run. The link then refuses if the links at
    /// its full ends are no longer these (`link.replace_changed`). Nothing is written.
    pub async fn reserve_replace(&mut self, store: &Store, ctx: &mut Ctx, op: &Op) -> Result<Vec<(String, Uuid, Uuid, Uuid)>> {
        self.drop_reserved(op);
        if !matches!(op, Op::Link { replace: true, .. }) {
            return Ok(vec![]);
        }
        let dirty = self.state.rules_dirty;
        let mut out = vec![];
        let res = self.run_exec(store, ctx, ExecTask::ReplacePlan(op, &mut out)).await;
        self.state.rules_dirty = dirty;
        res?;
        let ids: BTreeSet<Uuid> = out.iter().map(|(_, l, _, _)| *l).collect();
        self.reserved.push((op as *const Op as usize, crate::order::Prepared::Replace(ids)));
        Ok(out)
    }

    /// Forget what [`Session::reserve_create`] reserved for `op` once it ran or failed (its
    /// address may be another operation's later).
    pub fn drop_reserved(&mut self, op: &Op) {
        let at = op as *const Op as usize;
        self.reserved.retain(|(a, _)| *a != at);
    }

    /// What the clone with id `id` reports (`cloned` of the answer), once it is made.
    pub fn clone_report(&self, id: Uuid) -> Option<serde_json::Value> {
        self.state.clones.get(&id).cloned()
    }

    /// One page of the references in the way of what this session deleted so far (see
    /// [`Store::blockers`]).
    pub(crate) async fn blockers_page(
        &mut self,
        store: &Store,
        ctx: &mut Ctx,
        after: Option<&str>,
        limit: usize,
    ) -> Result<serde_json::Value> {
        let mut out = None;
        self.run_exec(store, ctx, ExecTask::Blockers(after, limit, None, &mut out)).await?;
        Ok(out.unwrap_or_default())
    }

    /// Module code asks before it deletes (`blockers`): the first page of the references that
    /// would stand in the way if `ids` were deleted now, in this order, as the caller may see
    /// them (`{blockers, total, more_hidden}`). The deletes are tried behind a savepoint, without
    /// hooks, and undone with the order's state; the order goes on as before, also when a delete
    /// is refused (its error is the answer). An id this order deleted already needs no read right
    /// (the order deleted it); any other id the caller cannot read is unknown
    /// (`object.not_found`). A refusal of the trial that names an object the caller cannot read
    /// answers `blockers.unavailable` instead; `room.not_empty` comes without its counts.
    pub async fn blockers_if_deleted(&mut self, store: &Store, ctx: &Ctx, ids: &[Uuid], limit: usize) -> Result<serde_json::Value> {
        let saved = self.save();
        let mut c = ctx.clone();
        let res = self.blockers_asked(store, &mut c, ids, limit).await;
        self.restore(saved);
        res
    }

    fn save(&self) -> Saved {
        Saved {
            state: self.state.clone(),
            txn: self.txn,
            checked: self.checked,
            run_of: self.run_of,
            kernel_off: self.kernel_off.clone(),
            frozen_skipped: self.frozen_skipped.clone(),
            guards: self.guards,
            tx_changes: self.tx_changes.clone(),
        }
    }

    fn restore(&mut self, s: Saved) {
        self.state = s.state;
        self.txn = s.txn;
        self.checked = s.checked;
        self.run_of = s.run_of;
        self.kernel_off = s.kernel_off;
        self.frozen_skipped = s.frozen_skipped;
        self.guards = s.guards;
        self.tx_changes = s.tx_changes;
    }

    /// Which of `ids` the caller may not read (as before its delete, if deleted).
    pub async fn unreadable(&mut self, store: &Store, ctx: &mut Ctx, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        let mut seen = vec![];
        self.run_exec(store, ctx, ExecTask::Readable(ids, &mut seen)).await?;
        Ok(ids.iter().zip(seen).filter(|(_, s)| !s).map(|(i, _)| *i).collect())
    }

    async fn blockers_asked(&mut self, store: &Store, ctx: &mut Ctx, ids: &[Uuid], limit: usize) -> Result<serde_json::Value> {
        let mut before = vec![];
        self.run_exec(store, ctx, ExecTask::Deleted(&mut before)).await?;
        let live: Vec<Uuid> = ids.iter().filter(|i| !before.contains(i)).copied().collect();
        if let Some(id) = self.unreadable(store, ctx, &live).await?.first() {
            return Err(i3cm_core::BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        let inner = self.save();
        self.client().batch_execute("SAVEPOINT i3cm_blockers").await.map_err(db)?;
        let res = self.blockers_trial(store, ctx, ids, limit).await;
        let undo = self.client().batch_execute("ROLLBACK TO SAVEPOINT i3cm_blockers; RELEASE SAVEPOINT i3cm_blockers").await.map_err(db);
        self.restore(inner);
        undo?;
        let mut e = match res {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        // a refusal of rights names no objects; any other one only objects the caller may read
        if e.error_id.starts_with("rights.") {
            return Err(e);
        }
        if e.error_id == "room.not_empty" {
            e.params.remove("objects");
            e.params.remove("rooms");
        }
        let mut named = BTreeSet::new();
        e.params.values().for_each(|v| ids_in(v, &mut named));
        let named: Vec<Uuid> = named.into_iter().filter(|x| !ids.contains(x)).collect();
        if named.is_empty() || self.unreadable(store, ctx, &named).await?.is_empty() {
            return Err(e);
        }
        Err(blockers_unavailable())
    }

    async fn blockers_trial(&mut self, store: &Store, ctx: &mut Ctx, ids: &[Uuid], limit: usize) -> Result<serde_json::Value> {
        let mut before = vec![];
        self.run_exec(store, ctx, ExecTask::Deleted(&mut before)).await?;
        // what is deleted already (earlier in the order or before it) is not deleted again: the
        // answer lists what still points at it. The rest is deleted on trial as the guardian
        // role: the answer is what stands in the way, the rights count when the real delete
        // comes (blockers are still named by the caller's read rights below)
        let mut trial = ctx.clone();
        trial.subject.guardian = true;
        let mut gone = BTreeSet::new();
        for id in ids {
            ctx.order.named_deletes.insert(*id);
            let deleted = self
                .client()
                .query_opt(
                    "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NOT NULL",
                    &[&ctx.tenant, id],
                )
                .await
                .map_err(db)?
                .is_some();
            if deleted {
                // with the parts this order deleted with it, as a live id would have them
                gone.insert(*id);
                gone.extend(self.parts_deleted_with(store, ctx.tenant, *id, &before).await?);
            } else {
                self.apply_op(store, &mut trial, &Op::Delete { id: id.to_string() }).await?;
            }
        }
        let mut after = vec![];
        self.run_exec(store, ctx, ExecTask::Deleted(&mut after)).await?;
        let mut only: BTreeSet<Uuid> = after.into_iter().filter(|x| !before.contains(x)).collect();
        only.extend(gone);
        let mut out = None;
        // no ids: what the order's own deletes so far leave in the way
        let only = (!ids.is_empty()).then_some(&only);
        self.run_exec(store, ctx, ExecTask::Blockers(None, limit, only, &mut out)).await?;
        let mut v = out.unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.remove("next");
        }
        Ok(v)
    }

    /// The parts (all levels) of the deleted whole `id` that this order deleted (`deleted`): the
    /// part links stay as they were when the whole goes, and those ended by this order count too.
    async fn parts_deleted_with(&self, store: &Store, tenant: Uuid, id: Uuid, deleted: &[Uuid]) -> Result<Vec<Uuid>> {
        let mut out: Vec<Uuid> = vec![];
        let mut todo = vec![id];
        while let Some(w) = todo.pop() {
            use crate::parts::{By, Other, Valid};
            let links =
                crate::parts::links(self.client(), &store.model, tenant, By::Whole, &[w], Other::Any, Valid::CurrentOrEndedAt(self.txn))
                    .await?;
            for p in links.into_iter().map(|l| l.part) {
                if p != id && deleted.contains(&p) && !out.contains(&p) && out.len() < 10_000 {
                    out.push(p);
                    todo.push(p);
                }
            }
        }
        Ok(out)
    }

    /// Run `f` on an executor of this session's state (outside a single operation).
    async fn run_exec(&mut self, store: &Store, ctx: &mut Ctx, task: ExecTask<'_>) -> Result<()> {
        let st = std::mem::take(&mut self.state);
        let client = self.client.as_ref().expect("session is open");
        let (marked, staged, freed, events, answer, admin_before, movements) =
            (st.marked, st.staged, st.freed, st.events, st.answer, st.admin_before, st.movements);
        let mut ex = Exec {
            store,
            tx: client,
            m: &store.model,
            ctx,
            txn: self.txn,
            local: st.local,
            new_objects: st.new_objects,
            touched: st.touched,
            limits_checked: st.limits_checked,
            ends: st.ends,
            detached: st.detached,
            attached: st.attached,
            links: st.links,
            unlinked: st.unlinked,
            inline_limit: self.inline_limit,
            warnings: st.warnings,
            promote: st.promote,
            locked: st.locked,
            bumped: st.bumped,
            to_freeze: st.to_freeze,
            searched: st.searched,
            moved: std::sync::atomic::AtomicU64::new(0),
            unnamed: st.unnamed,
            // placement rules move objects: what was visible is asked again
            seen: Default::default(),
            pre_checked: false,
            kernel_ends: false,
            kernel_folders: false,
            lifecycle: self.lifecycle,
            seat_holders: BTreeMap::new(),
            cloned: st.cloned,
            clones: st.clones,
            weak: st.weak,
            originals: std::sync::Mutex::new(st.originals),
            leaves: st.leaves,
            seat_changes: st.seat_changes,
            reserved: None,
            released: st.released,
            protected_new: st.protected_new,
            pending_moves: st.pending_moves,
        };
        let res = match task {
            ExecTask::Settle(lifecycle) => ex.settle_rules(lifecycle).await,
            ExecTask::Released(room, id) => ex.settle_released(room, id).await,
            ExecTask::Batch(module, ids, mode) => ex.rules_batch(module, ids, mode).await,
            ExecTask::Assure(module, ids) => ex.assure_batch(module, ids).await,
            ExecTask::Freeze => ex.freeze_marked().await,
            ExecTask::ClonePlan(op, out) => ex.clone_plan(op).await.map(|steps| *out = steps),
            ExecTask::PlanSameWhole(op, out) => ex.plan_same_whole(op).await.map(|r| *out = r),
            ExecTask::CascadeParts(op, watching, out) => ex.cascade_parts(op, watching).await.map(|r| *out = r),
            ExecTask::ReplacePlan(op, out) => ex.replace_plan(op).await.map(|r| *out = r),
            ExecTask::Blockers(after, limit, only, out) => ex.blockers_answer(after, limit, only).await.map(|v| *out = Some(v)),
            ExecTask::Deleted(out) => ex.deleted_in_order().await.map(|v| *out = v),
            ExecTask::Readable(ids, out) => {
                async {
                    for id in ids {
                        out.push(ex.readable_as_if_live(*id).await?);
                    }
                    Ok(())
                }
                .await
            }
        };
        self.txn = ex.txn;
        let movements = movements + ex.moved.load(std::sync::atomic::Ordering::Relaxed);
        self.state = State {
            marked,
            staged,
            freed,
            events,
            answer,
            local: ex.local,
            new_objects: ex.new_objects,
            touched: ex.touched,
            ends: ex.ends,
            detached: ex.detached,
            attached: ex.attached,
            links: ex.links,
            unlinked: ex.unlinked,
            admin_before,
            warnings: ex.warnings,
            promote: ex.promote,
            locked: ex.locked,
            bumped: ex.bumped,
            to_freeze: ex.to_freeze,
            searched: ex.searched,
            limits_checked: ex.limits_checked,
            unnamed: ex.unnamed,
            seen: ex.seen,
            rules_dirty: true,
            movements,
            cloned: ex.cloned,
            clones: ex.clones,
            weak: ex.weak,
            originals: ex.originals.into_inner().unwrap_or_else(|e| e.into_inner()),
            leaves: ex.leaves,
            seat_changes: ex.seat_changes,
            released: ex.released,
            protected_new: ex.protected_new,
            pending_moves: ex.pending_moves,
        };
        res
    }

    /// The protected rooms as this order left them, if it protected or lifted any.
    pub fn protected(&self) -> Option<&Vec<Uuid>> {
        self.protected.as_ref()
    }

    /// Carry the protection an earlier order of the same run left into this one (a section of a
    /// lifecycle hook commits and the next goes on in an order of its own).
    pub fn carry_protected(&mut self, p: Option<Vec<Uuid>>) {
        if p.is_some() {
            self.protected = p;
        }
    }

    /// Check the end state, then commit (or roll back for a dry run).
    pub async fn finish(mut self, store: &Store, ctx: &mut Ctx, commit: bool) -> Result<OrderResult> {
        // the end state is checked (freezing, hiding, deleting parts) against the protection
        // the order left
        if let Some(p) = self.protected.take() {
            ctx.subject.protected = p;
        }
        // the agents of people this order deactivated (when it confirms `agents`) or deleted go with them
        if !self.state.freed.is_empty() {
            let freed: Vec<Uuid> = self.state.freed.iter().copied().collect();
            if let Err(e) = store.settle_agents(&mut self, ctx, &freed).await {
                self.discard_staged(store);
                self.abort().await;
                return Err(e);
            }
        }
        if self.state.rules_dirty
            && let Err(e) = self.settle_rules(store, ctx).await
        {
            self.discard_staged(store);
            self.abort().await;
            return Err(e);
        }
        let movements = self.state.movements;
        // a request of an explicit transaction (not its end) leaves the end-state checks to the end
        let tx = self.tx.clone();
        let tx_step = tx.as_ref().is_some_and(|t| !t.end);
        let tx_sets = self.tx_sets();
        let st = std::mem::take(&mut self.state);
        let client = self.client.take().expect("session is open");
        let admin_before = st.admin_before;
        let warnings = st.warnings;
        let promote = st.promote;
        let staged = st.staged;
        let freed = st.freed;
        let events = st.events;
        let answer = st.answer;
        let drop_staged = |store: &Store| {
            if let Some(fs) = store.files_opt() {
                for id in &staged {
                    fs.remove_staging(id);
                }
            }
        };
        let wrote = st.marked || !st.touched.is_empty() || !st.links.is_empty() || !st.new_objects.is_empty();
        let searched = st.searched;
        let pruned = st.detached.clone();
        let mut protected_new: Vec<Uuid> = vec![];
        let (res, created, links, written) = {
            let mut ex = Exec {
                store,
                tx: &client,
                m: &store.model,
                ctx,
                txn: self.txn,
                local: st.local,
                new_objects: st.new_objects,
                touched: st.touched,
                limits_checked: st.limits_checked,
                ends: st.ends,
                detached: st.detached,
                attached: st.attached,
                links: st.links,
                unlinked: st.unlinked,
                inline_limit: self.inline_limit,
                warnings: vec![],
                promote: vec![],
                locked: st.locked,
                bumped: st.bumped,
                to_freeze: st.to_freeze,
                searched: BTreeSet::new(),
                moved: std::sync::atomic::AtomicU64::new(0),
                unnamed: st.unnamed,
                seen: Default::default(),
                pre_checked: false,
                kernel_ends: false,
                kernel_folders: false,
                lifecycle: self.lifecycle,
                seat_holders: BTreeMap::new(),
                cloned: st.cloned,
                clones: st.clones,
                weak: st.weak,
                originals: std::sync::Mutex::new(st.originals),
                leaves: st.leaves,
                seat_changes: st.seat_changes,
                reserved: None,
                released: st.released,
                protected_new: st.protected_new,
                pending_moves: st.pending_moves,
            };
            // the rights the order leaves (assignments it wrote), then the last administrator: its
            // message says more than an integrity violation that removing them may also cause
            let admin = match ex.settle_room_grant().await {
                Err(e) => Err(e),
                Ok(()) => match admin_before {
                    Some(true) => match async {
                        crate::admin::lock_admins(&**client, ex.ctx.tenant).await?;
                        store.has_admin(&**client, ex.ctx.tenant).await
                    }
                    .await
                    {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(crate::admin::last_admin_error()),
                        Err(e) => Err(e),
                    },
                    _ => Ok(()),
                },
            };
            // the operator tenant keeps a person with `base:operator` (`operator.last`)
            let admin = match admin {
                Ok(()) if ex.ctx.operator && !ex.ctx.me().is_nil() && wrote => {
                    crate::operator::check_last(&**client, &store.model, ex.ctx.tenant).await
                }
                other => other,
            };
            let res = match admin {
                // moves are not kept in an explicit transaction (see `Exec::check_new_grant`)
                Ok(()) if tx_step && !ex.pending_moves.is_empty() => {
                    Err(i3cm_core::BaseError::internal("an assignment kept as a move in a request of an explicit transaction"))
                }
                Ok(()) if tx_step => Ok(()),
                Ok(()) => ex.check_end_state().await,
                Err(e) => Err(e),
            };
            let written: BTreeSet<Uuid> = ex.touched.iter().chain(ex.new_objects.iter()).copied().collect();
            protected_new = std::mem::take(&mut ex.protected_new);
            // what each clone of the order reports, under its `ref`
            let cloned: BTreeMap<String, serde_json::Value> =
                ex.local.iter().filter_map(|(name, id)| ex.clones.get(id).map(|r| (name.clone(), r.clone()))).collect();
            let weak = ex.weak.holders.clone();
            (
                res,
                ex.local.clone().into_iter().collect(),
                ex.links.clone(),
                (written, ex.new_objects.clone(), ex.unlinked.clone(), cloned, weak),
            )
        };
        let (written, new_objects, unlinked, cloned, weak) = written;
        // what the order wrote, as the caller may see it (also in a dry run)
        let (res, report) = match res {
            Ok(()) => {
                match crate::order::written_report(store, &client, ctx, self.txn, &written, &new_objects, &links, &unlinked, &weak).await {
                    Ok(w) => (Ok(()), Some(w)),
                    // a failed report ends the order like any other error: rolled back, uploads discarded
                    Err(e) => (Err(e), None),
                }
            }
            Err(e) => (Err(e), None),
        };
        match res {
            Ok(()) if commit => {
                let result = OrderResult {
                    txn: self.txn,
                    dry_run: false,
                    created,
                    links,
                    warnings,
                    written: report,
                    movements,
                    cloned,
                    params: None,
                };
                // the full-text index of what the order changed, from its end state, in the same
                // transaction (after the last hook and the end-state checks, before the commit
                // number)
                // a generator's run: what it created (the clones, or the operation's answer) in
                // the run's version
                let indexed = match self.run_of {
                    Some(g) => {
                        let created = match answer.as_ref() {
                            Some(a) => serde_json::json!({ "result": a }),
                            None => serde_json::json!(result.created),
                        };
                        crate::generators::note_created(&**client, ctx.tenant, g, self.txn, &created).await
                    }
                    None => Ok(()),
                };
                // an explicit transaction: a request parks its work again (no index, no events, no
                // `seq`); the end switches it to valid under this order's number first
                let indexed = match (indexed, &tx) {
                    (Ok(()), Some(t)) if t.end => crate::transactions::switch(store, &client, t, self.txn).await,
                    (other, _) => other,
                };
                let indexed = match indexed {
                    Ok(()) if tx_step => Ok(()),
                    Ok(()) => store.index_written(&**client, ctx, &searched, &pruned, self.txn).await,
                    Err(e) => Err(e),
                };
                let indexed = match (indexed, &tx) {
                    (Ok(()), Some(t)) if tx_step => {
                        crate::transactions::park(store, &client, ctx, t, self.txn, &tx_sets, self.tx_changes.as_ref()).await
                    }
                    (other, _) => other,
                };
                if let Err(e) = match indexed {
                    Ok(()) => {
                        self.before_commit(
                            store,
                            &client,
                            ctx,
                            wrote && !tx_step,
                            &result,
                            &freed,
                            if tx_step { &[] } else { &events },
                            answer.as_ref(),
                            &written,
                            &protected_new,
                        )
                        .await
                    }
                    Err(e) => Err(e),
                } {
                    let _ = client.batch_execute("ROLLBACK").await;
                    discard(store, &promote);
                    drop_staged(store);
                    return Err(e);
                }
                // the blobs were put in place under their rows' locks; the staging copies go. A
                // transaction the database aborted (a statement failed and module code caught the
                // error) would answer COMMIT with a silent rollback: the probe before it fails
                // instead (`order.aborted`)
                if let Err(e) = client.batch_execute("SELECT 1; COMMIT").await {
                    let _ = client.batch_execute("ROLLBACK").await;
                    discard(store, &promote);
                    drop_staged(store);
                    return Err(db(e));
                }
                discard(store, &promote);
                store.note_commit();
                crate::order::count_movements(movements);
                Ok(result)
            }
            Ok(()) => {
                // a dry run of a transaction the database aborted does not answer as if it worked
                // (see the commit above)
                if let Err(e) = client.batch_execute("SELECT 1; ROLLBACK").await {
                    let _ = client.batch_execute("ROLLBACK").await;
                    discard(store, &promote);
                    drop_staged(store);
                    return Err(db(e));
                }
                discard(store, &promote);
                drop_staged(store);
                // a delete: the folders that file what it deletes, as they are before the order
                let deleted: Vec<Uuid> = report.as_ref().map(|w| w.deleted.clone()).unwrap_or_default();
                let params = if deleted.is_empty() {
                    None
                } else {
                    let n = store.filed_in(&**client, ctx, &deleted, None).await?;
                    Some([("folders".to_string(), serde_json::json!(n))].into_iter().collect())
                };
                Ok(OrderResult { txn: self.txn, dry_run: true, created, links, warnings, written: report, movements, cloned, params })
            }
            Err(e) => {
                let _ = client.batch_execute("ROLLBACK").await;
                discard(store, &promote);
                drop_staged(store);
                Err(e)
            }
        }
    }

    /// Last statements of a committing order: release the presented locks if asked, record the
    /// idempotent answer, then number the transaction in its tenant (writing orders only).
    #[allow(clippy::too_many_arguments)]
    async fn before_commit(
        &self,
        store: &Store,
        c: &tokio_postgres::Client,
        ctx: &Ctx,
        wrote: bool,
        result: &OrderResult,
        freed: &BTreeSet<Uuid>,
        events: &[PendingEvent],
        answer: Option<&serde_json::Value>,
        written: &BTreeSet<Uuid>,
        protected_new: &[Uuid],
    ) -> Result<()> {
        if ctx.order.release && !ctx.order.locks.is_empty() {
            // only the objects this order wrote leave a lock that covers more
            c.execute(
                "DELETE FROM lease WHERE (tenant_id, id, object_id) IN (SELECT tenant_id, id, object_id FROM lease WHERE tenant_id=$1 AND holder=$2 AND id = ANY($3) AND object_id = ANY($4) ORDER BY object_id FOR UPDATE)",
                &[&ctx.tenant, &ctx.order.holder.unwrap_or(ctx.me()), &ctx.order.locks, &written.iter().copied().collect::<Vec<_>>()],
            )
            .await
            .map_err(db)?;
            // parts left without any object of their lock go too (they do not count against the
            // limit; rows with parts have a cap of their own)
            c.execute(
                "DELETE FROM lease l WHERE l.tenant_id=$1 AND l.id = ANY($2) AND l.part AND NOT EXISTS (SELECT 1 FROM lease w WHERE w.tenant_id=l.tenant_id AND w.id=l.id AND NOT w.part)",
                &[&ctx.tenant, &ctx.order.locks],
            )
            .await
            .map_err(db)?;
        }
        for a in freed {
            c.execute("DELETE FROM lease WHERE tenant_id=$1 AND holder=$2", &[&ctx.tenant, a]).await.map_err(db)?;
        }
        if let Some(key) = &ctx.order.idem {
            let v = answer.cloned().unwrap_or_else(|| serde_json::to_value(result).unwrap_or_default());
            c.execute(
                "UPDATE idempotency SET state='done', status=200, response=$4 WHERE tenant_id=$1 AND account=$2 AND key=$3",
                &[&ctx.tenant, &ctx.me(), key, &v],
            )
            .await
            .map_err(db)?;
        }
        if wrote || !events.is_empty() {
            let seq = commit_seq(c, ctx.tenant, self.txn).await?;
            // under the tenant's clock row (held until the commit that follows): no protection and
            // no open work committed by another order meanwhile slips past this one
            if wrote {
                let tx = self.tx.as_ref().filter(|t| t.end).map(|t| t.id);
                store.open_work_at_commit(c, ctx, protected_new, written, self.txn, tx).await?;
            }
            // under the tenant's clock row: event numbers follow commit order within the tenant
            if events.len() as i64 >= EVENTS_PER_ORDER {
                return Err(i3cm_core::BaseError::invalid("order.too_many_events", "the order causes too many filter events")
                    .with("limit", EVENTS_PER_ORDER.to_string())
                    .hint("split the order"));
            }
            for (i, e) in events.iter().enumerate() {
                c.execute(
                    "INSERT INTO filter_event (tenant_id, filter, seq, object_id, kind, type_name) VALUES ($1,$2,$3,$4,$5,$6)",
                    &[&ctx.tenant, &e.filter, &(seq * EVENTS_PER_ORDER + i as i64), &e.object, &e.kind, &e.type_name],
                )
                .await
                .map_err(db)?;
            }
        }
        Ok(())
    }

    /// Content this order wrote that is still in staging: `(staging id, sha256)`.
    pub fn pending_content(&self) -> &[(String, String)] {
        &self.state.promote
    }

    /// The answer to record for the order's idempotency key (module operations).
    pub fn set_answer(&mut self, v: serde_json::Value) {
        self.state.answer = Some(v);
    }

    /// Queue a filter event of this order.
    pub fn push_event(&mut self, e: PendingEvent) {
        self.state.events.push(e);
    }

    /// Remove bytes this order staged for content (not uploads, which stay assignable).
    /// Note an upload created inside this order (module code): removed again on rollback.
    pub fn note_staged(&mut self, id: &str) {
        self.state.staged.push(id.to_string());
    }

    pub fn discard_staged(&self, store: &Store) {
        if let Some(fs) = store.files_opt() {
            for id in &self.state.staged {
                fs.remove_staging(id);
            }
            for (id, _) in self.state.promote.iter().filter(|(id, _)| id.starts_with("inline-")) {
                fs.remove_staging(id);
            }
        }
    }

    pub async fn abort(mut self) {
        if let Some(c) = self.client.take() {
            let _ = c.batch_execute("ROLLBACK").await;
        }
    }

    /// Whether the order has written nothing yet (no operation, no row outside them).
    /// Whether the order has written nothing that carries its transaction number yet (staged
    /// uploads, promotions and filter events do not carry it), so it may still take a newer one.
    fn unwritten(&self) -> bool {
        let s = &self.state;
        !s.marked && s.locked.is_empty() && s.touched.is_empty() && s.new_objects.is_empty() && s.links.is_empty() && s.ends.is_empty()
    }

    /// Lock objects of `tenant` the kernel itself writes inside this order (generators from module
    /// code, the run of a generator, the settings of the tenant), in id order, as an operation
    /// locks what it changes. An object a later order committed while this one waited: an order
    /// that has written nothing yet takes a newer number and goes on, otherwise `order.retry`.
    /// With `skip_locked` an object another transaction holds is passed over and the answer is
    /// `None`. Returns the transaction the kernel writes under (the order's own); the objects count
    /// as written by the order from here on.
    pub(crate) async fn kernel_lock(&mut self, tenant: Uuid, ids: &[Uuid], skip_locked: bool) -> Result<Option<i64>> {
        let mut want: Vec<Uuid> = ids.iter().copied().filter(|i| !self.state.locked.contains(i)).collect();
        want.sort();
        want.dedup();
        if !want.is_empty() {
            let skip = if skip_locked { " SKIP LOCKED" } else { "" };
            let rows = self
                .client()
                .query(&format!("SELECT id, coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE{skip}"), &[&tenant, &want])
                .await
                .map_err(db)?;
            if skip_locked && rows.len() < want.len() {
                return Ok(None);
            }
            let versions: Vec<(Uuid, i64)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
            self.not_newer(tenant, &versions).await?;
        }
        self.kernel_wrote(ids);
        Ok(Some(self.txn))
    }

    /// Objects a later order committed while this one waited for them: an order that has written
    /// nothing yet takes a newer number and goes on, otherwise `order.retry`.
    async fn not_newer(&mut self, tenant: Uuid, versions: &[(Uuid, i64)]) -> Result<()> {
        let newest = versions.iter().map(|v| v.1).max().unwrap_or(0);
        if newest > self.txn && self.unwritten() {
            let old = self.txn;
            let c = self.client();
            let new: i64 = c.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0);
            c.execute("UPDATE txn SET id=$3 WHERE tenant_id=$1 AND id=$2", &[&tenant, &old, &new]).await.map_err(db)?;
            c.execute("UPDATE txn_audit SET txn=$3 WHERE tenant_id=$1 AND txn=$2", &[&tenant, &old, &new]).await.map_err(db)?;
            self.txn = new;
        }
        if let Some((id, _)) = versions.iter().find(|v| v.1 > self.txn) {
            return Err(i3cm_core::BaseError::conflict("order.retry", "a later order changed this object first")
                .with("id", id.to_string())
                .hint("repeat the order (with the same Idempotency-Key)"));
        }
        Ok(())
    }

    /// The end of the explicit transaction, before its checks and hooks (see
    /// [`crate::transactions::end_locks`]): one pass in id order, each object locked for update
    /// or shared as the end needs it, held until it commits. The end has written nothing yet: an
    /// object committed meanwhile gives it a newer number.
    pub(crate) async fn lock_tx_end(&mut self, store: &Store) -> Result<()> {
        let Some(t) = self.tx.clone().filter(|t| t.end) else {
            return Err(i3cm_core::BaseError::internal("the locks of an end are taken only in the end of a transaction"));
        };
        let want = crate::transactions::end_locks(store, self.client(), &t).await?;
        if want.is_empty() {
            return Ok(());
        }
        let (ids, write): (Vec<Uuid>, Vec<bool>) = want.into_iter().unzip();
        // the lock order: `want` is sorted by id (the order of `Uuid` is the bytewise order
        // PostgreSQL compares `uuid` in), `unnest` yields the list in that order, and the lateral
        // subqueries (which refer to its row) make the plan a nested loop over it: each object is
        // locked, for update or shared, in id order in this one statement
        let rows = self
            .client()
            .query(
                "SELECT u.id, coalesce(w.v, s.v) FROM unnest($2::uuid[], $3::bool[]) AS u(id, w) \
                 LEFT JOIN LATERAL (SELECT coalesce(o.last_txn, o.created_txn) AS v FROM object o WHERE u.w AND o.tenant_id=$1 AND o.id=u.id FOR UPDATE) w ON true \
                 LEFT JOIN LATERAL (SELECT coalesce(o.last_txn, o.created_txn) AS v FROM object o WHERE NOT u.w AND o.tenant_id=$1 AND o.id=u.id FOR SHARE) s ON true",
                &[&t.tenant, &ids, &write],
            )
            .await
            .map_err(db)?;
        let versions: Vec<(Uuid, i64)> = rows.iter().filter_map(|r| Some((r.get(0), r.get::<_, Option<i64>>(1)?))).collect();
        self.not_newer(t.tenant, &versions).await
    }

    /// Objects the kernel wrote (or created) in this order under its transaction: the order gets a
    /// commit number, keeps its transaction number, and no operation versions them again.
    pub(crate) fn kernel_wrote(&mut self, ids: &[Uuid]) {
        self.state.marked = true;
        self.state.locked.extend(ids.iter().copied());
        self.state.bumped.extend(ids.iter().copied());
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(c) = self.client.take() {
            // never hand a connection with an open transaction back to the pool: detach it from
            // the pool and close it, the server rolls the transaction back
            drop(deadpool_postgres::Object::take(c));
        }
    }
}

/// Remove staged bytes of content an order wrote as base64 or directly, after it rolled back.
fn discard(store: &Store, promote: &[(String, String)]) {
    if let Some(fs) = store.files_opt() {
        for (id, _) in promote.iter().filter(|(id, _)| id.starts_with("inline-")) {
            fs.remove_staging(id);
        }
    }
}

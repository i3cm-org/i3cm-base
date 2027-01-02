//! Locks with an expiry (leases): someone holds one or more objects for a while, so that nobody
//! else writes them meanwhile. A write lock is exclusive; read locks can be shared, and while any
//! is held nobody else writes the object. Orders present the locks they hold (`locks`); every
//! other writer is refused with `lock.held`. A lock covers the parts of its objects and expires by
//! itself; whoever may grant rights in the room can break it (recorded).

use crate::Store;
use crate::context::{Ctx, db};
use crate::read::{state_of, types_of};
use i3cm_core::catalog::{ANY, Art};
use i3cm_core::{BaseError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Shortest, default and longest time a lock lasts before it expires (seconds).
pub const LOCK_TTL_MIN: u64 = 10;
pub const LOCK_TTL_DEFAULT: u64 = 600;
pub const LOCK_TTL_MAX: u64 = 3600;
/// Objects one request may lock (parts not counted) and locked objects one account may hold.
pub const MAX_LOCK_OBJECTS: usize = 100;
pub const MAX_LOCKS_PER_ACCOUNT: i64 = 1000;
/// Locked objects per account with their parts (`@partOf`), which the limit above leaves out.
pub const MAX_LOCKED_ROWS_PER_ACCOUNT: i64 = 100_000;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LockRequest {
    /// Objects to lock (all or none), or …
    #[serde(default)]
    pub objects: Vec<Uuid>,
    /// … a named filter (`ns:name`, with or without `@`): up to `limit` matching objects the
    /// caller may lock and nobody else holds.
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// `write` (default) or `read`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Seconds until the lock expires.
    #[serde(default)]
    pub ttl: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LockGrant {
    /// Present it with orders (`locks`, header `I3cm-Lock`) and to refresh or release it. `None`
    /// when a lock by filter found nothing to lock: then no lock exists.
    pub lock: Option<String>,
    pub mode: String,
    /// The objects asked for (parts are locked as well).
    pub objects: Vec<Uuid>,
    pub expires: Option<String>,
}

/// One lock the caller holds, as `GET /v1/locks` lists it.
#[derive(Debug, Clone, Serialize)]
pub struct HeldLock {
    pub lock: String,
    pub mode: String,
    /// `all` (a lock of the API) or `content` (an online office edits the file; attributes
    /// stay writable).
    pub scope: String,
    /// Every locked object, parts included.
    pub objects: Vec<Uuid>,
    pub expires: String,
}

/// A lock on one object, as `GET /v1/objects/{id}/locks` shows it to readers of the object:
/// no lock id (that is the holder's secret), the holder only as an account id.
#[derive(Debug, Clone, Serialize)]
pub struct ObjectLock {
    pub mode: String,
    pub scope: String,
    pub holder: Uuid,
    pub mine: bool,
    pub expires: String,
}

/// The refusal of a lock on object `id`: `room.protected` where a protected room took the right
/// away (see [`crate::order::protected_refusal`]), else `rights.denied`.
fn lock_refused(ctx: &Ctx, id: Uuid) -> BaseError {
    let e = BaseError::not_found("rights.denied", "not allowed or not found").with("art", "write").with("id", id.to_string());
    crate::order::protected_refusal(e, ctx.subject.take_protect_hit())
}

fn ttl_of(ttl: Option<u64>) -> Result<u64> {
    let t = ttl.unwrap_or(LOCK_TTL_DEFAULT);
    if !(LOCK_TTL_MIN..=LOCK_TTL_MAX).contains(&t) {
        return Err(BaseError::invalid("lock.bad_ttl", "the lock time is out of range")
            .with("min", LOCK_TTL_MIN.to_string())
            .with("max", LOCK_TTL_MAX.to_string()));
    }
    Ok(t)
}

const UTC: &str = "to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')";

impl Store {
    /// May the caller lock this object in `mode`: a delete lock needs read, the others what
    /// [`Store::may_lock`] needs.
    async fn may_lock_as<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, mode: &str) -> Result<bool> {
        // one check: a refusal a protected room caused is told as such (see [`lock_refused`])
        let scope = ctx.subject.check_scope(if mode == "delete" { Art::Delete } else { Art::Write });
        let may = self.may_lock_as_in(c, ctx, id, mode).await?;
        Ok(scope.map_or(may, |s| s.done(may)))
    }

    async fn may_lock_as_in<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, mode: &str) -> Result<bool> {
        // an agent a person invited: read only, no lock at all; otherwise a lock needs the right
        // it protects (a delete lock `delete`, a write lock `write`)
        if let Some(d) = &ctx.delegated {
            if d.read_only {
                return Ok(false);
            }
            let art = if mode == "delete" { Art::Delete } else { Art::Write };
            return self.may_on(c, ctx, id, art, None).await;
        }
        // a delete lock keeps others from deleting: whoever reads the object may take one
        if mode == "delete" {
            return self.readable_on(c, ctx, id).await;
        }
        self.may_lock(c, ctx, id).await
    }

    /// May the caller lock this object for writing: write on one of its types, or read on it and
    /// `derive` on one of its types (derived texts), or read on it and create on a type that
    /// requires one of its types (an annotation such as a processing note may be attached).
    async fn may_lock<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        let Some(path) = Self::live_places(c, ctx.tenant, id).await? else { return Ok(false) };
        let types = types_of(c, ctx.tenant, id, None).await?;
        let tables = self.model.table_types(&types.keys().cloned().collect());
        for t in &tables {
            if ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
                continue;
            }
            if self.may_obj(c, ctx, Art::Write, t, &path, id).await? {
                return Ok(true);
            }
        }
        // derived texts and annotations need the object readable as well
        if !self.readable_on(c, ctx, id).await? {
            return Ok(false);
        }
        for t in &tables {
            // `derive` writes derived texts (also on a frozen object): it may lock for that
            if !ctx.inactive.contains(i3cm_core::Model::module_of(t)) && self.may_obj(c, ctx, Art::Derive, t, &path, id).await? {
                return Ok(true);
            }
        }
        for t in types.keys() {
            for a in self.model.attachable_types(t) {
                if ctx.inactive.contains(i3cm_core::Model::module_of(&a.name)) || types.contains_key(&a.name) {
                    continue;
                }
                // attaching changes the object: not where it is write-protected
                if ctx.subject.may(Art::Create, &a.name, &path) {
                    return self.unless_protected(c, ctx, Art::Create, id, true).await;
                }
            }
        }
        Ok(false)
    }

    /// May the caller lock this object found by a filter on type `t`: a delete lock, and any lock
    /// of a delegated account (bound by its mask), as [`Store::may_lock_as`]; otherwise it may write `t` there (where `t` is attached `write` on
    /// it, where not the right to attach it; not write-protected) as `_writable` says, or a type
    /// `t` requires where `t` is attached (the document a processing type hangs on), or it may
    /// lock it for derived texts as before (read on it and `derive` on one of its types; free
    /// under protection, like writing derived texts). Rights on the object's other types do not
    /// count. Unlike `_writable`, a frozen object is taken; a
    /// filter leaves it out with `_frozen = false`.
    async fn may_lock_found<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, t: &str, mode: &str) -> Result<bool> {
        if mode == "delete" || ctx.delegated.is_some() {
            return self.may_lock_as(c, ctx, id, mode).await;
        }
        let scope = ctx.subject.check_scope(Art::Write);
        let may = self.may_lock_found_in(c, ctx, id, t).await?;
        Ok(scope.map_or(may, |s| s.done(may)))
    }

    async fn may_lock_found_in<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, t: &str) -> Result<bool> {
        if ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
            return Ok(false);
        }
        let Some(path) = Self::live_places(c, ctx.tenant, id).await? else { return Ok(false) };
        let types = types_of(c, ctx.tenant, id, None).await?;
        // the types the object is (its supertypes included): carrying a subtype is carrying `t`
        let is = self.model.table_types(&types.keys().cloned().collect());
        if is.contains(t) {
            if self.may_obj(c, ctx, crate::order::write_art(t), t, &path, id).await? {
                return Ok(true);
            }
            // a type the filter's type requires, at the object (the document a processing type
            // hangs on): its writer does the work as well
            let required = self.model.type_def(t).map(|d| d.requires.types.clone()).unwrap_or_default();
            for r in required.iter().filter(|r| is.contains(*r) && !ctx.inactive.contains(i3cm_core::Model::module_of(r))) {
                if self.may_obj(c, ctx, crate::order::write_art(r), r, &path, id).await? {
                    return Ok(true);
                }
            }
        } else {
            let art = crate::order::create_art(t);
            if ctx.subject.may(art, t, &path) && self.unless_protected(c, ctx, art, id, true).await? {
                return Ok(true);
            }
        }
        // derived texts: read on it and `derive` on one of its types
        if !self.readable_on(c, ctx, id).await? {
            return Ok(false);
        }
        for tt in &self.model.table_types(&types.keys().cloned().collect()) {
            if !ctx.inactive.contains(i3cm_core::Model::module_of(tt)) && self.may_obj(c, ctx, Art::Derive, tt, &path, id).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Does the object still match the named filter (a catalog expression, paths allowed)?
    pub(crate) async fn matches_named(&self, c: &tokio_postgres::Client, ctx: &Ctx, f: &str, id: Uuid) -> Result<bool> {
        let name = f.trim_start_matches('@');
        let Some(def) = self.model.named_filter(name, "") else { return Ok(false) };
        let filter = i3cm_core::paths::filter_in(
            &self.model,
            &def.type_name,
            &format!("@{}", def.name),
            i3cm_core::paths::Origin::Catalog,
            i3cm_core::Model::module_of(&def.type_name),
            &ctx.inactive,
        )?;
        let mut params: Vec<crate::sql::Param> = vec![Box::new(ctx.tenant), Box::new(id)];
        let cond = self.query_filter_sql(&filter, &def.type_name, ctx, &mut params)?;
        let tb = crate::schema::type_table(self.model.require_type(&def.type_name)?);
        let sql = format!(
            "SELECT EXISTS (SELECT 1 FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {cond})"
        );
        Ok(c.query_one(&sql, &crate::sql::refs(&params)).await.map_err(db)?.get(0))
    }

    /// An object and its parts, transitively.
    pub(crate) async fn lock_closure<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Vec<Uuid>> {
        let mut out = vec![];
        let mut todo = vec![id];
        let mut seen = BTreeSet::new();
        while let Some(x) = todo.pop() {
            if !seen.insert(x) {
                continue;
            }
            out.push(x);
            // deleted parts keep their link to the whole: they are no parts any more
            todo.extend(crate::parts::live_parts(c, &self.model, tenant, x).await?);
        }
        Ok(out)
    }

    /// Whether one of `ids` is locked by a lock that conflicts with `mode`; returns the first.
    async fn held_by_other<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        ids: &[Uuid],
        mode: &str,
    ) -> Result<Option<tokio_postgres::Row>> {
        let sql = format!(
            "SELECT id, object_id, holder, {UTC}, mode FROM lease WHERE tenant_id=$1 AND object_id = ANY($2) AND expires_at > now() \
             AND $3 <> 'delete' AND mode <> 'delete' AND ($3 = 'write' OR mode = 'write') AND id <> $4 LIMIT 1"
        );
        // the lock of the caller's own transaction (when it locks for it) is no one else's
        c.query_opt(&sql, &[&ctx.tenant, &ids, &mode, &ctx.order.tx_lease()]).await.map_err(db)
    }

    /// Take a lock on objects (all or none) or on objects a named filter finds.
    pub async fn lock_objects(&self, ctx: &Ctx, req: &LockRequest) -> Result<LockGrant> {
        let c = self.client().await?;
        let tx: &tokio_postgres::Client = &c;
        tx.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
        let res = self.lock_in(tx, ctx, req).await;
        match &res {
            Ok(_) => tx.batch_execute("COMMIT").await.map_err(db)?,
            Err(_) => {
                let _ = tx.batch_execute("ROLLBACK").await;
            }
        }
        res
    }

    async fn lock_in(&self, tx: &tokio_postgres::Client, ctx: &Ctx, req: &LockRequest) -> Result<LockGrant> {
        let mode = req.mode.clone().unwrap_or_else(|| "write".into());
        if mode != "write" && mode != "read" && mode != "delete" {
            return Err(BaseError::invalid("lock.bad_mode", "a lock is `write`, `read` or `delete`"));
        }
        let ttl = ttl_of(req.ttl)?;
        // one lock decision per tenant at a time (short)
        tx.execute("SELECT pg_advisory_xact_lock(hashtextextended('lease:' || $1::text, 0))", &[&ctx.tenant.to_string()])
            .await
            .map_err(db)?;
        let mut work: Option<(String, String, String)> = None;
        // the type of the filter: what a lock by filter needs the right to write
        let mut filter_type: Option<String> = None;
        let chosen: Vec<Uuid> = match &req.filter {
            Some(f) => {
                if !req.objects.is_empty() {
                    return Err(BaseError::invalid("lock.source", "give either `objects` or `filter`"));
                }
                let name = crate::drones::qualified_filter(f)?;
                let unknown = || crate::drones::unknown_filter(name);
                let def = self
                    .model
                    .named_filter(name, "")
                    .filter(|d| !ctx.inactive.contains(i3cm_core::Model::module_of(&d.name)))
                    .ok_or_else(unknown)?
                    .clone();
                // a filter whose entry type the caller may read nowhere does not exist for them
                // (as for its events)
                if self.access(ctx, Art::Read, &def.type_name)?.is_empty() {
                    return Err(unknown());
                }
                filter_type = Some(def.type_name.clone());
                // a paused drone fetches no new work: the answer is that of a filter that found
                // nothing; locks it holds stay
                if ctx.subject.drone && self.drone_paused(tx, ctx.tenant, ctx.me()).await? {
                    return Ok(LockGrant { lock: None, mode, objects: vec![], expires: None });
                }
                // a filter on a processing type leaves out objects whose work failed or waits
                // for its next attempt, and its lock counts an attempt when it expires
                work = self
                    .model
                    .processing(&def.type_name)
                    .and_then(|d| d.failure_type.clone().map(|f| (d.name.clone(), f, def.name.clone())));
                let limit = req.limit.unwrap_or(1).clamp(1, MAX_LOCK_OBJECTS);
                let mut out = vec![];
                let mut after = None;
                'pages: loop {
                    let (page, next) = self
                        .query_origin(
                            tx,
                            ctx,
                            &def.type_name,
                            &format!("@{}", def.name),
                            i3cm_core::paths::Origin::Catalog,
                            after,
                            100,
                            None,
                            "en",
                        )
                        .await?;
                    for v in page {
                        if let Some((pt, ft, _)) = &work
                            && self.failure_blocked(tx, ctx.tenant, v.id, pt, ft).await?
                        {
                            continue;
                        }
                        let parts = self.lock_closure(tx, ctx.tenant, v.id).await?;
                        if self.held_by_other(tx, ctx, &parts, &mode).await?.is_some()
                            || !self.may_lock_found(tx, ctx, v.id, &def.type_name, &mode).await?
                        {
                            continue;
                        }
                        out.push(v.id);
                        if out.len() >= limit {
                            break 'pages;
                        }
                    }
                    match next {
                        Some(n) => after = Some(n),
                        None => break,
                    }
                }
                out
            }
            None => {
                if req.objects.is_empty() || req.objects.len() > MAX_LOCK_OBJECTS {
                    return Err(BaseError::invalid("lock.objects", "lock 1 to 100 objects").with("max", MAX_LOCK_OBJECTS.to_string()));
                }
                for id in &req.objects {
                    if !self.may_lock_as(tx, ctx, *id, &mode).await? {
                        return Err(lock_refused(ctx, *id));
                    }
                }
                let mut set: Vec<Uuid> = req.objects.clone();
                set.sort();
                set.dedup();
                set
            }
        };
        let mut all = vec![];
        for id in &chosen {
            all.extend(self.lock_closure(tx, ctx.tenant, *id).await?);
        }
        all.sort();
        all.dedup();
        // the objects' rows, as orders take them: an order that holds one finishes first, and an
        // order that comes later sees this lock
        tx.batch_execute(&format!("SET LOCAL lock_timeout = '{}s'", crate::session::LOCK_WAIT_SECS)).await.map_err(db)?;
        tx.query("SELECT id FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&ctx.tenant, &all])
            .await
            .map_err(db)?;
        // with the rows held, decide again: an order that finished meanwhile may have deleted,
        // moved or changed an object, or attached new parts
        let mut chosen = chosen;
        let mut kept = vec![];
        for id in &chosen {
            let still = match &filter_type {
                Some(t) => self.may_lock_found(tx, ctx, *id, t, &mode).await?,
                None => self.may_lock_as(tx, ctx, *id, &mode).await?,
            } && match &req.filter {
                Some(f) => self.matches_named(tx, ctx, f, *id).await?,
                None => true,
            } && match &work {
                Some((pt, ft, _)) => !self.failure_blocked(tx, ctx.tenant, *id, pt, ft).await?,
                None => true,
            };
            if still {
                kept.push(*id);
            } else if req.filter.is_none() {
                return Err(lock_refused(ctx, *id));
            }
        }
        chosen = kept;
        // rows held already stay held: only parts that turned up meanwhile are locked in addition
        let mut locked: std::collections::BTreeSet<Uuid> = all.iter().copied().collect();
        let mut closures: Vec<(Uuid, Vec<Uuid>)>;
        loop {
            closures = vec![];
            for id in &chosen {
                closures.push((*id, self.lock_closure(tx, ctx.tenant, *id).await?));
            }
            let mut new: Vec<Uuid> = closures.iter().flat_map(|(_, c)| c.iter().copied()).filter(|i| !locked.contains(i)).collect();
            new.sort();
            new.dedup();
            if new.is_empty() {
                break;
            }
            tx.query("SELECT id FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&ctx.tenant, &new])
                .await
                .map_err(db)?;
            locked.extend(new);
        }
        // a filter lock leaves out candidates someone else holds (also through a part)
        if req.filter.is_some() {
            let mut keep = vec![];
            for (id, cl) in closures {
                if self.held_by_other(tx, ctx, &cl, &mode).await?.is_none() {
                    keep.push((id, cl));
                }
            }
            chosen = keep.iter().map(|(id, _)| *id).collect();
            closures = keep;
        }
        let mut all: Vec<Uuid> = closures.into_iter().flat_map(|(_, c)| c).collect();
        all.sort();
        all.dedup();
        if let Some(r) = self.held_by_other(tx, ctx, &all, &mode).await? {
            let (oid, holder, until, m): (Uuid, Uuid, String, String) = (r.get(1), r.get(2), r.get(3), r.get(4));
            return Err(BaseError::conflict("lock.held", "the object is locked by someone else")
                .with("id", oid.to_string())
                .with("holder", holder.to_string())
                .with("expires", until)
                .with("mode", m)
                .hint("wait until the lock expires"));
        }
        // the limit counts the objects asked for (and found by a filter), not the parts that come
        // with them: a document with many pages counts once
        let held: i64 = tx
            .query_one(
                "SELECT count(*) FROM lease WHERE tenant_id=$1 AND holder=$2 AND expires_at > now() AND NOT part",
                &[&ctx.tenant, &ctx.me()],
            )
            .await
            .map_err(db)?
            .get(0);
        // an object asked for that is also a part of another one counts once, as asked for
        let wholes: std::collections::BTreeSet<Uuid> = chosen.iter().copied().collect();
        // all rows, parts included, have a cap of their own, so huge parts cannot pile up
        let rows: i64 = tx
            .query_one("SELECT count(*) FROM lease WHERE tenant_id=$1 AND holder=$2 AND expires_at > now()", &[&ctx.tenant, &ctx.me()])
            .await
            .map_err(db)?
            .get(0);
        if rows + all.len() as i64 > MAX_LOCKED_ROWS_PER_ACCOUNT {
            return Err(BaseError::conflict("lock.too_many", "this account holds too many locked objects and parts")
                .with("max", MAX_LOCKS_PER_ACCOUNT.to_string())
                .with("maxWithParts", MAX_LOCKED_ROWS_PER_ACCOUNT.to_string())
                .hint("release locks you no longer need"));
        }
        if held + wholes.len() as i64 > MAX_LOCKS_PER_ACCOUNT {
            return Err(BaseError::conflict("lock.too_many", "this account holds too many locked objects")
                .with("max", MAX_LOCKS_PER_ACCOUNT.to_string())
                .hint("release locks you no longer need"));
        }
        let id = format!("lk_{}", Uuid::new_v4().simple());
        for o in &all {
            tx.execute(
                "INSERT INTO lease (tenant_id, id, object_id, mode, holder, expires_at, part, work_type, work_filter) VALUES ($1,$2,$3,$4,$5, now() + make_interval(secs => $6), $7, $8, $9)",
                &[
                    &ctx.tenant,
                    &id,
                    o,
                    &mode,
                    &ctx.me(),
                    &(ttl as f64),
                    &!wholes.contains(o),
                    &work.as_ref().filter(|_| wholes.contains(o)).map(|w| w.0.clone()),
                    &work.as_ref().filter(|_| wholes.contains(o)).map(|w| w.2.clone()),
                ],
            )
            .await
            .map_err(db)?;
        }
        if chosen.is_empty() || all.is_empty() {
            // a lock by filter that found nothing: no lock exists, and the answer says so
            return Ok(LockGrant { lock: None, mode, objects: vec![], expires: None });
        }
        let expires: String = tx
            .query_one(&format!("SELECT {UTC} FROM lease WHERE tenant_id=$1 AND id=$2 LIMIT 1"), &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .get(0);
        Ok(LockGrant { lock: Some(id), mode, objects: chosen, expires: Some(expires) })
    }

    /// The locks the caller holds that have not expired, oldest expiry first.
    pub async fn held_locks(&self, ctx: &Ctx) -> Result<Vec<HeldLock>> {
        let c = self.client().await?;
        let rows = c
            .query(
                &format!("SELECT id, CASE WHEN bool_or(mode = 'write') THEN 'write' WHEN bool_or(mode = 'read') THEN 'read' ELSE min(mode) END, array_agg(object_id ORDER BY object_id), min({UTC}), scope FROM lease WHERE tenant_id=$1 AND holder=$2 AND expires_at > now() GROUP BY id, scope ORDER BY min(expires_at), id"),
                &[&ctx.tenant, &ctx.me()],
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| HeldLock { lock: r.get(0), mode: r.get(1), scope: r.get(4), objects: r.get(2), expires: r.get(3) })
            .collect())
    }

    /// The running locks on an object (right to read it), for a reader to see that and how it
    /// is locked (`scope`: `content` = an online office edits the file).
    pub async fn object_locks(&self, ctx: &Ctx, id: Uuid) -> Result<Vec<ObjectLock>> {
        let c = self.client().await?;
        if !self.readable_on(&**c, ctx, id).await? {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
        }
        let rows = c
            .query(
                &format!("SELECT mode, scope, holder, {UTC} FROM lease WHERE tenant_id=$1 AND object_id=$2 AND expires_at > now() ORDER BY expires_at, id"),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| ObjectLock {
                mode: r.get(0),
                scope: r.get(1),
                holder: r.get(2),
                mine: r.get::<_, Uuid>(2) == ctx.me(),
                expires: r.get(3),
            })
            .collect())
    }

    /// Set a lock the caller holds to expire `ttl` seconds from now (shorter or longer than
    /// before).
    pub async fn refresh_lock(&self, ctx: &Ctx, lock: &str, ttl: Option<u64>) -> Result<String> {
        // the lock of a transaction lasts until its deadline, which nothing moves
        if crate::transactions::of_lease(lock).is_some() {
            return Err(BaseError::invalid("tx.unsupported", "the lock of a transaction ends with it; its deadline is not moved"));
        }
        let ttl = ttl_of(ttl)?;
        let c = self.client().await?;
        let n = c
            .execute(
                "UPDATE lease SET expires_at = now() + make_interval(secs => $4) WHERE tenant_id=$1 AND id=$2 AND holder=$3 AND expires_at > now()",
                &[&ctx.tenant, &lock, &ctx.me(), &(ttl as f64)],
            )
            .await
            .map_err(db)?;
        if n == 0 {
            return Err(BaseError::not_found("lock.unknown", "no such lock (or it expired)").hint("take a new lock"));
        }
        Ok(c.query_one(&format!("SELECT {UTC} FROM lease WHERE tenant_id=$1 AND id=$2 LIMIT 1"), &[&ctx.tenant, &lock])
            .await
            .map_err(db)?
            .get(0))
    }

    /// Release a lock the caller holds, or break someone else's (`force`): that needs the right to
    /// grant rights in the room of every locked object, and is recorded.
    pub async fn release_lock(&self, ctx: &Ctx, lock: &str, force: bool) -> Result<()> {
        self.release_objects(ctx, lock, force, None).await.map(|_| ())
    }

    /// Release some objects of a lock the caller holds (all with `ids = None`); the others stay
    /// locked. Returns the number of objects still locked.
    pub async fn release_objects(&self, ctx: &Ctx, lock: &str, force: bool, ids: Option<&[Uuid]>) -> Result<i64> {
        let c = self.client().await?;
        let tx: &tokio_postgres::Client = &c;
        tx.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
        let res = self.release_in(tx, ctx, lock, force, ids).await;
        match &res {
            Ok(_) => {
                tx.batch_execute("COMMIT").await.map_err(db)?;
                // a lock of a transaction released or broken (even in part): the transaction can
                // no longer keep its pending versions apart and is aborted
                if let Some(t) = crate::transactions::of_lease(lock) {
                    self.lock_broken(ctx, t).await?;
                }
            }
            Err(_) => {
                let _ = tx.batch_execute("ROLLBACK").await;
            }
        }
        res
    }

    async fn release_in(&self, tx: &tokio_postgres::Client, ctx: &Ctx, lock: &str, force: bool, ids: Option<&[Uuid]>) -> Result<i64> {
        // the lease rows stay locked until the end: a parallel refresh or order waits; an expired
        // lock is no longer in force and counts as unknown
        let rows = tx
            .query(
                "SELECT object_id, holder FROM lease WHERE tenant_id=$1 AND id=$2 AND expires_at > now() ORDER BY object_id FOR UPDATE",
                &[&ctx.tenant, &lock],
            )
            .await
            .map_err(db)?;
        let Some(first) = rows.first() else {
            return Err(BaseError::not_found("lock.unknown", "no such lock (or it expired)"));
        };
        let holder: Uuid = first.get(1);
        let mut broke: Option<i64> = None;
        if holder != ctx.me() {
            if !force {
                return Err(BaseError::not_found("lock.unknown", "no such lock (or it expired)")
                    .hint("only its holder releases a lock; others may break it with `?break=true`"));
            }
            // an agent a person invited never breaks a lock, whatever the person may do
            if ctx.delegated.is_some() {
                return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
            }
            for r in &rows {
                let oid: Uuid = r.get(0);
                let path = state_of(tx, ctx.tenant, oid, None)
                    .await?
                    .map(|s| s.places)
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| vec![vec![ctx.root]]);
                if !ctx.subject.may(Art::Grant, ANY, &path) {
                    return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
                }
            }
            // the break is a transaction of its own with a line in the audit trail (so it is in
            // the history like every change)
            let txn: i64 = tx.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0);
            tx.execute("INSERT INTO txn (tenant_id, id, account, function) VALUES ($1, $2, $3, 'break')", &[&ctx.tenant, &txn, &ctx.me()])
                .await
                .map_err(db)?;
            let target = format!("{lock} {holder}");
            tx.execute(
                "INSERT INTO txn_audit (tenant_id, txn, seq, depth, identity, action, target) VALUES ($1,$2,1,0,$3,'break',$4)",
                &[&ctx.tenant, &txn, &ctx.me(), &target],
            )
            .await
            .map_err(db)?;
            broke = Some(txn);
        }
        let left = self.release_rows(tx, ctx, lock, &rows, ids).await?;
        // numbered last, right before the commit (as every writing transaction)
        if let Some(txn) = broke {
            crate::session::commit_seq(tx, ctx.tenant, txn).await?;
        }
        Ok(left)
    }

    async fn release_rows(
        &self,
        tx: &tokio_postgres::Client,
        ctx: &Ctx,
        lock: &str,
        rows: &[tokio_postgres::Row],
        ids: Option<&[Uuid]>,
    ) -> Result<i64> {
        match ids {
            None => {
                tx.execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &lock]).await.map_err(db)?;
                Ok(0)
            }
            Some(ids) => {
                let held: std::collections::BTreeSet<Uuid> = rows.iter().map(|r| r.get(0)).collect();
                if let Some(x) = ids.iter().find(|i| !held.contains(i)) {
                    return Err(BaseError::invalid("lock.not_in_lock", "the object is not part of this lock")
                        .with("id", x.to_string())
                        .with("lock", lock));
                }
                tx.execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2 AND object_id = ANY($3)", &[&ctx.tenant, &lock, &ids])
                    .await
                    .map_err(db)?;
                // the parts that came with a released object go with it, unless another object
                // still held in this lock has them as parts too (parts do not count against the
                // limit, so none may stay behind)
                let wholes: Vec<Uuid> = tx
                    .query("SELECT object_id FROM lease WHERE tenant_id=$1 AND id=$2 AND NOT part", &[&ctx.tenant, &lock])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect();
                let mut keep: std::collections::BTreeSet<Uuid> = std::collections::BTreeSet::new();
                for w in &wholes {
                    keep.extend(self.lock_closure(tx, ctx.tenant, *w).await?);
                }
                let keep: Vec<Uuid> = keep.into_iter().collect();
                tx.execute(
                    "DELETE FROM lease WHERE tenant_id=$1 AND id=$2 AND part AND NOT (object_id = ANY($3))",
                    &[&ctx.tenant, &lock, &keep],
                )
                .await
                .map_err(db)?;
                let left: i64 = tx
                    .query_one("SELECT count(*) FROM lease WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &lock])
                    .await
                    .map_err(db)?
                    .get(0);
                Ok(left)
            }
        }
    }
}

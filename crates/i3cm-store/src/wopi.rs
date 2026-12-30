//! WOPI (Web Application Open Platform Interface): an online office edits the content of an
//! object through a session pass. The pass has no rights of its own: every call checks the
//! current rights of the account it was issued to. A WOPI lock is a lease with `scope =
//! content` and the office's lock id; any edit pass of the same object with the matching lock id
//! and the current right to write may use it (co-editing). A regular save writes one version
//! through an order (content hooks run); an autosave goes to one buffer per object. When a lock
//! ends (Unlock, or its lease expires), a buffer written under it that differs from the stored
//! content becomes a new version, as the manual adopt does: an office that saves only by autosave
//! (Collabora after an idle save, closing without changes since) loses nothing.

use crate::{Ctx, Op, Order, Store, db};
use i3cm_core::catalog::Art;
use i3cm_core::{BaseError, Result};
use sha2::Digest;
use uuid::Uuid;

/// Validity of a session pass.
pub const PASS_TTL_SECS: i64 = 10 * 3600;
/// Validity of a WOPI lock (WOPI: 30 minutes, refreshed by the office).
pub const LOCK_TTL_SECS: f64 = 30.0 * 60.0;
/// Largest file an office may save (also the autosave buffer).
pub const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Longest lock id (WOPI with `SupportsExtendedLockLength`).
pub const MAX_LOCK_ID: usize = 1024;
/// How long an autosave buffer stays after its last write (it stays at least while its lock runs).
pub const BUFFER_DAYS: f64 = 7.0;

/// How long after its end an expired pass still keeps a regular save apart as a save conflict
/// (then the kernel forgets it and its token is unknown).
pub const EXPIRED_PASS_DAYS: i64 = 1;

/// A session pass as resolved from its token.
#[derive(Debug, Clone, Default)]
pub struct Pass {
    pub tenant: Uuid,
    pub account: Uuid,
    pub object: Uuid,
    /// `view` or `edit`.
    pub mode: String,
    /// The pass's public id (a save conflict names it as its session; the token stays secret).
    pub id: Uuid,
    /// The object's version when the pass was issued, moved by each save of the pass; empty for
    /// passes issued before it was recorded.
    pub version_at_open: Option<i64>,
    /// Display name, file name and media type of the object when the pass was issued.
    pub name: Option<String>,
    pub filename: Option<String>,
    pub media_type: Option<String>,
}

/// What a lock call found.
#[derive(Debug)]
pub enum LockResult {
    /// Done; the current lock id afterwards (empty when unlocked).
    Ok,
    /// The file is locked with another id (empty: locked by a lock of the API, or not locked at
    /// all where a lock was required).
    Conflict(String),
}

/// What a save found.
#[derive(Debug)]
pub enum PutResult {
    /// Saved (or nothing changed); the version of the object afterwards.
    Saved(i64),
    Conflict(String),
    /// The file changed after the state the office saw (WOPI 409 with status 1010).
    Stale,
}

/// Information for CheckFileInfo.
#[derive(Debug)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub version: i64,
    pub owner: Option<Uuid>,
    pub may_write: bool,
    /// UTC time of the current content (ISO 8601), compared with the office's timestamp.
    pub modified: String,
}

/// The autosave buffer of an object.
#[derive(Debug)]
pub struct Buffer {
    pub sha256: String,
    pub size: u64,
    pub media_type: String,
    pub updated: String,
    /// Whether the WOPI lock it belongs to still runs.
    pub locked: bool,
}

pub fn token_hash(t: &str) -> String {
    hex::encode(sha2::Sha256::digest(t.as_bytes()))
}

/// A lock id: visible ASCII (and space), at most [`MAX_LOCK_ID`] characters.
pub fn check_lock_id(l: &str) -> Result<()> {
    if l.is_empty() || l.len() > MAX_LOCK_ID || !l.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err(BaseError::invalid("wopi.bad_lock", "a WOPI lock id is 1 to 1024 visible ASCII characters")
            .with("max", MAX_LOCK_ID.to_string()));
    }
    Ok(())
}

const UTC_US: &str = "to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')";

fn has_content(s: &Store) -> impl Fn(&str) -> bool + '_ {
    move |t: &str| s.model.type_def(t).map(|d| d.content.is_some()).unwrap_or(false)
}

impl Store {
    /// Whether an office session on the object may edit: it is not frozen (its content never
    /// changes again, an edit pass would let the user type text that can never be saved) and the
    /// caller may write its content. False also for an object that is not found or has no
    /// content (the pass is refused later, as for a view); other errors are passed on.
    pub async fn wopi_editable(&self, ctx: &Ctx, id: Uuid) -> Result<bool> {
        let c = self.client().await?;
        self.wopi_editable_in(&**c, ctx, id).await
    }

    async fn wopi_editable_in<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
        if crate::read::frozen_version(c, ctx.tenant, id).await?.is_some() {
            return Ok(false);
        }
        let (t, path) = match self.type_with(c, ctx, id, has_content(self)).await {
            Ok((t, path, _)) => (t, path),
            Err(e) if e.error_id == "object.not_found" || e.error_id == "type.no_such_part" => return Ok(false),
            Err(e) => return Err(e),
        };
        self.may_obj(c, ctx, Art::Write, &t, &path, id).await
    }

    /// Only a person's own account opens an office session: an agent (one a person invited
    /// included), a drone and a module's carrier get `wopi.person_only` (403).
    pub async fn wopi_check_person(&self, ctx: &Ctx) -> Result<()> {
        let c = self.client().await?;
        self.wopi_person_in(&**c, ctx).await
    }

    async fn wopi_person_in<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx) -> Result<()> {
        if self.wopi_person(c, ctx.tenant, ctx.me()).await? && ctx.delegated.is_none() {
            return Ok(());
        }
        Err(person_only())
    }

    /// Whether `account` may hold an office session: a person's account, not a module's carrier.
    async fn wopi_person<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<bool> {
        Ok(!account.is_nil() && self.is_person_on(c, tenant, account).await? && !crate::credentials::is_carrier(c, tenant, account).await?)
    }

    /// End the office sessions of accounts that are not persons (agents, drones, modules'
    /// carriers, accounts of other types): at every start, as such an account never holds one.
    /// Returns how many it ended.
    pub async fn end_wopi_sessions_of_non_persons(&self) -> Result<u64> {
        let c = self.client().await?;
        self.end_wopi_sessions_of_non_persons_on(&**c).await
    }

    pub(crate) async fn end_wopi_sessions_of_non_persons_on<C: tokio_postgres::GenericClient>(&self, c: &C) -> Result<u64> {
        let persons = self.model.subtypes_closure("base:PersonAccount");
        let agents = self.model.subtypes_closure("base:AgentAccount");
        // an account without live types (deleted) is left to the sign-in, which refuses it
        c.execute(
            "DELETE FROM wopi_session w WHERE EXISTS (SELECT 1 FROM object_type y WHERE y.tenant_id=w.tenant_id AND y.object_id=w.account AND y.valid_to IS NULL AND y.deleted_at IS NULL) \
             AND (NOT EXISTS (SELECT 1 FROM object_type y WHERE y.tenant_id=w.tenant_id AND y.object_id=w.account AND y.valid_to IS NULL AND y.deleted_at IS NULL AND y.type_name = ANY($1)) \
                  OR EXISTS (SELECT 1 FROM object_type y WHERE y.tenant_id=w.tenant_id AND y.object_id=w.account AND y.valid_to IS NULL AND y.deleted_at IS NULL AND y.type_name = ANY($2)) \
                  OR EXISTS (SELECT 1 FROM module_carrier m WHERE m.tenant_id=w.tenant_id AND m.account=w.account))",
            &[&persons, &agents],
        )
        .await
        .map_err(db)
    }

    /// Open a session pass for an object: `view` needs the right to read its content, `edit`
    /// the right to write it. A frozen object, or a caller who may read the content but not
    /// write it, only gets a `view` pass, also when `edit` was asked for. Answers the token, its
    /// end (milliseconds since 1970, WOPI's `access_token_ttl`) and the mode of the pass.
    /// `name` is the object's display name as the caller sees it (kept with the pass, with the
    /// version, file name and media type of now, for a save conflict of the pass).
    pub async fn wopi_open(&self, ctx: &Ctx, id: Uuid, mode: &str, name: Option<&str>) -> Result<(String, i64, &'static str)> {
        if mode != "view" && mode != "edit" {
            return Err(BaseError::invalid("wopi.bad_mode", "the mode of a WOPI session is `view` or `edit`")
                .hint("pass {\"mode\": \"view\"} or {\"mode\": \"edit\"}"));
        }
        let c = self.client().await?;
        self.wopi_person_in(&**c, ctx).await?;
        // read first: an object the caller cannot read is unknown, before its parts or rights
        let (t, path, _) = self.type_seen(&**c, ctx, id, has_content(self)).await?;
        let mode: &'static str = if mode == "edit" && self.wopi_editable_in(&**c, ctx, id).await? { "edit" } else { "view" };
        if !self.may_obj(&**c, ctx, Art::Read, &t, &path, id).await? {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
        }
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|e| BaseError::internal(format!("random: {e}")))?;
        let token = hex::encode(raw);
        let row = c
            .query_one(
                "INSERT INTO wopi_session (tenant_id, hash, account, object_id, mode, expires_at, version_at_open, name, filename, media_type) \
                 SELECT $1,$2,$3,$4,$5, now() + make_interval(secs => $6), coalesce(o.last_txn, o.created_txn), $7, c.filename, c.media_type \
                 FROM object o LEFT JOIN content c ON c.tenant_id=o.tenant_id AND c.object_id=o.id AND c.valid_to IS NULL WHERE o.tenant_id=$1 AND o.id=$4 \
                 RETURNING (extract(epoch FROM expires_at) * 1000)::bigint",
                &[&ctx.tenant, &token_hash(&token), &ctx.me(), &id, &mode, &(PASS_TTL_SECS as f64), &name],
            )
            .await
            .map_err(db)?;
        // passes expired for longer than a save conflict may still name them are of no use
        let _ = c
            .execute("DELETE FROM wopi_session WHERE expires_at < now() - make_interval(days => $1)", &[&(EXPIRED_PASS_DAYS as i32)])
            .await;
        Ok((token, row.get(0), mode))
    }

    /// Resolve a session pass for object `id`: unknown, or for another object → unauthenticated
    /// (WOPI: 401); expired → `wopi.session_expired` (401).
    pub async fn wopi_pass(&self, token: &str, id: Uuid) -> Result<(Pass, Ctx)> {
        Ok(self.wopi_pass_or_expired(token, id, false).await?.0)
    }

    /// [`Store::wopi_pass`]; with `allow_expired` a pass that ended less than
    /// [`EXPIRED_PASS_DAYS`] ago is resolved too (its account must be active as for any call), and
    /// the answer says it expired: only to keep a regular save apart as a save conflict.
    pub async fn wopi_pass_or_expired(&self, token: &str, id: Uuid, allow_expired: bool) -> Result<((Pass, Ctx), bool)> {
        let mut expired = false;
        let c = self.client().await?;
        let unknown = || {
            BaseError::new(i3cm_core::ErrorKind::Unauthenticated, "wopi.bad_token", "unknown WOPI access token or a token for another file")
        };
        let r = c
            .query_opt(
                "SELECT tenant_id, account, object_id, mode, expires_at > now(), id, version_at_open, name, filename, media_type, \
                 expires_at > now() - make_interval(days => $2) FROM wopi_session WHERE hash=$1",
                &[&token_hash(token), &(EXPIRED_PASS_DAYS as i32)],
            )
            .await
            .map_err(db)?
            .ok_or_else(unknown)?;
        let pass = Pass {
            tenant: r.get(0),
            account: r.get(1),
            object: r.get(2),
            mode: r.get(3),
            id: r.get(5),
            version_at_open: r.get(6),
            name: r.get(7),
            filename: r.get(8),
            media_type: r.get(9),
        };
        if pass.object != id || !r.get::<_, bool>(10) {
            return Err(unknown());
        }
        if !r.get::<_, bool>(4) {
            if !allow_expired {
                return Err(session_expired());
            }
            expired = true;
        }
        // the account as it is now: deactivated accounts and withdrawn rights count at once
        if !self.account_active(&**c, pass.tenant, pass.account).await? {
            return Err(BaseError::new(i3cm_core::ErrorKind::Unauthenticated, "auth.account_inactive", "the account is deactivated"));
        }
        // only a person holds a pass (one of another account that the start missed is unknown)
        if !self.wopi_person(&**c, pass.tenant, pass.account).await? {
            return Err(unknown());
        }
        let ctx = self.ctx_on(&**c, pass.tenant, pass.account).await?;
        Ok(((pass, ctx), expired))
    }

    /// A save of the pass reached the object: the version the editor stands on moves with it.
    pub async fn wopi_pass_saved(&self, pass: &Pass, version: i64) -> Result<()> {
        let c = self.client().await?;
        c.execute("UPDATE wopi_session SET version_at_open=$3 WHERE tenant_id=$1 AND id=$2", &[&pass.tenant, &pass.id, &version])
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Whether the caller may `art` the content of object `id`; `object.not_found` for an object
    /// the caller cannot read ([`Store::type_seen`]), `type.no_such_part` for one without content.
    async fn may_content<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid, art: Art) -> Result<bool> {
        let (t, path, _) = self.type_seen(c, ctx, id, has_content(self)).await?;
        self.may_obj(c, ctx, art, &t, &path, id).await
    }

    /// CheckFileInfo: needs the right to read the content now.
    pub async fn wopi_info(&self, ctx: &Ctx, pass: &Pass) -> Result<FileInfo> {
        let c = self.client().await?;
        let id = pass.object;
        if !self.may_content(&**c, ctx, id, Art::Read).await? {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
        }
        let may_write = pass.mode == "edit"
            && self.may_content(&**c, ctx, id, Art::Write).await?
            && crate::read::frozen_version(&**c, ctx.tenant, id).await?.is_none();
        let o = c
            .query_one("SELECT created_by, coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &id])
            .await
            .map_err(db)?;
        let r = c
            .query_opt(
                &format!(
                    "SELECT c.filename, c.size, (SELECT {UTC_US} FROM txn t WHERE t.tenant_id=c.tenant_id AND t.id=c.valid_from) FROM content c \
                     WHERE c.tenant_id=$1 AND c.object_id=$2 AND c.valid_to IS NULL"
                ),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?;
        let (name, size, modified) = match r {
            Some(r) => (
                r.get::<_, Option<String>>(0).unwrap_or_else(|| id.to_string()),
                r.get::<_, i64>(1) as u64,
                r.get::<_, Option<String>>(2).unwrap_or_default(),
            ),
            None => (id.to_string(), 0, String::new()),
        };
        Ok(FileInfo { name, size, version: o.get(1), owner: o.get(0), may_write, modified })
    }

    /// The running WOPI lock of an object: (lease id, lock id).
    async fn wopi_lease_of<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<(String, String)>> {
        Ok(c
            .query_opt("SELECT id, wopi_lock_id FROM lease WHERE tenant_id=$1 AND object_id=$2 AND scope='content' AND wopi_lock_id IS NOT NULL AND expires_at > now() LIMIT 1", &[&tenant, &id])
            .await
            .map_err(db)?
            .map(|r| (r.get(0), r.get(1))))
    }

    /// Calls that change locks or content: an edit pass, an object that is not frozen and the
    /// right to write now. An edit pass issued before the object was frozen is refused like a
    /// view pass, so the office never buffers text that can never be stored.
    async fn wopi_may_write<C: tokio_postgres::GenericClient>(&self, c: &C, ctx: &Ctx, pass: &Pass) -> Result<()> {
        if pass.mode != "edit" {
            return Err(BaseError::new(i3cm_core::ErrorKind::Unauthenticated, "wopi.view_only", "the WOPI session was opened for viewing")
                .hint("open the document for editing (mode `edit`)"));
        }
        if crate::read::frozen_version(c, ctx.tenant, pass.object).await?.is_some() {
            return Err(BaseError::new(
                i3cm_core::ErrorKind::Unauthenticated,
                "wopi.view_only",
                "the object is frozen; the office may only view it",
            )
            .hint("open the document again; a frozen document opens for viewing"));
        }
        if !self.may_content(c, ctx, pass.object, Art::Write).await? {
            // a protected room takes the right to write: told as `room.protected`
            let e = BaseError::not_found("rights.denied", "not allowed or not found").with("art", "write");
            return Err(crate::order::protected_refusal(e, ctx.subject.take_protect_hit()));
        }
        Ok(())
    }

    /// Whether the pass may write now (before the body of a save is read).
    pub async fn wopi_check_write(&self, ctx: &Ctx, pass: &Pass) -> Result<()> {
        let c = self.client().await?;
        self.wopi_may_write(&**c, ctx, pass).await
    }

    /// GetLock: the current lock id ("" when not locked by WOPI).
    pub async fn wopi_get_lock(&self, ctx: &Ctx, pass: &Pass) -> Result<String> {
        let c = self.client().await?;
        if !self.may_content(&**c, ctx, pass.object, Art::Read).await? {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
        }
        Ok(self.wopi_lease_of(&**c, ctx.tenant, pass.object).await?.map(|(_, l)| l).unwrap_or_default())
    }

    /// Lock the object and its parts in id order (fixpoint: a part added while waiting is
    /// locked too). Answers the closure.
    async fn wopi_lock_rows(&self, tx: &tokio_postgres::Transaction<'_>, tenant: Uuid, id: Uuid) -> Result<Vec<Uuid>> {
        let mut held: Vec<Uuid> = vec![];
        loop {
            let mut all = self.lock_closure(tx, tenant, id).await?;
            all.sort();
            if all.iter().all(|x| held.contains(x)) {
                return Ok(all);
            }
            tx.query("SELECT 1 FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE", &[&tenant, &all])
                .await
                .map_err(db)?;
            held = all;
        }
    }

    /// Lock (with `old`: UnlockAndRelock), atomically under the row locks of the object and its
    /// parts. The lock covers the parts (they are deleted or moved with the whole). A relock
    /// gets a new lease id, so a save still carrying the old lock fails.
    pub async fn wopi_lock(&self, ctx: &Ctx, pass: &Pass, lock: &str, old: Option<&str>) -> Result<LockResult> {
        check_lock_id(lock)?;
        if let Some(o) = old {
            check_lock_id(o)?;
        }
        let mut c = self.client().await?;
        self.wopi_may_write(&**c, ctx, pass).await?;
        let tx = c.transaction().await.map_err(db)?;
        let id = pass.object;
        // the object rows serialize all lock calls (lock order: objects, then leases)
        let all = self.wopi_lock_rows(&tx, ctx.tenant, id).await?;
        // frozen since the check above (freezing takes the same rows): no lock on it
        if crate::read::frozen_version(&*tx, ctx.tenant, id).await?.is_some() {
            return Err(BaseError::new(
                i3cm_core::ErrorKind::Unauthenticated,
                "wopi.view_only",
                "the object is frozen; the office may only view it",
            )
            .hint("open the document again; a frozen document opens for viewing"));
        }
        // a lock of the API on the object or a part (scope `all`) refuses WOPI; a delete lock
        // keeps only others from deleting
        if tx
            .query_opt("SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id = ANY($2) AND scope='all' AND mode <> 'delete' AND expires_at > now() LIMIT 1", &[&ctx.tenant, &all])
            .await
            .map_err(db)?
            .is_some()
        {
            return Ok(LockResult::Conflict(String::new()));
        }
        let cur = self.wopi_lease_of(&*tx, ctx.tenant, id).await?;
        // a part already locked by another office session
        let other = tx
            .query_opt(
                "SELECT coalesce(wopi_lock_id,'') FROM lease WHERE tenant_id=$1 AND object_id = ANY($2) AND scope='content' AND expires_at > now() AND id <> $3 LIMIT 1",
                &[&ctx.tenant, &all, &cur.as_ref().map(|(l, _)| l.clone()).unwrap_or_default()],
            )
            .await
            .map_err(db)?;
        if let Some(r) = other {
            return Ok(LockResult::Conflict(r.get(0)));
        }
        let res = match (cur, old) {
            // Lock on an unlocked file: one lease id over the object and its parts; only the
            // locked object carries the lock id (a part is guarded, it holds no lock of its own)
            (None, None) => {
                let lid = format!("wopi-{}", Uuid::new_v4());
                for o in &all {
                    let lock_id: Option<&str> = (*o == id).then_some(lock);
                    tx.execute(
                        "INSERT INTO lease (tenant_id, id, object_id, mode, holder, expires_at, scope, wopi_lock_id, part) VALUES ($1,$2,$3,'write',$4, now() + make_interval(secs => $5),'content',$6,$7)",
                        &[&ctx.tenant, &lid, o, &ctx.me(), &LOCK_TTL_SECS, &lock_id, &(*o != id)],
                    )
                    .await
                    .map_err(db)?;
                }
                // a buffer of an earlier, ended lock stays for retrieval; the new lock starts clean
                LockResult::Ok
            }
            (None, Some(_)) => LockResult::Conflict(String::new()),
            // Lock again with the same id: refresh
            (Some((lid, cur)), None) if cur == lock => {
                tx.execute(
                    "UPDATE lease SET expires_at = now() + make_interval(secs => $3) WHERE tenant_id=$1 AND id=$2",
                    &[&ctx.tenant, &lid, &LOCK_TTL_SECS],
                )
                .await
                .map_err(db)?;
                LockResult::Ok
            }
            // UnlockAndRelock: new lock id and new lease id; the buffer follows the lease
            (Some((lid, cur)), Some(o)) if cur == o => {
                let new_lid = format!("wopi-{}", Uuid::new_v4());
                tx.execute(
                    "UPDATE lease SET id=$3, wopi_lock_id = CASE WHEN object_id=$6 THEN $4 END, expires_at = now() + make_interval(secs => $5) WHERE tenant_id=$1 AND id=$2",
                    &[&ctx.tenant, &lid, &new_lid, &lock, &LOCK_TTL_SECS, &id],
                )
                .await
                .map_err(db)?;
                tx.execute("UPDATE wopi_buffer SET lease_id=$3 WHERE tenant_id=$1 AND lease_id=$2", &[&ctx.tenant, &lid, &new_lid])
                    .await
                    .map_err(db)?;
                LockResult::Ok
            }
            (Some((_, cur)), _) => LockResult::Conflict(cur),
        };
        tx.commit().await.map_err(db)?;
        Ok(res)
    }

    /// Unlock or RefreshLock with the current lock id. Before an Unlock ends the lease, the
    /// buffer written under it becomes a version ([`Store::wopi_adopt_lease_buffer`]); when that
    /// fails (rights, hooks), the lock still ends and the buffer stays for the manual adopt.
    pub async fn wopi_unlock(&self, ctx: &Ctx, pass: &Pass, lock: &str, refresh: bool) -> Result<LockResult> {
        check_lock_id(lock)?;
        if !refresh {
            let lease = {
                let c = self.client().await?;
                self.wopi_may_write(&**c, ctx, pass).await?;
                self.wopi_lease_of(&**c, ctx.tenant, pass.object).await?
            };
            if let Some((lid, cur)) = lease
                && cur == lock
            {
                // a save or autosave between reading the buffer and writing it makes the first try
                // give way; one more try takes what is in the buffer now
                let mut tries = 0;
                loop {
                    tries += 1;
                    match self.adopt_lease_buffer(ctx.tenant, pass.object, &lid, Some(ctx)).await {
                        Ok(Adopted::Overtaken) if tries < 2 => continue,
                        Ok(Adopted::Overtaken) => {
                            tracing::debug!(object = %pass.object, "the autosave was overtaken twice at unlock; it stays in the buffer");
                            break;
                        }
                        Ok(_) => break,
                        Err(e) => {
                            warn_adopt_failed(
                                pass.object,
                                &e,
                                "the office's autosave was not taken as a version at unlock; it stays in the buffer",
                            );
                            break;
                        }
                    }
                }
            }
        }
        let mut c = self.client().await?;
        self.wopi_may_write(&**c, ctx, pass).await?;
        let tx = c.transaction().await.map_err(db)?;
        let id = pass.object;
        // the same row locks as Lock (object and parts in id order)
        self.wopi_lock_rows(&tx, ctx.tenant, id).await?;
        let res = match self.wopi_lease_of(&*tx, ctx.tenant, id).await? {
            Some((lid, cur)) if cur == lock => {
                if refresh {
                    tx.execute(
                        "UPDATE lease SET expires_at = now() + make_interval(secs => $3) WHERE tenant_id=$1 AND id=$2",
                        &[&ctx.tenant, &lid, &LOCK_TTL_SECS],
                    )
                    .await
                    .map_err(db)?;
                } else {
                    tx.execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &lid]).await.map_err(db)?;
                }
                LockResult::Ok
            }
            Some((_, cur)) => LockResult::Conflict(cur),
            None => LockResult::Conflict(String::new()),
        };
        tx.commit().await.map_err(db)?;
        Ok(res)
    }

    /// PutFile. A regular save (`autosave = false`) writes one version through an order with the
    /// WOPI lock presented, so content hooks run; unchanged bytes write nothing. An autosave only
    /// replaces the object's buffer. Without a WOPI lock only an empty file may be written.
    /// `expect` is the object version the caller checked the office's timestamp against: the
    /// order refuses a save when the object changed since (no lost update between check and
    /// write). The lock is checked again inside the writing transaction.
    pub async fn wopi_put(
        &self,
        ctx: &Ctx,
        pass: &Pass,
        lock: Option<&str>,
        data: &[u8],
        autosave: bool,
        expect: Option<i64>,
    ) -> Result<PutResult> {
        if data.len() as u64 > MAX_FILE_BYTES {
            return Err(file_too_large());
        }
        if let Some(l) = lock {
            check_lock_id(l)?;
        }
        let id = pass.object;
        let (lease, media, filename, cur_sha, start, version) = {
            let c = self.client().await?;
            self.wopi_may_write(&**c, ctx, pass).await?;
            // the version before the content: a save committed in between leaves the content read
            // newer than the version, and the write expecting it is refused
            let r = c
                .query_one("SELECT now(), coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &id])
                .await
                .map_err(db)?;
            let (start, version): (std::time::SystemTime, i64) = (r.get(0), r.get(1));
            let cur = c
                .query_opt(
                    "SELECT sha256, media_type, filename, size FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                    &[&ctx.tenant, &id],
                )
                .await
                .map_err(db)?;
            let lease = self.wopi_lease_of(&**c, ctx.tenant, id).await?;
            match (&lease, lock) {
                (Some((_, l)), Some(given)) if l == given => {}
                (Some((_, l)), _) => return Ok(PutResult::Conflict(l.clone())),
                // not locked: only an empty (or missing) file may be written
                (None, _) if cur.as_ref().is_some_and(|r| r.get::<_, i64>(3) > 0) => return Ok(PutResult::Conflict(String::new())),
                (None, _) => {}
            }
            let (media, filename, sha) = match &cur {
                Some(r) => (r.get::<_, String>(1), r.get::<_, Option<String>>(2), Some(r.get::<_, String>(0))),
                None => ("application/octet-stream".to_string(), None, None),
            };
            (lease.map(|(lid, _)| lid), media, filename, sha, start, version)
        };
        // without a lock the file was empty when checked: the write expects that state (a
        // parallel write in between makes the order refuse it)
        let expect = if lease.is_none() { Some(expect.unwrap_or(version)) } else { expect };
        let sha = hex::encode(sha2::Sha256::digest(data));
        if autosave {
            let (Some(lid), Some(l)) = (lease, lock) else {
                return Err(BaseError::conflict("wopi.not_locked", "an autosave needs a WOPI lock"));
            };
            return match self.wopi_buffer_put(ctx, pass, &lid, l, data, &media).await? {
                Some(cur) => Ok(PutResult::Conflict(cur)),
                None => Ok(PutResult::Saved(self.object_version(ctx, id).await?)),
            };
        }
        if cur_sha.as_deref() != Some(sha.as_str()) {
            let (sha, staged) = match self.files_opt() {
                // the file store writes without holding a database connection
                Some(fs) => {
                    let (st, sha) = fs.stage_bytes(data).await?;
                    (sha, st)
                }
                None => {
                    let c = self.client().await?;
                    self.stage_bytes(&**c, data).await?
                }
            };
            let op = Op::SetContent {
                id: id.to_string(),
                sha256: sha,
                media_type: media.clone(),
                size: data.len() as i64,
                filename: filename.clone(),
                staged: staged.clone(),
            };
            let mut c = ctx.clone();
            c.order.wopi = lease.clone();
            let mut order = Order { dry_run: false, ops: vec![op], ..Default::default() };
            if let Some(v) = expect {
                order.expect.insert(id.to_string(), v);
            }
            let res = self.execute(&mut c, &order).await;
            if res.is_err()
                && let (Some(st), Some(fs)) = (staged, self.files_opt())
            {
                fs.remove_staging(&st);
            }
            match res {
                Ok(_) => {}
                Err(e) if e.error_id == "version.changed" => return Ok(PutResult::Stale),
                Err(e) if e.error_id == "lock.held" || e.error_id == "wopi.not_locked" => {
                    let c = self.client().await?;
                    return Ok(PutResult::Conflict(self.wopi_lease_of(&**c, ctx.tenant, id).await?.map(|(_, l)| l).unwrap_or_default()));
                }
                Err(e) => return Err(e),
            }
        }
        // a regular save makes the buffer obsolete: only a buffer written before this save. With
        // unchanged bytes nothing was written, so lock and version are checked here under the
        // object's row lock before the buffer goes
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let now: i64 = tx
            .query_one("SELECT coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .get(0);
        if cur_sha.as_deref() == Some(sha.as_str()) {
            if let (Some(lid), Some(l)) = (&lease, lock) {
                let live = tx
                    .query_opt(
                        "SELECT 1 FROM lease WHERE tenant_id=$1 AND id=$2 AND object_id=$3 AND wopi_lock_id=$4 AND expires_at > now()",
                        &[&ctx.tenant, lid, &id, &l],
                    )
                    .await
                    .map_err(db)?
                    .is_some();
                if !live {
                    let cur = self.wopi_lease_of(&*tx, ctx.tenant, id).await?.map(|(_, l)| l).unwrap_or_default();
                    return Ok(PutResult::Conflict(cur));
                }
            }
            if lease.is_none()
                && tx
                    .query_opt("SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id=$2 AND scope IN ('all','content') AND mode <> 'delete' AND expires_at > now() LIMIT 1", &[&ctx.tenant, &id])
                    .await
                    .map_err(db)?
                    .is_some()
            {
                // an empty file guarded by an API lock or by the office lock of its whole
                return Ok(PutResult::Conflict(String::new()));
            }
            if expect.is_some_and(|v| v != now) {
                return Ok(PutResult::Stale);
            }
        }
        tx.execute("DELETE FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2 AND updated_at <= $3", &[&ctx.tenant, &id, &start])
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(PutResult::Saved(self.object_version(ctx, id).await?))
    }

    async fn object_version(&self, ctx: &Ctx, id: Uuid) -> Result<i64> {
        let c = self.client().await?;
        Ok(c.query_one("SELECT coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .get(0))
    }

    /// Replace the object's autosave buffer. The bytes are staged first (no database connection
    /// held for the file store), then, under the object's row lock, the lease is checked again
    /// with the presented lock id. In the file store the blob is in place before the row
    /// commits. Answers the current lock id when the lock no longer matches.
    async fn wopi_buffer_put(&self, ctx: &Ctx, pass: &Pass, lease: &str, lock: &str, data: &[u8], media: &str) -> Result<Option<String>> {
        let id = pass.object;
        let (sha, staged) = match self.files_opt() {
            Some(fs) => {
                let (st, sha) = fs.stage_bytes(data).await?;
                (sha, st)
            }
            None => {
                let c = self.client().await?;
                self.stage_bytes(&**c, data).await?
            }
        };
        let cleanup = |st: &Option<String>| {
            if let (Some(st), Some(fs)) = (st, self.files_opt()) {
                fs.remove_staging(st);
            }
        };
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        tx.query_one("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &id]).await.map_err(db)?;
        // frozen meanwhile: no buffer that could never become a version
        if crate::read::frozen_version(&*tx, ctx.tenant, id).await?.is_some() {
            cleanup(&staged);
            return Err(BaseError::new(
                i3cm_core::ErrorKind::Unauthenticated,
                "wopi.view_only",
                "the object is frozen; the office may only view it",
            )
            .hint("open the document again; a frozen document opens for viewing"));
        }
        let ok = tx
            .query_opt(
                "SELECT 1 FROM lease WHERE tenant_id=$1 AND id=$2 AND object_id=$3 AND scope='content' AND wopi_lock_id=$4 AND expires_at > now()",
                &[&ctx.tenant, &lease, &id, &lock],
            )
            .await
            .map_err(db)?
            .is_some();
        if !ok {
            cleanup(&staged);
            return Ok(Some(self.wopi_lease_of(&*tx, ctx.tenant, id).await?.map(|(_, l)| l).unwrap_or_default()));
        }
        // the row counts in the tenant's blob and holds it; the file follows under that lock
        tx.execute(
            "INSERT INTO wopi_buffer (tenant_id, object_id, sha256, size, media_type, lease_id, account, updated_at, session) VALUES ($1,$2,$3,$4,$5,$6,$7, now(), $8) \
             ON CONFLICT (tenant_id, object_id) DO UPDATE SET sha256=EXCLUDED.sha256, size=EXCLUDED.size, media_type=EXCLUDED.media_type, lease_id=EXCLUDED.lease_id, account=EXCLUDED.account, updated_at=now(), session=EXCLUDED.session",
            &[&ctx.tenant, &id, &sha, &(data.len() as i64), &media, &lease, &ctx.me(), &pass.id],
        )
        .await
        .map_err(db)?;
        let src = match (&staged, self.files_opt()) {
            (Some(st), Some(fs)) => Some(fs.root().join("staging").join(st).join("data")),
            _ => None,
        };
        if let Err(e) = self.ensure_blob(ctx.tenant, &sha, data.len() as i64, src.as_deref()) {
            cleanup(&staged);
            return Err(e);
        }
        let done = tx.commit().await.map_err(db);
        // the blob is in place; the staging directory is not needed any more
        cleanup(&staged);
        done?;
        Ok(None)
    }

    /// The autosave buffer of an object (right to write the content). Buffers of locks that
    /// ended more than [`BUFFER_DAYS`] ago are gone.
    pub async fn wopi_buffer(&self, ctx: &Ctx, id: Uuid) -> Result<(Buffer, crate::uploads::ContentBody)> {
        let c = self.client().await?;
        self.may_write_part(&**c, ctx, id, has_content(self)).await?;
        let r = c
            .query_opt(
                &format!(
                    "SELECT b.sha256, b.size, b.media_type, to_char(b.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
                     EXISTS (SELECT 1 FROM lease l WHERE l.tenant_id=b.tenant_id AND l.id=b.lease_id AND l.expires_at > now()) \
                     FROM wopi_buffer b WHERE b.tenant_id=$1 AND b.object_id=$2 AND {}",
                    live_buffer("b")
                ),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("wopi.no_buffer", "the object has no autosave buffer"))?;
        let b = Buffer { sha256: r.get(0), size: r.get::<_, i64>(1) as u64, media_type: r.get(2), updated: r.get(3), locked: r.get(4) };
        let body = self.body_of(&**c, ctx.tenant, &b.sha256, b.size).await?;
        Ok((b, body))
    }

    /// Take the buffer as the new version (an order: rights, locks and hooks as for any save).
    pub async fn wopi_adopt_buffer(&self, ctx: &Ctx, id: Uuid) -> Result<i64> {
        let (b, _) = self.wopi_buffer(ctx, id).await?;
        let filename: Option<String> = {
            let c = self.client().await?;
            c.query_opt("SELECT filename FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&ctx.tenant, &id])
                .await
                .map_err(db)?
                .and_then(|r| r.get(0))
        };
        let op = Op::SetContent {
            id: id.to_string(),
            sha256: b.sha256.clone(),
            media_type: b.media_type.clone(),
            size: b.size as i64,
            filename,
            staged: None,
        };
        let mut c = ctx.clone();
        let sha = b.sha256.clone();
        let res = self.execute(&mut c, &Order { dry_run: false, ops: vec![op], ..Default::default() }).await?;
        let cl = self.client().await?;
        // only the buffer that was adopted (an autosave in between stays)
        cl.execute("DELETE FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2 AND sha256=$3", &[&ctx.tenant, &id, &sha])
            .await
            .map_err(db)?;
        Ok(res.txn)
    }

    /// Take the buffer written under the lease `lease` as a new version when it differs from the
    /// stored content (the end of that lock). The version is the buffer writer's when that account
    /// is active and may still write the content; otherwise, at Unlock, the unlocking caller's
    /// (`ctx`); at expiry (`ctx` none) the buffer then stays. The write is one order that, under
    /// the object's row lock (the lock of saves, autosaves and Lock), checks the buffer is still
    /// this one, the version unchanged since it was read and, at expiry, no lock running; else
    /// nothing is taken (`None`), the concurrent save or lock wins.
    pub async fn wopi_adopt_lease_buffer(&self, tenant: Uuid, id: Uuid, lease: &str, ctx: Option<&Ctx>) -> Result<Option<i64>> {
        Ok(match self.adopt_lease_buffer(tenant, id, lease, ctx).await? {
            Adopted::Taken(t) => Some(t),
            Adopted::Nothing | Adopted::Overtaken => None,
        })
    }

    async fn adopt_lease_buffer(&self, tenant: Uuid, id: Uuid, lease: &str, ctx: Option<&Ctx>) -> Result<Adopted> {
        let (sha, size, media, writer, filename, version) = {
            let c = self.client().await?;
            let Some(b) = c
                .query_opt(
                    "SELECT sha256, size, media_type, account FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2 AND lease_id=$3",
                    &[&tenant, &id, &lease],
                )
                .await
                .map_err(db)?
            else {
                return Ok(Adopted::Nothing);
            };
            let (sha, size, media, writer): (String, i64, String, Uuid) = (b.get(0), b.get(1), b.get(2), b.get(3));
            // the version before the content (see `wopi_put`)
            let version: i64 = c
                .query_one("SELECT coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id])
                .await
                .map_err(db)?
                .get(0);
            let cur = c
                .query_opt("SELECT sha256, filename FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&tenant, &id])
                .await
                .map_err(db)?;
            if cur.as_ref().is_some_and(|r| r.get::<_, String>(0) == sha) {
                // already the stored content: the buffer goes, under the object's row lock
                drop(c);
                let mut cl = self.client().await?;
                let tx = cl.transaction().await.map_err(db)?;
                tx.query_one("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &id]).await.map_err(db)?;
                tx.execute(
                    "DELETE FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2 AND lease_id=$3 AND sha256=$4",
                    &[&tenant, &id, &lease, &sha],
                )
                .await
                .map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(Adopted::Nothing);
            }
            (sha, size, media, writer, cur.and_then(|r| r.get::<_, Option<String>>(1)), version)
        };
        // the author: the buffer's writer if still active and allowed to write, else the caller
        let by_writer = {
            let c = self.client().await?;
            if self.account_active(&**c, tenant, writer).await? {
                let w = self.ctx_on(&**c, tenant, writer).await?;
                self.may_write_part(&**c, &w, id, has_content(self)).await.ok().map(|_| w)
            } else {
                None
            }
        };
        let mut c = match (by_writer, ctx) {
            (Some(w), _) => w,
            (None, Some(ctx)) => ctx.clone(),
            (None, None) => {
                return Err(BaseError::conflict(
                    "wopi.writer_gone",
                    "the account that wrote the buffer is deactivated or may no longer write the file",
                ));
            }
        };
        // at Unlock the lease still runs and is presented; at expiry none may run
        c.order.wopi = ctx.map(|_| lease.to_string());
        c.order.expect.insert(id, version);
        c.order.wopi_adopt = Some((id, lease.to_string(), sha.clone()));
        let op = Op::SetContent { id: id.to_string(), sha256: sha, media_type: media, size, filename, staged: None };
        match self.execute(&mut c, &Order { dry_run: false, ops: vec![op], ..Default::default() }).await {
            Ok(res) => Ok(Adopted::Taken(res.txn)),
            // a save or an autosave came first: what the buffer holds now may still be worth taking
            Err(e) if matches!(e.error_id.as_str(), "wopi.buffer_gone" | "version.changed") => Ok(Adopted::Overtaken),
            // a lock came first: nothing to take
            Err(e) if matches!(e.error_id.as_str(), "lock.held" | "wopi.not_locked") => Ok(Adopted::Nothing),
            Err(e) => Err(e),
        }
    }

    /// Buffers of WOPI locks whose lease expired (the office went away without Unlock): taken as
    /// versions as at Unlock, by the account that wrote them. Expired leases stay an hour before
    /// they are removed, so a sweep every minute sees each. Tenants not synced to this
    /// container's catalog are left for a later sweep. Answers the number of versions.
    pub async fn wopi_adopt_expired(&self) -> Result<u64> {
        let rows = {
            let c = self.client().await?;
            c.query(
                "SELECT b.tenant_id, b.object_id, b.lease_id FROM wopi_buffer b JOIN lease l ON l.tenant_id=b.tenant_id AND l.id=b.lease_id AND l.object_id=b.object_id \
                 WHERE l.scope='content' AND l.wopi_lock_id IS NOT NULL AND l.expires_at <= now() \
                 AND NOT EXISTS (SELECT 1 FROM lease o WHERE o.tenant_id=b.tenant_id AND o.object_id=b.object_id AND o.scope IN ('all','content') AND o.mode <> 'delete' AND o.expires_at > now())",
                &[],
            )
            .await
            .map_err(db)?
        };
        let mut n = 0;
        for r in rows {
            let (tenant, id, lease): (Uuid, Uuid, String) = (r.get(0), r.get(1), r.get(2));
            if !self.tenant_synced(tenant).await? {
                continue;
            }
            match self.wopi_adopt_lease_buffer(tenant, id, &lease, None).await {
                Ok(Some(_)) => n += 1,
                Ok(None) => {}
                Err(e) => {
                    warn_adopt_failed(id, &e, "the autosave of an expired office lock was not taken as a version; it stays in the buffer")
                }
            }
        }
        Ok(n)
    }

    /// Discard the buffer.
    pub async fn wopi_drop_buffer(&self, ctx: &Ctx, id: Uuid) -> Result<()> {
        let mut cl = self.client().await?;
        self.may_write_part(&**cl, ctx, id, has_content(self)).await?;
        let c = cl.transaction().await.map_err(db)?;
        // under the object's row lock: a lock taken in between is seen
        c.query_one("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&ctx.tenant, &id]).await.map_err(db)?;
        // the office may still write the buffer while its lock runs (and an API lock protects it)
        if c.query_opt("SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id=$2 AND scope IN ('all','content') AND mode <> 'delete' AND expires_at > now() LIMIT 1", &[&ctx.tenant, &id]).await.map_err(db)?.is_some() {
            return Err(BaseError::conflict("lock.held", "the object is locked; the buffer is discarded after the lock ends").hint("wait until the office session or the lock ends, then discard the buffer"));
        }
        let n = c.execute("DELETE FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2", &[&ctx.tenant, &id]).await.map_err(db)?;
        if n == 0 {
            return Err(BaseError::not_found("wopi.no_buffer", "the object has no autosave buffer"));
        }
        c.commit().await.map_err(db)?;
        Ok(())
    }
}

/// What taking a buffer as a version came to.
enum Adopted {
    /// A new version (its transaction).
    Taken(i64),
    /// No buffer, the buffer equals the content, or a lock came first.
    Nothing,
    /// A save or autosave came between reading the buffer and writing it.
    Overtaken,
}

/// Log a failed adoption at most once per object and hour (the expiry sweep retries every minute).
fn warn_adopt_failed(id: Uuid, e: &BaseError, what: &str) {
    static LAST: std::sync::Mutex<Option<std::collections::HashMap<Uuid, std::time::Instant>>> = std::sync::Mutex::new(None);
    let mut g = LAST.lock().unwrap_or_else(|p| p.into_inner());
    let m = g.get_or_insert_with(Default::default);
    m.retain(|_, t| t.elapsed() < std::time::Duration::from_secs(3600));
    if m.contains_key(&id) {
        return;
    }
    m.insert(id, std::time::Instant::now());
    tracing::warn!(object = %id, error = %e.error_id, "{what}");
}

/// A buffer is live while its lock runs and for [`BUFFER_DAYS`] after its last write.
pub(crate) fn live_buffer(b: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM lease l WHERE l.tenant_id={b}.tenant_id AND l.id={b}.lease_id AND l.expires_at > now()) OR {b}.updated_at > now() - make_interval(days => {}))",
        BUFFER_DAYS as i64
    )
}

/// An office session for an account that is not a person's own (403).
pub fn person_only() -> BaseError {
    BaseError::new(
        i3cm_core::ErrorKind::Forbidden,
        "wopi.person_only",
        "only a person's own account opens an online office session; agents, drones and modules' carriers read and write content through the API",
    )
}

/// The answer for an expired pass (WOPI: 401).
pub fn session_expired() -> BaseError {
    BaseError::new(i3cm_core::ErrorKind::Unauthenticated, "wopi.session_expired", "the WOPI session has expired")
        .hint("open the document again (POST /v1/objects/{id}/wopi-session)")
}

pub fn file_too_large() -> BaseError {
    BaseError::invalid("wopi.file_too_large", "the file is larger than an office may save").with("max", MAX_FILE_BYTES.to_string())
}

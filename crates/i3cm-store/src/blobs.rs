//! Blobs per tenant, upload tokens, pickup tickets, upload sessions and the blob collector.
//!
//! * A blob lies at `blobs/<tenant>/<aa>/<bb>/<sha256>-<size>`; the same content in two tenants
//!   lies twice. `tenant_blob` counts the rows that name it (content versions, autosave buffers,
//!   pickup tickets, generator templates), kept by triggers in the database.
//! * `POST /v1/upload-tokens` hands out a signed token (Ed25519, key in `instance_secret`
//!   `upload_signing`). The upload endpoint checks it without the database, then stores the file
//!   and answers with a pickup ticket `tk_…`.
//! * A ticket is attached once by an order (`{"op": "content", "ticket"}`); whoever holds it may
//!   attach it, the rights on the target object decide.
//! * The collector removes blobs whose counter stayed 0 for the grace period, after a cross-check
//!   over the rows that could name it.

use crate::Store;
use crate::context::{Ctx, db};
use crate::files::{Chunks, MAX_UPLOAD_PART, MAX_UPLOAD_SIZE};
use base64::Engine as _;
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Limits and periods of uploads, tickets and the collector (operator settings, see
/// `BlobLimits::from_env`).
#[derive(Debug, Clone)]
pub struct BlobLimits {
    /// Uploads one token may run at the same time (open sessions and single uploads).
    pub uploads_per_token: i64,
    /// Bytes of a tenant not yet attached (tickets from uploads and open sessions).
    pub staged_per_tenant: u64,
    /// Bytes not yet attached per account (the account that asked for the token).
    pub staged_per_account: u64,
    /// Open tickets from `content/ticket` per account.
    pub tickets_per_account: i64,
    /// Seconds a ticket stays valid after the upload completed.
    pub ticket_ttl: i64,
    /// Seconds an upload token is accepted after it was issued.
    pub token_max_age: i64,
    /// Seconds an upload session lives after it was opened.
    pub session_ttl: i64,
    /// Seconds a blob stays after its counter fell to 0.
    pub gc_grace: i64,
    /// Time budget of the collector per tenant and run.
    pub gc_budget: std::time::Duration,
}

impl Default for BlobLimits {
    fn default() -> Self {
        BlobLimits {
            uploads_per_token: 8,
            staged_per_tenant: 64 << 30,
            staged_per_account: 8 << 30,
            tickets_per_account: 1000,
            ticket_ttl: 24 * 3600,
            token_max_age: 3600,
            session_ttl: 24 * 3600,
            gc_grace: 3600,
            gc_budget: std::time::Duration::from_secs(60),
        }
    }
}

fn env_num(name: &str, default: i64) -> Result<i64> {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v.trim().parse::<i64>().ok().filter(|n| *n > 0).ok_or_else(|| {
            BaseError::invalid("config.bad_value", format!("{name} must be a positive whole number"))
                .with("setting", name)
                .with("value", v.clone())
        }),
        _ => Ok(default),
    }
}

impl BlobLimits {
    /// The limits from the environment: `I3CM_UPLOADS_PER_TOKEN`, `I3CM_STAGED_BYTES_PER_TENANT`,
    /// `I3CM_STAGED_BYTES_PER_ACCOUNT`, `I3CM_TICKET_TTL`, `I3CM_UPLOAD_TOKEN_MAX_AGE`,
    /// `I3CM_BLOB_GC_GRACE`, `I3CM_BLOB_GC_BUDGET` (seconds and bytes).
    pub fn from_env() -> Result<BlobLimits> {
        let d = BlobLimits::default();
        Ok(BlobLimits {
            uploads_per_token: env_num("I3CM_UPLOADS_PER_TOKEN", d.uploads_per_token)?,
            staged_per_tenant: env_num("I3CM_STAGED_BYTES_PER_TENANT", d.staged_per_tenant as i64)? as u64,
            staged_per_account: env_num("I3CM_STAGED_BYTES_PER_ACCOUNT", d.staged_per_account as i64)? as u64,
            tickets_per_account: d.tickets_per_account,
            ticket_ttl: env_num("I3CM_TICKET_TTL", d.ticket_ttl)?,
            token_max_age: env_num("I3CM_UPLOAD_TOKEN_MAX_AGE", d.token_max_age)?,
            session_ttl: d.session_ttl,
            gc_grace: env_num("I3CM_BLOB_GC_GRACE", d.gc_grace)?,
            gc_budget: std::time::Duration::from_secs(env_num("I3CM_BLOB_GC_BUDGET", d.gc_budget.as_secs() as i64)? as u64),
        })
    }
}

// ------------------------------------------------------------------------------------ tokens

/// What an upload token says: tenant, the account that asked for it (for limits only), when it
/// was issued and its id (for the number of uploads it runs at once).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct UploadToken {
    #[serde(rename = "t")]
    pub tenant: Uuid,
    #[serde(rename = "a")]
    pub account: Uuid,
    pub iat: i64,
    pub id: String,
}

fn bad_token() -> BaseError {
    BaseError::new(ErrorKind::Unauthenticated, "upload.bad_token", "the upload token is not valid")
        .hint("ask for a new one with POST /v1/upload-tokens")
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

/// The Ed25519 key pair of a 32-byte seed.
pub fn upload_key_pair(seed: &[u8; 32]) -> Result<ring::signature::Ed25519KeyPair> {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| BaseError::internal("upload signing key unusable"))
}

/// Sign a token: `base64url(payload) "." base64url(signature)`.
pub fn sign_token(pair: &ring::signature::Ed25519KeyPair, tok: &UploadToken) -> String {
    let payload = serde_json::to_vec(tok).expect("token serializes");
    let sig = pair.sign(&payload);
    format!("{}.{}", b64().encode(&payload), b64().encode(sig.as_ref()))
}

/// Check a token against the public key, the tenant in the path and the time, without the
/// database: `upload.bad_token`, `upload.token_expired`, `upload.wrong_tenant` (all 401).
pub fn verify_token(public: &[u8], token: &str, tenant: &str, now: i64, max_age: i64) -> Result<UploadToken> {
    let (p, s) = token.trim().split_once('.').ok_or_else(bad_token)?;
    let payload = b64().decode(p).map_err(|_| bad_token())?;
    let sig = b64().decode(s).map_err(|_| bad_token())?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public).verify(&payload, &sig).map_err(|_| bad_token())?;
    let tok: UploadToken = serde_json::from_slice(&payload).map_err(|_| bad_token())?;
    if tok.iat > now + 60 {
        return Err(bad_token());
    }
    if now - tok.iat > max_age {
        return Err(BaseError::new(ErrorKind::Unauthenticated, "upload.token_expired", "the upload token is too old")
            .hint("ask for a new one with POST /v1/upload-tokens"));
    }
    if tok.tenant.to_string() != tenant {
        return Err(BaseError::new(ErrorKind::Unauthenticated, "upload.wrong_tenant", "the upload token belongs to another tenant")
            .hint("upload to the address the token came with"));
    }
    Ok(tok)
}

/// The token from an `Authorization: Upload <token>` header value.
pub fn token_of_header(v: Option<&str>) -> Result<&str> {
    let v = v.ok_or_else(|| {
        BaseError::new(ErrorKind::Unauthenticated, "upload.bad_token", "send the upload token as Authorization: Upload <token>")
            .hint("ask for one with POST /v1/upload-tokens")
    })?;
    let (scheme, rest) = v.trim().split_once(' ').ok_or_else(bad_token)?;
    if !scheme.eq_ignore_ascii_case("upload") {
        return Err(bad_token());
    }
    Ok(rest.trim())
}

// ----------------------------------------------------------------------------------- tickets

fn ticket_invalid() -> BaseError {
    BaseError::conflict("ticket.invalid", "the ticket is unknown, used, released, expired or from another tenant")
        .hint("upload the file again, or ask for a new ticket for existing content")
}

/// A new ticket and the hash it is stored under.
fn new_ticket() -> Result<(String, String)> {
    let mut r = [0u8; 32];
    getrandom::fill(&mut r).map_err(|e| BaseError::internal(format!("random source unavailable: {e}")))?;
    let t = format!("tk_{}", b64().encode(r));
    let h = ticket_hash(&t);
    Ok((t, h))
}

pub(crate) fn ticket_hash(t: &str) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(t.as_bytes()))
}

/// A ticket taken by an order: hash, size and what the upload said.
pub struct Picked {
    pub sha256: String,
    pub size: i64,
    pub media_type: Option<String>,
    pub filename: Option<String>,
}

/// Media type and filename given with an upload.
#[derive(Debug, Clone, Default)]
pub struct UploadMeta {
    pub media_type: Option<String>,
    pub filename: Option<String>,
}

impl UploadMeta {
    pub fn check(&self) -> Result<()> {
        if let Some(m) = &self.media_type
            && (m.is_empty() || m.len() > 255 || !m.contains('/') || m.chars().any(|c| c.is_control() || c.is_whitespace()))
        {
            return Err(BaseError::invalid("upload.bad_media_type", "mediaType must look like type/subtype").with("mediaType", m.clone()));
        }
        if let Some(f) = &self.filename
            && (f.is_empty() || f.len() > 255 || f.chars().any(|c| c.is_control() || c == '/' || c == '\\'))
        {
            return Err(BaseError::invalid("upload.bad_filename", "the filename must be 1 to 255 characters without path separators"));
        }
        Ok(())
    }
}

fn valid_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Highest part number of an upload session.
pub const MAX_SESSION_PARTS: i32 = 100_000;

fn session_not_found() -> BaseError {
    BaseError::not_found("upload.session_not_found", "no such upload session in this tenant")
        .hint("open a session with POST /upload/{tenant}/sessions")
}

/// Releases the slot of a running upload of a token when dropped.
struct Slot<'a> {
    store: &'a Store,
    id: String,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut g = self.store.upload_slots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = g.get_mut(&self.id) {
            *n -= 1;
            if *n == 0 {
                g.remove(&self.id);
            }
        }
    }
}

impl Store {
    /// The limits in force.
    pub fn blob_limits(&self) -> BlobLimits {
        self.blob_limits.read().map(|l| l.clone()).unwrap_or_default()
    }

    /// Change the limits (tests, and the server after reading its settings).
    pub fn set_blob_limits(&self, l: BlobLimits) {
        *self.blob_limits.write().unwrap_or_else(|e| e.into_inner()) = l;
    }

    /// The public key upload tokens are checked with (32 bytes); `i3cm-server upload-key`
    /// prints it as hex.
    pub fn upload_public_key(&self) -> Result<Vec<u8>> {
        use ring::signature::KeyPair as _;
        Ok(upload_key_pair(&self.upload_seed)?.public_key().as_ref().to_vec())
    }

    /// `POST /v1/upload-tokens`: a token for this tenant and account; the caller adds the url.
    /// An agent a person invited stages bytes only when it may write or create somewhere, never in
    /// read mode (`rights.denied`). Other accounts need no right here: a caller without one may
    /// hand the ticket to module code that attaches it as a carrier.
    pub fn issue_upload_token(&self, ctx: &Ctx) -> Result<Value> {
        self.files()?;
        let writes = || {
            ctx.subject.rights.values().flatten().any(|r| {
                r.sign == i3cm_core::catalog::Sign::Plus
                    && r.arts.iter().any(|a| {
                        matches!(a, i3cm_core::catalog::Art::Write | i3cm_core::catalog::Art::Create | i3cm_core::catalog::Art::All)
                    })
            })
        };
        if ctx.delegated.as_ref().is_some_and(|d| d.read_only || !writes()) {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found")
                .with("art", "write")
                .hint("uploads are for accounts that may write or create objects"));
        }
        let mut r = [0u8; 16];
        getrandom::fill(&mut r).map_err(|e| BaseError::internal(format!("random source unavailable: {e}")))?;
        let now = chrono::Utc::now();
        let tok = UploadToken { tenant: ctx.tenant, account: ctx.me(), iat: now.timestamp(), id: hex::encode(r) };
        let token = sign_token(&upload_key_pair(&self.upload_seed)?, &tok);
        let expires = now + chrono::Duration::seconds(self.blob_limits().token_max_age);
        Ok(json!({"token": token, "expires": expires, "maxPartSize": MAX_UPLOAD_PART, "maxSize": MAX_UPLOAD_SIZE}))
    }

    /// Check the token of an upload request for the tenant in its path. Never asks the database.
    pub fn check_upload_token(&self, header: Option<&str>, tenant: &str) -> Result<UploadToken> {
        let t = token_of_header(header)?;
        let public = self.upload_public_key()?;
        verify_token(&public, t, tenant, chrono::Utc::now().timestamp(), self.blob_limits().token_max_age)
    }

    /// Take one of the token's slots for a running upload (`upload.too_many`), counting its open
    /// sessions as well.
    async fn take_slot(&self, tok: &UploadToken, sessions: bool) -> Result<Slot<'_>> {
        let limit = self.blob_limits().uploads_per_token;
        let open: i64 = if sessions {
            let c = self.client().await?;
            c.query_one("SELECT count(*) FROM upload_session WHERE token_id=$1 AND expires_at > now()", &[&tok.id])
                .await
                .map_err(db)?
                .get(0)
        } else {
            0
        };
        let mut g = self.upload_slots.lock().unwrap_or_else(|e| e.into_inner());
        let n = g.entry(tok.id.clone()).or_insert(0);
        if (*n as i64) + open >= limit {
            if *n == 0 {
                g.remove(&tok.id);
            }
            return Err(BaseError::conflict("upload.too_many", "this token runs as many uploads as allowed")
                .hint("wait for one to finish, or complete open sessions")
                .with("limit", limit));
        }
        *n += 1;
        Ok(Slot { store: self, id: tok.id.clone() })
    }

    /// Bytes not yet attached in the tenant and of the account, plus `more`, within the limits
    /// (`upload.staging_full`). Run under `lock_staging`.
    async fn check_staging<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid, more: u64) -> Result<()> {
        let l = self.blob_limits();
        let r = c
            .query_one(
                "SELECT (coalesce((SELECT sum(size) FROM pickup WHERE tenant_id=$1 AND staged AND held_tx IS NULL AND expires_at > now()), 0) \
                       + coalesce((SELECT sum(bytes) FROM upload_session WHERE tenant_id=$1 AND expires_at > now()), 0))::bigint, \
                        (coalesce((SELECT sum(size) FROM pickup WHERE tenant_id=$1 AND issued_by=$2 AND staged AND held_tx IS NULL AND expires_at > now()), 0) \
                       + coalesce((SELECT sum(bytes) FROM upload_session WHERE tenant_id=$1 AND issued_by=$2 AND expires_at > now()), 0))::bigint",
                &[&tenant, &account],
            )
            .await
            .map_err(db)?;
        let (t, a): (i64, i64) = (r.get(0), r.get(1));
        if a as u64 + more > l.staged_per_account {
            return Err(BaseError::conflict(
                "upload.staging_full",
                "this account holds as many uploaded, not yet attached bytes as allowed",
            )
            .hint("attach the tickets in orders, release those not needed (POST /v1/tickets/release) or let them expire")
            .with("limit", l.staged_per_account.to_string()));
        }
        if t as u64 + more > l.staged_per_tenant {
            return Err(BaseError::conflict(
                "upload.staging_full",
                "this tenant holds as many uploaded, not yet attached bytes as allowed",
            )
            .hint("attach the tickets in orders, release those not needed (POST /v1/tickets/release) or let them expire")
            .with("limit", l.staged_per_tenant.to_string()));
        }
        Ok(())
    }

    /// Serialize the staging limits of a tenant inside a transaction.
    async fn lock_staging<C: GenericClient>(c: &C, tenant: Uuid) -> Result<()> {
        let key = format!("staging:{tenant}");
        c.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&key]).await.map_err(db)?;
        Ok(())
    }

    /// The tenant of an upload token still exists and its account may still act: a token is
    /// checked without the database, so the writing transaction asks (`upload.bad_token`). An
    /// account that became a module's carrier since the token was issued may not: a carrier never
    /// holds a token. The tenant row is held until commit, so a purge waits.
    async fn token_alive<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<()> {
        let alive = c.query_opt("SELECT 1 FROM tenant WHERE id=$1 FOR KEY SHARE", &[&tenant]).await.map_err(db)?.is_some();
        if !alive || !self.account_active(c, tenant, account).await? || crate::credentials::is_carrier(c, tenant, account).await? {
            return Err(bad_token());
        }
        Ok(())
    }

    /// The file of a blob of a tenant, if it is there: the tenant's place, else the place of
    /// content written before blobs were kept per tenant.
    pub fn blob_file(&self, tenant: Uuid, sha: &str, size: i64) -> Option<PathBuf> {
        let fs = self.files_opt()?;
        let p = fs.tenant_blob_path(tenant, sha, size);
        if p.is_file() {
            return Some(p);
        }
        let old = fs.blob_path(sha);
        old.is_file().then_some(old)
    }

    /// Make sure the tenant's blob file exists after a row naming it was written in the open
    /// transaction (the row lock is held): from `src` if given, else from the place of older
    /// content. Without a file store the bytes are in the database.
    pub(crate) fn ensure_blob(&self, tenant: Uuid, sha: &str, size: i64, src: Option<&Path>) -> Result<()> {
        let Some(fs) = self.files_opt() else { return Ok(()) };
        let dst = fs.tenant_blob_path(tenant, sha, size);
        if dst.is_file() {
            return Ok(());
        }
        if let Some(s) = src.filter(|s| s.is_file()) {
            return fs.link_tenant(s, tenant, sha, size);
        }
        let old = fs.blob_path(sha);
        if old.is_file() {
            return fs.link_tenant(&old, tenant, sha, size);
        }
        Err(BaseError::internal("a content file is missing in the file store").with("tenant", tenant.to_string()))
    }

    /// Write a ticket for a stored blob in the open transaction: the row counts in the blob,
    /// then the file is put in place (`tmp` is moved, or left for the caller if the blob is
    /// there). Returns the ticket.
    #[allow(clippy::too_many_arguments)]
    async fn write_ticket<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        issued_by: Option<Uuid>,
        sha: &str,
        size: i64,
        meta: &UploadMeta,
        staged: bool,
        tmp: Option<&Path>,
    ) -> Result<String> {
        let (ticket, hash) = new_ticket()?;
        let ttl = self.blob_limits().ticket_ttl as f64;
        // the trigger creates or locks the blob row; the file follows only while it is held
        c.execute(
            "INSERT INTO pickup (ticket_hash, tenant_id, sha256, size, media_type, filename, issued_by, staged, expires_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8, now() + make_interval(secs => $9))",
            &[&hash, &tenant, &sha, &size, &meta.media_type, &meta.filename, &issued_by, &staged, &ttl],
        )
        .await
        .map_err(db)?;
        if let Some(fs) = self.files_opt() {
            match tmp {
                Some(t) => fs.settle_tenant(t, tenant, sha, size)?,
                None => self.ensure_blob(tenant, sha, size, None)?,
            }
        }
        Ok(ticket)
    }

    /// Register a received file (`tmp`, already hashed) as a ticket: limits, blob row, ticket,
    /// file in place, commit. The answer never tells whether the content existed before.
    pub async fn register_upload(&self, tok: &UploadToken, tmp: &Path, sha: &str, size: u64, meta: &UploadMeta) -> Result<Value> {
        let fs = self.files()?;
        let res = async {
            meta.check()?;
            if size > MAX_UPLOAD_SIZE {
                return Err(
                    BaseError::invalid("upload.too_large", "the file is larger than allowed").with("limit", MAX_UPLOAD_SIZE.to_string())
                );
            }
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            self.token_alive(&*tx, tok.tenant, tok.account).await?;
            Self::lock_staging(&*tx, tok.tenant).await?;
            self.check_staging(&*tx, tok.tenant, tok.account, size).await?;
            let ticket = self.write_ticket(&*tx, tok.tenant, Some(tok.account), sha, size as i64, meta, true, Some(tmp)).await?;
            tx.commit().await.map_err(db)?;
            Ok(ticket)
        }
        .await;
        match res {
            Ok(ticket) => Ok(json!({"sha256": sha, "size": size, "ticket": ticket})),
            Err(e) => {
                fs.drop_tmp(tmp);
                Err(e)
            }
        }
    }

    /// `POST /upload/{tenant}?single=1`: the whole file as the body.
    pub async fn single_upload(&self, tok: &UploadToken, body: Chunks<'_>, meta: &UploadMeta, expect: Option<&str>) -> Result<Value> {
        let fs = self.files()?;
        meta.check()?;
        if let Some(e) = expect
            && !valid_sha(e)
        {
            return Err(BaseError::invalid("upload.bad_checksum", "sha256 must be 64 lowercase hex digits"));
        }
        let _slot = self.take_slot(tok, true).await?;
        let (tmp, sha, size) = fs.write_upload(body, MAX_UPLOAD_PART).await?;
        if let Some(e) = expect
            && e != sha
        {
            fs.drop_tmp(&tmp);
            return Err(BaseError::invalid("upload.checksum_mismatch", "the file has another SHA-256 than expected")
                .with("expected", e)
                .with("actual", sha));
        }
        self.register_upload(tok, &tmp, &sha, size, meta).await
    }

    /// `POST /upload/{tenant}/sessions`: open a session for an upload in parts.
    pub async fn open_session(&self, tok: &UploadToken) -> Result<Value> {
        self.files()?;
        let mut r = [0u8; 18];
        getrandom::fill(&mut r).map_err(|e| BaseError::internal(format!("random source unavailable: {e}")))?;
        let id = b64().encode(r);
        let ttl = self.blob_limits().session_ttl as f64;
        let limit = self.blob_limits().uploads_per_token;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        self.token_alive(&*tx, tok.tenant, tok.account).await?;
        // the session is the token's slot: counting and creating it under one lock per token (on
        // every instance) keeps two requests from both seeing room for one more
        tx.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&format!("upload-token:{}", tok.id)]).await.map_err(db)?;
        let open: i64 = tx
            .query_one("SELECT count(*) FROM upload_session WHERE token_id=$1 AND expires_at > now()", &[&tok.id])
            .await
            .map_err(db)?
            .get(0);
        let running = self.upload_slots.lock().unwrap_or_else(|e| e.into_inner()).get(&tok.id).copied().unwrap_or(0) as i64;
        if running + open >= limit {
            return Err(BaseError::conflict("upload.too_many", "this token runs as many uploads as allowed")
                .hint("wait for one to finish, or complete open sessions")
                .with("limit", limit));
        }
        let row = tx
            .query_one(
                "INSERT INTO upload_session (id, tenant_id, token_id, issued_by, expires_at) VALUES ($1,$2,$3,$4, now() + make_interval(secs => $5)) RETURNING expires_at",
                &[&id, &tok.tenant, &tok.id, &tok.account, &ttl],
            )
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        let exp: chrono::DateTime<chrono::Utc> = row.get(0);
        Ok(json!({"id": id, "expiresAt": exp, "maxPartSize": MAX_UPLOAD_PART, "maxSize": MAX_UPLOAD_SIZE}))
    }

    async fn session_row<C: GenericClient>(c: &C, tok: &UploadToken, s: &str, lock: bool) -> Result<(Uuid, i64)> {
        let q = if lock {
            "SELECT issued_by, bytes FROM upload_session WHERE id=$1 AND tenant_id=$2 AND expires_at > now() FOR UPDATE"
        } else {
            "SELECT issued_by, bytes FROM upload_session WHERE id=$1 AND tenant_id=$2 AND expires_at > now()"
        };
        let r = c.query_opt(q, &[&s, &tok.tenant]).await.map_err(db)?.ok_or_else(session_not_found)?;
        Ok((r.get(0), r.get(1)))
    }

    /// `PUT /upload/{tenant}/sessions/{s}/parts/{n}`: one part. A part is kept once: sending it
    /// again with the same bytes changes nothing and answers as the first time, other bytes are
    /// `upload.part_conflict` (compared by SHA-256 of the kept part).
    pub async fn session_part(&self, tok: &UploadToken, s: &str, n: i32, body: Chunks<'_>) -> Result<Value> {
        let fs = self.files()?;
        if !(1..=MAX_SESSION_PARTS).contains(&n) {
            return Err(BaseError::invalid("upload.bad_part", "part numbers run from 1").with("max", MAX_SESSION_PARTS.to_string()));
        }
        {
            let c = self.client().await?;
            Self::session_row(&**c, tok, s, false).await?;
        }
        let _slot = self.take_slot(tok, false).await?;
        let (tmp, sha, size) = fs.write_upload(body, MAX_UPLOAD_PART).await?;
        let conflict = |old_size: u64| {
            BaseError::conflict("upload.part_conflict", "this part was received before with other bytes")
                .with("part", n.to_string())
                .with("size", old_size.to_string())
        };
        let res = async {
            // a kept part never changes until its session goes: it is compared before any lock is
            // taken, so hashing it holds up no other upload of the tenant
            if let Some((old_sha, old_size)) = fs.session_part_sha256(s, n).await? {
                return if old_sha == sha && old_size == size { Ok(()) } else { Err(conflict(old_size)) };
            }
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            self.token_alive(&*tx, tok.tenant, tok.account).await?;
            Self::lock_staging(&*tx, tok.tenant).await?;
            let (issued_by, bytes) = Self::session_row(&*tx, tok, s, true).await?;
            // the session row is held: no part is kept meanwhile; one kept since the look above
            // (two requests for the same part at once) is compared here
            if let Some((old_sha, old_size)) = fs.session_part_sha256(s, n).await? {
                return if old_sha == sha && old_size == size { Ok(()) } else { Err(conflict(old_size)) };
            }
            let total = bytes as u64 + size;
            if total > MAX_UPLOAD_SIZE {
                return Err(
                    BaseError::invalid("upload.too_large", "the file is larger than allowed").with("limit", MAX_UPLOAD_SIZE.to_string())
                );
            }
            self.check_staging(&*tx, tok.tenant, issued_by, size).await?;
            tx.execute("UPDATE upload_session SET bytes=$2 WHERE id=$1", &[&s, &(total as i64)]).await.map_err(db)?;
            fs.keep_session_part(s, n, &tmp)?;
            if let Err(e) = tx.commit().await {
                // the bytes were not counted: the part goes, a repeat keeps it anew
                fs.drop_session_part(s, n);
                return Err(db(e));
            }
            Ok(())
        }
        .await;
        // a kept part was moved away; an identical repeat or a refused part leaves its copy
        fs.drop_tmp(&tmp);
        res?;
        Ok(json!({"id": s, "part": n, "size": size}))
    }

    /// `DELETE /upload/{tenant}/sessions/{s}`: the account that opened a session ends it; its
    /// parts go at once and its bytes no longer count against `upload.staging_full`. A session
    /// that is gone already (released, completed, expired, unknown, another tenant's) answers
    /// `released: false`; one opened by another account is `rights.denied`; one being completed
    /// meanwhile is `upload.completing`.
    pub async fn release_session(&self, tok: &UploadToken, s: &str) -> Result<Value> {
        let fs = self.files()?;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        self.token_alive(&*tx, tok.tenant, tok.account).await?;
        // the same claim as `complete`: neither starts while the other runs
        let got: bool = tx
            .query_one("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))", &[&format!("complete:{s}")])
            .await
            .map_err(db)?
            .get(0);
        if !got {
            return Err(BaseError::conflict("upload.completing", "this session is being completed")
                .hint("wait for the running completion; its answer carries the ticket"));
        }
        let row = tx
            .query_opt("SELECT issued_by FROM upload_session WHERE id=$1 AND tenant_id=$2 FOR UPDATE", &[&s, &tok.tenant])
            .await
            .map_err(db)?;
        let released = match row {
            None => false,
            Some(r) => {
                if r.get::<_, Uuid>(0) != tok.account {
                    return Err(BaseError::not_found("rights.denied", "not allowed or not found")
                        .hint("only the account that opened an upload session releases it"));
                }
                tx.execute("DELETE FROM upload_session WHERE id=$1 AND tenant_id=$2", &[&s, &tok.tenant]).await.map_err(db)?;
                true
            }
        };
        tx.commit().await.map_err(db)?;
        if released {
            fs.remove_session(s);
        }
        Ok(json!({"id": s, "released": released}))
    }

    /// `GET /upload/{tenant}/sessions/{s}`: the parts received.
    pub async fn session_info(&self, tok: &UploadToken, s: &str) -> Result<Value> {
        let fs = self.files()?;
        let c = self.client().await?;
        self.token_alive(&**c, tok.tenant, tok.account).await?;
        let r = c
            .query_opt(
                "SELECT bytes, expires_at FROM upload_session WHERE id=$1 AND tenant_id=$2 AND expires_at > now()",
                &[&s, &tok.tenant],
            )
            .await
            .map_err(db)?
            .ok_or_else(session_not_found)?;
        let mut parts: Vec<(i32, u64)> = std::fs::read_dir(fs.session_dir(s))
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let n = e.file_name().to_str()?.strip_prefix("part-")?.parse::<i32>().ok()?;
                        Some((n, e.metadata().ok()?.len()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        parts.sort();
        let exp: chrono::DateTime<chrono::Utc> = r.get(1);
        Ok(
            json!({"id": s, "bytes": r.get::<_, i64>(0), "expiresAt": exp, "parts": parts.iter().map(|(n, z)| json!({"part": n, "size": z})).collect::<Vec<_>>()}),
        )
    }

    /// `POST /upload/{tenant}/sessions/{s}/complete`: parts 1..n without gaps (`parts` names n
    /// when given), checksum when given; the session ends and the answer carries the ticket.
    pub async fn complete_session(
        &self,
        tok: &UploadToken,
        s: &str,
        expect: Option<&str>,
        parts: Option<i32>,
        meta: &UploadMeta,
    ) -> Result<Value> {
        let fs = self.files()?;
        meta.check()?;
        if let Some(e) = expect
            && !valid_sha(e)
        {
            return Err(BaseError::invalid("upload.bad_checksum", "sha256 must be 64 lowercase hex digits"));
        }
        if let Some(p) = parts
            && !(1..=MAX_SESSION_PARTS).contains(&p)
        {
            return Err(BaseError::invalid("upload.bad_part", "parts must be between 1 and the highest part number")
                .with("max", MAX_SESSION_PARTS.to_string()));
        }
        // one completion per session at a time, within the token's uploads: the claim is a
        // transaction-scoped lock held while the parts are put together (it ends with the call,
        // also when the client goes away); a second call meanwhile is refused
        let _slot = self.take_slot(tok, false).await?;
        let mut claim_c = self.client().await?;
        let claim = claim_c.transaction().await.map_err(db)?;
        let got: bool = claim
            .query_one("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))", &[&format!("complete:{s}")])
            .await
            .map_err(db)?
            .get(0);
        if !got {
            return Err(BaseError::conflict("upload.completing", "this session is being completed")
                .hint("wait for the running completion; its answer carries the ticket"));
        }
        let (issued_by, _) = Self::session_row(&*claim, tok, s, false).await?;
        let have: Vec<i32> = std::fs::read_dir(fs.session_dir(s))
            .map(|d| d.filter_map(|e| e.ok()).filter_map(|e| e.file_name().to_str()?.strip_prefix("part-")?.parse::<i32>().ok()).collect())
            .unwrap_or_default();
        let top = parts.unwrap_or(0).max(have.iter().copied().max().unwrap_or(0)).max(1);
        let set: std::collections::HashSet<i32> = have.iter().copied().collect();
        let missing: Vec<String> = (1..=top).filter(|n| !set.contains(n)).take(100).map(|n| n.to_string()).collect();
        if !missing.is_empty() {
            return Err(BaseError::invalid("upload.incomplete", "parts are missing")
                .hint("send the missing parts, then complete again")
                .with("missing", missing.join(",")));
        }
        let (tmp, sha, size) = fs.assemble_session(s, top).await?;
        if let Some(e) = expect
            && e != sha
        {
            fs.drop_tmp(&tmp);
            return Err(BaseError::invalid("upload.checksum_mismatch", "the assembled file has another SHA-256 than expected")
                .hint("check for a missing last part or a wrong part; send it again and complete again")
                .with("expected", e)
                .with("actual", sha));
        }
        // the session's bytes become the ticket's: end the session in the same transaction
        let res = async {
            if size > MAX_UPLOAD_SIZE {
                return Err(
                    BaseError::invalid("upload.too_large", "the file is larger than allowed").with("limit", MAX_UPLOAD_SIZE.to_string())
                );
            }
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            self.token_alive(&*tx, tok.tenant, tok.account).await?;
            Self::lock_staging(&*tx, tok.tenant).await?;
            let n = tx.execute("DELETE FROM upload_session WHERE id=$1 AND tenant_id=$2", &[&s, &tok.tenant]).await.map_err(db)?;
            if n == 0 {
                return Err(session_not_found());
            }
            self.check_staging(&*tx, tok.tenant, issued_by, size).await?;
            let ticket = self.write_ticket(&*tx, tok.tenant, Some(issued_by), &sha, size as i64, meta, true, Some(&tmp)).await?;
            tx.commit().await.map_err(db)?;
            Ok(ticket)
        }
        .await;
        match res {
            Ok(ticket) => {
                fs.remove_session(s);
                Ok(json!({"sha256": sha, "size": size, "ticket": ticket}))
            }
            Err(e) => {
                fs.drop_tmp(&tmp);
                Err(e)
            }
        }
    }

    /// Take a ticket in an order's transaction: the row goes (`DELETE … RETURNING`), so of two
    /// orders one gets it; a rolled back order leaves it valid. A ticket that expires while the
    /// order runs still counts for it (`now()` is the start of the transaction). Within an
    /// explicit transaction (`i3cm.tx`) the row stays, held by it (`held_tx`): its end removes
    /// the row, a rollback or abort gives the ticket back.
    pub(crate) async fn take_ticket<C: GenericClient>(&self, c: &C, tenant: Uuid, ticket: &str) -> Result<Picked> {
        if !ticket.starts_with("tk_") || ticket.len() > 200 {
            return Err(ticket_invalid());
        }
        let r = c
            .query_opt(
                "WITH x AS (SELECT nullif(current_setting('i3cm.tx', true), '')::uuid AS tx), \
                 held AS (UPDATE pickup p SET held_tx = x.tx FROM x WHERE x.tx IS NOT NULL AND p.ticket_hash=$1 AND p.tenant_id=$2 \
                   AND p.held_tx IS NULL AND p.expires_at > now() RETURNING p.sha256, p.size, p.media_type, p.filename), \
                 gone AS (DELETE FROM pickup p USING x WHERE x.tx IS NULL AND p.ticket_hash=$1 AND p.tenant_id=$2 \
                   AND p.held_tx IS NULL AND p.expires_at > now() RETURNING p.sha256, p.size, p.media_type, p.filename) \
                 SELECT * FROM held UNION ALL SELECT * FROM gone",
                &[&ticket_hash(ticket), &tenant],
            )
            .await
            .map_err(db)?
            .ok_or_else(ticket_invalid)?;
        Ok(Picked { sha256: r.get(0), size: r.get(1), media_type: r.get(2), filename: r.get(3) })
    }

    /// A valid ticket of the tenant without taking it: hash, size, media type.
    pub async fn peek_ticket_on<C: GenericClient>(&self, c: &C, tenant: Uuid, ticket: &str) -> Result<Picked> {
        if !ticket.starts_with("tk_") || ticket.len() > 200 {
            return Err(ticket_invalid());
        }
        let r = c
            .query_opt(
                "SELECT sha256, size, media_type, filename FROM pickup WHERE ticket_hash=$1 AND tenant_id=$2 AND held_tx IS NULL AND expires_at > now()",
                &[&ticket_hash(ticket), &tenant],
            )
            .await
            .map_err(db)?
            .ok_or_else(ticket_invalid)?;
        Ok(Picked { sha256: r.get(0), size: r.get(1), media_type: r.get(2), filename: r.get(3) })
    }

    /// The file and size of a valid ticket (worker inputs, module code), not taking it.
    pub async fn ticket_file_on<C: GenericClient>(&self, c: &C, tenant: Uuid, ticket: &str) -> Result<(u64, PathBuf, Option<String>)> {
        let p = self.peek_ticket_on(c, tenant, ticket).await?;
        let f =
            self.blob_file(tenant, &p.sha256, p.size).ok_or_else(|| BaseError::internal("a ticket's file is missing in the file store"))?;
        Ok((p.size.max(0) as u64, f, p.media_type))
    }

    /// Bytes as a ticket of the calling account inside an open transaction (module code, worker
    /// results): attached in the same order like an uploaded file; a rolled back order leaves
    /// nothing but a file the collector removes.
    pub async fn put_ticket_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, data: &[u8]) -> Result<String> {
        let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(data));
        let size = data.len() as i64;
        Self::lock_staging(c, ctx.tenant).await?;
        self.check_staging(c, ctx.tenant, ctx.me(), data.len() as u64).await?;
        match self.files_opt() {
            Some(fs) => {
                let tmp = fs.root().join("tmp").join(Uuid::new_v4().simple().to_string());
                tokio::fs::write(&tmp, data).await.map_err(|e| BaseError::internal(format!("file store: write: {e}")))?;
                let res = self.write_ticket(c, ctx.tenant, Some(ctx.me()), &sha, size, &UploadMeta::default(), true, Some(&tmp)).await;
                if res.is_err() {
                    fs.drop_tmp(&tmp);
                }
                res
            }
            None => Err(BaseError::new(
                ErrorKind::Internal,
                "upload.no_store",
                "this server runs without a data directory; operator: set I3CM_DATA_DIR",
            )),
        }
    }

    /// A ticket for stored content (not counted in the uploaded bytes; at most
    /// `tickets_per_account` open per account), in the open transaction.
    pub(crate) async fn module_ticket_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        sha: &str,
        size: i64,
        meta: &UploadMeta,
    ) -> Result<String> {
        Self::lock_staging(c, ctx.tenant).await?;
        let limit = self.blob_limits().tickets_per_account;
        let n: i64 = c
            .query_one(
                "SELECT count(*) FROM pickup WHERE tenant_id=$1 AND issued_by=$2 AND NOT staged AND held_tx IS NULL AND expires_at > now()",
                &[&ctx.tenant, &ctx.me()],
            )
            .await
            .map_err(db)?
            .get(0);
        if n >= limit {
            return Err(BaseError::conflict("ticket.too_many", "this account holds as many open tickets as allowed")
                .hint("attach them in orders, release those not needed (POST /v1/tickets/release) or let them expire")
                .with("limit", limit));
        }
        self.write_ticket(c, ctx.tenant, Some(ctx.me()), sha, size, meta, false, None).await
    }

    /// `POST /v1/objects/{id}/content/ticket`: a new ticket for the content of a readable object
    /// (not counted in the uploaded bytes; at most `tickets_per_account` open per account).
    pub async fn content_ticket(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        self.files()?;
        let info = self.content_info(ctx, id).await?;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let meta = UploadMeta { media_type: Some(info.media_type.clone()), filename: info.filename.clone() };
        let ticket = self.module_ticket_on(&*tx, ctx, &info.sha256, info.size as i64, &meta).await?;
        let exp: chrono::DateTime<chrono::Utc> =
            tx.query_one("SELECT expires_at FROM pickup WHERE ticket_hash=$1", &[&ticket_hash(&ticket)]).await.map_err(db)?.get(0);
        tx.commit().await.map_err(db)?;
        Ok(json!({"ticket": ticket, "sha256": info.sha256, "size": info.size, "mediaType": info.media_type, "expiresAt": exp}))
    }

    /// `POST /v1/tickets/release`: the account a ticket was issued to gives it up before it is
    /// attached. It counts no longer against `upload.staging_full` and `ticket.too_many`, and its
    /// blob loses the reference (the collector removes bytes nothing else names). A ticket that is
    /// gone already (attached by an order, released, expired, unknown, another tenant's) answers
    /// `released: false` and touches nothing; one issued to another account is `rights.denied`.
    pub async fn release_ticket(&self, ctx: &Ctx, ticket: &str) -> Result<Value> {
        if !ticket.starts_with("tk_") || ticket.len() > 200 {
            return Err(BaseError::invalid("request.invalid", "ticket must be a pickup ticket tk_…"));
        }
        let hash = ticket_hash(ticket);
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        // an order taking the ticket holds its row: this waits and then finds it gone (or held
        // by an open transaction, which counts as attached)
        let row = tx
            .query_opt(
                "SELECT issued_by FROM pickup WHERE ticket_hash=$1 AND tenant_id=$2 AND held_tx IS NULL FOR UPDATE",
                &[&hash, &ctx.tenant],
            )
            .await
            .map_err(db)?;
        let released = match row {
            None => false,
            Some(r) => {
                if r.get::<_, Option<Uuid>>(0) != Some(ctx.me()) {
                    return Err(BaseError::not_found("rights.denied", "not allowed or not found")
                        .hint("only the account a ticket was issued to releases it"));
                }
                tx.execute("DELETE FROM pickup WHERE ticket_hash=$1 AND tenant_id=$2", &[&hash, &ctx.tenant]).await.map_err(db)?;
                true
            }
        };
        tx.commit().await.map_err(db)?;
        Ok(json!({"released": released}))
    }

    /// Remove expired tickets (their blobs lose the reference) and expired upload sessions with
    /// their parts. Returns the number of tickets removed.
    pub async fn sweep_tickets(&self) -> Result<u64> {
        let c = self.client().await?;
        let n = c.execute("DELETE FROM pickup WHERE expires_at <= now()", &[]).await.map_err(db)?;
        // autosave buffers past their time (their blobs lose the reference)
        c.execute(&format!("DELETE FROM wopi_buffer b WHERE NOT {}", crate::wopi::live_buffer("b")), &[]).await.map_err(db)?;
        let gone: Vec<String> = c
            .query("DELETE FROM upload_session WHERE expires_at <= now() RETURNING id", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if let Some(fs) = self.files_opt() {
            for s in gone {
                fs.remove_session(&s);
            }
            // session directories without a row (opened, then the row went another way)
            for name in fs.staged() {
                if let Some(s) = name.strip_prefix("session-") {
                    let alive: bool =
                        c.query_one("SELECT EXISTS (SELECT 1 FROM upload_session WHERE id=$1)", &[&s]).await.map_err(db)?.get(0);
                    if !alive && fs.staging_age(&name).is_some_and(|a| a.as_secs() > 3600) {
                        fs.remove_session(s);
                    }
                }
            }
        }
        Ok(n)
    }

    /// Rows that name a blob of a tenant: content versions, autosave buffers, tickets and, until
    /// they are moved into objects, generator templates of an earlier version (the cross-check of
    /// the collector).
    async fn blob_users<C: GenericClient>(c: &C, tenant: Uuid, sha: &str, size: i64) -> Result<i64> {
        let templates = if old_templates(c).await? {
            " + (SELECT count(*) FROM generator_template WHERE tenant_id=$1 AND data->'content'->>'sha256' = $2 AND (data->'content'->>'size')::bigint = $3)"
        } else {
            ""
        };
        let n: i64 = c
            .query_one(
                &format!(
                    "SELECT (SELECT count(*) FROM content WHERE tenant_id=$1 AND sha256=$2 AND size=$3) \
                          + (SELECT count(*) FROM wopi_buffer WHERE tenant_id=$1 AND sha256=$2 AND size=$3) \
                          + (SELECT count(*) FROM pickup WHERE tenant_id=$1 AND sha256=$2 AND size=$3){templates}"
                ),
                &[&tenant, &sha, &size],
            )
            .await
            .map_err(db)?
            .get(0);
        Ok(n)
    }

    /// The collector: expired tickets first, then per tenant (or only `tenant`) the blobs whose
    /// counter is 0 for longer than the grace period, within the time budget per tenant. With
    /// `files` it also removes files of the tenants' directories that have no row and are older
    /// than the grace period. One run per instance at a time (`skipped` otherwise).
    pub async fn gc_blobs(&self, tenant: Option<Uuid>, files: bool) -> Result<Value> {
        const GC_INSTANCE_LOCK: i64 = 0x6933_636d_6763_0002;
        let l = self.blob_limits();
        // the instance lock lives in a transaction held for the run: it ends with the run, also
        // when the run is dropped (shutdown, a cancelled request)
        let mut guard_c = self.client().await?;
        let guard = guard_c.transaction().await.map_err(db)?;
        let got: bool = guard.query_one("SELECT pg_try_advisory_xact_lock($1)", &[&GC_INSTANCE_LOCK]).await.map_err(db)?.get(0);
        if !got {
            return Ok(json!({"skipped": true}));
        }
        let res = async {
            let tickets = self.sweep_tickets().await?;
            let tenants: Vec<Uuid> = match tenant {
                Some(t) => vec![t],
                None => guard.query("SELECT id FROM tenant ORDER BY id", &[]).await.map_err(db)?.iter().map(|r| r.get(0)).collect(),
            };
            let (mut removed, mut bytes, mut mismatches, mut stray, mut unfinished) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for t in tenants {
                let start = std::time::Instant::now();
                let cands: Vec<(String, i64)> = guard
                    .query(
                        "SELECT sha256, size FROM tenant_blob WHERE tenant_id=$1 AND refs=0 AND unref_at < now() - make_interval(secs => $2) ORDER BY unref_at LIMIT 100000",
                        &[&t, &(l.gc_grace as f64)],
                    )
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| (r.get(0), r.get(1)))
                    .collect();
                for (sha, size) in cands {
                    if start.elapsed() >= l.gc_budget {
                        unfinished += 1;
                        break;
                    }
                    let mut c = self.client().await?;
                    let tx = c.transaction().await.map_err(db)?;
                    let row = tx
                        .query_opt(
                            "SELECT 1 FROM tenant_blob WHERE tenant_id=$1 AND sha256=$2 AND size=$3 AND refs=0 AND unref_at < now() - make_interval(secs => $4) FOR UPDATE SKIP LOCKED",
                            &[&t, &sha, &size, &(l.gc_grace as f64)],
                        )
                        .await
                        .map_err(db)?;
                    if row.is_none() {
                        continue;
                    }
                    let users = Self::blob_users(&*tx, t, &sha, size).await?;
                    if users > 0 {
                        tx.execute("UPDATE tenant_blob SET refs=$4, unref_at=NULL WHERE tenant_id=$1 AND sha256=$2 AND size=$3", &[&t, &sha, &size, &users]).await.map_err(db)?;
                        tx.commit().await.map_err(db)?;
                        tracing::error!(error_id = "blob.refs_mismatch", tenant = %t, "a blob counted no references but is still named; its counter was corrected and nothing removed");
                        mismatches += 1;
                        continue;
                    }
                    bytes += self.remove_blob_in(&*tx, t, &sha, size).await?;
                    tx.commit().await.map_err(db)?;
                    removed += 1;
                }
                if files && let Some(fs) = self.files_opt() {
                    stray += self.remove_stray_files(t, fs.tenant_blob_dir(t), l.gc_grace).await?;
                }
            }
            Ok::<_, BaseError>(json!({"tickets": tickets, "removed": removed, "bytes": bytes, "mismatches": mismatches, "strayFiles": stray, "unfinishedTenants": unfinished}))
        }
        .await;
        let _ = guard.rollback().await;
        res
    }

    /// Remove a blob whose row the open transaction holds locked and that nothing names (the
    /// caller checked both): its file (or, without a file store, its bytes in the shared table
    /// when no tenant names them) and its row. Returns the bytes freed in the file store.
    async fn remove_blob_in<C: GenericClient>(&self, tx: &C, t: Uuid, sha: &str, size: i64) -> Result<u64> {
        let mut bytes = 0;
        if let Some(fs) = self.files_opt() {
            let p = fs.tenant_blob_path(t, sha, size);
            match std::fs::remove_file(&p) {
                Ok(()) => bytes += size as u64,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(BaseError::internal(format!("file store: remove blob: {e}"))),
            }
        }
        tx.execute("DELETE FROM tenant_blob WHERE tenant_id=$1 AND sha256=$2 AND size=$3", &[&t, &sha, &size]).await.map_err(db)?;
        // without a file store the bytes are in the old table, shared by tenants
        if self.files_opt().is_none() {
            // the row first, then a new statement sees every writer that committed
            // meanwhile; any row of any tenant that names the bytes keeps them
            // (also rows written before blobs were counted per tenant)
            tx.execute("SELECT 1 FROM blob WHERE sha256=$1 FOR UPDATE", &[&sha]).await.map_err(db)?;
            let templates = if old_templates(tx).await? {
                " AND NOT EXISTS (SELECT 1 FROM generator_template WHERE data->'content'->>'sha256' = $1)"
            } else {
                ""
            };
            tx.execute(
                &format!(
                    "DELETE FROM blob WHERE sha256=$1 \
                     AND NOT EXISTS (SELECT 1 FROM tenant_blob WHERE sha256=$1) \
                     AND NOT EXISTS (SELECT 1 FROM content WHERE sha256=$1) \
                     AND NOT EXISTS (SELECT 1 FROM wopi_buffer WHERE sha256=$1) \
                     AND NOT EXISTS (SELECT 1 FROM pickup WHERE sha256=$1){templates}"
                ),
                &[&sha],
            )
            .await
            .map_err(db)?;
        }
        Ok(bytes)
    }

    /// Remove a blob of a tenant at once, without the collector's grace period (a redaction with
    /// `deleteBlob`): only while its counter is 0 and, as the collector checks again, no row names
    /// it. A counter of 0 with rows naming the blob is corrected (`blob.refs_mismatch` in the log)
    /// and nothing removed. Answers whether the blob is gone; `false` means it is still in use.
    ///
    /// A reference made meanwhile (an upload or ticket of the same bytes) goes through the trigger
    /// that counts it, which waits for the row this holds: either it counted first (the counter is
    /// above 0 here and nothing goes), or it writes a new row after the commit and its writer puts
    /// the file in place while it holds that row, as every writer of a blob does.
    pub(crate) async fn delete_blob_now(&self, t: Uuid, sha: &str, size: i64) -> Result<bool> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let row = tx
            .query_opt("SELECT refs FROM tenant_blob WHERE tenant_id=$1 AND sha256=$2 AND size=$3 FOR UPDATE", &[&t, &sha, &size])
            .await
            .map_err(db)?;
        let Some(row) = row else {
            // no row: gone already, unless rows written before blobs were counted still name it;
            // a file left behind goes too
            if Self::blob_users(&*tx, t, sha, size).await? > 0 {
                return Ok(false);
            }
            if let Some(fs) = self.files_opt() {
                let _ = std::fs::remove_file(fs.tenant_blob_path(t, sha, size));
            }
            return Ok(true);
        };
        if row.get::<_, i64>(0) > 0 {
            return Ok(false);
        }
        let users = Self::blob_users(&*tx, t, sha, size).await?;
        if users > 0 {
            tx.execute(
                "UPDATE tenant_blob SET refs=$4, unref_at=NULL WHERE tenant_id=$1 AND sha256=$2 AND size=$3",
                &[&t, &sha, &size, &users],
            )
            .await
            .map_err(db)?;
            tx.commit().await.map_err(db)?;
            tracing::error!(error_id = "blob.refs_mismatch", tenant = %t, "a blob counted no references but is still named; its counter was corrected and nothing removed");
            return Ok(false);
        }
        self.remove_blob_in(&*tx, t, sha, size).await?;
        // a file written before blobs were kept per tenant (the shared place `blobs/aa/bb/<sha>`)
        // goes too when no tenant names the bytes any more; a tenant's own file may be a link to
        // it, which keeps its bytes
        if let Some(fs) = self.files_opt() {
            let old = fs.blob_path(sha);
            if old.is_file() {
                let templates = if old_templates(&*tx).await? {
                    " OR EXISTS (SELECT 1 FROM generator_template WHERE data->'content'->>'sha256' = $1)"
                } else {
                    ""
                };
                let named: bool = tx
                    .query_one(
                        &format!(
                            "SELECT EXISTS (SELECT 1 FROM tenant_blob WHERE sha256=$1) OR EXISTS (SELECT 1 FROM content WHERE sha256=$1) \
                             OR EXISTS (SELECT 1 FROM wopi_buffer WHERE sha256=$1) OR EXISTS (SELECT 1 FROM pickup WHERE sha256=$1){templates}"
                        ),
                        &[&sha],
                    )
                    .await
                    .map_err(db)?
                    .get(0);
                if !named
                    && let Err(e) = std::fs::remove_file(&old)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(BaseError::internal(format!("file store: remove blob: {e}")));
                }
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    /// Files below a tenant's directory without a `tenant_blob` row, older than `grace` seconds
    /// (an upload that failed between moving its file and its commit).
    async fn remove_stray_files(&self, tenant: Uuid, dir: PathBuf, grace: i64) -> Result<u64> {
        let found: Vec<(String, i64, PathBuf)> = tokio::task::spawn_blocking(move || {
            let mut out = vec![];
            let mut dirs = vec![dir];
            while let Some(d) = dirs.pop() {
                let Ok(rd) = std::fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let Ok(md) = e.metadata() else { continue };
                    if md.is_dir() {
                        dirs.push(e.path());
                        continue;
                    }
                    let old = md.modified().ok().and_then(|m| m.elapsed().ok()).is_some_and(|a| a.as_secs() as i64 >= grace);
                    let name = e.file_name().to_string_lossy().to_string();
                    if let (true, Some((sha, size))) = (old, name.rsplit_once('-'))
                        && let Ok(size) = size.parse::<i64>()
                    {
                        out.push((sha.to_string(), size, e.path()));
                    }
                }
            }
            out
        })
        .await
        .map_err(|e| BaseError::internal(format!("walking the file store: {e}")))?;
        let mut n = 0;
        for (sha, size, p) in found {
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            // claim the row: an upload of the same content writes it before it looks at the file,
            // so it waits here (or this waits for it and then finds its row)
            let mine = tx
                .query_opt(
                    "INSERT INTO tenant_blob (tenant_id, sha256, size, refs, unref_at) VALUES ($1,$2,$3,0, now()) ON CONFLICT DO NOTHING RETURNING 1",
                    &[&tenant, &sha, &size],
                )
                .await
                .map_err(db)?
                .is_some();
            if mine {
                if std::fs::remove_file(&p).is_ok() {
                    n += 1;
                }
                tx.execute("DELETE FROM tenant_blob WHERE tenant_id=$1 AND sha256=$2 AND size=$3", &[&tenant, &sha, &size])
                    .await
                    .map_err(db)?;
            }
            tx.commit().await.map_err(db)?;
        }
        Ok(n)
    }
}

/// Whether generator templates of an earlier version are still waiting to become objects (until
/// then they name blobs by hash; templates as objects name the object they take the content from).
async fn old_templates<C: GenericClient>(c: &C) -> Result<bool> {
    Ok(c.query_one("SELECT to_regclass('generator_template') IS NOT NULL", &[]).await.map_err(db)?.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_checked_without_the_database() {
        let pair = upload_key_pair(&[7u8; 32]).unwrap();
        use ring::signature::KeyPair as _;
        let public = pair.public_key().as_ref().to_vec();
        let t = Uuid::new_v4();
        let tok = UploadToken { tenant: t, account: Uuid::new_v4(), iat: 1000, id: "x".into() };
        let s = sign_token(&pair, &tok);
        assert_eq!(verify_token(&public, &s, &t.to_string(), 1100, 3600).unwrap(), tok);
        assert_eq!(verify_token(&public, &s, &t.to_string(), 5000, 3600).unwrap_err().error_id, "upload.token_expired");
        assert_eq!(verify_token(&public, &s, &Uuid::new_v4().to_string(), 1100, 3600).unwrap_err().error_id, "upload.wrong_tenant");
        // a changed payload or another key
        let (p, sig) = s.split_once('.').unwrap();
        let mut other = tok.clone();
        other.tenant = Uuid::new_v4();
        let forged = format!("{}.{sig}", b64().encode(serde_json::to_vec(&other).unwrap()));
        assert_eq!(verify_token(&public, &forged, &other.tenant.to_string(), 1100, 3600).unwrap_err().error_id, "upload.bad_token");
        let foreign = sign_token(&upload_key_pair(&[8u8; 32]).unwrap(), &tok);
        assert_eq!(verify_token(&public, &foreign, &t.to_string(), 1100, 3600).unwrap_err().error_id, "upload.bad_token");
        assert_eq!(verify_token(&public, p, &t.to_string(), 1100, 3600).unwrap_err().error_id, "upload.bad_token");
        assert_eq!(verify_token(&public, &s, &t.to_string(), 900 - 61, 3600).unwrap_err().error_id, "upload.bad_token");
        assert!(token_of_header(Some("Bearer x")).is_err());
        assert_eq!(token_of_header(Some("Upload abc")).unwrap(), "abc");
    }

    #[test]
    fn tickets_are_random_and_stored_hashed() {
        let (a, ha) = new_ticket().unwrap();
        let (b, _) = new_ticket().unwrap();
        assert!(a.starts_with("tk_") && a != b);
        assert_eq!(ticket_hash(&a), ha);
        assert_ne!(ha, a);
    }
}

//! Content bytes (file store or database), the sweep of the staging area, idempotent requests
//! and moving old database blobs to the file store. Uploads and tickets are in `blobs`.

use crate::Store;
use crate::context::{Ctx, db};
use crate::files::{FileStore, IDEMPOTENCY_TTL};
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::Value;
use std::path::PathBuf;
use tokio_postgres::GenericClient;

pub use crate::blobs::UploadMeta;

/// Where the bytes of a content come from.
pub enum ContentBody {
    /// A file of the file store.
    File { path: PathBuf, size: u64 },
    /// Bytes still held in the database (content written before the file store; `migrate-blobs`).
    Bytes(Vec<u8>),
}

/// Content of an object with its description.
pub struct ContentInfo {
    pub body: ContentBody,
    pub media_type: String,
    pub filename: Option<String>,
    pub sha256: String,
    pub size: u64,
}

/// What the idempotency store keeps for an operation marked `secretResult`, instead of its
/// answer: a repeat with the same key answers `idempotency.secret_result`.
pub fn secret_result_answer() -> Value {
    serde_json::json!({"secretResult": true})
}

/// `idempotency.secret_result` (409): the first request with this key ran an operation whose
/// answer carries a secret, and the answer was not kept.
pub fn secret_result_error() -> BaseError {
    BaseError::conflict(
        "idempotency.secret_result",
        "the first request with this Idempotency-Key answered with a secret, which is not kept",
    )
    .hint("ask for a new secret with a new Idempotency-Key")
}

/// Start of an idempotent request.
pub enum IdemStart {
    /// First request with this key: go on and record the answer afterwards.
    New,
    /// The same request was answered before: status and body of that answer.
    Replay(u16, Value),
}

impl Store {
    /// Use a file store below `dir` for content, uploads and tickets.
    pub fn with_files(mut self, dir: &std::path::Path) -> Result<Store> {
        self.files = Some(std::sync::Arc::new(FileStore::open(dir)?));
        Ok(self)
    }

    /// Set the time tickets stay valid (seconds), e.g. short in tests.
    pub fn with_upload_ttl(self, secs: i64) -> Result<Store> {
        self.files()?;
        let mut l = self.blob_limits();
        l.ticket_ttl = secs;
        self.set_blob_limits(l);
        Ok(self)
    }

    /// The file store, if the server has one.
    pub fn files_opt(&self) -> Option<&FileStore> {
        self.files.as_deref()
    }

    pub fn files(&self) -> Result<&FileStore> {
        self.files.as_deref().ok_or_else(|| {
            BaseError::new(ErrorKind::Internal, "upload.no_store", "this server runs without a data directory; operator: set I3CM_DATA_DIR")
        })
    }

    /// Store bytes as content: in the file store, or in the database without one.
    pub(crate) async fn store_bytes<C: GenericClient>(&self, c: &C, data: &[u8]) -> Result<String> {
        match &self.files {
            Some(f) => f.put_bytes(data).await,
            None => {
                let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(data));
                c.execute(
                    "INSERT INTO blob (sha256, data) VALUES ($1,$2) ON CONFLICT (sha256) DO UPDATE SET stored_at = now()",
                    &[&sha, &data],
                )
                .await
                .map_err(db)?;
                Ok(sha)
            }
        }
    }

    /// Bytes for content written by an order: with a file store they wait in the staging area
    /// (returned id, linked in when the order commits, swept if it does not), without one they go
    /// into the database inside the order's transaction.
    pub(crate) async fn stage_bytes<C: GenericClient>(&self, c: &C, data: &[u8]) -> Result<(String, Option<String>)> {
        match &self.files {
            Some(f) => {
                let (id, sha) = f.stage_bytes(data).await?;
                Ok((sha, id))
            }
            None => Ok((self.store_bytes(c, data).await?, None)),
        }
    }

    /// The bytes of a stored content of a tenant: its file, the file of older content, then the
    /// database (content written without a file store).
    pub(crate) async fn body_of<C: GenericClient>(&self, c: &C, tenant: uuid::Uuid, sha: &str, size: u64) -> Result<ContentBody> {
        if let Some(p) = self.blob_file(tenant, sha, size as i64) {
            return Ok(ContentBody::File { path: p, size });
        }
        let r = c.query_opt("SELECT data FROM blob WHERE sha256=$1", &[&sha]).await.map_err(db)?;
        if let Some(r) = r {
            return Ok(ContentBody::Bytes(r.get(0)));
        }
        // a tenant restored without its contents yet: they come with the restore's second phase
        if c.query_opt("SELECT 1 FROM restore_pending WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.is_some() {
            return Err(BaseError::new(
                i3cm_core::ErrorKind::Unavailable,
                "content.not_restored",
                "the contents of this tenant are loaded after its rows have been restored; repeat later",
            )
            .with("retryAfter", 60));
        }
        // a loss the restore recorded is known; any other is a fault of the file store and goes
        // to the log as an error (the answer stays 404: the content is not there)
        let known: bool = c
            .query_one("SELECT EXISTS (SELECT 1 FROM txn_audit WHERE tenant_id=$1 AND action='restore.contents_missing')", &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        if known {
            tracing::warn!(%tenant, size, "content missing after a restore without it");
        } else {
            tracing::error!(%tenant, size, "content missing in the file store");
        }
        // read only after the caller's right to read the object was checked: others never get here
        Err(BaseError::not_found(
            "content.lost",
            "this content is missing in the instance; for a restored tenant: it was not in the backup",
        ))
    }

    /// Expire tickets and upload sessions, clean the staging area and old idempotent answers.
    /// Returns the number of tickets that expired.
    pub async fn sweep(&self) -> Result<u64> {
        let n = self.sweep_tickets().await?;
        let c = self.client().await?;
        c.execute("DELETE FROM idempotency WHERE created_at < now() - make_interval(secs => $1)", &[&(IDEMPOTENCY_TTL as f64)])
            .await
            .map_err(db)?;
        if let Some(fs) = &self.files {
            // bytes of content staged by orders: an order runs for seconds, an hour is plenty
            for id in fs.staged() {
                if !id.starts_with("session-") && fs.staging_age(&id).is_some_and(|a| a.as_secs() > 3600) {
                    fs.remove_staging(&id);
                }
            }
            fs.clean_tmp();
        }
        drop(c);
        // before expired locks are dropped: a lock by filter on a processing type that ran out
        // counts as a failed attempt
        self.count_expired_locks().await?;
        self.prune_events().await?;
        Ok(n)
    }

    /// Begin an idempotent request: `New` (go on, then `idem_finish` or `idem_abort`) or the
    /// stored answer. The same key with another body, or while the first request still runs,
    /// is a conflict.
    pub async fn idem_begin(&self, ctx: &Ctx, key: &str, scope: &str, body_sha: &str) -> Result<IdemStart> {
        // visible ASCII only (0x21 to 0x7E): no spaces, no control or other characters
        if key.is_empty() || key.len() > 255 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(BaseError::invalid("idempotency.bad_key", "Idempotency-Key must be 1 to 255 visible ASCII characters"));
        }
        let c = self.client().await?;
        // a key older than the retention counts as new
        c.execute(
            "DELETE FROM idempotency WHERE tenant_id=$1 AND account=$2 AND key=$3 AND created_at < now() - make_interval(secs => $4)",
            &[&ctx.tenant, &ctx.me(), &key, &(IDEMPOTENCY_TTL as f64)],
        )
        .await
        .map_err(db)?;
        let mut tries = 0;
        let r = loop {
            let ins = c
                .execute(
                    "INSERT INTO idempotency (tenant_id, account, key, scope, body_sha, state) VALUES ($1,$2,$3,$4,$5,'running') ON CONFLICT DO NOTHING",
                    &[&ctx.tenant, &ctx.me(), &key, &scope, &body_sha],
                )
                .await
                .map_err(db)?;
            if ins == 1 {
                return Ok(IdemStart::New);
            }
            // the row can vanish between insert and select (aborted first request): try again
            match c
                .query_opt(
                    "SELECT scope, body_sha, state, status, response FROM idempotency WHERE tenant_id=$1 AND account=$2 AND key=$3",
                    &[&ctx.tenant, &ctx.me(), &key],
                )
                .await
                .map_err(db)?
            {
                Some(r) => break r,
                None if tries < 3 => tries += 1,
                None => {
                    return Err(BaseError::conflict("idempotency.in_progress", "this Idempotency-Key is changing state")
                        .hint("retry in a moment with the same key"));
                }
            }
        };
        let (sc, bs, st): (String, String, String) = (r.get(0), r.get(1), r.get(2));
        if sc != scope || bs != body_sha {
            return Err(BaseError::conflict("idempotency.conflict", "this Idempotency-Key was used for another request")
                .hint("use a new key for a new request"));
        }
        if st != "done" {
            // a request that ran longer than the slowest request can run was cut off (server
            // restart): its key is taken over by the repeat
            let taken = c
                .execute(
                    "UPDATE idempotency SET created_at=now() WHERE tenant_id=$1 AND account=$2 AND key=$3 AND state='running' AND created_at < now() - interval '15 minutes'",
                    &[&ctx.tenant, &ctx.me(), &key],
                )
                .await
                .map_err(db)?;
            if taken == 1 {
                return Ok(IdemStart::New);
            }
            return Err(BaseError::conflict("idempotency.in_progress", "the first request with this Idempotency-Key is still running")
                .hint("retry in a moment with the same key"));
        }
        let status: i32 = r.get(3);
        let response = r.get::<_, Option<Value>>(4).unwrap_or(Value::Null);
        if response == secret_result_answer() {
            return Err(secret_result_error());
        }
        Ok(IdemStart::Replay(status as u16, response))
    }

    /// Record the answer of an idempotent request.
    pub async fn idem_finish(&self, ctx: &Ctx, key: &str, status: u16, response: &Value) -> Result<()> {
        let c = self.client().await?;
        c.execute(
            "UPDATE idempotency SET state='done', status=$4, response=$5 WHERE tenant_id=$1 AND account=$2 AND key=$3",
            &[&ctx.tenant, &ctx.me(), &key, &(status as i32), response],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Forget a key whose request failed, so that it can be retried.
    pub async fn idem_abort(&self, ctx: &Ctx, key: &str) -> Result<()> {
        let c = self.client().await?;
        c.execute(
            "DELETE FROM idempotency WHERE tenant_id=$1 AND account=$2 AND key=$3 AND state='running'",
            &[&ctx.tenant, &ctx.me(), &key],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Move content held in the database to the file store; returns the number of blobs moved.
    pub async fn migrate_blobs(&self) -> Result<u64> {
        let fs = self.files()?;
        let c = self.client().await?;
        let mut moved = 0u64;
        loop {
            let keys: Vec<String> =
                c.query("SELECT sha256 FROM blob ORDER BY sha256 LIMIT 50", &[]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
            if keys.is_empty() {
                break;
            }
            for sha in keys {
                // one blob in memory at a time
                let Some(r) = c.query_opt("SELECT data FROM blob WHERE sha256=$1", &[&sha]).await.map_err(db)? else { continue };
                let data: Vec<u8> = r.get(0);
                // a file of that name with other bytes (a partial write, damage) is replaced
                // before the database copy goes
                let path = fs.blob_path(&sha);
                if path.is_file()
                    && !matches!(crate::files::FileStore::file_sha256(&path), Ok((h, n)) if h == sha && n == data.len() as u64)
                {
                    tracing::warn!(sha256 = %sha, "a blob file had other bytes than its name says; written again from the database");
                    std::fs::remove_file(&path)
                        .map_err(|e| BaseError::internal(format!("remove damaged blob file {}: {e}", path.display())))?;
                }
                let got = fs.put_bytes(&data).await?;
                if got != sha {
                    return Err(BaseError::internal(format!("blob {sha} has the hash {got}; left in the database")));
                }
                c.execute("DELETE FROM blob WHERE sha256=$1", &[&sha]).await.map_err(db)?;
                moved += 1;
            }
        }
        Ok(moved)
    }
}

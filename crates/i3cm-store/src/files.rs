//! File store: binary content addressed by SHA-256 as files on the data volume, plus the staging
//! area of uploads (one directory per upload with its parts and the assembled file).
//!
//! Layout below the root (`I3CM_DATA_DIR`):
//! * `blobs/<aa>/<bb>/<sha256>`: content, written once, never changed;
//! * `staging/<upload>/part-<n>`: parts of an open upload;
//! * `staging/<upload>/data`: the assembled file of a completed upload;
//! * `tmp/`: files being written (renamed into place when complete).

use i3cm_core::{BaseError, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Largest part of an upload (also the largest single-request upload).
pub const MAX_UPLOAD_PART: u64 = 64 << 20;
/// Largest file.
pub const MAX_UPLOAD_SIZE: u64 = 16 << 30;
/// Default lifetime of staged upload data (seconds; the store overrides it from `I3CM_TICKET_TTL`).
const UPLOAD_TTL: i64 = 24 * 3600;
/// Largest content given as base64 inside an order sent by a client (transition to handles).
pub const MAX_INLINE_CONTENT: usize = 1 << 20;
/// Time a stored idempotent answer is kept (seconds).
pub const IDEMPOTENCY_TTL: i64 = 24 * 3600;

fn io(what: &str, e: std::io::Error) -> BaseError {
    BaseError::internal(format!("file store: {what}: {e}"))
}

#[derive(Debug)]
pub struct FileStore {
    root: PathBuf,
    /// Seconds an upload may stay unassigned.
    pub ttl: i64,
}

/// A source of bytes being written: an async reader of chunks.
pub type Chunks<'a> = std::pin::Pin<Box<dyn futures_core::Stream<Item = std::result::Result<bytes::Bytes, std::io::Error>> + Send + 'a>>;

impl FileStore {
    /// Open the store below `root`; creates the directories and checks that they are writable.
    pub fn open(root: &Path) -> Result<FileStore> {
        for d in ["blobs", "staging", "tmp"] {
            std::fs::create_dir_all(root.join(d)).map_err(|e| io(&format!("create {}", root.join(d).display()), e))?;
        }
        let probe = root.join("tmp").join(format!(".probe-{}", uuid::Uuid::new_v4()));
        std::fs::write(&probe, b"").map_err(|e| io(&format!("{} is not writable", root.display()), e))?;
        let _ = std::fs::remove_file(&probe);
        Ok(FileStore { root: root.to_path_buf(), ttl: UPLOAD_TTL })
    }

    /// The store below `root` for naming its paths only: nothing is created, checked or written.
    pub fn at(root: &Path) -> FileStore {
        FileStore { root: root.to_path_buf(), ttl: UPLOAD_TTL }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blob_path(&self, sha: &str) -> PathBuf {
        let (a, b) = (sha.get(0..2).unwrap_or("00"), sha.get(2..4).unwrap_or("00"));
        self.root.join("blobs").join(a).join(b).join(sha)
    }

    pub fn has(&self, sha: &str) -> bool {
        self.blob_path(sha).is_file()
    }

    /// The file of a blob of one tenant: `blobs/<tenant>/<aa>/<bb>/<sha256>-<size>`. The same
    /// content in two tenants lies twice; purging a tenant removes `blobs/<tenant>/`.
    pub fn tenant_blob_path(&self, tenant: uuid::Uuid, sha: &str, size: i64) -> PathBuf {
        // a name that is no hash never leaves the tenant's directory (and names no file there)
        if !crate::restore::valid_sha(sha) || size < 0 {
            return self.root.join("blobs").join(tenant.to_string()).join("invalid-name");
        }
        let (a, b) = (&sha[0..2], &sha[2..4]);
        self.root.join("blobs").join(tenant.to_string()).join(a).join(b).join(format!("{sha}-{size}"))
    }

    /// The directory of a tenant's blobs.
    pub fn tenant_blob_dir(&self, tenant: uuid::Uuid) -> PathBuf {
        self.root.join("blobs").join(tenant.to_string())
    }

    /// Put a finished temporary file at the tenant blob of `sha` and `size` (kept if it exists).
    pub fn settle_tenant(&self, tmp: &Path, tenant: uuid::Uuid, sha: &str, size: i64) -> Result<()> {
        let dst = self.tenant_blob_path(tenant, sha, size);
        if dst.is_file() {
            let _ = std::fs::remove_file(tmp);
            return Ok(());
        }
        std::fs::create_dir_all(dst.parent().expect("blob dir")).map_err(|e| io("create blob dir", e))?;
        std::fs::rename(tmp, &dst).map_err(|e| io("store blob", e))
    }

    /// Link (or copy) a file at the tenant blob of `sha` and `size`; the source stays.
    pub fn link_tenant(&self, src: &Path, tenant: uuid::Uuid, sha: &str, size: i64) -> Result<()> {
        let dst = self.tenant_blob_path(tenant, sha, size);
        if dst.is_file() {
            return Ok(());
        }
        std::fs::create_dir_all(dst.parent().expect("blob dir")).map_err(|e| io("create blob dir", e))?;
        match std::fs::hard_link(src, &dst) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(_) => {
                let tmp = self.tmp();
                let res =
                    std::fs::copy(src, &tmp).and_then(|_| std::fs::File::open(&tmp)?.sync_all()).and_then(|_| std::fs::rename(&tmp, &dst));
                if res.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                res.map_err(|e| io("store blob", e))
            }
        }
    }

    /// Copy a file from outside the data directory to the tenant blob of `sha` and `size`,
    /// checking both while copying: written to a temporary file, hashed in the same pass, put in
    /// place only when it matches. The outer error is a fault of the data directory; the inner
    /// one names what is wrong with the source (`missing`, `unreadable`, `size`, `hash`).
    pub fn copy_tenant_checked(
        &self,
        src: &Path,
        tenant: uuid::Uuid,
        sha: &str,
        size: i64,
    ) -> Result<std::result::Result<(), &'static str>> {
        use std::io::{Read, Write};
        let dst = self.tenant_blob_path(tenant, sha, size);
        if dst.is_file() {
            return Ok(Ok(()));
        }
        let Ok(mut f) = std::fs::File::open(src) else {
            return Ok(Err("missing"));
        };
        let tmp = self.tmp();
        std::fs::create_dir_all(tmp.parent().expect("tmp dir")).map_err(|e| io("create tmp dir", e))?;
        let mut out = std::fs::File::create(&tmp).map_err(|e| io("create tmp file", e))?;
        let res: Result<std::result::Result<(), &'static str>> = (|| {
            let mut h = <sha2::Sha256 as sha2::Digest>::new();
            let mut buf = vec![0u8; 1 << 20];
            let mut n: i64 = 0;
            loop {
                let k = match f.read(&mut buf) {
                    Ok(k) => k,
                    Err(_) => return Ok(Err("unreadable")),
                };
                if k == 0 {
                    break;
                }
                n += k as i64;
                if n > size {
                    return Ok(Err("size"));
                }
                sha2::Digest::update(&mut h, &buf[..k]);
                out.write_all(&buf[..k]).map_err(|e| io("write blob", e))?;
            }
            if n != size {
                return Ok(Err("size"));
            }
            if hex::encode(sha2::Digest::finalize(h)) != sha {
                return Ok(Err("hash"));
            }
            out.sync_all().map_err(|e| io("write blob", e))?;
            std::fs::create_dir_all(dst.parent().expect("blob dir")).map_err(|e| io("create blob dir", e))?;
            std::fs::rename(&tmp, &dst).map_err(|e| io("store blob", e))?;
            Ok(Ok(()))
        })();
        if !matches!(res, Ok(Ok(()))) {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }

    /// Write a stream to a temporary file, at most `limit` bytes (upload endpoint).
    pub async fn write_upload(&self, body: Chunks<'_>, limit: u64) -> Result<(PathBuf, String, u64)> {
        self.write_stream(body, limit, "upload.too_large").await
    }

    /// The directory of an upload session's parts.
    pub fn session_dir(&self, session: &str) -> PathBuf {
        self.root.join("staging").join(format!("session-{session}"))
    }

    /// Concatenate the parts 1..=count of a session into a temporary file; returns path, SHA-256
    /// and size.
    pub async fn assemble_session(&self, session: &str, count: i32) -> Result<(PathBuf, String, u64)> {
        let dir = self.session_dir(session);
        let tmp = self.tmp();
        let res: Result<(String, u64)> = async {
            let mut out = tokio::fs::File::create(&tmp).await.map_err(|e| io("create", e))?;
            let mut h = Sha256::new();
            let mut size: u64 = 0;
            let mut buf = vec![0u8; 1 << 20];
            for n in 1..=count {
                let mut f = tokio::fs::File::open(dir.join(format!("part-{n}"))).await.map_err(|_| {
                    BaseError::invalid("upload.part_missing", "a part of the session is missing").with("part", n.to_string())
                })?;
                loop {
                    let k = f.read(&mut buf).await.map_err(|e| io("read part", e))?;
                    if k == 0 {
                        break;
                    }
                    h.update(&buf[..k]);
                    out.write_all(&buf[..k]).await.map_err(|e| io("write", e))?;
                    size += k as u64;
                }
            }
            out.sync_all().await.map_err(|e| io("sync", e))?;
            Ok((hex::encode(h.finalize()), size))
        }
        .await;
        match res {
            Ok((sha, size)) => Ok((tmp, sha, size)),
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                Err(e)
            }
        }
    }

    /// Keep a written part of a session.
    pub fn keep_session_part(&self, session: &str, n: i32, tmp: &Path) -> Result<()> {
        let dir = self.session_dir(session);
        std::fs::create_dir_all(&dir).map_err(|e| io("create staging", e))?;
        std::fs::rename(tmp, dir.join(format!("part-{n}"))).map_err(|e| io("keep part", e))
    }

    /// SHA-256 and size of a kept part of a session, if any (read in a blocking task).
    pub async fn session_part_sha256(&self, session: &str, n: i32) -> Result<Option<(String, u64)>> {
        let p = self.session_dir(session).join(format!("part-{n}"));
        tokio::task::spawn_blocking(move || match Self::file_sha256(&p) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io("read part", e)),
        })
        .await
        .map_err(|e| BaseError::internal(format!("hash task: {e}")))?
    }

    /// Remove a kept part of a session (its count did not commit).
    pub fn drop_session_part(&self, session: &str, n: i32) {
        let _ = std::fs::remove_file(self.session_dir(session).join(format!("part-{n}")));
    }

    /// Remove a session with its parts.
    pub fn remove_session(&self, session: &str) {
        let _ = std::fs::remove_dir_all(self.session_dir(session));
    }

    fn tmp(&self) -> PathBuf {
        self.root.join("tmp").join(uuid::Uuid::new_v4().to_string())
    }

    fn staging(&self, upload: &str) -> PathBuf {
        self.root.join("staging").join(upload)
    }

    /// Move a finished temporary file to the blob of its hash (kept if the blob exists).
    fn settle(&self, tmp: &Path, sha: &str) -> Result<()> {
        let dst = self.blob_path(sha);
        if dst.is_file() {
            let _ = std::fs::remove_file(tmp);
            return Ok(());
        }
        std::fs::create_dir_all(dst.parent().expect("blob dir")).map_err(|e| io("create blob dir", e))?;
        std::fs::rename(tmp, &dst).map_err(|e| io("store blob", e))
    }

    /// Refresh the age of an existing blob, so `gc_blobs` keeps it while an order is about to
    /// refer to it.
    pub fn touch(&self, sha: &str) {
        if let Ok(f) = std::fs::File::options().write(true).open(self.blob_path(sha)) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
    }

    /// SHA-256 and size of a file, read once.
    pub fn file_sha256(path: &Path) -> std::io::Result<(String, u64)> {
        use std::io::Read;
        let mut f = std::fs::File::open(path)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut n = 0u64;
        loop {
            let k = f.read(&mut buf)?;
            if k == 0 {
                break;
            }
            h.update(&buf[..k]);
            n += k as u64;
        }
        Ok((hex::encode(h.finalize()), n))
    }

    /// Store bytes; returns their SHA-256.
    pub async fn put_bytes(&self, data: &[u8]) -> Result<String> {
        let sha = hex::encode(Sha256::digest(data));
        if self.has(&sha) {
            self.touch(&sha);
            return Ok(sha);
        }
        let tmp = self.tmp();
        let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| io("create", e))?;
        f.write_all(data).await.map_err(|e| io("write", e))?;
        f.sync_all().await.map_err(|e| io("sync", e))?;
        drop(f);
        self.settle(&tmp, &sha)?;
        Ok(sha)
    }

    /// Put bytes into the staging area under a new id (linked into the blobs by `promote` when
    /// the order using them commits; never-used ids are swept like unassigned uploads). Always
    /// staged, also when the blob exists now: the blob collector may remove an unreferenced blob
    /// before the order's reference is committed, and the staged copy then restores it.
    pub async fn stage_bytes(&self, data: &[u8]) -> Result<(Option<String>, String)> {
        let sha = hex::encode(Sha256::digest(data));
        let id = format!("inline-{}", uuid::Uuid::new_v4());
        let dir = self.staging(&id);
        tokio::fs::create_dir_all(&dir).await.map_err(|e| io("create staging", e))?;
        let mut f = tokio::fs::File::create(dir.join("data")).await.map_err(|e| io("create", e))?;
        f.write_all(data).await.map_err(|e| io("write", e))?;
        f.sync_all().await.map_err(|e| io("sync", e))?;
        Ok((Some(id), sha))
    }

    /// Write a stream to a temporary file, at most `limit` bytes; returns path, SHA-256 and size.
    async fn write_stream(&self, mut body: Chunks<'_>, limit: u64, too_large: &str) -> Result<(PathBuf, String, u64)> {
        use futures_util::StreamExt;
        let tmp = self.tmp();
        let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| io("create", e))?;
        let mut h = Sha256::new();
        let mut size: u64 = 0;
        while let Some(chunk) = body.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(BaseError::invalid("upload.interrupted", "the body ended before it was complete")
                        .hint("send the same part again")
                        .with("detail", e.to_string()));
                }
            };
            size += chunk.len() as u64;
            if size > limit {
                drop(f);
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(BaseError::invalid(too_large, "the body is larger than allowed").hint("split the file into parts of at most this size (POST /upload/{tenant}/sessions, then PUT …/sessions/{s}/parts/{n})").with("limit", limit.to_string()));
            }
            h.update(&chunk);
            if let Err(e) = f.write_all(&chunk).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(io("write", e));
            }
        }
        if let Err(e) = f.sync_all().await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(io("sync", e));
        }
        Ok((tmp, hex::encode(h.finalize()), size))
    }

    /// Store a stream as a blob; returns its SHA-256 and size.
    pub async fn put_stream(&self, body: Chunks<'_>, limit: u64) -> Result<(String, u64)> {
        let (tmp, sha, size) = self.write_stream(body, limit, "content.too_large").await?;
        self.settle(&tmp, &sha)?;
        Ok((sha, size))
    }

    /// Write a part of an upload to a temporary file; returns path, SHA-256 and size. The caller
    /// compares with an existing part before keeping it (see `Store::put_upload_part`).
    pub async fn write_part(&self, body: Chunks<'_>) -> Result<(PathBuf, String, u64)> {
        self.write_stream(body, MAX_UPLOAD_PART, "upload.part_too_large").await
    }

    /// Put a written part in place.
    pub fn keep_part(&self, upload: &str, n: i32, tmp: &Path) -> Result<()> {
        let dir = self.staging(upload);
        std::fs::create_dir_all(&dir).map_err(|e| io("create staging", e))?;
        std::fs::rename(tmp, dir.join(format!("part-{n}"))).map_err(|e| io("keep part", e))
    }

    /// Remove a kept part (its row did not commit).
    pub fn remove_part(&self, upload: &str, n: i32) {
        let _ = std::fs::remove_file(self.staging(upload).join(format!("part-{n}")));
    }

    pub fn drop_tmp(&self, tmp: &Path) {
        let _ = std::fs::remove_file(tmp);
    }

    /// Place a whole file (single-request upload) as the assembled file of an upload.
    pub fn keep_data(&self, upload: &str, tmp: &Path) -> Result<()> {
        let dir = self.staging(upload);
        std::fs::create_dir_all(&dir).map_err(|e| io("create staging", e))?;
        std::fs::rename(tmp, dir.join("data")).map_err(|e| io("keep upload", e))
    }

    /// Write a whole file (single-request upload) to a temporary file.
    pub async fn write_single(&self, body: Chunks<'_>) -> Result<(PathBuf, String, u64)> {
        self.write_stream(body, MAX_UPLOAD_PART, "upload.part_too_large").await
    }

    /// Concatenate parts 1..=count into the assembled file; returns SHA-256 and size. The parts
    /// stay until `drop_parts` (a failed checksum keeps the upload open).
    pub async fn assemble(&self, upload: &str, count: i32) -> Result<(String, u64)> {
        let tmp = self.tmp();
        let res = self.assemble_into(upload, count, &tmp).await;
        if res.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
        res
    }

    async fn assemble_into(&self, upload: &str, count: i32, tmp: &Path) -> Result<(String, u64)> {
        let dir = self.staging(upload);
        let mut out = tokio::fs::File::create(tmp).await.map_err(|e| io("create", e))?;
        let mut h = Sha256::new();
        let mut size: u64 = 0;
        let mut buf = vec![0u8; 1 << 20];
        for n in 1..=count {
            let mut f = tokio::fs::File::open(dir.join(format!("part-{n}"))).await.map_err(|e| io("open part", e))?;
            loop {
                let k = f.read(&mut buf).await.map_err(|e| io("read part", e))?;
                if k == 0 {
                    break;
                }
                h.update(&buf[..k]);
                out.write_all(&buf[..k]).await.map_err(|e| io("write", e))?;
                size += k as u64;
            }
        }
        out.sync_all().await.map_err(|e| io("sync", e))?;
        drop(out);
        std::fs::rename(tmp, dir.join("data")).map_err(|e| io("assemble", e))?;
        Ok((hex::encode(h.finalize()), size))
    }

    /// Remove the parts of an upload (after it was assembled).
    pub fn drop_parts(&self, upload: &str, count: i32) {
        let dir = self.staging(upload);
        for n in 1..=count {
            let _ = std::fs::remove_file(dir.join(format!("part-{n}")));
        }
    }

    /// Remove the assembled file of an upload (failed checksum).
    pub fn drop_data(&self, upload: &str) {
        let _ = std::fs::remove_file(self.staging(upload).join("data"));
    }

    /// Make the assembled file of an upload the blob of `sha` (hard link; the staging copy is
    /// removed later by the sweep, so a rolled back order can use the upload again).
    pub fn promote(&self, upload: &str, sha: &str) -> Result<()> {
        let src = self.staging(upload).join("data");
        let dst = self.blob_path(sha);
        if dst.is_file() {
            self.touch(sha);
            return Ok(());
        }
        std::fs::create_dir_all(dst.parent().expect("blob dir")).map_err(|e| io("create blob dir", e))?;
        match std::fs::hard_link(&src, &dst) {
            // the link shares the staged file's age: refresh it, or the collector sees an old blob
            Ok(()) => {
                self.touch(sha);
                Ok(())
            }
            // another order stored the same content at the same moment
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(_) => {
                // other file system: copy, then rename into place
                let tmp = self.tmp();
                let res =
                    std::fs::copy(&src, &tmp).and_then(|_| std::fs::File::open(&tmp)?.sync_all()).and_then(|_| std::fs::rename(&tmp, &dst));
                if res.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                res.map_err(|e| io("store blob", e))
            }
        }
    }

    /// Whether the assembled file of an upload is in the staging area.
    pub fn has_staged(&self, upload: &str) -> bool {
        self.staging(upload).join("data").is_file()
    }

    /// Remove the staging directory of an upload.
    pub fn remove_staging(&self, upload: &str) {
        let _ = std::fs::remove_dir_all(self.staging(upload));
    }

    /// Age of the staging directory of an upload.
    pub fn staging_age(&self, upload: &str) -> Option<std::time::Duration> {
        std::fs::metadata(self.staging(upload)).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok())
    }

    /// Upload ids that have a staging directory.
    pub fn staged(&self) -> Vec<String> {
        std::fs::read_dir(self.root.join("staging"))
            .map(|d| d.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).collect())
            .unwrap_or_default()
    }

    /// Remove temporary files older than an hour (interrupted writes).
    pub fn clean_tmp(&self) {
        if let Ok(d) = std::fs::read_dir(self.root.join("tmp")) {
            for e in d.filter_map(|e| e.ok()) {
                let old = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|a| a.as_secs() > 3600)
                    .unwrap_or(false);
                if old {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    /// Read a whole blob.
    pub async fn read(&self, sha: &str) -> Result<Vec<u8>> {
        tokio::fs::read(self.blob_path(sha)).await.map_err(|e| io("read blob", e))
    }
}

//! Precompiled components (`<dir>/.cache/<sha256>-<engine hash>.cwasm`), for module code
//! (`<modules dir>/.cache`) and for workers (`<modules dir>/workers/.cache`).
//!
//! The engine hash stands for the wasmtime version and its settings (and, for module code, the
//! kernel version): another one compiles again. Native code is loaded from here, so a file only
//! counts when it carries a valid HMAC-SHA256 under the instance's secret (`instance_secret` in
//! the database, shared by every server on the same database): a file is the 32-byte tag
//! followed by the precompiled code. The directory is opened once and checked on its descriptor;
//! every file step (open, stat, unlink, rename, listing) is relative to that descriptor. A file is
//! read once, through a descriptor opened without following links, its owner and mode checked on
//! that descriptor, the tag checked over the bytes read, and the code deserialized from those same
//! bytes (no second open). A file with a bad tag is removed and the code compiled again; a broken
//! cache never stops a start. Files are written to a temporary file and renamed, so several
//! servers on one directory never see half a file.

use std::path::PathBuf;
use std::time::Duration;
use wasmtime::Engine;
use wasmtime::component::Component;

/// Whether the cache is switched off: `I3CM_WASM_CACHE=off` for module code and workers,
/// `I3CM_WORKER_CACHE=off` for workers only (any case).
pub fn off(worker: bool) -> bool {
    let is_off =
        |name: &str| std::env::var(name).is_ok_and(|v| v.trim().eq_ignore_ascii_case("off"));
    switched_off(
        is_off("I3CM_WASM_CACHE"),
        is_off("I3CM_WORKER_CACHE"),
        worker,
    )
}

/// [`off`] from the two settings.
pub fn switched_off(wasm_off: bool, worker_off: bool, worker: bool) -> bool {
    wasm_off || (worker && worker_off)
}

/// Default bound of a cache directory's precompiled files, in MiB.
pub const DEFAULT_MAX_MB: u64 = 2048;

/// The bound of a cache directory in bytes: `I3CM_WASM_CACHE_MAX_MB` (whole MiB, at least 1),
/// otherwise [`DEFAULT_MAX_MB`]. A value that is no number is logged and the default used.
pub fn max_bytes() -> u64 {
    match std::env::var("I3CM_WASM_CACHE_MAX_MB") {
        Err(_) => DEFAULT_MAX_MB << 20,
        Ok(v) => match v.trim().parse::<u64>() {
            Ok(n) if n >= 1 => n.saturating_mul(1 << 20),
            _ => {
                tracing::warn!(value = %v, "I3CM_WASM_CACHE_MAX_MB is not a whole number of MiB (at least 1); using {DEFAULT_MAX_MB}");
                DEFAULT_MAX_MB << 20
            }
        },
    }
}

pub(crate) struct Cache {
    dir: PathBuf,
    engine: Engine,
    hash: String,
    /// The HMAC key; `None`: no cache (every start compiles).
    key: Option<[u8; 32]>,
    /// What is cached, for the log (`module`, `worker`).
    what: &'static str,
    /// Bytes of precompiled files the directory may hold in all; files in use count toward it but
    /// stay even above it.
    pub(crate) max_bytes: u64,
    /// A bad cache directory was logged already (once per cache, not once per component).
    warned: std::sync::atomic::AtomicBool,
}

/// A `Hasher` over SHA-256: the same bytes give the same name with every Rust release (the
/// standard library's hasher is not stable across releases).
struct StableHasher(sha2::Sha256);

impl std::hash::Hasher for StableHasher {
    fn write(&mut self, bytes: &[u8]) {
        sha2::Digest::update(&mut self.0, bytes);
    }

    fn finish(&self) -> u64 {
        let d = sha2::Digest::finalize(self.0.clone());
        u64::from_be_bytes(d[..8].try_into().expect("8 bytes"))
    }
}

/// The cache directory: missing, the server's own (opened, its descriptor), or anything else.
#[cfg(unix)]
enum DirState {
    Missing,
    Ok(rustix::fd::OwnedFd),
    Bad,
}

/// Bytes of a cache file read at most.
const MAX_CACHE_FILE: u64 = 1 << 30;
/// Temporary files of the cache older than this are removed.
const CACHE_TMP_AGE: Duration = Duration::from_secs(3600);
/// This engine's cache files no component of this process uses are removed after this age:
/// another live process of the same engine on the volume may still use them (a hit refreshes the
/// time). The size bound never removes a younger file either.
const CACHE_UNUSED_AGE: Duration = Duration::from_secs(3600);
/// Cache files of other engines (wasmtime or kernel versions) are removed after this long unchanged.
const CACHE_FOREIGN_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Domain marker of the tag of a cache file (version 3 of the format).
const CACHE_MAC_DOMAIN: &[u8] = b"i3cm-cwasm-v3";

/// HMAC-SHA256 (RFC 2104).
fn hmac_sha256(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    let mut k = [0u8; 64];
    k[..32].copy_from_slice(key);
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let inner = sha2::Sha256::new()
        .chain_update(&ipad)
        .chain_update(data)
        .finalize();
    sha2::Sha256::new()
        .chain_update(&opad)
        .chain_update(inner)
        .finalize()
        .into()
}

/// Equal without an early exit.
fn same_tag(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A file of the cache directory: name, age, size.
#[cfg(unix)]
struct Entry {
    name: String,
    age: Duration,
    size: u64,
}

impl Cache {
    /// The cache in `dir` (the `.cache` directory itself). `salt` is mixed into the engine hash
    /// (the kernel version for module code; empty for workers).
    pub(crate) fn new(
        dir: PathBuf,
        engine: &Engine,
        key: Option<[u8; 32]>,
        salt: &str,
        what: &'static str,
    ) -> Cache {
        use std::hash::{Hash, Hasher};
        let mut h = StableHasher(<sha2::Sha256 as sha2::Digest>::new());
        engine.precompile_compatibility_hash().hash(&mut h);
        if !salt.is_empty() {
            salt.hash(&mut h);
        }
        Cache {
            dir,
            engine: engine.clone(),
            hash: format!("{:016x}", h.finish()),
            key,
            what,
            max_bytes: max_bytes(),
            warned: Default::default(),
        }
    }

    /// Log a cache directory that is not the server's own, once per cache.
    fn warn_bad_dir(&self, doing: &str) {
        if !self.warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::warn!(dir = %self.dir.display(), "cache directory of precompiled {}s is not the server's own (a link, another owner or writable by others); {doing}", self.what);
        }
    }

    pub(crate) fn file_name(&self, sha: &str) -> String {
        format!("{sha}-{}.cwasm", self.hash)
    }

    /// The tag of a cache file: HMAC over a domain marker, the sha256 and the engine hash (each
    /// with its length) and the code, so that a file is valid only for the code and engine it was
    /// made for (a valid file of A renamed to B's name is refused).
    fn mac(&self, key: &[u8; 32], sha: &str, code: &[u8]) -> [u8; 32] {
        let mut m = Vec::with_capacity(code.len() + 128);
        for part in [CACHE_MAC_DOMAIN, sha.as_bytes(), self.hash.as_bytes()] {
            m.extend_from_slice(&(part.len() as u64).to_be_bytes());
            m.extend_from_slice(part);
        }
        m.extend_from_slice(code);
        hmac_sha256(key, &m)
    }

    /// The cache directory, opened once and checked on its descriptor: a real directory (the last
    /// path step is not followed if it is a link), of this process's user, not writable by group
    /// or others. Every later step works relative to this descriptor, so swapping the path
    /// afterwards changes nothing. `create`: a missing directory is made with mode 0700.
    #[cfg(unix)]
    fn open_dir(&self, create: bool) -> DirState {
        use rustix::fs::{CWD, FileType, Mode, OFlags, fstat, mkdirat, openat};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = match openat(CWD, &self.dir, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) if create => {
                match mkdirat(CWD, &self.dir, Mode::from_raw_mode(0o700)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(_) => return DirState::Bad,
                }
                match openat(CWD, &self.dir, flags, Mode::empty()) {
                    Ok(fd) => fd,
                    Err(_) => return DirState::Bad,
                }
            }
            Err(rustix::io::Errno::NOENT) => return DirState::Missing,
            Err(_) => return DirState::Bad,
        };
        let Ok(st) = fstat(&fd) else {
            return DirState::Bad;
        };
        let uid = unsafe { libc::geteuid() };
        if FileType::from_raw_mode(st.st_mode) == FileType::Directory
            && st.st_uid == uid
            && st.st_mode & 0o022 == 0
        {
            DirState::Ok(fd)
        } else {
            DirState::Bad
        }
    }

    /// The component of this code (`sha`: its sha256 or its package's): from the cache, or
    /// compiled (and kept). `true`: compiled.
    pub(crate) fn component(&self, sha: &str, wasm: &[u8]) -> wasmtime::Result<(Component, bool)> {
        #[cfg(unix)]
        if let Some(key) = &self.key {
            return self.component_cached(key, sha, wasm);
        }
        Ok((Component::new(&self.engine, wasm)?, true))
    }

    #[cfg(unix)]
    fn component_cached(
        &self,
        key: &[u8; 32],
        sha: &str,
        wasm: &[u8],
    ) -> wasmtime::Result<(Component, bool)> {
        let what = self.what;
        let name = self.file_name(sha);
        let dir = match self.open_dir(false) {
            DirState::Bad => {
                // not our own directory (a link, another owner, writable by others): neither read
                // nor write anything there
                self.warn_bad_dir("compiling without the cache");
                return Ok((Component::new(&self.engine, wasm)?, true));
            }
            DirState::Missing => None,
            DirState::Ok(fd) => Some(fd),
        };
        if let Some(fd) = &dir
            && let Some((bytes, file)) = self.read_at(fd, &name)
        {
            let (tag, code) = bytes.split_at(bytes.len().min(32));
            if tag.len() == 32 && same_tag(tag, &self.mac(key, sha, code)) {
                // SAFETY: the bytes carry the instance's HMAC over this code's sha256, this
                // engine's hash and the code: a server of this instance made them with
                // `precompile_component` for this code and engine
                match unsafe { Component::deserialize(&self.engine, code) } {
                    Ok(c) => {
                        // a hit marks the file as used (best effort): other processes of this
                        // engine prune only files unchanged for an hour
                        let _ = file.set_modified(std::time::SystemTime::now());
                        return Ok((c, false));
                    }
                    Err(e) => {
                        tracing::warn!(file = %name, "precompiled {what} not usable, compiling again: {e:#}")
                    }
                }
            } else {
                tracing::warn!(file = %name, "precompiled {what} without a valid signature of this instance (or too short); removed, compiling again");
            }
            let _ = rustix::fs::unlinkat(fd, name.as_str(), rustix::fs::AtFlags::empty());
        }
        let code = self.engine.precompile_component(wasm)?;
        // SAFETY: just made by this engine
        let comp = unsafe { Component::deserialize(&self.engine, &code)? };
        let mut file = self.mac(key, sha, &code).to_vec();
        file.extend_from_slice(&code);
        let stored = match dir {
            Some(fd) => Self::store_at(&fd, &name, &file),
            None => match self.open_dir(true) {
                DirState::Ok(fd) => Self::store_at(&fd, &name, &file),
                _ => Err(std::io::Error::other(
                    "the cache directory is not the server's own",
                )),
            },
        };
        if let Err(e) = stored {
            tracing::warn!(file = %name, "precompiled {what} not kept: {e}");
        }
        Ok((comp, true))
    }

    /// The bytes of a cache file in the directory `dir`, read through one descriptor: not a link,
    /// a regular file of this process's user that nobody else may write. `None`: not there or not
    /// acceptable (removed, logged).
    #[cfg(unix)]
    fn read_at(&self, dir: &rustix::fd::OwnedFd, name: &str) -> Option<(Vec<u8>, std::fs::File)> {
        use rustix::fs::{AtFlags, Mode, OFlags, openat};
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
        let what = self.what;
        let uid = unsafe { libc::geteuid() };
        let fd = match openat(
            dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return None,
            Err(e) => {
                tracing::warn!(file = %name, "precompiled {what} not opened (a link?), compiling again: {e}");
                let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
                return None;
            }
        };
        let mut f = std::fs::File::from(fd);
        let m = f.metadata().ok()?;
        if !m.is_file() || m.uid() != uid || m.mode() & 0o022 != 0 || m.len() > MAX_CACHE_FILE {
            tracing::warn!(file = %name, "precompiled {what} not of this server or writable by others; removed, compiling again");
            let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
            return None;
        }
        let mut b = Vec::with_capacity(m.len() as usize);
        f.by_ref().take(MAX_CACHE_FILE).read_to_end(&mut b).ok()?;
        Some((b, f))
    }

    /// Write a cache file in `dir`: a new temporary file (mode 0600, never an existing one or a
    /// link), then renamed in the same directory (atomic: a reader sees the old file or the new).
    #[cfg(unix)]
    fn store_at(dir: &rustix::fd::OwnedFd, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        use rustix::fs::{Mode, OFlags, openat, renameat};
        use std::io::Write;
        let tmp = format!(".tmp-{}", uuid::Uuid::new_v4().simple());
        let fd = openat(
            dir,
            tmp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        let mut f = std::fs::File::from(fd);
        let written = f
            .write_all(bytes)
            .and_then(|_| f.sync_all())
            .and_then(|_| renameat(dir, tmp.as_str(), dir, name).map_err(std::io::Error::from));
        if written.is_err() {
            // a failed write leaves no temporary file behind
            let _ = rustix::fs::unlinkat(dir, tmp.as_str(), rustix::fs::AtFlags::empty());
        }
        written
    }

    /// The files in the cache directory with their age and size (not following links), for
    /// cleanup; only in the server's own directory, otherwise nothing (logged).
    #[cfg(unix)]
    fn entries(&self) -> Option<(rustix::fd::OwnedFd, Vec<Entry>)> {
        let fd = match self.open_dir(false) {
            DirState::Ok(fd) => fd,
            DirState::Missing => return None,
            DirState::Bad => {
                self.warn_bad_dir("not cleaned up");
                return None;
            }
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let mut out = vec![];
        for e in rustix::fs::Dir::read_from(&fd).ok()?.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name == "." || name == ".." {
                continue;
            }
            let (age, size) =
                rustix::fs::statat(&fd, name.as_str(), rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                    .map(|st| {
                        (
                            Duration::from_secs((now - st.st_mtime as i64).max(0) as u64),
                            st.st_size.max(0) as u64,
                        )
                    })
                    .unwrap_or_default();
            out.push(Entry { name, age, size });
        }
        Some((fd, out))
    }

    /// Remove the cache files of a package (every engine) at once: its signature check failed or
    /// it is no longer trusted. A file a component of this process loaded (`keep`) stays.
    /// With the cache switched off nothing is removed (another container may use it).
    pub(crate) fn drop_package(&self, sha: &str, keep: &std::collections::BTreeSet<String>) {
        if self.key.is_none() {
            return;
        }
        #[cfg(unix)]
        {
            let Some((fd, entries)) = self.entries() else {
                return;
            };
            let prefix = format!("{sha}-");
            for e in entries {
                if e.name.starts_with(&prefix)
                    && e.name.ends_with(".cwasm")
                    && !keep.contains(&e.name)
                {
                    tracing::info!(file = %e.name, "precompiled {} of a package no longer trusted removed", self.what);
                    let _ =
                        rustix::fs::unlinkat(&fd, e.name.as_str(), rustix::fs::AtFlags::empty());
                }
            }
        }
        #[cfg(not(unix))]
        let _ = (sha, keep);
    }

    /// Remove what nobody uses any more: this engine's cache files not named in `keep` once they
    /// are unchanged for an hour (another live process of the same engine on the volume may still
    /// use a younger one; a hit refreshes the time), temporary files older than an hour, and files
    /// of other engines unchanged for 30 days (a rolling deploy keeps the other version's cache).
    /// Then the size bound: while the precompiled files left (those in use included) hold more
    /// than `max_bytes`, the oldest file not in `keep` and unchanged for an hour goes; files in
    /// use here, and files young enough that another container may be using them, stay even
    /// above the bound (logged). With the cache switched off nothing is removed.
    pub(crate) fn prune(&self, keep: &std::collections::BTreeSet<String>) {
        if self.key.is_none() {
            return;
        }
        #[cfg(unix)]
        {
            let Some((fd, entries)) = self.entries() else {
                return;
            };
            let ours = format!("-{}.cwasm", self.hash);
            let mut left = vec![];
            for e in entries {
                let remove = if e.name.starts_with(".tmp-") {
                    e.age > CACHE_TMP_AGE
                } else if e.name.ends_with(&ours) {
                    !keep.contains(&e.name) && e.age > CACHE_UNUSED_AGE
                } else if e.name.ends_with(".cwasm") {
                    e.age > CACHE_FOREIGN_AGE
                } else {
                    false
                };
                if remove {
                    let _ =
                        rustix::fs::unlinkat(&fd, e.name.as_str(), rustix::fs::AtFlags::empty());
                } else if e.name.ends_with(".cwasm") {
                    left.push(e);
                }
            }
            let mut total: u64 = left.iter().map(|e| e.size).sum();
            if total <= self.max_bytes {
                return;
            }
            // oldest first; files in use by this process, and files another live container may use
            // (a hit refreshes the time), are never removed for the bound
            left.sort_by(|a, b| b.age.cmp(&a.age).then_with(|| a.name.cmp(&b.name)));
            for e in left.iter().filter(|e| !keep.contains(&e.name) && e.age > CACHE_UNUSED_AGE) {
                if total <= self.max_bytes {
                    break;
                }
                if rustix::fs::unlinkat(&fd, e.name.as_str(), rustix::fs::AtFlags::empty()).is_ok()
                {
                    tracing::info!(file = %e.name, bytes = e.size, "precompiled {} removed: the cache is over its size bound (I3CM_WASM_CACHE_MAX_MB)", self.what);
                    total = total.saturating_sub(e.size);
                }
            }
            if total > self.max_bytes {
                tracing::warn!(
                    bytes = total,
                    max = self.max_bytes,
                    "the precompiled {}s in use (here or, used within the hour, by another container) exceed the cache's size bound (I3CM_WASM_CACHE_MAX_MB); they are kept",
                    self.what
                );
            }
        }
        #[cfg(not(unix))]
        let _ = keep;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// RFC 4231, test case 1: key 0x0b × 20 (zero-padded to 32 bytes, which HMAC does anyway up
    /// to the block size), data "Hi There".
    #[test]
    fn hmac_sha256_known_answer() {
        let mut key = [0u8; 32];
        key[..20].fill(0x0b);
        assert_eq!(
            hex::encode(hmac_sha256(&key, b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    fn engine() -> Engine {
        let mut cfg = wasmtime::Config::new();
        cfg.epoch_interruption(true);
        Engine::new(&cfg).unwrap()
    }

    /// Two small, different components (text format; wasmtime parses it).
    const A: &str = "(component (core module (func (export \"a\"))))";
    const B: &str = "(component (core module (func (export \"b\")) (func (export \"c\"))))";

    fn sha(s: &str) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(s.as_bytes()))
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "i3cm-cache-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d.join(".cache")
    }

    fn cwasm(dir: &std::path::Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .map(|r| {
                r.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.ends_with(".cwasm"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    fn age(path: &std::path::Path, secs: u64) {
        let t = std::time::SystemTime::now() - Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    #[test]
    fn switches() {
        assert!(!switched_off(false, false, false));
        assert!(!switched_off(false, false, true));
        assert!(
            switched_off(true, false, false),
            "I3CM_WASM_CACHE=off: module code"
        );
        assert!(
            switched_off(true, false, true),
            "I3CM_WASM_CACHE=off: workers as well"
        );
        assert!(
            !switched_off(false, true, false),
            "I3CM_WORKER_CACHE=off leaves module code alone"
        );
        assert!(switched_off(false, true, true));
    }

    /// Miss, then hit; the file is named after the code's sha256 and the engine hash.
    #[test]
    fn miss_then_hit() {
        let dir = tmpdir("hit");
        let e = engine();
        let c = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.2", "module");
        let (_, fresh) = c.component(&sha(A), A.as_bytes()).unwrap();
        assert!(fresh, "first load compiles");
        assert_eq!(cwasm(&dir), vec![c.file_name(&sha(A))]);
        let (_, fresh) = c.component(&sha(A), A.as_bytes()).unwrap();
        assert!(!fresh, "second load is a hit");
        // a second cache on the same directory (another server of the instance) hits as well
        let other = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.2", "module");
        assert!(!other.component(&sha(A), A.as_bytes()).unwrap().1);
        // other code: its own file
        assert!(c.component(&sha(B), B.as_bytes()).unwrap().1);
        assert_eq!(cwasm(&dir).len(), 2);
        // without a key (switched off): nothing read, nothing written
        let none_dir = tmpdir("off");
        let off = Cache::new(none_dir.clone(), &e, None, "0.12.2", "module");
        assert!(off.component(&sha(A), A.as_bytes()).unwrap().1);
        assert!(off.component(&sha(A), A.as_bytes()).unwrap().1);
        assert!(!none_dir.exists(), "no cache directory without a key");
    }

    /// Another kernel version or other code (another package digest) misses; another instance's
    /// key does not load the file.
    #[test]
    fn invalidation() {
        let dir = tmpdir("inv");
        let e = engine();
        let v1 = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.2", "module");
        assert!(v1.component(&sha(A), A.as_bytes()).unwrap().1);
        let v2 = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.3", "module");
        assert_ne!(
            v1.file_name(&sha(A)),
            v2.file_name(&sha(A)),
            "the kernel version is part of the name"
        );
        assert!(
            v2.component(&sha(A), A.as_bytes()).unwrap().1,
            "another kernel version compiles again"
        );
        assert!(!v2.component(&sha(A), A.as_bytes()).unwrap().1);
        // the old kernel's file stays (rolling deploy) until it is 30 days old
        assert_eq!(cwasm(&dir).len(), 2);
        v2.prune(&BTreeSet::from([v2.file_name(&sha(A))]));
        assert_eq!(cwasm(&dir).len(), 2, "young file of another kernel stays");
        age(&dir.join(v1.file_name(&sha(A))), 31 * 24 * 3600);
        v2.prune(&BTreeSet::from([v2.file_name(&sha(A))]));
        assert_eq!(cwasm(&dir), vec![v2.file_name(&sha(A))]);
        // a valid file of A under B's name: refused, B compiled and the file replaced
        std::fs::copy(
            dir.join(v2.file_name(&sha(A))),
            dir.join(v2.file_name(&sha(B))),
        )
        .unwrap();
        assert!(
            v2.component(&sha(B), B.as_bytes()).unwrap().1,
            "A's code under B's digest is not loaded"
        );
        assert!(!v2.component(&sha(B), B.as_bytes()).unwrap().1);
        // another instance's key: compiled again and rewritten
        let foreign = Cache::new(dir.clone(), &e, Some([2; 32]), "0.12.3", "module");
        assert!(foreign.component(&sha(A), A.as_bytes()).unwrap().1);
        assert!(!foreign.component(&sha(A), A.as_bytes()).unwrap().1);
        // the worker cache (no salt) names its files differently from module code
        let w = Cache::new(dir.clone(), &e, Some([1; 32]), "", "worker");
        assert_ne!(w.file_name(&sha(A)), v2.file_name(&sha(A)));
    }

    /// A damaged, short, foreign-owned-looking or linked file is never a failure: it is removed
    /// and the code compiled again.
    #[test]
    fn corrupt_entries_are_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmpdir("bad");
        let e = engine();
        let c = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.2", "module");
        let f = dir.join(c.file_name(&sha(A)));
        assert!(c.component(&sha(A), A.as_bytes()).unwrap().1);
        // code changed, tag kept
        let mut b = std::fs::read(&f).unwrap();
        let n = b.len();
        b[n - 1] ^= 0xff;
        std::fs::write(&f, &b).unwrap();
        assert!(
            c.component(&sha(A), A.as_bytes()).unwrap().1,
            "a changed file is compiled again"
        );
        assert!(
            !c.component(&sha(A), A.as_bytes()).unwrap().1,
            "and replaced by a good one"
        );
        // shorter than the tag
        std::fs::write(&f, b"short").unwrap();
        assert!(c.component(&sha(A), A.as_bytes()).unwrap().1);
        assert!(
            std::fs::metadata(&f).unwrap().len() > 32,
            "replaced by a full file"
        );
        // garbage with a valid tag can only come from the key's holder; an empty file is short
        std::fs::write(&f, b"").unwrap();
        assert!(c.component(&sha(A), A.as_bytes()).unwrap().1);
        // writable by others
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(
            c.component(&sha(A), A.as_bytes()).unwrap().1,
            "a file others may write is not used"
        );
        // a link in place of the file
        let real = dir.parent().unwrap().join("elsewhere.cwasm");
        std::fs::rename(&f, &real).unwrap();
        std::os::unix::fs::symlink(&real, &f).unwrap();
        assert!(
            c.component(&sha(A), A.as_bytes()).unwrap().1,
            "a link is not followed"
        );
        assert!(
            !std::fs::symlink_metadata(&f)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        // the directory writable by others: compiled without the cache, nothing touched there
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let before = std::fs::read(&f).unwrap();
        assert!(c.component(&sha(A), A.as_bytes()).unwrap().1);
        assert_eq!(std::fs::read(&f).unwrap(), before);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!c.component(&sha(A), A.as_bytes()).unwrap().1);
    }

    /// Several servers compiling the same code into one directory at once: every one gets a
    /// working component, no temporary file stays, and the file left is valid.
    #[test]
    fn concurrent_writers() {
        let dir = tmpdir("conc");
        let e = engine();
        std::thread::scope(|s| {
            for _ in 0..8 {
                let (dir, e) = (dir.clone(), e.clone());
                s.spawn(move || {
                    let c = Cache::new(dir, &e, Some([1; 32]), "0.12.2", "module");
                    for _ in 0..4 {
                        c.component(&sha(A), A.as_bytes()).unwrap();
                    }
                });
            }
        });
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(names.iter().all(|n| !n.starts_with(".tmp-")), "{names:?}");
        let c = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.2", "module");
        assert_eq!(cwasm(&dir), vec![c.file_name(&sha(A))]);
        assert!(
            !c.component(&sha(A), A.as_bytes()).unwrap().1,
            "the file left is valid"
        );
    }

    /// Over the size bound the oldest files go, never one in use.
    #[test]
    fn size_bound() {
        let dir = tmpdir("size");
        let e = engine();
        let mut c = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.2", "module");
        c.component(&sha(A), A.as_bytes()).unwrap();
        c.component(&sha(B), B.as_bytes()).unwrap();
        let (fa, fb) = (c.file_name(&sha(A)), c.file_name(&sha(B)));
        let size = |n: &str| std::fs::metadata(dir.join(n)).unwrap().len();
        // a file of another kernel version, oldest of all
        let foreign = format!("{}-0000000000000000.cwasm", sha(A));
        std::fs::copy(dir.join(&fa), dir.join(&foreign)).unwrap();
        age(&dir.join(&foreign), 3 * 24 * 3600);
        age(&dir.join(&fb), 600);
        // room for A and B: the foreign file goes first
        c.max_bytes = size(&fa) + size(&fb);
        c.prune(&BTreeSet::from([fa.clone(), fb.clone()]));
        assert_eq!(cwasm(&dir), {
            let mut v = vec![fa.clone(), fb.clone()];
            v.sort();
            v
        });
        // room for one: B is unused here but young (another container may use it): it stays
        c.max_bytes = size(&fa);
        c.prune(&BTreeSet::from([fa.clone()]));
        assert_eq!(cwasm(&dir).len(), 2, "a young file of another container stays");
        // unchanged for two hours: B goes, A (in use) stays
        age(&dir.join(&fb), 2 * 3600);
        c.prune(&BTreeSet::from([fa.clone()]));
        assert_eq!(cwasm(&dir), vec![fa.clone()]);
        // below what is in use: kept anyway
        c.max_bytes = 1;
        c.prune(&BTreeSet::from([fa.clone()]));
        assert_eq!(cwasm(&dir), vec![fa.clone()]);
        // switched off: nothing is removed, not even over the bound
        age(&dir.join(&fa), 2 * 3600);
        let mut off = Cache::new(dir.clone(), &e, None, "0.12.2", "module");
        off.max_bytes = 1;
        off.prune(&BTreeSet::new());
        off.drop_package(&sha(A), &BTreeSet::new());
        assert_eq!(cwasm(&dir), vec![fa.clone()], "a cache switched off cleans up nothing");
        // nothing in use, unchanged for two hours: it goes
        c.prune(&BTreeSet::new());
        assert!(cwasm(&dir).is_empty());
    }

    /// Two containers of different versions on one directory, over the bound: neither removes
    /// the files the other used within the hour.
    #[test]
    fn size_bound_spares_other_containers() {
        let dir = tmpdir("two");
        let e = engine();
        let mut a = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.3", "module");
        let mut b = Cache::new(dir.clone(), &e, Some([1; 32]), "0.12.4", "module");
        a.component(&sha(A), A.as_bytes()).unwrap();
        b.component(&sha(B), B.as_bytes()).unwrap();
        let (fa, fb) = (a.file_name(&sha(A)), b.file_name(&sha(B)));
        a.max_bytes = 1;
        b.max_bytes = 1;
        a.prune(&BTreeSet::from([fa.clone()]));
        b.prune(&BTreeSet::from([fb.clone()]));
        assert_eq!(cwasm(&dir).len(), 2, "both stay: each is in use by its container");
        // B's container stopped two hours ago: its file goes at A's next start
        age(&dir.join(&fb), 2 * 3600);
        a.prune(&BTreeSet::from([fa.clone()]));
        assert_eq!(cwasm(&dir), vec![fa]);
    }
}

//! Workers: WebAssembly components of the world `i3cm:worker` (`wit/worker/worker.wit`).
//!
//! A worker turns inputs into outputs (texts, files, a verdict). Drones run workers with tools
//! through a runner; the kernel runs them only as a preview, without tools, on inputs the caller
//! may read. Installed workers live in `<modules dir>/workers/<name>/`: `worker.json` (the
//! manifest), `worker.wasm`, `installed.json` (checksums of what was installed) and the package
//! as it was installed (`package.tar.gz`, `package.tar.gz.sig`), which drones fetch to verify and
//! run themselves. Whether a trusted key signed the package is checked again at every load,
//! against the trust of the instance at that time.

use i3cm_core::{BaseError, Result as IResult};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

mod wit {
    wasmtime::component::bindgen!({
        path: "../../wit/worker",
        world: "worker",
        imports: { default: async | trappable },
        exports: { default: async },
    });
}

use wit::i3cm::worker::types::{Error as WError, InputRef, ToolFile, ToolResult, Verdict};

/// The world version workers are built against (major and minor must match).
pub const WORLD: &str = "i3cm:worker@0.1.0";
/// Inputs of one preview.
pub const MAX_INPUTS: usize = 16;
/// Bytes of all inputs of one preview.
pub const MAX_INPUT_BYTES: usize = 64 << 20;
/// Bytes of all outputs (texts and files) of one preview.
pub const MAX_OUTPUT_BYTES: usize = 64 << 20;
/// Bytes of all outputs of one run from module code (`run-worker`): each file becomes an
/// upload module code can assign, as with `put-upload`.
pub const MAX_MODULE_OUTPUT_BYTES: usize = 16 << 20;
/// Workers that run at the same time in one process (previews and module code together), unless
/// `I3CM_WORKER_SLOTS` says otherwise. Each runs on a thread of its own, never on a thread that
/// serves requests.
pub const WORKER_SLOTS: usize = 4;
/// How long a preview waits for a slot before `worker.busy`.
pub const SLOT_WAIT: Duration = Duration::from_secs(30);

/// The slots of this process: `I3CM_WORKER_SLOTS` (at least 1), else [`WORKER_SLOTS`].
fn worker_slots() -> usize {
    std::env::var("I3CM_WORKER_SLOTS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(WORKER_SLOTS)
}
/// Output files of one preview.
pub const MAX_OUTPUT_FILES: usize = 32;
/// Bytes of the log of one preview.
pub const MAX_LOG_BYTES: usize = 1 << 20;
/// Bytes one `read-input` call returns at most.
pub const MAX_READ_BYTES: u32 = 4 << 20;
/// Bytes of a worker package.
pub const MAX_PACKAGE_BYTES: usize = 32 << 20;
/// Memory of a worker instance: all its linear memories together.
pub const MAX_MEMORY_BYTES: usize = 256 << 20;
/// Table elements of a worker instance, all tables together.
pub const MAX_TABLE_ELEMENTS: usize = 1 << 20;
/// Core instances, linear memories and tables of a worker instance.
const MAX_CORE_INSTANCES: usize = 16;
const MAX_MEMORIES: usize = 8;
const MAX_TABLES: usize = 64;

/// Limits of one preview, counted over all memories and tables of the store (a component may
/// create several).
#[derive(Default)]
struct PreviewLimits {
    memory: usize,
    elements: usize,
    /// A memory growth was refused (the worker then fails for lack of memory).
    refused: bool,
}

impl ResourceLimiter for PreviewLimits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total = self.memory.saturating_sub(current).saturating_add(desired);
        if total > MAX_MEMORY_BYTES || maximum.is_some_and(|m| desired > m) {
            self.refused = true;
            return Ok(false);
        }
        self.memory = total;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total = self
            .elements
            .saturating_sub(current)
            .saturating_add(desired);
        if total > MAX_TABLE_ELEMENTS || maximum.is_some_and(|m| desired > m) {
            return Ok(false);
        }
        self.elements = total;
        Ok(true)
    }

    fn instances(&self) -> usize {
        MAX_CORE_INSTANCES
    }

    fn memories(&self) -> usize {
        MAX_MEMORIES
    }

    fn tables(&self) -> usize {
        MAX_TABLES
    }
}
/// Wall time of one preview (the limit of module code).
pub const PREVIEW_TIMEOUT: Duration = crate::ORDER_TIMEOUT;
const TICK_MS: u64 = 10;

/// The manifest of a worker (`worker.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    /// The world the component is built against, e.g. `i3cm:worker@0.1.0`.
    pub world: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Logical names of the tools it runs (`run-tool`); empty: no tools, previewable.
    #[serde(default)]
    pub tools: Vec<String>,
    /// The inputs it reads, by role: `content` (an object's content) or the name of a text
    /// (`md`, `mdplain`, or `ns:md`); the host names the inputs accordingly. Empty: not declared.
    #[serde(default)]
    pub inputs: Vec<String>,
}

impl Manifest {
    /// Parse and check a manifest: name, version, world.
    pub fn parse(bytes: &[u8]) -> IResult<Manifest> {
        let m: Manifest = serde_json::from_slice(bytes).map_err(|e| {
            BaseError::invalid("worker.bad_manifest", "worker.json is not a valid manifest")
                .with("reason", e.to_string())
        })?;
        let name_ok = !m.name.is_empty()
            && m.name.len() <= 64
            && m.name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !m.name.starts_with('-');
        if !name_ok {
            return Err(BaseError::invalid(
                "worker.bad_manifest",
                "a worker name has lower-case letters, digits and hyphens",
            )
            .with("name", m.name.clone()));
        }
        if m.version.is_empty()
            || m.version.len() > 64
            || !m
                .version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))
        {
            return Err(BaseError::invalid(
                "worker.bad_manifest",
                "the version of a worker is like 1.2.3",
            )
            .with("version", m.version.clone()));
        }
        if !same_minor(&m.world, WORLD) {
            return Err(BaseError::invalid(
                "worker.bad_world",
                "the worker is built against another world",
            )
            .with("world", m.world.clone())
            .with("expected", WORLD));
        }
        for i in &m.inputs {
            if !input_role_ok(i) {
                return Err(BaseError::invalid(
                    "worker.bad_manifest",
                    "an input is `content` or the name of a text",
                )
                .with("input", i.clone()));
            }
        }
        for t in &m.tools {
            if t.is_empty()
                || t.len() > 64
                || !t
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            {
                return Err(BaseError::invalid(
                    "worker.bad_manifest",
                    "a tool is named with letters, digits, `-`, `_` and `.`",
                )
                .with("tool", t.clone()));
            }
        }
        Ok(m)
    }
}

/// An input role: `content`, or a text name like `md` or `dms:md`.
pub fn input_role_ok(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 100
        && r.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && r.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-:.".contains(c))
        && r.matches(':').count() <= 1
}

/// `pkg:name@major.minor.patch`: same package, same major and minor.
fn same_minor(a: &str, b: &str) -> bool {
    let split = |s: &str| {
        s.split_once('@').map(|(p, v)| {
            (
                p.to_string(),
                v.split('.').take(2).collect::<Vec<_>>().join("."),
            )
        })
    };
    matches!((split(a), split(b)), (Some(x), Some(y)) if x == y)
}

/// `verify(package, signature hex)`: the trusted key (hex) that made the signature, if any.
pub type VerifyFn = dyn Fn(&[u8], &str) -> Option<String> + Send + Sync;

/// The keys a worker package is checked against at load: `verify(package, signature hex)`
/// answers the trusted key (hex) that made the signature, if any; `allow_untrusted` (development
/// instances) loads a worker without such a signature, marked untrusted.
#[derive(Clone)]
pub struct WorkerTrust {
    pub verify: Arc<VerifyFn>,
    pub allow_untrusted: bool,
    /// HMAC key of the cache of precompiled workers (the instance's secret); `None`: no cache.
    pub cache_key: Option<[u8; 32]>,
}

/// Bytes a worker package may unpack to.
const MAX_UNPACKED_BYTES: u64 = 512 << 20;

/// `worker.wasm` and `worker.json` as they are in the package (regular files only, size limited).
fn from_package(pkg: &[u8]) -> std::result::Result<(Vec<u8>, Vec<u8>), String> {
    use std::io::Read;
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(pkg).take(MAX_UNPACKED_BYTES + 1));
    let (mut wasm, mut manifest) = (None, None);
    let mut unpacked: u64 = 0;
    for e in ar.entries().map_err(|e| format!("package.tar.gz: {e}"))? {
        let mut e = e.map_err(|e| format!("package.tar.gz: {e}"))?;
        if e.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let name = e
            .path()
            .map_err(|e| format!("package.tar.gz: {e}"))?
            .to_string_lossy()
            .to_string();
        // only the two files that run and are listed are read; the rest is skipped unread
        if name != "worker.wasm" && name != "worker.json" {
            continue;
        }
        let mut b = vec![];
        e.read_to_end(&mut b)
            .map_err(|e| format!("package.tar.gz: {e}"))?;
        unpacked += b.len() as u64;
        if unpacked > MAX_UNPACKED_BYTES {
            return Err(format!(
                "package.tar.gz unpacks to more than {} MiB",
                MAX_UNPACKED_BYTES >> 20
            ));
        }
        match name.as_str() {
            "worker.wasm" => wasm = Some(b),
            "worker.json" => manifest = Some(b),
            _ => {}
        }
    }
    Ok((
        wasm.ok_or("package.tar.gz without worker.wasm")?,
        manifest.ok_or("package.tar.gz without worker.json")?,
    ))
}

/// What the installer checked, kept next to the worker (`installed.json`). `signed` and `key`
/// record the installation only; the trust shown and handed out is the one checked at load.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallRecord {
    /// Signed by a trusted key (false: accepted unsigned, or with a signature of an untrusted
    /// key, on a development instance).
    pub signed: bool,
    /// The trusted key that signed it (hex).
    pub key: Option<String>,
    /// SHA-256 of the package.
    pub sha256: String,
    /// SHA-256 of the signature file, when the package came with one (trusted or not).
    #[serde(default)]
    pub sig_sha256: Option<String>,
    /// SHA-256 of `worker.wasm` and `worker.json` as unpacked from the package.
    pub wasm_sha256: String,
    pub manifest_sha256: String,
    pub installed_at: String,
}

/// SHA-256 in hex.
pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b))
}

/// One input of a preview: name, media type, the bytes.
pub struct Input {
    pub name: String,
    pub media_type: String,
    pub bytes: Vec<u8>,
}

struct Loaded {
    manifest: Manifest,
    record: InstallRecord,
    /// The signature as checked at load (hex), when the package came with one.
    sig: Option<String>,
    /// The trusted key that made the signature, checked at load against the instance's trust.
    key: Option<String>,
    pre: wit::WorkerPre<State>,
    dir: PathBuf,
}

/// The installed workers of an instance.
pub struct Workers {
    engine: Engine,
    /// Ends the epoch thread when the workers go.
    stop: Arc<std::sync::atomic::AtomicBool>,
    loaded: BTreeMap<String, Loaded>,
    /// Workers that could not be loaded, with the reason.
    broken: BTreeMap<String, String>,
    /// Worker runs at the same time (previews and module code).
    slots: Arc<tokio::sync::Semaphore>,
    /// The number of slots.
    slot_count: usize,
    /// Workers compiled at load (not taken from the cache).
    compiled: u64,
}

struct State {
    table: ResourceTable,
    wasi: WasiCtx,
    limits: PreviewLimits,
    inputs: Vec<Input>,
    outputs: Vec<(String, String, Vec<u8>)>,
    out_bytes: usize,
    max_output: usize,
    log: String,
    log_cut: bool,
    /// The worker asked for a tool (not offered in the preview).
    wanted_tool: Option<String>,
    too_large: Option<&'static str>,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn werr(id: &str, d: &str, hint: Option<&str>) -> WError {
    WError {
        error_id: id.into(),
        description: d.into(),
        hint: hint.map(str::to_string),
    }
}

impl wit::i3cm::worker::types::Host for State {}

impl wit::i3cm::worker::host::Host for State {
    async fn read_input(
        &mut self,
        name: String,
        offset: u64,
        len: u32,
    ) -> wasmtime::Result<Result<Vec<u8>, WError>> {
        let Some(i) = self.inputs.iter().find(|i| i.name == name) else {
            return Ok(Err(werr(
                "worker.unknown_input",
                "no input of that name",
                Some("read the inputs named in `inputs`"),
            )));
        };
        let start = (offset.min(i.bytes.len() as u64)) as usize;
        let end = start
            .saturating_add(len.min(MAX_READ_BYTES) as usize)
            .min(i.bytes.len());
        Ok(Ok(i.bytes[start..end].to_vec()))
    }

    async fn write_output(
        &mut self,
        name: String,
        media_type: String,
        bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<(), WError>> {
        // Accepted as is (review of 0.11.1-d): `bytes` is already copied out of the guest into
        // host memory when this runs, so one buffer is materialised before its size can be
        // checked; there is no check before the copy. What caps it is the guest's memory: at most
        // MAX_MEMORY_BYTES (256 MiB) through `PreviewLimits`, so one call copies at most that much.
        // Everything beyond the output limit is refused here and never kept or stored.
        if name.is_empty()
            || name.len() > 200
            || name.contains('/')
            || name.contains('\\')
            || name == "."
            || name == ".."
            || name.chars().any(char::is_control)
        {
            return Ok(Err(werr(
                "worker.bad_output",
                "an output name is a plain file name",
                None,
            )));
        }
        let replaced = self.outputs.iter().position(|(n, _, _)| *n == name);
        let count = self.outputs.len() + usize::from(replaced.is_none());
        let bytes_after =
            self.out_bytes + bytes.len() - replaced.map(|i| self.outputs[i].2.len()).unwrap_or(0);
        if count > MAX_OUTPUT_FILES || bytes_after > self.max_output {
            self.too_large = Some("output");
            return Ok(Err(werr(
                "worker.too_large",
                "the outputs exceed the limits of this run",
                None,
            )));
        }
        self.out_bytes = bytes_after;
        match replaced {
            Some(i) => self.outputs[i] = (name, media_type, bytes),
            None => self.outputs.push((name, media_type, bytes)),
        }
        Ok(Ok(()))
    }

    async fn log(&mut self, line: String) -> wasmtime::Result<()> {
        if self.log.len() + line.len() + 1 > MAX_LOG_BYTES {
            self.log_cut = true;
            return Ok(());
        }
        self.log.push_str(&line);
        self.log.push('\n');
        Ok(())
    }

    async fn run_tool(
        &mut self,
        tool: String,
        _cmd: String,
        _args: Vec<String>,
        _env: Vec<(String, String)>,
        _files: Vec<ToolFile>,
        _timeout_s: u32,
    ) -> wasmtime::Result<Result<ToolResult, WError>> {
        self.wanted_tool = Some(tool);
        Ok(Err(werr(
            "worker.needs_tools",
            "the preview offers no tools",
            Some("run this worker in a drone with a runner for the tool"),
        )))
    }

    async fn fetch_tool_file(
        &mut self,
        tool: String,
        _path: String,
    ) -> wasmtime::Result<Result<Vec<u8>, WError>> {
        self.wanted_tool = Some(tool);
        Ok(Err(werr(
            "worker.needs_tools",
            "the preview offers no tools",
            Some("run this worker in a drone with a runner for the tool"),
        )))
    }
}

fn engine() -> IResult<Engine> {
    let mut cfg = Config::new();
    cfg.epoch_interruption(true);
    Engine::new(&cfg).map_err(|e| BaseError::internal(format!("wasm engine: {e}")))
}

fn linker(engine: &Engine) -> IResult<Linker<State>> {
    let mut l: Linker<State> = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut l)
        .map_err(|e| BaseError::internal(format!("wasi: {e}")))?;
    wit::Worker::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut l, |s| s)
        .map_err(|e| BaseError::internal(format!("linker: {e}")))?;
    Ok(l)
}

/// Check that `wasm` is a component of the worker world this kernel offers.
pub fn check_component(wasm: &[u8]) -> IResult<()> {
    let engine = engine()?;
    let comp = Component::new(&engine, wasm).map_err(|e| {
        BaseError::invalid(
            "worker.bad_component",
            "worker.wasm is not a WebAssembly component",
        )
        .with("reason", format!("{e:#}"))
    })?;
    linker(&engine)?
        .instantiate_pre(&comp)
        .and_then(wit::WorkerPre::new)
        .map_err(|e| {
            BaseError::invalid(
                "worker.bad_component",
                "the component does not fit the worker world of this kernel",
            )
            .with("reason", format!("{e:#}"))
        })?;
    Ok(())
}

impl Workers {
    /// No workers.
    pub fn none() -> Workers {
        Workers {
            engine: engine().expect("wasm engine"),
            stop: Default::default(),
            loaded: BTreeMap::new(),
            broken: BTreeMap::new(),
            slots: Arc::new(tokio::sync::Semaphore::new(worker_slots())),
            slot_count: worker_slots(),
            compiled: 0,
        }
    }

    /// Load the workers installed in `dir` (`<modules dir>/workers`), checking each package's
    /// signature against `trust`. A worker that does not load is listed with its reason; the
    /// others still run.
    pub fn load(dir: &Path, trust: &WorkerTrust) -> IResult<Workers> {
        let engine = engine()?;
        let linker = linker(&engine)?;
        let mut loaded = BTreeMap::new();
        let mut broken = BTreeMap::new();
        let cache = Cache::new(dir, &engine, trust.cache_key);
        let mut compiled = 0u64;
        // cache files of the workers that load (others go: untrusted packages at once, unused ones
        // of this wasmtime after an hour, other wasmtimes after 30 days)
        let mut keep = std::collections::BTreeSet::new();
        // packages whose signature check failed or that are no longer trusted: their cache files
        // go at once, whatever their age
        let mut revoked: Vec<String> = vec![];
        let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|r| {
                r.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        for d in names {
            let Some(name) = d.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let mut one = || -> std::result::Result<(Loaded, bool), String> {
                let manifest_bytes = std::fs::read(d.join("worker.json"))
                    .map_err(|e| format!("worker.json: {e}"))?;
                let manifest =
                    Manifest::parse(&manifest_bytes).map_err(|e| e.description.to_string())?;
                if manifest.name != name {
                    return Err(format!("worker.json names {}", manifest.name));
                }
                let record: InstallRecord = serde_json::from_slice(
                    &std::fs::read(d.join("installed.json"))
                        .map_err(|e| format!("installed.json: {e}"))?,
                )
                .map_err(|e| format!("installed.json: {e}"))?;
                let wasm = std::fs::read(d.join("worker.wasm"))
                    .map_err(|e| format!("worker.wasm: {e}"))?;
                let pkg = std::fs::read(d.join("package.tar.gz"))
                    .map_err(|e| format!("package.tar.gz: {e}"))?;
                if pkg.len() > MAX_PACKAGE_BYTES {
                    return Err(format!(
                        "package.tar.gz is larger than {} MiB",
                        MAX_PACKAGE_BYTES >> 20
                    ));
                }
                let sig = std::fs::read(d.join("package.tar.gz.sig")).ok();
                // what runs is what was installed: any change since then and the worker stays off
                let sig_ok = match (&record.sig_sha256, &sig) {
                    (Some(h), Some(b)) => sha256_hex(b) == *h,
                    (None, None) => !record.signed,
                    _ => false,
                };
                if sha256_hex(&pkg) != record.sha256
                    || sha256_hex(&wasm) != record.wasm_sha256
                    || sha256_hex(&manifest_bytes) != record.manifest_sha256
                    || !sig_ok
                {
                    revoked.extend([record.sha256.clone(), sha256_hex(&pkg)]);
                    return Err("files changed since the installation (checksum mismatch); install the package again".into());
                }
                // the signature first: nothing of an untrusted package is unpacked or compiled
                let sig = sig.map(|b| String::from_utf8_lossy(&b).trim().to_string());
                // trust as of now: a key removed from the trust list no longer vouches for it
                let key = sig.as_deref().and_then(|s| (trust.verify)(&pkg, s));
                if key.is_none() && !trust.allow_untrusted {
                    revoked.push(record.sha256.clone());
                    return Err(if sig.is_some() {
                        "the signature was not made by a key this instance trusts (was the key removed from the trust list?); install a package signed by a trusted key".into()
                    } else {
                        "unsigned; this instance runs only workers signed by a trusted key".into()
                    });
                }
                // what runs and what is listed come from the package the signature covers: the
                // unpacked copies must be the same bytes, whatever installed.json says
                let (pkg_wasm, pkg_manifest) = from_package(&pkg)?;
                if pkg_wasm != wasm || pkg_manifest != manifest_bytes {
                    return Err("worker.wasm or worker.json differ from the installed package; install the package again".into());
                }
                // compiled once per package and wasmtime: later loads take the precompiled code,
                // and only after the checks above (an untrusted package never loads from it)
                let started = Instant::now();
                let (comp, fresh) = cache
                    .component(&record.sha256, &pkg_wasm)
                    .map_err(|e| format!("worker.wasm: {e:#}"))?;
                let pre = linker
                    .instantiate_pre(&comp)
                    .and_then(wit::WorkerPre::new)
                    .map_err(|e| format!("does not fit the worker world: {e:#}"))?;
                tracing::info!(worker = %name, ms = started.elapsed().as_millis() as u64, precompiled = !fresh, "worker loaded");
                Ok((
                    Loaded {
                        manifest,
                        record,
                        sig,
                        key,
                        pre,
                        dir: d.clone(),
                    },
                    fresh,
                ))
            };
            match one() {
                Ok((l, fresh)) => {
                    compiled += u64::from(fresh);
                    keep.insert(cache.file_name(&l.record.sha256));
                    loaded.insert(name, l);
                }
                Err(why) => {
                    tracing::warn!(worker = %name, "worker not loaded: {why}");
                    broken.insert(name, why);
                }
            }
        }
        for sha in &revoked {
            cache.drop_package(sha, &keep);
        }
        cache.prune(&keep);
        let stop: Arc<std::sync::atomic::AtomicBool> = Default::default();
        if !loaded.is_empty() {
            let engine = engine.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(TICK_MS));
                    engine.increment_epoch();
                }
            });
        }
        let slot_count = worker_slots();
        Ok(Workers {
            engine,
            stop,
            loaded,
            broken,
            slots: Arc::new(tokio::sync::Semaphore::new(slot_count)),
            slot_count,
            compiled,
        })
    }

    /// The installed workers: name, version, description, tools, signature, and the ones that
    /// did not load with their reason.
    pub fn list(&self) -> Vec<Value> {
        let mut out: Vec<Value> = self
            .loaded
            .iter()
            .map(|(n, l)| {
                json!({
                    "name": n, "version": l.manifest.version, "description": l.manifest.description, "tools": l.manifest.tools, "inputs": l.manifest.inputs,
                    "previewable": l.manifest.tools.is_empty(),
                    "signature": match (&l.sig, &l.key) {
                        (_, Some(k)) => json!({"signed": true, "trusted": true, "key": k}),
                        (Some(_), None) => json!({"signed": true, "trusted": false}),
                        (None, None) => json!({"signed": false, "trusted": false}),
                    },
                    "sha256": l.record.sha256, "installedAt": l.record.installed_at, "loadError": null,
                })
            })
            .collect();
        out.extend(self.broken.iter().map(|(n, why)| json!({"name": n, "version": null, "tools": [], "previewable": false, "signature": null, "loadError": why})));
        out
    }

    /// The installed package of a worker, its signature (hex, when the package came with one)
    /// and whether a trusted key of this instance made it, for drones to verify and run. The package is the one that was loaded: a package
    /// replaced since the start is not handed out until the next start.
    pub fn package(&self, name: &str) -> IResult<(Vec<u8>, Option<String>, bool, String)> {
        let l = self.loaded.get(name).ok_or_else(|| unknown(name))?;
        let pkg = std::fs::read(l.dir.join("package.tar.gz")).map_err(|e| {
            BaseError::internal(format!("worker package: {e}")).with("worker", name.to_string())
        })?;
        if sha256_hex(&pkg) != l.record.sha256 {
            return Err(BaseError::conflict(
                "worker.changed",
                "the installed package changed since the start",
            )
            .with("worker", name.to_string()));
        }
        // the signature and trust as checked at load, whatever the files say now
        Ok((
            pkg,
            l.sig.clone(),
            l.key.is_some(),
            l.manifest.version.clone(),
        ))
    }

    /// Whether a worker is installed and runs without tools (checked before inputs are read);
    /// answers the input roles it declares (empty: any).
    pub fn check_previewable(&self, name: &str) -> IResult<Vec<String>> {
        let l = self.loaded.get(name).ok_or_else(|| unknown(name))?;
        if !l.manifest.tools.is_empty() {
            return Err(needs_tools(name, &l.manifest.tools.join(", ")));
        }
        Ok(l.manifest.inputs.clone())
    }

    /// Run a worker on the inputs, without tools; nothing is stored. Outputs as base64.
    /// Previews over the number of slots wait up to [`SLOT_WAIT`], then `worker.busy`.
    pub async fn preview(&self, name: &str, task: &str, inputs: Vec<Input>) -> IResult<Value> {
        let permit = match tokio::time::timeout(SLOT_WAIT, self.slots.clone().acquire_owned()).await
        {
            Ok(Ok(p)) => p,
            _ => return Err(busy(name)),
        };
        let out = self
            .run(
                name,
                task,
                inputs,
                RunLimits {
                    timeout: PREVIEW_TIMEOUT,
                    max_output: MAX_OUTPUT_BYTES,
                },
                permit,
            )
            .await?;
        use base64::Engine as _;
        let mut v = out.value;
        let blobs: Vec<Value> = out
            .files
            .iter()
            .map(|(n, m, b)| json!({"name": n, "mediaType": m, "size": b.len(), "sha256": sha256_hex(b), "base64": base64::engine::general_purpose::STANDARD.encode(b), "declared": out.declared.contains(n)}))
            .collect();
        v["blobs"] = Value::Array(blobs);
        Ok(v)
    }

    /// Run a worker for module code (`run-worker`) in one of the process's slots, waiting at most
    /// until the deadline; outputs as bytes for the caller to store.
    pub async fn run_for_module(
        &self,
        name: &str,
        task: &str,
        inputs: Vec<Input>,
        timeout: Duration,
    ) -> IResult<RunOut> {
        let started = Instant::now();
        let permit = match tokio::time::timeout(timeout, self.slots.clone().acquire_owned()).await {
            Ok(Ok(p)) => p,
            _ => return Err(busy(name)),
        };
        let left = timeout.saturating_sub(started.elapsed());
        self.run(
            name,
            task,
            inputs,
            RunLimits {
                timeout: left.min(PREVIEW_TIMEOUT),
                max_output: MAX_MODULE_OUTPUT_BYTES,
            },
            permit,
        )
        .await
    }

    /// Run a worker without tools within `limits`.
    /// `permit`: the slot; it moves into the worker's thread and is given back only when that
    /// thread ends, also when the caller went away meanwhile (a cancelled request).
    async fn run(
        &self,
        name: &str,
        task: &str,
        inputs: Vec<Input>,
        limits: RunLimits,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> IResult<RunOut> {
        let l = self.loaded.get(name).ok_or_else(|| unknown(name))?;
        if !l.manifest.tools.is_empty() {
            return Err(needs_tools(name, &l.manifest.tools.join(", ")));
        }
        check_inputs(&inputs)?;
        let refs: Vec<InputRef> = inputs
            .iter()
            .map(|i| InputRef {
                name: i.name.clone(),
                media_type: i.media_type.clone(),
                size: i.bytes.len() as u64,
            })
            .collect();
        let state = State {
            table: ResourceTable::new(),
            wasi: WasiCtx::builder().build(),
            limits: PreviewLimits::default(),
            inputs,
            outputs: vec![],
            out_bytes: 0,
            max_output: limits.max_output,
            log: String::new(),
            log_cut: false,
            wanted_tool: None,
            too_large: None,
        };
        let timeout = limits.timeout.max(Duration::from_millis(TICK_MS));
        let timed_out = || {
            BaseError::invalid("worker.timeout", "the worker ran out of time")
                .with("seconds", timeout.as_secs_f64())
        };
        // the worker computes on a thread of the blocking pool with a runtime of its own: it never
        // holds a thread that serves requests (the caller holds a slot meanwhile)
        let (engine, pre, task) = (self.engine.clone(), l.pre.clone(), task.to_string());
        let started = Instant::now();
        let joined = tokio::task::spawn_blocking(move || {
            // held by this thread until it ends
            let _slot = permit;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| BaseError::internal(format!("worker runtime: {e}")))?;
            let mut store = wasmtime::Store::new(&engine, state);
            store.limiter(|s| &mut s.limits);
            store.set_epoch_deadline((timeout.as_millis() as u64 / TICK_MS).max(1));
            store.epoch_deadline_trap();
            // the epoch deadline stops running code; the outer limit also ends a worker that waits
            // in the host (a sleep through the WASI clocks)
            let res = rt.block_on(async {
                tokio::time::timeout(timeout + Duration::from_millis(500), async {
                    let inst = pre.instantiate_async(&mut store).await?;
                    inst.call_run(&mut store, &task, &refs).await
                })
                .await
            });
            Ok::<_, BaseError>((res, store.into_data()))
        })
        .await
        .map_err(|e| BaseError::internal(format!("worker thread: {e}")))??;
        let (res, st) = joined;
        let res = match res {
            Ok(r) => r,
            Err(_) => return Err(timed_out()),
        };
        let ms = started.elapsed().as_millis() as u64;
        if let Some(t) = &st.wanted_tool {
            return Err(needs_tools(name, t));
        }
        let too_large = |what: &str| {
            BaseError::invalid("worker.too_large", "the outputs exceed the limits")
                .with("what", what.to_string())
                .with("maxBytes", limits.max_output)
                .with("maxFiles", MAX_OUTPUT_FILES)
        };
        if let Some(what) = st.too_large {
            return Err(too_large(what));
        }
        let out = match res {
            Err(trap) => {
                if trap
                    .downcast_ref::<wasmtime::Trap>()
                    .is_some_and(|t| *t == wasmtime::Trap::Interrupt)
                    || ms >= timeout.as_millis() as u64
                {
                    return Err(timed_out());
                }
                if st.limits.refused {
                    return Err(BaseError::invalid(
                        "worker.out_of_memory",
                        "the worker needed more memory than allowed",
                    )
                    .with("worker", name.to_string())
                    .with("maxBytes", MAX_MEMORY_BYTES));
                }
                return Err(BaseError::invalid("worker.trap", "the worker failed")
                    .with("worker", name.to_string())
                    .with("detail", format!("{trap:#}")));
            }
            Ok(Err(e)) => {
                let mut err = BaseError::new(
                    i3cm_core::ErrorKind::Unprocessable,
                    "worker.failed",
                    "the worker refused the task",
                )
                .with("worker", name.to_string())
                .with("workerErrorId", e.error_id)
                .with("workerDescription", e.description);
                if let Some(h) = e.hint {
                    err = err.with("workerHint", h);
                }
                return Err(err.with("log", st.log));
            }
            Ok(Ok(o)) => o,
        };
        // everything the worker hands back counts: texts with their names, note, tool version,
        // metrics, names of blobs, and the files
        let answer_bytes: usize = out
            .texts
            .iter()
            .map(|(k, t)| k.len() + t.len())
            .sum::<usize>()
            + out.note.as_ref().map_or(0, String::len)
            + out.tool_version.as_ref().map_or(0, String::len)
            + out.metrics.iter().map(|(k, _)| k.len() + 8).sum::<usize>()
            + out.blobs.iter().map(String::len).sum::<usize>();
        if answer_bytes + st.out_bytes > limits.max_output
            || out.metrics.len() > 1000
            || out.blobs.len() > MAX_OUTPUT_FILES
        {
            return Err(too_large("texts"));
        }
        let texts: Map<String, Value> = out
            .texts
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        let metrics: Map<String, Value> = out
            .metrics
            .into_iter()
            .map(|(k, v)| (k, json!(v)))
            .collect();
        Ok(RunOut {
            value: json!({
                "worker": name, "version": l.manifest.version,
                "verdict": verdict_name(out.verdict), "texts": texts, "metrics": metrics, "note": out.note, "toolVersion": out.tool_version,
                "log": st.log, "logTruncated": st.log_cut, "durationMs": ms,
            }),
            files: st.outputs,
            declared: out.blobs,
        })
    }

    /// Slots free right now (tests, operators): workers still computing hold theirs, also for a
    /// request that was cancelled.
    pub fn free_slots(&self) -> (usize, usize) {
        (self.slots.available_permits(), self.slot_count)
    }

    /// How many workers this instance compiled at load (the others came from the cache of
    /// precompiled workers).
    pub fn compiled(&self) -> u64 {
        self.compiled
    }
}

/// Limits of one worker run.
struct RunLimits {
    timeout: Duration,
    max_output: usize,
}

/// What a worker run gave: the answer without files, the files (name, media type, bytes), the
/// names of files the worker declared in its output.
pub struct RunOut {
    pub value: Value,
    pub files: Vec<(String, String, Vec<u8>)>,
    pub declared: Vec<String>,
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Precompiled workers (`<workers dir>/.cache/<package sha256>-<engine hash>.cwasm`). The engine
/// hash stands for the wasmtime version and its settings: another one compiles again. Native
/// code is loaded from here, so a file only counts when it carries a valid HMAC-SHA256 under the
/// instance's secret (`instance_secret` in the database): a file is the 32-byte tag followed by the
/// precompiled code. The directory is opened once and checked on its descriptor; every file step
/// (open, stat, unlink, rename, listing) is relative to that descriptor. A file is read once,
/// through a descriptor opened without following links, its owner and mode checked on that
/// descriptor, the tag checked over the bytes read, and the code deserialized from those same
/// bytes (no second open). A file with a bad tag is removed and the worker compiled again.
struct Cache {
    dir: PathBuf,
    engine: Engine,
    hash: String,
    /// The HMAC key; `None`: no cache (every start compiles).
    key: Option<[u8; 32]>,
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
/// This engine's cache files no worker of this process uses are removed after this age: another
/// live process of the same engine on the volume may still use them.
const CACHE_UNUSED_AGE: Duration = Duration::from_secs(3600);
/// Cache files of other engines (wasmtime versions) are removed after this long unchanged.
const CACHE_FOREIGN_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Domain marker of the tag of a cache file (version 1 of the format).
const CACHE_MAC_DOMAIN: &[u8] = b"i3cm-cwasm-v2";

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

impl Cache {
    fn new(workers: &Path, engine: &Engine, key: Option<[u8; 32]>) -> Cache {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        engine.precompile_compatibility_hash().hash(&mut h);
        Cache {
            dir: workers.join(".cache"),
            engine: engine.clone(),
            hash: format!("{:016x}", h.finish()),
            key,
        }
    }

    fn file_name(&self, sha: &str) -> String {
        format!("{sha}-{}.cwasm", self.hash)
    }

    /// The tag of a cache file: HMAC over a domain marker, the package's sha256 and the engine
    /// hash (each with its length) and the code, so that a file is valid only for the package
    /// and engine it was made for (a valid file of package A renamed to B's name is refused).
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

    /// The component of a package: from the cache, or compiled (and kept). `true`: compiled.
    fn component(&self, sha: &str, wasm: &[u8]) -> wasmtime::Result<(Component, bool)> {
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
        let name = self.file_name(sha);
        let dir = match self.open_dir(false) {
            DirState::Bad => {
                // not our own directory (a link, another owner, writable by others): neither read
                // nor write anything there
                tracing::warn!(dir = %self.dir.display(), "cache directory of precompiled workers is not the server's own; compiling without the cache");
                return Ok((Component::new(&self.engine, wasm)?, true));
            }
            DirState::Missing => None,
            DirState::Ok(fd) => Some(fd),
        };
        if let Some(fd) = &dir
            && let Some((bytes, file)) = Self::read_at(fd, &name)
        {
            let (tag, code) = bytes.split_at(bytes.len().min(32));
            if tag.len() == 32 && same_tag(tag, &self.mac(key, sha, code)) {
                // SAFETY: the bytes carry the instance's HMAC over this package's sha256, this
                // engine's hash and the code: this server made them with `precompile_component`
                // for this package and engine
                match unsafe { Component::deserialize(&self.engine, code) } {
                    Ok(c) => {
                        // a hit marks the file as used (best effort): other processes of this
                        // engine prune only files unchanged for an hour
                        let _ = file.set_modified(std::time::SystemTime::now());
                        return Ok((c, false));
                    }
                    Err(e) => {
                        tracing::warn!(file = %name, "precompiled worker not usable, compiling again: {e:#}")
                    }
                }
            } else {
                tracing::warn!(file = %name, "precompiled worker without a valid signature of this instance (or too short); removed, compiling again");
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
            tracing::warn!(file = %name, "precompiled worker not kept: {e}");
        }
        Ok((comp, true))
    }

    /// The bytes of a cache file in the directory `dir`, read through one descriptor: not a link,
    /// a regular file of this process's user that nobody else may write. `None`: not there or not
    /// acceptable (removed, logged).
    #[cfg(unix)]
    fn read_at(dir: &rustix::fd::OwnedFd, name: &str) -> Option<(Vec<u8>, std::fs::File)> {
        use rustix::fs::{AtFlags, Mode, OFlags, openat};
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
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
                tracing::warn!(file = %name, "precompiled worker not opened (a link?), compiling again: {e}");
                let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
                return None;
            }
        };
        let mut f = std::fs::File::from(fd);
        let m = f.metadata().ok()?;
        if !m.is_file() || m.uid() != uid || m.mode() & 0o022 != 0 || m.len() > MAX_CACHE_FILE {
            tracing::warn!(file = %name, "precompiled worker not of this server or writable by others; removed, compiling again");
            let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
            return None;
        }
        let mut b = Vec::with_capacity(m.len() as usize);
        f.by_ref().take(MAX_CACHE_FILE).read_to_end(&mut b).ok()?;
        Some((b, f))
    }

    /// Write a cache file in `dir`: a new temporary file (mode 0600, never an existing one or a
    /// link), then renamed in the same directory.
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

    /// The names in the cache directory with their age (not following links), for cleanup; only
    /// in the server's own directory, otherwise nothing (logged).
    #[cfg(unix)]
    fn entries(&self) -> Option<(rustix::fd::OwnedFd, Vec<(String, Duration)>)> {
        let fd = match self.open_dir(false) {
            DirState::Ok(fd) => fd,
            DirState::Missing => return None,
            DirState::Bad => {
                tracing::warn!(dir = %self.dir.display(), "cache directory of precompiled workers is not the server's own (a link, another owner or writable by others); not cleaned up");
                return None;
            }
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let mut out = vec![];
        for e in rustix::fs::Dir::read_from(&fd).ok()?.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n == "." || n == ".." {
                continue;
            }
            let age = rustix::fs::statat(&fd, n.as_str(), rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                .map(|st| Duration::from_secs((now - i64::from(st.st_mtime)).max(0) as u64))
                .unwrap_or_default();
            out.push((n, age));
        }
        Some((fd, out))
    }

    /// Remove the cache files of a package (every engine) at once: its signature check failed or
    /// it is no longer trusted. A file a worker of this process loaded (`keep`) stays.
    fn drop_package(&self, sha: &str, keep: &std::collections::BTreeSet<String>) {
        #[cfg(unix)]
        {
            let Some((fd, names)) = self.entries() else {
                return;
            };
            let prefix = format!("{sha}-");
            for (n, _) in names {
                if n.starts_with(&prefix) && n.ends_with(".cwasm") && !keep.contains(&n) {
                    tracing::info!(file = %n, "precompiled worker of a package no longer trusted removed");
                    let _ = rustix::fs::unlinkat(&fd, n.as_str(), rustix::fs::AtFlags::empty());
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
    fn prune(&self, keep: &std::collections::BTreeSet<String>) {
        #[cfg(unix)]
        {
            let Some((fd, names)) = self.entries() else {
                return;
            };
            let ours = format!("-{}.cwasm", self.hash);
            for (n, age) in names {
                let remove = if n.starts_with(".tmp-") {
                    age > CACHE_TMP_AGE
                } else if n.ends_with(&ours) {
                    !keep.contains(&n) && age > CACHE_UNUSED_AGE
                } else if n.ends_with(".cwasm") {
                    age > CACHE_FOREIGN_AGE
                } else {
                    false
                };
                if remove {
                    let _ = rustix::fs::unlinkat(&fd, n.as_str(), rustix::fs::AtFlags::empty());
                }
            }
        }
        #[cfg(not(unix))]
        let _ = keep;
    }
}

fn verdict_name(v: Verdict) -> &'static str {
    match v {
        Verdict::Ok => "ok",
        Verdict::Poor => "poor",
        Verdict::Empty => "empty",
        Verdict::Skipped => "skipped",
        Verdict::Failed => "failed",
    }
}

fn busy(name: &str) -> BaseError {
    BaseError::new(
        i3cm_core::ErrorKind::Unavailable,
        "worker.busy",
        "too many workers run at the same time",
    )
    .with("worker", name.to_string())
}

fn unknown(name: &str) -> BaseError {
    BaseError::not_found("worker.unknown", "no such worker installed")
        .with("worker", name.to_string())
}

fn needs_tools(name: &str, tools: &str) -> BaseError {
    BaseError::invalid(
        "worker.needs_tools",
        "the worker runs tools, the preview offers none",
    )
    .with("worker", name.to_string())
    .with("tools", tools.to_string())
}

/// Count, size and names of the inputs of a preview.
pub fn check_inputs(inputs: &[Input]) -> IResult<()> {
    if inputs.len() > MAX_INPUTS {
        return Err(BaseError::invalid("worker.too_large", "too many inputs")
            .with("what", "inputs")
            .with("max", MAX_INPUTS));
    }
    let total: usize = inputs.iter().map(|i| i.bytes.len()).sum();
    if total > MAX_INPUT_BYTES {
        return Err(BaseError::invalid(
            "worker.too_large",
            "the inputs exceed the limits of the preview",
        )
        .with("what", "inputs")
        .with("maxBytes", MAX_INPUT_BYTES));
    }
    let mut seen = std::collections::BTreeSet::new();
    for i in inputs {
        if i.name.is_empty() || i.name.len() > 200 || !seen.insert(i.name.as_str()) {
            return Err(BaseError::invalid(
                "worker.bad_input",
                "every input has its own, non-empty name",
            )
            .with("name", i.name.clone()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn manifests_are_checked() {
        assert!(
            Manifest::parse(
                br#"{"name":"mdplain","version":"0.1.0","world":"i3cm:worker@0.1.0","tools":[]}"#
            )
            .is_ok()
        );
        assert!(
            Manifest::parse(br#"{"name":"mdplain","version":"0.1.0","world":"i3cm:worker@0.1.7"}"#)
                .is_ok()
        );
        assert!(Manifest::parse(br#"{"name":"mdplain","version":"0.1.0","world":"i3cm:worker@0.1.0","inputs":["md","content","dms:md"]}"#).is_ok());
        assert_eq!(Manifest::parse(br#"{"name":"mdplain","version":"0.1.0","world":"i3cm:worker@0.1.0","inputs":["Md File"]}"#).unwrap_err().error_id, "worker.bad_manifest");
        assert_eq!(
            Manifest::parse(br#"{"name":"mdplain","version":"0.1.0","world":"i3cm:worker@0.2.0"}"#)
                .unwrap_err()
                .error_id,
            "worker.bad_world"
        );
        assert_eq!(
            Manifest::parse(
                br#"{"name":"Md Plain","version":"0.1.0","world":"i3cm:worker@0.1.0"}"#
            )
            .unwrap_err()
            .error_id,
            "worker.bad_manifest"
        );
        assert_eq!(
            Manifest::parse(br#"{"name":"x","version":"1","world":"i3cm:worker@0.1.0","extra":1}"#)
                .unwrap_err()
                .error_id,
            "worker.bad_manifest"
        );
    }

    #[test]
    fn inputs_are_limited() {
        let i = |n: &str, len: usize| Input {
            name: n.into(),
            media_type: "text/markdown".into(),
            bytes: vec![b'a'; len],
        };
        assert!(check_inputs(&[i("md", 10)]).is_ok());
        assert_eq!(
            check_inputs(&[i("md", 1), i("md", 1)])
                .unwrap_err()
                .error_id,
            "worker.bad_input"
        );
        assert_eq!(
            check_inputs(&(0..17).map(|k| i(&format!("i{k}"), 1)).collect::<Vec<_>>())
                .unwrap_err()
                .error_id,
            "worker.too_large"
        );
        assert_eq!(
            check_inputs(&[i("a", MAX_INPUT_BYTES), i("b", 1)])
                .unwrap_err()
                .error_id,
            "worker.too_large"
        );
    }
}

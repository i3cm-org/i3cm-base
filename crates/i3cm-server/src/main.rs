use anyhow::Result;
use clap::{Parser, Subcommand};
use i3cm_server::{
    EmbeddedDb, Operator, connect, connect_with, default_catalog, runtime, serve, serve_full_until, shutdown_signal, spawn_scheduler,
};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "i3cm-server", version, about = "i3cm core server")]
struct Cli {
    /// PostgreSQL URL
    #[arg(long, env = "I3CM_DATABASE_URL", hide_env_values = true, global = true)]
    db: Option<String>,
    /// File holding the PostgreSQL URL (a secret mounted into the container), instead of --db
    #[arg(long, env = "I3CM_DATABASE_URL_FILE", global = true)]
    db_file: Option<PathBuf>,
    /// catalog.json produced by typecat
    #[arg(long, env = "I3CM_CATALOG", global = true)]
    catalog: Option<PathBuf>,
    /// Directory with module code (`<module>.wasm`); without it, module operations and hooks are off
    #[arg(long, env = "I3CM_MODULES_DIR", global = true)]
    modules_dir: Option<PathBuf>,
    /// Data directory for content and uploads (a volume); required to serve
    #[arg(long, env = "I3CM_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,
    /// Answer as one JSON object on stdout, errors too (`{"error": {"exitCode", "errorId",
    /// "description"}}`); secrets only where no --out file takes them
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum OffersCmd {
    /// Name the offers
    List,
    /// Write the overlay of an offer (collabora, onlyoffice) and offers/office.env into --dir
    Enable {
        name: String,
        /// External base URL of this instance (the office calls and signs it)
        #[arg(long, env = "I3CM_PUBLIC_URL", hide_env_values = true)]
        public_url: String,
        /// Origin of the office as the browser reaches it (e.g. https://office.example.com)
        #[arg(long)]
        office_url: String,
        /// Directory of compose.ui.yaml
        #[arg(long, default_value = ".")]
        dir: std::path::PathBuf,
        /// Owner of a new Collabora proof key (as root; default 1001, the user of collabora/code)
        #[arg(long)]
        key_uid: Option<u32>,
    },
    /// Check an office offer: the files on the host (collabora, onlyoffice, external; default: the
    /// offer offers/office.env was written for), or with --live the running office from inside the
    /// server container. One line per check (ok, warn, FAIL); exit status 1 on FAIL
    Check {
        name: Option<String>,
        /// Directory of compose.ui.yaml
        #[arg(long, default_value = ".")]
        dir: std::path::PathBuf,
        /// Check the discovery, the proof key and the origin as the server sees them (run inside the server container)
        #[arg(long)]
        live: bool,
        /// Exit status 1 on a warning too
        #[arg(long)]
        strict: bool,
    },
    /// Replace Collabora's proof key (same owner and mode, or --key-uid); restart the office afterwards
    RotateKey {
        name: String,
        /// Directory of compose.ui.yaml
        #[arg(long, default_value = ".")]
        dir: std::path::PathBuf,
        /// Owner of the new key (as root)
        #[arg(long)]
        key_uid: Option<u32>,
    },
    /// Write a tool offer for drones (ocrmypdf, docling, converter): overlay plus the runner binary
    Tool {
        name: String,
        /// The i3cm-runner binary (static, from its release)
        #[arg(long)]
        runner: std::path::PathBuf,
        /// SHA-256 the runner's release names (required); a different binary is refused
        #[arg(long)]
        runner_sha256: String,
        /// Directory of compose.ui.yaml
        #[arg(long, default_value = ".")]
        dir: std::path::PathBuf,
    },
    /// An office run elsewhere: its origin (the discovery is <url>/hosting/discovery)
    External {
        office_url: String,
        #[arg(long, env = "I3CM_PUBLIC_URL", hide_env_values = true)]
        public_url: String,
        #[arg(long, default_value = ".")]
        dir: std::path::PathBuf,
    },
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the REST API
    Serve {
        #[arg(long, env = "I3CM_LISTEN", default_value = "0.0.0.0:8480")]
        listen: SocketAddr,
        #[arg(long, default_value_t = 32)]
        pool: usize,
    },
    /// Create a tenant with root room, profiles and an admin login; prints the admin token (valid one day)
    InitTenant {
        name: String,
        #[arg(long, default_value = "admin")]
        admin: String,
        /// Development tenant (studio); only if the operator allows it with I3CM_ALLOW_DEVELOPMENT=true
        #[arg(long)]
        development: bool,
        /// The operator tenant of the instance (one at most): its first person also holds base:operator
        #[arg(long, conflicts_with = "development")]
        operator: bool,
        /// Time zone of the tenant (IANA name such as Europe/Berlin); default: I3CM_TIMEZONE
        #[arg(long)]
        time_zone: Option<String>,
        /// Write the admin token to this file (mode 0600, never overwritten) instead of the output
        #[arg(long)]
        out: Option<PathBuf>,
        /// Label of the admin token (default "command line"), named in the token list and the audit
        #[arg(long)]
        label: Option<String>,
    },
    /// Issue a token for an existing login; prints token and expiry
    CreateToken {
        tenant: String,
        login: String,
        /// Lifetime in days (default 90, at most 365)
        #[arg(long)]
        ttl: Option<i64>,
        /// Write the token to this file (mode 0600, never overwritten); the output names id and expiry only
        #[arg(long)]
        out: Option<PathBuf>,
        /// Label of the token (default "command line"), named in the token list and the audit
        #[arg(long)]
        label: Option<String>,
    },
    /// Invite a person account (the first administrator, a person who lost all devices); prints the
    /// one-time sign-in link (base: I3CM_PUBLIC_URL)
    Invite {
        tenant: String,
        login: String,
        /// Lifetime in hours (default 72, at most 720)
        #[arg(long)]
        ttl: Option<i64>,
        /// Write the link to this file (mode 0600, never overwritten); the output names id and expiry only
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// A new claim for a tenant created through the operator routes whose claim nobody redeemed
    /// (expired or lost): the open claims end; prints the new expiry. HASH: the SHA-256 the future
    /// administrator printed with `i3cm claim new`
    NewClaim { tenant: String, hash: String },
    /// What the operator may add (online office, tools for drones): writes Compose overlays and
    /// settings, starts nothing
    Offers {
        #[command(subcommand)]
        what: OffersCmd,
    },
    /// Move content still held in the database to the data directory (once, after upgrading)
    MigrateBlobs,
    /// Check and report the migration to 0.12, which the server makes at its start: per tenant
    /// what is done and what is left, parts whose whole's rights now reach them, writes to frozen
    /// objects left out, rows that could not be moved, profiles whose assignments act otherwise.
    /// Without an option it only reads (nothing is written, the schema is not touched); prints
    /// JSON on stdout and a short summary on stderr
    #[command(name = "upgrade-012")]
    Upgrade012 {
        /// Only read and report (the default)
        #[arg(long, conflicts_with_all = ["apply", "finish", "accept_dropped"])]
        check: bool,
        /// Make the start migration and complete what it leaves out, per tenant and repeatable:
        /// numbers for transactions written before they were counted (numbers of the others
        /// move), the history index for old versions, the module sync of tenants not synced yet.
        /// With every server stopped; take a new full backup afterwards
        #[arg(long)]
        apply: bool,
        /// After --apply, once the instance is ready: link every blob into its tenant's place,
        /// remove the blob files of the shared layout and the tables one release kept. Cannot be
        /// undone: only a backup taken before brings them back. With every server stopped and
        /// the data directory set
        #[arg(long)]
        finish: bool,
        /// The database records no heartbeats (0.11.0): confirm that every server of the
        /// instance is stopped
        #[arg(long)]
        servers_stopped: bool,
        /// Only this tenant (name)
        #[arg(long)]
        tenant: Option<String>,
        /// Accept for a tenant (name) the profiles the report lists under `dropped` as needing
        /// acceptance (assignments that give other rights than before); repeatable
        #[arg(long = "accept-dropped", value_name = "TENANT")]
        accept_dropped: Vec<String>,
        /// Go on with --apply although a module active in a tenant is not loaded (it stays out,
        /// its profiles give nothing until a package without conditions is installed)
        #[arg(long)]
        allow_not_loaded: bool,
    },
    /// Remove a tenant with all data, history, uploads and its unreferenced blobs for good; a
    /// tenant that is not a development tenant needs --confirm <name>
    PurgeTenant {
        name: String,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Switch an existing tenant to development mode for good: it never goes back. Only if the
    /// operator allows development tenants with I3CM_ALLOW_DEVELOPMENT=true; needs --confirm <tenant>.
    /// Syncs the tenant's modules afterwards: run it with the server's catalog and modules directory
    SetDevelopment {
        tenant: String,
        /// The tenant's name again: the switch cannot be undone
        #[arg(long)]
        confirm: Option<String>,
        /// Switch development mode off: always refused (tenant.development_one_way)
        #[arg(long)]
        off: bool,
    },
    /// Remove one object with its history and parts for good (recorded without content)
    PurgeObject {
        tenant: String,
        id: uuid::Uuid,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Replace values of one object in every version for good (attributes, texts, content), freeze
    /// it and record the redaction without the old values. The file holds {"object", "reason",
    /// "attributes"?, "texts"?, "content"?: {"ticket", "deleteBlob"?}}
    Redact {
        #[arg(long)]
        tenant: String,
        /// The redaction as JSON
        #[arg(long)]
        file: PathBuf,
        /// Who is responsible, for the log
        #[arg(long)]
        who: String,
        /// Confirm freezing an object whose type is never frozen otherwise (an account, group or
        /// room): it stays unchangeable for good
        #[arg(long)]
        freeze_structure: bool,
    },
    /// Rebuild the full-text search index (all tenants, or one; all types, or some) in batches and
    /// wait for it; a rebuild stopped earlier goes on where it stopped. Prints the index size
    ReindexSearch {
        /// Only this tenant (name)
        #[arg(long)]
        tenant: Option<String>,
        /// Only the objects of these types (comma-separated, e.g. wiki:Page,dms:Document)
        #[arg(long = "type")]
        types: Option<String>,
        /// Start over instead of going on with an open rebuild of the same scope
        #[arg(long)]
        restart: bool,
    },
    /// Remove blobs nothing names any more (counter 0 for longer than I3CM_BLOB_GC_GRACE), after
    /// removing expired tickets; one run per instance at a time
    GcBlobs {
        /// Only this tenant (name)
        #[arg(long)]
        tenant: Option<String>,
        /// Also remove files in the tenants' blob directories that have no row (older than the
        /// grace period)
        #[arg(long)]
        files: bool,
    },
    /// Restore tenants from a backup directory (tenants.json, changes/<tenant id>/*.ndjson,
    /// blobs/<aa>/<bb>/<sha256>); prints a report as JSON, exit 1 when a tenant failed, 8 when
    /// contents were lost, 9 when the --report file could not be written
    Restore {
        /// Tenant to restore, by id or name in tenants.json (repeatable; default: every tenant)
        #[arg(long)]
        tenant: Vec<String>,
        /// Restore the tenant OLD (id or name) under the name NEW with a new id (repeatable)
        #[arg(long = "as", value_name = "OLD=NEW")]
        rename: Vec<String>,
        /// The backup directory
        #[arg(long)]
        from: PathBuf,
        /// Restore up to this seq only (later purges are listed, not applied)
        #[arg(long)]
        until: Option<i64>,
        /// rows (every row, the tenant usable), contents (the files), or all
        #[arg(long, default_value = "all")]
        phase: String,
        /// Write the report (the JSON printed, with the hashes of missing contents) to this
        /// file as well, mode 0600
        #[arg(long)]
        report: Option<PathBuf>,
        /// With --phase contents: the last contents run; afterwards contents still missing are
        /// lost (content.lost) instead of pending
        #[arg(long)]
        complete: bool,
        /// The export the waiting tenants came from, when --from is a replacement directory
        /// whose export.json names another id
        #[arg(long)]
        export_id: Option<uuid::Uuid>,
        /// Revoke every token and open invitation of the restored tenants, not only those of
        /// backup readers (phases rows and all)
        #[arg(long)]
        revoke_credentials: bool,
    },
    /// Print the public key upload tokens are checked with (hex, Ed25519)
    UploadKey,
    /// Catalog: check a catalog.json with the server's checker, without a database
    Catalog {
        #[command(subcommand)]
        cmd: CatalogCmd,
    },
    /// Modules: install a signed package (operator)
    Module {
        #[command(subcommand)]
        cmd: ModuleCmd,
    },
    /// Workers: install a signed worker package (operator)
    Worker {
        #[command(subcommand)]
        cmd: WorkerCmd,
    },
    /// Repairs outside the modules (operator)
    Repair {
        #[command(subcommand)]
        cmd: RepairCmd,
    },
    /// Health check for containers: exit 0 when the local server answers `GET /health`
    Health {
        #[arg(long, env = "I3CM_LISTEN", default_value = "0.0.0.0:8480")]
        listen: SocketAddr,
    },
    /// Development: embedded PostgreSQL in a data directory, tenant "dev", serve
    Dev {
        #[arg(long, default_value = ".pgdata")]
        data: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8480")]
        listen: SocketAddr,
    },
}

#[derive(Subcommand)]
enum RepairCmd {
    /// Rebuild the index of token and invitation hashes from the objects (all tenants, or one);
    /// the server does this at every start too. Prints what it added, removed and could not add
    /// (a hash another tenant holds)
    TokenHash {
        /// Only this tenant (name)
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Set or clear a room end of a module's placement rule or assurance (only the module's
    /// carrier sets it otherwise); one order with who and why in the history, the rules evaluated
    /// again at its end
    RoomEnd {
        #[arg(long)]
        tenant: String,
        /// The object holding the end
        #[arg(long)]
        object: uuid::Uuid,
        /// The end, seen from the object (e.g. `room`)
        #[arg(long)]
        end: String,
        /// The room the end points at afterwards
        #[arg(long, conflicts_with = "clear", required_unless_present = "clear")]
        room: Option<uuid::Uuid>,
        /// End the links of the end without a new one
        #[arg(long)]
        clear: bool,
        /// Who repairs (recorded)
        #[arg(long)]
        who: String,
        /// Why (recorded)
        #[arg(long)]
        reason: String,
    },
}

#[derive(Subcommand)]
enum CatalogCmd {
    /// Check a catalog (default: --catalog / I3CM_CATALOG); prints the result as JSON, exit 1 on an error
    Check {
        /// catalog.json to check
        file: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ModuleCmd {
    /// Verify and install `<name>-<version>.tar.gz` (signature in `<file>.sig`) into --modules-dir;
    /// in force after the next start
    Install {
        /// Package file, or `name[@version]` with --registry
        package: PathBuf,
        /// Registry (URL or file of registry.json): install `name[@version]` from it
        #[arg(long, env = "I3CM_REGISTRY", hide_env_values = true)]
        registry: Option<String>,
        /// Further trusted ed25519 public keys (hex), comma-separated; added to the built-in key of
        /// i3cm-org, I3CM_TRUSTED_KEYS and I3CM_TRUSTED_KEYS_FILE
        #[arg(long, value_delimiter = ',')]
        trusted: Vec<String>,
    },
    /// Check module packages as this kernel does at its start and at their installation, without a
    /// database: each package, the merge with the base catalog (--catalog) and the bundled
    /// modules, the model, and the code of every module with operations (compiled and linked).
    /// Signatures, the database and the module sync per tenant are not checked. Prints the report
    /// as JSON, exit 1 when the kernel would refuse or leave out a module
    Check {
        /// Module packages (`<name>-<version>.tar.gz`), or module parts (`<name>.json`, catalog
        /// only: their code is not checked); give the modules a module requires as well
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Bundled modules, joined before the files (default: those of the image)
        #[arg(long, env = "I3CM_BUNDLED_MODULES")]
        bundled: Option<PathBuf>,
        /// Leave the bundled modules out
        #[arg(long)]
        no_bundled: bool,
    },
}

#[derive(Subcommand)]
enum WorkerCmd {
    /// Verify and install `<name>-<version>.tar.gz` (signature in `<file>.sig`) into
    /// `--modules-dir/workers`; in force after the next start
    Install {
        /// Package file
        package: PathBuf,
        /// Further trusted ed25519 public keys (hex), comma-separated
        #[arg(long, value_delimiter = ',')]
        trusted: Vec<String>,
    },
}

/// `--out`: the secret goes into a temporary file (mode 0600) beside the target, which is linked
/// to the target only once it is written completely; an existing target is never overwritten,
/// and a command that fails leaves nothing behind.
struct SecretFile {
    path: PathBuf,
    tmp: PathBuf,
    file: Option<std::fs::File>,
}

impl SecretFile {
    fn create(path: &std::path::Path) -> Result<SecretFile> {
        use std::os::unix::fs::OpenOptionsExt;
        let exists = || {
            exit::fail(
                exit::USAGE,
                "out.exists",
                format!("{} exists: it is not overwritten; name a new file or remove it first", path.display()),
            )
        };
        if path.symlink_metadata().is_ok() {
            return Err(exists());
        }
        let name = path.file_name().ok_or_else(|| anyhow::anyhow!("{}: name a file", path.display()))?.to_string_lossy().to_string();
        let tmp = path.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| anyhow::anyhow!("cannot create a file beside {}: {e}", path.display()))?;
        Ok(SecretFile { path: path.to_path_buf(), tmp, file: Some(file) })
    }

    /// Write the secret (one line) and put the file in place. When that fails, nothing is left
    /// behind and the secret is lost: the error says how to get a new one.
    fn write(mut self, secret: &str, again: &str) -> Result<PathBuf> {
        use std::io::Write;
        let res = (|| -> std::io::Result<()> {
            let f = self.file.as_mut().expect("open");
            f.write_all(secret.as_bytes())?;
            f.write_all(b"\n")?;
            f.sync_all()?;
            // a link does not replace an existing file (a rename would)
            std::fs::hard_link(&self.tmp, &self.path)
        })();
        match res {
            Ok(()) => Ok(self.path.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(anyhow::anyhow!("{} appeared meanwhile and is not overwritten; the secret was not saved: {again}", self.path.display()))
            }
            Err(e) => Err(anyhow::anyhow!("writing {} failed ({e}); the secret was not saved: {again}", self.path.display())),
        }
    }
}

impl Drop for SecretFile {
    /// The temporary file goes in any case (after a successful write the target keeps the content).
    fn drop(&mut self) {
        self.file.take();
        let _ = std::fs::remove_file(&self.tmp);
    }
}

/// Use the data directory for content and uploads.
fn with_data(store: i3cm_store::Store, dir: &std::path::Path) -> Result<i3cm_store::Store> {
    store.with_files(dir).map_err(be)
}

/// The time of day the blob collector runs (`I3CM_BLOB_GC_AT`, `HH:MM` in the server's local
/// time, default 03:30; empty switches the schedule off).
fn blob_gc_at() -> Result<Option<chrono::NaiveTime>> {
    match std::env::var("I3CM_BLOB_GC_AT") {
        Ok(v) if v.trim().is_empty() => Ok(None),
        Ok(v) => chrono::NaiveTime::parse_from_str(v.trim(), "%H:%M")
            .map(Some)
            .map_err(|_| anyhow::anyhow!("I3CM_BLOB_GC_AT={v}: give a time of day as HH:MM, or leave it empty to switch the schedule off")),
        Err(_) => Ok(chrono::NaiveTime::from_hms_opt(3, 30, 0)),
    }
}

/// Expire tickets and upload sessions and clean the staging area every minute; run the blob
/// collector once a day at `gc_at` (one container of the instance at a time).
fn spawn_sweep(store: i3cm_store::Store, gc_at: Option<chrono::NaiveTime>) {
    tokio::spawn(async move {
        let mut last_gc: Option<chrono::NaiveDate> = None;
        loop {
            // a stopping process starts no sweep (each step is one transaction of its own)
            let Some(pass) = store.background_pass() else { return };
            match store.sweep().await {
                Ok(n) if n > 0 => tracing::info!(expired = n, "tickets expired"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e.description, "ticket sweep failed"),
            }
            if let Some(at) = gc_at {
                let now = chrono::Local::now();
                if now.time() >= at && last_gc != Some(now.date_naive()) {
                    // with the stray files of rolled back orders; a failed run is tried again
                    match store.gc_blobs(None, true).await {
                        Ok(v) => {
                            last_gc = Some(now.date_naive());
                            tracing::info!(result = %v, "blob collector ran")
                        }
                        Err(e) => tracing::warn!(error = %e.description, "blob collector failed"),
                    }
                }
            }
            // explicit transactions past their deadline are rolled back
            match store.sweep_transactions().await {
                Ok(n) if n > 0 => tracing::info!(aborted = n, "transactions past their deadline rolled back"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e.description, "rolling back expired transactions failed"),
            }
            // autosaves of office locks that expired without Unlock become versions
            match store.wopi_adopt_expired().await {
                Ok(n) if n > 0 => tracing::info!(versions = n, "autosaves of expired office locks taken as versions"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e.description, "taking autosaves of expired office locks failed"),
            }
            drop(pass);
            if store.pause(std::time::Duration::from_secs(60)).await {
                return;
            }
        }
    });
}

/// The full-text index: a first build for tenants that have none yet (the first start with full-text
/// search), rebuilds after changed configurations, then the background worker that runs them.
async fn spawn_search_builds(store: &i3cm_store::Store) {
    if !store.compound {
        tracing::warn!(
            "the German compound dictionary is not installed: tenants configured with german_compound search with german; see the operator documentation (full-text search)"
        );
    }
    for w in store.default_config_warnings() {
        if w["id"] == "config.unknown" {
            tracing::warn!(config = %w["config"], "I3CM_SEARCH_CONFIGS names a text search configuration PostgreSQL does not know: it is left out (simple when no other is left)");
        }
    }
    match store.schedule_search_builds().await {
        Ok(0) => {}
        Ok(n) => {
            tracing::info!(tenants = n, "search index builds queued; searches answer complete: false until a tenant's first build is done")
        }
        Err(e) => tracing::warn!(error = %e.description, "queueing search index builds failed; run reindex-search"),
    }
    store.spawn_reindexer();
}

/// The database URL: `--db` (`I3CM_DATABASE_URL`) or the first line of the file `--db-file`
/// (`I3CM_DATABASE_URL_FILE`), never both. The URL itself is never part of an error.
fn database_url(url: Option<&str>, file: Option<&std::path::Path>) -> std::result::Result<String, String> {
    match (url.map(str::trim).filter(|u| !u.is_empty()), file) {
        (Some(_), Some(_)) => Err("both I3CM_DATABASE_URL and I3CM_DATABASE_URL_FILE are set: keep one of them (the file keeps the password out of the environment)".into()),
        (Some(u), None) => Ok(u.to_string()),
        (None, Some(f)) => {
            let text = std::fs::read_to_string(f).map_err(|e| format!("cannot read I3CM_DATABASE_URL_FILE {}: {e}", f.display()))?;
            match text.lines().map(str::trim).find(|l| !l.is_empty()) {
                Some(u) => Ok(u.to_string()),
                None => Err(format!("I3CM_DATABASE_URL_FILE {} is empty: write the PostgreSQL URL into it", f.display())),
            }
        }
        (None, None) => Err("--db or I3CM_DATABASE_URL required (or I3CM_DATABASE_URL_FILE naming a file that holds it)".into()),
    }
}

/// `url` with the password of its userinfo replaced by `***`, for output: a PostgreSQL URL
/// carries its password, and what is printed ends up in terminals and logs.
/// Only the userinfo is redacted (not `password=` in the query, nor key-value connection strings):
/// its one caller builds the URL itself.
fn redact_url_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    // the last `@` ends the userinfo even where the password holds `@` or `/` unencoded
    match rest.rsplit_once('@') {
        Some((userinfo, host)) => match userinfo.split_once(':') {
            Some((user, _)) => format!("{scheme}://{user}:***@{host}"),
            None => url.to_string(),
        },
        None => url.to_string(),
    }
}

/// The operator allows development tenants on this instance (unsigned packages need
/// I3CM_ALLOW_UNSIGNED_PACKAGES as well).
fn development_allowed() -> Result<bool> {
    flag("I3CM_ALLOW_DEVELOPMENT")
}

use i3cm_server::install::flag;

/// Read the office's discovery (proof keys, actions): at start until it answers (backoff 5 s to
/// 5 minutes; the office often starts after the server), then every 5 minutes, taking it over only
/// when it changed (offers switched, another office behind the same URL, new keys), and early when
/// a proof failed (keys rotate), at most once a minute.
fn spawn_discovery(url: String, mode: i3cm_api::wopi::ProofMode, public_url: String) {
    tokio::spawn(async move {
        let mut backoff = 5u64;
        let mut last: Option<String> = None;
        loop {
            let ok = match i3cm_api::wopi::refresh_discovery(&url, mode, &public_url, &mut last).await {
                Ok(_) => true,
                Err(e) => {
                    tracing::warn!(error = %e, retry_secs = backoff, "WOPI discovery failed; trying again");
                    false
                }
            };
            // calls refused for their proof wait for this read
            i3cm_api::wopi::discovery_read();
            if ok {
                backoff = 5;
                let fetched = tokio::time::Instant::now();
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(300)) => {}
                    _ = i3cm_api::wopi::REFRESH.notified() => {
                        // at most once a minute, counted from the last read (not after the wake-up)
                        tokio::time::sleep_until(fetched + std::time::Duration::from_secs(60)).await;
                    }
                }
            } else {
                // after a failed read: the backoff, or a minute at most when a proof was refused
                let tried = tokio::time::Instant::now();
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(backoff)) => {}
                    _ = i3cm_api::wopi::REFRESH.notified() => {
                        tokio::time::sleep_until(tried + std::time::Duration::from_secs(backoff.min(60))).await;
                    }
                }
                backoff = (backoff * 3).min(300);
            }
        }
    });
}

#[tokio::main]
async fn main() {
    // logs go to stderr so that command output on stdout stays machine-readable
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tokio_postgres=warn".into()))
        .init();
    // a call that cannot be parsed ends here with exit code 2; with `--json` anywhere in it, also
    // with the JSON error (clap's help and version answers are no errors)
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e)
            if matches!(
                e.kind(),
                clap::error::ErrorKind::DisplayHelp
                    | clap::error::ErrorKind::DisplayVersion
                    | clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) =>
        {
            e.exit()
        }
        Err(e) => {
            if std::env::args().any(|a| a == "--json") {
                let text = e.render().to_string();
                eprint!("{text}");
                println!("{}", serde_json::json!({"error": {"exitCode": exit::USAGE, "errorId": "usage", "description": text.trim()}}));
                std::process::exit(exit::USAGE);
            }
            e.exit()
        }
    };
    let json = cli.json;
    if let Err(e) = run(cli).await {
        let (code, id) = exit::classify(&e);
        eprintln!("Error: {e:#}");
        if json {
            println!("{}", serde_json::json!({"error": {"exitCode": code, "errorId": id, "description": format!("{e:#}")}}));
        }
        std::process::exit(code);
    }
}

/// Exit codes of the commands (fixed; scripts and controllers rely on them).
mod exit {
    use i3cm_core::{BaseError, ErrorKind};

    /// Any other failure.
    pub const OTHER: i32 = 1;
    /// A wrong call or input: unknown option, bad value (clap uses 2 for its own usage errors).
    pub const USAGE: i32 = 2;
    /// What the command would create exists already (`init-tenant` for an existing tenant);
    /// nothing changed.
    pub const EXISTS: i32 = 3;
    /// Something named does not exist: tenant, login, package file.
    pub const NOT_FOUND: i32 = 4;
    /// The database is not configured or not reachable.
    pub const DATABASE: i32 = 5;
    /// Refused: a package without a trusted signature, a setting of the instance that does not
    /// allow it, a conflict with the state.
    pub const REFUSED: i32 = 6;
    /// `upgrade-012 --apply` or `--finish` ran but did not do everything: a step failed in a
    /// tenant, a blob had no file or other bytes, a shared file could not be removed (the report
    /// is printed and says what).
    pub const INCOMPLETE: i32 = 7;
    /// `restore`: done, but contents were missing in the directory and are lost.
    pub const RESTORE_LOST: i32 = 8;
    /// `restore`: done, but the `--report` file could not be written (the report was printed).
    pub const RESTORE_REPORT: i32 = 9;

    /// A failure with its exit code and error id, made by the command itself.
    #[derive(Debug)]
    pub struct Fail {
        pub code: i32,
        pub id: &'static str,
        pub text: String,
    }

    impl std::fmt::Display for Fail {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.text)
        }
    }

    impl std::error::Error for Fail {}

    pub fn fail(code: i32, id: &'static str, text: impl Into<String>) -> anyhow::Error {
        anyhow::Error::new(Fail { code, id, text: text.into() })
    }

    /// Exit code and error id of a failure.
    pub fn classify(e: &anyhow::Error) -> (i32, String) {
        if let Some(f) = e.downcast_ref::<Fail>() {
            return (f.code, f.id.to_string());
        }
        if let Some(b) = e.downcast_ref::<BaseError>() {
            let code = match b.error_id.as_str() {
                "tenant.exists" | "operator.exists" => EXISTS,
                // no connection (the pool), or a fault of the connection rather than of a statement
                "internal"
                    if b.description.starts_with("pool:")
                        || (b.description.starts_with("database:") && !b.params.contains_key("sqlstate")) =>
                {
                    DATABASE
                }
                _ => match b.kind {
                    ErrorKind::NotFound => NOT_FOUND,
                    ErrorKind::Invalid | ErrorKind::Unprocessable => USAGE,
                    ErrorKind::Conflict | ErrorKind::Forbidden | ErrorKind::Unauthenticated => REFUSED,
                    _ => OTHER,
                },
            };
            return (code, b.error_id.clone());
        }
        if let Some(r) = e.downcast_ref::<i3cm_server::install::Refused>() {
            return (REFUSED, r.id.to_string());
        }
        for cause in e.chain() {
            if let Some(io) = cause.downcast_ref::<std::io::Error>()
                && io.kind() == std::io::ErrorKind::NotFound
            {
                return (NOT_FOUND, "file.not_found".into());
            }
            if cause.downcast_ref::<tokio_postgres::Error>().is_some() {
                return (DATABASE, "database.unreachable".into());
            }
        }
        (OTHER, "failed".into())
    }
}

/// A store error, kept for its exit code.
fn be(e: i3cm_core::BaseError) -> anyhow::Error {
    anyhow::Error::new(e)
}

/// Characters of the host user an audit line of the command line names (`cli:<user>`).
const MAX_CLI_USER_CHARS: usize = 64;

/// The host user the audit line names: `USER` without control characters, trimmed, at most
/// [`MAX_CLI_USER_CHARS`] characters; `unknown` when that leaves nothing.
fn cli_user(raw: Option<&str>) -> String {
    let u: String = raw.unwrap_or("").chars().filter(|c| !c.is_control()).collect();
    let u: String = u.trim().chars().take(MAX_CLI_USER_CHARS).collect();
    if u.trim().is_empty() { "unknown".into() } else { u.trim().to_string() }
}

/// The audit line of a command that changed something in a store opened for it alone (worker and
/// module installs): a database that cannot be reached is a warning (`auditFailed`), the command
/// stays done and still answers.
async fn audit_after(url: &str, catalog: &std::path::Path, action: &str, target: &str, answer: &mut serde_json::Value) {
    match connect(url, catalog, 2).await {
        Ok(store) => cli_audit(&store, None, action, target, Some(answer)).await,
        Err(e) => {
            let id = exit::classify(&e).1;
            eprintln!("warning: the command was done, but its audit line could not be written ({id})");
            answer["auditFailed"] = serde_json::json!(id);
        }
    }
}

/// The audit line of a command (see `Store::cli_audit`). The command is done when this runs: a
/// line that cannot be written is reported (stderr, and `auditFailed` in the answer), not
/// hidden, and does not undo the command.
async fn cli_audit(
    store: &i3cm_store::Store,
    tenant: Option<uuid::Uuid>,
    action: &str,
    target: &str,
    answer: Option<&mut serde_json::Value>,
) {
    let user = cli_user(std::env::var("USER").ok().as_deref());
    match store.cli_audit(tenant, &user, action, target).await {
        Ok(true) => {}
        Ok(false) => eprintln!("note: no operator tenant on this instance; {action} is not in an audit trail"),
        Err(e) => {
            eprintln!("warning: the command was done, but its audit line could not be written ({}: {})", e.error_id, e.description);
            if let Some(v) = answer {
                v["auditFailed"] = serde_json::json!(e.error_id);
            }
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    // a yes/no setting with another value stops every command instead of reading as "no", and
    // I3CM_ALLOW_UNSIGNED_PACKAGES without I3CM_ALLOW_DEVELOPMENT stops it as well
    flag("I3CM_ALLOW_DEVELOPMENT")?;
    let unsigned = i3cm_server::install::unsigned_packages_allowed()?;
    let catalog = cli.catalog.clone().unwrap_or_else(default_catalog);
    let db_url = database_url(cli.db.as_deref(), cli.db_file.as_deref());
    let db = || db_url.clone().map_err(|e| exit::fail(exit::DATABASE, "database.not_configured", e));
    match cli.cmd {
        Cmd::Serve { listen, pool } => {
            // settings that would otherwise switch something off silently are checked first
            flag("I3CM_ALLOW_DEVELOPMENT")?;
            flag("I3CM_DEV_HTTP")?;
            if unsigned {
                tracing::warn!(
                    "I3CM_ALLOW_UNSIGNED_PACKAGES is set: module and worker packages without a trusted signature are installed and loaded (marked untrusted); never on a production instance"
                );
            }
            i3cm_api::backup::downloads_limit().map_err(|e| anyhow::anyhow!("{}", e.description))?;
            i3cm_wasm::call_log_ms().map_err(|e| anyhow::anyhow!("{}", e.description))?;
            if i3cm_api::session::dev_http() {
                tracing::warn!(
                    "I3CM_DEV_HTTP is set: device cookies of development tenants go without Secure (plain HTTP); never on a production instance"
                );
            }
            let solo = i3cm_api::session::solo();
            if solo.on {
                tracing::warn!(
                    "I3CM_PUBLIC_URL is a local http address (solo-http): people sign in over plain HTTP from this machine only; the server does not bind to loopback itself, keep its port unreachable from the network (publish it as 127.0.0.1:8480:8480; i3cm-start does)"
                );
                if solo.container && solo.peers.is_none() {
                    tracing::warn!(
                        "solo-http in a container without I3CM_SOLO_PEERS: every sign-in through the browser is refused (signin.not_local), because the server cannot tell this machine from others here; publish the port on 127.0.0.1 only and set I3CM_SOLO_PEERS to the address its connections arrive from (the bridge network, for example 172.16.0.0/12)"
                    );
                }
            }
            // online office: with a discovery URL the WOPI host is on; proof keys in `enforce`
            // need the external base URL, so a missing one stops the start
            let wopi = match std::env::var("I3CM_WOPI_DISCOVERY").ok().map(|u| u.trim().to_string()).filter(|u| !u.is_empty()) {
                Some(url) => {
                    let (mode, public) = i3cm_api::wopi::mode_from_env().map_err(|e| anyhow::anyhow!(e))?;
                    Some((url, mode, public.unwrap_or_default()))
                }
                None => None,
            };
            let operator_token = match std::env::var("I3CM_OPERATOR_TOKEN") {
                Ok(t) if t.trim().chars().count() < 32 => anyhow::bail!(
                    "I3CM_OPERATOR_TOKEN has {} characters (without surrounding spaces), at least 32 are required; set a longer secret or unset the variable to run without the operator surface",
                    t.trim().chars().count()
                ),
                Ok(_) if cli.modules_dir.is_none() => anyhow::bail!(
                    "I3CM_OPERATOR_TOKEN is set but no modules directory: set I3CM_MODULES_DIR (the operator surface installs modules there) or unset I3CM_OPERATOR_TOKEN"
                ),
                // compared without surrounding spaces, as every presented bearer is
                Ok(t) => Some(t.trim().to_string()),
                Err(_) => None,
            };
            if let Some(dir) = &cli.modules_dir {
                // the API reads templates, browser code and sources from this directory
                i3cm_api::dev::set_modules_dir(dir.clone());
                i3cm_server::install::ensure_writable(dir)?;
                // mandatory modules bundled with the image
                if let Some(b) = std::env::var("I3CM_BUNDLED_MODULES").ok().filter(|b| !b.trim().is_empty()) {
                    for line in i3cm_server::install::sync_bundled(std::path::Path::new(&b), dir)? {
                        if line.contains(i3cm_server::install::REPLACED) {
                            // a version the operator installed is gone: worth their attention
                            tracing::warn!("bundled modules: {line}");
                        } else {
                            tracing::info!("bundled modules: {line}");
                        }
                    }
                }
            }
            let data_dir = cli.data_dir.clone().ok_or_else(|| {
                anyhow::anyhow!(
                    "I3CM_DATA_DIR is not set: set it to a writable directory on a volume (content and uploads are stored there)"
                )
            })?;
            let bundled = std::env::var("I3CM_BUNDLED_MODULES").ok().filter(|b| !b.trim().is_empty()).map(std::path::PathBuf::from);
            let server_trust = i3cm_server::install::Trust::from_env(&[])?;
            // not while `upgrade-012` writes (checked again once this instance is recorded)
            i3cm_store::upgrade::refuse_while_running(&db()?).await.map_err(be)?;
            let store = match &cli.modules_dir {
                Some(dir) => with_data(
                    i3cm_server::connect_serving(&db()?, &catalog, dir, bundled.as_deref(), &server_trust, pool).await?,
                    &data_dir,
                )?,
                None => with_data(connect_with(&db()?, &catalog, None, pool).await?, &data_dir)?,
            };
            // a serving instance: its generation orders its sync records against other instances'
            // (the live instance started last decides); the command line does not register
            store.register_instance().await.map_err(be)?;
            // objects with more than one whole from before: counted in the background
            store.log_several_wholes();
            // modules left out because their package was not kept yet (installed before 0.11.1):
            // fetched from the registry in the background; the start does not wait
            if let Some(dir) = cli.modules_dir.clone() {
                let missing: Vec<String> = store.model.not_loaded.iter().filter(|n| n.fetch).map(|n| n.name.clone()).collect();
                if !missing.is_empty() {
                    let (url, trust, reg) = (db()?, server_trust.clone(), std::env::var("I3CM_REGISTRY").ok());
                    tokio::spawn(async move {
                        let lines = i3cm_server::install::fetch_missing_packages(
                            &url,
                            &dir,
                            reg.as_deref(),
                            &trust,
                            &missing,
                            std::time::Duration::from_secs(30),
                            std::time::Duration::from_secs(300),
                        )
                        .await;
                        for l in lines {
                            tracing::warn!("module packages: {l}");
                        }
                    });
                }
            }
            spawn_sweep(store.clone(), blob_gc_at()?);
            spawn_search_builds(&store).await;
            if let Some((url, mode, public_url)) = wopi {
                spawn_discovery(url, mode, public_url);
            }
            let rt = match &cli.modules_dir {
                Some(d) => Some(runtime(&store, d)?),
                None => None,
            };
            if let Some(rt) = &rt {
                let worker = format!("{}-{}", std::env::var("HOSTNAME").unwrap_or_else(|_| "server".into()), std::process::id());
                spawn_scheduler(rt.clone(), worker, std::time::Duration::from_secs(20));
            }
            // operator surface over HTTP: only with a root secret (I3CM_OPERATOR_TOKEN)
            let op = match (operator_token, &cli.modules_dir) {
                (Some(token), Some(dir)) => Some(Operator {
                    token,
                    db_url: db()?,
                    catalog: catalog.clone(),
                    modules_dir: dir.clone(),
                    registry: std::env::var("I3CM_REGISTRY").ok(),
                    trust: i3cm_server::install::Trust::from_env(&[])?,
                    reload_trust: true,
                }),
                _ => None,
            };
            let operator = op.is_some();
            let sync_store = store.clone();
            // SIGTERM (container stop) and SIGINT end the server: as PID 1 of a container it has no
            // default handler, so without this a stop waits for SIGKILL
            // the background work stops with it (see `Store::stop`)
            let idle_store = store.clone();
            let signal = shutdown_signal();
            let stopped_at = std::sync::Arc::new(std::sync::OnceLock::new());
            let at = stopped_at.clone();
            let stop = async move {
                signal.await;
                let _ = at.set(tokio::time::Instant::now());
            };
            let (addr, task) = serve_full_until(store, rt, op, listen, stop).await?;
            tracing::info!(%addr, version = env!("CARGO_PKG_VERSION"), revision = i3cm_api::REVISION, operator, "ready");
            // bring tenants to the installed module versions (new profiles, rights, carriers;
            // lifecycle hooks of module code) in the background, after serving began: a tenant not
            // yet synced answers `tenant.syncing` (503) and is synced ahead at its first request
            for gone in ["I3CM_MODULE_SYNC_BUDGET", "I3CM_MODULE_SYNC_PARALLEL"] {
                if std::env::var_os(gone).is_some() {
                    tracing::warn!(
                        variable = gone,
                        "no longer used: syncs run in the slots of I3CM_SYNC_PARALLEL, tenants asked for first"
                    );
                }
            }
            tokio::spawn(async move {
                match sync_store.sync_modules_all_with(false).await {
                    Ok(all) => log_syncs(&all),
                    // a failed sync must not keep the instance down; the next start tries again
                    Err(e) => {
                        tracing::error!(error = %e.description, params = %serde_json::Value::Object(e.params.clone()), "module sync failed")
                    }
                }
            });
            task.await?;
            // background passes under way (a scheduler tick, a module sync, a rebuild step) get
            // what is left of the same grace as the requests; each is one transaction or goes on
            // at the next start
            if let Some(at) = stopped_at.get().copied()
                && tokio::time::timeout_at(at + i3cm_server::SHUTDOWN_GRACE, idle_store.background_idle()).await.is_err()
            {
                tracing::warn!(grace = ?i3cm_server::SHUTDOWN_GRACE, "stopping: background work still running is cut off");
            }
            tracing::info!("stopped");
            // background work (module sync, scheduler, blocking calls) ends with the process; the
            // runtime would otherwise wait for blocking calls still running
            use std::io::Write;
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
        Cmd::PurgeTenant { name, confirm } => {
            let mut store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            if let Some(d) = &cli.data_dir {
                store = with_data(store, d)?;
            }
            let who = format!("cli:{}", cli_user(std::env::var("USER").ok().as_deref()));
            let r = store.purge_tenant(&name, confirm.as_deref(), &who).await.map_err(be)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::SetDevelopment { tenant, confirm, off } => {
            if off {
                return Err(be(i3cm_store::development::one_way().with("name", tenant.as_str())));
            }
            if !development_allowed()? {
                return Err(be(i3cm_store::development::not_allowed().with("name", tenant.as_str())));
            }
            let mut store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            if let Some(d) = &cli.data_dir {
                store = with_data(store, d)?;
            }
            store.set_development_allowed(true);
            let t = store.tenant_by_name(&tenant).await.map_err(be)?;
            let user = cli_user(std::env::var("USER").ok().as_deref());
            let r = store
                .switch_to_development(i3cm_store::development::SwitchBy::Cli { user: &user }, t, true, confirm.as_deref())
                .await
                .map_err(|e| {
                    if e.error_id == "tenant.development_not_confirmed" {
                        be(e.hint(format!("repeat with --confirm {tenant}: the switch cannot be undone")))
                    } else {
                        be(e)
                    }
                })?;
            if r.unchanged {
                eprintln!("{tenant}: unchanged (a development tenant already)");
            }
            for w in &r.warnings {
                eprintln!("warning: {w}");
            }
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::PurgeObject { tenant, id, confirm } => {
            let mut store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            if let Some(d) = &cli.data_dir {
                store = with_data(store, d)?;
            }
            let who = format!("cli:{}", cli_user(std::env::var("USER").ok().as_deref()));
            let r = store.purge_object(&tenant, id, confirm.as_deref(), &who).await.map_err(be)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::Redact { tenant, file, who, freeze_structure } => {
            let text = std::fs::read_to_string(&file).map_err(|e| anyhow::anyhow!("reading {}: {e}", file.display()))?;
            let body: serde_json::Value = serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{} is no JSON: {e}", file.display()))?;
            let r = i3cm_store::redact::Redaction::parse(&body).map_err(be)?;
            // without the data directory no file could be removed: refused instead of reporting
            // removals that did not happen
            if cli.data_dir.is_none() && r.content.as_ref().is_some_and(|c| c.delete_blob) {
                return Err(be(i3cm_core::BaseError::invalid(
                    "redact.no_data_dir",
                    "deleteBlob needs the data directory of the instance (--data-dir)",
                )));
            }
            let mut store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            if let Some(d) = &cli.data_dir {
                store = with_data(store, d)?;
            }
            let t = store.tenant_by_name(&tenant).await.map_err(be)?;
            let res = store.redact(t, &r, freeze_structure, who.trim()).await.map_err(be)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Cmd::Repair { cmd: RepairCmd::TokenHash { tenant } } => {
            let store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            let err = |e: i3cm_core::BaseError| anyhow::anyhow!("{}: {}", e.error_id, e.description);
            let t = match tenant {
                Some(n) => Some(store.tenant_by_name(&n).await.map_err(err)?),
                None => None,
            };
            let (added, removed, conflicts) = store.rebuild_token_hash(t).await.map_err(err)?;
            println!("{}", serde_json::json!({"added": added, "removed": removed, "conflicts": conflicts}));
        }
        Cmd::Repair { cmd: RepairCmd::RoomEnd { tenant, object, end, room, clear: _, who, reason } } => {
            let store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            let r = store.repair_room_end(&tenant, object, &end, room, &who, &reason).await.map_err(be)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::ReindexSearch { tenant, types, restart } => {
            let store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            let err = |e: i3cm_core::BaseError| anyhow::anyhow!("{}: {}", e.error_id, e.description);
            let tenants = match tenant {
                Some(n) => vec![store.tenant_by_name(&n).await.map_err(err)?],
                None => store.tenant_ids().await.map_err(err)?,
            };
            let types: Option<Vec<String>> = types.map(|t| t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect());
            for t in types.iter().flatten() {
                store.model.require_type(t).map_err(err)?;
            }
            for t in &tenants {
                store.queue_reindex(*t, types.clone(), false, restart).await.map_err(err)?;
            }
            let started = std::time::Instant::now();
            let batches = store.reindex_all().await.map_err(err)?;
            let size = store.index_size().await.map_err(err)?;
            let failed = store.failed_rebuilds().await.map_err(err)?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"tenants": tenants.len(), "batches": batches, "seconds": started.elapsed().as_secs_f64(), "index": size, "failed": failed})
                )?
            );
        }
        Cmd::GcBlobs { tenant, files } => {
            let d = cli.data_dir.clone().ok_or_else(|| anyhow::anyhow!("--data-dir or I3CM_DATA_DIR required"))?;
            let store = with_data(connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?, &d)?;
            let t = match tenant {
                Some(n) => Some(store.tenant_by_name(&n).await.map_err(be)?),
                None => None,
            };
            let r = store.gc_blobs(t, files).await.map_err(be)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::Restore { tenant, rename, from, until, phase, report, complete, export_id, revoke_credentials } => {
            let usage = |d: String| be(i3cm_core::BaseError::invalid("restore.option_invalid", d));
            let phase = i3cm_store::restore::Phase::parse(&phase).ok_or_else(|| usage("--phase: rows, contents or all".into()))?;
            let mut renames = vec![];
            for r in rename {
                let (old, new) = r
                    .split_once('=')
                    .filter(|(o, n)| !o.is_empty() && !n.is_empty())
                    .ok_or_else(|| usage(format!("--as {r}: give OLD=NEW")))?;
                renames.push((old.to_string(), new.to_string()));
            }
            let mut store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            if let Some(d) = &cli.data_dir {
                store = with_data(store, d)?;
            }
            let opt = i3cm_store::restore::RestoreOptions {
                from,
                tenants: tenant,
                renames,
                until,
                phase,
                complete,
                export_id,
                revoke_credentials,
            };
            let r = store.restore(&opt).await.map_err(be)?;
            // the report first: a failure to write the file must not hide what was restored
            let mut shown = r.clone();
            for t in shown["tenants"].as_array_mut().into_iter().flatten() {
                for p in t["contents"]["problems"].as_array_mut().into_iter().flatten() {
                    p.as_object_mut().map(|o| o.remove("sha256"));
                }
            }
            println!("{}", serde_json::to_string_pretty(&shown)?);
            // who can act in each restored tenant, to compare with what is expected
            for t in r["tenants"].as_array().into_iter().flatten().filter(|t| t.get("access").is_some()) {
                let a = &t["access"];
                let n = |p: &str| a[p].as_array().map_or(0, Vec::len);
                eprintln!(
                    "restored {} ({}): {} usable tokens; base:operator {}, base:admin {}, base:backupReader {} holders; tokens revoked: {}",
                    t["as"]["name"].as_str().or(t["tenant"].as_str()).unwrap_or("?"),
                    t["as"]["id"].as_str().or(t["id"].as_str()).unwrap_or("?"),
                    a["usableTokens"],
                    n("base:operator"),
                    n("base:admin"),
                    n("base:backupReader"),
                    t["tokens"]["revoked"]
                );
            }
            // the hashes of missing contents only in the report file, readable by its owner only
            if let Some(p) = report
                && let Err(e) = write_private(&p, &format!("{}\n", serde_json::to_string_pretty(&r)?))
            {
                eprintln!("--report {}: {e}", p.display());
                std::process::exit(exit::RESTORE_REPORT);
            }
            // 1: a tenant failed; 8: contents were lost (not in the directory); 9: the report
            // file could not be written (exits above)
            if r["failed"].as_u64().unwrap_or(0) > 0 {
                std::process::exit(exit::OTHER);
            }
            if r["lost"].as_i64().unwrap_or(0) > 0 {
                std::process::exit(exit::RESTORE_LOST);
            }
        }
        Cmd::UploadKey => {
            let store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 2).await?;
            let k = store.upload_public_key().map_err(be)?;
            if cli.json {
                println!("{}", serde_json::json!({"key": hex::encode(k)}));
            } else {
                println!("{}", hex::encode(k));
            }
        }
        Cmd::Upgrade012 { check: _, apply, finish, servers_stopped, tenant, accept_dropped, allow_not_loaded } => {
            let url = db()?;
            upgrade_012(
                &url,
                &catalog,
                cli.modules_dir.as_deref(),
                cli.data_dir.as_deref(),
                Upgrade { apply, finish, servers_stopped, tenant, accept_dropped, allow_not_loaded },
            )
            .await?;
        }
        Cmd::MigrateBlobs => {
            let d = cli.data_dir.clone().ok_or_else(|| anyhow::anyhow!("--data-dir or I3CM_DATA_DIR required"))?;
            let store = with_data(connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?, &d)?;
            let n = store.migrate_blobs().await.map_err(be)?;
            println!("{}", serde_json::json!({"moved": n}));
        }
        Cmd::Catalog { cmd: CatalogCmd::Check { file } } => {
            let path = file.unwrap_or(catalog);
            let json = std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
            match i3cm_core::Model::from_json(&json) {
                Ok(m) => {
                    println!("{}", serde_json::json!({ "ok": true, "modules": m.catalog.modules.len(), "types": m.catalog.types.len() }))
                }
                Err(e) => {
                    println!(
                        "{}",
                        serde_json::json!({ "ok": false, "error_id": e.error_id, "description": e.description, "params": e.params })
                    );
                    std::process::exit(1);
                }
            }
        }
        Cmd::Module { cmd: ModuleCmd::Check { files, bundled, no_bundled } } => {
            let bundled = bundled.filter(|b| !no_bundled && !b.to_string_lossy().trim().is_empty());
            let r = i3cm_server::install::check_modules(&catalog, bundled.as_deref(), &files)
                .map_err(|e| exit::fail(exit::USAGE, "module_check.usage", format!("{e:#}")))?;
            println!("{}", serde_json::to_string_pretty(&r)?);
            if !r.ok {
                std::process::exit(1);
            }
        }
        Cmd::Worker { cmd: WorkerCmd::Install { package, trusted } } => {
            let dir = cli
                .modules_dir
                .clone()
                .ok_or_else(|| exit::fail(exit::USAGE, "modules_dir.missing", "--modules-dir or I3CM_MODULES_DIR required"))?;
            let trust = i3cm_server::install::Trust::from_env(&trusted)?;
            let server = i3cm_server::install::Trust::from_env(&[])?;
            let r = i3cm_server::install::install_worker_for(&dir, &package, &trust, &server)?;
            if r.unchanged {
                eprintln!("{} {}: unchanged (this package is installed already)", r.worker, r.version);
            }
            let mut v = serde_json::to_value(&r)?;
            // a worker installs without the database; the audit line needs it
            match db() {
                Ok(url) => {
                    let target = format!("{} {} {}{}", r.worker, r.version, r.sha256, if r.unchanged { " unchanged" } else { "" });
                    audit_after(&url, &catalog, "cli.worker_install", &target, &mut v).await;
                }
                Err(_) => eprintln!(
                    "note: no database configured (I3CM_DATABASE_URL or I3CM_DATABASE_URL_FILE); the installation is not in an audit trail"
                ),
            }
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::Module { cmd: ModuleCmd::Install { package, registry, trusted } } => {
            let dir = cli
                .modules_dir
                .clone()
                .ok_or_else(|| exit::fail(exit::USAGE, "modules_dir.missing", "--modules-dir or I3CM_MODULES_DIR required"))?;
            let trust = i3cm_server::install::Trust::from_env(&trusted)?;
            if trust.keys.is_empty() && trust.bound.is_empty() && !trust.allow_unsigned {
                return Err(exit::fail(
                    exit::REFUSED,
                    "module.untrusted",
                    "no trusted keys (built-in key of i3cm-org, --trusted, I3CM_TRUSTED_KEYS or I3CM_TRUSTED_KEYS_FILE)",
                ));
            }
            let r = match &registry {
                Some(src) if !package.exists() => {
                    let spec = package.to_string_lossy().to_string();
                    let (name, version) = match spec.split_once('@') {
                        Some((n, v)) => (n.to_string(), Some(v.to_string())),
                        None => (spec, None),
                    };
                    i3cm_server::install::install_from_registry_with(&db()?, &catalog, &dir, src, &name, version.as_deref(), &trust).await?
                }
                _ => i3cm_server::install::install_with(&db()?, &catalog, &dir, &package, &trust).await?,
            };
            if r.unchanged {
                eprintln!("{}: unchanged (this package is installed already)", r.module);
            }
            let mut v = serde_json::to_value(&r)?;
            let target = format!("{} {}{}", r.module, r.sha256, if r.unchanged { " unchanged" } else { "" });
            audit_after(&db()?, &catalog, "cli.module_install", &target, &mut v).await;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::InitTenant { name, admin, development, operator, time_zone, out, label } => {
            if development && !development_allowed()? {
                return Err(exit::fail(
                    exit::REFUSED,
                    "tenant.development_not_allowed",
                    "development tenants are not allowed on this instance (operator: I3CM_ALLOW_DEVELOPMENT=true)",
                ));
            }
            let label = i3cm_store::tenant::check_plain_label(label.as_deref()).map_err(be)?;
            let file = out.as_deref().map(SecretFile::create).transpose()?;
            let mut store = connect_with(&db()?, &catalog, cli.modules_dir.as_deref(), 4).await?;
            if let Some(d) = &cli.data_dir {
                store = with_data(store, d)?;
            }
            // a tenant of this name exists already: nothing changes, exit code 3 (tenant.exists)
            let init =
                store.init_tenant_cli(&name, &admin, development, operator, time_zone.as_deref(), label.as_deref()).await.map_err(be)?;
            let mut v = serde_json::to_value(&init)?;
            let kind = if operator {
                " operator"
            } else if development {
                " development"
            } else {
                ""
            };
            let target = format!("{name}{kind} {admin} token {} {}", init.token_id, label.as_deref().unwrap_or("command line"));
            cli_audit(&store, Some(init.tenant), "cli.init_tenant", &target, Some(&mut v)).await;
            if let Some(f) = file {
                let path = f.write(
                    &init.token,
                    &format!(
                        "issue a token with `i3cm-server create-token {name} {admin}` or a link with `i3cm-server invite {name} {admin}`"
                    ),
                )?;
                if let Some(o) = v.as_object_mut() {
                    o.remove("token");
                }
                v["tokenFile"] = serde_json::json!(path);
            }
            if operator {
                v["operator"] = serde_json::json!(true);
            }
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::CreateToken { tenant, login, ttl, out, label } => {
            let label = i3cm_store::tenant::check_plain_label(label.as_deref()).map_err(be)?;
            let file = out.as_deref().map(SecretFile::create).transpose()?;
            let store = connect(&db()?, &catalog, 4).await?;
            let t = store.tenant_by_name(&tenant).await.map_err(be)?;
            let a = store.account_by_login(t, &login).await.map_err(be)?;
            let issued = store.create_token_labeled(t, a, ttl, label.as_deref()).await.map_err(be)?;
            let label = label.unwrap_or_else(|| "command line".into());
            let mut v = serde_json::json!({"id": issued.id, "expiresAt": issued.expires_at, "label": label});
            cli_audit(&store, Some(t), "cli.create_token", &format!("{login} {} {label}", issued.id), Some(&mut v)).await;
            match file {
                Some(f) => {
                    let path =
                        f.write(&issued.token, "issue a new token with create-token and revoke the lost one (GET /v1/tokens lists it)")?;
                    v["tokenFile"] = serde_json::json!(path);
                    println!("{v}");
                }
                None if cli.json => {
                    v["token"] = serde_json::json!(issued.token);
                    println!("{v}");
                }
                None => {
                    if let Some(exp) = issued.expires_at {
                        eprintln!("expires: {}", exp.to_rfc3339());
                    }
                    eprintln!("id: {}", issued.id);
                    println!("{}", issued.token);
                }
            }
        }
        Cmd::Offers { what } => match what {
            OffersCmd::List => i3cm_server::offers::list(),
            OffersCmd::Enable { name, public_url, office_url, dir, key_uid } => {
                i3cm_server::offers::enable(&dir, &name, &public_url, &office_url, key_uid)?
            }
            OffersCmd::Check { name, dir, live, strict } => {
                if live && name.is_some() {
                    eprintln!("--live checks the running office the server is set up for; the offer name is not used");
                }
                let findings = if live {
                    i3cm_server::offers::check_live(&i3cm_server::offers::LiveSettings::from_env()).await
                } else {
                    i3cm_server::offers::check_files(&dir, name.as_deref(), &i3cm_server::offers::file_meta)
                };
                let code = i3cm_server::offers::report(&findings, strict);
                if code != 0 {
                    std::process::exit(code);
                }
            }
            OffersCmd::RotateKey { name, dir, key_uid } => i3cm_server::offers::rotate_key(&dir, &name, key_uid)?,
            OffersCmd::External { office_url, public_url, dir } => i3cm_server::offers::external(&dir, &office_url, &public_url)?,
            OffersCmd::Tool { name, runner, runner_sha256, dir } => i3cm_server::offers::tool(&dir, &name, &runner, &runner_sha256)?,
        },
        Cmd::NewClaim { tenant, hash } => {
            let store = connect(&db()?, &catalog, 4).await?;
            let t = store.tenant_by_name(&tenant).await.map_err(be)?;
            let made = store.operator_reissue_claim(&i3cm_store::operator::OperatorCaller::Host, t, &hash).await.map_err(be)?;
            println!(
                "{}",
                serde_json::json!({"id": made.id, "name": made.name, "adminAccount": made.admin_account, "claimExpiresAt": made.claim_expires_at})
            );
        }
        Cmd::Invite { tenant, login, ttl, out } => {
            let file = out.as_deref().map(SecretFile::create).transpose()?;
            let store = connect(&db()?, &catalog, 4).await?;
            let t = store.tenant_by_name(&tenant).await.map_err(be)?;
            let a = store.account_by_login(t, &login).await.map_err(be)?;
            let i = store.create_invitation_unchecked(t, a, ttl).await.map_err(be)?;
            let base = std::env::var("I3CM_PUBLIC_URL").unwrap_or_default();
            if base.is_empty() {
                eprintln!("I3CM_PUBLIC_URL is not set: put the address of the web interface in front of the link");
            }
            let link = format!("{}/#invite={}", base.trim_end_matches('/'), i.secret);
            let mut v = serde_json::json!({"id": i.id, "expiresAt": i.expires_at});
            cli_audit(&store, Some(t), "cli.invite", &format!("{login} {}", i.id), Some(&mut v)).await;
            match file {
                Some(f) => {
                    let path = f.write(
                        &link,
                        "issue a new invitation; the lost one lapses unused (or revoke it with DELETE /v1/invitations/{id})",
                    )?;
                    v["linkFile"] = serde_json::json!(path);
                    println!("{v}");
                }
                None if cli.json => {
                    v["link"] = serde_json::json!(link);
                    println!("{v}");
                }
                None => {
                    eprintln!("expires: {}", i.expires_at.to_rfc3339());
                    println!("{link}");
                }
            }
        }
        Cmd::Health { listen } => {
            let host = match listen.ip() {
                std::net::IpAddr::V4(ip) if ip.is_unspecified() => std::net::IpAddr::from([127, 0, 0, 1]),
                std::net::IpAddr::V6(ip) if ip.is_unspecified() => std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                ip => ip,
            };
            let url = format!("http://{}/health", SocketAddr::new(host, listen.port()));
            let res = reqwest::Client::builder().timeout(std::time::Duration::from_secs(3)).no_proxy().build()?.get(&url).send().await;
            match res {
                Ok(r) if r.status().is_success() => {
                    if cli.json {
                        println!("{}", serde_json::json!({"healthy": true, "url": url}));
                    }
                }
                Ok(r) => return Err(exit::fail(exit::OTHER, "health.failed", format!("not healthy: {url} answered {}", r.status()))),
                Err(e) => return Err(exit::fail(exit::OTHER, "health.failed", format!("not healthy: {url}: {e}"))),
            }
        }
        Cmd::Dev { data, listen } => {
            let pg = EmbeddedDb::start(Some(std::fs::canonicalize(".").unwrap_or_default().join(data))).await?;
            let url = pg.database("i3cm").await?;
            let dir = cli.data_dir.clone().unwrap_or_else(|| std::fs::canonicalize(".").unwrap_or_default().join(".data"));
            let store = with_data(connect(&url, &catalog, 32).await?, &dir)?;
            store.register_instance().await.map_err(be)?;
            // objects with more than one whole from before: counted in the background
            store.log_several_wholes();
            spawn_sweep(store.clone(), blob_gc_at()?);
            spawn_search_builds(&store).await;
            match store.tenant_by_name("dev").await {
                Ok(_) => tracing::info!("tenant dev exists; use create-token for a new token"),
                Err(_) => {
                    let init = store.init_tenant("dev", "admin").await.map_err(be)?;
                    println!("admin token: {}", init.token);
                }
            }
            let (addr, task) = serve(store, listen).await?;
            println!("database: {}\nlistening: http://{addr}", redact_url_password(&url));
            tokio::select! {
                _ = task => {}
                _ = shutdown_signal() => {}
            }
            pg.stop().await?;
        }
    }
    Ok(())
}

/// What `upgrade-012` is asked to do besides reading.
struct Upgrade {
    apply: bool,
    finish: bool,
    servers_stopped: bool,
    tenant: Option<String>,
    accept_dropped: Vec<String>,
    allow_not_loaded: bool,
}

/// `upgrade-012`: read first (a connection of its own, read-only); only `--apply`, `--finish` and
/// `--accept-dropped` take the upgrade lock and open the store, which makes the start migration.
/// Exit code 0 for a check (readiness is `ready` in the JSON) and for a writing run that did
/// everything; `exit::INCOMPLETE` (7) after printing the report when a step failed in a tenant,
/// a blob had no file or other bytes, or a shared file could not be removed.
async fn upgrade_012(
    url: &str,
    catalog: &std::path::Path,
    modules_dir: Option<&std::path::Path>,
    data_dir: Option<&std::path::Path>,
    u: Upgrade,
) -> Result<()> {
    use i3cm_store::upgrade;
    if u.finish && u.tenant.is_some() {
        return Err(exit::fail(exit::USAGE, "usage", "--finish works on the whole instance: leave out --tenant"));
    }
    if u.finish && data_dir.is_none() {
        return Err(exit::fail(
            exit::USAGE,
            upgrade::NO_DATA_DIR,
            "--finish needs the data directory of the instance: set I3CM_DATA_DIR (or --data-dir)",
        ));
    }
    let writes = u.apply || u.finish || !u.accept_dropped.is_empty();
    // held until the end: a server does not start meanwhile, a second run is refused
    let _lock = if writes { Some(upgrade::lock(url).await.map_err(be)?) } else { None };
    let trust = i3cm_server::install::Trust::from_env(&[])?;
    let bundled = std::env::var("I3CM_BUNDLED_MODULES").ok().filter(|b| !b.trim().is_empty()).map(std::path::PathBuf::from);
    // as the start does: the image's mandatory modules into the modules directory (not when only
    // reading: the check reads the directory as it is)
    if writes && let (Some(dir), Some(b)) = (modules_dir, &bundled) {
        i3cm_server::install::ensure_writable(dir)?;
        for line in i3cm_server::install::sync_bundled(b, dir)? {
            eprintln!("bundled modules: {line}");
        }
    }
    let model = match modules_dir {
        Some(dir) => i3cm_server::serving_model(url, catalog, dir, bundled.as_deref(), &trust).await?,
        None => i3cm_server::install::load_model(catalog, None)?,
    };
    let scope = upgrade::Scope { tenant: u.tenant.clone() };
    let mut report = upgrade::check(url, &model, data_dir, &scope).await.map_err(be)?;
    let mut incomplete: Vec<String> = vec![];
    if writes {
        // refused before anything is written
        match report["servingInstances"].as_i64() {
            Some(n) if n > 0 => {
                eprintln!("{}", upgrade::summary(&report));
                return Err(exit::fail(
                    exit::REFUSED,
                    upgrade::SERVER_RUNNING,
                    "a server of this database is running: stop every server of the instance first",
                ));
            }
            None if !u.servers_stopped => {
                eprintln!("{}", upgrade::summary(&report));
                return Err(exit::fail(
                    exit::REFUSED,
                    upgrade::SERVERS_UNKNOWN,
                    "this database records no heartbeats (0.11.0), so running servers cannot be seen: stop every server of the instance, then repeat with --servers-stopped",
                ));
            }
            _ => {}
        }
        let blocking: Vec<String> = report["modules"]["notLoaded"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["activeIn"].as_array().is_some_and(|a| !a.is_empty()))
            .map(|m| {
                format!(
                    "{} ({}, active in {})",
                    m["module"].as_str().unwrap_or(""),
                    m["errorId"].as_str().unwrap_or(""),
                    m["activeIn"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
                        .unwrap_or_default()
                )
            })
            .collect();
        if (u.apply || u.finish) && !blocking.is_empty() && !u.allow_not_loaded {
            eprintln!("{}", upgrade::summary(&report));
            return Err(exit::fail(
                exit::REFUSED,
                upgrade::MODULES_NOT_READY,
                format!(
                    "modules active in a tenant are not loaded: {}; install packages without conditions first, or go on with --allow-not-loaded",
                    blocking.join("; ")
                ),
            ));
        }
        let mut store = i3cm_server::connect_model(url, model, 8).await?;
        if let Some(d) = data_dir {
            store = with_data(store, d)?;
        }
        let who = format!("cli:{}", cli_user(std::env::var("USER").ok().as_deref()));
        let mut accepted = serde_json::Map::new();
        for name in &u.accept_dropped {
            let list = store.upgrade_accept(name, &who).await.map_err(be)?;
            let t = store.tenant_by_name(name).await.map_err(be)?;
            let profiles: Vec<&str> = list.iter().filter_map(|d| d["profile"].as_str()).collect();
            cli_audit(&store, Some(t), "upgrade-012 accept-dropped", &profiles.join(","), None).await;
            if list.is_empty() {
                eprintln!("accepted in {name}: nothing (no profile needs acceptance)");
            }
            for d in &list {
                eprintln!(
                    "accepted in {name}: {} ({}, {} assignment(s){}, after the sync: {})",
                    d["profile"].as_str().unwrap_or(""),
                    d["reason"].as_str().unwrap_or(""),
                    d["assignments"],
                    if d["blocks"] == serde_json::json!(true) { ", it blocked" } else { "" },
                    d["afterSync"].as_str().unwrap_or("")
                );
            }
            accepted.insert(name.clone(), serde_json::json!(list));
        }
        let mut applied = serde_json::Value::Null;
        let mut finished = serde_json::Value::Null;
        if u.apply || u.finish {
            // module code, so that the syncs run the modules' lifecycle hooks
            let _rt = match modules_dir {
                Some(d) => Some(i3cm_server::runtime(&store, d)?),
                None => None,
            };
            applied = store.upgrade_apply(&scope, &|line| eprintln!("{line}")).await.map_err(be)?;
            for n in applied["failed"].as_array().into_iter().flatten().filter_map(|n| n.as_str()) {
                incomplete.push(format!("tenant {n}: a step failed"));
            }
            if applied["generators"].get("error").is_some() {
                incomplete.push("the move of the generators failed".into());
            }
        }
        report = upgrade::check(url, &store.model, data_dir, &scope).await.map_err(be)?;
        if u.finish && incomplete.is_empty() {
            finished = match store.upgrade_finish(&report).await {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{}", upgrade::summary(&report));
                    return Err(be(e));
                }
            };
            cli_audit(&store, None, "upgrade-012 finish", "instance", None).await;
            if finished.get("stopped").is_some() {
                incomplete.push("blobs without a file or with other bytes: nothing removed".into());
            }
            if finished["blobs"]["removeErrors"].as_array().is_some_and(|e| !e.is_empty()) {
                incomplete.push("shared blob files that could not be removed".into());
            }
            report = upgrade::check(url, &store.model, data_dir, &scope).await.map_err(be)?;
        } else if u.finish {
            incomplete.push("--finish not run".into());
        }
        if let Some(per) = applied.get("tenants").and_then(|t| t.as_object()) {
            for t in report["tenants"].as_array_mut().into_iter().flatten() {
                if let Some(a) = t["tenant"].as_str().and_then(|n| per.get(n)) {
                    t["applied"] = a.clone();
                }
            }
        }
        report["mode"] = serde_json::json!(if u.finish {
            "finish"
        } else if u.apply {
            "apply"
        } else {
            "accept"
        });
        if !applied.is_null() {
            report["applySeconds"] = applied["seconds"].clone();
            report["generatorMove"] = applied["generators"].clone();
            let objects = report["objects"].as_f64().unwrap_or(0.0);
            let secs = applied["seconds"].as_f64().unwrap_or(0.0);
            if objects > 0.0 {
                report["secondsPerMillionObjects"] = serde_json::json!(secs / objects * 1_000_000.0);
            }
        }
        if !accepted.is_empty() {
            report["accepted"] = serde_json::Value::Object(accepted);
        }
        if !finished.is_null() {
            report["finished"] = finished;
        }
        if !incomplete.is_empty() {
            report["incomplete"] = serde_json::json!(incomplete);
        }
    }
    eprintln!("{}", upgrade::summary(&report));
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !incomplete.is_empty() {
        eprintln!("upgrade-012: not complete: {}", incomplete.join("; "));
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(exit::INCOMPLETE);
    }
    Ok(())
}

/// Log what module syncs changed, noticed and could not do.
fn log_syncs(all: &[i3cm_store::tenant::ModuleSync]) {
    for s in all {
        for c in &s.changes {
            tracing::info!(tenant = %s.tenant, "module sync: {c}");
        }
        for w in &s.warnings {
            tracing::warn!(tenant = %s.tenant, "module sync: {w}");
        }
        for e in &s.failed {
            tracing::error!(tenant = %s.tenant, error = %e.error_id, params = %serde_json::Value::Object(e.params.clone()), "module sync failed; the module stays blocked (module.upgrade_pending), repeated at the next start or by `POST /v1/operator/modules/sync`");
        }
    }
}

/// Write a file only its owner can read (mode 0600), replacing an earlier one.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut f = o.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_printed_database_url_hides_its_password() {
        let r = super::redact_url_password;
        assert_eq!(r("postgresql://postgres:s3cret@localhost:5432/i3cm"), "postgresql://postgres:***@localhost:5432/i3cm");
        assert_eq!(r("postgres://u:p@ss/w@h/db?sslmode=require"), "postgres://u:***@h/db?sslmode=require");
        assert_eq!(r("postgres://u@h/db"), "postgres://u@h/db");
        assert_eq!(r("postgres://h:5432/db"), "postgres://h:5432/db");
        assert_eq!(r("not a url"), "not a url");
    }

    #[test]
    fn cli_user_is_short_and_one_line() {
        assert_eq!(super::cli_user(Some("ops")), "ops");
        assert_eq!(super::cli_user(Some("  ops\n cli:root \u{7}")), "ops cli:root");
        assert_eq!(super::cli_user(Some("\n\t")), "unknown");
        assert_eq!(super::cli_user(None), "unknown");
        assert_eq!(super::cli_user(Some(&"x".repeat(500))).chars().count(), super::MAX_CLI_USER_CHARS);
    }
}

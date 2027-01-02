//! i3cm-server: wiring of catalog, store and API; optional embedded PostgreSQL for
//! development, tests and load tests.

pub mod install;
pub mod offers;

use anyhow::{Context, Result};
use i3cm_core::Model;
use i3cm_store::Store;
use postgresql_embedded::{PostgreSQL, Settings};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub use i3cm_store;

/// Load and check catalog.json.
pub fn load_catalog(path: &Path) -> Result<Model> {
    let json = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let m = Model::from_json(&json)
        .map_err(|e| anyhow::anyhow!("{}: {} {}", e.error_id, e.description, serde_json::Value::Object(e.params)))?;
    warn_reserved_ends(&m);
    Ok(m)
}

/// Log the ends of module references named like an end of `base:clonedFrom` (`clonedFrom`,
/// `clones`): packages built before typecat reserved the names load, and at the module's type its
/// end keeps the name (the kernel's end is hidden there).
pub fn warn_reserved_ends(m: &Model) {
    for (reference, end) in m.reserved_end_clashes() {
        tracing::warn!(
            reference = %reference,
            end = %end,
            "a module reference has an end named like an end of base:clonedFrom (reserved): at its type the module's end keeps the name and hides the kernel's; rebuild the module with a new name"
        );
    }
}

/// Default location of catalog.json (repository root), overridable by I3CM_CATALOG.
pub fn default_catalog() -> PathBuf {
    std::env::var("I3CM_CATALOG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog.json")))
}

/// Catalog for the kernel's own tests: the kernel types plus the test module
/// `tests/modules/sample` (mail, documents, tasks). Built once per process with typecat.
pub fn test_catalog() -> PathBuf {
    static CAT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    CAT.get_or_init(|| {
        let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        if let Ok(p) = std::env::var("I3CM_TEST_CATALOG") {
            return PathBuf::from(p);
        }
        let out = std::env::temp_dir().join(format!("i3cm-test-catalog-{}.json", std::process::id()));
        let st = std::process::Command::new("node")
            .arg(root.join("tools/typecat/typecat.mjs"))
            .arg(root.join("types"))
            .arg("--module")
            .arg(root.join("tests/modules/sample"))
            .arg("--out")
            .arg(&out)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("node (typecat) for the test catalog");
        assert!(st.success(), "typecat failed for the test catalog");
        out
    })
    .clone()
}

/// A PostgreSQL server run as a child process; stopped on drop of the handle owner.
pub struct EmbeddedDb {
    pub pg: PostgreSQL,
}

impl EmbeddedDb {
    /// Start a server. `data_dir = None` gives a temporary cluster removed afterwards.
    pub async fn start(data_dir: Option<PathBuf>) -> Result<EmbeddedDb> {
        Self::start_with(data_dir, &[]).await
    }

    /// [`EmbeddedDb::start`] with further server settings (`postgresql.conf` names and values),
    /// e.g. `shared_preload_libraries` for a test that counts statements.
    pub async fn start_with(data_dir: Option<PathBuf>, settings: &[(&str, &str)]) -> Result<EmbeddedDb> {
        let mut s = Settings::default();
        match data_dir {
            Some(d) => {
                s.data_dir = d;
                s.temporary = false;
            }
            None => s.temporary = true,
        }
        // a test binary keeps the idle pools of its many stores open until it ends (the modules
        // tests reach about 300)
        s.configuration.insert("max_connections".into(), "400".into());
        s.configuration.insert("fsync".into(), "off".into());
        s.configuration.insert("synchronous_commit".into(), "off".into());
        s.configuration.insert("shared_buffers".into(), "256MB".into());
        for (k, v) in settings {
            s.configuration.insert((*k).into(), (*v).into());
        }
        // the default wait for pg_ctl (5 s) is too short where many test binaries start their
        // servers at once on a loaded build host; I3CM_PG_START_TIMEOUT (seconds) overrides 120
        let secs = std::env::var("I3CM_PG_START_TIMEOUT").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
        s.timeout = Some(std::time::Duration::from_secs(secs));
        let mut pg = PostgreSQL::new(s);
        // The first setup on a machine downloads PostgreSQL through the GitHub API, which
        // throttles shared addresses now and then (403, 504); a few waits get past that. Only
        // failed requests (their message names the url) are tried again, at most 150 s in all.
        let mut wait = std::time::Duration::from_secs(10);
        for attempt in 1.. {
            match pg.setup().await {
                Ok(()) => break,
                Err(e) if attempt < 5 && e.to_string().contains("for url") => {
                    tracing::warn!("embedded PostgreSQL download failed (attempt {attempt}), retrying in {}s: {e}", wait.as_secs());
                    tokio::time::sleep(wait).await;
                    wait *= 2;
                }
                Err(e) => return Err(e).context("embedded PostgreSQL setup"),
            }
        }
        pg.start().await.context("embedded PostgreSQL start")?;
        Ok(EmbeddedDb { pg })
    }

    /// Create (if needed) a database and return its URL.
    pub async fn database(&self, name: &str) -> Result<String> {
        if !self.pg.database_exists(name).await? {
            self.pg.create_database(name).await?;
        }
        Ok(self.pg.settings().url(name))
    }

    pub async fn stop(&self) -> Result<()> {
        self.pg.stop().await?;
        Ok(())
    }
}

pub async fn connect(url: &str, catalog: &Path, pool: usize) -> Result<Store> {
    connect_with(url, catalog, None, pool).await
}

/// Connect with the base catalog plus the module parts installed in `modules_dir`.
pub async fn connect_with(url: &str, catalog: &Path, modules_dir: Option<&Path>, pool: usize) -> Result<Store> {
    let model = install::load_model(catalog, modules_dir)?;
    Store::connect(url, model, pool).await.map_err(|e| {
        let detail = format!("{:?}", e.params);
        anyhow::Error::new(e).context(detail)
    })
}

/// Connect for serving: the module parts are checked one by one (guardian profiles only from
/// `base`, packages signed by a key trusted now or files of the image's bundle, see
/// [`install::trust_check`]); parts that may not load stay out instead of stopping the start.
pub async fn connect_serving(
    url: &str,
    catalog: &Path,
    modules_dir: &Path,
    bundled: Option<&Path>,
    trust: &install::Trust,
    pool: usize,
) -> Result<Store> {
    let model = serving_model(url, catalog, modules_dir, bundled, trust).await?;
    connect_model(url, model, pool).await
}

/// The model a serving instance loads (see [`connect_serving`]), without writing to the
/// database (it reads which packages were installed).
pub async fn serving_model(
    url: &str,
    catalog: &Path,
    modules_dir: &Path,
    bundled: Option<&Path>,
    trust: &install::Trust,
) -> Result<i3cm_core::Model> {
    let installed = install::installed_packages(url).await?;
    // module code is linked as the runtime links it: code that does not fit leaves only its own
    // module out (with `loadError`), unless the module is mandatory
    let fit = install::code_fit(url, modules_dir).await?;
    let mandatory = std::cell::RefCell::new(vec![]);
    let check = install::fit_check(modules_dir, install::trust_check(modules_dir, bundled, trust, &installed), &fit, &mandatory);
    let mut model = install::load_model_checked(catalog, Some(modules_dir), &check)?;
    drop(check);
    if let Some(why) = mandatory.into_inner().into_iter().next() {
        anyhow::bail!("{why}");
    }
    model.checking = !trust.allow_unsigned;
    model.bundled =
        model.catalog.modules.iter().map(|m| m.name.clone()).filter(|n| install::from_bundle(modules_dir, bundled, n)).collect();
    Ok(model)
}

/// Connect with a loaded model (the start migration runs here).
pub async fn connect_model(url: &str, model: i3cm_core::Model, pool: usize) -> Result<Store> {
    Store::connect(url, model, pool).await.map_err(|e| {
        let detail = format!("{:?}", e.params);
        anyhow::Error::new(e).context(detail)
    })
}

/// Serve the API; returns the bound address and the server task.
pub async fn serve(store: Store, addr: SocketAddr) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    serve_with(store, None, addr).await
}

/// Load the module code from a directory (`<module>.wasm` per module with operations) and the
/// workers in it, trusted as the instance's settings say (`install::Trust::from_env`).
pub fn runtime(store: &Store, dir: &Path) -> Result<i3cm_wasm::Runtime> {
    runtime_with(store, dir, &install::Trust::from_env(&[])?)
}

/// Like `runtime`, with this trust for the workers' signatures.
pub fn runtime_with(store: &Store, dir: &Path, trust: &install::Trust) -> Result<i3cm_wasm::Runtime> {
    i3cm_wasm::Runtime::new(store.clone(), dir, &trust.for_workers())
        .map_err(|e| anyhow::anyhow!("{}: {} {:?}", e.error_id, e.description, e.params))
}

/// Run the scheduler every `every` (exactly once per due run across containers).
pub fn spawn_scheduler(rt: i3cm_wasm::Runtime, worker: String, every: std::time::Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            // a stopping process starts no pass ([`i3cm_store::Store::stop`]); one under way runs
            // on within the grace of the stop
            let store = rt.store().clone();
            let Some(pass) = store.background_pass() else { return };
            if let Err(e) = rt.tick(&worker).await {
                tracing::warn!(error = %e.description, "scheduler pass failed");
            }
            drop(pass);
            if store.pause(every).await {
                return;
            }
        }
    })
}

/// Serve the API with optional module code.
pub async fn serve_with(
    store: Store,
    rt: Option<i3cm_wasm::Runtime>,
    addr: SocketAddr,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let app = i3cm_api::router_with(store, rt);
    Ok((bound, spawn_server(listener, app, std::future::pending())))
}

/// How long a stopping server waits for responses still being sent (downloads, backups) before it
/// ends anyway. Event streams and long polls end at once when the server stops.
pub const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Ends at SIGTERM or SIGINT (Ctrl-C), the signals a container runtime or a terminal stops the
/// server with. The handlers are installed when this is called, not when it is first awaited.
pub fn shutdown_signal() -> impl std::future::Future<Output = ()> + Send + 'static {
    #[cfg(unix)]
    let term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
    async move {
        let int = async {
            if tokio::signal::ctrl_c().await.is_err() {
                std::future::pending::<()>().await
            }
        };
        #[cfg(unix)]
        let term = async move {
            match term {
                Ok(mut t) => {
                    t.recv().await;
                }
                Err(e) => {
                    tracing::warn!(%e, "cannot listen for SIGTERM");
                    std::future::pending::<()>().await
                }
            }
        };
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! {
            _ = int => tracing::info!("SIGINT: stopping"),
            _ = term => tracing::info!("SIGTERM: stopping"),
        }
    }
}

/// Serve `app` until `stop` ends: then no new connection is taken, open event streams and long
/// polls end (`i3cm_api::Stopping`), and the task ends when the open requests are answered, at the
/// latest after [`SHUTDOWN_GRACE`] (requests still open then are cut off).
fn spawn_server<F>(listener: tokio::net::TcpListener, app: axum::Router, stop: F) -> tokio::task::JoinHandle<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::watch::channel(false);
    let app = app.layer(axum::Extension(i3cm_api::Stopping::new(rx.clone())));
    let mut stopped = rx;
    tokio::spawn(async move {
        let graceful = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(async move {
            stop.await;
            let _ = tx.send(true);
        });
        let bound = async move {
            if stopped.wait_for(|s| *s).await.is_ok() {
                tokio::time::sleep(SHUTDOWN_GRACE).await
            } else {
                std::future::pending::<()>().await
            }
        };
        tokio::select! {
            r = graceful => {
                if let Err(e) = r {
                    tracing::error!(%e, "server stopped");
                }
            }
            _ = bound => tracing::warn!(grace = ?SHUTDOWN_GRACE, "stopping: requests still open are cut off"),
        }
    })
}

/// Operator surface over HTTP (proposal admin-surface-over-http): off unless a root secret is
/// configured; separate from tenant tokens.
#[derive(Clone)]
pub struct Operator {
    pub token: String,
    pub db_url: String,
    pub catalog: PathBuf,
    pub modules_dir: PathBuf,
    pub registry: Option<String>,
    /// Keys and whether unsigned packages are accepted ([`install::Trust::from_env`]).
    pub trust: install::Trust,
    /// Read the trust from the instance's settings at every installation instead of `trust`: a
    /// changed `I3CM_TRUSTED_KEYS_FILE` is in force without a restart.
    pub reload_trust: bool,
}

impl Operator {
    /// The trust an installation is checked with now.
    pub fn trust_now(&self) -> Result<install::Trust> {
        if self.reload_trust { install::Trust::from_env(&[]) } else { Ok(self.trust.clone()) }
    }
}

/// `GET /v1/operator/registry`, `POST /v1/operator/modules/install` (`{"name", "version"?}` from
/// the registry); in force after the next start of the main container. Without a store the
/// install route refuses a dry run (`install.dry_run_unsupported`).
pub fn operator_router(op: Operator) -> axum::Router {
    operator_router_with(op, None)
}

/// [`operator_router`] with the store of this server: the install route then offers its dry run
/// (`?dry_run=true`), which reports per tenant the sync the next start would run.
pub fn operator_router_with(op: Operator, store: Option<Store>) -> axum::Router {
    use axum::Json;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use serde_json::{Value, json};
    fn ok(op: &Operator, h: &HeaderMap) -> bool {
        h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::trim).is_some_and(|t| {
            // constant-time comparison of the root secret
            t.len() == op.token.len() && t.bytes().zip(op.token.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
        })
    }
    fn fail(code: StatusCode, id: &str, msg: String) -> (StatusCode, Json<Value>) {
        (code, Json(json!({"error_id": id, "description": msg, "params": {}})))
    }
    axum::Router::new()
        .route(
            "/v1/operator/registry",
            get(|State(op): State<Operator>, h: HeaderMap| async move {
                if !ok(&op, &h) {
                    return fail(StatusCode::UNAUTHORIZED, "operator.denied", "operator secret required".into());
                }
                let Some(src) = &op.registry else {
                    return fail(StatusCode::NOT_FOUND, "operator.no_registry", "no registry configured".into());
                };
                match install::registry(src).await {
                    Ok(list) => (StatusCode::OK, Json(json!(list))),
                    Err(e) => fail(StatusCode::BAD_GATEWAY, "operator.registry", format!("{e:#}")),
                }
            }),
        )
        .route(
            "/v1/operator/modules/install",
            post(move |State(op): State<Operator>, h: HeaderMap, uri: axum::http::Uri, Json(b): Json<Value>| {
                let store = store.clone();
                async move {
                    if !ok(&op, &h) {
                        return fail(StatusCode::UNAUTHORIZED, "operator.denied", "operator secret required".into());
                    }
                    let asked = uri.query().unwrap_or_default().split('&').find_map(|kv| match kv.split_once('=') {
                        Some(("dry_run", v)) => Some(v.to_string()),
                        None if kv == "dry_run" => Some(String::new()),
                        _ => None,
                    });
                    let dry = match i3cm_api::dry_run_asked(asked.as_deref()) {
                        Ok(d) => d,
                        Err(e) => return fail(StatusCode::BAD_REQUEST, &e.error_id, e.description),
                    };
                    // the dry run reports per tenant: it needs the store of this server
                    if dry && store.is_none() {
                        return fail(
                            StatusCode::BAD_REQUEST,
                            "install.dry_run_unsupported",
                            "this server offers no dry run of an install".into(),
                        );
                    }
                    let Some(src) = &op.registry else {
                        return fail(StatusCode::NOT_FOUND, "operator.no_registry", "no registry configured".into());
                    };
                    let Some(name) = b["name"].as_str() else {
                        return fail(StatusCode::BAD_REQUEST, "operator.bad_request", "name required".into());
                    };
                    // the key file as it is now (changed keys hold without a restart)
                    let trust = match op.trust_now() {
                        Ok(t) => t,
                        Err(e) => {
                            // the details (path, line) go to the log, not to the caller
                            tracing::error!("trusted keys unreadable: {e:#}");
                            return fail(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "operator.trust_unreadable",
                                "the trusted keys of this instance cannot be read; see the server log".into(),
                            );
                        }
                    };
                    let lang = i3cm_core::hints::pick_language(h.get(axum::http::header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()));
                    let result = if let (true, Some(store)) = (dry, &store) {
                        // everything the installation checks, then per tenant the sync the next
                        // start would run, all rolled back
                        match install::dry_install_from_registry_with(
                            &op.db_url,
                            &op.catalog,
                            &op.modules_dir,
                            src,
                            name,
                            b["version"].as_str(),
                            &trust,
                        )
                        .await
                        {
                            Ok((version, d)) => {
                                let module = d.installed.module.clone();
                                match store.install_dry_run(d.model, &module).await {
                                    Ok(tenants) => Ok(json!({"installed": d.installed, "dry_run": true, "module": module,
                                        "version": version, "tenants": tenants})),
                                    Err(e) => {
                                        tracing::error!(error_id = %e.error_id, "dry run of an installation failed: {}", e.description);
                                        let mut v = serde_json::to_value(&e).unwrap_or_default();
                                        if v.get("hint").is_none_or(Value::is_null) {
                                            v["hint"] = json!(i3cm_core::hints::hint_in(&e.error_id, lang, &e.params));
                                        }
                                        let code = match e.kind {
                                            i3cm_core::ErrorKind::NotFound => StatusCode::NOT_FOUND,
                                            i3cm_core::ErrorKind::Conflict => StatusCode::CONFLICT,
                                            i3cm_core::ErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
                                            i3cm_core::ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
                                            _ => StatusCode::BAD_REQUEST,
                                        };
                                        return (code, Json(v));
                                    }
                                }
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        install::install_from_registry_with(
                            &op.db_url,
                            &op.catalog,
                            &op.modules_dir,
                            src,
                            name,
                            b["version"].as_str(),
                            &trust,
                        )
                        .await
                        .map(|r| {
                            // the note in the caller's language (Accept-Language), English otherwise
                            let note = i3cm_core::hints::hint_in("operator.install_note", lang, &Default::default())
                                .unwrap_or_else(|| "the installation is in force after the next start of the server".into());
                            json!({"installed": r, "note": note})
                        })
                    };
                    match result {
                        Ok(v) => (StatusCode::OK, Json(v)),
                        Err(e) => {
                            // refusals with their own error id (`<id>: <text>`) keep it
                            let msg = format!("{e:#}");
                            let id = [
                                "attribute.type_changed",
                                "install.supertype_changed",
                                "folder.attach_room",
                                "profile.guardian_not_allowed",
                                i3cm_wasm::CODE_MISMATCH,
                                i3cm_wasm::CODE_INVALID,
                                install::KERNEL_FEATURE_MISSING,
                                install::KERNEL_TOO_OLD,
                                install::NO_VERSION,
                                install::VERSION_MISMATCH,
                                install::NAME_MISMATCH,
                                "registry.insecure",
                                "registry.bad_version",
                                "registry.only_prereleases",
                                "registry.no_signature",
                                "registry.unreadable_entry",
                            ]
                            .into_iter()
                            .find(|id| msg.starts_with(&format!("{id}:")) || msg.contains(&format!(": {id}:")))
                            .unwrap_or("operator.install_failed");
                            // a fault of the kernel (its engine), not of the package
                            if msg.starts_with(&format!("{}:", install::INTERNAL)) {
                                tracing::error!("module install failed: {msg}");
                                return fail(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    "internal",
                                    "the kernel could not check the module code; see the server log".into(),
                                );
                            }
                            fail(StatusCode::BAD_REQUEST, id, msg)
                        }
                    }
                }
            }),
        )
        .with_state(op)
}

/// `POST /v1/operator/purge/object` (`{"tenant", "id"}`): remove an object with its history and
/// parts for good; recorded without content. `POST /v1/operator/gc-blobs`: remove unreferenced
/// blobs. `POST /v1/operator/modules/sync` (`{"tenant"}` or no body for all tenants): repeat
/// the module sync, lifecycle hooks included, in the background (`202` with a job id);
/// `GET /v1/operator/modules/sync/{job}` tells its status and, once done, the result. These take
/// the operator secret only; the routes a person with `base:operator` reaches as well
/// (`/v1/operator/session`, `/v1/operator/tenants`, `/v1/operator/ui/pages`) are part of the API
/// ([`i3cm_api::router_full`]).
pub fn purge_router(token: String, store: Store) -> axum::Router {
    use axum::Json;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use serde_json::{Value, json};
    #[derive(Clone)]
    struct St {
        token: String,
        store: Store,
        /// Sync jobs of this process: id → status (`running`, `done`, `failed`) and result.
        jobs: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Value>>>,
    }
    /// Jobs kept for their status; the oldest finished ones go first.
    const JOBS_KEPT: usize = 100;
    fn ok(st: &St, h: &HeaderMap) -> bool {
        h.get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .is_some_and(|t| t.len() == st.token.len() && t.bytes().zip(st.token.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0)
    }
    fn fail(mut e: i3cm_core::BaseError) -> (StatusCode, Json<Value>) {
        if e.hint.is_none() {
            e.hint = i3cm_core::hints::hint_for(&e.error_id).map(str::to_string);
        }
        let code = match e.kind {
            i3cm_core::ErrorKind::NotFound => StatusCode::NOT_FOUND,
            i3cm_core::ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            i3cm_core::ErrorKind::Conflict => StatusCode::CONFLICT,
            i3cm_core::ErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            i3cm_core::ErrorKind::Forbidden => StatusCode::FORBIDDEN,
            i3cm_core::ErrorKind::TooMany => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_REQUEST,
        };
        (code, Json(serde_json::to_value(&e).unwrap_or_default()))
    }
    fn denied() -> (StatusCode, Json<Value>) {
        (StatusCode::UNAUTHORIZED, Json(json!({"error_id": "operator.denied", "description": "operator secret required", "params": {}})))
    }
    axum::Router::new()
        .route(
            "/v1/operator/packages",
            get(|State(st): State<St>, h: HeaderMap| async move {
                if !ok(&st, &h) {
                    return denied();
                }
                match st.store.package_report().await {
                    Ok(p) => (StatusCode::OK, Json(json!({"packages": p}))),
                    Err(e) => fail(e),
                }
            }),
        )
        .route(
            "/v1/operator/purge/object",
            post(|State(st): State<St>, h: HeaderMap, Json(b): Json<Value>| async move {
                if !ok(&st, &h) {
                    return denied();
                }
                let (Some(t), Some(id)) = (b["tenant"].as_str(), b["id"].as_str().and_then(|x| uuid::Uuid::parse_str(x).ok())) else {
                    return fail(i3cm_core::BaseError::invalid("operator.bad_request", "tenant and id (UUID) required"));
                };
                match st.store.purge_object(t, id, b["confirm"].as_str(), "operator").await {
                    Ok(v) => (StatusCode::OK, Json(v)),
                    Err(e) => fail(e),
                }
            }),
        )
        .route(
            "/v1/operator/modules/sync",
            post(|State(st): State<St>, h: HeaderMap, b: Option<Json<Value>>| async move {
                if !ok(&st, &h) {
                    return denied();
                }
                let tenant = b.as_ref().and_then(|b| b["tenant"].as_str().map(str::to_string));
                // a named tenant must exist: refused at once, not in the job
                if let Some(t) = &tenant
                    && let Err(e) = st.store.tenant_by_name(t).await
                {
                    return fail(e);
                }
                // ids sort by time: the oldest finished jobs are dropped first
                let job = format!("{}-{}", chrono::Utc::now().format("%Y%m%dT%H%M%S%.6f"), uuid::Uuid::new_v4().simple());
                {
                    let mut jobs = st.jobs.lock().unwrap_or_else(|e| e.into_inner());
                    while jobs.len() >= JOBS_KEPT {
                        let Some(old) = jobs.iter().find(|(_, v)| v["status"] != "running").map(|(k, _)| k.clone()) else { break };
                        jobs.remove(&old);
                    }
                    jobs.insert(job.clone(), json!({"job": job, "status": "running", "tenant": tenant}));
                }
                let (store, jobs, id) = (st.store.clone(), st.jobs.clone(), job.clone());
                tokio::spawn(async move {
                    let res = match &tenant {
                        Some(t) => store.sync_modules_named(t).await.map(|s| vec![s]),
                        None => store.sync_modules_all_with(true).await,
                    };
                    let v = match res {
                        Ok(v) => {
                            // each tenant's sync also as a report of the fixed form
                            let tenants: Vec<Value> = v
                                .iter()
                                .map(|s| {
                                    let mut t = serde_json::to_value(s).unwrap_or_default();
                                    t["report"] = s.report();
                                    t
                                })
                                .collect();
                            json!({"job": id, "status": "done", "tenant": tenant, "tenants": tenants})
                        }
                        Err(e) => json!({"job": id, "status": "failed", "tenant": tenant, "error": e}),
                    };
                    jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(id, v);
                });
                (StatusCode::ACCEPTED, Json(json!({"job": job, "status": "running"})))
            }),
        )
        .route(
            "/v1/operator/modules/sync",
            axum::routing::get(|State(st): State<St>, h: HeaderMap| async move {
                if !ok(&st, &h) {
                    return denied();
                }
                (StatusCode::OK, Json(st.store.sync_status()))
            }),
        )
        .route(
            "/v1/operator/modules/sync/{job}",
            axum::routing::get(|State(st): State<St>, h: HeaderMap, axum::extract::Path(job): axum::extract::Path<String>| async move {
                if !ok(&st, &h) {
                    return denied();
                }
                match st.jobs.lock().unwrap_or_else(|e| e.into_inner()).get(&job) {
                    Some(v) => (StatusCode::OK, Json(v.clone())),
                    None => fail(
                        i3cm_core::BaseError::not_found("operator.unknown_job", "no such sync job in this server process").with("job", job),
                    ),
                }
            }),
        )
        .route(
            "/v1/operator/gc-blobs",
            post(|State(st): State<St>, h: HeaderMap| async move {
                if !ok(&st, &h) {
                    return denied();
                }
                match st.store.gc_blobs(None, true).await {
                    Ok(v) => (StatusCode::OK, Json(v)),
                    Err(e) => fail(e),
                }
            }),
        )
        .with_state(St { token, store, jobs: Default::default() })
}

/// Serve the API with optional module code and optional operator surface.
pub async fn serve_full(
    store: Store,
    rt: Option<i3cm_wasm::Runtime>,
    op: Option<Operator>,
    addr: SocketAddr,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    serve_full_until(store, rt, op, addr, std::future::pending()).await
}

/// Like [`serve_full`], until `stop` ends (for instance [`shutdown_signal`]); see `spawn_server`
/// for how the server stops. The store stops with it ([`Store::stop`]): its background work
/// starts no new pass.
pub async fn serve_full_until<F>(
    store: Store,
    rt: Option<i3cm_wasm::Runtime>,
    op: Option<Operator>,
    addr: SocketAddr,
    stop: F,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let mut app = i3cm_api::router_full(store.clone(), rt, op.as_ref().map(|o| o.token.clone()));
    let stopping = store.clone();
    if let Some(op) = op {
        app = app.merge(purge_router(op.token.clone(), store.clone())).merge(operator_router_with(op, Some(store)));
    }
    let stop = async move {
        stop.await;
        stopping.stop();
    };
    Ok((bound, spawn_server(listener, app, stop)))
}

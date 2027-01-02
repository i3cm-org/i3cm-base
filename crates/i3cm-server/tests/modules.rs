//! Module code as WebAssembly components (milestone 0.6): the example module from
//! `examples/example-module` is compiled to a component, its catalog part built with typecat,
//! and run inside the server: operations, call, impersonate, hooks, abort on error, timeout,
//! activation per tenant and the scheduler.

use i3cm_server::{EmbeddedDb, serve_with};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

static DB: OnceLock<&'static EmbeddedDb> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(PathBuf, PathBuf)>> = std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = Command::new(&pg_ctl).args(["stop", "-m", "immediate", "-D"]).arg(&data).output();
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// A database of the shared embedded server. Tests with different catalogs use different
/// databases: migrating one catalog takes table locks that would deadlock orders of another
/// test running at the same time.
fn db_named(name: &str) -> String {
    let name = name.to_string();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = *DB.get_or_init(|| {
                std::thread::spawn(|| {
                    let rt = tokio::runtime::Runtime::new().unwrap();
                    rt.block_on(async {
                        // every test keeps the idle pool of each store it starts until the binary
                        // ends: this file needs more than the default limit of the embedded server
                        let db = EmbeddedDb::start_with(None, &[("max_connections", "800")]).await.expect("embedded postgres");
                        let st = db.pg.settings();
                        *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                        unsafe { atexit(stop_pg) };
                        &*Box::leak(Box::new(db))
                    })
                })
                .join()
                .unwrap()
            });
            db.database(&name).await.unwrap()
        })
    })
    .join()
    .unwrap()
}

/// The database of the example catalog.
fn db_url() -> String {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| db_named("mod_test")).clone()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Build the example component and a catalog with the example module; returns (model, wasm dir).
fn example() -> &'static (PathBuf, PathBuf) {
    static EX: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    EX.get_or_init(|| {
        let root = root();
        let ex = root.join("examples/example-module");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component failed (rustup target add wasm32-wasip2)");
        let out = std::env::temp_dir().join(format!("i3cm-mod-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        let st = Command::new("node")
            .arg(root.join("tools/typecat/typecat.mjs"))
            .arg(root.join("types"))
            .arg("--module")
            .arg(&ex)
            .arg("--out")
            .arg(&cat)
            .status()
            .expect("node");
        assert!(st.success(), "typecat failed");
        std::fs::copy(ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm"), out.join("example.wasm")).unwrap();
        (cat, out)
    })
}

struct Env {
    base: String,
    token: String,
    store: Store,
    rt: i3cm_wasm::Runtime,
    tenant: uuid::Uuid,
    http: reqwest::Client,
    data: std::path::PathBuf,
}

impl Env {
    async fn new() -> Env {
        Env::with_catalog(&example().0, &db_url()).await
    }

    async fn with_catalog(model: &Path, url: &str) -> Env {
        let (_, dir) = example();
        Env::with_dir(model, url, dir).await
    }

    /// Like `with_catalog`, with module code (and workers) from `dir`.
    /// Workers trusted with the test key (when the test packages were built), as on a
    /// development instance.
    async fn with_dir(model: &Path, url: &str, dir: &Path) -> Env {
        // a directory with workers was filled from the test packages: trust their key, whichever
        // test runs first
        let keys = if dir.join("workers").is_dir() {
            vec![worker_packages().1.clone()]
        } else {
            WORKER_PACKAGES.get().map(|w| vec![w.1.clone()]).unwrap_or_default()
        };
        Env::with_dir_trust(model, url, dir, &i3cm_server::install::Trust { keys, allow_unsigned: true, bound: vec![] }).await
    }

    async fn with_dir_trust(model: &Path, url: &str, dir: &Path, trust: &i3cm_server::install::Trust) -> Env {
        let data = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mod-data-{}", uuid::Uuid::new_v4()));
        let store = Store::connect(url, i3cm_server::load_catalog(model).unwrap(), 16).await.unwrap().with_files(&data).unwrap();
        let rt = i3cm_server::runtime_with(&store, dir, trust).unwrap();
        // tests run side by side on one database: a collision with another test's writes answers
        // `order.retry`, and like any client the harness repeats the request then
        let mut attempt = 0;
        let init = loop {
            match store.init_tenant(&format!("m-{}", uuid::Uuid::new_v4()), "admin").await {
                Err(e) if e.error_id == "order.retry" && attempt < 5 => {
                    attempt += 1;
                    eprintln!("init_tenant collided with another test (order.retry), attempt {attempt}");
                    tokio::time::sleep(std::time::Duration::from_millis(50 << attempt)).await;
                }
                r => break r.unwrap(),
            }
        };
        let (addr, _t) = serve_with(store.clone(), Some(rt.clone()), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        Env { base: format!("http://{addr}"), token: init.token, store, rt, tenant: init.tenant, http: reqwest::Client::new(), data }
    }

    /// POST as the administrator. A collision with a parallel writer (the scheduler serves the
    /// tenant too) answers `order.retry`; like any client, the test repeats the request then.
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        for attempt in 0.. {
            let r = self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.token).json(&body).send().await.unwrap();
            let code = r.status().as_u16();
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if code == 409 && v["error_id"] == "order.retry" && attempt < 5 {
                tokio::time::sleep(std::time::Duration::from_millis(50 << attempt)).await;
                continue;
            }
            return (code, v);
        }
        unreachable!()
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let r = self.http.get(format!("{}{path}", self.base)).bearer_auth(&self.token).send().await.unwrap();
        let code = r.status().as_u16();
        (code, r.json().await.unwrap_or(Value::Null))
    }

    async fn op(&self, op: &str, params: Value) -> (u16, Value) {
        self.post(&format!("/v1/modules/example/ops/{op}"), params).await
    }

    async fn notes(&self) -> Vec<String> {
        let (code, v) = self.get("/v1/types/example:Note/objects?limit=500").await;
        assert_eq!(code, 200, "{v}");
        v.as_array().unwrap().iter().map(|o| o["displayName"].as_str().unwrap_or_default().to_string()).collect()
    }

    async fn activate(&self) {
        let (code, v) = self.post("/v1/modules/example/activate", json!({})).await;
        assert_eq!(code, 200, "{v}");
    }
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap())
}

#[test]
fn activation_makes_the_module_visible_per_tenant() {
    rt().block_on(async {
        let e = Env::new().await;
        let (code, v) = e.op("greet", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("module.inactive")));
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "x"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("module.inactive")), "{v}");
        let (code, v) = e.get("/v1/modules").await;
        assert_eq!(code, 200);
        let ex = v.as_array().unwrap().iter().find(|m| m["name"] == "example").unwrap().clone();
        assert_eq!(ex["active"], false);
        let (code, a) = e.post("/v1/modules/example/activate", json!({})).await;
        assert_eq!(code, 200, "{a}");
        assert_eq!(a["carriers"], json!(["example:system", "example:routine", "example:desk", "example:usher"]));
        assert_eq!(
            a["profiles"],
            json!([
                "example:writer",
                "example:failures",
                "example:roomReader",
                "example:configurator",
                "example:deskReader",
                "example:deskAdmin",
                "example:usherAdmin"
            ])
        );
        // the writer profile reaches the root room: shown red
        assert_eq!(a["rights"][0]["color"], "red");
        let (code, v) = e.post("/v1/modules/example/activate", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("module.active")));
        let (code, v) = e.op("greet", json!({"name": "Ada"})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["hello"], "Ada");
        // a second tenant does not see the module
        let other = Env::new().await;
        let (code, _) = other.op("greet", json!({})).await;
        assert_eq!(code, 404);
    });
}

/// A hook handler impersonates the carrier its operation lists (carrier named without the
/// module's namespace, as module code writes it): in a filter hook triggered by an order through
/// the API, and in one triggered inside an operation that itself may not impersonate.
#[test]
fn hook_handlers_impersonate_the_carrier_their_operation_lists() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let sys = e.store.account_by_login(e.tenant, "example:system").await.unwrap();
        let stamped = |v: &Value| {
            v.as_array()
                .unwrap_or_else(|| panic!("{v}"))
                .iter()
                .filter(|n| n["displayName"].as_str().is_some_and(|t| t.starts_with("stamped by hook")))
                .count()
        };
        // an order through the API: the filter hook writes as the carrier
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "s", "types": {"example:Note": {"title": "stamp me"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, list) = e.get("/v1/types/example:Note/objects?limit=100").await;
        assert_eq!(stamped(&list), 1, "{list}");
        let n =
            list.as_array().unwrap().iter().find(|n| n["displayName"].as_str().is_some_and(|t| t.starts_with("stamped by hook"))).unwrap();
        let (_, obj) = e.get(&format!("/v1/objects/{}", n["id"].as_str().unwrap())).await;
        let author = obj["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["type"] == "example:Note")
            .map(|p| p["attributes"]["author"].clone())
            .unwrap_or_default();
        assert_eq!(author.as_str(), Some(sys.to_string().as_str()), "written as the carrier: {obj}");
        // inside an operation without impersonates: the hook still runs as its own operation
        let (code, v) = e.op("stampMe", json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (_, list) = e.get("/v1/types/example:Note/objects?limit=100").await;
        assert_eq!(stamped(&list), 2, "{list}");
    });
}

#[test]
fn operations_write_call_and_impersonate_in_one_order() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e.op("addNote", json!({"title": "first"})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["readBack"], v["id"], "module code reads its own uncommitted write");
        assert_eq!(e.notes().await.into_iter().filter(|n| !n.starts_with("tick")).collect::<Vec<_>>(), vec!["first".to_string()]);

        let (code, v) = e.op("callGreet", json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["hello"], "nested");

        let (code, v) = e.op("stamp", json!({"title": "by system"})).await;
        assert_eq!(code, 200, "{v}");
        assert_ne!(v["as"], v["caller"], "the impersonated handle acts as the module's carrier");
        let sys = e.store.account_by_login(e.tenant, "example:system").await.unwrap();
        assert_eq!(v["as"].as_str().unwrap(), sys.to_string());
        // audit: the order names module and function, the impersonation is recorded
        let c = e.store.client().await.unwrap();
        let row = c
            .query_one("SELECT t.module, t.function, count(a.*) FROM txn t JOIN txn_audit a ON a.tenant_id=t.tenant_id AND a.txn=t.id AND a.action='impersonate' WHERE t.tenant_id=$1 GROUP BY 1,2", &[&e.tenant])
            .await
            .unwrap();
        assert_eq!((row.get::<_, String>(0), row.get::<_, String>(1), row.get::<_, i64>(2)), ("example".into(), "stamp".into(), 1));

        let (code, v) = e.op("stampDenied", json!({})).await;
        // the kernel's error passes through module code unchanged and keeps its status (0.6.5)
        assert_eq!((code, v["error_id"].as_str()), (404, Some("module.impersonate_denied")), "{v}");
    });
}

/// Each call of module code leaves one line in the log with module, version, kind, operation,
/// a hook's phase and event, tenant, duration and outcome; with the threshold at 0 at `info`,
/// never with arguments or answers.
#[test]
fn every_module_call_is_logged_with_its_duration() {
    use tracing::instrument::WithSubscriber;
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        e.rt.set_call_log_ms(0);
        let admin = e.store.account_by_login(e.tenant, "admin").await.unwrap();
        let ctx = e.store.ctx(e.tenant, admin).await.unwrap();
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let sub = |log: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>| {
            let sink = log.clone();
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || LogSink(sink.clone()))
                .with_max_level(tracing::Level::INFO)
                .finish()
        };
        let text = |log: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>| String::from_utf8(log.lock().unwrap().clone()).unwrap();
        let line_of = |text: &str, op: &str| {
            text.lines()
                .find(|l| l.contains("module call") && l.contains(&format!("op=\"{op}\"")))
                .unwrap_or_else(|| panic!("no line for {op}: {text}"))
                .to_string()
        };
        let v = e.rt.run_op(&ctx, "example", "greet", &json!({"name": "Secret-Ada"}), None).with_subscriber(sub(&log)).await.unwrap();
        let all = text(&log);
        let line = line_of(&all, "greet");
        assert!(line.contains(" INFO "), "{line}");
        assert!(line.contains("module=\"example\"") && line.contains("version=\"1.1.0\"") && line.contains("kind=\"operation\""), "{line}");
        assert!(
            line.contains(&format!("tenant={}", e.tenant)) && line.contains("duration_ms=") && line.contains("outcome=\"ok\""),
            "{line}"
        );
        assert!(!all.contains("Secret-Ada"), "no arguments or answers in the log: {all} ({v})");
        // a hook: its phase and event; a refusal: the error id the code returned
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let order: i3cm_store::order::Order =
            serde_json::from_value(json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "forbidden-Secret-Bob"}}}]}))
                .unwrap();
        let mut c = ctx.clone();
        let refused = e.rt.execute(&mut c, &order).with_subscriber(sub(&log)).await.unwrap_err();
        assert_eq!(refused.error_id, "example.forbidden_title");
        let all = text(&log);
        let line = line_of(&all, "checkNote");
        assert!(line.contains("kind=\"hook\"") && line.contains("phase=\"before\"") && line.contains("on=\"create\""), "{line}");
        assert!(line.contains("outcome=\"example.forbidden_title\""), "{line}");
        assert!(!all.contains("Secret-Bob"), "{all}");
        // the default threshold: a quick call stays below `info`
        e.rt.set_call_log_ms(i3cm_wasm::CALL_LOG_MS);
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        e.rt.run_op(&ctx, "example", "greet", &json!({}), None).with_subscriber(sub(&log)).await.unwrap();
        assert!(!text(&log).contains("module call"), "{}", text(&log));
    });
}

/// Lifecycle hooks: activation runs `on: "activate"` as the module's carrier in the same order; a
/// new version brought in by the sync runs `on: "upgrade"` with old and new version. The example
/// sets templates up by purpose: a changed one stays, a missing one comes back, none twice. A failing
/// hook refuses the sync of the module as a whole.
#[test]
fn lifecycle_hooks_set_up_by_purpose_once_per_version() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let by = |purpose: &'static str| {
            let e = &e;
            async move {
                let (code, v) = e.get(&format!("/v1/types/example:Template/objects?attr=purpose&eq={purpose}")).await;
                assert_eq!(code, 200, "{v}");
                v.as_array().cloned().unwrap_or_default()
            }
        };
        let title = |id: Value| {
            let e = &e;
            async move {
                let (_, v) = e.get(&format!("/v1/objects/{}", id.as_str().unwrap())).await;
                v["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Template").map(|p| p["attributes"]["title"].clone()).unwrap_or(v)
            }
        };
        let c = e.store.client().await.unwrap();
        let welcome = by("welcome").await;
        assert_eq!((welcome.len(), by("guide").await.len()), (1, 1), "set up on activation");
        let log = by("setup-log").await;
        assert_eq!(title(log[0]["id"].clone()).await, json!("activate - -> 1.1.0"));
        // in the order of the activation, as the module's carrier
        let row = c.query_one("SELECT o.created_txn, o.created_by, m.txn FROM object o JOIN module_active m ON m.tenant_id=o.tenant_id AND m.name='example' WHERE o.tenant_id=$1 AND o.id=$2", &[&e.tenant, &uuid::Uuid::parse_str(welcome[0]["id"].as_str().unwrap()).unwrap()]).await.unwrap();
        assert_eq!(row.get::<_, i64>(0), row.get::<_, Option<i64>>(2).unwrap(), "same order as the activation");
        let sys = e.store.account_by_login(e.tenant, "example:system").await.unwrap();
        assert_eq!(row.get::<_, Option<uuid::Uuid>>(1), Some(sys), "written by the module's carrier");
        // a user changes the welcome template and deletes the guide
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": welcome[0]["id"], "types": {"example:Template": {"title": "Our welcome"}}}, {"op": "delete", "id": by("guide").await[0]["id"]}]})).await;
        assert_eq!(code, 200, "{v}");
        // a new version reaches the tenant: upgrade from the recorded one
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.changes.iter().any(|x| x == "example: version 1.1.0 after 0.9.0"), "{:?}", s.changes);
        assert_eq!(title(welcome[0]["id"].clone()).await, json!("Our welcome"), "a changed template stays");
        assert_eq!(by("guide").await.len(), 1, "a missing one comes back");
        assert_eq!(title(log[0]["id"].clone()).await, json!("upgrade 0.9.0 -> 1.1.0"), "old and new version");
        // the same version again: nothing runs
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(!s.changes.iter().any(|x| x.starts_with("example: version")), "{:?}", s.changes);
        // activate again (no version recorded): nothing twice
        c.execute("DELETE FROM module_version WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        e.store.sync_modules(e.tenant).await.unwrap();
        assert_eq!((by("welcome").await.len(), by("guide").await.len(), by("setup-log").await.len()), (1, 1, 1), "idempotent");
        // a failing hook refuses the sync of the module: nothing of it stays
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Template": {"title": "stop", "purpose": "refuse"}}}, {"op": "delete", "id": by("guide").await[0]["id"]}]})).await;
        assert_eq!(code, 200, "{v}");
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        // the sync reports the failed module and goes on (no error for the tenant as a whole)
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        let err = s.failed.iter().find(|x| x.params.get("module") == Some(&json!("example"))).unwrap_or_else(|| panic!("{s:?}"));
        assert_eq!(err.error_id, "example.setup_refused", "{err:?}");
        let version = || {
            let c = &c;
            let t = e.tenant;
            async move { c.query_one("SELECT version FROM module_version WHERE tenant_id=$1 AND name='example'", &[&t]).await.unwrap().get::<_, Option<String>>(0) }
        };
        assert_eq!(version().await.as_deref(), Some("0.9.0"), "the version stays unrecorded");
        assert!(by("guide").await.is_empty(), "nothing of the failed run stays");
        // while the upgrade is pending, the module's operations answer 409
        let (code, v) = e.op("greet", json!({"name": "x"})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("module.upgrade_pending")), "{v}");
        // the tenant itself is open: reads and orders without the module's hooks go through
        let (code, v) = e.get("/v1/types/example:Template/objects").await;
        assert_eq!(code, 200, "{v}");
        // an order of another caller that would run the module's hooks is refused as well
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "hooked", "status": "open"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("module.upgrade_pending")), "{v}");
        // the scheduler leaves it alone, the operator repeats the sync once the cause is gone:
        // the module answers again
        let refuse = by("refuse").await;
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": refuse[0]["id"]}]})).await;
        assert_eq!(code, 200, "{v}");
        let name: String = c.query_one("SELECT name FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
        let s = e.store.sync_modules_named(&name).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        let (code, v) = e.op("greet", json!({"name": "x"})).await;
        assert_eq!(code, 200, "{v}");
        // each hook run is audited with the carrier it ran as
        let sys = e.store.account_by_login(e.tenant, "example:system").await.unwrap();
        let n: i64 = c
            .query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action='lifecycle' AND module='example' AND function='setup' AND identity=$2", &[&e.tenant, &sys])
            .await
            .unwrap()
            .get(0);
        assert!(n >= 3, "activate and the upgrades are audited: {n}");
        // a recorded version above the installed one (older container of a rolling deploy): no
        // hook, the record stays, the module is not held
        c.execute("UPDATE module_version SET version='2.0.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let before = title(log[0]["id"].clone()).await;
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.warnings.iter().any(|w| w.contains("newer than the installed")), "{s:?}");
        assert_eq!(title(log[0]["id"].clone()).await, before, "no hook ran");
        assert_eq!(version().await.as_deref(), Some("2.0.0"), "the record stays");
    });
}

/// A lifecycle hook's `report` (feature `hook-report`): the report of the hook's last answer is
/// the module's entry in the sync report, with hook and versions; reports of earlier sections are
/// ignored; a report above 16 KiB is kept as a marker. A hook without a report leaves no entry.
#[test]
fn lifecycle_hook_report_reaches_the_sync_report() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let c = e.store.client().await.unwrap();
        let upgrade = || {
            let (e, c) = (&e, &c);
            async move {
                c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
                let s = e.store.sync_modules(e.tenant).await.unwrap();
                assert!(s.failed.is_empty(), "{s:?}");
                assert!(s.changes.iter().any(|x| x == "example: version 1.1.0 after 0.9.0"), "{:?}", s.changes);
                s
            }
        };
        // no report: no entry, and no `modules` in the report
        let s = upgrade().await;
        assert!(s.modules.is_empty(), "{s:?}");
        assert!(s.report().get("modules").is_none(), "{}", s.report());
        assert!(serde_json::to_value(&s).unwrap().get("modules").is_none());
        // a run in sections resumed after a restart: the reports its marker carries (of the hooks
        // that ended before) reach the entry
        let marker = json!({"op": "setup", "on": "upgrade", "state": 1, "section": 1,
            "params": {"on": "upgrade", "module": "example", "from": "0.9.0", "to": "1.1.0"},
            "reports": [{"op": "earlier", "report": {"n": 1}}]});
        e.store.mark_sections(&**c, e.tenant, "example", Some(&marker)).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(s.changes.iter().any(|x| x == "example: lifecycle hook continued in sections"), "{:?}", s.changes);
        assert_eq!(
            s.modules.get("example"),
            Some(&json!({"hook": "upgrade", "from": "0.9.0", "to": "1.1.0", "report": {"n": 1}})),
            "{s:?}"
        );
        // the hook reports: the module's entry names hook, versions and the report
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "r", "types": {"example:Template": {"title": "small", "purpose": "report"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let report_id = v["created"]["r"].as_str().unwrap().to_string();
        let s = upgrade().await;
        let entry = json!({"hook": "upgrade", "from": "0.9.0", "to": "1.1.0", "report": {"on": "upgrade", "created": 0, "section": 0}});
        assert_eq!(s.modules.get("example"), Some(&entry), "{s:?}");
        assert_eq!(s.report()["modules"]["example"], entry, "{}", s.report());
        assert_eq!(serde_json::to_value(&s).unwrap()["modules"]["example"], entry);
        // in sections: only the last answer's report counts
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "s", "types": {"example:Template": {"title": "3", "purpose": "sections"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let sections_id = v["created"]["s"].as_str().unwrap().to_string();
        let s = upgrade().await;
        assert_eq!(s.modules["example"]["report"], json!({"on": "upgrade", "created": 0, "section": 2}), "{s:?}");
        // reports in the earlier sections only, none in the last answer: no entry
        let title = |t: &'static str| {
            let (e, id) = (&e, report_id.clone());
            async move {
                let (code, v) =
                    e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Template": {"title": t}}}]})).await;
                assert_eq!(code, 200, "{v}");
            }
        };
        title("early").await;
        let s = upgrade().await;
        assert!(s.modules.is_empty(), "{s:?}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": sections_id}]})).await;
        assert_eq!(code, 200, "{v}");
        // a failed sync has no entry, and nothing of it reaches the next one
        title("small").await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "x", "types": {"example:Template": {"title": "stop", "purpose": "refuse"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let refuse_id = v["created"]["x"].as_str().unwrap().to_string();
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.iter().any(|x| x.error_id == "example.setup_refused"), "{s:?}");
        assert!(s.modules.is_empty() && s.report().get("modules").is_none(), "{s:?}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": refuse_id}]})).await;
        assert_eq!(code, 200, "{v}");
        let s = upgrade().await;
        assert_eq!(s.modules.get("example"), Some(&entry), "{s:?}");
        assert_eq!(s.modules.len(), 1, "{s:?}");
        // too large: the marker with the size instead
        title("big").await;
        let s = upgrade().await;
        let r = &s.modules["example"]["report"];
        assert_eq!(r["truncated"], json!(true), "{r}");
        let bytes = r["bytes"].as_u64().unwrap();
        assert!(bytes > i3cm_store::tenant::MAX_HOOK_REPORT as u64 && bytes > 20 * 1024, "{r}");
        assert_eq!(r.as_object().unwrap().len(), 2, "nothing of the report itself: {r}");
        assert_eq!(s.modules["example"]["hook"], "upgrade");
        // the same version again: no hook, no entry
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.modules.is_empty(), "{s:?}");
    });
}

/// The example's catalog with its module changed by `edit`, written as `file` beside it.
fn example_variant(file: &str, edit: &dyn Fn(&mut Value)) -> PathBuf {
    let (model, _) = example();
    let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
    let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
    edit(ex);
    let p = model.with_file_name(file);
    std::fs::write(&p, cat.to_string()).unwrap();
    p
}

/// Two `upgrade` hooks, the second in sections: the first one's report rides in the marker the
/// kernel writes at the second one's section; when the second section fails, the retry resumes
/// and the entry still has the first hook's report. Module code never gets the carried reports
/// (the example's hooks fail when they see them).
#[test]
fn a_report_before_a_hook_in_sections_survives_its_failure() {
    rt().block_on(async {
        let p = example_variant("catalog-hook-report-sections.json", &|ex| {
            let ops = ex["operations"].as_array_mut().unwrap();
            let mut op = ops.iter().find(|o| o["name"] == "setup").unwrap().clone();
            op["name"] = json!("sectionsThenFail");
            ops.push(op);
            let hooks = ex["hooks"].as_array_mut().unwrap();
            let mut h = hooks.iter().find(|h| h["on"] == "upgrade" && h["op"] == "setup").unwrap().clone();
            h["op"] = json!("sectionsThenFail");
            hooks.push(h);
        });
        let e = Env::with_catalog(&p, &db_named("hook_report_sections")).await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "types": {"example:Template": {"title": "small", "purpose": "report"}}},
                    {"op": "create", "ref": "f", "types": {"example:Template": {"title": "fail", "purpose": "fail-section"}}}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let fail = v["created"]["f"].as_str().unwrap().to_string();
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        // the second hook's second section fails: no entry; its first section is committed
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.iter().any(|x| x.error_id == "example.section_failed"), "{s:?}");
        assert!(s.modules.is_empty(), "{s:?}");
        let marker: Option<Value> =
            c.query_one("SELECT sections FROM module_version WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap().get(0);
        let marker = marker.expect("the marker of the section that was committed");
        assert_eq!(marker["op"], "sectionsThenFail", "{marker}");
        assert_eq!(marker["reports"][0]["op"], "setup", "the kernel wrote the first hook's report into it: {marker}");
        // the cause gone, the retry resumes the second hook and reports the first one's report
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": fail}]})).await;
        assert_eq!(code, 200, "{v}");
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "module code got no reports: {s:?}");
        assert!(s.changes.iter().any(|x| x == "example: lifecycle hook continued in sections"), "{:?}", s.changes);
        let entry = json!({"hook": "upgrade", "from": "0.9.0", "to": "1.1.0", "report": {"on": "upgrade", "created": 0, "section": 0}});
        assert_eq!(s.modules.get("example"), Some(&entry), "{s:?}");
    });
}

/// The report of an `activate` hook is in the activation's answer (`hookReport`, `from` null);
/// a hook whose operation is marked `secretResult` gives no report.
#[test]
fn activation_answers_the_hook_report_and_a_secret_result_gives_none() {
    rt().block_on(async {
        let variant = example_variant;
        // a version with `report` in it asks the example's setup for a report at activation
        let p = variant("catalog-hook-report.json", &|ex| ex["version"] = json!("1.1.0-report"));
        let e = Env::with_catalog(&p, &db_named("hook_report_activate")).await;
        let (code, v) = e.post("/v1/modules/example/activate", json!({})).await;
        assert_eq!(code, 200, "{v}");
        let r = &v["hookReport"];
        assert_eq!((&r["hook"], &r["from"], &r["to"]), (&json!("activate"), &Value::Null, &json!("1.1.0-report")), "{v}");
        assert_eq!(r["report"]["on"], "activate", "{v}");
        assert!(r["report"]["created"].as_u64().unwrap() >= 1, "{v}");
        // marked `secretResult`: neither the activation nor a sync names a report
        let p = variant("catalog-hook-secret.json", &|ex| {
            ex["version"] = json!("1.1.0-report");
            let op = ex["operations"].as_array_mut().unwrap().iter_mut().find(|o| o["name"] == "setup").unwrap();
            op["secretResult"] = json!(true);
        });
        let e = Env::with_catalog(&p, &db_named("hook_report_secret")).await;
        let (code, v) = e.post("/v1/modules/example/activate", json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.get("hookReport").is_none(), "{v}");
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Template": {"title": "small", "purpose": "report"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(s.changes.iter().any(|x| x.starts_with("example: version 1.1.0-report after 0.9.0")), "{:?}", s.changes);
        assert!(s.modules.is_empty(), "{s:?}");
    });
}

/// `_written` of an operation names only what the caller may read: objects and links the module
/// wrote as its carrier count in `hidden` for a caller who cannot read them.
#[test]
fn written_hides_what_the_carrier_wrote_for_the_caller() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, tok) = person(&e, "caller", &[]).await;
        let (code, v) = call(&e, reqwest::Method::POST, &tok, "/v1/modules/example/ops/stampLinked", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        let w = &v["_written"];
        assert_eq!(w["created"], json!([]), "{v}");
        assert_eq!(w["linked"], json!([]), "a link between unreadable notes is not named: {v}");
        assert_eq!(w["hidden"], json!(3), "two notes and one link: {v}");
        // the admin reads the notes: the same kind of call names them
        let (code, v) = e.op("stampLinked", json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["_written"]["linked"].as_array().map(Vec::len), Some(1), "{v}");
        assert_eq!(v["_written"]["hidden"], json!(0), "{v}");
    });
}

/// `_written` judges at most 1000 links one by one; beyond that the lists are cut and the report
/// says `truncated`.
/// Hiding as the module's carrier records the carrier and, on whose behalf, the caller; hooks
/// on `hide` and `unhide` run after the operation; events of a hidden object reach only a
/// subscriber who asks for hidden objects.
#[test]
fn hide_as_carrier_runs_hooks_and_silences_events() {
    rt().block_on(async {
        let (model, _) = example();
        let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        for p in ex["profiles"].as_array_mut().unwrap() {
            if p["name"] == "example:writer" || p["name"] == "writer" {
                p["rights"][0]["art"].as_array_mut().unwrap().push(json!("hide"));
            }
        }
        ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "on": "hide", "phase": "after", "op": "onEnter"}));
        ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "on": "unhide", "phase": "after", "op": "onLeave"}));
        let p = model.with_file_name("catalog-hide.json");
        std::fs::write(&p, cat.to_string()).unwrap();
        let e = Env::with_catalog(&p, &db_named("hide_hooks")).await;
        e.activate().await;
        let admin = e.store.account_by_login(e.tenant, "admin").await.unwrap().to_string();
        let system = e.store.module_carrier(e.tenant, "example", "example:system").await.unwrap().to_string();
        let (_, v) = e.get("/v1/filters/example:open/events").await;
        let head = v["next"].as_i64().unwrap();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "spam", "status": "open"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let n = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "o", "types": {"example:Note": {"title": "ham", "status": "done"}}}]})).await;
        assert_eq!(code, 200, "{v}");

        // the carrier hides on behalf of the caller of the operation
        let (code, v) = e.op("orderAsSystem", json!({"order": {"ops": [{"op": "hide", "id": n, "reason": "spam"}]}})).await;
        assert_eq!(code, 200, "{v}");
        let (code, o) = e.get(&format!("/v1/objects/{n}")).await;
        assert_eq!(code, 200, "the administrator holds hide: {o}");
        assert_eq!((o["hidden"]["by"].as_str(), o["hidden"]["onBehalfOf"].as_str(), o["hidden"]["reason"].as_str()), (Some(system.as_str()), Some(admin.as_str()), Some("spam")), "{o}");
        assert!(o["hidden"]["at"].is_string(), "{o}");
        assert!(e.notes().await.contains(&format!("enter {n}")), "the hook on hide ran");

        // the enter event of the hidden note: only with hidden=true
        let (_, v) = e.get(&format!("/v1/filters/example:open/events?after={head}&wait=1")).await;
        assert!(!v["events"].as_array().unwrap().iter().any(|x| x["id"] == json!(n)), "{v}");
        let (_, v) = e.get(&format!("/v1/filters/example:open/events?after={head}&wait=1&hidden=true")).await;
        assert!(v["events"].as_array().unwrap().iter().any(|x| x["id"] == json!(n) && x["kind"] == "enter"), "{v}");

        // the carrier lists the hidden note only when the caller holds hide and asks for it
        let found = |v: &Value| v["ids"].as_array().unwrap().iter().any(|x| x == &json!(n));
        let (code, v) = e.post("/v1/modules/example/ops/queryAsSystem?hidden=true", json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert!(found(&v), "the administrator holds hide: {v}");
        let (_, v) = e.op("queryAsSystem", json!({})).await;
        assert!(!found(&v), "without hidden=true: {v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "p", "types": {"base:Person": {"firstName": "N", "lastName": "H"}, "base:PersonAccount": {"login": "nohide"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let pid = v["created"]["p"].as_str().unwrap().to_string();
        let (_, t) = e.post("/v1/tokens", json!({"account": pid})).await;
        let ptoken = t["token"].as_str().unwrap().to_string();
        let r = e.http.post(format!("{}/v1/modules/example/ops/queryAsSystem?hidden=true", e.base)).bearer_auth(&ptoken).json(&json!({})).send().await.unwrap();
        let code = r.status().as_u16();
        let v: Value = r.json().await.unwrap_or(Value::Null);
        assert_eq!(code, 200, "{v}");
        assert!(!v["ids"].as_array().unwrap().is_empty(), "the carrier finds the other notes: {v}");
        assert!(!found(&v), "a caller without hide gets nothing hidden through the carrier: {v}");

        // showing it again runs the hook on unhide and the note enters `open` again
        let (_, v) = e.get("/v1/filters/example:open/events").await;
        let before_unhide = v["next"].as_i64().unwrap();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "unhide", "id": n}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, v) = e.get(&format!("/v1/filters/example:open/events?after={before_unhide}&wait=2")).await;
        assert!(v["events"].as_array().unwrap().iter().any(|x| x["id"] == json!(n) && x["kind"] == "enter"), "an enter on unhide: {v}");
        let (_, o) = e.get(&format!("/v1/objects/{n}")).await;
        assert!(o.get("hidden").is_none_or(Value::is_null), "{o}");
        assert!(e.notes().await.contains(&format!("leave {n}")), "the hook on unhide ran");
    });
}

#[test]
fn written_cuts_more_than_1000_links() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let admin = e.store.account_by_login(e.tenant, "admin").await.unwrap().to_string();
        let mut ops = vec![json!({"op": "create", "ref": "g", "types": {"base:Group": {"name": "many"}}})];
        for i in 0..501 {
            let m = format!("m{i}");
            ops.push(json!({"op": "create", "ref": m, "types": {"base:GroupMembership": {}}}));
            ops.push(json!({"op": "link", "reference": "base:GroupMembership.group", "from": m, "to": "g"}));
            ops.push(json!({"op": "link", "reference": "base:GroupMembership.member", "from": m, "to": admin}));
        }
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": ops}})).await;
        assert_eq!(code, 200, "{}", v.to_string().chars().take(400).collect::<String>());
        let w = &v["_written"];
        assert_eq!(w["truncated"], json!(true), "1002 links");
        let named = w["linked"].as_array().map(Vec::len).unwrap_or(0);
        assert!(named <= 1000, "{named}");
        assert_eq!(named + w["hidden"].as_u64().unwrap_or(0) as usize, 1000, "only 1000 links judged");
    });
}

#[test]
fn hooks_errors_and_timeouts_abort_the_whole_order() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let order = |title: &str| json!({"ops": [{"op": "create", "types": {"example:Note": {"title": title}}}]});
        let (code, v) = e.post("/v1/orders", order("forbidden words")).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.forbidden_title")), "{v}");
        let (code, v) = e.post("/v1/orders", order("hookwrite")).await;
        assert_eq!(v["error_id"].as_str(), Some("module.read_only"), "{code} {v}");
        let (code, v) = e.post("/v1/orders", order("fine")).await;
        assert_eq!(code, 200, "{v}");
        // a trap after a write rolls the write back
        let (code, v) = e.op("crash", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.trap")), "{v}");
        // an endless loop hits the order deadline
        let (code, v) = e.op("spin", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.timeout")), "{v}");
        // (the scheduler test may add "tick" notes to every tenant with the module)
        assert_eq!(e.notes().await.into_iter().filter(|n| !n.starts_with("tick")).collect::<Vec<_>>(), vec!["fine".to_string()]);
    });
}

#[test]
fn after_hooks_write_in_the_same_order() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "report", "status": "open"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["n"].as_str().unwrap().to_string();
        let txn = v["txn"].as_i64().unwrap();
        // the hook stamps the note and writes a log note, in the same transaction as the update
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"status": "done"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let upd = v["txn"].as_i64().unwrap();
        assert!(upd > txn);
        let (_, note) = e.get(&format!("/v1/objects/{id}")).await;
        let attrs = &note["parts"][0]["attributes"];
        assert_eq!(attrs["status"], "done");
        assert!(attrs["doneAt"].is_string(), "{note}");
        let (code, list) = e.get("/v1/types/example:Note/objects?limit=500").await;
        assert_eq!(code, 200, "{list}");
        let log = list
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["displayName"] == "log: report done")
            .unwrap_or_else(|| panic!("no log note: {list}"));
        let ids = vec![id.clone(), log["id"].as_str().unwrap().to_string()];
        let c = e.store.client().await.unwrap();
        // only the transactions that wrote the note or its log note: other writers of the tenant
        // (scheduler passes, generators, settings) may commit in between
        let txns: Vec<i64> = c
            .query(
                "SELECT DISTINCT x FROM (\
                   SELECT created_txn AS x FROM object WHERE tenant_id=$1 AND id = ANY($3::text[]::uuid[]) \
                   UNION SELECT txn FROM object_change WHERE tenant_id=$1 AND object_id = ANY($3::text[]::uuid[]) \
                   UNION SELECT valid_from FROM object_state WHERE tenant_id=$1 AND object_id = ANY($3::text[]::uuid[])\
                 ) w WHERE x > $2 ORDER BY x",
                &[&e.tenant, &txn, &ids],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(txns, vec![upd], "update, stamp and log note are one transaction");
        // a failing after hook rolls back the whole order, the update included
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "f", "types": {"example:Note": {"title": "will fail", "status": "open"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let fid = v["created"]["f"].as_str().unwrap().to_string();
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": fid, "types": {"example:Note": {"status": "done"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.after_failed")), "{v}");
        let (_, note) = e.get(&format!("/v1/objects/{fid}")).await;
        assert_eq!(note["parts"][0]["attributes"]["status"], "open", "rolled back");
        // a hook that writes on every update ends at the depth limit with an error
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "l", "types": {"example:Note": {"title": "loop", "author": "a"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let lid = v["created"]["l"].as_str().unwrap().to_string();
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": lid, "types": {"example:Note": {"author": "b"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.depth")), "{v}");
        let (_, note) = e.get(&format!("/v1/objects/{lid}")).await;
        assert_eq!(note["parts"][0]["attributes"]["author"], "a", "rolled back");
    });
}

#[test]
fn module_queries_page_through_filter_expressions_and_read_references() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        // 230 open notes due in the past, 20 done, 10 open in the future
        let mut ops = vec![];
        for i in 0..260 {
            let (status, due) = if i < 230 {
                ("open", "2020-01-01T00:00:00Z")
            } else if i < 250 {
                ("done", "2020-01-01T00:00:00Z")
            } else {
                ("open", "2999-01-01T00:00:00Z")
            };
            ops.push(json!({"op": "create", "types": {"example:Note": {"title": format!("q{i}"), "status": status, "due": due}}}));
        }
        let (code, v) = e.post("/v1/orders", json!({"ops": ops})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.op("findOpen", json!({"where": "due < now() and status != 'done'", "limit": 50})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["count"], 230, "all matches, beyond 200");
        assert_eq!(v["pages"], 5);
        // references: a parent with two children, one of them in a room the reader cannot see
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "p", "types": {"example:Note": {"title": "parent"}}},
                    {"op": "create", "ref": "c1", "types": {"example:Note": {"title": "child one"}}},
                    {"op": "create", "ref": "c2", "types": {"example:Note": {"title": "child two"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": "c1", "to": "p"},
                    {"op": "link", "reference": "example:Note.parent", "from": "c2", "to": "p"}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let p = v["created"]["p"].as_str().unwrap().to_string();
        let c1 = v["created"]["c1"].as_str().unwrap().to_string();
        let (code, v) = e.op("refs", json!({"id": p})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["references"]["children"].as_array().map(|a| a.len()), Some(2), "{v}");
        assert_eq!(v["children"].as_array().map(|a| a.len()), Some(2), "{v}");
        // a reader who may read only the module room does not see the child in the root room
        let (_, rooms) = e.get("/v1/rooms").await;
        let room = rooms["example"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "move", "id": p, "room": room},
                    {"op": "move", "id": c1, "room": room},
                    {"op": "create", "ref": "bob", "types": {"base:Person": {"lastName": "Bob"}, "base:PersonAccount": {"login": "bob"}}}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let bob = v["created"]["bob"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/assignments", json!({"profile": "example:roomReader", "carrier": bob})).await;
        assert_eq!(code, 200, "{v}");
        // a label is held to the same limit as on the command line (it is copied into the audit)
        let (code, v) = e.post("/v1/tokens", json!({"account": bob, "label": "x".repeat(201), "ttl": 1})).await;
        assert!(code == 400 && v.to_string().contains("token.bad_label"), "{code} {v}");
        let (code, t) = e.post("/v1/tokens", json!({"account": bob, "label": "test", "ttl": 1})).await;
        assert_eq!(code, 200, "{t}");
        let r = e
            .http
            .post(format!("{}/v1/modules/example/ops/refs", e.base))
            .bearer_auth(t["token"].as_str().unwrap())
            .json(&json!({"id": p}))
            .send()
            .await
            .unwrap();
        let code = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["references"]["children"], json!([c1]), "{v}");
        assert_eq!(v["children"], json!([c1]), "{v}");
    });
}

/// The notes of the example's `tick` schedule in the tenant and the occurrences its generator's
/// versions record as run.
async fn tick_runs(e: &Env) -> (i64, i64) {
    let ticks = e.notes().await.into_iter().filter(|n| n.starts_with("tick")).count() as i64;
    let c = e.store.client().await.unwrap();
    let runs: i64 = c
        .query_one("SELECT count(DISTINCT x.\"lastRun\"->>'due') FROM t_base_generator x WHERE x.tenant_id=$1 AND x.\"name\"='schedule:tick' AND x.\"lastRun\"->>'result'='ok'", &[&e.tenant])
        .await
        .unwrap()
        .get(0);
    (ticks, runs)
}

/// Wait until the tenant is open for this process and no sync of it is running or queued: a
/// scheduler pass skips a tenant that is still syncing, so a test ticks only after this event.
async fn ready(e: &Env) {
    for _ in 0..600 {
        if e.store.tenant_open(e.tenant).await.unwrap_or(false) {
            let st = e.store.sync_status();
            if st["running"] == json!(0) && st["queuedBackground"] == json!(0) && st["queuedRequested"] == json!(0) {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("tenant not ready: {}", e.store.sync_status());
}

#[test]
fn the_scheduler_runs_a_due_operation_exactly_once_with_two_containers() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (model, dir) = example();
        // a second "main container": its own store and runtime at the same database
        let store2 = Store::connect(&db_url(), i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap();
        let rt2 = i3cm_server::runtime(&store2, dir).unwrap();
        // FREQ=MINUTELY: keep both ticks (and the repeated pair below) inside one minute
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() % 60;
        if secs > 50 {
            tokio::time::sleep(std::time::Duration::from_secs(61 - secs)).await;
        }
        ready(&e).await;
        let (a, b) = tokio::join!(e.rt.tick("one"), rt2.tick("two"));
        let _ = (a.unwrap(), b.unwrap());
        // every pass serves all tenants of the database (another test's pass may have run this
        // tenant's occurrence, or the one of the minute before): what counts is that each
        // occurrence ran exactly once, one note per occurrence its generator's versions record
        let (ticks, runs) = tick_runs(&e).await;
        assert!(ticks >= 1 && ticks == runs, "{ticks} notes for {runs} occurrences");
        let again = e.rt.tick("one").await.unwrap() + rt2.tick("two").await.unwrap();
        let _ = again;
        let (ticks2, runs2) = tick_runs(&e).await;
        assert!(ticks2 == runs2 && ticks2 - ticks == runs2 - runs, "same period: no second run ({ticks2} notes for {runs2} occurrences)");
    });
}

#[test]
fn signed_packages_install_and_tampered_ones_are_refused() {
    rt().block_on(async {
        let (_, _) = example();
        let pkg_db = db_named("pkg_test");
        let root = root();
        let work = std::env::temp_dir().join(format!("i3cm-pkg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).unwrap();
        let pack = root.join("tools/typecat/pack.mjs");
        let out = Command::new("node").arg(&pack).arg("keygen").arg(&work).output().unwrap();
        assert!(out.status.success());
        let pubkey = String::from_utf8(out.stdout).unwrap().trim().to_string();
        let wasm = root.join("examples/example-module/ops/target/wasm32-wasip2/release/i3cm_example_module.wasm");
        let st = Command::new("node")
            .arg(&pack)
            .arg(root.join("types"))
            .arg(root.join("examples/example-module"))
            .args(["--wasm"])
            .arg(&wasm)
            .args(["--version", "0.6.0", "--out"])
            .arg(work.join("dist"))
            .args(["--key"])
            .arg(work.join("signing.pem"))
            .status()
            .unwrap();
        assert!(st.success());
        let pkg = work.join("dist/example-0.6.0.tar.gz");
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let base = i3cm_server::default_catalog();
        // a wrong key is refused
        let wrong = "00".repeat(32);
        let e = i3cm_server::install::install(&pkg_db, &base, &mods, &pkg, std::slice::from_ref(&wrong)).await.unwrap_err();
        assert!(format!("{e:#}").contains("signature"), "{e:#}");
        // the right key installs: module part, code, tables
        let r = i3cm_server::install::install(&pkg_db, &base, &mods, &pkg, std::slice::from_ref(&pubkey)).await.unwrap();
        assert_eq!(r.module, "example");
        assert!(!r.unchanged);
        assert!(mods.join("example.wasm").exists() && mods.join("example.json").exists());
        // the same package again: nothing to do, said so; a file gone is put back
        let again = i3cm_server::install::install(&pkg_db, &base, &mods, &pkg, std::slice::from_ref(&pubkey)).await.unwrap();
        assert!(again.unchanged && again.files.is_empty(), "{again:?}");
        assert_eq!(serde_json::to_value(&again).unwrap()["unchanged"], json!(true));
        std::fs::remove_file(mods.join("example.wasm")).unwrap();
        let restored = i3cm_server::install::install(&pkg_db, &base, &mods, &pkg, std::slice::from_ref(&pubkey)).await.unwrap();
        assert!(!restored.unchanged && mods.join("example.wasm").exists(), "{restored:?}");
        assert!(serde_json::to_value(&restored).unwrap().get("unchanged").is_none());
        let model = i3cm_server::install::load_model(&base, Some(&mods)).unwrap();
        assert!(model.catalog.modules.iter().any(|m| m.name == "example" && !m.operations.is_empty()));
        // a tampered package fails the signature check
        let mut bytes = std::fs::read(&pkg).unwrap();
        let n = bytes.len() / 2;
        bytes[n] ^= 0xff;
        let bad = work.join("dist/example-0.6.1.tar.gz");
        std::fs::write(&bad, &bytes).unwrap();
        std::fs::copy(work.join("dist/example-0.6.0.tar.gz.sig"), work.join("dist/example-0.6.1.tar.gz.sig")).unwrap();
        let e = i3cm_server::install::install(&pkg_db, &base, &mods, &bad, std::slice::from_ref(&pubkey)).await.unwrap_err();
        assert!(format!("{e:#}").contains("signature"), "{e:#}");
        // from a registry (file), through the operator surface over HTTP
        let entry: Value = serde_json::from_slice(&std::fs::read(work.join("dist/example-0.6.0.json")).unwrap()).unwrap();
        let reg = work.join("registry.json");
        std::fs::write(&reg, json!({"format": 1, "modules": [{
            "name": "example", "version": "0.6.0", "requires": ["base"], "sha256": entry["sha256"],
            "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())
        }]}).to_string()).unwrap();
        let mods2 = work.join("modules2");
        std::fs::create_dir_all(&mods2).unwrap();
        let store = Store::connect(&pkg_db, i3cm_server::load_catalog(&base).unwrap(), 4).await.unwrap();
        let op = i3cm_server::Operator {
            token: "x".repeat(40),
            db_url: pkg_db.clone(),
            catalog: base.clone(),
            modules_dir: mods2.clone(),
            registry: Some(reg.display().to_string()),
            trust: i3cm_server::install::Trust::keys(std::slice::from_ref(&pubkey)),
            reload_trust: false,
        };
        let (addr, _t) = i3cm_server::serve_full(store, None, Some(op), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let r = http.post(format!("http://{addr}/v1/operator/modules/install")).bearer_auth("wrong").json(&json!({"name": "example"})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 401);
        let r = http.get(format!("http://{addr}/v1/operator/registry")).bearer_auth("x".repeat(40)).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        // a dry run: every check, nothing kept (no file in the modules directory, no package
        // recorded), the module and version, and per tenant where it is active a report (none:
        // the module is not active anywhere)
        let install = |q: &'static str, b: Value| {
            let http = http.clone();
            async move {
                let r = http.post(format!("http://{addr}/v1/operator/modules/install{q}")).bearer_auth("x".repeat(40)).json(&b).send().await.unwrap();
                (r.status().as_u16(), r.json::<Value>().await.unwrap())
            }
        };
        let packages = || {
            let http = http.clone();
            async move {
                http.get(format!("http://{addr}/v1/operator/packages")).bearer_auth("x".repeat(40)).send().await.unwrap().json::<Value>().await.unwrap()
            }
        };
        let pkgs_before = packages().await;
        for q in ["?dry_run=true", "?dry_run"] {
            let (code, v) = install(q, json!({"name": "example", "version": "0.6.0"})).await;
            assert_eq!(code, 200, "{v}");
            assert_eq!((v["dry_run"].as_bool(), v["module"].as_str(), v["version"].as_str()), (Some(true), Some("example"), Some("0.6.0")), "{v}");
            assert_eq!(v["tenants"], json!([]), "{v}");
            assert_eq!(v["installed"]["module"], "example", "{v}");
            assert!(v["installed"]["files"].as_array().unwrap().iter().any(|f| f == "example.wasm"), "{v}");
            assert!(v.get("note").is_none(), "{v}");
        }
        assert!(std::fs::read_dir(&mods2).unwrap().filter_map(|e| e.ok()).all(|e| e.file_name() == ".lock"), "nothing but the lock in the modules directory");
        assert_eq!(packages().await, pkgs_before, "no package recorded");
        // the refusals are the same as without dry run
        for b in [json!({"name": "nothing"}), json!({"version": "0.6.0"}), json!({"name": "example", "version": "9.9.9"})] {
            let (code_dry, dry) = install("?dry_run=true", b.clone()).await;
            let (code, real) = install("", b.clone()).await;
            assert_eq!((code_dry, &dry["error_id"]), (code, &real["error_id"]), "{b}: {dry} / {real}");
            assert_ne!(code, 200, "{real}");
        }
        // a registry entry naming another version than the package's module.json: refused with its id
        std::fs::write(&reg, json!({"format": 1, "modules": [{
            "name": "example", "version": "0.6.1", "requires": ["base"], "sha256": entry["sha256"],
            "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())
        }]}).to_string()).unwrap();
        for q in ["?dry_run=true", ""] {
            let (code, v) = install(q, json!({"name": "example", "version": "0.6.1"})).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some("install.version_mismatch")), "{q}: {v}");
            assert!(v["description"].as_str().is_some_and(|d| d.contains("registry entry example@0.6.1") && d.contains("declares 0.6.0")), "{v}");
        }
        // a registry entry naming another module than its package holds: refused
        std::fs::write(&reg, json!({"format": 1, "modules": [{
            "name": "other", "version": "0.6.0", "requires": ["base"], "sha256": entry["sha256"],
            "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())
        }]}).to_string()).unwrap();
        for q in ["?dry_run=true", ""] {
            let (code, v) = install(q, json!({"name": "other", "version": "0.6.0"})).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some("install.name_mismatch")), "{q}: {v}");
        }
        std::fs::write(&reg, json!({"format": 1, "modules": [{
            "name": "example", "version": "0.6.0", "requires": ["base"], "sha256": entry["sha256"],
            "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())
        }]}).to_string()).unwrap();
        let (code, v) = install("?dry_run=maybe", json!({"name": "example"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("install.bad_dry_run")), "{v}");
        let r = http.post(format!("http://{addr}/v1/operator/modules/install")).bearer_auth("x".repeat(40)).json(&json!({"name": "example", "version": "0.6.0"})).send().await.unwrap();
        let code = r.status().as_u16();
        assert_eq!(code, 200, "{}", r.text().await.unwrap());
        assert!(mods2.join("example.wasm").exists());
        // the operator lists what is installed: version, checksum, history, whether this server's catalog has it
        let r = http.get(format!("http://{addr}/v1/operator/packages")).bearer_auth("wrong").send().await.unwrap();
        assert_eq!(r.status().as_u16(), 401);
        let r = http.get(format!("http://{addr}/v1/operator/packages")).bearer_auth("x".repeat(40)).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let v: Value = r.json().await.unwrap();
        let ex = v["packages"].as_array().unwrap().iter().find(|p| p["name"] == "example").cloned().unwrap_or_default();
        assert_eq!((ex["version"].as_str(), ex["sha256"].as_str()), (Some("0.6.0"), entry["sha256"].as_str()), "{v}");
        assert!(ex["installedAt"].as_str().is_some_and(|t| t.ends_with('Z')) && ex["history"].as_array().is_some_and(|h| !h.is_empty()), "{v}");
        // without a version: only pre-releases, or no SemVer version, keep their own error ids
        for (versions, id) in [(["0.7.0-rc.1", "0.7.0-rc.2"], "registry.only_prereleases"), (["latest", "1.0"], "registry.bad_version")] {
            let modules: Vec<Value> = versions
                .iter()
                .map(|v| json!({"name": "example", "version": v, "sha256": entry["sha256"], "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())}))
                .collect();
            std::fs::write(&reg, json!({"format": 1, "modules": modules}).to_string()).unwrap();
            for q in ["?dry_run=true", ""] {
                let (code, v) = install(q, json!({"name": "example"})).await;
                assert_eq!((code, v["error_id"].as_str()), (400, Some(id)), "{q}: {v}");
            }
        }
        // an entry without a signature is not installed, and an unreadable entry is left out:
        // neither hides the others
        let good = json!({"name": "example", "version": "0.6.0", "sha256": entry["sha256"], "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())});
        let unsigned = json!({"name": "unsigned", "version": "1.0.0", "sha256": entry["sha256"], "package": pkg.display().to_string()});
        let broken = json!({"name": "broken", "version": "1.0.0"});
        std::fs::write(&reg, json!({"format": 1, "modules": [good, unsigned, broken]}).to_string()).unwrap();
        let (code, v) = install("?dry_run=true", json!({"name": "example", "version": "0.6.0"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = install("?dry_run=true", json!({"name": "unsigned"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("registry.no_signature")), "{v}");
        // an unreadable entry newer than a readable one, or named, is refused: no silent fallback
        let older = json!({"name": "example", "version": "0.5.0", "sha256": entry["sha256"], "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())});
        let newer = json!({"name": "example", "version": "0.7.0"});
        std::fs::write(&reg, json!({"format": 1, "modules": [older, newer]}).to_string()).unwrap();
        for b in [json!({"name": "example"}), json!({"name": "example", "version": "0.7.0"})] {
            let (code, v) = install("?dry_run=true", b.clone()).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some("registry.unreadable_entry")), "{b}: {v}");
        }
        // a registry entry with a wrong checksum is refused before anything is installed
        std::fs::write(&reg, json!({"format": 1, "modules": [{
            "name": "example", "version": "0.6.0", "sha256": "00", "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())
        }]}).to_string()).unwrap();
        let e = i3cm_server::install::install_from_registry(&pkg_db, &base, &mods2, &reg.display().to_string(), "example", None, std::slice::from_ref(&pubkey)).await.unwrap_err();
        assert!(format!("{e:#}").contains("checksum"), "{e:#}");
        // the signed package unpacks with all listed files
        let files = i3cm_server::install::verify(&std::fs::read(&pkg).unwrap(), &std::fs::read_to_string(work.join("dist/example-0.6.0.tar.gz.sig")).unwrap(), std::slice::from_ref(&pubkey)).unwrap();
        assert!(files.contains_key("module.wasm") && files.contains_key("module.json"));
    });
}

#[test]
fn trust_built_in_and_operator_keys_and_unsigned_packages_on_development_instances() {
    use i3cm_server::install::{Refused, Trust, check_key_file, verify_with};
    let (_, _) = example();
    let root = root();
    let work = std::env::temp_dir().join(format!("i3cm-trust-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let pack = root.join("tools/typecat/pack.mjs");
    let keygen = |dir: &Path| {
        let out = Command::new("node").arg(&pack).arg("keygen").arg(dir).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let (org_dir, own_dir) = (work.join("org"), work.join("own"));
    let (org, own) = (keygen(&org_dir), keygen(&own_dir));
    let build = |key: &Path, out: &str| {
        let st = Command::new("node")
            .arg(&pack)
            .arg(root.join("types"))
            .arg(root.join("examples/example-module"))
            .arg("--wasm")
            .arg(root.join("examples/example-module/ops/target/wasm32-wasip2/release/i3cm_example_module.wasm"))
            .args(["--version", "0.8.0", "--out"])
            .arg(work.join(out))
            .arg("--key")
            .arg(key.join("signing.pem"))
            .status()
            .unwrap();
        assert!(st.success());
        let pkg = std::fs::read(work.join(out).join("example-0.8.0.tar.gz")).unwrap();
        let sig = std::fs::read_to_string(work.join(out).join("example-0.8.0.tar.gz.sig")).unwrap();
        (pkg, sig)
    };
    let (org_pkg, org_sig) = build(&org_dir, "org");
    let (own_pkg, own_sig) = build(&own_dir, "own");
    // the built-in key file (comments allowed) makes org packages trusted without further keys
    let builtin = format!("# i3cm-org\n{org}  # release key\n");
    let plain = Trust::build(&builtin, &[], "", None, false);
    assert_eq!(plain.keys, vec![org.clone()]);
    assert!(verify_with(&org_pkg, Some(&org_sig), &plain).is_ok());
    // a self-signed package is refused until the operator adds the key (list or key file)
    assert!(verify_with(&own_pkg, Some(&own_sig), &plain).is_err());
    let with_file = Trust::build(&builtin, &[], "", Some(&format!("# own modules\n{own}\n")), false);
    assert!(verify_with(&own_pkg, Some(&own_sig), &with_file).is_ok());
    assert!(verify_with(&org_pkg, Some(&org_sig), &with_file).is_ok(), "operator keys add to the built-in key");
    let with_list = Trust::build(&builtin, &[], &format!(" {own} ,"), None, false);
    assert!(verify_with(&own_pkg, Some(&own_sig), &with_list).is_ok());
    // unsigned: refused, except with both switches (with a warning); checksums still count; the
    // refusal names the second switch
    let e = verify_with(&own_pkg, None, &plain).unwrap_err();
    assert!(format!("{e:#}").contains("no signature"), "{e:#}");
    assert!(format!("{e:#}").contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{e:#}");
    let e = verify_with(&own_pkg, Some(&own_sig), &plain).unwrap_err();
    assert!(format!("{e:#}").contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{e:#}");
    // the real built-in key file: the key of i3cm-org; an operator key adds to it, a package
    // signed by another key (here the test's "org" key) and an unsigned one are refused
    let shipped = std::fs::read_to_string(root.join("deploy/keys/i3cm-org.pub")).unwrap();
    let real = Trust::build(&shipped, &[], &own, None, false);
    assert!(real.keys.contains(&I3CM_ORG_KEY.to_string()) && real.keys.contains(&own), "{:?}", real.keys);
    assert!(verify_with(&own_pkg, Some(&own_sig), &real).is_ok(), "the operator's key adds to the built-in one");
    assert!(verify_with(&org_pkg, Some(&org_sig), &real).is_err(), "signed by a key nobody trusts");
    assert!(verify_with(&own_pkg, None, &real).is_err(), "unsigned");
    let dev = Trust::build(&builtin, &[], "", None, true);
    let (files, warnings) = verify_with(&own_pkg, None, &dev).unwrap();
    assert!(files.contains_key("module.wasm"));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let (_, warnings) = verify_with(&own_pkg, Some(&own_sig), &dev).unwrap();
    assert_eq!(warnings.len(), 1, "not trusted, accepted with a warning");
    let (_, warnings) = verify_with(&org_pkg, Some(&org_sig), &dev).unwrap();
    assert!(warnings.is_empty());
    let mut bad = own_pkg.clone();
    let n = bad.len() / 2;
    bad[n] ^= 0xff;
    assert!(verify_with(&bad, None, &dev).is_err(), "a damaged package fails even on a development instance");
    // a key bound to a name prefix holds only for packages whose name begins with it
    let bound_ok = Trust::build(&builtin, &[], "", Some(&format!("{own} example # own example modules\n")), false);
    assert_eq!(bound_ok.bound, vec![(own.clone(), "example".to_string())]);
    assert!(!bound_ok.keys.contains(&own));
    assert!(verify_with(&own_pkg, Some(&own_sig), &bound_ok).is_ok());
    // a prefix holds only up to a separator: `exam` does not cover `example`
    let bound_short = Trust::build(&builtin, &[], "", Some(&format!("{own} exam\n")), false);
    let e = verify_with(&own_pkg, Some(&own_sig), &bound_short).unwrap_err();
    assert!(e.downcast_ref::<Refused>().is_some(), "{e:#}");
    use i3cm_server::install::prefix_matches;
    for (name, prefix, ok) in [
        ("acme", "acme", true),
        ("acme-x", "acme", true),
        ("acme.x", "acme", true),
        ("acme:x", "acme", true),
        ("acmeevil", "acme", false),
        ("acme-x", "acme-", true),
        ("acme", "acme-", false),
        ("acmeevil", "acme-", false),
        ("x", "", false),
    ] {
        assert_eq!(prefix_matches(name, prefix), ok, "{name} under {prefix}");
    }
    let bound_other = Trust::build(&builtin, &[], "", Some(&format!("{own} acme-\n")), false);
    let e = verify_with(&own_pkg, Some(&own_sig), &bound_other).unwrap_err();
    assert!(format!("{e:#}").contains("acme-") && e.downcast_ref::<Refused>().is_some(), "{e:#}");
    // on a development instance the same package is accepted, with a warning
    let bound_dev = Trust::build(&builtin, &[], "", Some(&format!("{own} acme-\n")), true);
    let (_, warnings) = verify_with(&own_pkg, Some(&own_sig), &bound_dev).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    // the same key also given for every package: no binding
    let both = Trust::build(&builtin, &[], &own, Some(&format!("{own} acme-\n")), false);
    assert!(both.bound.is_empty() && verify_with(&own_pkg, Some(&own_sig), &both).is_ok());
    assert_eq!(bound_other.keys_for("acme-mail"), [vec![org.clone()], vec![own.clone()]].concat());
    assert_eq!(bound_other.keys_for("example"), vec![org.clone()]);
    // a key file of comments only is valid; a malformed line is refused
    assert!(check_key_file("# no own keys yet\n\n").is_ok());
    assert!(check_key_file(&format!("{own} acme-\n{org}\n")).is_ok());
    assert!(check_key_file(&format!("{own} acme- extra\n")).is_err());
    assert!(check_key_file(&format!("{own} acme/\n")).is_err());
    assert!(check_key_file("abc\n").is_err());
    // a file without a final newline may be read half written: refused, never read as wider trust
    assert!(check_key_file("").is_ok());
    let e = check_key_file(&format!("{own} acme-\n{org}")).unwrap_err();
    assert!(e.contains("newline"), "{e}");
    assert!(check_key_file(&format!("{own} ac")).is_err());
    // the shipped key file parses (no key until i3cm-org publishes one)
    let _ = Trust::builtin();
}

/// Views of the tasks module (repository `i3cm-tasks` next to the kernel checkout); skipped when
/// that checkout is not present.
#[test]
fn task_views_mine_overdue_and_deadlines() {
    let tasks = root().join("../../i3cm-tasks/product");
    if !tasks.join("i3cm/module.ts").exists() {
        eprintln!("skipped: {} not checked out", tasks.display());
        return;
    }
    rt().block_on(async {
        let out = std::env::temp_dir().join(format!("i3cm-tasks-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        let st = Command::new("node").arg(root().join("tools/typecat/typecat.mjs")).arg(root().join("types")).arg("--module").arg(&tasks).arg("--out").arg(&cat).status().unwrap();
        assert!(st.success());
        let store = Store::connect(&db_named("tasks_test"), i3cm_server::load_catalog(&cat).unwrap(), 8).await.unwrap();
        let init = store.init_tenant(&format!("tk-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let (addr, _t) = serve_with(store.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let base = format!("http://{addr}");
        let post = |path: &str, body: Value| {
            let r = http.post(format!("{base}{path}")).bearer_auth(&init.token).json(&body).send();
            async move {
                let r = r.await.unwrap();
                let code = r.status().as_u16();
                (code, r.json::<Value>().await.unwrap_or(Value::Null))
            }
        };
        // tasks is mandatory: active without activation
        let me = init.admin_account.to_string();
        let (code, v) = post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "other", "types": {"base:Person": {"lastName": "Other"}, "base:PersonAccount": {"login": "other"}}},
            {"op": "create", "ref": "t1", "types": {"tasks:Task": {"subject": "late", "status": "open", "due": "2020-01-01T10:00:00Z"}}},
            {"op": "create", "ref": "t2", "types": {"tasks:Task": {"subject": "finished", "status": "done", "due": "2020-01-01T10:00:00Z"}}},
            {"op": "create", "ref": "t3", "types": {"tasks:Task": {"subject": "not mine", "status": "open"}}},
            {"op": "create", "ref": "t4", "types": {"tasks:Task": {"subject": "later", "status": "in_progress", "due": "2999-01-01T10:00:00Z"}}},
            {"op": "create", "ref": "t5", "types": {"tasks:Task": {"subject": "court", "status": "open", "due": "2999-02-01T10:00:00Z"}, "tasks:Deadline": {"direction": "against_us"}}},
            {"op": "link", "reference": "tasks:Task.assignees", "from": "t1", "to": me},
            {"op": "link", "reference": "tasks:Task.assignees", "from": "t2", "to": me},
            {"op": "link", "reference": "tasks:Task.assignees", "from": "t3", "to": "other"},
            {"op": "link", "reference": "tasks:Task.assignees", "from": "t4", "to": me},
            {"op": "link", "reference": "tasks:Task.assignees", "from": "t5", "to": me}
        ]})).await;
        assert_eq!(code, 200, "{v}");
        let names = |aspect: &'static str| {
            let http = http.clone();
            let base = base.clone();
            let token = init.token.clone();
            async move {
                let get = |node: String| {
                    let r = http.get(format!("{base}/v1/aspects/{aspect}/children")).query(&[("node", node)]).bearer_auth(&token).send();
                    async move { r.await.unwrap().json::<Value>().await.unwrap() }
                };
                let mut out = vec![];
                for g in get(String::new()).await.as_array().cloned().unwrap_or_default() {
                    for o in get(g["node"].as_str().unwrap().to_string()).await.as_array().cloned().unwrap_or_default() {
                        if !o["file"].as_bool().unwrap_or(false) {
                            out.push(o["displayName"].as_str().unwrap_or_default().to_string());
                        }
                    }
                }
                out.sort();
                out
            }
        };
        let mine = names("tasks:mine").await;
        assert!(mine.iter().any(|n| n.contains("late")) && mine.iter().any(|n| n.contains("later")) && mine.iter().any(|n| n.contains("court")), "{mine:?}");
        assert!(!mine.iter().any(|n| n.contains("finished") || n.contains("not mine")), "only open tasks of the account: {mine:?}");
        let overdue = names("tasks:overdue").await;
        assert_eq!(overdue.len(), 1, "{overdue:?}");
        assert!(overdue[0].contains("late"));
        // a task with the facet tasks:Deadline is named by its host type (subject), not by the facet
        let r = http.get(format!("{base}/v1/objects/{me}/ends/assignedTasks")).bearer_auth(&init.token).send().await.unwrap();
        let ends: Value = r.json().await.unwrap();
        let court = ends.as_array().unwrap().iter().find(|o| o["types"].as_array().unwrap().iter().any(|t| t == "tasks:Deadline")).cloned().unwrap_or(Value::Null);
        assert_eq!(court["displayName"], "court", "{ends}");
        let deadlines = names("tasks:deadlines").await;
        // exactly the task that carries tasks:Deadline (its display name comes from the module's texts)
        assert_eq!(deadlines.len(), 1, "{deadlines:?}");
    });
}

#[test]
fn mandatory_modules_of_the_image_are_active_in_new_tenants() {
    rt().block_on(async {
        // the kernel catalog plus the modules kept in deploy/modules (office), as the image starts
        // (the published packages of deploy/modules.lock.json, the mandatory ones among them, come
        // with the image build; tests/bundle.rs checks them)
        let kernel = root().join("target/kernel-catalog.json");
        let st = Command::new("node")
            .arg(root().join("tools/typecat/typecat.mjs"))
            .arg(root().join("types"))
            .arg("--out")
            .arg(&kernel)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        let model = i3cm_server::install::load_model(&kernel, Some(&root().join("deploy/modules"))).unwrap();
        assert!(model.type_def("base:Mail").is_none() && model.type_def("base:Task").is_none(), "no business types in the kernel");
        let store = Store::connect(&db_named("image_test"), model, 8).await.unwrap();
        let init = store.init_tenant(&format!("mand-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let ctx = store.ctx(init.tenant, init.admin_account).await.unwrap();
        // the optional fibu example and the bundled but optional office module are not active
        assert_eq!(ctx.inactive.iter().cloned().collect::<Vec<_>>(), vec!["fibu".to_string(), "office".to_string()]);
        // a development tenant has the same modules active, and those mandatory in development
        // tenants besides (the image brings none yet)
        let dev = store.init_tenant_with(&format!("mand-dev-{}", uuid::Uuid::new_v4()), "admin", true).await.unwrap();
        let dctx = store.ctx(dev.tenant, dev.admin_account).await.unwrap();
        let for_development: Vec<String> = store
            .model
            .catalog
            .modules
            .iter()
            .filter(|m| m.mandatory == i3cm_core::catalog::Mandatory::Development)
            .map(|m| m.name.clone())
            .collect();
        assert!(for_development.iter().all(|m| ctx.inactive.contains(m) && !dctx.inactive.contains(m)), "{for_development:?}");
        let mut expected: Vec<String> = ctx.inactive.iter().filter(|m| !for_development.contains(m)).cloned().collect();
        expected.sort();
        assert_eq!(dctx.inactive.iter().cloned().collect::<Vec<_>>(), expected);
        assert_eq!(expected, vec!["fibu".to_string(), "office".to_string()]);
        assert!(store.model.catalog.modules.iter().all(|m| m.name != "tasks"), "tasks comes as a published package");
    });
}

/// A module with `mandatory: "development"` (`tests/modules/devmand`) is active in every development
/// tenant: in a new one from its creation, in one created before the module came after the module
/// sync. In other tenants it is never active, not after the sync either, and cannot be activated.
#[test]
fn a_module_mandatory_in_development_tenants_is_active_there_and_nowhere_else() {
    rt().block_on(async {
        let url = db_named("devmand_test");
        let build = |tag: &str, with: bool| -> PathBuf {
            let out = root().join(format!("target/devmand-{tag}.json"));
            let mut cmd = Command::new("node");
            cmd.arg(root().join("tools/typecat/typecat.mjs")).arg(root().join("types"));
            if with {
                cmd.arg("--module").arg(root().join("tests/modules/devmand"));
            }
            assert!(cmd.arg("--out").arg(&out).stdout(std::process::Stdio::null()).status().unwrap().success());
            out
        };
        let (without, with) = (build("without", false), build("with", true));
        let name = |p: &str| format!("{p}-{}", uuid::Uuid::new_v4());
        // tenants created before the module came
        let before = Store::connect(&url, i3cm_server::load_catalog(&without).unwrap(), 4).await.unwrap();
        let old_dev = before.init_tenant_with(&name("olddev"), "admin", true).await.unwrap();
        let old_plain = before.init_tenant(&name("oldplain"), "admin").await.unwrap();
        let store = Store::connect(&url, i3cm_server::load_catalog(&with).unwrap(), 4).await.unwrap();
        let m = store.model.catalog.modules.iter().find(|m| m.name == "devmand").unwrap();
        assert_eq!(
            (m.mandatory, m.development_only, m.min_kernel.as_deref()),
            (i3cm_core::catalog::Mandatory::Development, true, Some("0.12.0"))
        );
        let c = store.client().await.unwrap();
        let has_profile = |t: uuid::Uuid| {
            let c = &c;
            async move { c.query_opt("SELECT 1 FROM profile WHERE tenant_id=$1 AND name='devmand:reader'", &[&t]).await.unwrap().is_some() }
        };
        let has_room = |t: uuid::Uuid| {
            let c = &c;
            async move { c.query_opt("SELECT 1 FROM module_room WHERE tenant_id=$1 AND name='devmand'", &[&t]).await.unwrap().is_some() }
        };
        // new tenants: active with room and profile in the development tenant only
        let dev = store.init_tenant_with(&name("dev"), "admin", true).await.unwrap();
        let plain = store.init_tenant(&name("plain"), "admin").await.unwrap();
        assert!(store.module_active(dev.tenant, "devmand").await.unwrap());
        assert!(has_profile(dev.tenant).await && has_room(dev.tenant).await);
        assert!(!store.module_active(plain.tenant, "devmand").await.unwrap());
        assert!(!has_profile(plain.tenant).await && !has_room(plain.tenant).await);
        // tenants from before: the module sync brings it to the development tenant only
        assert!(!has_profile(old_dev.tenant).await);
        let s = store.sync_modules(old_dev.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(store.module_active(old_dev.tenant, "devmand").await.unwrap());
        assert!(has_profile(old_dev.tenant).await && has_room(old_dev.tenant).await, "{s:?}");
        let s = store.sync_modules(old_plain.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(!store.module_active(old_plain.tenant, "devmand").await.unwrap());
        assert!(!has_profile(old_plain.tenant).await && !has_room(old_plain.tenant).await);
        // an activation of an earlier version, when the module was not yet only for development
        // tenants, does not keep it active in another tenant, and the sync leaves it alone there
        c.execute("INSERT INTO module_active (tenant_id, name) VALUES ($1, 'devmand')", &[&old_plain.tenant]).await.unwrap();
        assert!(!store.module_active(old_plain.tenant, "devmand").await.unwrap());
        let ctx = store.ctx(old_plain.tenant, old_plain.admin_account).await.unwrap();
        assert!(ctx.inactive.contains("devmand"), "{:?}", ctx.inactive);
        let s = store.sync_modules(old_plain.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(!has_profile(old_plain.tenant).await && !has_room(old_plain.tenant).await, "{s:?}");
        // over the API: refused outside development tenants, active already inside
        let (addr, _t) = serve_with(store.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let activate = |token: String| http.post(format!("http://{addr}/v1/modules/devmand/activate")).bearer_auth(token).send();
        let r = activate(plain.token.clone()).await.unwrap();
        let code = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.development_only")), "{v}");
        let r = activate(dev.token.clone()).await.unwrap();
        let code = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        assert_eq!((code, v["error_id"].as_str()), (409, Some("module.active")), "{v}");
        for (token, active) in [(&dev.token, true), (&plain.token, false)] {
            let mods: Value = http.get(format!("http://{addr}/v1/modules")).bearer_auth(token).send().await.unwrap().json().await.unwrap();
            let e = mods.as_array().unwrap().iter().find(|x| x["name"] == "devmand").unwrap();
            assert_eq!(
                (e["mandatory"].as_str(), e["developmentOnly"].as_bool(), e["active"].as_bool()),
                (Some("development"), Some(true), Some(active)),
                "{e}"
            );
        }
    });
}

/// An ordinary tenant switched to development mode gets the modules mandatory in development
/// tenants at once (room, profile, active), like one created as a development tenant.
#[test]
fn a_tenant_switched_to_development_gets_the_modules_mandatory_there() {
    rt().block_on(async {
        let out = root().join("target/devmand-switch.json");
        let mut cmd = Command::new("node");
        cmd.arg(root().join("tools/typecat/typecat.mjs"))
            .arg(root().join("types"))
            .arg("--module")
            .arg(root().join("tests/modules/devmand"));
        assert!(cmd.arg("--out").arg(&out).stdout(std::process::Stdio::null()).status().unwrap().success());
        let store = Store::connect(&db_named("devswitch_test"), i3cm_server::load_catalog(&out).unwrap(), 4).await.unwrap();
        store.set_development_allowed(true);
        let name = format!("switch-{}", uuid::Uuid::new_v4());
        let t = store.init_tenant(&name, "admin").await.unwrap();
        assert!(!store.module_active(t.tenant, "devmand").await.unwrap());
        let s = store
            .switch_to_development(i3cm_store::development::SwitchBy::Cli { user: "test" }, t.tenant, true, Some(&name))
            .await
            .unwrap();
        assert!(!s.unchanged && s.development_since.is_some(), "{s:?}");
        assert!(!s.warnings.iter().any(|w| w.contains("module sync failed")), "{s:?}");
        assert!(store.module_active(t.tenant, "devmand").await.unwrap());
        let c = store.client().await.unwrap();
        assert!(c.query_opt("SELECT 1 FROM profile WHERE tenant_id=$1 AND name='devmand:reader'", &[&t.tenant]).await.unwrap().is_some());
        assert!(c.query_opt("SELECT 1 FROM module_room WHERE tenant_id=$1 AND name='devmand'", &[&t.tenant]).await.unwrap().is_some());
        let ctx = store.ctx(t.tenant, t.admin_account).await.unwrap();
        assert!(ctx.development && !ctx.inactive.contains("devmand"), "{:?}", ctx.inactive);
    });
}

/// Aspects of a module appear only once it is active (mail from `i3cm-mail` next to the kernel
/// checkout); skipped when the module checkouts are not present.
#[test]
fn aspects_of_inactive_modules_are_hidden() {
    let dms = root().join("../../i3cm-dms/product");
    let mail = root().join("../../i3cm-mail/product");
    if !mail.join("i3cm/module.ts").exists() || !dms.join("i3cm/module.ts").exists() {
        eprintln!("skipped: module checkouts not present");
        return;
    }
    rt().block_on(async {
        let cat = std::env::temp_dir().join(format!("i3cm-mail-test-{}.json", std::process::id()));
        let st = Command::new("node")
            .arg(root().join("tools/typecat/typecat.mjs"))
            .arg(root().join("types"))
            .args(["--module"])
            .arg(&dms)
            .args(["--module"])
            .arg(&mail)
            .arg("--out")
            .arg(&cat)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        let store = Store::connect(&db_named("mail_test"), i3cm_server::load_catalog(&cat).unwrap(), 8).await.unwrap();
        let init = store.init_tenant(&format!("mail-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let (addr, _t) = serve_with(store.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let names = || async {
            let v: Value =
                http.get(format!("http://{addr}/v1/aspects")).bearer_auth(&init.token).send().await.unwrap().json().await.unwrap();
            v.as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert!(!names().await.iter().any(|n| n.starts_with("mail:")), "mail is not active yet");
        let r = http.get(format!("http://{addr}/v1/aspects/mail:mailbox/children")).bearer_auth(&init.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404);
        let r = http.post(format!("http://{addr}/v1/modules/mail/activate")).bearer_auth(&init.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
        assert!(names().await.iter().any(|n| n == "mail:mailbox"));
    });
}

/// A catalog with the example module made mandatory, optionally changed by `edit`.
fn example_catalog_variant(tag: &str, edit: impl Fn(&mut Value)) -> PathBuf {
    let (model, _) = example();
    let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
    let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
    ex["mandatory"] = json!(true);
    edit(ex);
    let p = model.with_file_name(format!("catalog-{tag}.json"));
    std::fs::write(&p, cat.to_string()).unwrap();
    p
}

/// The dry run of an installation reports per tenant the sync the next start would run with the
/// new catalog (here a new version of a mandatory module: a profile gone, one changed, one and a
/// carrier new), the profile no longer defined under `withdraws`; nothing of it is kept, and the
/// real sync afterwards does what the dry run said.
#[test]
fn a_dry_run_of_an_installation_reports_the_sync_and_keeps_nothing() {
    rt().block_on(async {
        let url = db_named("install_dry_run");
        let v1 = example_catalog_variant("dry-v1", |_| {});
        let store = Store::connect(&url, i3cm_server::load_catalog(&v1).unwrap(), 8).await.unwrap();
        let init = store.init_tenant(&format!("dry-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let v2 = example_catalog_variant("dry-v2", |ex| {
            let profiles = ex["profiles"].as_array_mut().unwrap();
            profiles.retain(|p| p["name"] != "example:roomReader");
            let writer = profiles.iter_mut().find(|p| p["name"] == "example:writer").unwrap();
            writer["rights"][0]["art"] = json!(["read", "write", "delete"]);
            profiles.push(json!({"name": "example:auditor", "rights": [{"sign": "+", "art": ["read"], "types": ["example:Note"], "room": "example"}]}));
            ex["carriers"].as_array_mut().unwrap().push(json!({"name": "example:helper", "profiles": ["example:auditor"]}));
        });
        let c = store.client().await.unwrap();
        let (cref, tenant) = (&c, init.tenant);
        let state = move || async move {
            let mut out = vec![];
            for q in [
                "SELECT string_agg(name, ',' ORDER BY name) FROM profile WHERE tenant_id=$1",
                "SELECT string_agg(profile || idx || array_to_string(arts, '+'), ',' ORDER BY profile, idx) FROM profile_right WHERE tenant_id=$1",
                "SELECT string_agg(name, ',' ORDER BY name) FROM module_carrier WHERE tenant_id=$1",
                "SELECT count(*)::text FROM object WHERE tenant_id=$1",
                "SELECT coalesce(max(seq), 0)::text FROM tenant_clock WHERE tenant_id=$1",
                "SELECT count(*)::text FROM txn WHERE tenant_id=$1",
                "SELECT coalesce(string_agg(state || complete::text, ','), '') FROM tenant_sync WHERE tenant_id=$1",
            ] {
                out.push(cref.query_one(q, &[&tenant]).await.unwrap().get::<_, Option<String>>(0).unwrap_or_default());
            }
            out
        };
        let before = state().await;
        let tenants = store.install_dry_run(i3cm_server::load_catalog(&v2).unwrap(), "example").await.unwrap();
        let t = tenants.iter().find(|t| t["tenant"] == json!(init.tenant)).unwrap_or_else(|| panic!("{tenants:?}"));
        let r = &t["report"];
        let changes: Vec<&str> = r["changes"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        for want in ["example: profile example:auditor created", "example: profile example:writer updated", "example: carrier example:helper created"] {
            assert!(changes.contains(&want), "{r}");
        }
        assert_eq!(
            r["withdraws"],
            json!([{"id": "profiles.retired", "params": {"module": "example", "profile": "example:roomReader"},
                "description": "example: profile example:roomReader is no longer defined by the module (kept)"}]),
            "{r}"
        );
        // named once: under withdraws, not again among the warnings
        assert!(!r["warnings"].to_string().contains("roomReader"), "{r}");
        assert_eq!(state().await, before, "the dry run kept nothing");
        // the module unknown to the catalog: refused
        let e = store.install_dry_run(i3cm_server::load_catalog(&v2).unwrap(), "nothing").await.unwrap_err();
        assert_eq!(e.error_id, "module.not_installed");
        // the real sync with the new catalog does what the dry run said
        let store2 = Store::connect(&url, i3cm_server::load_catalog(&v2).unwrap(), 4).await.unwrap();
        let s = store2.sync_modules(init.tenant).await.unwrap();
        for want in ["example: profile example:auditor created", "example: profile example:writer updated", "example: carrier example:helper created"] {
            assert!(s.changes.iter().any(|c| c == want), "{s:?}");
        }
        assert_eq!(s.report()["withdraws"], r["withdraws"], "{s:?}");
        assert_ne!(state().await, before);
    });
}

#[test]
fn new_tenants_get_profiles_and_carriers_of_mandatory_modules_and_updates_are_synced() {
    rt().block_on(async {
        let (_, dir) = example();
        let url = db_named("sync_test");
        // a mandatory module with a carrier: a new tenant has its profiles and its carrier
        let v1 = example_catalog_variant("mand-v1", |_| {});
        let store = Store::connect(&url, i3cm_server::load_catalog(&v1).unwrap(), 8).await.unwrap();
        let init = store.init_tenant(&format!("sync-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let c = store.client().await.unwrap();
        let profiles: Vec<String> = c
            .query("SELECT name FROM profile WHERE tenant_id=$1 AND name LIKE 'example:%' ORDER BY name", &[&init.tenant])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(
            profiles,
            [
                "example:configurator",
                "example:deskAdmin",
                "example:deskReader",
                "example:failures",
                "example:roomReader",
                "example:usherAdmin",
                "example:writer"
            ]
            .map(String::from)
            .to_vec()
        );
        let sys = store.module_carrier(init.tenant, "example", "example:system").await.expect("carrier of the mandatory module");
        assert!(store.module_active(init.tenant, "example").await.unwrap());
        assert!(init.warnings.iter().any(|w| w == "example: activate hooks wait for a server with module code"), "{:?}", init.warnings);
        assert!(!store.module_active(init.tenant, "fibu").await.unwrap(), "an optional module is not active in a new tenant");
        let rt = i3cm_server::runtime(&store, dir).unwrap();
        let (addr, _t) = serve_with(store.clone(), Some(rt), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let stamp = || reqwest::Client::new().post(format!("http://{addr}/v1/modules/example/ops/stamp")).bearer_auth(&init.token).json(&json!({"title": "x"})).send();
        // the tenant was created without module code: until its lifecycle hooks ran, the module
        // answers module.upgrade_pending
        let r = stamp().await.unwrap();
        assert_eq!(r.status().as_u16(), 409);
        // the hooks run at the first sync with module code, then there is nothing to do
        let s = store.sync_modules(init.tenant).await.unwrap();
        // the version is recorded in the module's object as well
        assert_eq!(s.changes, vec!["example: version 1.1.0 recorded".to_string(), "example: module records written".to_string()], "{s:?}");
        let s = store.sync_modules(init.tenant).await.unwrap();
        assert!(s.changes.is_empty() && s.warnings.is_empty(), "{s:?}");
        // an operation that impersonates the carrier runs without any activation
        let r = stamp().await.unwrap();
        let code = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["as"].as_str().unwrap(), sys.to_string());

        // a new version: one profile more, one less, changed rights, a second carrier
        let v2 = example_catalog_variant("mand-v2", |ex| {
            let profiles = ex["profiles"].as_array_mut().unwrap();
            profiles.retain(|p| p["name"] != "example:roomReader");
            profiles[0]["rights"][0]["art"] = json!(["read", "write"]);
            profiles.push(json!({"name": "example:auditor", "rights": [{"sign": "+", "art": ["read"], "types": ["example:Note"], "room": "example"}]}));
            ex["carriers"].as_array_mut().unwrap().push(json!({"name": "example:helper", "profiles": ["example:auditor"]}));
        });
        let store2 = Store::connect(&url, i3cm_server::load_catalog(&v2).unwrap(), 4).await.unwrap();
        let s = store2.sync_modules(init.tenant).await.unwrap();
        assert!(s.changes.contains(&"example: profile example:auditor created".to_string()), "{s:?}");
        assert!(s.changes.contains(&"example: profile example:writer updated".to_string()), "{s:?}");
        assert!(s.changes.contains(&"example: carrier example:helper created".to_string()), "{s:?}");
        assert_eq!(s.warnings, vec!["example: profile example:roomReader is no longer defined by the module (kept)".to_string()]);
        let arts: Vec<String> = c.query_one("SELECT arts FROM profile_right WHERE tenant_id=$1 AND profile='example:writer' AND idx=0", &[&init.tenant]).await.unwrap().get(0);
        assert_eq!(arts, vec!["read".to_string(), "write".to_string()]);
        let helper = store2.module_carrier(init.tenant, "example", "example:helper").await.unwrap();
        let n: i64 = c
            .query_one("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile='example:auditor' AND profile_rooms", &[&init.tenant, &helper])
            .await
            .unwrap()
            .get(0);
        assert_eq!(n, 1);
        // and once at the module's park room, where its rights act as well
        let n: i64 = c
            .query_one(
                "SELECT count(*) FROM room_grant g JOIN module_room r ON r.tenant_id=g.tenant_id AND r.room_id=g.room_id AND r.name='example:park' \
                 WHERE g.tenant_id=$1 AND g.holder=$2 AND g.profile='example:auditor' AND NOT g.profile_rooms",
                &[&init.tenant, &helper],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(n, 1);
        // idempotent
        let s = store2.sync_modules(init.tenant).await.unwrap();
        assert!(s.changes.is_empty(), "{s:?}");
        assert_eq!(s.warnings.len(), 1);
        // two containers starting at once with a third version: one creates the carrier, neither fails
        let v3 = example_catalog_variant("mand-v3", |ex| {
            ex["carriers"].as_array_mut().unwrap().push(json!({"name": "example:third", "profiles": ["example:writer"]}));
        });
        let a = Store::connect(&url, i3cm_server::load_catalog(&v3).unwrap(), 4).await.unwrap();
        let b = Store::connect(&url, i3cm_server::load_catalog(&v3).unwrap(), 4).await.unwrap();
        let (ra, rb) = tokio::join!(a.sync_modules_all(), b.sync_modules_all());
        let created = [ra.unwrap(), rb.unwrap()]
            .iter()
            .flatten()
            .filter(|s| s.tenant == init.tenant)
            .flat_map(|s| s.changes.clone())
            .filter(|c| c == "example: carrier example:third created")
            .count();
        assert_eq!(created, 1);
    });
}

/// A module that a new catalog makes mandatory is activated by the module sync in every existing
/// tenant, with the modules it requires: their rooms and profiles are written and the module's
/// `activate` hooks run. While the start's sync runs, the server takes requests,
/// `GET /health?format=json` names it with tenants done, waiting and failed (plain `GET /health`
/// stays `ok`), and a tenant not yet synced answers `503 tenant.syncing`; a tenant in which the
/// activation of a required module fails holds up no other and holds the mandatory module too,
/// until a later sync succeeds.
#[test]
fn a_module_made_mandatory_is_activated_in_existing_tenants_with_what_it_requires() {
    rt().block_on(async {
        let (model, dir) = example();
        let url = db_named("newmand_test");
        // before: example and fibu are optional, two tenants have neither
        let before = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap();
        let a = before.init_tenant(&format!("nm-a-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let b = before.init_tenant(&format!("nm-b-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        for t in [a.tenant, b.tenant] {
            for m in ["example", "fibu"] {
                assert!(!before.module_active(t, m).await.unwrap(), "{m}");
            }
        }
        // in b, writing the profiles of fibu fails (a CHECK violation raised by a trigger)
        let c = before.client().await.unwrap();
        c.batch_execute(&format!(
            "CREATE OR REPLACE FUNCTION test_refuse_fibu() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN IF NEW.tenant_id = '{}' AND NEW.name LIKE 'fibu:%' THEN RAISE EXCEPTION 'refused by a test' USING ERRCODE = '23514'; END IF;
               RETURN NEW; END $$;
             DROP TRIGGER IF EXISTS test_refuse_fibu ON profile;
             CREATE TRIGGER test_refuse_fibu BEFORE INSERT ON profile FOR EACH ROW EXECUTE FUNCTION test_refuse_fibu();",
            b.tenant
        ))
        .await
        .unwrap();
        // after: example is mandatory and requires fibu, which stays optional itself
        let after_cat = example_catalog_variant("newmand", |ex| ex["requires"] = json!(["base", "fibu"]));
        let after = Store::connect(&url, i3cm_server::load_catalog(&after_cat).unwrap(), 16).await.unwrap();
        assert_eq!(after.model.catalog.modules.iter().find(|m| m.name == "fibu").unwrap().mandatory, i3cm_core::catalog::Mandatory::No);
        let rt2 = i3cm_server::runtime(&after, dir).unwrap();
        let (addr, _t) = serve_with(after.clone(), Some(rt2), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let health = || {
            let http = http.clone();
            async move { http.get(format!("http://{addr}/health?format=json")).send().await.unwrap().json::<Value>().await.unwrap() }
        };
        let plain = || {
            let http = http.clone();
            async move { http.get(format!("http://{addr}/health")).send().await.unwrap().text().await.unwrap() }
        };
        assert_eq!(health().await, json!({"status": "ok", "failed": 0}));
        // the start's sync of all tenants; a's sync waits for its lock
        let hold = after.client().await.unwrap();
        hold.execute("SELECT pg_advisory_lock(hashtextextended('i3cm-sync:' || ($1::uuid)::text, 0))", &[&a.tenant]).await.unwrap();
        let pass = tokio::spawn({
            let s = after.clone();
            async move { s.sync_modules_all_with(false).await }
        });
        let want = json!({"status": "ok", "failed": 1, "syncing": {"done": 0, "waiting": 1, "failed": 1}});
        let mut seen = Value::Null;
        for _ in 0..300 {
            seen = health().await;
            if seen == want {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(seen, want, "b failed (fibu held), a still waits");
        assert_eq!(plain().await, "ok", "the plain answer stays as it was");
        // a is not synced yet: it answers 503 while the server takes requests
        let r = http.get(format!("http://{addr}/v1/types/example:Note/objects")).bearer_auth(&a.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 503);
        assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "tenant.syncing");
        hold.execute("SELECT pg_advisory_unlock_all()", &[]).await.unwrap();
        let all = pass.await.unwrap().unwrap();
        assert_eq!(health().await, json!({"status": "ok", "failed": 1}), "the pass is over, b still holds modules");
        // a: example and fibu are active, set up, and example's activate hook ran
        let sa = all.iter().find(|s| s.tenant == a.tenant).unwrap_or_else(|| panic!("{all:?}"));
        assert!(sa.failed.is_empty(), "{sa:?}");
        assert!(sa.changes.iter().any(|c| c.starts_with("fibu: profile fibu:")), "{sa:?}");
        assert!(sa.changes.contains(&"example: version 1.1.0 recorded".to_string()), "{sa:?}");
        for m in ["example", "fibu"] {
            assert!(after.module_active(a.tenant, m).await.unwrap(), "{m}");
        }
        let r = http.get(format!("http://{addr}/v1/types/example:Note/objects")).bearer_auth(&a.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        // b: fibu failed and is held; example, which requires it, is held too and not set up; b is open
        let sb = all.iter().find(|s| s.tenant == b.tenant).unwrap_or_else(|| panic!("{all:?}"));
        assert!(sb.failed.iter().any(|e| e.params.get("module") == Some(&json!("fibu")) && e.params.get("sqlstate") == Some(&json!("23514"))), "{sb:?}");
        assert!(
            sb.failed.iter().any(|e| e.error_id == "module.requirement_held" && e.params.get("module") == Some(&json!("example")) && e.params.get("requires") == Some(&json!("fibu"))),
            "{sb:?}"
        );
        assert!(!sb.changes.iter().any(|c| c.starts_with("example:")), "{sb:?}");
        assert!(after.tenant_synced(b.tenant).await.unwrap(), "b opens with fibu and example held");
        let held: Vec<String> = c.query("SELECT module FROM module_held WHERE tenant_id=$1 ORDER BY module", &[&b.tenant]).await.unwrap().iter().map(|r| r.get(0)).collect();
        assert_eq!(held, ["example", "fibu"]);
        c.batch_execute("DROP TRIGGER test_refuse_fibu ON profile; DROP FUNCTION test_refuse_fibu();").await.unwrap();
        // once fibu can be set up, a later sync of b sets up both and /health counts no failure
        let sb = after.sync_modules(b.tenant).await.unwrap();
        assert!(sb.failed.is_empty(), "{sb:?}");
        assert!(sb.changes.contains(&"example: version 1.1.0 recorded".to_string()), "{sb:?}");
        let held: i64 = c.query_one("SELECT count(*) FROM module_held WHERE tenant_id=$1", &[&b.tenant]).await.unwrap().get(0);
        assert_eq!(held, 0);
        assert_eq!(health().await, json!({"status": "ok", "failed": 0}));
        // a new tenant has both from the start
        let n = after.init_tenant(&format!("nm-n-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        for m in ["example", "fibu"] {
            assert!(after.module_active(n.tenant, m).await.unwrap(), "{m}");
        }
        let fibu_profiles: i64 = c.query_one("SELECT count(*) FROM profile WHERE tenant_id=$1 AND name LIKE 'fibu:%'", &[&n.tenant]).await.unwrap().get(0);
        assert!(fibu_profiles > 0);
        // fibu stays with example: activating it by hand finds it active
        let r = http.post(format!("http://{addr}/v1/modules/fibu/activate")).bearer_auth(&n.token).json(&json!({})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 409);
        assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "module.active");
    });
}

#[test]
fn hooks_run_on_every_write_path_not_only_orders() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        // the single-operation shortcut PATCH /v1/objects/{id} runs the after hook as an order does
        let (code, v) = e.post("/v1/objects", json!({"types": {"example:Note": {"title": "patched", "status": "open"}}})).await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["new"].as_str().unwrap().to_string();
        let r = e
            .http
            .patch(format!("{}/v1/objects/{id}", e.base))
            .bearer_auth(&e.token)
            .json(&json!({"types": {"example:Note": {"status": "done"}}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
        let (_, note) = e.get(&format!("/v1/objects/{id}")).await;
        assert!(note["parts"][0]["attributes"]["doneAt"].is_string(), "{note}");
        assert!(e.notes().await.iter().any(|n| n == "log: patched done"));
        // a failing after hook rolls the shortcut back as well
        let (_, v) = e.post("/v1/objects", json!({"types": {"example:Note": {"title": "will fail", "status": "open"}}})).await;
        let fid = v["created"]["new"].as_str().unwrap().to_string();
        let r = e
            .http
            .patch(format!("{}/v1/objects/{fid}", e.base))
            .bearer_auth(&e.token)
            .json(&json!({"types": {"example:Note": {"status": "done"}}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 400);
        let (_, note) = e.get(&format!("/v1/objects/{fid}")).await;
        assert_eq!(note["parts"][0]["attributes"]["status"], "open", "rolled back");
    });
}

#[test]
fn filter_hooks_fire_on_enter_and_leave_and_content_hooks_on_every_write_path() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let count = |notes: &[String], what: &str, id: &str| notes.iter().filter(|n| *n == &format!("{what} {id}")).count();
        let create = |title: &str, status: &str| json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": title, "status": status}}}]});
        // created inside the filter: enter; created outside: nothing
        let (code, v) = e.post("/v1/orders", create("born done", "done")).await;
        assert_eq!(code, 200, "{v}");
        let born = v["created"]["n"].as_str().unwrap().to_string();
        let (_, v) = e.post("/v1/orders", create("plain", "open")).await;
        let id = v["created"]["n"].as_str().unwrap().to_string();
        let notes = e.notes().await;
        assert_eq!(count(&notes, "enter", &born), 1, "{notes:?}");
        assert_eq!(count(&notes, "enter", &id), 0, "{notes:?}");
        let upd = |id: &str, attrs: Value| json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": attrs}}]});
        // open -> done: enter exactly once (the after hook writing doneAt keeps it inside)
        let (code, v) = e.post("/v1/orders", upd(&id, json!({"status": "done"}))).await;
        assert_eq!(code, 200, "{v}");
        // a change inside the filter: nothing
        let (code, v) = e.post("/v1/orders", upd(&id, json!({"author": "x"}))).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert_eq!((count(&notes, "enter", &id), count(&notes, "leave", &id)), (1, 0), "{notes:?}");
        // done -> open: leave
        let (code, v) = e.post("/v1/orders", upd(&id, json!({"status": "open"}))).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(count(&e.notes().await, "leave", &id), 1);
        // out and back in within one order: no transition (state at first touch against the end)
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "update", "id": born, "types": {"example:Note": {"status": "open"}}},
            {"op": "update", "id": born, "types": {"example:Note": {"status": "done"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert_eq!((count(&notes, "enter", &born), count(&notes, "leave", &born)), (1, 0), "{notes:?}");
        // created inside the filter and deleted in the same order: neither enter nor leave
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "n", "types": {"example:Note": {"title": "brief", "status": "done"}}},
            {"op": "delete", "id": "n"}]})).await;
        assert_eq!(code, 200, "{v}");
        let brief = v["created"]["n"].as_str().unwrap().to_string();
        let notes = e.notes().await;
        assert_eq!((count(&notes, "enter", &brief), count(&notes, "leave", &brief)), (0, 0), "{notes:?}");
        // deleting an object inside the filter: leave
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": born}]})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert_eq!(count(&notes, "leave", &born), 1, "{notes:?}");

        // content and text hooks: order, PUT .../content, PUT .../texts, the tools (FUSE path)
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "doc"}}},
            {"op": "content", "id": "d", "mediaType": "text/plain", "filename": "a.txt", "base64": "YQ=="}]})).await;
        assert_eq!(code, 200, "{v}");
        let doc = v["created"]["d"].as_str().unwrap().to_string();
        assert_eq!(count(&e.notes().await, "content", &doc), 1, "content written in the creating order");
        let r = e.http.put(format!("{}/v1/objects/{doc}/content", e.base)).bearer_auth(&e.token).header("Content-Type", "Text/Plain; charset=UTF-8").body("b").send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
        assert_eq!(count(&e.notes().await, "content", &doc), 2, "PUT .../content runs the hook");
        let (_, obj) = e.get(&format!("/v1/objects/{doc}")).await;
        assert_eq!(obj["content"]["mediaType"], "text/plain", "media type stored normalized: {obj}");
        let put_text = |tt: &str, body: &str| e.http.put(format!("{}/v1/objects/{doc}/texts/{tt}", e.base)).bearer_auth(&e.token).body(body.to_string()).send();
        assert_eq!(put_text("example:summary", "sum").await.unwrap().status().as_u16(), 200);
        assert_eq!(put_text("example:remark", "rem").await.unwrap().status().as_u16(), 200);
        assert_eq!(count(&e.notes().await, "summary", &doc), 1, "only the hooked text type");
        let (code, v) = e.post("/v1/tools/exec", json!({"cwd": "/", "argv": ["ls", format!("/_id/{doc}")]})).await;
        assert_eq!(code, 200, "{v}");
        let listing = v.to_string();
        let file = ["summary.txt", "summary"].into_iter().find(|f| listing.contains(f)).unwrap_or("summary.txt");
        let (code, v) = e.post("/v1/tools/exec", json!({"cwd": "/", "argv": ["sed", "-i", "s/sum/SUM/", format!("/_id/{doc}/{file}")]})).await;
        assert_eq!(code, 200, "{v} {listing}");
        assert_eq!(count(&e.notes().await, "summary", &doc), 2, "writing through the tools runs the hook: {listing}");
    });
}

/// A type of another module attached to an object brings an end named like one of the
/// module's own (`children`): module code still reads its own end, over HTTP the name is
/// ambiguous (`referencesAmbiguous`, `GET …/ends/{end}` 400 `path.ambiguous`), never silently one.
#[test]
fn a_foreign_end_of_the_same_name_does_not_hide_the_modules_own() {
    rt().block_on(async {
        let (model, _) = example();
        let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
        cat["modules"].as_array_mut().unwrap().push(json!({"name": "clash", "requires": ["base", "example"], "rooms": [],
            "profiles": [{"name": "clash:labelReader", "rights": [{"sign": "+", "art": ["read"], "types": ["clash:Label"], "room": "root"}]}],
            "i18n": {}, "mandatory": true}));
        cat["types"].as_array_mut().unwrap().push(json!({"name": "clash:Tag", "ns": "clash", "local": "Tag", "abstract": false,
            "extends": null, "attributes": [], "requires": {"mode": "any", "types": ["example:Note"]}, "imprintsOn": [],
            "brings": [], "content": null, "textTypes": []}));
        cat["types"].as_array_mut().unwrap().push(json!({"name": "clash:Label", "ns": "clash", "local": "Label", "abstract": false,
            "extends": null, "attributes": [], "requires": {"mode": "any", "types": []}, "imprintsOn": [],
            "brings": [], "content": null, "textTypes": []}));
        cat["references"].as_array_mut().unwrap().push(json!({"name": "clash:Tag.children",
            "holder": {"type": "clash:Tag", "end": "children", "min": 0, "max": null},
            "target": {"type": "example:Note", "end": "clashTags", "min": 0, "max": null}, "partOf": false, "ordered": false}));
        let p = model.with_file_name("catalog-end-clash.json");
        std::fs::write(&p, cat.to_string()).unwrap();
        // `clash` is mandatory and requires `example`: both are active
        let e = Env::with_catalog(&p, &db_named("end_clash")).await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "p", "types": {"example:Note": {"title": "parent"}, "clash:Tag": {}}},
                    {"op": "create", "ref": "c", "types": {"example:Note": {"title": "child"}}},
                    {"op": "create", "ref": "f", "types": {"example:Note": {"title": "foreign"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"},
                    {"op": "link", "reference": "clash:Tag.children", "from": "p", "to": "f"}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (p, c) = (v["created"]["p"].as_str().unwrap().to_string(), v["created"]["c"].as_str().unwrap().to_string());
        let f = v["created"]["f"].as_str().unwrap().to_string();
        // module code: its own end, from get and from ends
        let (code, v) = e.op("refs", json!({"id": p})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["references"]["children"], json!([c]), "{v}");
        assert_eq!(v["children"], json!([c]), "{v}");
        // HTTP: the name is ambiguous at this object, and the answer says so
        let (code, v) = e.post("/v1/objects/batch", json!({"ids": [p], "references": true})).await;
        assert_eq!(code, 200, "{v}");
        let o = &v["objects"][0];
        assert_eq!(o["referencesAmbiguous"], json!(["children"]), "{o}");
        assert!(o["references"].get("children").is_none(), "{o}");
        let (code, v) = e.get(&format!("/v1/objects/{p}/ends/children")).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("path.ambiguous")), "{v}");
        // writing names the reference, as before
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "unlink", "id": p, "end": "children"}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("path.ambiguous")), "{v}");
        // where the name is not ambiguous, nothing changes
        let (code, v) = e.get(&format!("/v1/objects/{c}/ends/parent")).await;
        assert_eq!(code, 200, "{v}");
        // module code writes the end it reads by that name: its own; the foreign link stays
        let (code, v) = e.op("orderRaw", json!({"order": [{"op": "unlink", "id": p, "end": "children"}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.get(&format!("/v1/objects/{c}/ends/parent")).await;
        assert_eq!((code, v.as_array().map(Vec::len)), (200, Some(0)), "{v}");
        let (code, v) = e.op("refs", json!({"id": p})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v["references"].get("children").is_none(), "{v}");
        let (code, v) = e.get(&format!("/v1/objects/{f}/ends/clashTags")).await;
        assert_eq!((code, v.as_array().map(Vec::len)), (200, Some(1)), "{v}");
        // a reader of neither type that declares the end learns nothing of them: no name listed
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "q", "types": {"example:Note": {"title": "q"}, "clash:Tag": {}, "clash:Label": {}}},
                    {"op": "create", "ref": "u", "types": {"base:Person": {"lastName": "U"}, "base:PersonAccount": {"login": "u"}}}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (q, u) = (v["created"]["q"].as_str().unwrap().to_string(), v["created"]["u"].as_str().unwrap().to_string());
        let (code, v) = e.post("/v1/assignments", json!({"profile": "clash:labelReader", "carrier": u})).await;
        assert_eq!(code, 200, "{v}");
        let (code, t) = e.post("/v1/tokens", json!({"account": u, "label": "test", "ttl": 1})).await;
        assert_eq!(code, 200, "{t}");
        let batch = |token: String| {
            let r = e.http.post(format!("{}/v1/objects/batch", e.base)).bearer_auth(token).json(&json!({"ids": [q], "references": true}));
            async move { r.send().await.unwrap().json::<Value>().await.unwrap() }
        };
        let v = batch(t["token"].as_str().unwrap().to_string()).await;
        let o = &v["objects"][0];
        assert_eq!(o["id"], json!(q), "{v}");
        assert!(o.get("referencesAmbiguous").is_none(), "{o}");
        let v = batch(e.token.clone()).await;
        assert_eq!(v["objects"][0]["referencesAmbiguous"], json!(["children"]), "{v}");
    });
}

/// Hooks of a module not active in the tenant do not run there; parts deleted with their whole
/// leave the filters they were in.
#[test]
fn hooks_of_inactive_modules_stay_silent_and_parts_deleted_with_their_whole_leave() {
    rt().block_on(async {
        let (model, _) = example();
        let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
        for r in cat["references"].as_array_mut().unwrap() {
            if r["name"] == "example:Note.parent" {
                r["partOf"] = json!(true);
            }
        }
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        ex["hooks"].as_array_mut().unwrap().push(json!({"type": "base:Person", "on": "create", "phase": "after", "op": "onEnter"}));
        let p = model.with_file_name("catalog-inactive-parts.json");
        std::fs::write(&p, cat.to_string()).unwrap();
        let e = Env::with_catalog(&p, &db_named("inactive_parts")).await;
        let person = json!({"ops": [{"op": "create", "ref": "p", "types": {"base:Person": {"firstName": "A", "lastName": "B"}}}]});
        // not active: the hook on a shared type does not run (it would fail writing its note)
        let (code, v) = e.post("/v1/orders", person.clone()).await;
        assert_eq!(code, 200, "{v}");
        e.activate().await;
        let (code, v) = e.post("/v1/orders", person).await;
        assert_eq!(code, 200, "{v}");
        let pid = v["created"]["p"].as_str().unwrap().to_string();
        let notes = e.notes().await;
        assert!(notes.contains(&format!("enter {pid}")), "active: the hook runs {notes:?}");
        // a part inside the filter, deleted with its whole: leave
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "w", "types": {"example:Note": {"title": "whole", "status": "open"}}},
            {"op": "create", "ref": "c", "types": {"example:Note": {"title": "part", "status": "done"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "w"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (w, c) = (v["created"]["w"].as_str().unwrap().to_string(), v["created"]["c"].as_str().unwrap().to_string());
        assert!(e.notes().await.contains(&format!("enter {c}")));
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": w}]})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&format!("leave {c}")), "the part left with its whole: {notes:?}");
    });
}

#[test]
fn hooks_refuse_filters_with_me_time_or_paths_at_load() {
    for (tag, wher) in [("now", "due < now()"), ("path", "parent.status = 'done'"), ("me", "parent = %me")] {
        let p = example_catalog_variant(&format!("unbindable-{tag}"), |ex| {
            ex["filters"] = json!([{ "name": "example:done", "type": "example:Note", "where": wher }, { "name": "example:stampMe", "type": "example:Note", "where": "title = 'stamp me'" }]);
        });
        let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(e.contains("filter.not_bindable"), "{tag}: {e}");
    }
    // the same filters are fine where no hook binds them (views, profiles)
    let p = example_catalog_variant("unbound-now", |ex| {
        ex["filters"] = json!([{ "name": "example:done", "type": "example:Note", "where": "status = 'done'" }, { "name": "example:late", "type": "example:Note", "where": "due < now()" }, { "name": "example:stampMe", "type": "example:Note", "where": "title = 'stamp me'" }]);
    });
    assert!(i3cm_server::load_catalog(&p).is_ok());
    // a hook on a text its type cannot carry, a filter of a module not required
    let p = example_catalog_variant("hook-wrong-text", |ex| {
        ex["hooks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "example:Note", "on": "text", "phase": "after", "textType": "example:summary", "op": "onSummary"}));
    });
    let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("text.wrong_type"), "{e}");
    let (model, _) = example();
    let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
    for m in cat["modules"].as_array_mut().unwrap() {
        if m["name"] == "fibu" {
            m["filters"] = json!([{ "name": "fibu:named", "type": "base:Person", "where": "lastName = 'x'" }]);
        }
        if m["name"] == "example" {
            m["hooks"].as_array_mut().unwrap().push(json!({"filter": "@fibu:named", "on": "enter", "phase": "after", "op": "onEnter"}));
        }
    }
    let p = model.with_file_name("catalog-hook-foreign-filter.json");
    std::fs::write(&p, cat.to_string()).unwrap();
    let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("filter.not_required"), "{e}");
}

/// Module code reads content, texts and uploads by handle, hands bytes over as a new upload that
/// the same order assigns, and names a room of its module by name; more than 16 MiB is refused.
#[test]
fn module_code_reads_and_writes_bytes_and_names_its_rooms() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "src"}}},
            {"op": "content", "id": "d", "mediaType": "text/plain", "filename": "a.txt", "base64": "YWJj"},
            {"op": "text", "id": "d", "textType": "example:summary", "content": "short"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let doc = v["created"]["d"].as_str().unwrap().to_string();
        let (code, v) = e.op("files", json!({"doc": doc})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((v["size"].as_u64(), v["back"].as_u64(), v["summary"].as_str()), (Some(3), Some(8), Some("short")), "{v}");
        let example_room = v["rooms"]["example"].as_str().unwrap().to_string();
        let copy = v["copy"].as_str().unwrap().to_string();
        let r = e.http.get(format!("{}/v1/objects/{copy}/content", e.base)).bearer_auth(&e.token).send().await.unwrap();
        assert_eq!(r.text().await.unwrap(), "copy:abc");
        let (_, obj) = e.get(&format!("/v1/objects/{copy}")).await;
        assert_eq!(obj["room"].as_str(), Some(example_room.as_str()), "created in the room named by the module: {obj}");
        let (code, v) = e.op("tooBig", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.content_too_large")), "{v}");
        // an upload of an order that fails leaves no file behind
        let staging = |data: &std::path::Path| std::fs::read_dir(data.join("staging")).map(|d| d.count()).unwrap_or(0);
        let before = staging(&e.data);
        let (code, _) = e.op("putFail", json!({})).await;
        assert_eq!(code, 400);
        assert_eq!(staging(&e.data), before, "staged file of a failed order removed");
    });
}

/// Events of a named filter: a long poll gets enter and leave, a subscriber that may not read the
/// object gets nothing, the wait is bounded, unqualified names and too long waits are refused, and
/// a Server-Sent Events stream delivers within a second.
#[test]
fn filter_events_reach_subscribers_who_may_read() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let ev = |after: i64, wait: u64| format!("/v1/filters/example:open/events?after={after}&wait={wait}");
        let (code, v) = e.get("/v1/filters/example:open/events").await;
        assert_eq!(code, 200, "{v}");
        let head = v["next"].as_i64().unwrap();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "x", "status": "open"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e.get(&ev(head, 5)).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((v["events"][0]["id"].as_str(), v["events"][0]["kind"].as_str()), (Some(id.as_str()), Some("enter")), "{v}");
        let after_enter = v["next"].as_i64().unwrap();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"status": "done"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, v) = e.get(&ev(after_enter, 5)).await;
        assert_eq!(v["events"][0]["kind"].as_str(), Some("leave"), "{v}");
        // a subscriber without read right sees nothing, but its cursor moves on
        let (pid, ptoken) = {
            let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "p", "types": {"base:Person": {"firstName": "N", "lastName": "R"}, "base:PersonAccount": {"login": "noread"}}}]})).await;
            assert_eq!(code, 200, "{v}");
            let pid = v["created"]["p"].as_str().unwrap().to_string();
            let (code, t) = e.post("/v1/tokens", json!({"account": pid})).await;
            assert_eq!(code, 200, "{t}");
            (pid, t["token"].as_str().unwrap().to_string())
        };
        let _ = pid;
        // a subscriber who may not read the filter's type does not learn of the filter at all
        let r = e.http.get(format!("{}{}", e.base, ev(head, 0))).bearer_auth(&ptoken).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error_id"].as_str(), Some("filter.unknown"), "{v}");
        // the wait is bounded
        let t0 = std::time::Instant::now();
        let (code, v) = e.get(&ev(i64::MAX - 1, 1)).await;
        assert_eq!(code, 200, "{v}");
        // it waits for the asked second and returns long before the longest wait the server
        // allows (60 s); a loaded test machine may add seconds, so the upper bound is generous
        let took = t0.elapsed();
        assert!(took >= std::time::Duration::from_millis(900) && took < std::time::Duration::from_secs(30), "{took:?}");
        let (code, v) = e.get(&ev(head, 61)).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("events.wait_too_long")), "{v}");
        let (code, v) = e.get("/v1/filters/open/events").await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("filter.unknown")), "{v}");
        // Server-Sent Events, resumed from an id
        let resp = e.http.get(format!("{}/v1/filters/example:open/events", e.base)).bearer_auth(&e.token).header("Accept", "text/event-stream").header("Last-Event-ID", head.to_string()).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let mut stream = resp.bytes_stream();
        let mut seen = String::new();
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            use futures_util::StreamExt;
            while let Some(chunk) = stream.next().await {
                seen.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
                if seen.contains("event: enter") && seen.contains(&id) {
                    return true;
                }
            }
            false
        })
        .await;
        assert_eq!(got.ok(), Some(true), "{seen}");
    });
}

/// A stopping server (SIGTERM in a container) ends open event streams and long polls and stops
/// within the grace time, instead of waiting for them.
#[test]
fn a_stopping_server_ends_event_streams_and_long_polls() {
    rt().block_on(async {
        use futures_util::StreamExt;
        let e = Env::new().await;
        e.activate().await;
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (addr, task) =
            i3cm_server::serve_full_until(e.store.clone(), Some(e.rt.clone()), None, "127.0.0.1:0".parse().unwrap(), async move {
                let _ = stopped.await;
            })
            .await
            .unwrap();
        let base = format!("http://{addr}");
        let resp = e
            .http
            .get(format!("{base}/v1/filters/example:open/events"))
            .bearer_auth(&e.token)
            .header("Accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let mut sse = resp.bytes_stream();
        let (code, v) = e.get("/v1/filters/example:open/events").await;
        assert_eq!(code, 200, "{v}");
        let head = v["next"].as_i64().unwrap();
        let poll = {
            let (http, token) = (e.http.clone(), e.token.clone());
            let url = format!("{base}/v1/filters/example:open/events?after={head}&wait=60");
            tokio::spawn(async move {
                let r = http.get(url).bearer_auth(token).send().await.unwrap();
                (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
            })
        };
        // the scheduler starts no pass once the store stops with the server
        let sched = i3cm_server::spawn_scheduler(e.rt.clone(), "stopping-test".into(), std::time::Duration::from_millis(100));
        // both requests are open when the stop comes
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(!poll.is_finished(), "the long poll waits");
        assert!(!sched.is_finished() && !e.store.is_stopping());
        let t0 = std::time::Instant::now();
        stop.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(30), task).await.expect("the server stops").unwrap();
        // the streams ended by the server, not cut off after the grace time
        assert!(t0.elapsed() < i3cm_server::SHUTDOWN_GRACE, "{:?}", t0.elapsed());
        let (code, v) = tokio::time::timeout(std::time::Duration::from_secs(5), poll).await.expect("the long poll answers").unwrap();
        assert_eq!((code, v["events"].clone(), v["next"].is_i64()), (200, json!([]), true), "{v}");
        let end = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(chunk) = sse.next().await {
                if chunk.is_err() {
                    break;
                }
            }
        })
        .await;
        assert!(end.is_ok(), "the event stream ends");
        assert!(e.store.is_stopping());
        tokio::time::timeout(std::time::Duration::from_secs(10), sched).await.expect("the scheduler ends").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), e.store.background_idle()).await.expect("no pass runs");
        assert!(e.store.background_pass().is_none());
        // the server takes no new connection
        assert!(e.http.get(format!("{base}/health")).send().await.is_err());
    });
}

/// Drone accounts: created by an administrator with profiles and a token; they cannot grant; the
/// control panel shows contact, locks and errors; deactivating one frees its locks.
#[test]
fn drone_accounts_hold_locks_but_never_grant() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "w", "status": "open"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, d) = e.post("/v1/drones", json!({"name": "ocr-1", "profiles": ["example:writer"]})).await;
        assert_eq!(code, 200, "{d}");
        let (did, dtoken) = (d["id"].as_str().unwrap().to_string(), d["token"]["token"].as_str().unwrap().to_string());
        let dpost = |path: &str, body: Value| e.http.post(format!("{}{path}", e.base)).bearer_auth(&dtoken).json(&body).send();
        let r = dpost("/v1/locks", json!({"filter": "@example:open", "limit": 5, "ttl": 60})).await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let lock: Value = r.json().await.unwrap();
        assert_eq!(lock["objects"].as_array().map(|a| a.len()), Some(1), "{lock}");
        // never the right to grant, whatever the profile says
        let r = dpost("/v1/assignments", json!({"profile": "example:writer", "carrier": did})).await.unwrap();
        assert_eq!(r.status().as_u16(), 404);
        // also not with the administrator profile (a guardian otherwise): no grant, no assignment
        let (code, d2) = e.post("/v1/drones", json!({"name": "boss", "profiles": ["base:admin"]})).await;
        assert_eq!(code, 200, "{d2}");
        let boss = d2["token"]["token"].as_str().unwrap().to_string();
        let r = e
            .http
            .post(format!("{}/v1/assignments", e.base))
            .bearer_auth(&boss)
            .json(&json!({"profile": "example:writer", "carrier": did}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 404, "a drone with the admin profile cannot grant");
        let r = e.http.post(format!("{}/v1/tokens", e.base)).bearer_auth(&boss).json(&json!({"account": did})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "nor issue tokens for others");
        let r = dpost("/v1/locks", json!({"objects": [uuid::Uuid::new_v4()]})).await.unwrap();
        assert!(r.status().is_client_error(), "a failed request of a drone is noted");
        let (code, list) = e.get("/v1/drones").await;
        assert_eq!(code, 200, "{list}");
        let me = list.as_array().unwrap().iter().find(|x| x["id"] == did.as_str()).unwrap().clone();
        assert_eq!((me["name"].as_str(), me["openLocks"].as_i64()), (Some("ocr-1"), Some(1)), "{me}");
        assert!(me["lastContact"].is_string(), "{me}");
        assert!(!me["errors"].as_array().unwrap().is_empty(), "{me}");
        let r = e.http.get(format!("{}/v1/drones", e.base)).bearer_auth(&dtoken).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "a drone does not see the control panel");
        // deactivating the drone frees its locks; its token stops working
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": did, "types": {"base:Account": {"deactivated": true}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, list) = e.get("/v1/drones").await;
        let me = list.as_array().unwrap().iter().find(|x| x["id"] == did.as_str()).unwrap().clone();
        assert_eq!((me["openLocks"].as_i64(), me["deactivated"].as_bool()), (Some(0), Some(true)), "{me}");
        let r = dpost("/v1/locks", json!({"filter": "@example:open"})).await.unwrap();
        assert_eq!(r.status().as_u16(), 401);
    });
}

/// A paused drone (`paused` in `base:DroneConfig`) fetches no new work: a lock by filter answers
/// empty, the locks it holds stay; unpaused it fetches again.
#[test]
fn paused_drone_fetches_no_new_work() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        for i in 0..2 {
            let (code, v) = e
                .post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": format!("p{i}"), "status": "open"}}}]}))
                .await;
            assert_eq!(code, 200, "{v}");
        }
        let (code, d) = e.post("/v1/drones", json!({"name": "pause-1", "profiles": ["example:writer"]})).await;
        assert_eq!(code, 200, "{d}");
        let (did, dtoken) = (d["id"].as_str().unwrap().to_string(), d["token"]["token"].as_str().unwrap().to_string());
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "attach", "id": did, "type": "base:DroneConfig", "values": {"filters": ["example:open"], "worker": "mdplain"}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let (_, me) = e.get(&format!("/v1/drones/{did}")).await;
        assert_eq!(me["config"]["paused"], json!(false), "not paused by default: {me}");
        let fetch = |limit: u64| {
            e.http.post(format!("{}/v1/locks", e.base)).bearer_auth(&dtoken).json(&json!({"filter": "@example:open", "limit": limit, "ttl": 60})).send()
        };
        let first: Value = fetch(1).await.unwrap().json().await.unwrap();
        assert_eq!(first["objects"].as_array().map(|a| a.len()), Some(1), "{first}");
        let pause = |on: bool| e.post("/v1/orders", json!({"ops": [{"op": "update", "id": did, "types": {"base:DroneConfig": {"paused": on}}}]}));
        let (code, v) = pause(true).await;
        assert_eq!(code, 200, "{v}");
        let r = fetch(5).await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let none: Value = r.json().await.unwrap();
        assert_eq!(none, json!({"lock": null, "mode": "write", "objects": [], "expires": null}), "paused: no new work");
        let held: Value =
            e.http.get(format!("{}/v1/locks", e.base)).bearer_auth(&dtoken).send().await.unwrap().json().await.unwrap();
        assert_eq!(held["locks"][0]["lock"], first["lock"], "the lock it holds stays: {held}");
        let (_, me) = e.get(&format!("/v1/drones/{did}")).await;
        assert_eq!((me["config"]["paused"].as_bool(), me["openLocks"].as_i64()), (Some(true), Some(1)), "{me}");
        let (code, v) = pause(false).await;
        assert_eq!(code, 200, "{v}");
        let again: Value = fetch(5).await.unwrap().json().await.unwrap();
        assert!(again["lock"].is_string() && !again["objects"].as_array().unwrap().is_empty(), "fetches again: {again}");
    });
}

/// Control panel: configuration with named filters and no credentials, queue counted per filter
/// as the drone sees it, state, switching off ends event streams, rotating the token revokes the
/// old one at once, worker view; nothing of it for others than tenant administrators.
#[test]
fn control_panel_counts_queues_switches_and_rotates() {
    // open event streams check again every second in this test (default 30 s)
    i3cm_api::set_event_recheck_secs(1);
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        for i in 0..3 {
            let mut n = json!({"title": format!("q{i}"), "status": "open"});
            if i == 0 {
                n["due"] = json!("2020-01-01T00:00:00Z");
            }
            let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": n}}]})).await;
            assert_eq!(code, 200, "{v}");
        }
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "fertig", "status": "done"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, d) = e.post("/v1/drones", json!({"name": "panel-1", "profiles": ["example:writer"]})).await;
        assert_eq!(code, 200, "{d}");
        let (did, old) = (d["id"].as_str().unwrap().to_string(), d["token"]["token"].as_str().unwrap().to_string());
        // credentials are refused in the free settings, at any depth
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "attach", "id": did, "type": "base:DroneConfig", "values": {"filters": ["example:open", "example:nope"], "worker": "mdplain", "pollSeconds": 600}},
            {"op": "text", "id": did, "textType": "base:settings", "content": "{\"imap\": {\"host\": \"x\", \"Pass-Word\": \"geheim\"}}"}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("droneconfig.secret")), "{v}");
        assert_eq!(v["params"]["key"], "imap.Pass-Word", "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "attach", "id": did, "type": "base:DroneConfig", "values": {"filters": ["example:open", "example:nope"], "worker": "mdplain", "pollSeconds": 600}},
            {"op": "text", "id": did, "textType": "base:settings", "content": "[1]"}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("droneconfig.bad_settings")), "{v}");
        // whole words only: harmless keys that merely contain a word pass
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "attach", "id": did, "type": "base:DroneConfig", "values": {"filters": ["example:open"], "worker": "mdplain"}},
            {"op": "text", "id": did, "textType": "base:settings", "content": "{\"tokenizer\": \"words\", \"cookies_allowed\": false}"}], "dry_run": true})).await;
        assert_eq!(code, 200, "{v}");
        // an update with `values` instead of `types`: the hint shows both forms and the text op
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": did, "values": {"settings": "{}"}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("request.invalid")), "{v}");
        assert!(v["hint"].as_str().is_some_and(|h| h.contains("\"textType\"") && h.contains("\"types\"")), "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "attach", "id": did, "type": "base:DroneConfig", "values": {"filters": ["example:open", "example:nope", "example:late"], "worker": "mdplain", "pollSeconds": 600}},
            {"op": "text", "id": did, "textType": "base:settings", "content": "{\"batch\": 10}"}]})).await;
        assert_eq!(code, 200, "{v}");
        // detail: queue per filter, unknown filter reported, idle before the first contact
        let (code, me) = e.get(&format!("/v1/drones/{did}")).await;
        assert_eq!(code, 200, "{me}");
        assert_eq!(me["queue"][0]["filter"], "example:open", "{me}");
        assert_eq!(me["queue"][0]["open"].as_i64(), Some(3), "only open notes count: {me}");
        assert_eq!(me["queue"][1]["errorId"], "filter.unknown", "{me}");
        // a filter with time works for polling drones, so it is counted too
        assert_eq!(me["queue"][2]["open"].as_i64(), Some(1), "late notes are counted: {me}");
        assert_eq!((me["state"].as_str(), me["idleAfterSeconds"].as_i64()), (Some("idle"), Some(1800)), "{me}");
        assert_eq!(me["config"]["settings"]["batch"], 10, "{me}");
        assert_eq!(me["profiles"], json!(["example:writer"]), "{me}");
        let dget = |tok: &str, path: &str| e.http.get(format!("{}{path}", e.base)).bearer_auth(tok.to_string()).send();
        let r = dget(&old, "/v1/me").await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        // a drone reads its own configuration; others than drones are told so
        let r = dget(&old, "/v1/drones/me").await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let own: Value = r.json().await.unwrap();
        assert_eq!((own["id"].as_str(), own["config"]["worker"].as_str()), (Some(did.as_str()), Some("mdplain")), "{own}");
        let (code, v) = e.get("/v1/drones/me").await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("drone.not_a_drone")), "{v}");
        // a failed request shows up with its hint in the asked language
        let r = e.http.post(format!("{}/v1/locks", e.base)).bearer_auth(&old).json(&json!({"filter": "@example:nope"})).send().await.unwrap();
        assert!(r.status().is_client_error());
        let r = e.http.get(format!("{}/v1/drones/{did}", e.base)).bearer_auth(&e.token).header("Accept-Language", "de").send().await.unwrap();
        let me: Value = r.json().await.unwrap();
        assert_eq!(me["state"], "active", "{me}");
        let err = &me["errors"][0];
        assert!(err["hint"].as_str().is_some_and(|h| !h.is_empty()), "{me}");
        // the worker view names the worker and the drones using it
        let (code, w) = e.get("/v1/workers").await;
        assert_eq!(code, 200, "{w}");
        assert_eq!((w[0]["name"].as_str(), w[0]["drones"][0].as_str()), (Some("mdplain"), Some(did.as_str())), "{w}");
        // others than tenant administrators: not found, also for the drone itself
        for path in [format!("/v1/drones/{did}"), "/v1/workers".to_string(), "/v1/drones".to_string()] {
            let r = dget(&old, &path).await.unwrap();
            assert_eq!(r.status().as_u16(), 404, "{path}");
        }
        for path in ["deactivate", "rotate-token"] {
            let r = e.http.post(format!("{}/v1/drones/{did}/{path}", e.base)).bearer_auth(&old).send().await.unwrap();
            assert_eq!(r.status().as_u16(), 404, "{path}");
        }
        // rotating: the old token is refused at once, the new one works
        let (code, rot) = e.post(&format!("/v1/drones/{did}/rotate-token"), json!({})).await;
        assert_eq!(code, 200, "{rot}");
        let new = rot["token"]["token"].as_str().unwrap().to_string();
        assert_eq!(dget(&old, "/v1/me").await.unwrap().status().as_u16(), 401);
        assert_eq!(dget(&new, "/v1/me").await.unwrap().status().as_u16(), 200);
        // switching off ends an open event stream at its next check
        let resp = e.http.get(format!("{}/v1/filters/example:open/events", e.base)).bearer_auth(&new).header("Accept", "text/event-stream").send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let (code, v) = e.post(&format!("/v1/drones/{did}/deactivate"), json!({})).await;
        assert_eq!((code, v["deactivated"].as_bool(), v["state"].as_str()), (200, Some(true), Some("deactivated")), "{v}");
        let mut stream = resp.bytes_stream();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            use futures_util::StreamExt;
            while let Some(c) = stream.next().await {
                if c.is_err() {
                    break;
                }
            }
        })
        .await;
        assert!(ended.is_ok(), "the stream of a switched-off drone ends");
        let (_, me) = e.get(&format!("/v1/drones/{did}")).await;
        assert_eq!(me["state"], "deactivated", "{me}");
        assert_eq!(dget(&new, "/v1/me").await.unwrap().status().as_u16(), 401);
        let (code, v) = e.post(&format!("/v1/drones/{did}/activate"), json!({})).await;
        assert_eq!(code, 200);
        assert_eq!(v["deactivated"], false, "{v}");
        assert!(v["state"] == "idle" || v["state"] == "active", "the real state: {v}");
        assert_eq!(dget(&new, "/v1/me").await.unwrap().status().as_u16(), 200);
    });
}

/// Kernel 0.9.e: securing the import chain.
#[test]
fn module_operation_answer_is_recorded_with_its_data() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let call = || {
            e.http
                .post(format!("{}/v1/modules/example/ops/addNote", e.base))
                .bearer_auth(&e.token)
                .header("Idempotency-Key", "render-1")
                .json(&json!({"title": "once"}))
                .send()
        };
        let r = call().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let first: Value = r.json().await.unwrap();
        // the receipt was written in the operation's transaction, with the module's answer
        let c = e.store.client().await.unwrap();
        let row = c.query_one("SELECT state, response FROM idempotency WHERE tenant_id=$1 AND key='render-1'", &[&e.tenant]).await.unwrap();
        assert_eq!(row.get::<_, String>(0), "done");
        assert_eq!(row.get::<_, Value>(1), first);
        // a repeat long after (a crashed server, a drone that comes back) writes nothing again
        c.execute("UPDATE idempotency SET created_at = now() - interval '20 minutes' WHERE tenant_id=$1 AND key='render-1'", &[&e.tenant])
            .await
            .unwrap();
        let r = call().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let again: Value = r.json().await.unwrap();
        assert_eq!(again, first);
        assert_eq!(e.notes().await.iter().filter(|n| *n == "once").count(), 1);
    });
}

#[test]
fn uploads_carry_media_type_name_and_checksum() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let bytes = b"%PDF-1.4 tiny".to_vec();
        let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes));
        let wrong = "0".repeat(64);
        let (code, t) = e.post("/v1/upload-tokens", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let (url, tok) = (t["url"].as_str().unwrap().to_string(), t["token"].as_str().unwrap().to_string());
        let up = |q: String, name: Option<&'static str>| {
            let mut r = e.http.post(format!("{url}{q}")).header("authorization", format!("Upload {tok}")).body(bytes.clone());
            if let Some(n) = name {
                r = r.header("x-filename", n);
            }
            r.send()
        };
        // a wrong checksum is refused
        let v: Value = up(format!("?single=1&sha256={wrong}"), None).await.unwrap().json().await.unwrap();
        assert_eq!(v["error_id"].as_str(), Some("upload.checksum_mismatch"), "{v}");
        // media type and name given with the upload are taken by `content` that names none
        let r = up(format!("?single=1&sha256={sha}&mediaType=application/pdf"), Some("scan.pdf")).await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let up1: Value = r.json().await.unwrap();
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "s", "types": {"example:Doc": {"name": "scan"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["s"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "content", "id": id, "ticket": up1["ticket"]}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, o) = e.get(&format!("/v1/objects/{id}")).await;
        assert_eq!(o["content"]["mediaType"].as_str(), Some("application/pdf"), "{o}");
        assert_eq!(o["content"]["filename"].as_str(), Some("scan.pdf"), "{o}");
        // a session with a checksum refuses other bytes at completion
        let r = e.http.post(format!("{url}/sessions")).header("authorization", format!("Upload {tok}")).send().await.unwrap();
        let open: Value = r.json().await.unwrap();
        let sid = open["id"].as_str().unwrap();
        let r = e
            .http
            .put(format!("{url}/sessions/{sid}/parts/1"))
            .header("authorization", format!("Upload {tok}"))
            .body(bytes.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let r = e
            .http
            .post(format!("{url}/sessions/{sid}/complete"))
            .header("authorization", format!("Upload {tok}"))
            .json(&json!({"sha256": wrong}))
            .send()
            .await
            .unwrap();
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error_id"].as_str(), Some("upload.checksum_mismatch"), "{v}");
        let v: Value = up("?single=1&mediaType=no-slash".to_string(), None).await.unwrap().json().await.unwrap();
        assert_eq!(v["error_id"].as_str(), Some("upload.bad_media_type"), "{v}");
    });
}

#[test]
fn locks_release_in_parts_and_conflicts_show_the_current_state() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let mut ids = vec![];
        for t in ["a", "b", "c"] {
            let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": t, "status": "open"}}}]})).await;
            assert_eq!(code, 200, "{v}");
            ids.push(v["created"]["n"].as_str().unwrap().to_string());
        }
        let (code, lock) = e.post("/v1/locks", json!({"objects": ids, "ttl": 60})).await;
        assert_eq!(code, 200, "{lock}");
        let lid = lock["lock"].as_str().unwrap().to_string();
        let (code, v) = e.post(&format!("/v1/locks/{lid}/release"), json!({"ids": [ids[0]]})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["remaining"].as_i64(), Some(2), "{v}");
        let c = e.store.client().await.unwrap();
        let left: i64 = c.query_one("SELECT count(*) FROM lease WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &lid]).await.unwrap().get(0);
        assert_eq!(left, 2);
        // releasing with an order frees only what the order wrote
        let r = e
            .http
            .post(format!("{}/v1/orders", e.base))
            .bearer_auth(&e.token)
            .header("I3cm-Lock", &lid)
            .header("I3cm-Lock-Release", "true")
            .json(&json!({"ops": [{"op": "update", "id": ids[1], "types": {"example:Note": {"title": "b2"}}}]}))
            .send()
            .await
            .unwrap();
        let st = r.status().as_u16();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        assert_eq!(st, 200, "{body}");
        let left: Vec<uuid::Uuid> = c.query("SELECT object_id FROM lease WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &lid]).await.unwrap().iter().map(|r| r.get(0)).collect();
        assert_eq!(left, vec![uuid::Uuid::parse_str(&ids[2]).unwrap()]);
        let (code, v) = e.post(&format!("/v1/locks/{lid}/release"), json!({"ids": [ids[0]]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("lock.not_in_lock")), "{v}");
        // version.changed carries the current state of the objects
        let (_, o) = e.get(&format!("/v1/objects/{}", ids[0])).await;
        let ver = o["_version"].as_i64().unwrap();
        let (code, _) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": ids[0], "types": {"example:Note": {"title": "a2"}}}]})).await;
        assert_eq!(code, 200);
        let (code, v) = e.post("/v1/orders", json!({"expectVersions": {ids[0].clone(): ver}, "ops": [{"op": "update", "id": ids[0], "types": {"example:Note": {"title": "a3"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("version.changed")), "{v}");
        assert_eq!(v["params"]["objects"][0]["object"]["id"].as_str(), Some(ids[0].as_str()), "{v}");
        let (code, v) = e.post("/v1/orders", json!({"expectVersions": {"not-an-id": 1}, "ops": [{"op": "update", "id": ids[0], "types": {"example:Note": {"title": "a4"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("order.bad_expect")), "{v}");
    });
}

#[test]
fn a_drone_account_cannot_stop_being_one() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, d) = e.post("/v1/drones", json!({"name": "boss", "profiles": ["base:admin"]})).await;
        assert_eq!(code, 200, "{d}");
        let (did, dtoken) = (d["id"].as_str().unwrap().to_string(), d["token"]["token"].as_str().unwrap().to_string());
        let r = e
            .http
            .post(format!("{}/v1/orders", e.base))
            .bearer_auth(&dtoken)
            .json(&json!({"ops": [{"op": "attach", "id": did, "type": "base:AgentAccount", "values": {}}, {"op": "detach", "id": did, "type": "base:DroneAccount"}]}))
            .send()
            .await
            .unwrap();
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error_id"].as_str(), Some("account.drone_fixed"), "{v}");
        // still a drone: it cannot grant
        let r = e.http.post(format!("{}/v1/assignments", e.base)).bearer_auth(&dtoken).json(&json!({"profile": "base:admin", "carrier": did})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404);
        // a bad lifetime leaves no half-made drone behind
        let (code, _) = e.post("/v1/drones", json!({"name": "half", "profiles": [], "ttl": 0})).await;
        assert_eq!(code, 400);
        let c = e.store.client().await.unwrap();
        let n: i64 = c.query_one("SELECT count(*) FROM t_base_account WHERE tenant_id=$1 AND login='drone:half'", &[&e.tenant]).await.map(|r| r.get(0)).unwrap_or(0);
        assert_eq!(n, 0);
    });
}

#[test]
fn pruned_events_are_reported_gone_per_filter() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, v) = e.get("/v1/filters/example:open/events").await;
        let head = v["next"].as_i64().unwrap();
        for t in ["p1", "p2"] {
            let (code, v) =
                e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": t, "status": "open"}}}]})).await;
            assert_eq!(code, 200, "{v}");
        }
        let (_, v) = e.get(&format!("/v1/filters/example:open/events?after={head}")).await;
        let seqs: Vec<i64> = v["events"].as_array().unwrap().iter().map(|x| x["seq"].as_i64().unwrap()).collect();
        assert_eq!(seqs.len(), 2, "{v}");
        assert!(seqs[0] < seqs[1]);
        let newest = v["next"].as_i64().unwrap();
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE filter_event SET at = now() - interval '2 days' WHERE tenant_id=$1", &[&e.tenant]).await.unwrap();
        e.store.prune_events().await.unwrap();
        // a subscriber who saw everything goes on; one behind (also from 0) is told
        let (code, v) = e.get(&format!("/v1/filters/example:open/events?after={newest}")).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.get(&format!("/v1/filters/example:open/events?after={head}")).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("events.gone")), "{v}");
        let (code, v) = e.get("/v1/filters/example:open/events?after=0").await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("events.gone")), "{v}");
        // a fresh subscriber starts behind what was pruned
        let (_, v) = e.get("/v1/filters/example:open/events").await;
        assert!(v["next"].as_i64().unwrap() >= newest, "{v}");
        // the documented way back: the head first, then the state (type listing with where=),
        // then events after the head: nothing is missed in between
        let (_, v) = e.get("/v1/filters/example:open/events").await;
        let head = v["next"].as_i64().unwrap();
        let (code, v) = e.get("/v1/types/example:Note/objects?where=%40example%3Aopen").await;
        assert_eq!(code, 200, "{v}");
        let state: Vec<String> = v.as_array().unwrap().iter().map(|o| o["displayName"].as_str().unwrap_or_default().to_string()).collect();
        assert!(state.contains(&"p1".to_string()) && state.contains(&"p2".to_string()), "{state:?}");
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "p3", "status": "open"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let p3 = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e.get(&format!("/v1/filters/example:open/events?after={head}")).await;
        assert_eq!(code, 200, "{v}");
        let ids: Vec<&str> = v["events"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![p3.as_str()], "exactly what happened after the head: {v}");
    });
}

#[test]
fn type_listing_honours_where() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        for (t, st) in [("w-open", "open"), ("w-done", "done")] {
            let (code, v) =
                e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": t, "status": st}}}]})).await;
            assert_eq!(code, 200, "{v}");
        }
        let names =
            |v: &Value| v.as_array().unwrap().iter().map(|o| o["displayName"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();
        let (code, v) = e.get("/v1/types/example:Note/objects?where=status%20%3D%20%27done%27").await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(names(&v), vec!["w-done".to_string()], "{v}");
        let (code, v) = e.get("/v1/types/example:Note/objects?where=%40example%3Aopen").await;
        assert_eq!(code, 200, "{v}");
        assert!(names(&v).contains(&"w-open".to_string()) && !names(&v).contains(&"w-done".to_string()), "{v}");
        let (code, v) = e.get("/v1/types/example:Note/objects?where=status%20%3D%20%27done%27&attr=title").await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("list.where_combined")), "{v}");
    });
}

/// A filter over a list end (`children.empty()`, the notes without children): as a named filter,
/// in a listing and in a lock by filter (the work list of a drone), it finds the objects without a
/// link at that end, and it follows when a link ends. It is a path: no events, and not written
/// into a query directly.
#[test]
fn a_filter_over_a_list_end_finds_objects_without_links() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "p", "types": {"example:Note": {"title": "k-parent", "status": "open"}}},
                    {"op": "create", "ref": "c", "types": {"example:Note": {"title": "k-child", "status": "open"}}},
                    {"op": "create", "ref": "l", "types": {"example:Note": {"title": "k-lone", "status": "open"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (parent, child, lone) = (id("p"), id("c"), id("l"));
        let names = |v: &Value| {
            let mut n: Vec<String> = v
                .as_array()
                .unwrap()
                .iter()
                .map(|o| o["displayName"].as_str().unwrap_or_default().to_string())
                .filter(|n| n.starts_with("k-"))
                .collect();
            n.sort();
            n
        };
        let (code, v) = e.get("/v1/types/example:Note/objects?where=%40example%3Achildless").await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(names(&v), vec!["k-child".to_string(), "k-lone".to_string()], "{v}");
        // the path only as a named filter of the catalog, not written into a query
        let (code, v) = e.get("/v1/types/example:Note/objects?where=children.empty%28%29").await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("query.path_not_allowed")), "{v}");
        // the work list of a drone
        let (code, d) = e.post("/v1/drones", json!({"name": "archiver", "profiles": ["example:writer"]})).await;
        assert_eq!(code, 200, "{d}");
        let dtoken = d["token"]["token"].as_str().unwrap().to_string();
        let r = e
            .http
            .post(format!("{}/v1/locks", e.base))
            .bearer_auth(&dtoken)
            .json(&json!({"filter": "@example:childless", "limit": 10, "ttl": 60}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let lock: Value = r.json().await.unwrap();
        let mut locked: Vec<String> = lock["objects"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        locked.sort();
        let mut want = vec![child.clone(), lone.clone()];
        want.sort();
        assert_eq!(locked, want, "{lock}");
        let r = e.http.delete(format!("{}/v1/locks/{}", e.base, lock["lock"].as_str().unwrap())).bearer_auth(&dtoken).send().await.unwrap();
        assert!(r.status().is_success(), "{}", r.status());
        // the link ends: the parent has no children any more
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "unlink", "id": child, "end": "parent"}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.get("/v1/types/example:Note/objects?where=%40example%3Achildless").await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(names(&v), vec!["k-child".to_string(), "k-lone".to_string(), "k-parent".to_string()], "{v}");
        let _ = parent;
        // a path carries no events
        let (code, v) = e.get("/v1/filters/example:childless/events").await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["reason"].as_str()), (400, Some("filter.not_bindable"), Some("path")), "{v}");
    });
}

#[test]
fn purge_removes_objects_and_tenants_for_good() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "secret", "status": "open"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["n"].as_str().unwrap().to_string();
        let (code, _) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"title": "secret2"}}}]})).await;
        assert_eq!(code, 200);
        let tname: String = {
            let c = e.store.client().await.unwrap();
            c.query_one("SELECT name FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0)
        };
        let uid = uuid::Uuid::parse_str(&id).unwrap();
        // outside a development tenant only with confirmation
        let err = e.store.purge_object(&tname, uid, None, "test").await.unwrap_err();
        assert_eq!(err.error_id, "purge.not_confirmed");
        let r = e.store.purge_object(&tname, uid, Some(&tname), "test").await.unwrap();
        assert!(r["purged"]["ids"].as_array().unwrap().iter().any(|x| x.as_str() == Some(id.as_str())), "{r}");
        let c = e.store.client().await.unwrap();
        let left: i64 = c
            .query_one("SELECT count(*) FROM t_example_note WHERE tenant_id=$1 AND object_id=$2", &[&e.tenant, &uid])
            .await
            .unwrap()
            .get(0);
        assert_eq!(left, 0, "history gone too");
        let log: Value =
            c.query_one("SELECT summary FROM purge_log WHERE tenant_id=$1 AND kind='object'", &[&e.tenant]).await.unwrap().get(0);
        assert!(!log.to_string().contains("secret"), "the log holds no content: {log}");
        // a tenant that is not a development tenant needs confirmation
        let err = e.store.purge_tenant(&tname, None, "test").await.unwrap_err();
        assert_eq!(err.error_id, "purge.not_confirmed");
        let r = e.store.purge_tenant(&tname, Some(&tname), "test").await.unwrap();
        assert!(r["purged"]["rows"].as_object().is_some(), "{r}");
        for t in ["object", "txn", "object_state", "idempotency", "upload", "t_example_note"] {
            let n: i64 = c.query_one(&format!("SELECT count(*) FROM {t} WHERE tenant_id=$1"), &[&e.tenant]).await.unwrap().get(0);
            assert_eq!(n, 0, "{t}");
        }
        let n: i64 = c.query_one("SELECT count(*) FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(n, 0);
    });
}

fn rand_u128() -> u128 {
    uuid::Uuid::new_v4().as_u128()
}

/// A person with the given profiles and a token (tests of generators).
async fn person(e: &Env, login: &str, profiles: &[&str]) -> (String, String) {
    let (code, v) = e
        .post(
            "/v1/orders",
            json!({"ops": [
                {"op": "create", "ref": "p", "types": {"base:Person": {"lastName": login}, "base:PersonAccount": {"login": login}}}
            ]}),
        )
        .await;
    assert_eq!(code, 200, "{v}");
    let id = v["created"]["p"].as_str().unwrap().to_string();
    for p in profiles {
        let (code, v) = e.post("/v1/assignments", json!({"profile": p, "carrier": id})).await;
        assert_eq!(code, 200, "{v}");
    }
    let (code, t) = e.post("/v1/tokens", json!({"account": id, "label": "test", "ttl": 1})).await;
    assert_eq!(code, 200, "{t}");
    (id, t["token"].as_str().unwrap().to_string())
}

async fn call(e: &Env, method: reqwest::Method, token: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut r = e.http.request(method, format!("{}{path}", e.base)).bearer_auth(token);
    if let Some(b) = body {
        r = r.json(&b);
    }
    let r = r.send().await.unwrap();
    let code = r.status().as_u16();
    (code, r.json().await.unwrap_or(Value::Null))
}

async fn gen_count(e: &Env, sql: &str, id: &str) -> i64 {
    let c = e.store.client().await.unwrap();
    c.query_one(sql, &[&e.tenant, &uuid::Uuid::parse_str(id).unwrap()]).await.unwrap().get(0)
}

/// Change the current version of a generator in place (a test moves its clock or its last run).
async fn gen_set(e: &Env, id: &str, set: &str) {
    let c = e.store.client().await.unwrap();
    c.execute(
        &format!("UPDATE t_base_generator SET {set} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
        &[&e.tenant, &uuid::Uuid::parse_str(id).unwrap()],
    )
    .await
    .unwrap();
}

/// The live templates of a generator.
const TEMPLATES_OF: &str = "SELECT count(*) FROM t_base_generatortemplate WHERE tenant_id=$1 AND \"generator\"::uuid=$2 AND valid_to IS NULL AND deleted_at IS NULL";

/// Notes other than the module's ticks (every scheduler pass serves all tenants) and the log
/// notes of its content and text hooks.
fn own(v: Vec<String>) -> Vec<String> {
    v.into_iter().filter(|n| !n.starts_with("tick") && !n.starts_with("content ") && !n.starts_with("summary ")).collect()
}

#[test]
fn a_user_generator_clones_its_templates_and_only_its_user_changes_it() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let room = rooms["example"].as_str().unwrap().to_string();
        let (bob, bt) = person(&e, &format!("bob-{}", uuid::Uuid::new_v4()), &["example:writer"]).await;
        let bob_assign = {
            let (_, a) = e.get(&format!("/v1/assignments?carrier={bob}")).await;
            a[0]["id"].as_str().unwrap().to_string()
        };

        // own routines: more often than hourly is refused, a carrier is not his to use
        let (code, v) = call(
            &e,
            Method::POST,
            &bt,
            "/v1/generators",
            Some(json!({"rrule": "FREQ=MINUTELY;INTERVAL=30", "target": {"clone": true, "room": room}})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("generator.too_frequent")), "{v}");
        let (code, v) = call(
            &e,
            Method::POST,
            &bt,
            "/v1/generators",
            Some(json!({"rrule": "FREQ=HOURLY", "carrier": "example:routine", "target": {"clone": true}})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("generator.identity")), "{v}");
        let (code, v) = call(
            &e,
            Method::POST,
            &bt,
            "/v1/generators",
            Some(json!({"origin": "tenant", "carrier": "example:routine", "rrule": "FREQ=HOURLY", "target": {"op": "example:tick"}})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");

        let (code, g) = call(
            &e,
            Method::POST,
            &bt,
            "/v1/generators",
            Some(json!({
                "name": "closing", "rrule": "FREQ=HOURLY", "target": {"clone": true, "room": room},
                "rules": {"title": "Closing {month} #{run}", "example:Note.due": "P3D"}
            })),
        )
        .await;
        assert_eq!(code, 200, "{g}");
        assert_eq!(
            (g["origin"].as_str(), g["identity"].as_str(), g["state"].as_str()),
            (Some("user"), Some(bob.as_str()), Some("active")),
            "{g}"
        );
        let gid = g["id"].as_str().unwrap().to_string();
        // a template: required title left empty, content from a readable object (same blob)
        let (code, d) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "d", "room": room, "types": {"example:Doc": {"name": "form"}}},
                    {"op": "content", "id": "d", "mediaType": "text/plain", "base64": "aGVsbG8="}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{d}");
        let doc = d["created"]["d"].as_str().unwrap().to_string();
        let (code, t) = call(
            &e,
            Method::POST,
            &bt,
            &format!("/v1/generators/{gid}/templates"),
            Some(json!({"types": {"example:Note": {"status": "open"}}})),
        )
        .await;
        assert_eq!(code, 200, "{t}");
        let (code, t2) = call(
            &e,
            Method::POST,
            &bt,
            &format!("/v1/generators/{gid}/templates"),
            Some(
                json!({"types": {"example:Doc": {"name": "form {date}"}}, "content": {"from": doc}, "texts": {"example:summary": "copy"}}),
            ),
        )
        .await;
        assert_eq!(code, 200, "{t2}");
        assert!(t2["template"]["content"]["sha256"].is_string(), "{t2}");
        // templates are no business data: nowhere but at the generator
        let ns = own(e.notes().await);
        assert!(ns.is_empty(), "{ns:?}");
        let (_, objs) = e.get(&format!("/v1/rooms/{room}/objects")).await;
        assert_eq!(objs.as_array().unwrap().len(), 1, "only the doc, no template: {objs}");
        let (code, v) = e.get(&format!("/v1/objects/{}", t["id"].as_str().unwrap())).await;
        assert_eq!(code, 404, "{v}");

        // the tenant administrator neither sees nor changes bob's routine
        let (code, v) = e.get(&format!("/v1/generators/{gid}")).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("generator.not_found")), "{v}");
        let r = e
            .http
            .patch(format!("{}/v1/generators/{gid}", e.base))
            .bearer_auth(&e.token)
            .json(&json!({"rrule": "FREQ=DAILY"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 404);
        let (_, all) = e.get("/v1/generators").await;
        assert!(!all.as_array().unwrap().iter().any(|x| x["id"] == g["id"]), "{all}");

        // a run: the next hour has come (since moved back), the templates are cloned with rules
        gen_set(&e, &gid, "\"since\" = now() - interval '3 hours'").await;
        e.rt.tick("one").await.unwrap();
        let notes = own(e.notes().await);
        let month = chrono::Utc::now().format("%Y-%m").to_string();
        assert_eq!(notes, vec![format!("Closing {month} #1")], "{notes:?}");
        let (_, list) = e.get("/v1/types/example:Note/objects?limit=500").await;
        let nid =
            list.as_array().unwrap().iter().find(|o| o["displayName"].as_str().is_some_and(|d| d.starts_with("Closing"))).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string();
        let (_, n) = e.get(&format!("/v1/objects/{nid}")).await;
        let part = n["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Note").unwrap().clone();
        assert_eq!(part["attributes"]["status"], "open", "{n}");
        let due = chrono::DateTime::parse_from_rfc3339(part["attributes"]["due"].as_str().unwrap()).unwrap();
        let days = (due.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_hours();
        assert!((47..=72).contains(&days), "due is the run's date plus three days: {due}");
        let (_, docs) = e.get("/v1/types/example:Doc/objects?limit=5").await;
        let clone =
            docs.as_array().unwrap().iter().find(|d| d["id"].as_str() != Some(doc.as_str())).unwrap()["id"].as_str().unwrap().to_string();
        let r = e.http.get(format!("{}/v1/objects/{clone}/content", e.base)).bearer_auth(&e.token).send().await.unwrap();
        assert_eq!(r.text().await.unwrap(), "hello");
        let r = e.http.get(format!("{}/v1/objects/{clone}/texts/example:summary", e.base)).bearer_auth(&e.token).send().await.unwrap();
        assert_eq!(r.text().await.unwrap(), "copy");
        // the same occurrence does not run twice
        e.rt.tick("one").await.unwrap();
        assert_eq!(own(e.notes().await).len(), 1);

        // three failures in a row: rest, and one notice for bob, updated not repeated
        let r = e.http.delete(format!("{}/v1/assignments/{bob_assign}", e.base)).bearer_auth(&e.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        // the occurrence opened again before each pass (its last run forgotten)
        for _ in 0..4 {
            gen_set(&e, &gid, "\"lastRun\" = NULL").await;
            e.rt.tick("one").await.unwrap();
        }
        let (code, g2) = call(&e, Method::GET, &bt, &format!("/v1/generators/{gid}"), None).await;
        assert_eq!(code, 200, "{g2}");
        assert_eq!((g2["state"].as_str(), g2["failures"].as_i64()), (Some("resting"), Some(3)), "{g2}");
        assert_eq!(g2["notice"]["count"], 3, "{g2}");
        let (_, notices) = call(&e, Method::GET, &bt, "/v1/generators/notices", None).await;
        assert_eq!(notices.as_array().unwrap().len(), 1, "{notices}");
        let (_, admin_notices) = e.get("/v1/generators/notices").await;
        assert!(admin_notices.as_array().unwrap().is_empty(), "a user generator's notice goes to its user only: {admin_notices}");
        // the admin cannot resume it; bob can (rule, target and identity unchanged)
        let (code, _) = e.post(&format!("/v1/generators/{gid}/resume"), json!({})).await;
        assert_eq!(code, 404);
        let (code, g3) = call(&e, Method::POST, &bt, &format!("/v1/generators/{gid}/resume"), Some(json!({}))).await;
        assert_eq!(code, 200, "{g3}");
        assert_eq!(
            (g3["state"].as_str(), g3["rrule"].as_str(), g3["notice"].is_null()),
            (Some("active"), Some("FREQ=HOURLY"), true),
            "{g3}"
        );

        // a deactivated account: its routines rest without a notice
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": bob, "types": {"base:Account": {"deactivated": true}}}]})).await;
        assert_eq!(code, 200, "{v}");
        gen_set(&e, &gid, "\"since\" = now() - interval '3 hours', \"lastRun\" = NULL").await;
        e.rt.tick("one").await.unwrap();
        assert_eq!(
            gen_count(
                &e,
                "SELECT count(*) FROM t_base_generator WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND \"state\"='resting'",
                &gid
            )
            .await,
            1
        );
        assert_eq!(
            gen_count(
                &e,
                "SELECT count(*) FROM t_base_generator WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND \"notice\" IS NOT NULL",
                &gid
            )
            .await,
            0
        );
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": bob, "types": {"base:Account": {"deactivated": false}}}]})).await;
        assert_eq!(code, 200, "{v}");

        // deleting the generator deletes its templates
        let (code, v) = call(&e, Method::DELETE, &bt, &format!("/v1/generators/{gid}"), None).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(gen_count(&e, TEMPLATES_OF, &gid).await, 0);

        // at most 20 own routines
        for i in 0..20 {
            let (code, v) = call(
                &e,
                Method::POST,
                &bt,
                "/v1/generators",
                Some(json!({"rrule": "FREQ=DAILY", "target": {"op": "example:tick"}, "name": format!("r{i}")})),
            )
            .await;
            assert_eq!(code, 200, "{v}");
        }
        let (code, v) =
            call(&e, Method::POST, &bt, "/v1/generators", Some(json!({"rrule": "FREQ=DAILY", "target": {"op": "example:tick"}}))).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("generator.too_many")), "{v}");
    });
}

#[test]
fn module_and_tenant_generators_follow_their_origin() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (admin_id, _) = {
            let (_, me) = e.get("/v1/me").await;
            (me["id"].as_str().or(me["account"].as_str()).unwrap().to_string(), ())
        };
        // the module's schedules are module generators under its carrier
        ready(&e).await;
        e.rt.tick("one").await.unwrap();
        let (_, all) = e.get("/v1/generators").await;
        let sched = all.as_array().unwrap().iter().find(|g| g["name"] == "schedule:tick").cloned().expect("schedule as module generator");
        assert_eq!((sched["origin"].as_str(), sched["mayChange"].as_bool()), (Some("module"), Some(false)), "{sched}");

        // module code creates a generator for the user it runs for
        let (code, v) = e.op("gen", json!({"action": "create", "name": "series", "rrule": "FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=8", "target": {"op": "example:tick"}})).await;
        assert_eq!(code, 200, "{v}");
        let mid = v["id"].as_str().unwrap().to_string();
        let (code, g) = e.get(&format!("/v1/generators/{mid}")).await;
        assert_eq!(code, 200, "{g}");
        assert_eq!((g["origin"].as_str(), g["identity"].as_str()), (Some("module"), Some(admin_id.as_str())), "{g}");
        // module code may only schedule its own operations
        let (code, v) = e.op("gen", json!({"action": "create", "rrule": "FREQ=DAILY", "target": {"op": "tasks:escalate"}})).await;
        assert_ne!(code, 200, "{v}");
        // only the module changes it; the tenant administrator may resume it
        let r = e.http.patch(format!("{}/v1/generators/{mid}", e.base)).bearer_auth(&e.token).json(&json!({"rrule": "FREQ=DAILY"})).send().await.unwrap();
        let (code, v): (u16, Value) = (r.status().as_u16(), r.json().await.unwrap());
        assert_eq!((code, v["error_id"].as_str()), (400, Some("generator.origin")), "{v}");
        let (code, v) = call(&e, Method::DELETE, &e.token, &format!("/v1/generators/{mid}"), None).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("generator.origin")), "{v}");
        let (code, v) = e.op("gen", json!({"action": "update", "id": mid, "state": "resting"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, g) = e.post(&format!("/v1/generators/{mid}/resume"), json!({})).await;
        assert_eq!((code, g["state"].as_str()), (200, Some("active")), "{g}");
        let (code, v) = e.op("gen", json!({"action": "list"})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.as_array().unwrap().iter().any(|x| x["id"] == json!(mid)), "{v}");
        let (code, v) = e.op("gen", json!({"action": "remove", "id": mid})).await;
        assert_eq!(code, 200, "{v}");

        // tenant generators: only under a carrier the module offers for them
        let (code, v) = e.post("/v1/generators", json!({"origin": "tenant", "carrier": "example:system", "rrule": "FREQ=HOURLY", "target": {"op": "example:tick"}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("generator.identity")), "{v}");
        let (code, tg) = e.post("/v1/generators", json!({"origin": "tenant", "carrier": "example:routine", "rrule": "FREQ=HOURLY", "target": {"op": "example:addNote", "params": {"title": "routine"}}})).await;
        assert_eq!(code, 200, "{tg}");
        let routine = e.store.account_by_login(e.tenant, "example:routine").await.unwrap();
        assert_eq!(tg["identity"].as_str(), Some(routine.to_string().as_str()), "{tg}");
        let tid = tg["id"].as_str().unwrap().to_string();
        gen_set(&e, &tid, "\"since\" = now() - interval '3 hours'").await;
        ready(&e).await;
        e.rt.tick("one").await.unwrap();
        assert_eq!(e.notes().await.into_iter().filter(|n| n == "routine").count(), 1, "the tenant generator ran once, as its carrier");
        let c = e.store.client().await.unwrap();
        let author: Option<String> = c.query_one("SELECT \"author\" FROM t_example_note WHERE tenant_id=$1 AND \"title\"='routine' AND valid_to IS NULL", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(author, Some(routine.to_string()));
        let (code, _) = e.post(&format!("/v1/generators/{tid}/resume"), json!({})).await;
        assert_eq!(code, 200);

        // drones own no generators
        let (code, d) = e.post("/v1/drones", json!({"name": "gen-drone", "profiles": ["example:writer"]})).await;
        assert_eq!(code, 200, "{d}");
        let dt = d["token"]["token"].as_str().unwrap().to_string();
        let (code, v) = call(&e, Method::POST, &dt, "/v1/generators", Some(json!({"rrule": "FREQ=DAILY", "target": {"op": "example:tick"}}))).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("generator.drone")), "{v}");
    });
}

#[test]
fn generator_templates_schedules_and_runs_keep_their_rules() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let room = rooms["example"].as_str().unwrap().to_string();
        // a template names attributes of supertypes; abstract types and unknown text types are refused
        let (code, g) = e.post("/v1/generators", json!({"rrule": "FREQ=DAILY", "target": {"clone": true, "room": room}})).await;
        assert_eq!(code, 200, "{g}");
        let gid = g["id"].as_str().unwrap().to_string();
        let (code, v) = e.post(&format!("/v1/generators/{gid}/templates"), json!({"types": {"base:Person": {"lastName": "x"}, "base:PersonAccount": {"login": "{run}", "deactivated": false}}})).await;
        assert_eq!(code, 200, "inherited attributes belong to the type: {v}");
        let (code, v) = e.post(&format!("/v1/generators/{gid}/templates"), json!({"types": {"base:Account": {"login": "x"}}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("type.abstract")), "{v}");
        let (code, v) = e.post(&format!("/v1/generators/{gid}/templates"), json!({"types": {"example:Note": {}}, "texts": {"example:nothing": "x"}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("text.unknown_type")), "{v}");
        // a generator that stops cloning keeps no templates
        let r = e.http.patch(format!("{}/v1/generators/{gid}", e.base)).bearer_auth(&e.token).json(&json!({"target": {"op": "example:tick"}})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(gen_count(&e, TEMPLATES_OF, &gid).await, 0);

        // occurrences from before a resume are not replayed
        let (code, g) = e.post("/v1/generators", json!({"rrule": "FREQ=HOURLY", "target": {"op": "example:addNote", "params": {"title": "replayed"}}})).await;
        assert_eq!(code, 200, "{g}");
        let _rid = g["id"].as_str().unwrap().to_string();
        e.rt.tick("one").await.unwrap();
        assert!(!e.notes().await.iter().any(|n| n == "replayed"), "a run due before since must not run");

        // the declared schedules belong to the catalog: module code neither changes nor removes them,
        // and a changed target is restored on the next pass
        e.rt.tick("one").await.unwrap();
        let (_, all) = e.get("/v1/generators").await;
        let sid = all.as_array().unwrap().iter().find(|g| g["name"] == "schedule:tick").unwrap()["id"].as_str().unwrap().to_string();
        let (code, v) = e.op("gen", json!({"action": "update", "id": sid, "rrule": "FREQ=DAILY"})).await;
        assert_ne!(code, 200, "{v}");
        let (code, v) = e.op("gen", json!({"action": "remove", "id": sid})).await;
        assert_ne!(code, 200, "{v}");
        gen_set(&e, &sid, "\"target\" = '{\"op\": \"example:addNote\", \"params\": {}}'").await;
        e.rt.tick("one").await.unwrap();
        let (_, sg) = e.get(&format!("/v1/generators/{sid}")).await;
        assert_eq!(sg["target"]["op"], "example:tick", "{sg}");

        // module code activating its generator clears failures and the notice
        let (code, v) = e.op("gen", json!({"action": "create", "name": "s2", "rrule": "FREQ=DAILY", "target": {"op": "example:tick"}})).await;
        assert_eq!(code, 200, "{v}");
        let mid = v["id"].as_str().unwrap().to_string();
        gen_set(&e, &mid, "\"state\" = 'resting', \"failures\" = 3, \"notice\" = '{\"error\": \"{}\", \"count\": 3, \"updatedAt\": \"2026-01-01T00:00:00Z\"}'::jsonb").await;
        let (code, v) = e.op("gen", json!({"action": "update", "id": mid, "state": "active"})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(gen_count(&e, "SELECT coalesce(\"failures\", 0)::bigint FROM t_base_generator WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &mid).await, 0);
        assert_eq!(gen_count(&e, "SELECT count(*) FROM t_base_generator WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND \"notice\" IS NOT NULL", &mid).await, 0);
        let _ = Method::GET;
    });
}

#[test]
fn module_errors_choose_their_status_and_module_orders_expect_versions() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        // the status a module asks for, its hint kept; others fall back to 400
        for (asked, got) in [(404, 404), (409, 409), (422, 422), (418, 400), (500, 400)] {
            let (code, v) = e.op("refuse", json!({"status": asked})).await;
            assert_eq!((code, v["error_id"].as_str(), v["hint"].as_str()), (got, Some("example.refused"), Some("ask without refusing")), "{asked}: {v}");
        }
        // kernel errors passed through module code keep their status and get the table's hint
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": [{"op": "update", "id": uuid::Uuid::new_v4().to_string(), "types": {"example:Note": {"title": "x"}}}]}})).await;
        assert_eq!(code, 404, "{v}");
        assert!(v["hint"].as_str().is_some_and(|h| !h.is_empty()), "every error names the next step: {v}");

        // expectVersions in order() of module code: a stale version aborts, the current one writes
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "v1"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["n"].as_str().unwrap().to_string();
        let (_, o) = e.get(&format!("/v1/objects/{id}")).await;
        let v1 = o["_version"].as_i64().unwrap();
        let upd = |t: &str| json!([{"op": "update", "id": id, "types": {"example:Note": {"title": t}}}]);
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": upd("v2"), "expectVersions": {id.clone(): v1}}})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": upd("late"), "expectVersions": {id.clone(): v1}}})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("version.changed")), "{v}");
        let (_, o) = e.get(&format!("/v1/objects/{id}")).await;
        let title = o["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Note").unwrap()["attributes"]["title"].clone();
        assert_eq!(title, "v2", "the stale order wrote nothing: {o}");
        // an object this order locked before is checked as well
        let (_, o) = e.get(&format!("/v1/objects/{id}")).await;
        let cur = o["_version"].as_i64().unwrap();
        let (code, v) = e.op("orderRaw", json!({"first": [{"op": "update", "id": id, "types": {"example:Note": {"author": "x"}}}], "order": {"ops": upd("late2"), "expectVersions": {id.clone(): cur - 1}}})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("version.changed")), "{v}");
        assert_eq!(v["params"]["objects"][0]["object"]["id"].as_str(), Some(id.as_str()), "the conflict carries the current state like every version.changed: {v}");
        // the 0.6.0 form (a plain list) still works
        let (code, v) = e.op("orderRaw", json!({"order": upd("plain")})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": upd("bad"), "expectVersions": {"nope": 1}}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("order.bad_expect")), "{v}");
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": upd("bad2"), "expectVersions": [1]}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("order.bad_expect")), "expectVersions that is not an object is refused, not ignored: {v}");
    });
}

/// The example catalog with edits on the whole catalog (types, references, modules).
fn catalog_variant(tag: &str, edit: impl Fn(&mut Value)) -> PathBuf {
    let (model, _) = example();
    let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
    edit(&mut cat);
    let p = model.with_file_name(format!("catalog-{tag}.json"));
    std::fs::write(&p, cat.to_string()).unwrap();
    p
}

/// Catalog of the 0.9.g checks: notes get an assignee (an account), titles are unique per room,
/// profiles with conditions on `_id`, `_createdBy` and a path to `%me` on create, and a second
/// module that names a room of the example module.
fn g_catalog() -> PathBuf {
    catalog_variant("g", |cat| {
        cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Note.assignee",
            "holder": {"type": "example:Note", "end": "assignee", "min": 0, "max": 1},
            "target": {"type": "base:Carrier", "end": "assignedNotes", "min": 0, "max": null}, "partOf": false, "ordered": false}));
        for t in cat["types"].as_array_mut().unwrap() {
            if t["name"] == "example:Note" {
                for a in t["attributes"].as_array_mut().unwrap() {
                    if a["name"] == "title" {
                        a["uniqueIn"] = json!("room");
                    }
                }
            }
        }
        let mods = cat["modules"].as_array_mut().unwrap();
        assert!(mods.iter().any(|m| m["name"] == "example"));
        mods.push(json!({"name": "second", "requires": ["base", "example"], "rooms": [], "i18n": {}, "aspects": [], "operations": [], "hooks": [],
            "schedules": [], "carriers": [], "filters": [], "mandatory": false, "developmentOnly": false,
            "profiles": [{"name": "second:reader", "includes": [], "guardian": false, "rights": [{"sign": "+", "art": ["read"], "types": ["example:Note"], "room": "example"}]}]}));
    })
}

fn g_db() -> String {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| db_named("g_test")).clone()
}

fn title_of(v: &Value) -> String {
    v["parts"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note"))
        .and_then(|p| p["attributes"]["title"].as_str())
        .unwrap_or_default()
        .to_string()
}

#[test]
fn a_room_of_a_module_not_required_is_refused_at_load() {
    let p = catalog_variant("foreign-room", |cat| {
        let mods = cat["modules"].as_array_mut().unwrap();
        mods.push(json!({"name": "third", "requires": ["base"], "rooms": [], "i18n": {}, "aspects": [], "operations": [], "hooks": [],
            "schedules": [], "carriers": [], "filters": [], "mandatory": false, "developmentOnly": false,
            "profiles": [{"name": "third:reader", "includes": [], "guardian": false, "rights": [{"sign": "+", "art": ["read"], "types": ["example:Note"], "room": "example"}]}]}));
    });
    let e = i3cm_core::Model::from_json(&std::fs::read_to_string(p).unwrap()).unwrap_err();
    assert_eq!(e.error_id, "profile.foreign_room", "{e:?}");
}

#[test]
fn rooms_delete_only_when_empty_titles_unique_per_room_unlink_by_end_batch_read_and_may() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::with_catalog(&g_catalog(), &g_db()).await;
        e.activate().await;
        let root: uuid::Uuid = e.store.client().await.unwrap().query_one("SELECT root_room FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "r", "types": {"base:Room": {"name": "g room"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "r", "to": root.to_string()},
            {"op": "create", "ref": "n", "room": "r", "types": {"example:Note": {"title": "in room"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (r, n) = (v["created"]["r"].as_str().unwrap().to_string(), v["created"]["n"].as_str().unwrap().to_string());
        // a room with an object in it stays
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": r}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("room.not_empty")), "{v}");
        // the same title in the same room is refused, in another room it is fine
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "in room"}}}]})).await;
        assert_eq!(code, 200, "another room (root): {v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "room": r, "types": {"example:Note": {"title": "in room"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("integrity.not_unique")), "{v}");
        assert_eq!(v["params"]["existing"].as_str(), Some(n.as_str()), "{v}");
        // emptied in the same order, the room goes
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": n}, {"op": "delete", "id": r}]})).await;
        assert_eq!(code, 200, "{v}");
        // nothing goes into a room deleted earlier in the same order
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "r2", "types": {"base:Room": {"name": "g room 2"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "r2", "to": root.to_string()}]})).await;
        assert_eq!(code, 200, "{v}");
        let r2 = v["created"]["r2"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": r2}, {"op": "create", "room": r2, "types": {"example:Note": {"title": "into the void"}}}]})).await;
        assert!(code == 404 || code == 400, "{code}: {v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "m", "types": {"example:Note": {"title": "mover"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let m = v["created"]["m"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": r2}, {"op": "move", "id": m, "room": r2}]})).await;
        assert!(code == 404 || code == 400, "{code}: {v}");

        // unlink without link ids: every link of an end, or the one to a target
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "a", "types": {"example:Note": {"title": "ua"}}},
            {"op": "create", "ref": "b", "types": {"example:Note": {"title": "ub"}}},
            {"op": "create", "ref": "c", "types": {"example:Note": {"title": "uc"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "a", "to": "b"},
            {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "b"}]})).await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (a, b, c) = (id("a"), id("b"), id("c"));
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "unlink", "id": b, "end": "children", "target": c}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, v) = e.get(&format!("/v1/objects/{b}/ends/children")).await;
        let kids: Vec<&str> = v.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(kids, vec![a.as_str()], "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "unlink", "id": a, "end": "parent"}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, v) = e.get(&format!("/v1/objects/{b}/ends/children")).await;
        assert!(v.as_array().unwrap().is_empty(), "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "unlink", "id": a, "end": "nosuch"}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("reference.unknown_end")), "{v}");

        // several objects with their versions in one read
        let ghost = uuid::Uuid::new_v4().to_string();
        let (code, v) = e.post("/v1/objects/batch", json!({"ids": [a, ghost]})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["objects"].as_array().unwrap().len(), 1, "{v}");
        assert!(v["objects"][0]["_version"].as_i64().unwrap() > 0, "{v}");
        assert_eq!(v["missing"], json!([ghost]), "{v}");
        let many: Vec<String> = (0..201).map(|_| uuid::Uuid::new_v4().to_string()).collect();
        let (code, v) = e.post("/v1/objects/batch", json!({"ids": many})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("objects.too_many")), "{v}");

        // module code asks may(id, art)
        let (code, v) = e.op("may", json!({"id": a, "art": "write"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        let (_, ut) = person(&e, &format!("nobody{}", rand_u128()), &[]).await;
        let (code, v) = call(&e, Method::POST, &ut, "/v1/modules/example/ops/may", Some(json!({"id": a, "art": "write"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "{v}");
        let (code, v) = e.op("may", json!({"id": a, "art": "write@example:Note"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        let (code, v) = e.op("may", json!({"id": a, "art": "write@base:Room"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "a type the object does not carry: {v}");
        let (code, v) = e.op("may", json!({"id": a, "art": "remove"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        let (code, v) = call(&e, Method::POST, &ut, "/v1/modules/example/ops/may", Some(json!({"id": a, "art": "remove"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "{v}");
        // create@ns:Type: on a room, create the type in it; on another object, attach the type
        let (_, rooms) = e.get("/v1/rooms").await;
        let root = rooms["root"].as_str().unwrap().to_string();
        let (code, v) = e.op("may", json!({"id": root, "art": "create@example:Note"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        let (code, v) = call(&e, Method::POST, &ut, "/v1/modules/example/ops/may", Some(json!({"id": root, "art": "create@example:Note"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "{v}");
        // a type that does not require the note's types: create it in the note's room
        let (code, v) = e.op("may", json!({"id": a, "art": "create@example:Note"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "the next note beside this one: {v}");
        let (code, v) = e.op("may", json!({"id": a, "art": "create@example:Doc"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        let (code, v) = call(&e, Method::POST, &ut, "/v1/modules/example/ops/may", Some(json!({"id": a, "art": "create@example:Doc"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "{v}");
        // create@A+B: one object carrying both types, created at once
        let (code, v) = e.op("may", json!({"id": root, "art": "create@example:Note+example:Doc"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        let (code, v) = call(&e, Method::POST, &ut, "/v1/modules/example/ops/may", Some(json!({"id": root, "art": "create@example:Note+example:Doc"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "{v}");
        let (code, v) = e.op("may", json!({"id": root, "art": "create@example:Note+example:Nothing"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "an unknown type: {v}");
        let (code, v) = e.op("may", json!({"id": a, "art": "create"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.bad_art")), "create names its type: {v}");
        let (code, v) = e.op("may", json!({"id": a, "art": "fly"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.bad_art")), "{v}");
        assert!(v["hint"].as_str().is_some_and(|h| h.contains("remove") && !h.contains("grant")), "the hint names the arts may takes: {v}");
    });
}

/// The links the kernel makes for a new object fire the link hooks like an explicit `link`: a
/// `create` with `sameWholeAs` and a clone of a part are refused by a `before` hook guarding the
/// whole (the answer naming no whole taken from the model object), the `after` hooks see the
/// links of those that go through.
#[test]
fn link_hooks_guard_the_wholes_of_same_whole_and_clones() {
    rt().block_on(async {
        let (model, _) = example();
        let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
        for r in cat["references"].as_array_mut().unwrap() {
            if r["name"] == "example:Note.parent" {
                r["partOf"] = json!(true);
            }
        }
        // a note's parent must be a label (`checkScheme` refuses any other end)
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        ex["hooks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "example:Note", "on": "link", "end": "parent", "phase": "before", "op": "checkScheme"}));
        let p = model.with_file_name("catalog-whole-guard.json");
        std::fs::write(&p, cat.to_string()).unwrap();
        let e = Env::with_catalog(&p, &db_named("whole_guard")).await;
        e.activate().await;
        // a whole that is a label while its part is linked, then no longer: guarded
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "w", "types": {"example:Note": {"title": "guarded whole"}, "example:Label": {"code": "W"}}},
            {"op": "create", "ref": "c", "types": {"example:Note": {"title": "linkhook part"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "w"},
            {"op": "create", "ref": "o", "types": {"example:Note": {"title": "open whole"}, "example:Label": {"code": "O"}}},
            {"op": "create", "ref": "k", "types": {"example:Note": {"title": "linkhook open part"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "k", "to": "o"},
            {"op": "detach", "id": "w", "type": "example:Label"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (w, c, o, k) = (id("w"), id("c"), id("o"), id("k"));
        // an explicit link to the guarded whole is refused
        let (code, x) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "n", "types": {"example:Note": {"title": "n"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "n", "to": w}]}),
            )
            .await;
        assert_eq!((code >= 400, x["error_id"].as_str()), (true, Some("example.bad_scheme")), "{x}");
        // so is a create taking the guarded whole over from a part (the whole not named)
        let (code, x) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "n", "sameRoomsAs": c, "sameWholeAs": c, "types": {"example:Note": {"title": "linkhook new"}}}]}),
            )
            .await;
        assert_eq!((code >= 400, x["error_id"].as_str()), (true, Some("example.bad_scheme")), "{x}");
        assert!(!x.to_string().contains(&w), "the answer names no whole of the model object: {x}");
        // and a clone of the part, which hangs at the same whole
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "clone", "id": c, "ref": "n"}]})).await;
        assert_eq!((code >= 400, x["error_id"].as_str()), (true, Some("example.bad_scheme")), "{x}");
        assert!(!x.to_string().contains(&w), "the answer names no whole of the source: {x}");
        let notes = e.notes().await;
        let at_w: Vec<&String> = notes.iter().filter(|n| n.starts_with("link parent") && n.ends_with(&w)).collect();
        assert_eq!(at_w, vec![&format!("link parent {c} {w}")], "nothing of the refused orders stays: {notes:?}");

        // an open whole: both go through, and the after hooks see the links (holder and whole)
        let (code, x) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "n", "sameRoomsAs": k, "sameWholeAs": k, "types": {"example:Note": {"title": "linkhook new"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{x}");
        let n = x["created"]["n"].as_str().unwrap().to_string();
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "clone", "id": k, "ref": "m"}]})).await;
        assert_eq!(code, 200, "{x}");
        let m = x["created"]["m"].as_str().unwrap().to_string();
        let notes = e.notes().await;
        assert!(notes.contains(&format!("link parent {n} {o}")), "the link hook saw sameWholeAs: {notes:?}");
        assert!(notes.contains(&format!("link parent {m} {o}")), "the link hook saw the clone's whole: {notes:?}");
        for x in [&n, &m] {
            let (_, v) = e.get(&format!("/v1/objects/{x}/ends/parent")).await;
            assert_eq!(v.as_array().map(|a| a.len()), Some(1), "{x} hangs at the open whole: {v}");
        }
        // a clone of the whole takes its part along: the part's clone hangs at the whole's clone
        // (a link inside the clone), seen by the hook as well
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "clone", "id": o, "ref": "q", "types": {"example:Label": {"code": "Q"}}}]})).await;
        assert_eq!(code, 200, "{x}");
        let q = x["created"]["q"].as_str().unwrap().to_string();
        let notes = e.notes().await;
        assert!(notes.iter().any(|t| t.starts_with("link parent ") && t.ends_with(&format!(" {q}"))), "{notes:?}");
    });
}

/// Catalog with a whole the hooks guard: notes hang at documents (`folder`, part of), a document
/// pins a note (`pinned`, an ordinary link), `guardWhole` guards both, and a profile that reads
/// and writes notes only (no documents).
fn guarded_whole_catalog() -> PathBuf {
    catalog_variant("guarded-whole", |cat| {
        let refs = cat["references"].as_array_mut().unwrap();
        refs.push(json!({"name": "example:Note.folder",
            "holder": {"type": "example:Note", "end": "folder", "min": 0, "max": 1},
            "target": {"type": "example:Doc", "end": "notes", "min": 0, "max": null}, "partOf": true, "ordered": false}));
        refs.push(json!({"name": "example:Doc.pinned",
            "holder": {"type": "example:Doc", "end": "pinned", "min": 0, "max": 1},
            "target": {"type": "example:Note", "end": "pinnedIn", "min": 0, "max": null}, "partOf": false, "ordered": false}));
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        let hooks = ex["hooks"].as_array_mut().unwrap();
        hooks.push(json!({"type": "example:Note", "on": "link", "end": "folder", "phase": "before", "op": "guardWhole"}));
        hooks.push(json!({"type": "example:Doc", "on": "link", "end": "pinned", "phase": "before", "op": "guardWhole"}));
        ex["profiles"].as_array_mut().unwrap().push(json!({"name": "example:noteWriter", "includes": [], "guardian": false,
            "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["example:Note"], "room": "root"}]}));
    })
}

/// A link hook refusing a link of a new object to a whole the caller cannot read answers with one
/// generic error (`create.link_refused`, `clone.link_refused`) naming nothing of the whole, also
/// when the hook failed through a nested `call`; a readable whole keeps the hook's own error. In
/// phase `before` the hook learns which end does not exist yet (`new`), also for the incoming
/// links of an object of a clone.
#[test]
fn link_hooks_refuse_hidden_wholes_generically_and_name_the_new_end() {
    rt().block_on(async {
        let e = Env::with_catalog(&guarded_whole_catalog(), &db_named("guarded_whole")).await;
        e.activate().await;
        // a document with a note as its part, and the document pinning another part
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "w", "types": {"example:Doc": {"name": "the whole"}}},
            {"op": "create", "ref": "p", "types": {"example:Note": {"title": "a part"}}},
            {"op": "link", "reference": "example:Note.folder", "from": "p", "to": "w"},
            {"op": "create", "ref": "q", "types": {"example:Note": {"title": "linkreport pinned part"}}},
            {"op": "link", "reference": "example:Note.folder", "from": "q", "to": "w"},
            {"op": "link", "reference": "example:Doc.pinned", "from": "w", "to": "q"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (w, p) = (id("w"), id("p"));

        // the administrator reads the whole: the hook reports which end is new
        let (code, x) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "sameWholeAs": p, "types": {"example:Note": {"title": "linkreport folder"}}}]}))
            .await;
        assert_eq!((code, x["error_id"].as_str()), (400, Some("example.link_report")), "{x}");
        assert_eq!((x["params"]["end"].as_str(), x["params"]["new"].as_str()), (Some("folder"), Some("id")), "{x}");
        assert!(!x.to_string().contains(&w), "{x}");
        // a clone of the whole: the pinned part's clone is linked from the whole's clone made
        // before it (an incoming link), so the end that does not exist yet is `other`
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "clone", "id": w, "ref": "c"}]})).await;
        assert_eq!((code, x["error_id"].as_str()), (400, Some("example.link_report")), "{x}");
        assert_eq!((x["params"]["end"].as_str(), x["params"]["new"].as_str()), (Some("pinned"), Some("other")), "{x}");

        // a person who reads and writes notes, not documents
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "u", "types": {"base:Person": {"firstName": "N", "lastName": "W"}, "base:PersonAccount": {"login": "notewriter"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let u = v["created"]["u"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/assignments", json!({"profile": "example:noteWriter", "carrier": u})).await;
        assert_eq!(code, 200, "{v}");
        let (_, t) = e.post("/v1/tokens", json!({"account": u})).await;
        let token = t["token"].as_str().unwrap().to_string();
        let post = |body: Value| {
            let (http, url, token) = (e.http.clone(), format!("{}/v1/orders", e.base), token.clone());
            async move {
                let r = http.post(url).bearer_auth(&token).json(&body).send().await.unwrap();
                (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
            }
        };
        let r = e.http.get(format!("{}/v1/objects/{p}", e.base)).bearer_auth(&token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "the person reads the part");
        let r = e.http.get(format!("{}/v1/objects/{w}", e.base)).bearer_auth(&token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "but not its whole");
        // the hook refuses the whole it cannot read: one generic error, nothing of the whole
        for title in ["plain", "bycall"] {
            let (code, x) = post(json!({"ops": [{"op": "create", "ref": "n", "sameWholeAs": p, "types": {"example:Note": {"title": title}}}]})).await;
            assert_eq!((code, x["error_id"].as_str()), (409, Some("create.link_refused")), "{title}: {x}");
            assert!(!x.to_string().contains(&w), "{title}: the answer names no whole: {x}");
            assert!(x["params"].as_object().is_none_or(|m| m.keys().all(|k| k == "op_index")), "{title}: nothing of the hook's: {x}");
        }
        let (code, x) = post(json!({"ops": [{"op": "clone", "id": p, "ref": "c", "types": {"example:Note": {"title": "bycall clone"}}}]})).await;
        assert_eq!((code, x["error_id"].as_str()), (409, Some("clone.link_refused")), "{x}");
        assert!(!x.to_string().contains(&w), "the answer names no whole: {x}");
    });
}

/// Catalog for deletes that take parts of another module along: a module `boxes` (no code) whose
/// boxes hold example documents as parts (over the box module's `boxes:Item.box`, or the example
/// module's own `example:Doc.box`), documents holding notes as parts, delete hooks of the
/// example module on documents (`deleteGuard` before, `deleteLog` after) and notes (`deleteLog`
/// after), and a profile that may delete boxes but reads no documents (a block: a part takes the
/// rights on its whole otherwise).
fn cascade_catalog() -> PathBuf {
    catalog_variant("cascade", |cat| {
        cat["modules"].as_array_mut().unwrap().push(json!({"name": "boxes", "requires": ["base", "example"], "rooms": [],
            "profiles": [{"name": "boxes:boxer", "rights": [{"sign": "+", "art": ["read", "write", "create", "delete"], "types": ["boxes:Box"], "room": "root"},
                {"sign": "block", "art": ["read"], "types": ["example:Doc", "boxes:Item"], "room": "root"}]}],
            "i18n": {}, "mandatory": true}));
        for local in ["Box", "Item"] {
            cat["types"].as_array_mut().unwrap().push(
                json!({"name": format!("boxes:{local}"), "ns": "boxes", "local": local, "abstract": false,
                "extends": null, "attributes": [], "requires": {"mode": "any", "types": []}, "imprintsOn": [],
                "brings": [], "content": null, "textTypes": []}),
            );
        }
        let refs = cat["references"].as_array_mut().unwrap();
        // the box module's own part reference: whatever carries `boxes:Item` goes into a box
        refs.push(json!({"name": "boxes:Item.box",
            "holder": {"type": "boxes:Item", "end": "box", "min": 0, "max": 1},
            "target": {"type": "boxes:Box", "end": "items", "min": 0, "max": null}, "partOf": true, "ordered": false}));
        refs.push(json!({"name": "example:Doc.box",
            "holder": {"type": "example:Doc", "end": "box", "min": 0, "max": 1},
            "target": {"type": "boxes:Box", "end": "docs", "min": 0, "max": null}, "partOf": true, "ordered": false}));
        refs.push(json!({"name": "example:Note.doc",
            "holder": {"type": "example:Note", "end": "doc", "min": 0, "max": 1},
            "target": {"type": "example:Doc", "end": "noteParts", "min": 0, "max": null}, "partOf": true, "ordered": false}));
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        let hooks = ex["hooks"].as_array_mut().unwrap();
        hooks.push(json!({"type": "example:Doc", "on": "delete", "phase": "before", "op": "deleteGuard"}));
        hooks.push(json!({"type": "example:Doc", "on": "delete", "phase": "after", "op": "deleteLog"}));
        hooks.push(json!({"type": "example:Note", "on": "delete", "phase": "after", "op": "deleteLog"}));
    })
}

/// A part deleted with its whole fires the delete hooks of its module unless it hangs at its
/// whole over a part reference of that module: a refusing `before` hook refuses the delete
/// (generically for a part the caller cannot read), `after` hooks run for each such part, also
/// when the object deleted carries a type of the module itself. A cascade over the module's own
/// references fires no hooks for the parts. Kernel objects never become parts over a module's
/// reference.
#[test]
fn delete_hooks_run_for_parts_of_other_modules() {
    rt().block_on(async {
        // `boxes` is mandatory and requires `example`: both are active
        let e = Env::with_catalog(&cascade_catalog(), &db_named("cascade_hooks")).await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "b1", "types": {"boxes:Box": {}}},
            {"op": "create", "ref": "d1", "types": {"example:Doc": {"name": "keep me"}, "boxes:Item": {}}},
            {"op": "link", "reference": "boxes:Item.box", "from": "d1", "to": "b1"},
            {"op": "create", "ref": "b2", "types": {"boxes:Box": {}}},
            {"op": "create", "ref": "d2", "types": {"example:Doc": {"name": "free"}, "boxes:Item": {}}},
            {"op": "link", "reference": "boxes:Item.box", "from": "d2", "to": "b2"},
            {"op": "create", "ref": "n2", "types": {"example:Note": {"title": "in a free doc"}}},
            {"op": "link", "reference": "example:Note.doc", "from": "n2", "to": "d2"},
            {"op": "create", "ref": "d3", "types": {"example:Doc": {"name": "own cascade"}}},
            {"op": "create", "ref": "n3", "types": {"example:Note": {"title": "part one"}}},
            {"op": "create", "ref": "n4", "types": {"example:Note": {"title": "part two"}}},
            {"op": "link", "reference": "example:Note.doc", "from": "n3", "to": "d3"},
            {"op": "link", "reference": "example:Note.doc", "from": "n4", "to": "d3"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (b1, d1, b2, d2, n2, d3, n3, n4) = (id("b1"), id("d1"), id("b2"), id("d2"), id("n2"), id("d3"), id("n3"), id("n4"));
        let logged = |notes: &[String], x: &str| notes.iter().filter(|t| t.starts_with(&format!("deleted {x} "))).cloned().collect::<Vec<_>>();

        // the box takes a document that must be kept: its module refuses the delete of the box
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": b1}]})).await;
        assert_eq!((code >= 400, x["error_id"].as_str()), (true, Some("example.keep")), "{x}");
        let (code, _) = e.get(&format!("/v1/objects/{d1}")).await;
        assert_eq!(code, 200, "the document stays");
        // a free document goes with its box: the after hook runs for it; its note hangs at it
        // over the example module's own reference and runs none
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": b2}]})).await;
        assert_eq!(code, 200, "{x}");
        let notes = e.notes().await;
        assert_eq!(logged(&notes, &d2), vec![format!("deleted {d2} with {b2}")], "{notes:?}");
        assert!(logged(&notes, &n2).is_empty(), "{notes:?}");
        // a document of the module with its notes: only the document's own hook runs
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": d3}]})).await;
        assert_eq!(code, 200, "{x}");
        let notes = e.notes().await;
        assert_eq!(logged(&notes, &d3), vec![format!("deleted {d3} with -")], "{notes:?}");
        assert!(logged(&notes, &n3).is_empty() && logged(&notes, &n4).is_empty(), "no hook for the module's own parts: {notes:?}");

        // the box carries a type of the document's module too, and the document hangs in it over
        // the box module's reference: the guard runs all the same
        let id2 = |v: &Value, k: &str| v["created"][k].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "w", "types": {"boxes:Box": {}, "example:Note": {"title": "a label"}}},
            {"op": "create", "ref": "p", "types": {"example:Doc": {"name": "keep this too"}, "boxes:Item": {}}},
            {"op": "link", "reference": "boxes:Item.box", "from": "p", "to": "w"},
            {"op": "create", "ref": "w2", "types": {"boxes:Box": {}}},
            {"op": "create", "ref": "q", "types": {"example:Doc": {"name": "keep in own"}}},
            {"op": "link", "reference": "example:Doc.box", "from": "q", "to": "w2"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (w, p, w2, q) = (id2(&v, "w"), id2(&v, "p"), id2(&v, "w2"), id2(&v, "q"));
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": w}]})).await;
        assert_eq!((code >= 400, x["error_id"].as_str()), (true, Some("example.keep")), "{x}");
        let (code, _) = e.get(&format!("/v1/objects/{p}")).await;
        assert_eq!(code, 200, "the document stays");
        // over the module's own reference the module guards the link itself: no part hook
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": w2}]})).await;
        assert_eq!(code, 200, "{x}");
        assert!(logged(&e.notes().await, &q).is_empty(), "no hook over the module's own reference");

        // a person who may delete boxes but reads no documents: the refusal names nothing
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [
                {"op": "create", "ref": "u", "types": {"base:Person": {"firstName": "B", "lastName": "X"}, "base:PersonAccount": {"login": "boxer"}}},
                {"op": "create", "ref": "b", "types": {"boxes:Box": {}}},
                {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "keep hidden"}, "boxes:Item": {}}},
                {"op": "link", "reference": "boxes:Item.box", "from": "d", "to": "b"}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let (u, b, d) = (v["created"]["u"].as_str().unwrap().to_string(), v["created"]["b"].as_str().unwrap().to_string(), v["created"]["d"].as_str().unwrap().to_string());
        let (code, v) = e.post("/v1/assignments", json!({"profile": "boxes:boxer", "carrier": u})).await;
        assert_eq!(code, 200, "{v}");
        let (_, t) = e.post("/v1/tokens", json!({"account": u})).await;
        let token = t["token"].as_str().unwrap().to_string();
        let r = e.http.get(format!("{}/v1/objects/{d}", e.base)).bearer_auth(&token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "the person reads no documents");
        let r = e.http.post(format!("{}/v1/orders", e.base)).bearer_auth(&token).json(&json!({"ops": [{"op": "delete", "id": b}]})).send().await.unwrap();
        let code = r.status().as_u16();
        let x: Value = r.json().await.unwrap_or(Value::Null);
        assert_eq!((code, x["error_id"].as_str()), (409, Some("delete.part_refused")), "{x}");
        assert!(!x.to_string().contains(&d), "the part is not named: {x}");
        let (code, _) = e.get(&format!("/v1/objects/{d}")).await;
        assert_eq!(code, 200, "the document stays");

        // a room never becomes a part over a module's reference (its delete has rules of its own)
        let (_, rooms) = e.get("/v1/rooms").await;
        let root = rooms["root"].as_str().unwrap().to_string();
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [
                {"op": "create", "ref": "r", "room": root, "types": {"base:Room": {"name": "a room as a part"}}},
                {"op": "attach", "id": "r", "type": "example:Doc", "values": {"name": "room doc"}},
                {"op": "create", "ref": "w", "types": {"boxes:Box": {}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let (r, w) = (v["created"]["r"].as_str().unwrap().to_string(), v["created"]["w"].as_str().unwrap().to_string());
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:Doc.box", "from": r, "to": w}]})).await;
        assert_eq!((code, x["error_id"].as_str(), x["params"]["type"].as_str()), (409, Some("partOf.kernel_object"), Some("base:Room")), "{x}");
        // nor does a room that is a folder over the kernel's `base:Folder.of` (a coincident
        // structure is a part of nothing)
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "f", "room": root, "types": {"base:Room": {"name": "a folder room"}, "base:Folder": {"name": "a folder room"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let f = v["created"]["f"].as_str().unwrap().to_string();
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "link", "reference": "base:Folder.of", "from": f, "to": w}]})).await;
        assert_eq!((code, x["error_id"].as_str()), (409, Some("folder.two_wholes")), "{x}");
        let (code, x) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": w}]})).await;
        assert_eq!(code, 200, "{x}");
        for x in [&r, &f] {
            let (code, _) = e.get(&format!("/v1/objects/{x}")).await;
            assert_eq!(code, 200, "the room stays");
        }
    });
}

/// A `link` with `replace: true` at a full end: the link it ends fires the unlink hooks (as an
/// explicit unlink), the new one the link hooks.
#[test]
fn a_replacing_link_fires_unlink_and_link_hooks() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "a", "types": {"example:Note": {"title": "linkhook replace a"}}},
            {"op": "create", "ref": "b", "types": {"example:Note": {"title": "linkhook replace b"}}},
            {"op": "create", "ref": "c", "types": {"example:Note": {"title": "linkhook replace c"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "a", "to": "b"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (a, b, c) = (id("a"), id("b"), id("c"));
        // a note has one parent: the plain link is refused
        let (code, x) =
            e.post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:Note.parent", "from": a, "to": c}]})).await;
        assert_eq!(code, 409, "{x}");
        let (code, x) = e
            .post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:Note.parent", "from": a, "to": c, "replace": true}]}))
            .await;
        assert_eq!(code, 200, "{x}");
        let notes = e.notes().await;
        assert!(notes.contains(&format!("unlink children {b} {a}")), "the unlink hook at `children` of the old parent ran: {notes:?}");
        assert!(notes.contains(&format!("link parent {a} {c}")), "the link hook at `parent` ran: {notes:?}");
        let (_, ends) = e.get(&format!("/v1/objects/{a}/ends/parent")).await;
        assert_eq!(ends.as_array().map(|l| l.iter().map(|o| o["id"].clone()).collect::<Vec<_>>()), Some(vec![json!(c)]), "{ends}");
    });
}

/// A `link` with `replace: true` whose old link lies in a protected room is refused with
/// `room.protected` (naming the room), as an explicit unlink there, before any hook hears of it.
#[test]
fn a_replacing_link_in_a_protected_room_is_refused_as_protected() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "r", "room": rooms["root"], "types": {"base:Room": {"name": "replace vault"}}},
            {"op": "create", "ref": "a", "room": "r", "types": {"example:Note": {"title": "protected replace a"}}},
            {"op": "create", "ref": "b", "room": "r", "types": {"example:Note": {"title": "protected replace b"}}},
            {"op": "create", "ref": "c", "room": "r", "types": {"example:Note": {"title": "protected replace c"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "a", "to": "b"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (r, a, b, c) = (id("r"), id("a"), id("b"), id("c"));
        let (code, x) = e.post(&format!("/v1/rooms/{r}/protect"), json!({})).await;
        assert_eq!(code, 200, "{x}");
        let (code, x) = e
            .post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:Note.parent", "from": a, "to": c, "replace": true}]}))
            .await;
        assert_eq!((code, x["error_id"].as_str(), x["params"]["room"].as_str()), (403, Some("room.protected"), Some(r.as_str())), "{x}");
        assert!(!e.notes().await.contains(&format!("unlink children {b} {a}")), "no hook heard of it");
    });
}

#[test]
fn hooks_on_links_and_at_the_end_of_the_order() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "a", "types": {"example:Note": {"title": "linkhook a"}}},
            {"op": "create", "ref": "b", "types": {"example:Note": {"title": "linkhook b"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "a", "to": "b"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (a, b) = (v["created"]["a"].as_str().unwrap().to_string(), v["created"]["b"].as_str().unwrap().to_string());
        let notes = e.notes().await;
        assert!(notes.contains(&format!("link parent {a} {b}")), "the link hook at `parent` ran: {notes:?}");
        // unlink without link id: the hook at `children` of b
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "unlink", "id": b, "end": "children"}]})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&format!("unlink children {b} {a}")), "the unlink hook at `children` ran: {notes:?}");

        // phase commit: sees the end state (the link made later in the order) and may refuse
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "needsparent alone"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.no_parent")), "{v}");
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "n", "types": {"example:Note": {"title": "needsparent with"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "n", "to": b}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": a, "types": {"example:Note": {"title": "veto now"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.veto")), "{v}");
        let (_, v) = e.get(&format!("/v1/objects/{a}")).await;
        assert_eq!(title_of(&v), "linkhook a", "the refused order left nothing");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "commitwrite"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.read_only")), "a commit hook only reads: {v}");

        // a leave caused by a delete carries the old state
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "d", "types": {"example:Note": {"title": "gone soon", "status": "done"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let d = v["created"]["d"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": d}]})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&format!("old {d} gone soon parents 0")), "the leave hook saw the deleted note: {notes:?}");
    });
}

#[test]
fn upgrading_a_module_removes_browser_code_the_new_package_no_longer_carries() {
    use i3cm_server::install::{Trust, install_with};
    rt().block_on(async {
        let db = db_named("ui_upgrade_test");
        let root = root();
        let work = std::env::temp_dir().join(format!("i3cm-ui-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let repo = work.join("test-module");
        let copy = |from: &Path, to: &Path| {
            let st = Command::new("cp").arg("-R").arg(from).arg(to).status().unwrap();
            assert!(st.success());
        };
        std::fs::create_dir_all(&work).unwrap();
        copy(&root.join("tools/typecat/test/fixtures/test-module"), &repo);
        let pack = |version: &str| {
            let st = Command::new("node")
                .arg(root.join("tools/typecat/pack.mjs"))
                .arg(root.join("types"))
                .arg(&repo)
                .args(["--version", version, "--out"])
                .arg(work.join("dist"))
                .status()
                .unwrap();
            assert!(st.success());
            work.join(format!("dist/test-{version}.tar.gz"))
        };
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let dev = Trust::build("", &[], "", None, true);
        install_with(&db, &i3cm_server::default_catalog(), &mods, &pack("0.1.0"), &dev).await.unwrap();
        assert!(mods.join("ui/test/hello.js").is_file() && mods.join("ui/test/test.js").is_file());
        // 0.2.0 has no hello.ts any more
        std::fs::remove_file(repo.join("i3cm/ui/hello.ts")).unwrap();
        std::fs::write(repo.join("i3cm/ui/test.ts"), "import { I3cmElement } from \"@i3cm/ui\";\ncustomElements.define(\"test-hello\", class extends I3cmElement {});\n").unwrap();
        install_with(&db, &i3cm_server::default_catalog(), &mods, &pack("0.2.0"), &dev).await.unwrap();
        assert!(mods.join("ui/test/test.js").is_file());
        assert!(!mods.join("ui/test/hello.js").exists(), "removed file of the old version is gone");
        assert!(!mods.join("src/test/i3cm/ui/hello.ts").exists(), "old sources too");
        assert!(mods.join("ui/test.html").is_file());
        // another module's template: pack refuses it, and a package carrying it is not installed
        std::fs::write(repo.join("i3cm/ui/dms.html"), "<template></template>").unwrap();
        let st = Command::new("node").arg(root.join("tools/typecat/pack.mjs")).arg(root.join("types")).arg(&repo).args(["--version", "0.3.0", "--out"]).arg(work.join("dist")).output().unwrap();
        assert!(!st.status.success() && String::from_utf8_lossy(&st.stderr).contains("dms.html"), "pack refuses a foreign template");
        std::fs::remove_file(repo.join("i3cm/ui/dms.html")).unwrap();
        let good = std::fs::read(pack("0.3.0")).unwrap();
        let foreign = repack_with(&good, "ui/dms.html", b"<template>taken over</template>");
        let bad = work.join("dist/test-0.3.1.tar.gz");
        std::fs::write(&bad, foreign).unwrap();
        std::fs::write(mods.join("ui/dms.html"), "original").unwrap();
        let e = install_with(&db, &i3cm_server::default_catalog(), &mods, &bad, &dev).await.unwrap_err();
        assert!(e.to_string().contains("outside the module's own places"), "{e}");
        assert_eq!(std::fs::read_to_string(mods.join("ui/dms.html")).unwrap(), "original");
        // an attribute declared again with another value type: its old column stays, so the
        // install is refused instead of storing numbers in a text column
        std::fs::write(repo.join("i3cm/types/greeting.ts"), "import { ns, indexed } from \"@i3cm/lib\";\n\n/** Something to greet. */\n@ns(\"test\")\nexport class Greeting {\n  @indexed label!: boolean;\n}\n").unwrap();
        let e = install_with(&db, &i3cm_server::default_catalog(), &mods, &pack("0.4.0"), &dev).await.unwrap_err();
        assert!(e.to_string().contains("attribute.type_changed") && e.to_string().contains("label"), "{e}");
        assert!(e.to_string().starts_with("attribute.type_changed:"), "the error id leads the message (the operator surface answers with it): {e}");
        // a system column of the table is no earlier attribute: no attribute.type_changed for it
        std::fs::write(repo.join("i3cm/types/greeting.ts"), "import { ns, indexed } from \"@i3cm/lib\";\n\n/** Something to greet. */\n@ns(\"test\")\nexport class Greeting {\n  @indexed label!: string;\n  xmin?: string;\n}\n").unwrap();
        let e = install_with(&db, &i3cm_server::default_catalog(), &mods, &pack("0.5.0"), &dev).await.unwrap_err();
        assert!(!e.to_string().contains("attribute.type_changed"), "{e}");
    })
}

/// A type whose supertypes change while objects carry it is refused at install
/// (`install.supertype_changed`): the objects have no row in a new supertype's table. Without
/// objects, or with the chain unchanged, the install goes through.
#[test]
fn a_changed_supertype_of_a_type_with_objects_is_refused_at_install() {
    use i3cm_server::install::{Trust, install_with};
    rt().block_on(async {
        let db = db_named("supertype_change_test");
        let root = root();
        let work = std::env::temp_dir().join(format!("i3cm-supertype-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let repo = work.join("test-module");
        std::fs::create_dir_all(&work).unwrap();
        let st = Command::new("cp").arg("-R").arg(root.join("tools/typecat/test/fixtures/test-module")).arg(&repo).status().unwrap();
        assert!(st.success());
        let pack = |version: &str| {
            let st = Command::new("node")
                .arg(root.join("tools/typecat/pack.mjs"))
                .arg(root.join("types"))
                .arg(&repo)
                .args(["--version", version, "--out"])
                .arg(work.join("dist"))
                .status()
                .unwrap();
            assert!(st.success());
            work.join(format!("dist/test-{version}.tar.gz"))
        };
        let types = |src: &str| std::fs::write(repo.join("i3cm/types/greeting.ts"), src).unwrap();
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let dev = Trust::build("", &[], "", None, true);
        let cat = i3cm_server::default_catalog();
        install_with(&db, &cat, &mods, &pack("0.1.0"), &dev).await.unwrap();
        // no object carries test:Greeting yet: a new supertype is allowed
        types("import { ns, indexed } from \"@i3cm/lib\";\n\n/** Something said. */\n@ns(\"test\")\nexport class Salutation {\n  words?: string;\n}\n\n/** Something to greet. */\n@ns(\"test\")\nexport class Greeting extends Salutation {\n  @indexed label!: string;\n}\n");
        install_with(&db, &cat, &mods, &pack("0.2.0"), &dev).await.unwrap();
        // an object of test:Greeting (in some tenant)
        let (c, conn) = tokio_postgres::connect(&db, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        c.execute(
            "INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) VALUES ($1,$2,'test:Greeting',false,1)",
            &[&uuid::Uuid::new_v4(), &uuid::Uuid::new_v4()],
        )
        .await
        .unwrap();
        // the chain unchanged, an attribute more: installed
        types("import { ns, indexed } from \"@i3cm/lib\";\n\n/** Something said. */\n@ns(\"test\")\nexport class Salutation {\n  words?: string;\n}\n\n/** Something to greet. */\n@ns(\"test\")\nexport class Greeting extends Salutation {\n  @indexed label!: string;\n  note?: string;\n}\n");
        install_with(&db, &cat, &mods, &pack("0.3.0"), &dev).await.unwrap();
        // the supertype dropped: refused, and nothing of 0.4.0 is installed
        types("import { ns, indexed } from \"@i3cm/lib\";\n\n/** Something said. */\n@ns(\"test\")\nexport class Salutation {\n  words?: string;\n}\n\n/** Something to greet. */\n@ns(\"test\")\nexport class Greeting {\n  @indexed label!: string;\n  note?: string;\n}\n");
        let e = install_with(&db, &cat, &mods, &pack("0.4.0"), &dev).await.unwrap_err();
        assert!(e.to_string().starts_with("install.supertype_changed:") && e.to_string().contains("test:Greeting"), "{e}");
        let v: String = c.query_one("SELECT version FROM module_install WHERE name='test'", &[]).await.unwrap().get(0);
        assert_eq!(v, "0.3.0");
        // another supertype further up the chain counts as a change too
        types("import { ns, indexed } from \"@i3cm/lib\";\n\n/** Something said. */\n@ns(\"test\")\nexport class Utterance {\n  tone?: string;\n}\n\n/** Something said. */\n@ns(\"test\")\nexport class Salutation extends Utterance {\n  words?: string;\n}\n\n/** Something to greet. */\n@ns(\"test\")\nexport class Greeting extends Salutation {\n  @indexed label!: string;\n  note?: string;\n}\n");
        let e = install_with(&db, &cat, &mods, &pack("0.5.0"), &dev).await.unwrap_err();
        assert!(e.to_string().starts_with("install.supertype_changed:") && e.to_string().contains("test:Greeting"), "{e}");
    })
}

/// The one change of supertypes allowed for a type with objects: `base:Folder` added on top of
/// its chain (the module sync then moves its objects). Not for a type whose objects are rooms
/// (`folder.attach_room`); any other change stays refused (`install.supertype_changed`).
#[test]
fn base_folder_may_be_added_on_top_of_a_type_with_objects() {
    use i3cm_server::install::{Trust, install_with};
    rt().block_on(async {
        let db = db_named("supertype_folder_test");
        let root = root();
        let work = std::env::temp_dir().join(format!("i3cm-supertype-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let repo = work.join("test-module");
        std::fs::create_dir_all(&work).unwrap();
        let st = Command::new("cp").arg("-R").arg(root.join("tools/typecat/test/fixtures/test-module")).arg(&repo).status().unwrap();
        assert!(st.success());
        let pack = |version: &str| {
            let st = Command::new("node")
                .arg(root.join("tools/typecat/pack.mjs"))
                .arg(root.join("types"))
                .arg(&repo)
                .args(["--version", version, "--out"])
                .arg(work.join("dist"))
                .status()
                .unwrap();
            assert!(st.success());
            work.join(format!("dist/test-{version}.tar.gz"))
        };
        // `greeting` and `plaque`: the `extends` of each, if any
        let types = |greeting: &str, plaque: &str| {
            std::fs::write(
                repo.join("i3cm/types/greeting.ts"),
                format!(
                    "import {{ ns, indexed }} from \"@i3cm/lib\";\nimport {{ Folder }} from \"@i3cm/base\";\n\n/** Something said. */\n@ns(\"test\")\nexport class Salutation {{\n  words?: string;\n}}\n\n/** Something to greet. */\n@ns(\"test\")\nexport class Greeting {greeting}{{\n  @indexed label!: string;\n}}\n\n/** A sign. */\n@ns(\"test\")\nexport class Plaque {plaque}{{\n  text?: string;\n}}\n"
                ),
            )
            .unwrap()
        };
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let dev = Trust::build("", &[], "", None, true);
        let cat = i3cm_server::default_catalog();
        types("", "");
        install_with(&db, &cat, &mods, &pack("0.1.0"), &dev).await.unwrap();
        // a greeting, and a plaque that is a room as well (in some tenant)
        let (c, conn) = tokio_postgres::connect(&db, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        let tenant = uuid::Uuid::new_v4();
        let plaque = uuid::Uuid::new_v4();
        for (id, t) in [(uuid::Uuid::new_v4(), "test:Greeting"), (plaque, "test:Plaque"), (plaque, "base:Room")] {
            c.execute(
                "INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) VALUES ($1,$2,$3,false,1)",
                &[&tenant, &id, &t],
            )
            .await
            .unwrap();
        }
        let version = || async { c.query_one("SELECT version FROM module_install WHERE name='test'", &[]).await.unwrap().get::<_, String>(0) };
        // the plaque is a room: its type does not become a folder type
        types("", "extends Folder ");
        let e = install_with(&db, &cat, &mods, &pack("0.2.0"), &dev).await.unwrap_err();
        assert!(e.to_string().starts_with("folder.attach_room:") && e.to_string().contains("test:Plaque"), "{e}");
        assert_eq!(version().await, "0.1.0");
        // the greeting becomes a folder type
        types("extends Folder ", "");
        install_with(&db, &cat, &mods, &pack("0.3.0"), &dev).await.unwrap();
        assert_eq!(version().await, "0.3.0");
        // taken back, or another supertype: refused as before
        types("", "");
        let e = install_with(&db, &cat, &mods, &pack("0.4.0"), &dev).await.unwrap_err();
        assert!(e.to_string().starts_with("install.supertype_changed:") && e.to_string().contains("test:Greeting"), "{e}");
        types("extends Folder ", "extends Salutation ");
        let e = install_with(&db, &cat, &mods, &pack("0.5.0"), &dev).await.unwrap_err();
        assert!(e.to_string().starts_with("install.supertype_changed:") && e.to_string().contains("test:Plaque"), "{e}");
        assert_eq!(version().await, "0.3.0");
    })
}

/// A package with one more file (listed in SHA256SUMS), as a foreign packer could build it.
fn repack_with(pkg: &[u8], name: &str, data: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    use std::io::Read;
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(pkg));
    for e in ar.entries().unwrap() {
        let mut e = e.unwrap();
        let n = e.path().unwrap().to_string_lossy().to_string();
        let mut b = vec![];
        e.read_to_end(&mut b).unwrap();
        files.push((n, b));
    }
    files.retain(|(n, _)| n != "SHA256SUMS" && n != name);
    files.push((name.to_string(), data.to_vec()));
    let sums: String = files.iter().map(|(n, d)| format!("{}  {n}\n", hex::encode(sha2::Sha256::digest(d)))).collect();
    files.push(("SHA256SUMS".into(), sums.into_bytes()));
    let mut b = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
    for (n, d) in &files {
        let mut h = tar::Header::new_gnu();
        h.set_size(d.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, n, d.as_slice()).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

#[test]
fn review_fixes_events_in_new_rooms_purge_guards_filters_list_preview_and_lock_hint() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, me) = e.get("/v1/me").await;
        let admin = uuid::Uuid::parse_str(me["id"].as_str().or(me["account"].as_str()).unwrap()).unwrap();
        // a subscriber's context loaded before a room exists still sees events from inside it
        let mut old = e.store.ctx(e.tenant, admin).await.unwrap();
        let head = e.store.filter_event_head(&old, "example:open").await.unwrap();
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "r", "types": {"base:Room": {"name": "fresh"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "r", "to": rooms["example"]},
            {"op": "create", "ref": "n", "room": "r", "types": {"example:Note": {"title": "in a new room", "status": "open"}}}
        ]})).await;
        assert_eq!(code, 200, "{v}");
        let (room, note) = (v["created"]["r"].as_str().unwrap().to_string(), v["created"]["n"].as_str().unwrap().to_string());
        let page = e.store.filter_events(&mut old, "example:open", head).await.unwrap();
        assert!(page.events.iter().any(|x| x.id.to_string() == note), "event from the new room reaches the old context: {:?}", page.events);

        // purge: a room that holds objects stays, a module carrier stays
        let tname: String = e.store.client().await.unwrap().query_one("SELECT name FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
        let err = e.store.purge_object(&tname, uuid::Uuid::parse_str(&room).unwrap(), Some(&tname), "test").await.unwrap_err();
        assert_eq!(err.error_id, "purge.room_in_use", "{err:?}");
        // a room that holds only a child room stays too, the child would lose its parent
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "p", "types": {"base:Room": {"name": "outer"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "p", "to": rooms["example"]},
            {"op": "create", "ref": "c", "types": {"base:Room": {"name": "inner"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "c", "to": "p"}
        ]})).await;
        assert_eq!(code, 200, "{v}");
        let (outer, inner) = (uuid::Uuid::parse_str(v["created"]["p"].as_str().unwrap()).unwrap(), uuid::Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap());
        let err = e.store.purge_object(&tname, outer, Some(&tname), "test").await.unwrap_err();
        assert_eq!(err.error_id, "purge.room_in_use", "{err:?}");
        e.store.purge_object(&tname, inner, Some(&tname), "test").await.unwrap();
        e.store.purge_object(&tname, outer, Some(&tname), "test").await.unwrap();
        let carrier: uuid::Uuid = e.store.client().await.unwrap().query_one("SELECT account FROM module_carrier WHERE tenant_id=$1 LIMIT 1", &[&e.tenant]).await.unwrap().get(0);
        let err = e.store.purge_object(&tname, carrier, Some(&tname), "test").await.unwrap_err();
        assert_eq!(err.error_id, "purge.carrier_in_use", "{err:?}");
        // a purged account takes its locks, uploads, drone errors and idempotent answers along
        let (pid, _pt) = person(&e, &format!("gone-{}", uuid::Uuid::new_v4()), &["example:writer"]).await;
        let puid = uuid::Uuid::parse_str(&pid).unwrap();
        {
            let c = e.store.client().await.unwrap();
            let nid = uuid::Uuid::parse_str(&note).unwrap();
            c.execute("INSERT INTO lease (tenant_id, id, object_id, mode, holder, expires_at) VALUES ($1,'lk_gone',$3,'write',$2, now() + interval '10 minutes')", &[&e.tenant, &puid, &nid]).await.unwrap();
            c.execute("INSERT INTO upload (id, tenant_id, account, state, expires_at) VALUES ('upl_gone',$1,$2,'open', now() + interval '1 hour')", &[&e.tenant, &puid]).await.unwrap();
            c.execute("INSERT INTO drone_error (tenant_id, account, error_id, description) VALUES ($1,$2,'x','y')", &[&e.tenant, &puid]).await.unwrap();
            c.execute("INSERT INTO idempotency (tenant_id, account, key, scope, body_sha, state) VALUES ($1,$2,'k','orders','s','done')", &[&e.tenant, &puid]).await.unwrap();
        }
        e.store.purge_object(&tname, puid, Some(&tname), "test").await.unwrap();
        let c = e.store.client().await.unwrap();
        for (t, col) in [("lease", "holder"), ("upload", "account"), ("drone_error", "account"), ("idempotency", "account")] {
            let n: i64 = c.query_one(&format!("SELECT count(*) FROM {t} WHERE tenant_id=$1 AND {col}=$2"), &[&e.tenant, &puid]).await.unwrap().get(0);
            assert_eq!(n, 0, "{t} of the purged account");
        }

        // named filters are listed; a clone generator shows its next run without running
        let (code, f) = e.get("/v1/filters").await;
        assert_eq!(code, 200, "{f}");
        assert!(f["filters"].as_array().unwrap().iter().any(|x| x["name"] == "example:open" && x["events"] == true), "{f}");
        let (code, g) = e.post("/v1/generators", json!({"rrule": "FREQ=MONTHLY", "target": {"clone": true, "room": rooms["example"]}, "rules": {"title": "Closing {month}"}})).await;
        assert_eq!(code, 200, "{g}");
        let gid = g["id"].as_str().unwrap().to_string();
        let (code, t) = e.post(&format!("/v1/generators/{gid}/templates"), json!({"types": {"example:Note": {"status": "open"}}})).await;
        assert_eq!(code, 200, "{t}");
        let (code, p) = e.get(&format!("/v1/generators/{gid}/preview?count=3")).await;
        assert_eq!(code, 200, "{p}");
        assert_eq!(p["next"].as_array().unwrap().len(), 3, "{p}");
        assert!(p["ops"][0]["types"]["example:Note"]["title"].as_str().unwrap().starts_with("Closing "), "{p}");
        assert_eq!(p["run"], 1);

        // lock.held names your own lock when you forgot to present it
        let (code, lk) = e.post("/v1/locks", json!({"objects": [note], "ttl": 60})).await;
        assert_eq!(code, 200, "{lk}");
        let lock = lk["lock"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": note, "types": {"example:Note": {"title": "x"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("lock.held")), "{v}");
        assert!(v["hint"].as_str().unwrap().contains(&lock), "{v}");
        assert_eq!(v["params"]["lock"].as_str(), Some(lock.as_str()));

        // bytes that exist as a blob are staged anyway: if the collector removes the old blob
        // before the order commits, the staged copy brings it back
        if let Some(fs) = e.store.files_opt() {
            let data = format!("restore me {}", uuid::Uuid::new_v4());
            let (first, sha) = fs.stage_bytes(data.as_bytes()).await.unwrap();
            fs.promote(first.as_deref().unwrap(), &sha).unwrap();
            let (again, _) = fs.stage_bytes(data.as_bytes()).await.unwrap();
            let again = again.expect("staged although the blob exists");
            std::fs::remove_file(fs.blob_path(&sha)).unwrap();
            fs.promote(&again, &sha).unwrap();
            assert!(fs.has(&sha), "the staged copy restored the blob");
        }
    });
}

/// Catalog with a profile that writes rooms below the example room (for the module's carrier).
fn r_catalog() -> PathBuf {
    catalog_variant("r", |cat| {
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        ex["profiles"].as_array_mut().unwrap().push(json!({"name": "example:roomKeeper", "includes": [], "guardian": false, "rights": [
            {"sign": "+", "art": ["read", "write", "create", "place", "remove"], "types": ["base:Room"], "room": "example"}]}));
    })
}

fn r_db() -> String {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| db_named("r_test")).clone()
}

/// Module code moving rooms through `order()` as its carrier: write on rooms below the module's
/// room brings `place` and `remove` there (transitional), nothing above it; several operations
/// in one order of the module are checked one by one.
#[test]
fn module_code_moves_rooms_as_its_carrier() {
    rt().block_on(async {
        let e = Env::with_catalog(&r_catalog(), &r_db()).await;
        e.activate().await;
        let sys = e.store.module_carrier(e.tenant, "example", "example:system").await.unwrap();
        let (code, v) = e.post("/v1/assignments", json!({"profile": "example:roomKeeper", "carrier": sys})).await;
        assert_eq!(code, 200, "{v}");
        let (_, rooms) = e.get("/v1/rooms").await;
        let home = rooms["example"].as_str().unwrap().to_string();
        let root: uuid::Uuid =
            e.store.client().await.unwrap().query_one("SELECT root_room FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "a", "room": home, "types": {"base:Room": {"name": "ra"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "a", "to": home},
            {"op": "create", "ref": "b", "room": home, "types": {"base:Room": {"name": "rb"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "b", "to": home}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (a, b) = (v["created"]["a"].as_str().unwrap().to_string(), v["created"]["b"].as_str().unwrap().to_string());
        // a under b, and a new room under a, in one order of the carrier
        let (code, v) = e
            .op(
                "orderAsSystem",
                json!({"order": {"ops": [
            {"op": "unlink", "id": a, "end": "parent"},
            {"op": "link", "reference": "base:Room.parent", "from": a, "to": b},
            {"op": "create", "ref": "n", "room": home, "types": {"base:Room": {"name": "rn"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "n", "to": a}]}}),
            )
            .await;
        assert_eq!(code, 200, "the carrier moves rooms below its room: {v}");
        // above its room it has no rights: the whole order goes back
        let (code, v) = e
            .op(
                "orderAsSystem",
                json!({"order": {"ops": [
            {"op": "unlink", "id": b, "end": "parent"},
            {"op": "link", "reference": "base:Room.parent", "from": b, "to": root.to_string()}]}}),
            )
            .await;
        assert_ne!(code, 200, "{v}");
        assert!(v.to_string().contains("rights.denied"), "{v}");
        let (_, path) = e.get(&format!("/v1/rooms/{b}/path")).await;
        assert!(path.to_string().contains(&home), "b stays below the example room: {path}");
    });
}

/// A user function at a node runs the operation it names in the caller's identity, with the node
/// as `_context` (set by the kernel); a function with a url, an unknown one, or a node the caller
/// cannot read is refused. `locate` names the chain of nodes above objects.
#[test]
fn user_functions_run_at_their_node_and_locate_finds_nodes() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "with functions"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["n"].as_str().unwrap().to_string();
        let node = format!("o:{id}");
        let (code, v) = e.get(&format!("/v1/aspects/example:notes/node?node={node}")).await;
        assert_eq!(code, 200, "{v}");
        let fs = v["functions"].as_array().unwrap();
        assert!(fs.iter().any(|f| f["name"] == "echo" && f["op"] == "example:echo" && f.get("url").is_none()), "{v}");
        assert!(fs.iter().any(|f| f["name"] == "help" && f["url"] == "/modules/example/help"), "{v}");
        let (code, v) = e
            .post(&format!("/v1/aspects/example:notes/function?node={node}&name=echo"), json!({"x": 1, "_context": {"object": "forged"}}))
            .await;
        assert_eq!(code, 200, "{v}");
        let ctx = &v["params"]["_context"];
        assert_eq!(
            (ctx["aspect"].as_str(), ctx["node"].as_str(), ctx["object"].as_str(), ctx["type"].as_str()),
            (Some("example:notes"), Some(node.as_str()), Some(id.as_str()), Some("example:Note")),
            "the kernel's context: {v}"
        );
        assert_eq!(v["params"]["x"], 1, "{v}");
        let (code, v) = e.post(&format!("/v1/aspects/example:notes/function?node={node}&name=help"), json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("aspect.unknown_function")), "{v}");
        let (code, v) = e.post(&format!("/v1/aspects/example:notes/function?node={node}&name=nope"), json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("aspect.unknown_function")), "{v}");
        let (code, v) = e.post(&format!("/v1/aspects/example:notes/function?node={node}&name=echo"), json!([1])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("aspect.bad_params")), "{v}");
        // the operation called directly gets no `_context` of the caller's
        let (code, v) = e.op("echo", json!({"_context": {"object": "forged"}, "y": 2})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v["params"].get("_context").is_none() && v["params"]["y"] == 2, "{v}");
        let many: Vec<String> = (0..101).map(|_| uuid::Uuid::new_v4().to_string()).collect();
        let (code, v) = e.post("/v1/aspects/example:notes/locate", json!({"ids": many})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("aspect.too_many_ids")), "{v}");
        // a person who cannot read the note cannot run its functions
        let (_, tok) = person(&e, "nofunctions", &[]).await;
        let (code, _) =
            call(&e, reqwest::Method::POST, &tok, &format!("/v1/aspects/example:notes/function?node={node}&name=echo"), Some(json!({})))
                .await;
        assert_eq!(code, 404);
        // locate: the chain above the note; unknown or unreadable objects are null
        let other = uuid::Uuid::new_v4().to_string();
        let (code, v) = e.post("/v1/aspects/example:notes/locate", json!({"ids": [id, other]})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v[&id].as_array().and_then(|c| c.last()).and_then(|n| n["node"].as_str()), Some(node.as_str()), "{v}");
        assert!(v[&other].is_null(), "{v}");
        let (_, v) = call(&e, reqwest::Method::POST, &tok, "/v1/aspects/example:notes/locate", Some(json!({"ids": [id]}))).await;
        assert!(v[&id].is_null(), "not readable for this person: {v}");
    });
}

/// An operation for hooks only runs as a hook, never by request or by a call of other module code,
/// whatever parameters (`phase`, `on`) the caller passes.
#[test]
fn hook_only_operations_run_only_as_hooks() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) =
            e.op("onUpdate", json!({"phase": "after", "on": "update", "type": "example:Note", "id": uuid::Uuid::new_v4()})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.hook_only")), "{v}");
        let (code, v) = e.op("callAny", json!({"op": "example:onUpdate", "params": {"phase": "after"}})).await;
        assert_ne!(code, 200, "{v}");
        assert!(v.to_string().contains("module.hook_only"), "{v}");
        // as a hook it runs: an update whose title asks the hook to fail is refused by it
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "fine"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let id = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"title": "please fail"}}}]})).await;
        assert!(v.to_string().contains("example.after_failed"), "the hook ran: {code} {v}");
    });
}

#[test]
fn commit_hooks_list_their_triggers_and_leave_hooks_get_the_old_references() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        // one commit hook per object, every trigger listed
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "n", "types": {"example:Note": {"title": "whytriggered"}}},
            {"op": "update", "id": "n", "types": {"example:Note": {"author": "x"}}}]}),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.triggers")), "{v}");
        let mut ons: Vec<String> = v["params"]["on"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        ons.sort();
        assert_eq!(ons, vec!["create".to_string(), "update".to_string()], "{v}");
        // every event counts, also the same event twice: the triggers are the order's sequence
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "n", "types": {"example:Note": {"title": "whytriggered"}}},
            {"op": "update", "id": "n", "types": {"example:Note": {"author": "x"}}},
            {"op": "update", "id": "n", "types": {"example:Note": {"author": "y"}}}]}),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.triggers")), "{v}");
        let ons: Vec<&str> = v["params"]["on"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
        assert_eq!(ons, vec!["create", "update", "update"], "{v}");
        // a leave caused by a delete carries the references the object had
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "p", "types": {"example:Note": {"title": "the parent"}}},
            {"op": "create", "ref": "d", "types": {"example:Note": {"title": "child gone", "status": "done"}}},
            {"op": "link", "reference": "example:Note.parent", "from": "d", "to": "p"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let d = v["created"]["d"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": d}]})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&format!("old {d} child gone parents 1")), "the leave hook saw the old reference: {notes:?}");
    });
}

/// Acceptance 43 (hooks): a regular save of the online office runs the content hooks of module
/// code, an autosave does not.
#[test]
fn wopi_save_runs_content_hooks_autosave_does_not() {
    rt().block_on(async {
        use base64::Engine as _;
        let e = Env::new().await;
        e.activate().await;
        let key = ring::signature::RsaKeyPair::from_der(include_bytes!("fixtures/wopi-test-key.der")).unwrap();
        // modulus and exponent from the PKCS#1 key: let the kernel's discovery parser read them
        // from a discovery document built here
        let (n, x) = {
            use ring::signature::KeyPair;
            let der = key.public_key().as_ref().to_vec();
            let mut at = if der[1] & 0x80 != 0 { 2 + (der[1] & 0x7f) as usize } else { 2 };
            let mut int = || {
                at += 1;
                let mut len = der[at] as usize;
                at += 1;
                if len & 0x80 != 0 {
                    let k = len & 0x7f;
                    len = der[at..at + k].iter().fold(0, |a, b| (a << 8) | *b as usize);
                    at += k;
                }
                let v: Vec<u8> = der[at..at + len].iter().copied().skip_while(|b| *b == 0).collect();
                at += len;
                v
            };
            (int(), int())
        };
        let b64 = |v: &[u8]| base64::engine::general_purpose::STANDARD.encode(v);
        let xml = format!(r#"<wopi-discovery><proof-key value="" modulus="{}" exponent="{}"/></wopi-discovery>"#, b64(&n), b64(&x));
        let (current, old) = i3cm_api::wopi::parse_discovery(&xml).unwrap();
        let public = "https://erp.example.test";
        i3cm_api::wopi::configure(i3cm_api::wopi::WopiConfig {
            public_url: public.into(),
            mode: i3cm_api::wopi::ProofMode::Enforce,
            current,
            old,
            actions: vec![i3cm_api::wopi::Action {
                ext: "txt".into(),
                name: "edit".into(),
                urlsrc: "https://office.example.test/edit?".into(),
            }],
        });
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "doc"}}},
            {"op": "content", "id": "d", "mediaType": "text/plain", "filename": "a.txt", "base64": "YQ=="}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let doc = v["created"]["d"].as_str().unwrap().to_string();
        let count = |notes: &[String]| notes.iter().filter(|n| *n == &format!("content {doc}")).count();
        let base = count(&e.notes().await);
        let (code, v) = e.post(&format!("/v1/objects/{doc}/wopi-session"), json!({"mode": "edit"})).await;
        assert_eq!(code, 200, "{v}");
        let t = v["access_token"].as_str().unwrap().to_string();
        let call = |ov: &str, body: &[u8], autosave: bool| {
            let suffix = if ov == "PUT" { "/contents" } else { "" };
            let url = format!("{}/wopi/files/{doc}{suffix}?access_token={t}", e.base);
            let ticks = 621_355_968_000_000_000i64
                + std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 * 10_000_000;
            let msg = i3cm_api::wopi::proof_input(&t, &format!("{public}/wopi/files/{doc}{suffix}?access_token={t}"), ticks);
            let mut sig = vec![0u8; key.public().modulus_len()];
            key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), &msg, &mut sig).unwrap();
            e.http
                .post(url)
                .header("X-WOPI-Override", ov)
                .header("X-WOPI-Lock", "L")
                .header("X-WOPI-Proof", b64(&sig))
                .header("X-WOPI-TimeStamp", ticks.to_string())
                .header("X-COOL-WOPI-IsAutosave", if autosave { "true" } else { "false" })
                .body(body.to_vec())
                .send()
        };
        assert_eq!(call("LOCK", b"", false).await.unwrap().status().as_u16(), 200);
        assert_eq!(call("PUT", b"draft", true).await.unwrap().status().as_u16(), 200);
        assert_eq!(count(&e.notes().await), base, "an autosave runs no hook");
        assert_eq!(call("PUT", b"saved", false).await.unwrap().status().as_u16(), 200);
        assert_eq!(count(&e.notes().await), base + 1, "a save runs the content hook once");
        // decision 0049, test 3: a hook refuses a regular save: the case keeps it with reason
        // `hook` and the hook's message; the office gets 500 with `X-WOPI-ServerError`
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": doc, "types": {"example:Doc": {"name": "refusesave now"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let r = call("PUT", b"refused", false).await.unwrap();
        assert_eq!(r.status().as_u16(), 500);
        assert!(r.headers().get("x-wopi-servererror").is_some(), "{:?}", r.headers());
        let case = r.headers().get("x-i3cm-save-conflict").expect("kept apart").to_str().unwrap().to_string();
        let (code, v) = e.get("/v1/save-conflicts").await;
        assert_eq!(code, 200, "{v}");
        let c = v["cases"].as_array().unwrap().iter().find(|c| c["id"] == case.as_str()).cloned().expect("listed");
        assert_eq!(c["reason"], "hook", "{c}");
        assert!(c["text"].as_str().is_some_and(|t| t.contains("no new content")), "{c}");
        // the reason in the caller's language as well, English without a header
        assert_eq!(c["reasonText"], "A module refused the save", "{c}");
        let r =
            e.http.get(format!("{}/v1/save-conflicts", e.base)).bearer_auth(&e.token).header("accept-language", "de").send().await.unwrap();
        let v: Value = r.json().await.unwrap();
        let c = v["cases"].as_array().unwrap().iter().find(|c| c["id"] == case.as_str()).cloned().expect("listed");
        assert_eq!(c["reasonText"], "Ein Modul hat das Speichern abgelehnt", "{c}");
        // a hook refusing with object.not_found about another object: still `hook`, not
        // `unreadable` (the kernel reads and writes the document), and the office is told 500
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "update", "id": doc, "types": {"example:Doc": {"name": "refusefound now"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let r = call("PUT", b"refused again", false).await.unwrap();
        assert_eq!(r.status().as_u16(), 500);
        let case = r.headers().get("x-i3cm-save-conflict").expect("kept apart").to_str().unwrap().to_string();
        let (_, v) = e.get("/v1/save-conflicts").await;
        let c = v["cases"].as_array().unwrap().iter().find(|c| c["id"] == case.as_str()).cloned().expect("listed");
        assert_eq!(c["reason"], "hook", "{c}");
    });
}

/// The example worker `mdplain` built as a component, packed signed and unsigned; returns
/// (work dir, public key, signed package, unsigned package).
static WORKER_PACKAGES: OnceLock<(PathBuf, String, PathBuf, PathBuf)> = OnceLock::new();

fn worker_packages() -> &'static (PathBuf, String, PathBuf, PathBuf) {
    WORKER_PACKAGES.get_or_init(|| {
        let root = root();
        let wdir = root.join("examples/worker-mdplain");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(wdir.join("Cargo.toml"))
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example worker failed");
        let wasm = wdir.join("target/wasm32-wasip2/release/i3cm_worker_mdplain.wasm");
        let work = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("worker-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).unwrap();
        let pack = root.join("tools/typecat/pack.mjs");
        let out = Command::new("node").arg(&pack).arg("keygen").arg(&work).output().unwrap();
        assert!(out.status.success());
        let key = String::from_utf8(out.stdout).unwrap().trim().to_string();
        let run = |dir: &Path, out: &Path, signed: bool| {
            let mut c = Command::new("node");
            c.arg(&pack).arg("worker").arg(dir).arg("--wasm").arg(&wasm).arg("--out").arg(out).env_remove("I3CM_SIGNING_KEY");
            if signed {
                c.arg("--key").arg(work.join("signing.pem"));
            }
            let o = c.output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        run(&wdir, &work.join("signed"), true);
        run(&wdir, &work.join("unsigned"), false);
        (work.clone(), key, work.join("signed/mdplain-0.1.0.tar.gz"), work.join("unsigned/mdplain-0.1.0.tar.gz"))
    })
}

#[path = "../../../examples/worker-mdplain/src/plain.rs"]
#[allow(dead_code)] // the worker reads all of the verdict, the tests only part of it
mod plain;

/// Workers (0.11.b): installed only signed (unsigned only on development instances), previewed
/// in the kernel without tools on inputs the caller may read, never on checksums; a worker that
/// runs tools is refused in the preview; drones fetch the package with its signature.
/// `may(id, "create@T")` on an object T can be attached to (T requires one of its types): may T be
/// attached; once attached, no.
#[test]
fn may_create_attaches_a_type_that_requires_the_object() {
    use reqwest::Method;
    rt().block_on(async {
        let cat = catalog_variant("mc", |cat| {
            let doc = cat["types"].as_array_mut().unwrap().iter_mut().find(|t| t["name"] == "example:Doc").unwrap();
            doc["requires"] = json!({"mode": "any", "types": ["example:Note"]});
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["profiles"].as_array_mut().unwrap().push(json!({"name": "example:creator", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["create"], "types": ["example:Note"], "room": "root"}]}));
        });
        let e = Env::with_catalog(&cat, &db_named("mc_test")).await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "a", "types": {"example:Note": {"title": "a"}}},
            {"op": "create", "ref": "b", "types": {"example:Note": {"title": "b"}, "example:Doc": {"name": "d"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (a, b) = (v["created"]["a"].as_str().unwrap().to_string(), v["created"]["b"].as_str().unwrap().to_string());
        let (code, v) = e.op("may", json!({"id": a, "art": "create@example:Doc"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "attach the doc to the note: {v}");
        let (code, v) = e.op("may", json!({"id": b, "art": "create@example:Doc"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "the note carries it already: {v}");
        let (_, ut) = person(&e, &format!("mc{}", rand_u128() % 100000), &[]).await;
        let (code, v) =
            call(&e, Method::POST, &ut, "/v1/modules/example/ops/may", Some(json!({"id": a, "art": "create@example:Doc"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "{v}");
        // who may create notes but not read this one learns nothing about it
        let (_, ct) = person(&e, &format!("mk{}", rand_u128() % 100000), &["example:creator"]).await;
        let (code, v) =
            call(&e, Method::POST, &ct, "/v1/modules/example/ops/may", Some(json!({"id": a, "art": "create@example:Note"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "an unreadable object answers false: {v}");
    });
}

/// `may(id, "create@T")` answers as an order would: `@requiresAll` needs every host type, a type
/// that needs a host is never "created beside" an object that is no host (nor in a room), a
/// supertype with a required attribute needs its own create right, and types the identity cannot
/// read do not make an object a host.
#[test]
fn may_create_answers_as_the_order_checks() {
    use reqwest::Method;
    rt().block_on(async {
        let cat = catalog_variant("mo", |cat| {
            let types = cat["types"].as_array_mut().unwrap();
            let doc = types.iter_mut().find(|t| t["name"] == "example:Doc").unwrap();
            doc["requires"] = json!({"mode": "any", "types": ["example:Note"]});
            let mut tag = doc.clone();
            tag["name"] = json!("example:Tag");
            tag["local"] = json!("Tag");
            tag["requires"] = json!({"mode": "all", "types": ["example:Note", "base:Person"]});
            tag["textTypes"] = json!([]);
            let note = types.iter().find(|t| t["name"] == "example:Note").unwrap().clone();
            let mut memo = note;
            memo["name"] = json!("example:Memo");
            memo["local"] = json!("Memo");
            memo["extends"] = json!("example:Note");
            memo["attributes"] = json!([]);
            memo["textTypes"] = json!([]);
            types.push(tag);
            types.push(memo);
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            let profiles = ex["profiles"].as_array_mut().unwrap();
            profiles.push(json!({"name": "example:memoOnly", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["read"], "types": ["*"], "room": "root"},
                {"sign": "+", "art": ["create"], "types": ["example:Memo"], "room": "root"}]}));
            profiles.push(json!({"name": "example:personDoc", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["read"], "types": ["base:Person"], "room": "root"},
                {"sign": "+", "art": ["create"], "types": ["example:Doc"], "room": "root"}]}));
            profiles.push(json!({"name": "example:blindDoc", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["read"], "types": ["example:Note"], "room": "root"},
                {"sign": "+", "art": ["create"], "types": ["example:Doc"], "room": "root"},
                {"sign": "block", "art": ["read"], "types": ["example:Doc"], "room": "root"}]}));
        });
        let e = Env::with_catalog(&cat, &db_named("mo_test")).await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let root = rooms["root"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "a", "types": {"example:Note": {"title": "a"}}},
            {"op": "create", "ref": "o", "types": {"example:Note": {"title": "o"}, "base:Person": {"lastName": "O"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (a, o) = (v["created"]["a"].as_str().unwrap().to_string(), v["created"]["o"].as_str().unwrap().to_string());
        // @requiresAll: a note alone is no host for the tag, a note that is a person is
        let (code, v) = e.op("may", json!({"id": a, "art": "create@example:Tag"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "requiresAll needs every host type: {v}");
        let (code, v) = e.op("may", json!({"id": o, "art": "create@example:Tag"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        // a type that needs a host is not created in a room on its own
        let (code, v) = e.op("may", json!({"id": root, "art": "create@example:Doc"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "a doc needs a note: {v}");
        // a memo needs create on the note it extends (its title is required)
        let (code, v) = e.op("may", json!({"id": root, "art": "create@example:Memo"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        let (_, mt) = person(&e, &format!("mo{}", rand_u128() % 100000), &["example:memoOnly"]).await;
        let (code, v) =
            call(&e, Method::POST, &mt, "/v1/modules/example/ops/may", Some(json!({"id": root, "art": "create@example:Memo"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "no create on the note part: {v}");
        let (code, v) =
            call(&e, Method::POST, &mt, "/v1/orders", Some(json!({"ops": [{"op": "create", "types": {"example:Memo": {"title": "m"}}}]})))
                .await;
        assert_eq!((code, v["params"]["type"].as_str()), (404, Some("example:Note")), "the order agrees: {v}");
        // a type asked for by name covers the part a subtype carries: a memo is a note
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "m", "types": {"example:Memo": {"title": "m1"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let m = v["created"]["m"].as_str().unwrap().to_string();
        let (code, v) = e.op("may", json!({"id": m, "art": "write@example:Note"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "the note part of a memo: {v}");
        // a host type the identity cannot read does not count
        let (_, pt) = person(&e, &format!("mp{}", rand_u128() % 100000), &["example:personDoc"]).await;
        let (code, v) =
            call(&e, Method::POST, &pt, "/v1/modules/example/ops/may", Some(json!({"id": o, "art": "create@example:Doc"}))).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "the note part is unreadable: {v}");
        // a supertype part is read and written through the subtype, but not deleted on its own
        let (code, v) = e.op("may", json!({"id": m, "art": "delete@example:Note"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(false)), "delete asks for a type of the object itself: {v}");
        let (code, v) = e.op("may", json!({"id": m, "art": "delete@example:Memo"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "{v}");
        // an unreadable type already attached tells nothing: the answer is the same with or
        // without it
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "p", "types": {"example:Note": {"title": "plain"}}},
            {"op": "create", "ref": "q", "types": {"example:Note": {"title": "with"}, "example:Doc": {"name": "hidden"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (p, q) = (v["created"]["p"].as_str().unwrap().to_string(), v["created"]["q"].as_str().unwrap().to_string());
        let (_, bt) = person(&e, &format!("mb{}", rand_u128() % 100000), &["example:blindDoc"]).await;
        let (_, vp) = call(&e, Method::POST, &bt, "/v1/modules/example/ops/may", Some(json!({"id": p, "art": "create@example:Doc"}))).await;
        let (_, vq) = call(&e, Method::POST, &bt, "/v1/modules/example/ops/may", Some(json!({"id": q, "art": "create@example:Doc"}))).await;
        assert_eq!(vp["may"], vq["may"], "no oracle on an unreadable attached type: {vp} {vq}");
    });
}

/// An `order` that fails in module code aborts the whole order, even when the module catches the
/// error and returns a result: what the call did before the failure is not committed.
#[test]
fn a_caught_order_failure_still_aborts_the_order() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let title = format!("half-{}", rand_u128() % 1_000_000);
        let (code, v) = e
            .op(
                "orderIgnore",
                json!({"order": [
                {"op": "create", "types": {"example:Note": {"title": title}}},
                {"op": "update", "id": uuid::Uuid::new_v4().to_string(), "types": {"example:Note": {"title": "x"}}}]}),
            )
            .await;
        assert_ne!(code, 200, "the module went on, the kernel still aborts: {v}");
        assert_eq!(v["params"]["op_index"].as_u64(), Some(1), "the first failure is reported: {v}");
        assert!(!e.notes().await.contains(&title), "nothing of the failed call is committed");
        // a write that succeeded, then an order refused before it runs (malformed): still aborted
        let title2 = format!("before-{}", rand_u128() % 1_000_000);
        let (code, v) = e
            .op(
                "orderIgnore",
                json!({"first": [{"op": "create", "types": {"example:Note": {"title": title2}}}], "order": {"ops": "not a list"}}),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("order.bad_ops")), "{v}");
        assert!(!e.notes().await.contains(&title2), "the earlier write of the operation is not committed");
    });
}

/// `@uniqueIn("room", attr)` on a class: the value is unique per room among the objects that
/// carry the class, not among all objects of the type that declares the attribute.
#[test]
fn unique_in_room_for_the_carriers_of_a_subtype() {
    rt().block_on(async {
        let cat = catalog_variant("u", |cat| {
            let note = cat["types"].as_array().unwrap().iter().find(|t| t["name"] == "example:Note").unwrap().clone();
            let mut memo = note.clone();
            memo["name"] = json!("example:Memo");
            memo["local"] = json!("Memo");
            memo["extends"] = json!("example:Note");
            memo["attributes"] = json!([]);
            memo["textTypes"] = json!([]);
            memo["uniqueInRoom"] = json!(["title"]);
            cat["types"].as_array_mut().unwrap().push(memo);
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            for p in ex["profiles"].as_array_mut().unwrap() {
                if p["name"] == "example:writer" {
                    p["rights"][0]["types"].as_array_mut().unwrap().push(json!("example:Memo"));
                }
            }
        });
        let e = Env::with_catalog(&cat, &db_named("u_test")).await;
        e.activate().await;
        let make = |t: &str, title: &str| json!({"ops": [{"op": "create", "types": {t: {"title": title}}}]});
        // notes keep sharing titles
        for _ in 0..2 {
            let (code, v) = e.post("/v1/orders", make("example:Note", "x")).await;
            assert_eq!(code, 200, "{v}");
        }
        // a note and a memo with the same title: only memos count for the memo's rule
        let (code, v) = e.post("/v1/orders", make("example:Note", "z")).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", make("example:Memo", "z")).await;
        assert_eq!(code, 200, "a note does not count against a memo: {v}");
        // two memos with one title in a room: the second is refused
        let (code, v) = e.post("/v1/orders", make("example:Memo", "y")).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", make("example:Memo", "y")).await;
        assert_eq!(
            (code, v["error_id"].as_str(), v["params"]["type"].as_str()),
            (409, Some("integrity.not_unique"), Some("example:Memo")),
            "{v}"
        );
        // the catalog check names an attribute the type does not have
        let bad = catalog_variant("u-bad", |cat| {
            let t = cat["types"].as_array_mut().unwrap().iter_mut().find(|t| t["name"] == "example:Note").unwrap();
            t["uniqueInRoom"] = json!(["nosuch"]);
        });
        let m = i3cm_server::load_catalog(&bad);
        assert!(
            m.is_err_and(|e| format!("{e:#}").contains("type.unknown_unique_attribute")),
            "the catalog check refuses an unknown attribute"
        );
    });
}

/// A text by name reads only among the types the caller may read: an unreadable type attached to
/// a readable object neither answers differently (no oracle) nor takes the name.
#[test]
fn text_by_name_searches_only_readable_types() {
    use i3cm_server::install::{Trust, install_worker};
    rt().block_on(async {
        let (work, key, signed, _) = worker_packages().clone();
        let cat = catalog_variant("t", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["profiles"].as_array_mut().unwrap().push(json!({"name": "example:docBlind", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["read", "grant"], "types": ["*"], "room": "root"},
                {"sign": "block", "art": ["read"], "types": ["example:Doc"], "room": "root"}]}));
        });
        let (_, ex) = example().clone();
        let mods = work.join(format!("modules-t-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&mods).unwrap();
        for f in std::fs::read_dir(&ex).unwrap().flatten().filter(|f| f.path().is_file()) {
            std::fs::copy(f.path(), mods.join(f.file_name())).unwrap();
        }
        install_worker(&mods, &signed, &Trust::keys(std::slice::from_ref(&key))).unwrap();
        let e = Env::with_dir(&cat, &db_named("t_test"), &mods).await;
        e.activate().await;
        // a note with a doc (and its text md) attached, and a note alone
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "both", "types": {"example:Note": {"title": "both"}, "example:Doc": {"name": "d"}}},
            {"op": "text", "id": "both", "textType": "example:md", "content": "# secret"},
            {"op": "create", "ref": "alone", "types": {"example:Note": {"title": "alone"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (both, alone) = (v["created"]["both"].as_str().unwrap().to_string(), v["created"]["alone"].as_str().unwrap().to_string());
        let (_, tok) = person(&e, &format!("t{}", rand_u128() % 100000), &["example:docBlind"]).await;
        let ask = |id: String| {
            let (http, url, tok) = (e.http.clone(), format!("{}/v1/workers/mdplain/preview", e.base), tok.clone());
            async move {
                let r = http.post(url).bearer_auth(tok).json(&json!({"inputs": [{"name": "md", "object": id}]})).send().await.unwrap();
                (r.status().as_u16(), r.json::<Value>().await.unwrap())
            }
        };
        let (c1, p1) = ask(both).await;
        let (c2, p2) = ask(alone).await;
        // the same answer whether the unreadable doc is attached or not
        assert_eq!((c1, p1["error_id"].as_str()), (c2, p2["error_id"].as_str()), "{p1} / {p2}");
        assert_eq!((c1, p1["error_id"].as_str()), (404, Some("text.none")), "{p1}");
    });
}

#[test]
fn workers_install_signed_and_preview_without_tools() {
    use i3cm_server::install::{Trust, install_worker};
    rt().block_on(async {
        let (work, key, signed, unsigned) = worker_packages().clone();
        // a fresh modules directory: the example module plus workers
        let (cat, ex) = example().clone();
        let mods = work.join(format!("modules-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&mods).unwrap();
        for f in std::fs::read_dir(&ex).unwrap().flatten() {
            if f.path().is_file() {
                std::fs::copy(f.path(), mods.join(f.file_name())).unwrap();
            }
        }
        // unsigned or signed by another key: refused; unsigned on a development instance: taken
        let e1 = install_worker(&mods, &unsigned, &Trust::keys(std::slice::from_ref(&key))).unwrap_err();
        assert!(format!("{e1:#}").contains("no signature"), "{e1:#}");
        let e2 = install_worker(&mods, &signed, &Trust::keys(&["00".repeat(32)])).unwrap_err();
        assert!(format!("{e2:#}").contains("signature"), "{e2:#}");
        assert!(!mods.join("workers/mdplain").exists(), "nothing installed after a refusal");
        // a package that is both a worker and a module package is refused, even on development
        let both = work.join(format!("both-{}.tar.gz", uuid::Uuid::new_v4()));
        std::fs::write(&both, repack_with(&std::fs::read(&unsigned).unwrap(), "module.json", br#"{"modules":[{"name":"acme-x"}]}"#)).unwrap();
        let e3 = install_worker(&mods, &both, &Trust { allow_unsigned: true, ..Default::default() }).unwrap_err();
        assert_eq!(e3.downcast_ref::<i3cm_server::install::Refused>().map(|r| r.id), Some("package.ambiguous"), "{e3:#}");
        assert!(!mods.join("workers/mdplain").exists());
        let r = install_worker(&mods, &signed, &Trust::keys(std::slice::from_ref(&key))).unwrap();
        assert!(r.signed && r.signature_kept && r.tools.is_empty() && !r.unchanged, "{r:?}");
        // the same package again: nothing to do, said so
        let again = install_worker(&mods, &signed, &Trust::keys(std::slice::from_ref(&key))).unwrap();
        assert!(again.unchanged && again.signed && again.sha256 == r.sha256, "{again:?}");
        // signed by a key this instance does not trust, on a development instance: taken, and the
        // signature is kept (marked untrusted) for drones that trust that key
        let umods = work.join(format!("modules-u-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&umods).unwrap();
        for f in std::fs::read_dir(&ex).unwrap().flatten() {
            if f.path().is_file() {
                std::fs::copy(f.path(), umods.join(f.file_name())).unwrap();
            }
        }
        let ru = install_worker(&umods, &signed, &Trust { keys: vec!["00".repeat(32)], bound: vec![], allow_unsigned: true }).unwrap();
        assert!(!ru.signed && ru.signature_kept && !ru.warnings.is_empty(), "{ru:?}");
        let ue = Env::with_dir_trust(&cat, &db_url(), &umods, &Trust { keys: vec!["00".repeat(32)], bound: vec![], allow_unsigned: true }).await;
        let (code, w) = ue.get("/v1/workers").await;
        assert_eq!(code, 200, "{w}");
        let m = w.as_array().unwrap().iter().find(|x| x["name"] == "mdplain").cloned().unwrap();
        assert_eq!((m["signature"]["signed"].as_bool(), m["signature"]["trusted"].as_bool()), (Some(true), Some(false)), "{w}");
        let rr = ue.http.get(format!("{}/v1/workers/mdplain/package", ue.base)).bearer_auth(&ue.token).send().await.unwrap();
        assert_eq!(rr.status().as_u16(), 200);
        assert!(rr.headers().get("I3cm-Signature").is_some());
        assert_eq!(rr.headers().get("I3cm-Signature-Trusted").and_then(|v| v.to_str().ok()), Some("false"));
        // a worker that runs tools (same component, manifest says so), unsigned on development
        let tooldir = work.join(format!("ocr-probe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tooldir).unwrap();
        std::fs::write(tooldir.join("worker.json"), r#"{"name": "ocr-probe", "version": "0.1.0", "world": "i3cm:worker@0.1.0", "tools": ["ocrmypdf"]}"#).unwrap();
        let o = Command::new("node")
            .arg(root().join("tools/typecat/pack.mjs"))
            .arg("worker")
            .arg(&tooldir)
            .arg("--wasm")
            .arg(root().join("examples/worker-mdplain/target/wasm32-wasip2/release/i3cm_worker_mdplain.wasm"))
            .arg("--out")
            .arg(&tooldir)
            .env_remove("I3CM_SIGNING_KEY")
            .output()
            .unwrap();
        assert!(o.status.success());
        let dev = Trust { keys: vec![key.clone()], bound: vec![], allow_unsigned: true };
        let r2 = install_worker(&mods, &tooldir.join("ocr-probe-0.1.0.tar.gz"), &dev).unwrap();
        assert!(!r2.signed && !r2.warnings.is_empty(), "{r2:?}");

        // a key given only on the command line: the server would not load the worker, so a
        // production instance refuses the install, a development instance warns
        let cli = Trust { keys: vec![key.clone()], bound: vec![], allow_unsigned: false };
        let elsewhere = work.join(format!("modules-cli-{}", uuid::Uuid::new_v4()));
        let err = i3cm_server::install::install_worker_for(&elsewhere, &signed, &cli, &Trust { keys: vec![], bound: vec![], allow_unsigned: false }).unwrap_err();
        assert!(err.to_string().contains("--trusted"), "{err}");
        assert!(!elsewhere.join("workers/mdplain").exists());
        let r3 = i3cm_server::install::install_worker_for(&elsewhere, &signed, &cli, &Trust { allow_unsigned: true, ..Default::default() }).unwrap();
        assert!(r3.warnings.iter().any(|w| w.contains("--trusted")), "{r3:?}");
        let r4 = i3cm_server::install::install_worker_for(&elsewhere, &signed, &cli, &cli).unwrap();
        assert!(r4.warnings.is_empty(), "{r4:?}");

        // a copy of the modules directory with a changed worker.wasm: that worker stays off
        let bad = work.join(format!("modules-bad-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(bad.join("workers/mdplain")).unwrap();
        for f in std::fs::read_dir(&mods).unwrap().flatten().filter(|f| f.path().is_file()) {
            std::fs::copy(f.path(), bad.join(f.file_name())).unwrap();
        }
        for f in std::fs::read_dir(mods.join("workers/mdplain")).unwrap().flatten() {
            std::fs::copy(f.path(), bad.join("workers/mdplain").join(f.file_name())).unwrap();
        }
        let mut wasm = std::fs::read(bad.join("workers/mdplain/worker.wasm")).unwrap();
        wasm.extend_from_slice(b"\0");
        std::fs::write(bad.join("workers/mdplain/worker.wasm"), wasm).unwrap();
        let tampered = Env::with_dir(&cat, &db_url(), &bad).await;
        let (_, w) = tampered.get("/v1/workers").await;
        let m = w.as_array().unwrap().iter().find(|x| x["name"] == "mdplain").cloned().unwrap();
        assert!(m["loadError"].as_str().is_some_and(|e| e.contains("checksum")) && m["installed"] == false, "{w}");
        let (code, p) = tampered.post("/v1/workers/mdplain/preview", json!({"inputs": []})).await;
        assert_eq!((code, p["error_id"].as_str()), (404, Some("worker.unknown")), "{p}");

        // the same change with installed.json made to match: the package the signature covers
        // decides, so the worker still stays off, also where the key is trusted
        let mut rec: Value = serde_json::from_slice(&std::fs::read(bad.join("workers/mdplain/installed.json")).unwrap()).unwrap();
        rec["wasmSha256"] = json!(i3cm_wasm::worker::sha256_hex(&std::fs::read(bad.join("workers/mdplain/worker.wasm")).unwrap()));
        std::fs::write(bad.join("workers/mdplain/installed.json"), serde_json::to_vec(&rec).unwrap()).unwrap();
        let forged = Env::with_dir_trust(&cat, &db_url(), &bad, &Trust { keys: vec![key.clone()], bound: vec![], allow_unsigned: false }).await;
        let (_, w) = forged.get("/v1/workers").await;
        let m = w.as_array().unwrap().iter().find(|x| x["name"] == "mdplain").cloned().unwrap();
        assert!(m["loadError"].as_str().is_some_and(|e| e.contains("differ from the installed package")), "{w}");

        // trust is checked at every load: with the key gone from the trust list, the worker
        // installed as trusted is not loaded on a production instance and is untrusted on a
        // development instance
        let prod = Env::with_dir_trust(&cat, &db_url(), &mods, &Trust { keys: vec!["00".repeat(32)], bound: vec![], allow_unsigned: false }).await;
        let (_, w) = prod.get("/v1/workers").await;
        let m = w.as_array().unwrap().iter().find(|x| x["name"] == "mdplain").cloned().unwrap();
        assert!(m["loadError"].as_str().is_some_and(|e| e.contains("trust")), "{w}");
        let m = w.as_array().unwrap().iter().find(|x| x["name"] == "ocr-probe").cloned().unwrap();
        assert!(m["loadError"].as_str().is_some_and(|e| e.contains("unsigned")), "{w}");
        let devk = Env::with_dir_trust(&cat, &db_url(), &mods, &Trust { allow_unsigned: true, ..Default::default() }).await;
        let (_, w) = devk.get("/v1/workers").await;
        let m = w.as_array().unwrap().iter().find(|x| x["name"] == "mdplain").cloned().unwrap();
        assert_eq!((m["signature"]["signed"].as_bool(), m["signature"]["trusted"].as_bool(), m["loadError"].is_null()), (Some(true), Some(false), true), "{w}");
        let rr = devk.http.get(format!("{}/v1/workers/mdplain/package", devk.base)).bearer_auth(&devk.token).send().await.unwrap();
        assert_eq!(rr.headers().get("I3cm-Signature-Trusted").and_then(|v| v.to_str().ok()), Some("false"));

        let e = Env::with_dir(&cat, &db_url(), &mods).await;
        e.activate().await;
        // the control panel lists both with their signature
        let (code, w) = e.get("/v1/workers").await;
        assert_eq!(code, 200, "{w}");
        let find = |n: &str| w.as_array().unwrap().iter().find(|x| x["name"] == n).cloned().unwrap_or_default();
        assert_eq!((find("mdplain")["installed"].as_bool(), find("mdplain")["signature"]["signed"].as_bool()), (Some(true), Some(true)), "{w}");
        assert_eq!((find("ocr-probe")["signature"]["signed"].as_bool(), find("ocr-probe")["previewable"].as_bool()), (Some(false), Some(false)), "{w}");

        // preview on an object's content: the same as the library
        let md = "# Title\n\n![figure](img/a.png)\n\n<!-- image -->\n\nSee [the docs](https://x.y/z) now. Sehr geehrte Damen und Herren, wir bestaetigen den Eingang.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        use base64::Engine as _;
        let (code, v) = e.post("/v1/orders", json!({"ops": [
            {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "src"}}},
            {"op": "content", "id": "d", "mediaType": "application/pdf", "filename": "a.pdf", "base64": base64::engine::general_purpose::STANDARD.encode("%PDF-not-markdown")},
            {"op": "text", "id": "d", "textType": "example:md", "content": md}]})).await;
        assert_eq!(code, 200, "{v}");
        let doc = v["created"]["d"].as_str().unwrap().to_string();
        // the worker declares the input `md`: the host reads the object's text `md`, not its content
        let (code, p) = e.post("/v1/workers/mdplain/preview", json!({"task": {"pages": 1}, "inputs": [{"name": "md", "object": doc}]})).await;
        assert_eq!(code, 200, "{p}");
        let expected = plain::to_mdplain(md);
        let verdict = plain::verdict(&expected, 1, &plain::Thresholds::default());
        assert_eq!(p["texts"]["mdplain"].as_str(), Some(expected.as_str()), "{p}");
        assert_eq!(p["metrics"]["chars"].as_u64(), Some(verdict.chars as u64), "{p}");
        assert_eq!(p["metrics"]["tables"].as_u64(), Some(verdict.tables as u64), "{p}");
        assert_eq!(p["verdict"].as_str(), Some(format!("{:?}", verdict.grade).to_lowercase().as_str()), "{p}");
        assert!(p["log"].as_str().unwrap().contains("mdplain:"), "{p}");
        // an input the worker does not declare is refused
        let (code, p) = e.post("/v1/workers/mdplain/preview", json!({"inputs": [{"name": "content", "object": doc}]})).await;
        assert_eq!((code, p["error_id"].as_str()), (400, Some("worker.bad_input")), "{p}");
        // a ticket as input (not taken); a ticket of another tenant is not valid there
        let (_, t) = e.post("/v1/upload-tokens", json!({})).await;
        let r = e.http.post(format!("{}?single=1", t["url"].as_str().unwrap())).header("authorization", format!("Upload {}", t["token"].as_str().unwrap())).body(md.as_bytes().to_vec()).send().await.unwrap();
        let up: Value = r.json().await.unwrap();
        let handle = up["ticket"].as_str().unwrap().to_string();
        let (code, p) = e.post("/v1/workers/mdplain/preview", json!({"inputs": [{"name": "md", "ticket": handle, "mediaType": "text/markdown"}]})).await;
        assert_eq!(code, 200, "{p}");
        assert_eq!(p["texts"]["mdplain"].as_str(), Some(expected.as_str()), "{p}");
        // the worker's own refusal comes back as such
        let (code, p) = e.post("/v1/workers/mdplain/preview", json!({"task": {}, "inputs": []})).await;
        assert_eq!((code, p["error_id"].as_str(), p["params"]["workerErrorId"].as_str()), (422, Some("worker.failed"), Some("worker.bad_input")), "{p}");
        // never raw checksums or bytes
        let (code, p) = e.post("/v1/workers/mdplain/preview", json!({"inputs": [{"name": "md", "sha256": "ab".repeat(32)}]})).await;
        assert_eq!((code, p["error_id"].as_str()), (400, Some("worker.bad_input")), "{p}");
        // an object the caller cannot read: another tenant's administrator
        let other = Env::with_dir(&cat, &db_url(), &mods).await;
        let (code, p) = other.post("/v1/workers/mdplain/preview", json!({"inputs": [{"name": "md", "object": doc}]})).await;
        assert_eq!(code, 404, "{p}");
        assert!(p["error_id"] == "object.not_found" || p["error_id"] == "rights.denied" || p["error_id"] == "text.none", "{p}");
        let (code, p) = other.post("/v1/workers/mdplain/preview", json!({"inputs": [{"name": "md", "ticket": handle}]})).await;
        assert_eq!((code, p["error_id"].as_str()), (409, Some("ticket.invalid")), "{p}");
        // a worker that runs tools has no preview
        let (code, p) = e.post("/v1/workers/ocr-probe/preview", json!({"inputs": [{"name": "md", "object": doc}]})).await;
        assert_eq!((code, p["error_id"].as_str()), (400, Some("worker.needs_tools")), "{p}");
        let (code, p) = e.post("/v1/workers/nope/preview", json!({"inputs": []})).await;
        assert_eq!((code, p["error_id"].as_str()), (404, Some("worker.unknown")), "{p}");
        // hints come from the table, in the asked language
        let r = e.http.post(format!("{}/v1/workers/nope/preview", e.base)).bearer_auth(&e.token).header("Accept-Language", "de").json(&json!({"inputs": []})).send().await.unwrap();
        let p: Value = r.json().await.unwrap();
        assert!(p["hint"].as_str().is_some_and(|h| h.contains("installierten")), "{p}");

        // a drone fetches the package with its signature; it may not preview
        let (code, d) = e.post("/v1/drones", json!({"name": "worker-1", "profiles": []})).await;
        assert_eq!(code, 200, "{d}");
        let tok = d["token"]["token"].as_str().unwrap().to_string();
        let r = e.http.get(format!("{}/v1/workers/mdplain/package", e.base)).bearer_auth(&tok).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let sig = r.headers().get("I3cm-Signature").and_then(|v| v.to_str().ok()).map(str::to_string);
        let trusted_h = r.headers().get("I3cm-Signature-Trusted").and_then(|v| v.to_str().ok()).map(str::to_string);
        assert_eq!(r.headers().get("I3cm-Worker-Version").and_then(|v| v.to_str().ok()), Some("0.1.0"));
        let body = r.bytes().await.unwrap();
        assert_eq!(body.as_ref(), std::fs::read(&signed).unwrap().as_slice());
        assert_eq!(sig.as_deref(), Some(std::fs::read_to_string(format!("{}.sig", signed.display())).unwrap().trim()));
        assert_eq!(trusted_h.as_deref(), Some("true"));
        let r = e.http.post(format!("{}/v1/workers/mdplain/preview", e.base)).bearer_auth(&tok).json(&json!({"inputs": []})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404);
        // an ordinary person without the right to grant: neither preview, package nor panel
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "p", "types": {"base:Person": {"lastName": "Pia"}, "base:PersonAccount": {"login": format!("pia-{}", uuid::Uuid::new_v4())}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let pid = v["created"]["p"].as_str().unwrap().to_string();
        let (code, t) = e.post("/v1/tokens", json!({"account": pid, "ttl": 1})).await;
        assert_eq!(code, 200, "{t}");
        let ptok = t["token"].as_str().unwrap().to_string();
        for (m, path) in [("POST", "/v1/workers/mdplain/preview"), ("GET", "/v1/workers/mdplain/package"), ("GET", "/v1/drones"), ("GET", "/v1/workers")] {
            let req = if m == "POST" { e.http.post(format!("{}{path}", e.base)).json(&json!({"inputs": []})) } else { e.http.get(format!("{}{path}", e.base)) };
            let r = req.bearer_auth(&ptok).send().await.unwrap();
            assert_eq!(r.status().as_u16(), 404, "{m} {path}");
        }
    });
}

/// Long run of filter events (operation check, not part of the normal suite): writers open and
/// close notes without pause and keep a ledger of every transition; two subscribers follow
/// `@example:open`, one by long poll, one by Server-Sent Events that drops its connection every
/// few seconds and resumes with `Last-Event-ID`. Every round the long-poll subscriber is away
/// while the writers go on, the events it missed are pruned, it gets `events.gone` and sets up
/// again the documented way (head, then state, then events after the head); the stream gets
/// `events.gone` the same way when it lags behind a prune. Checks, for both: sequence numbers
/// rise strictly; every transition written while the subscriber was following arrives exactly
/// once and an object's enter before its leave; at the end its view equals the state.
/// A following segment starts when the head is taken and ends with the last event received
/// before `events.gone`: a transition answered before that event's order was sent committed
/// before it and has the smaller sequence number, so it must have arrived.
/// `I3CM_SOAK_SECS` sets the length (default 120 s; the acceptance run takes 1800).
/// `I3CM_SOAK_RED=state` skips reading the state after `events.gone`, `I3CM_SOAK_RED=drop` drops
/// every 97th event a subscriber receives, `I3CM_SOAK_RED=resume` loses the first event after
/// each reconnect of the stream, as a resume one event too late would (each must fail the check).
#[test]
#[ignore]
fn filter_events_long_run_with_gone_loses_nothing() {
    use futures_util::StreamExt;
    use std::collections::{BTreeSet, HashMap};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    let secs: u64 = std::env::var("I3CM_SOAK_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
    let red_mode = std::env::var("I3CM_SOAK_RED").unwrap_or_default();
    let (red, drop, late) = (red_mode == "state", red_mode == "drop", red_mode == "resume");
    // (sent, answered, object, kind)
    type Ledger = Arc<Mutex<Vec<(Instant, Instant, String, &'static str)>>>;
    /// What one subscriber saw: events in order, and its following segments
    /// (start, last event received before it went away or got `events.gone`).
    #[derive(Default)]
    struct Seen {
        got: Vec<(String, String)>,
        seqs: Vec<i64>,
        segments: Vec<(Instant, Option<(String, String)>)>,
        view: BTreeSet<String>,
        gones: u64,
        received: usize,
    }
    impl Seen {
        fn take(&mut self, seq: i64, id: String, kind: &str, drop: bool) {
            self.received += 1;
            // the segment ends with the last event delivered, whether the view takes it or not
            if let Some(s) = self.segments.last_mut() {
                s.1 = Some((id.clone(), kind.to_string()));
            }
            if drop && self.received.is_multiple_of(97) {
                return;
            }
            match kind {
                "enter" => {
                    self.view.insert(id.clone());
                }
                "leave" => {
                    self.view.remove(&id);
                }
                k => panic!("unknown event kind {k}"),
            }
            self.seqs.push(seq);
            self.got.push((id, kind.to_string()));
        }
    }
    rt().block_on(async move {
        let e = Arc::new(Env::new().await);
        e.activate().await;
        let stop = Arc::new(AtomicBool::new(false));
        let ledger: Ledger = Arc::new(Mutex::new(Vec::new()));
        let mut writers = Vec::new();
        for w in 0..4 {
            let (e, stop, ledger) = (e.clone(), stop.clone(), ledger.clone());
            writers.push(tokio::spawn(async move {
                let mut open: Vec<String> = Vec::new();
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    n += 1;
                    let sent = Instant::now();
                    let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": format!("soak-{w}-{n}"), "status": "open"}}}]})).await;
                    assert_eq!(code, 200, "{v}");
                    let id = v["created"]["n"].as_str().unwrap().to_string();
                    ledger.lock().unwrap().push((sent, Instant::now(), id.clone(), "enter"));
                    open.push(id);
                    // keep a few open; close the oldest (a leave event)
                    if open.len() > 5 {
                        let id = open.remove(0);
                        let sent = Instant::now();
                        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"status": "done"}}}]})).await;
                        assert_eq!(code, 200, "{v}");
                        ledger.lock().unwrap().push((sent, Instant::now(), id, "leave"));
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                n
            }));
        }
        async fn head(e: &Env) -> i64 {
            let (code, v) = e.get("/v1/filters/example:open/events").await;
            assert_eq!(code, 200, "{v}");
            v["next"].as_i64().unwrap()
        }
        async fn state(e: &Env) -> BTreeSet<String> {
            let mut ids = BTreeSet::new();
            let mut after = String::new();
            loop {
                let (code, v) = e.get(&format!("/v1/types/example:Note/objects?where=%40example%3Aopen&limit=500{after}")).await;
                assert_eq!(code, 200, "{v}");
                let page = v.as_array().unwrap();
                for o in page {
                    ids.insert(o["id"].as_str().unwrap().to_string());
                }
                if page.len() < 500 {
                    return ids;
                }
                after = format!("&after={}", page.last().unwrap()["id"].as_str().unwrap());
            }
        }

        // the stream subscriber: Server-Sent Events, reconnecting every few seconds with
        // Last-Event-ID, setting up again after events.gone
        let sse = {
            let (e, stop) = (e.clone(), stop.clone());
            tokio::spawn(async move {
                let mut me = Seen::default();
                let mut last_id: Option<i64> = None;
                let mut quiet_since: Option<Instant> = None;
                loop {
                    if last_id.is_none() {
                        let h = head(&e).await;
                        me.segments.push((Instant::now(), None));
                        if !red {
                            me.view = state(&e).await;
                        }
                        last_id = Some(h);
                    }
                    let resume = last_id.unwrap();
                    let resp = e.http.get(format!("{}/v1/filters/example:open/events", e.base)).bearer_auth(&e.token).header("Accept", "text/event-stream").header("Last-Event-ID", resume.to_string()).send().await.unwrap();
                    // a resume behind a prune is refused before the stream starts: set up again
                    if resp.status().as_u16() != 200 {
                        let code = resp.status().as_u16();
                        let v: Value = resp.json().await.unwrap_or_default();
                        assert!(code == 400 && v["error_id"] == "events.gone", "stream refused: {code} {v}");
                        me.gones += 1;
                        last_id = None;
                        continue;
                    }
                    let mut body = resp.bytes_stream();
                    let until = Instant::now() + Duration::from_millis(3000 + (rand_u128() % 4000) as u64);
                    let (mut buf, mut id, mut kind, mut data) = (String::new(), None::<i64>, String::new(), String::new());
                    let mut gone = false;
                    // red: resume one event too late (the first event of each connection is lost)
                    let mut skip_first = late;
                    'conn: loop {
                        let left = until.saturating_duration_since(Instant::now());
                        let chunk = match tokio::time::timeout(left.max(Duration::from_millis(1)), body.next()).await {
                            Ok(Some(Ok(c))) => c,
                            _ => break 'conn,
                        };
                        buf.push_str(&String::from_utf8_lossy(&chunk));
                        while let Some(nl) = buf.find('\n') {
                            let line = buf[..nl].trim_end_matches('\r').to_string();
                            buf.drain(..=nl);
                            if line.is_empty() {
                                if kind == "error" {
                                    let v: Value = serde_json::from_str(&data).unwrap_or_default();
                                    assert_eq!(v["error_id"], "events.gone", "stream error {data}");
                                    gone = true;
                                    break 'conn;
                                }
                                if !kind.is_empty() {
                                    let v: Value = serde_json::from_str(&data).unwrap();
                                    let seq = id.expect("every event carries its id");
                                    if skip_first {
                                        skip_first = false;
                                    } else {
                                        me.take(seq, v["id"].as_str().unwrap().to_string(), &kind, drop);
                                    }
                                    last_id = Some(seq);
                                    quiet_since = None;
                                }
                                (id, kind, data) = (None, String::new(), String::new());
                            } else if let Some(v) = line.strip_prefix("id:") {
                                id = v.trim().parse().ok();
                            } else if let Some(v) = line.strip_prefix("event:") {
                                kind = v.trim().to_string();
                            } else if let Some(v) = line.strip_prefix("data:") {
                                data.push_str(v.trim_start());
                            }
                        }
                    }
                    if gone {
                        me.gones += 1;
                        last_id = None;
                        continue;
                    }
                    if stop.load(Ordering::Relaxed) {
                        // writers stopped: end after a quiet connection
                        let q = *quiet_since.get_or_insert_with(Instant::now);
                        if q.elapsed() > Duration::from_secs(4) {
                            return me;
                        }
                    }
                }
            })
        };

        // the long-poll subscriber
        let mut me = Seen::default();
        let mut cursor = head(&e).await;
        me.segments.push((Instant::now(), None));
        me.view = state(&e).await;
        let t0 = Instant::now();
        let mut next_gone = Instant::now() + Duration::from_secs(20);
        let take_page = |me: &mut Seen, v: &Value| {
            for ev in v["events"].as_array().unwrap() {
                me.take(ev["seq"].as_i64().expect("events carry their sequence number"), ev["id"].as_str().unwrap().to_string(), ev["kind"].as_str().unwrap(), drop);
            }
        };
        while t0.elapsed() < Duration::from_secs(secs) {
            if Instant::now() >= next_gone {
                // away: the writers go on, what happened meanwhile is pruned
                tokio::time::sleep(Duration::from_secs(3)).await;
                let c = e.store.client().await.unwrap();
                c.execute("UPDATE filter_event SET at = now() - interval '2 days' WHERE tenant_id=$1", &[&e.tenant]).await.unwrap();
                e.store.prune_events().await.unwrap();
                next_gone = Instant::now() + Duration::from_secs(20);
            }
            let (code, v) = e.get(&format!("/v1/filters/example:open/events?after={cursor}&wait=2")).await;
            if code == 400 && v["error_id"] == "events.gone" {
                me.gones += 1;
                cursor = head(&e).await;
                // the segment starts once the head is taken: what is sent later is after it
                me.segments.push((Instant::now(), None));
                if !red {
                    me.view = state(&e).await;
                }
                continue;
            }
            assert_eq!(code, 200, "{v}");
            take_page(&mut me, &v);
            cursor = v["next"].as_i64().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        let mut writes = 0;
        for w in writers {
            writes += w.await.unwrap();
        }
        // drain what the writers did last
        loop {
            let (code, v) = e.get(&format!("/v1/filters/example:open/events?after={cursor}&wait=1")).await;
            assert_eq!(code, 200, "{v}");
            let empty = v["events"].as_array().unwrap().is_empty();
            take_page(&mut me, &v);
            cursor = v["next"].as_i64().unwrap();
            if empty {
                break;
            }
        }
        let streamed = sse.await.unwrap();
        let ledger = ledger.lock().unwrap().clone();
        let sent_of: HashMap<(String, String), Instant> = ledger.iter().map(|(s, _, id, k)| ((id.clone(), k.to_string()), *s)).collect();
        let truth = state(&e).await;
        let check = |name: &str, me: &Seen| -> usize {
            assert!(me.seqs.windows(2).all(|w| w[0] < w[1]), "{name}: sequence numbers do not rise strictly");
            // the last segment lasts to the end (everything drained); earlier ones to their last event
            let last = me.segments.len() - 1;
            let windows: Vec<(Instant, Instant)> = me
                .segments
                .iter()
                .enumerate()
                .map(|(i, (start, ev))| {
                    let end = if i == last { Instant::now() } else { ev.as_ref().and_then(|k| sent_of.get(k).copied()).unwrap_or(*start) };
                    (*start, end)
                })
                .collect();
            let mut pos: HashMap<(String, String), Vec<usize>> = HashMap::new();
            for (i, k) in me.got.iter().enumerate() {
                pos.entry(k.clone()).or_default().push(i);
            }
            let (mut expected, mut missing, mut twice) = (0usize, Vec::new(), Vec::new());
            for (sent, answered, id, kind) in &ledger {
                if !windows.iter().any(|(a, b)| sent > a && answered < b) {
                    continue;
                }
                expected += 1;
                match pos.get(&(id.clone(), kind.to_string())).map(Vec::len) {
                    None => missing.push(format!("{kind} {id}")),
                    Some(1) => {}
                    Some(_) => twice.push(format!("{kind} {id}")),
                }
            }
            for (_, _, id, _) in ledger.iter().filter(|l| l.3 == "leave") {
                if let (Some(en), Some(le)) = (pos.get(&(id.clone(), "enter".into())), pos.get(&(id.clone(), "leave".into()))) {
                    assert!(en[0] < le[0], "{name}: the leave of {id} came before its enter");
                }
            }
            assert!(missing.is_empty() && twice.is_empty(), "{name}: transitions lost: {} {:?}, twice: {} {:?}", missing.len(), missing.iter().take(5).collect::<Vec<_>>(), twice.len(), twice.iter().take(5).collect::<Vec<_>>());
            let lost: Vec<_> = truth.symmetric_difference(&me.view).collect();
            assert!(lost.is_empty(), "{name}: the view differs from the state in {} objects: {lost:?}", lost.len());
            expected
        };
        let polled = check("long poll", &me);
        let sse_checked = check("stream", &streamed);
        eprintln!(
            "long run: {secs} s, {writes} notes created; long poll: {} events, {polled} transitions checked, {} times events.gone; stream: {} events, {sse_checked} transitions checked, {} times events.gone, {} segments; {} open",
            me.got.len(),
            me.gones,
            streamed.got.len(),
            streamed.gones,
            streamed.segments.len(),
            truth.len()
        );
        assert!(me.gones >= 1 || secs < 25, "events.gone was provoked");
    });
}

/// Attaching a type runs that type's create hooks with the values under `op.types[T]`
/// (`op.op` is "attach"); detaching a type runs the delete hooks of that type only.
#[test]
fn attach_runs_create_hooks_and_detach_the_delete_hooks_of_its_type() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "d", "types": {"example:Doc": {"name": "host"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let d = v["created"]["d"].as_str().unwrap().to_string();
        // the before hook that refuses a forbidden title on create refuses the same value on attach
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "attach", "id": d, "type": "example:Note", "values": {"title": "forbidden attach"}}]}),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.forbidden_title")), "attach ran the create hook: {v}");
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "types": {"example:Note": {"title": "forbidden create"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.forbidden_title")), "{v}");
        // the after hook sees the id and op.op = "attach"
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "h", "types": {"example:Note": {"title": "host note"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let h = v["created"]["h"].as_str().unwrap().to_string();
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "attach", "id": h, "type": "example:Doc", "values": {"name": "attachlog ok"}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&format!("attached {h} {h}")), "the after hook saw the attach: {notes:?}");
        // detaching the note runs the note's delete hook (type example:Note), not the document's
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "attach", "id": d, "type": "example:Note", "values": {"title": "plain attach"}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "detach", "id": d, "type": "example:Note"}]})).await;
        assert_eq!(code, 200, "the document's delete hook stayed silent: {v}");
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "attach", "id": d, "type": "example:Note", "values": {"title": "nodetach"}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "detach", "id": d, "type": "example:Note"}]})).await;
        assert_eq!(
            (code, v["error_id"].as_str(), v["params"]["type"].as_str()),
            (400, Some("example.no_detach"), Some("example:Note")),
            "{v}"
        );
        // attaching a type without hooks goes through unchanged
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "plain"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let n = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "attach", "id": n, "type": "example:Doc", "values": {"name": "no hook objects here"}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
    });
}

/// `query` from module code: without `where` the reserved keys page through all readable
/// objects; `equals` is equality without paging (at most 200); unknown keys beside reserved ones
/// are refused.
#[test]
fn module_query_without_where_pages_and_equals_compares() {
    rt().block_on(async {
        let e = Env::with_catalog(&example().0, &db_named("q_test")).await;
        e.activate().await;
        let mut ops = vec![];
        for i in 0..250 {
            ops.push(json!({"op": "create", "types": {"example:Note": {"title": format!("eq{i}"), "status": "open"}}}));
        }
        let (code, v) = e.post("/v1/orders", json!({"ops": ops})).await;
        assert_eq!(code, 200, "{v}");
        let q = |f: Value| e.op("rawQuery", json!({"filter": f}));
        let (code, v) = q(json!({"limit": 10})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["result"]["items"].as_array().map(|a| a.len()), Some(10), "limit is a page size, not an attribute: {v}");
        let next = v["result"]["next"].clone();
        assert!(next.is_string(), "{v}");
        let (_, v2) = q(json!({"limit": 10, "after": next})).await;
        assert_eq!(v2["result"]["items"].as_array().map(|a| a.len()), Some(10), "{v2}");
        assert_ne!(v2["result"]["items"][0]["id"], v["result"]["items"][0]["id"]);
        let (_, v) = q(json!({"limit": 0})).await;
        assert_eq!(v["result"]["items"].as_array().map(|a| a.len()), Some(1), "limit 0 counts as 1: {v}");
        let (_, v) = q(json!({"limit": 9999})).await;
        assert_eq!(v["result"]["items"].as_array().map(|a| a.len()), Some(250), "at most 500 per page: {v}");
        let (_, v) = q(json!({"references": false})).await;
        assert_eq!(v["result"]["items"].as_array().map(|a| a.len()), Some(100), "without limit 100: {v}");
        // equals: equality, no paging, at most 200
        let (code, v) = q(json!({"equals": {"status": "open"}})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["result"].as_array().map(|a| a.len()), Some(200), "{v}");
        let (code, v) = q(json!({"equals": {"title": "eq7"}})).await;
        assert_eq!((code, v["result"].as_array().map(|a| a.len())), (200, Some(1)), "{v}");
        let (code, v) = q(json!({"equals": {"status": "open"}, "limit": 5})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("query.bad_filter")), "{v}");
        let (code, v) = q(json!({"limit": 5, "colour": "red"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("query.bad_filter")), "{v}");
        // the older form, attributes only, still compares (as equals)
        let (code, v) = q(json!({"title": "eq9"})).await;
        assert_eq!((code, v["result"].as_array().map(|a| a.len())), (200, Some(1)), "{v}");
        // `room`: only the objects placed in that room, paged as any query
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "r", "types": {"base:Room": {"name": "notes here"}}},
                    {"op": "create", "ref": "a", "room": "r", "types": {"example:Note": {"title": "here a", "status": "open"}}},
                    {"op": "create", "ref": "b", "room": "r", "types": {"example:Note": {"title": "here b", "status": "done"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let room = v["created"]["r"].clone();
        let mut want = vec![v["created"]["a"].clone(), v["created"]["b"].clone()];
        want.sort_by_key(|x| x.as_str().unwrap_or_default().to_string());
        let (code, v) = q(json!({"room": room})).await;
        assert_eq!(code, 200, "{v}");
        let got: Vec<Value> = v["result"]["items"].as_array().unwrap().iter().map(|o| o["id"].clone()).collect();
        assert_eq!(got, want, "{v}");
        let (_, v) = q(json!({"room": room, "where": "status = 'done'"})).await;
        assert_eq!(v["result"]["items"].as_array().map(|a| a.len()), Some(1), "{v}");
        let (_, v) = q(json!({"room": room, "limit": 1})).await;
        assert_eq!(v["result"]["next"], want[0], "{v}");
        // an unknown room finds nothing; a room that is no id, or `room` beside `equals`, is refused
        let (code, v) = q(json!({"room": uuid::Uuid::new_v4().to_string()})).await;
        assert_eq!((code, v["result"]["items"].as_array().map(|a| a.len())), (200, Some(0)), "{v}");
        let (code, v) = q(json!({"room": "nowhere"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("query.bad_filter")), "{v}");
        let (code, v) = q(json!({"room": room, "equals": {"status": "open"}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("query.bad_filter")), "{v}");
    });
}

/// A signed package of the example module in `work/dist` (key in `work`); returns the package
/// path and the public key.
fn example_package(work: &Path, version: &str) -> (PathBuf, String) {
    example_package_from(work, version, &root().join("examples/example-module"))
}

/// The example module packed from a copy whose `module.version` is `version` (other contents, so
/// another checksum than [`example_package`]).
fn example_package_changed(work: &Path, version: &str) -> (PathBuf, String) {
    let src = work.join("example-module");
    std::fs::create_dir_all(&src).unwrap();
    let st = Command::new("cp").arg("-r").arg(root().join("examples/example-module/i3cm")).arg(&src).status().unwrap();
    assert!(st.success());
    let m = src.join("i3cm/module.ts");
    let text = std::fs::read_to_string(&m).unwrap();
    assert!(text.contains(r#"version: "1.1.0""#));
    std::fs::write(&m, text.replace(r#"version: "1.1.0""#, &format!(r#"version: "{version}""#))).unwrap();
    example_package_from(work, version, &src)
}

fn example_package_from(work: &Path, version: &str, repo: &Path) -> (PathBuf, String) {
    let root = root();
    let pack = root.join("tools/typecat/pack.mjs");
    std::fs::create_dir_all(work).unwrap();
    let out = Command::new("node").arg(&pack).arg("keygen").arg(work).output().unwrap();
    assert!(out.status.success());
    let pubkey = String::from_utf8(out.stdout).unwrap().trim().to_string();
    let st = Command::new("node")
        .arg(&pack)
        .arg(root.join("types"))
        .arg(repo)
        .arg("--wasm")
        .arg(root.join("examples/example-module/ops/target/wasm32-wasip2/release/i3cm_example_module.wasm"))
        .args(["--version", version, "--out"])
        .arg(work.join("dist"))
        .arg("--key")
        .arg(work.join("signing.pem"))
        .status()
        .unwrap();
    assert!(st.success());
    (work.join(format!("dist/example-{version}.tar.gz")), pubkey)
}

/// Guardian profiles come only from `base`: the installer refuses others (also with
/// `mandatory: true`); a part placed past the installer stays out at start, with the modules that
/// require it, and the server starts with the rest; `Model::new` refuses it as the second
/// safeguard.
#[test]
fn guardian_profiles_only_from_base() {
    use i3cm_server::install::{Trust, install_with, load_model};
    rt().block_on(async {
        let (_, _) = example();
        let db = db_named("guard_test");
        let work = std::env::temp_dir().join(format!("i3cm-guard-test-{}", uuid::Uuid::new_v4()));
        let (pkg, _) = example_package(&work, "0.9.0");
        // a package whose catalog part brings a guardian profile, marked mandatory
        let files = i3cm_server::install::verify_with(&std::fs::read(&pkg).unwrap(), None, &Trust { allow_unsigned: true, ..Default::default() }).unwrap().0;
        let mut part: Value = serde_json::from_slice(&files["module.json"]).unwrap();
        part["modules"][0]["mandatory"] = json!(true);
        part["modules"][0]["profiles"].as_array_mut().unwrap().push(json!({"name": "example:boss", "guardian": true, "includes": [], "rights": []}));
        let bad = work.join("dist/example-0.9.1.tar.gz");
        std::fs::write(&bad, repack_with(&std::fs::read(&pkg).unwrap(), "module.json", part.to_string().as_bytes())).unwrap();
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let base = i3cm_server::default_catalog();
        let e = install_with(&db, &base, &mods, &bad, &Trust { allow_unsigned: true, ..Default::default() }).await.unwrap_err();
        assert!(format!("{e:#}").contains("profile.guardian_not_allowed"), "{e:#}");
        assert!(!mods.join("example.json").exists(), "nothing written");
        // placed past the installer: left out at start, with a module that requires it; another
        // module loads
        std::fs::write(mods.join("example.json"), part.to_string()).unwrap();
        let module = |name: &str, requires: &[&str]| json!({"format": 1, "modules": [{"name": name, "requires": requires, "rooms": [], "profiles": [], "i18n": {}}], "types": [], "references": [], "textTypes": []});
        std::fs::write(mods.join("dep.json"), module("dep", &["base", "example"]).to_string()).unwrap();
        std::fs::write(mods.join("plain.json"), module("plain", &["base"]).to_string()).unwrap();
        let model = load_model(&base, Some(&mods)).unwrap();
        let names: Vec<&str> = model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
        assert!(names.contains(&"plain") && !names.contains(&"example") && !names.contains(&"dep"), "{names:?}");
        let gone: Vec<(&str, &str)> = model.not_loaded.iter().map(|n| (n.name.as_str(), n.error_id.as_str())).collect();
        assert!(gone.contains(&("example", "profile.guardian_not_allowed")) && gone.contains(&("dep", "profile.guardian_not_allowed")), "{gone:?}");
        // the server starts and lists them as not loaded
        let store = Store::connect(&db, model, 4).await.unwrap();
        let init = store.init_tenant(&format!("g-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let (addr, _t) = serve_with(store, None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let v: Value = reqwest::Client::new().get(format!("http://{addr}/v1/modules")).bearer_auth(&init.token).send().await.unwrap().json().await.unwrap();
        let ex = v.as_array().unwrap().iter().find(|m| m["name"] == "example").cloned().unwrap_or_default();
        assert_eq!((ex["loaded"].as_bool(), ex["loadError"]["error_id"].as_str()), (Some(false), Some("profile.guardian_not_allowed")), "{v}");
        assert!(v.as_array().unwrap().iter().any(|m| m["name"] == "plain" && m["loaded"] == true), "{v}");
        // base keeps its guardian; the merged catalog without the filter fails in Model::new
        let base_cat: i3cm_core::catalog::Catalog = serde_json::from_str(&std::fs::read_to_string(&base).unwrap()).unwrap();
        assert!(i3cm_core::catalog::guardian_outside_base(&base_cat).is_none());
        let mut with_boss = base_cat.clone();
        with_boss.modules.extend(serde_json::from_value::<i3cm_core::catalog::Catalog>(part.clone()).unwrap().modules);
        with_boss.types.extend(serde_json::from_value::<i3cm_core::catalog::Catalog>(part.clone()).unwrap().types);
        with_boss.references.extend(serde_json::from_value::<i3cm_core::catalog::Catalog>(part.clone()).unwrap().references);
        with_boss.text_types.extend(serde_json::from_value::<i3cm_core::catalog::Catalog>(part).unwrap().text_types);
        assert_eq!(i3cm_core::Model::new(with_boss).map(|_| ()).unwrap_err().error_id, "profile.guardian_not_allowed");
    });
}

/// A page check that fails leaves that module out, not the start: a page naming a profile of a
/// module its module does not require, a malformed page; a page naming a profile of a required
/// module goes with that module when it is left out.
#[test]
fn page_checks_leave_one_module_out_not_the_start() {
    use i3cm_server::install::{Verdict, load_model_checked};
    let mods = std::env::temp_dir().join(format!("i3cm-page-parts-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&mods).unwrap();
    let module = |name: &str, requires: &[&str], profiles: Value, pages: Value| json!({"format": 1, "modules": [{"name": name, "requires": requires, "rooms": [], "profiles": profiles, "i18n": {}, "pages": pages}], "types": [], "references": [], "textTypes": []});
    let w = |file: &str, v: Value| std::fs::write(mods.join(file), v.to_string()).unwrap();
    let needs_clerk = json!([{"name": "main", "level": "work", "title": "Main", "requires": {"profiles": ["pb:clerk"]}}]);
    w("pb.json", module("pb", &["base"], json!([{"name": "pb:clerk", "rights": []}]), json!([])));
    w("pa.json", module("pa", &["base", "pb"], json!([]), needs_clerk.clone()));
    w("pc.json", module("pc", &["base"], json!([]), needs_clerk));
    w("pd.json", module("pd", &["base"], json!([]), json!([{"name": "Bad", "level": "work", "title": "Bad"}])));
    w("pe.json", module("pe", &["base"], json!([]), json!([{"name": "main", "level": "work", "title": "Fine"}])));
    let base = i3cm_server::default_catalog();
    // pb loads: pa with it; pc and pd stay out on their own pages
    let model = load_model_checked(&base, Some(&mods), &|_, _, _| Verdict::Load).unwrap();
    let names: Vec<&str> = model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
    assert!(
        names.contains(&"pa") && names.contains(&"pb") && names.contains(&"pe") && !names.contains(&"pc") && !names.contains(&"pd"),
        "{names:?}"
    );
    let gone: Vec<(&str, &str)> = model.not_loaded.iter().map(|n| (n.name.as_str(), n.error_id.as_str())).collect();
    assert!(gone.contains(&("pc", "page.not_required")) && gone.contains(&("pd", "page.name")), "{gone:?}");
    assert!(model.not_loaded.iter().find(|n| n.name == "pc").unwrap().hint.contains("pb:clerk"), "{:?}", model.not_loaded);
    // pb left out later (another check refuses it): pa goes with it, the server still starts
    let check = |p: &Path, _: &[u8], _: &i3cm_core::catalog::Catalog| {
        if p.file_stem().is_some_and(|s| s == "pb") { Verdict::Drop("module.untrusted".into(), "refused".into()) } else { Verdict::Load }
    };
    let model = load_model_checked(&base, Some(&mods), &check).unwrap();
    let names: Vec<&str> = model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
    assert!(names.contains(&"pe") && !names.contains(&"pa") && !names.contains(&"pb"), "{names:?}");
    let _ = std::fs::remove_dir_all(&mods);
}

/// Guardian profiles stay out of reach by every detour: a module part named unlike its module, a
/// part holding the module base or no module, a profile including a guardian profile, a carrier
/// holding one. Rows of an earlier version (a module profile marked guardian, a not loaded
/// module's profile including `base:admin`, a module carrier assigned `base:admin`) give no
/// guardian either.
#[test]
fn guardian_profiles_cannot_be_reached_by_detours() {
    use i3cm_server::install::load_model;
    rt().block_on(async {
        let db = db_named("guard_detour_test");
        let mods = std::env::temp_dir().join(format!("i3cm-guard-detour-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&mods).unwrap();
        let base = i3cm_server::default_catalog();
        let module = |name: &str, profiles: Value, carriers: Value| json!({"format": 1, "modules": [{"name": name, "requires": ["base"], "rooms": [], "profiles": profiles, "carriers": carriers, "i18n": {}}], "types": [], "references": [], "textTypes": []});
        let w = |file: &str, v: Value| std::fs::write(mods.join(file), v.to_string()).unwrap();
        w("inc.json", module("inc", json!([{"name": "inc:boss", "includes": ["base:admin"], "rights": []}]), json!([])));
        w("deep.json", module("deep", json!([{"name": "deep:a", "includes": ["deep:b"], "rights": []}, {"name": "deep:b", "includes": ["base:admin"], "rights": []}]), json!([])));
        w("carr.json", module("carr", json!([]), json!([{"name": "carr:agent", "profiles": ["base:admin"]}])));
        w("zzz.json", module("plain", json!([]), json!([])));
        w("base.json", module("base", json!([]), json!([])));
        w("none.json", json!({"format": 1, "modules": [], "types": [], "references": [], "textTypes": []}));
        w("ok.json", module("ok", json!([{"name": "ok:reader", "includes": [], "rights": []}]), json!([])));
        let model = load_model(&base, Some(&mods)).unwrap();
        let gone: std::collections::BTreeMap<&str, &str> = model.not_loaded.iter().map(|n| (n.name.as_str(), n.error_id.as_str())).collect();
        for (n, id) in [("inc", "profile.guardian_not_allowed"), ("deep", "profile.guardian_not_allowed"), ("carr", "profile.guardian_not_allowed"), ("zzz", "module.bad_part"), ("base", "module.bad_part"), ("none", "module.bad_part")] {
            assert_eq!(gone.get(n).copied(), Some(id), "{n}: {gone:?}");
        }
        let names: Vec<&str> = model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
        assert!(names.contains(&"ok") && !names.contains(&"plain") && names.iter().filter(|n| **n == "base").count() == 1, "{names:?} {:?}", model.not_loaded);
        assert_eq!(model.catalog.modules.iter().find(|m| m.name == "base").map(|m| m.profiles.iter().any(|p| p.guardian)), Some(true), "the kernel's base stays");
        // Model::new refuses the detours as the second safeguard
        let mut cat: i3cm_core::catalog::Catalog = serde_json::from_str(&std::fs::read_to_string(&base).unwrap()).unwrap();
        cat.modules.extend(serde_json::from_value::<i3cm_core::catalog::Catalog>(module("inc", json!([{"name": "inc:boss", "includes": ["base:admin"], "rights": []}]), json!([]))).unwrap().modules);
        assert_eq!(i3cm_core::Model::new(cat).map(|_| ()).unwrap_err().error_id, "profile.guardian_not_allowed");
        // rows of an earlier version
        let store = Store::connect(&db, model, 4).await.unwrap();
        let init = store.init_tenant(&format!("gd-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let (addr, _t) = serve_with(store.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let order = |body: Value| http.post(format!("http://{addr}/v1/orders")).bearer_auth(&init.token).json(&body).send();
        let r: Value = order(json!({"ops": [{"op": "create", "ref": "a", "types": {"base:AgentAccount": {"login": "legacy-agent", "purpose": "test"}}}, {"op": "create", "ref": "b", "types": {"base:AgentAccount": {"login": "legacy-carrier", "purpose": "test"}}},
            {"op": "create", "ref": "c", "types": {"base:AgentAccount": {"login": "group-carrier", "purpose": "test"}}},
            {"op": "create", "ref": "g", "types": {"base:Group": {"name": "admins-of-old"}}},
            {"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}},
            {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": "g"},
            {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": "c"}]})).await.unwrap().json().await.unwrap();
        let gid: uuid::Uuid = r["created"]["g"].as_str().or_else(|| r["ids"]["g"].as_str()).map(|s| s.parse().unwrap()).unwrap_or_else(|| panic!("{r}"));
        let ids: Vec<uuid::Uuid> = ["a", "b", "c"].iter().map(|k| r["created"][k].as_str().or_else(|| r["ids"][k].as_str()).map(|s| s.parse().unwrap()).unwrap_or_else(|| panic!("{r}"))).collect();
        let (client, conn) = tokio_postgres::connect(&db, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        let t = init.tenant;
        // a profile of the module inc (not loaded) including base:admin, assigned to the first agent
        client.execute("INSERT INTO profile (tenant_id, name, guardian) VALUES ($1, 'inc:boss', false), ($1, 'old:boss', true) ON CONFLICT DO NOTHING", &[&t]).await.unwrap();
        client.execute("INSERT INTO profile_include (tenant_id, profile, includes) VALUES ($1, 'inc:boss', 'base:admin')", &[&t]).await.unwrap();
        let root = init.root_room;
        client.execute("INSERT INTO room_grant (tenant_id, assignment_id, profile, holder, room_id, profile_rooms) VALUES ($1, $2, 'inc:boss', $3, $4, true)", &[&t, &uuid::Uuid::new_v4(), &ids[0], &root]).await.unwrap();
        // the second agent a carrier of the loaded module ok, assigned base:admin
        client.execute("INSERT INTO module_carrier (tenant_id, module, name, account) VALUES ($1, 'ok', 'ok:agent', $2)", &[&t, &ids[1]]).await.unwrap();
        client.execute("INSERT INTO room_grant (tenant_id, assignment_id, profile, holder, room_id, profile_rooms) VALUES ($1, $2, 'base:admin', $3, $4, true)", &[&t, &uuid::Uuid::new_v4(), &ids[1], &root]).await.unwrap();
        // the third agent a carrier of the module ok, member of a group assigned base:admin: the
        // group does not make the module carrier a guardian
        client.execute("INSERT INTO module_carrier (tenant_id, module, name, account) VALUES ($1, 'ok', 'ok:helper', $2)", &[&t, &ids[2]]).await.unwrap();
        client.execute("INSERT INTO room_grant (tenant_id, assignment_id, profile, holder, room_id, profile_rooms) VALUES ($1, $2, 'base:admin', $3, $4, true)", &[&t, &uuid::Uuid::new_v4(), &gid, &root]).await.unwrap();
        // the hint of a module not loaded is shown to guardians only
        let guardian = |tok: String| {
            let http = http.clone();
            async move {
                let v: Value = http.get(format!("http://{addr}/v1/modules")).bearer_auth(tok).send().await.unwrap().json().await.unwrap();
                v.as_array().unwrap().iter().find(|m| m["name"] == "inc").map(|m| m["loadError"]["hint"].is_string()).unwrap()
            }
        };
        assert!(guardian(init.token.clone()).await, "the tenant administrator is a guardian");
        for id in &ids {
            let tok = store.test_token_unguarded(t, *id, Some(1)).await.unwrap().token;
            assert!(!guardian(tok).await, "no guardian through rows of an earlier version");
        }
        // a module profile marked guardian in the database is switched off at the next start
        let again = Store::connect(&db, load_model(&base, Some(&mods)).unwrap(), 2).await.unwrap();
        drop(again);
        let left: bool = client.query_one("SELECT guardian FROM profile WHERE tenant_id=$1 AND name='old:boss'", &[&t]).await.unwrap().get(0);
        assert!(!left, "guardian flag of a module profile removed at start");
        let admin: bool = client.query_one("SELECT guardian FROM profile WHERE tenant_id=$1 AND name='base:admin'", &[&t]).await.unwrap().get(0);
        assert!(admin, "base keeps its guardian");
    });
}

/// A container whose modules volume keeps an earlier package than the one installed last (its own
/// volume, blue/green, a volume restored apart from the database) keeps loading it: every package
/// installed on the instance counts, its signature checked under the current trust. A package
/// never installed, or one whose key is no longer trusted, stays out.
#[test]
fn a_container_keeps_an_earlier_installed_package() {
    use i3cm_server::install::{Trust, Verdict, install_with, installed_packages, load_model_checked, trust_check};
    use sha2::Digest;
    rt().block_on(async {
        let (_, _) = example();
        let db = db_named("mhistory_test");
        let work = std::env::temp_dir().join(format!("i3cm-mhistory-test-{}", uuid::Uuid::new_v4()));
        let (v1, key1) = example_package(&work.join("v1"), "0.9.0");
        // the later version (other contents) signed by another trusted key of the publisher
        let (v2, key2) = example_package_changed(&work.join("v2"), "1.0.1");
        let base = i3cm_server::default_catalog();
        let prod = Trust { keys: vec![key1, key2], bound: vec![], allow_unsigned: false };
        // container A installs 0.9.0 on its own modules volume
        let mods_a = work.join("modules-a");
        std::fs::create_dir_all(&mods_a).unwrap();
        install_with(&db, &base, &mods_a, &v1, &prod).await.unwrap();
        // container B installs 1.0.1 on another volume, same database
        let mods_b = work.join("modules-b");
        std::fs::create_dir_all(&mods_b).unwrap();
        install_with(&db, &base, &mods_b, &v2, &prod).await.unwrap();
        let (c, conn) = tokio_postgres::connect(&db, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        let latest: String = c.query_one("SELECT version FROM module_install WHERE name='example'", &[]).await.unwrap().get(0);
        assert_eq!(latest, "1.0.1", "the catalog's latest");
        assert_ne!(std::fs::read(&v1).unwrap(), std::fs::read(&v2).unwrap(), "two different packages");
        // A restarts: its kept 0.9.0 is still accepted
        let installed = installed_packages(&db).await.unwrap();
        let check = |mods: &std::path::Path, trust: &Trust| {
            let p = mods.join("example.json");
            let bytes = std::fs::read(&p).unwrap();
            let part: i3cm_core::catalog::Catalog = serde_json::from_slice(&bytes).unwrap();
            trust_check(mods, None, trust, &installed)(&p, &bytes, &part)
        };
        // the start-up check of a signed package logs nothing about unsigned packages, also where
        // they are allowed
        for trust in [prod.clone(), Trust { allow_unsigned: true, ..prod.clone() }] {
            let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let sink = log.clone();
            let sub = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || LogSink(sink.clone()))
                .with_max_level(tracing::Level::TRACE)
                .finish();
            let v = tracing::subscriber::with_default(sub, || check(&mods_a, &trust));
            assert!(matches!(v, Verdict::Verified(_)));
            let text = String::from_utf8(log.lock().unwrap().clone()).unwrap();
            assert!(!text.contains("unsigned") && !text.contains("no signature"), "{text}");
        }
        assert!(matches!(check(&mods_a, &prod), Verdict::Verified(_)), "A keeps its earlier package");
        assert!(matches!(check(&mods_b, &prod), Verdict::Verified(_)), "B its later one");
        // the key no longer trusted: dropped all the same
        let nokey = Trust { keys: vec![], bound: vec![], allow_unsigned: false };
        assert!(matches!(check(&mods_a, &nokey), Verdict::Drop(ref id, _) if id == "module.untrusted"));
        // A reports the package it loaded (version from the history), with the latest beside it
        let sha = |p: &std::path::Path| hex::encode(sha2::Sha256::digest(std::fs::read(p).unwrap()));
        let served = |mods: std::path::PathBuf| {
            let (db, base, prod, installed) = (db.clone(), base.clone(), prod.clone(), installed.clone());
            async move {
                let model = load_model_checked(&base, Some(&mods), &trust_check(&mods, None, &prod, &installed)).unwrap();
                let store = Store::connect(&db, model, 2).await.unwrap();
                let init = store.init_tenant(&format!("mh-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
                let (addr, t) = serve_with(store, None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
                let v: Value = reqwest::Client::new()
                    .get(format!("http://{addr}/v1/modules"))
                    .bearer_auth(&init.token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                drop(t);
                v.as_array().unwrap().iter().find(|m| m["name"] == "example").cloned().unwrap()
            }
        };
        let a = served(mods_a.clone()).await;
        assert_eq!((a["version"].as_str(), a["sha256"].as_str()), (Some("0.9.0"), Some(sha(&v1).as_str())), "A reports v1: {a}");
        assert_eq!(a["latest"], json!({"version": "1.0.1", "sha256": sha(&v2)}), "{a}");
        let b = served(mods_b.clone()).await;
        assert_eq!(
            (b["version"].as_str(), b["sha256"].as_str(), &b["latest"]),
            (Some("1.0.1"), Some(sha(&v2).as_str()), &Value::Null),
            "{b}"
        );
        // the history row of A's package deleted by hand (A started before): the version the
        // loaded module declares (its module.json names the package's version), never an empty one
        c.execute("DELETE FROM module_install_history WHERE name='example' AND sha256=$1", &[&sha(&v1)]).await.unwrap();
        let a = served(mods_a.clone()).await;
        assert_eq!((a["version"].as_str(), a["sha256"].as_str()), (Some("0.9.0"), Some(sha(&v1).as_str())), "declared version: {a}");
    });
}

/// A module's version comes from its package's `module.json`, never from the file name: a file
/// named otherwise installs with the declared version, a file named for another version and a
/// part without a version are refused (dry run too), and an entry an earlier kernel recorded as
/// 0.0.0 is corrected by installing the same package again.
#[test]
fn the_version_of_an_install_comes_from_the_package_not_its_file_name() {
    use i3cm_server::install::{Trust, dry_install_with, install_with};
    use sha2::Digest;
    rt().block_on(async {
        let (_, _) = example();
        let db = db_named("mhversion_test");
        let work = std::env::temp_dir().join(format!("i3cm-mhversion-test-{}", uuid::Uuid::new_v4()));
        let (v1, key) = example_package(&work.join("v1"), "0.9.0");
        let base = i3cm_server::default_catalog();
        let prod = Trust { keys: vec![key], bound: vec![], allow_unsigned: false };
        let dev = Trust { allow_unsigned: true, ..Default::default() };
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let (c, conn) = tokio_postgres::connect(&db, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        let sha = hex::encode(sha2::Sha256::digest(std::fs::read(&v1).unwrap()));
        let versions = || {
            let (c, sha) = (&c, sha.clone());
            async move {
                let i: String = c.query_one("SELECT version FROM module_install WHERE name='example'", &[]).await.unwrap().get(0);
                let h: String = c
                    .query_one("SELECT version FROM module_install_history WHERE name='example' AND sha256=$1", &[&sha])
                    .await
                    .unwrap()
                    .get(0);
                (i, h)
            }
        };
        let copy_as = |name: &str| {
            let p = work.join("v1/dist").join(name);
            std::fs::copy(&v1, &p).unwrap();
            std::fs::copy(v1.with_extension("gz.sig"), p.with_extension("gz.sig")).unwrap();
            p
        };
        // a file name that names no version: the version module.json declares
        let odd = copy_as("build.tar.gz");
        let r = install_with(&db, &base, &mods, &odd, &prod).await.unwrap();
        assert!(!r.unchanged, "{r:?}");
        assert_eq!(versions().await, ("0.9.0".into(), "0.9.0".into()), "stored with the declared version");
        // the same package under its own name: unchanged
        assert!(install_with(&db, &base, &mods, &v1, &prod).await.unwrap().unchanged);
        // a rest after the module's name that is no version names none
        let latest = copy_as("example-latest.tar.gz");
        assert!(install_with(&db, &base, &mods, &latest, &prod).await.unwrap().unchanged, "example-latest names no version");
        // a file name naming another version: refused, nothing changes; a dry run refuses it too
        let renamed = copy_as("example-0.9.0-r.tar.gz");
        let e = format!("{:#}", install_with(&db, &base, &mods, &renamed, &prod).await.unwrap_err());
        assert!(e.starts_with("install.version_mismatch:") && e.contains("0.9.0-r") && e.contains("declares 0.9.0"), "{e}");
        let sig = std::fs::read_to_string(v1.with_extension("gz.sig")).unwrap();
        let e = dry_install_with(&db, &base, &mods, &std::fs::read(&v1).unwrap(), Some(sig), "example-1.0.0.tar.gz", &prod)
            .await
            .err()
            .unwrap();
        assert!(format!("{e:#}").starts_with("install.version_mismatch:"), "{e:#}");
        assert_eq!(versions().await, ("0.9.0".into(), "0.9.0".into()), "nothing changed");
        // an entry an earlier kernel stored as 0.0.0 (package named otherwise): installing the
        // same package again is no "unchanged" and corrects both the entry and its history
        c.execute("UPDATE module_install SET version='0.0.0' WHERE name='example'", &[]).await.unwrap();
        c.execute("UPDATE module_install_history SET version='0.0.0' WHERE name='example'", &[]).await.unwrap();
        let r = install_with(&db, &base, &mods, &odd, &prod).await.unwrap();
        assert!(!r.unchanged, "a stored version other than the declared one is written again: {r:?}");
        assert_eq!(versions().await, ("0.9.0".into(), "0.9.0".into()), "corrected");
        assert!(install_with(&db, &base, &mods, &odd, &prod).await.unwrap().unchanged);
        // a module.json without a version: refused (unsigned on development, so the repacked
        // package is read at all)
        let files = i3cm_server::install::verify_with(&std::fs::read(&v1).unwrap(), None, &dev).unwrap().0;
        let mut part: Value = serde_json::from_slice(&files["module.json"]).unwrap();
        part["modules"][0].as_object_mut().unwrap().remove("version");
        let none = work.join("none.tar.gz");
        std::fs::write(&none, repack_with(&std::fs::read(&v1).unwrap(), "module.json", part.to_string().as_bytes())).unwrap();
        let e = format!("{:#}", install_with(&db, &base, &mods, &none, &dev).await.unwrap_err());
        assert!(e.starts_with("install.no_version:"), "{e}");
        assert_eq!(versions().await, ("0.9.0".into(), "0.9.0".into()), "nothing changed");
    });
}

/// Modules are checked like workers at every start: a kept package signed by a key trusted now,
/// holding the files in use; the image's bundle is trusted through the image; a module whose key
/// was removed stays out on production (loads untrusted on development) and comes back with the
/// key; packages missing after an update are fetched from the registry, the start not waiting.
#[test]
fn module_packages_are_checked_at_every_start() {
    use i3cm_server::install::{
        FETCHING, Trust, Verdict, fetch_missing_packages, install_with, installed_packages, kept_package, load_model_checked, trust_check,
    };
    rt().block_on(async {
        let (_, _) = example();
        let db = db_named("mtrust_test");
        let work = std::env::temp_dir().join(format!("i3cm-mtrust-test-{}", uuid::Uuid::new_v4()));
        let (pkg, key) = example_package(&work, "0.9.0");
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let base = i3cm_server::default_catalog();
        let prod = Trust { keys: vec![key.clone()], bound: vec![], allow_unsigned: false };
        install_with(&db, &base, &mods, &pkg, &prod).await.unwrap();
        let installed = installed_packages(&db).await.unwrap();
        let (kp, ks) = kept_package(&mods, "example");
        assert!(kp.exists() && ks.exists(), "package and signature are kept");
        let p = mods.join("example.json");
        let bytes = std::fs::read(&p).unwrap();
        let part: i3cm_core::catalog::Catalog = serde_json::from_slice(&bytes).unwrap();
        let verified = |v: Verdict| matches!(v, Verdict::Verified(c) if c.wasm.is_some());
        assert!(verified(trust_check(&mods, None, &prod, &installed)(&p, &bytes, &part)));
        // the key removed: production leaves the module out, the server starts with the rest
        let nokey = Trust { keys: vec![], bound: vec![], allow_unsigned: false };
        assert!(matches!(trust_check(&mods, None, &nokey, &installed)(&p, &bytes, &part), Verdict::Drop(ref id, _) if id == "module.untrusted"));
        let model = load_model_checked(&base, Some(&mods), &trust_check(&mods, None, &nokey, &installed)).unwrap();
        assert!(model.catalog.modules.iter().all(|m| m.name != "example") && model.not_loaded.iter().any(|n| n.name == "example" && n.error_id == "module.untrusted" && !n.fetch));
        assert!(model.catalog.modules.iter().any(|m| m.name == "base"));
        // development loads it marked untrusted; the key back, it loads trusted again
        let dev = Trust { allow_unsigned: true, ..Default::default() };
        let model = load_model_checked(&base, Some(&mods), &trust_check(&mods, None, &dev, &installed)).unwrap();
        assert!(model.catalog.modules.iter().any(|m| m.name == "example") && model.untrusted == vec!["example".to_string()] && model.code.is_empty());
        assert!(verified(trust_check(&mods, None, &prod, &installed)(&p, &bytes, &part)));
        // a kept package that is validly signed but not the one installed (module_install) stays
        // out: an older or never installed package does not load
        let other = std::collections::BTreeMap::from([("example".to_string(), std::collections::BTreeSet::from(["0".repeat(64)]))]);
        assert!(matches!(trust_check(&mods, None, &prod, &other)(&p, &bytes, &part), Verdict::Drop(_, ref h) if h.contains("not one installed")));
        assert!(matches!(trust_check(&mods, None, &prod, &std::collections::BTreeMap::new())(&p, &bytes, &part), Verdict::Drop(..)));
        // a file changed by hand no longer matches the kept package
        let wasm = std::fs::read(mods.join("example.wasm")).unwrap();
        std::fs::write(mods.join("example.wasm"), b"changed").unwrap();
        assert!(matches!(trust_check(&mods, None, &prod, &installed)(&p, &bytes, &part), Verdict::Drop(..)));
        std::fs::write(mods.join("example.wasm"), &wasm).unwrap();
        // checked, then the code swapped before it is compiled: the runtime refuses it
        let model = load_model_checked(&base, Some(&mods), &trust_check(&mods, None, &prod, &installed)).unwrap();
        assert!(model.code.get("example").and_then(|c| c.wasm.clone()).is_some(), "the checked code's checksum is kept");
        let store = Store::connect(&db, model, 4).await.unwrap();
        std::fs::write(mods.join("example.wasm"), b"swapped after the check").unwrap();
        // only that module is refused; the runtime (and the server) starts with the others
        let rt = i3cm_server::runtime_with(&store, &mods, &prod).expect("the start goes on");
        assert_eq!(rt.code_changed(), vec!["example".to_string()]);
        let init = store.init_tenant(&format!("cc-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let ctx = store.ctx(init.tenant, init.admin_account).await.unwrap();
        let e = rt.run_op(&ctx, "example", "greet", &json!({}), None).await.unwrap_err();
        assert_eq!(e.error_id, "module.code_changed");
        // and the module list says so (the hint for administrators)
        let (addr, _t) = serve_with(store.clone(), Some(rt.clone()), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let list: Value = reqwest::Client::new().get(format!("http://{addr}/v1/modules")).bearer_auth(&init.token).send().await.unwrap().json().await.unwrap();
        let ex = list.as_array().unwrap().iter().find(|m| m["name"] == "example").expect("listed").clone();
        assert_eq!((ex["loadError"]["error_id"].as_str(), ex["code"].as_bool()), (Some("module.code_changed"), Some(false)), "{ex}");
        assert!(ex["loadError"]["hint"].as_str().is_some(), "{ex}");
        std::fs::write(mods.join("example.wasm"), &wasm).unwrap();
        assert!(i3cm_server::runtime_with(&store, &mods, &prod).is_ok(), "the checked code loads");
        // the image's bundle: the part byte for byte and the same files, trusted without a package;
        // a changed file is not
        let bundled = work.join("bundled");
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::copy(mods.join("example.json"), bundled.join("example.json")).unwrap();
        std::fs::copy(mods.join("example.wasm"), bundled.join("example.wasm")).unwrap();
        // the sources the installer placed belong to the module's files as well
        let st = Command::new("cp").arg("-r").arg(mods.join("src")).arg(&bundled).status().unwrap();
        assert!(st.success());
        // and its UI files (the icons of its default views)
        if mods.join("ui").is_dir() {
            let st = Command::new("cp").arg("-r").arg(mods.join("ui")).arg(&bundled).status().unwrap();
            assert!(st.success());
        }
        std::fs::remove_file(&kp).unwrap();
        assert!(verified(trust_check(&mods, Some(&bundled), &nokey, &installed)(&p, &bytes, &part)));
        // the part named like a bundled module but with other bytes is not the bundle
        let mut changed = bytes.clone();
        changed.push(b'\n');
        assert!(matches!(trust_check(&mods, Some(&bundled), &nokey, &installed)(&p, &changed, &part), Verdict::Fetch(ref h) if h == FETCHING));
        std::fs::write(bundled.join("example.wasm"), b"other").unwrap();
        assert!(matches!(trust_check(&mods, Some(&bundled), &nokey, &installed)(&p, &bytes, &part), Verdict::Fetch(ref h) if h == FETCHING));
        // a package without its signature is fetched as well
        std::fs::copy(&pkg, &kp).unwrap();
        std::fs::remove_file(&ks).unwrap();
        assert!(matches!(trust_check(&mods, None, &prod, &installed)(&p, &bytes, &part), Verdict::Fetch(_)));
        std::fs::remove_file(&kp).unwrap();
        let model = load_model_checked(&base, Some(&mods), &trust_check(&mods, None, &prod, &installed)).unwrap();
        assert!(model.not_loaded.iter().any(|n| n.name == "example" && n.fetch), "marked for fetching, not by its text");
        // update from a version that kept no package: fetched from the registry by name, version
        // and checksum of module_install, then trusted at the next start
        let entry: Value = serde_json::from_slice(&std::fs::read(work.join("dist/example-0.9.0.json")).unwrap()).unwrap();
        let reg = work.join("registry.json");
        std::fs::write(&reg, json!({"format": 1, "modules": [{"name": "example", "version": "0.9.0", "requires": ["base"], "sha256": entry["sha256"], "package": pkg.display().to_string(), "signature": format!("{}.sig", pkg.display())}]}).to_string()).unwrap();
        let per = std::time::Duration::from_secs(2);
        let lines = fetch_missing_packages(&db, &mods, Some(&reg.display().to_string()), &prod, &["example".to_string()], per, per * 3).await;
        assert!(lines[0].contains("restart needed"), "{lines:?}");
        assert!(kp.exists() && ks.exists(), "package and signature kept together");
        assert!(std::fs::read_dir(kp.parent().unwrap()).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().contains(".part-")), "no temporary files left");
        assert!(verified(trust_check(&mods, None, &prod, &installed)(&p, &bytes, &part)));
        // a registry without the package, a registry that hangs, no registry: only lines, quickly
        std::fs::remove_file(&kp).unwrap();
        std::fs::write(&reg, json!({"format": 1, "modules": []}).to_string()).unwrap();
        let lines = fetch_missing_packages(&db, &mods, Some(&reg.display().to_string()), &prod, &["example".to_string()], per, per * 3).await;
        assert!(lines[0].contains("install it again"), "{lines:?}");
        let hang = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/registry.json", hang.local_addr().unwrap());
        let t0 = std::time::Instant::now();
        let lines = fetch_missing_packages(&db, &mods, Some(&url), &prod, &["example".to_string()], per, per * 3).await;
        assert!(t0.elapsed() < per * 2 && lines[0].contains("did not answer"), "{lines:?} after {:?}", t0.elapsed());
        let lines = fetch_missing_packages(&db, &mods, None, &prod, &["example".to_string()], per, per * 3).await;
        assert!(lines[0].contains("no registry"), "{lines:?}");
        drop(hang);
    });
}

/// `@uniqueIn("room")` seen in `order()`: the call answers the conflicts of its objects without
/// judgement; the end of the order decides (end-state principle): resolved in a second call it
/// passes, refused by the module the module's error comes back, left alone it fails at the end.
#[test]
fn unique_in_room_conflicts_are_reported_by_order_and_decided_at_the_end() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let tag =
            |local: &str, code: &str| json!({"op": "create", "ref": local, "room": "example", "types": {"example:Label": {"code": code}}});
        // A with w; an order without a conflict answers an empty list
        let (code, v) = e.op("uniqueProbe", json!({"first": [tag("a", "w")]})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["first"]["conflicts"], json!([]), "{v}");
        let a = v["first"]["a"].as_str().unwrap().to_string();
        let count = |e: &Env| {
            let (base, token) = (e.base.clone(), e.token.clone());
            async move {
                let v: Value = reqwest::Client::new()
                    .get(format!("{base}/v1/types/example:Label/objects?limit=50"))
                    .bearer_auth(token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                v.as_array().unwrap().len()
            }
        };
        assert_eq!(count(&e).await, 1);
        // B with w, then A changed in a second call: the first call names A, the order passes
        let (code, v) = e
            .op(
                "uniqueProbe",
                json!({"first": [tag("b", "w")], "second": [{"op": "update", "id": a, "types": {"example:Label": {"code": "w2"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let c = &v["first"]["conflicts"][0];
        assert_eq!(
            (c["error_id"].as_str(), c["id"].as_str(), c["type"].as_str(), c["attribute"].as_str()),
            (Some("integrity.not_unique"), Some(a.as_str()), Some("example:Label"), Some("code")),
            "{v}"
        );
        assert!(c["room"].is_string(), "{v}");
        assert_eq!(count(&e).await, 2, "both objects stand");
        // C with w (taken by B now): the module refuses with its own error, nothing written
        let (code, v) = e.op("uniqueProbe", json!({"first": [tag("c", "w")], "refuse": true})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("example.duplicate")), "{v}");
        assert_eq!(count(&e).await, 2);
        // left alone: the order fails at its end, nothing written
        let (code, v) = e.op("uniqueProbe", json!({"first": [tag("d", "w")]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("integrity.not_unique")), "{v}");
        assert_eq!(count(&e).await, 2);
    });
}

/// A data source only reads, whoever calls it; what it calls inherits that. The refusal names
/// the reason.
#[test]
fn a_data_source_only_reads_and_what_it_calls_inherits_that() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e.op("noteData", json!({})).await;
        assert_eq!((code, v["read"].as_bool()), (200, Some(true)), "reading works: {v}");
        let (code, v) = e.op("noteData", json!({"write": true})).await;
        assert_eq!(
            (code, v["error_id"].as_str(), v["params"]["reason"].as_str()),
            (400, Some("module.read_only"), Some("data source")),
            "{v}"
        );
        let (code, v) = e.op("sourceCallsWriter", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.read_only")), "the callee inherits the read-only handle: {v}");
        let (code, v) = e.op("callNoteData", json!({})).await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (400, Some("module.read_only")),
            "called from a writing operation, it still only reads: {v}"
        );
        assert!(!e.notes().await.iter().any(|n| n.contains("data source")), "nothing written");
        // an ordinary operation still writes
        let (code, v) = e.op("addNote", json!({"title": "plain"})).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// A schedule runs on demand in a development tenant, for its administrator, as the module's
/// carrier, audited with who asked; elsewhere it is refused.
#[test]
fn a_schedule_runs_on_demand_in_development_tenants_only() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e.post("/v1/modules/example/schedules/tick/run", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.development_only")), "not a development tenant: {v}");
        let dev = e.store.init_tenant_with(&format!("dev-{}", uuid::Uuid::new_v4()), "admin", true).await.unwrap();
        let post = |path: String, token: String| {
            let http = e.http.clone();
            let base = e.base.clone();
            async move {
                let r = http.post(format!("{base}{path}")).bearer_auth(token).json(&json!({})).send().await.unwrap();
                let code = r.status().as_u16();
                (code, r.json::<Value>().await.unwrap_or(Value::Null))
            }
        };
        let (code, v) = post("/v1/modules/example/activate".into(), dev.token.clone()).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = post("/v1/modules/example/schedules/nope/run".into(), dev.token.clone()).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("module.unknown_schedule")), "{v}");
        let (code, v) = post("/v1/modules/example/schedules/tick/run".into(), dev.token.clone()).await;
        assert_eq!(code, 200, "{v}");
        let carrier = v["identity"].as_str().unwrap().to_string();
        let c = e.store.client().await.unwrap();
        let row = c.query_one("SELECT account, tool FROM txn WHERE tenant_id=$1 AND tool LIKE 'schedule run by %' ORDER BY id DESC LIMIT 1", &[&dev.tenant]).await.unwrap();
        let (account, tool): (uuid::Uuid, String) = (row.get(0), row.get(1));
        assert_eq!(account.to_string(), carrier, "it runs as the module's carrier");
        assert_eq!(tool, format!("schedule run by {}", dev.admin_account), "the audit names who asked");
        assert!(v["result"]["id"].is_string(), "the operation ran and wrote its note: {v}");
        let row = c.query_one("SELECT identity, target FROM txn_audit WHERE tenant_id=$1 AND action='schedule_run' ORDER BY txn DESC LIMIT 1", &[&dev.tenant]).await.unwrap();
        assert_eq!((row.get::<_, uuid::Uuid>(0), row.get::<_, Option<String>>(1)), (dev.admin_account, Some(carrier.clone())), "the caller as an account in the audit trail");
        assert!(v["result"].get("_written").is_none(), "the module's answer, without the kernel's report: {v}");
        // a run of the same schedule in progress (its generator row held): refused, not run twice
        e.store.reconcile_module_generators(dev.tenant).await.unwrap();
        let mut hold = e.store.client().await.unwrap();
        let tx = hold.transaction().await.unwrap();
        tx.query_one(
            "SELECT 1 FROM object WHERE tenant_id=$1 AND id=(SELECT object_id FROM t_base_generator WHERE tenant_id=$1 AND \"origin\"='module' AND \"module\"='example' AND \"name\"='schedule:tick' AND valid_to IS NULL AND deleted_at IS NULL LIMIT 1) FOR UPDATE",
            &[&dev.tenant],
        )
        .await
        .unwrap();
        let (code, v) = post("/v1/modules/example/schedules/tick/run".into(), dev.token.clone()).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("module.schedule_running")), "{v}");
        tx.rollback().await.unwrap();
        // a deactivated carrier does not run
        c.execute("UPDATE t_base_account SET deactivated=true WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&dev.tenant, &account]).await.unwrap();
        let (code, v) = post("/v1/modules/example/schedules/tick/run".into(), dev.token.clone()).await;
        assert!(code != 200 && matches!(v["error_id"].as_str(), Some("auth.account_inactive" | "generator.identity_inactive")), "{code} {v}");
        c.execute("UPDATE t_base_account SET deactivated=false WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&dev.tenant, &account]).await.unwrap();
        // an account that does not administer the tenant may not (the carrier itself here)
        let tok = e.store.test_token_unguarded(dev.tenant, account, Some(1)).await.unwrap().token;
        let (code, v) = post("/v1/modules/example/schedules/tick/run".into(), tok).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    });
}

/// A dry run of an activation answers as the activation and keeps nothing; the module list
/// names version and checksum of installed packages.
#[test]
fn an_activation_dry_run_keeps_nothing_and_the_module_list_names_versions() {
    rt().block_on(async {
        let e = Env::new().await;
        let (code, dry) = e.post("/v1/modules/example/activate?dry_run=true", json!({})).await;
        assert_eq!((code, dry["dry_run"].as_bool()), (200, Some(true)), "{dry}");
        let (_, list) = e.get("/v1/modules").await;
        let ex = list.as_array().unwrap().iter().find(|m| m["name"] == "example").cloned().unwrap();
        assert_eq!(ex["active"], json!(false), "still inactive: {ex}");
        assert!(e.store.account_by_login(e.tenant, "example:system").await.is_err(), "no carrier left");
        let (code, real) = e.post("/v1/modules/example/activate", json!({})).await;
        assert_eq!(code, 200, "{real}");
        for k in ["rooms", "profiles", "carriers", "rights", "imprinted"] {
            assert_eq!(dry[k], real[k], "{k}: the dry run answers as the activation");
        }
        assert!(real.get("dry_run").is_none(), "{real}");
        // the test modules come from the directory, not from an installed package
        let (_, list) = e.get("/v1/modules").await;
        let ex = list.as_array().unwrap().iter().find(|m| m["name"] == "example").cloned().unwrap();
        assert_eq!(ex["active"], json!(true), "{ex}");
        assert!(ex.get("version").is_some() && ex.get("sha256").is_some() && ex.get("bundled").is_some(), "{ex}");
        // not installed as a package here: the version the module declares, not the kernel's;
        // loaded from a modules directory, not from the image's bundle
        assert_eq!((ex["version"].as_str(), ex["bundled"].as_bool()), (Some("1.1.0"), Some(false)), "{ex}");
    });
}

/// A tenant whose module sync has not run for the running catalog (a new container after an
/// upgrade) answers every tenant request with `tenant.syncing` (503, `Retry-After`) but its
/// read-only self-description; the first request syncs it ahead of the others, then it answers.
#[test]
fn a_tenant_not_yet_synced_answers_503_and_is_synced_first() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let c = e.store.client().await.unwrap();
        c.execute("DELETE FROM tenant_sync WHERE tenant_id=$1", &[&e.tenant]).await.unwrap();
        // the sync of the tenant waits for this lock: every request meets the tenant closed
        let hold = e.store.client().await.unwrap();
        hold.execute("SELECT pg_advisory_lock(hashtextextended('i3cm-sync:' || ($1::uuid)::text, 0))", &[&e.tenant]).await.unwrap();
        // a new container: same database and catalog, fresh process state
        let (model, dir) = example();
        let store = Store::connect(&db_url(), i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap().with_files(&e.data).unwrap();
        let rt2 = i3cm_server::runtime(&store, dir).unwrap();
        let (addr, _t) = serve_with(store.clone(), Some(rt2), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let get = |path: &str| http.get(format!("http://{addr}{path}")).bearer_auth(&e.token).send();
        let r = get("/v1/types/example:Note/objects").await.unwrap();
        assert_eq!(r.status().as_u16(), 503);
        assert_eq!(r.headers().get("retry-after").and_then(|v| v.to_str().ok()), Some("5"));
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error_id"], "tenant.syncing", "{v}");
        // writes and module operations wait as well
        let r = http
            .post(format!("http://{addr}/v1/modules/example/ops/greet"))
            .bearer_auth(&e.token)
            .json(&json!({"name": "x"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 503);
        let r = http
            .post(format!("http://{addr}/v1/orders"))
            .bearer_auth(&e.token)
            .json(&json!({"ops": [{"op": "create", "types": {"example:Template": {"title": "t"}}}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 503);
        // the self-description answers meanwhile
        for path in ["/v1/catalog", "/v1/types", "/v1/modules", "/v1/me"] {
            let r = get(path).await.unwrap();
            assert_eq!(r.status().as_u16(), 200, "{path}");
        }
        // who the caller is, nothing read with rights not yet synced
        let me: Value = get("/v1/me").await.unwrap().json().await.unwrap();
        assert_eq!(me["_tenant"]["syncing"], json!(true), "{me}");
        assert!(me.get("parts").is_none() && me.get("displayName").is_none(), "{me}");
        hold.execute("SELECT pg_advisory_unlock_all()", &[]).await.unwrap();
        // the priority sync opens the tenant
        let mut open = false;
        for _ in 0..300 {
            if get("/v1/types/example:Note/objects").await.unwrap().status().as_u16() == 200 {
                open = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(open, "the first request synced the tenant");
        let complete: bool = c.query_one("SELECT complete FROM tenant_sync WHERE tenant_id=$1", &[&e.tenant]).await.unwrap().get(0);
        assert!(complete);
        // the start sync finds nothing left to do for it
        let all = store.sync_modules_all_with(false).await.unwrap();
        assert!(!all.iter().any(|s| s.tenant == e.tenant), "{all:?}");
    });
}

/// The scheduler skips a module waiting for its lifecycle hooks like a run claimed elsewhere: no
/// failure counted, no resting; once the module is synced, the run happens.
#[test]
fn scheduler_skips_a_module_waiting_for_its_lifecycle_hooks_without_failing() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, g) = e
            .post("/v1/generators", json!({"rrule": "FREQ=HOURLY", "target": {"op": "example:addNote", "params": {"title": "held-run"}}}))
            .await;
        assert_eq!(code, 200, "{g}");
        let gid = uuid::Uuid::parse_str(g["id"].as_str().unwrap()).unwrap();
        let c = e.store.client().await.unwrap();
        c.execute(
            "UPDATE t_base_generator SET \"since\" = now() - interval '3 hours' WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
            &[&e.tenant, &gid],
        )
        .await
        .unwrap();
        // the module's upgrade did not run in this tenant
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        for _ in 0..4 {
            e.rt.tick("one").await.unwrap();
        }
        let (code, g2) = e.get(&format!("/v1/generators/{gid}")).await;
        assert_eq!(code, 200, "{g2}");
        assert_eq!((g2["state"].as_str(), g2["failures"].as_i64().unwrap_or(0)), (Some("active"), 0), "{g2}");
        assert!(!e.notes().await.iter().any(|n| n == "held-run"));
        // synced: the run happens
        c.execute("UPDATE module_version SET version='1.1.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        // (a pass of another test may hold the run for a moment: then it runs there)
        for _ in 0..50 {
            e.rt.tick("one").await.unwrap();
            if e.notes().await.iter().any(|n| n == "held-run") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(e.notes().await.iter().filter(|n| *n == "held-run").count(), 1);
    });
}

/// The cost of a run's version, measured: the rows a run writes for its generator (its version in
/// the type table, its line in `object_change`, its transaction in `txn` and `txn_audit`), each
/// with its share of the tables' indexes. Every successful run writes this; nothing trims it.
#[test]
fn the_versions_of_runs_are_measured() {
    rt().block_on(async {
        let e = Env::with_catalog(&example().0, &db_named("g_volume")).await;
        e.activate().await;
        ready(&e).await;
        let (code, g) = e.post("/v1/generators", json!({"rrule": "FREQ=HOURLY", "target": {"op": "example:addNote", "params": {"title": "volume"}}})).await;
        assert_eq!(code, 200, "{g}");
        let gid = g["id"].as_str().unwrap().to_string();
        gen_set(&e, &gid, "\"since\" = now() - interval '3 hours'").await;
        // the occurrence opened again before each pass (the last run's due moved back): one run,
        // one version each
        for _ in 0..200 {
            gen_set(&e, &gid, "\"lastRun\" = jsonb_set(coalesce(\"lastRun\", '{}'), '{due}', '\"2000-01-01T00:00:00Z\"')").await;
            e.rt.tick("one").await.unwrap();
        }
        let c = e.store.client().await.unwrap();
        let id = uuid::Uuid::parse_str(&gid).unwrap();
        c.batch_execute("ANALYZE t_base_generator; ANALYZE object_change; ANALYZE txn; ANALYZE txn_audit;").await.unwrap();
        let runs: i64 = c
            .query_one("SELECT count(*) FROM t_base_generator WHERE tenant_id=$1 AND object_id=$2 AND \"lastRun\"->>'result'='ok'", &[&e.tenant, &id])
            .await
            .unwrap()
            .get(0);
        assert!(runs >= 150, "{runs}");
        let txns = "SELECT x.valid_from FROM t_base_generator x WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.\"lastRun\"->>'result'='ok'";
        let mut total = 0f64;
        let mut parts = vec![];
        for (table, rows) in [
            ("t_base_generator", "SELECT pg_column_size(r.*) AS b FROM t_base_generator r WHERE r.tenant_id=$1 AND r.object_id=$2 AND r.\"lastRun\"->>'result'='ok'".to_string()),
            ("object_change", format!("SELECT pg_column_size(r.*) AS b FROM object_change r WHERE r.tenant_id=$1 AND r.object_id=$2 AND r.txn IN ({txns})")),
            ("txn", format!("SELECT pg_column_size(r.*) AS b FROM txn r WHERE r.tenant_id=$1 AND r.id IN ({txns})")),
            ("txn_audit", format!("SELECT pg_column_size(r.*) AS b FROM txn_audit r WHERE r.tenant_id=$1 AND r.txn IN ({txns})")),
        ] {
            // the rows of the runs: their bytes and a line pointer each
            let r = c.query_one(&format!("SELECT count(*)::float8, coalesce(avg(b), 0)::float8 FROM ({rows}) q"), &[&e.tenant, &id]).await.unwrap();
            let (n, heap): (f64, f64) = (r.get(0), r.get(1));
            // each row's share of the table's indexes (their size over the table's rows)
            let idx: f64 = c
                .query_one(
                    "SELECT coalesce(sum(pg_relation_size(i.indexrelid)), 0)::float8 / greatest(max(t.reltuples), 1)::float8 FROM pg_index i JOIN pg_class t ON t.oid=i.indrelid WHERE i.indrelid = $1::text::regclass",
                    &[&table],
                )
                .await
                .unwrap()
                .get(0);
            let per_run = n / runs as f64 * (heap + 4.0 + idx);
            parts.push(format!("{table}: {:.1} rows, {heap:.0} + 4 + {idx:.0} index bytes each", n / runs as f64));
            total += per_run;
        }
        eprintln!("a run's version: {total:.0} bytes ({}); one run a minute: {:.1} MB a day per generator", parts.join("; "), total * 1440.0 / 1_000_000.0);
        assert!(total < 4096.0, "{total}");
    });
}

/// A generator of a module that is not active in the tenant is skipped, not failed: its
/// occurrences are closed as `skipped`, no failure counted, no resting; once the module is
/// active again, the next occurrence runs.
#[test]
fn scheduler_skips_an_inactive_module_without_failing() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, g) = e.post("/v1/generators", json!({"rrule": "FREQ=HOURLY", "target": {"op": "example:addNote", "params": {"title": "inactive-run"}}})).await;
        assert_eq!(code, 200, "{g}");
        let gid = uuid::Uuid::parse_str(g["id"].as_str().unwrap()).unwrap();
        // one pass while active: the module's schedules become generators
        e.rt.tick("one").await.unwrap();
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE t_base_generator SET \"since\" = now() - interval '3 hours' WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &gid]).await.unwrap();
        let active = c.query("DELETE FROM module_active WHERE tenant_id=$1 AND name='example' RETURNING *", &[&e.tenant]).await.unwrap();
        assert_eq!(active.len(), 1);
        for _ in 0..4 {
            e.rt.tick("one").await.unwrap();
        }
        let state: (String, i64) = c
            .query_one("SELECT \"state\", coalesce(\"failures\", 0) FROM t_base_generator WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &gid])
            .await
            .map(|r| (r.get(0), r.get(1)))
            .unwrap();
        assert_eq!(state, ("active".to_string(), 0));
        // the module's schedules are kept while it is inactive
        let kept: i64 = c
            .query_one("SELECT count(*) FROM t_base_generator WHERE tenant_id=$1 AND \"module\"='example' AND \"name\" LIKE 'schedule:%' AND valid_to IS NULL AND deleted_at IS NULL", &[&e.tenant])
            .await
            .unwrap()
            .get(0);
        let declared = e.store.model.catalog.modules.iter().find(|m| m.name == "example").unwrap().schedules.len() as i64;
        assert_eq!(kept, declared);
        assert!(!e.notes().await.iter().any(|n| n == "inactive-run"));
        // the skipped occurrence is closed as such (its version says so): it does not stay open
        let skipped: i64 = c
            .query_one("SELECT count(*) FROM t_base_generator WHERE tenant_id=$1 AND object_id=$2 AND \"lastRun\"->>'result'='skipped'", &[&e.tenant, &gid])
            .await
            .unwrap()
            .get(0);
        assert!((1..=2).contains(&skipped), "one version per occurrence, however many passes: {skipped}");
        let (_, g2) = e.get(&format!("/v1/generators/{gid}")).await;
        assert_eq!(g2["runs"][0]["result"], "skipped", "{g2}");
        // active again: the next occurrence runs
        c.execute("INSERT INTO module_active (tenant_id, name) VALUES ($1, 'example')", &[&e.tenant]).await.unwrap();
        c.execute("UPDATE t_base_generator SET \"lastRun\" = NULL WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &gid]).await.unwrap();
        e.rt.tick("one").await.unwrap();
        assert_eq!(e.notes().await.iter().filter(|n| *n == "inactive-run").count(), 1);
    });
}

/// A catalog with a second module `twin` running the example's code: its lifecycle hooks
/// write templates of the example, and it has a hook on the example's templates.
fn twin_catalog() -> (PathBuf, PathBuf) {
    static TWIN: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    TWIN.get_or_init(|| {
        let (model, dir) = example();
        let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
        let ex = cat["modules"].as_array().unwrap().iter().find(|m| m["name"] == "example").cloned().unwrap();
        let mut twin = ex.clone();
        twin["name"] = json!("twin");
        twin["requires"] = json!(["base", "example"]);
        twin["rooms"] = json!([]);
        twin["profiles"] = json!([{ "name": "twin:writer", "rights": [{ "sign": "+", "art": ["read", "write", "create"], "types": ["example:Template"], "room": "root" }], "includes": [], "guardian": false }]);
        twin["carriers"] = json!([{ "name": "twin:system", "profiles": ["twin:writer"] }]);
        twin["operations"] = json!([{ "name": "setup", "impersonates": [] }, { "name": "greet", "impersonates": [] }]);
        twin["hooks"] = json!([
            { "on": "activate", "op": "setup", "phase": "after" },
            { "on": "upgrade", "op": "setup", "phase": "after" },
            { "type": "example:Template", "on": "create", "phase": "before", "op": "greet" }
        ]);
        twin["schedules"] = json!([]);
        twin["i18n"] = json!({});
        twin["aspects"] = json!([]);
        twin["roomKinds"] = json!([]);
        twin["mandatory"] = json!(false);
        if let Some(o) = twin.as_object_mut() {
            o.remove("filters");
        }
        cat["modules"].as_array_mut().unwrap().push(twin);
        let p = model.with_file_name("catalog-twin.json");
        std::fs::write(&p, cat.to_string()).unwrap();
        let d = dir.with_file_name(format!("{}-twin", dir.file_name().unwrap().to_string_lossy()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::copy(dir.join("example.wasm"), d.join("example.wasm")).unwrap();
        std::fs::copy(dir.join("example.wasm"), d.join("twin.wasm")).unwrap();
        (p, d)
    })
    .clone()
}

/// Two modules updated together, the first one's upgrade writing what the second one's hooks see
/// while the second still waits for its own upgrade: the first is tried again once the second
/// synced, and both end up on the new version.
#[test]
fn a_lifecycle_module_reaching_another_pending_one_is_synced_after_it() {
    rt().block_on(async {
        let (cat, dir) = twin_catalog();
        // a database of its own: the twin catalog differs from the example catalog of the shared
        // database, whose syncs (other tests, operator passes over all tenants) would reach this tenant
        let e = Env::with_dir(&cat, &db_named("twin_pending_test"), &dir).await;
        e.activate().await;
        let (code, v) = e.post("/v1/modules/twin/activate", json!({})).await;
        assert_eq!(code, 200, "{v}");
        // the example's upgrade creates the missing guide; the twin has a hook on new templates
        let (code, v) = e.get("/v1/types/example:Template/objects?attr=purpose&eq=guide").await;
        assert_eq!(code, 200, "{v}");
        let guide = v.as_array().and_then(|a| a.first()).cloned().unwrap_or_else(|| panic!("{v}"));
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": guide["id"]}]})).await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name IN ('example', 'twin')", &[&e.tenant])
            .await
            .unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        let versions: Vec<(String, Option<String>)> = c
            .query(
                "SELECT name, version FROM module_version WHERE tenant_id=$1 AND name IN ('example', 'twin') ORDER BY name",
                &[&e.tenant],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        assert_eq!(versions, vec![("example".to_string(), Some("1.1.0".to_string())), ("twin".to_string(), Some("1.1.0".to_string()))]);
        let (code, v) = e.op("greet", json!({"name": "x"})).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// A module whose sync fails outside its lifecycle hooks (a profile naming a room the tenant does
/// not have) is held for the catalog: its operations answer `module.upgrade_pending` instead of
/// running with the rights of before.
#[test]
fn a_module_whose_sync_failed_is_held_also_without_a_lifecycle_failure() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (model, dir) = example();
        let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        ex["requires"] = json!(["base", "fibu"]);
        let writer = ex["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "example:writer").unwrap();
        writer["rights"].as_array_mut().unwrap().push(json!({ "sign": "+", "art": ["read"], "types": ["example:Note"], "room": "fibu" }));
        let p = model.with_file_name("catalog-held.json");
        std::fs::write(&p, cat.to_string()).unwrap();
        // a new container with that catalog
        let store = Store::connect(&db_url(), i3cm_server::load_catalog(&p).unwrap(), 8).await.unwrap().with_files(&e.data).unwrap();
        let rt2 = i3cm_server::runtime(&store, dir).unwrap();
        let s = store.sync_modules(e.tenant).await.unwrap();
        let err = s.failed.iter().find(|x| x.params.get("module") == Some(&json!("example"))).unwrap_or_else(|| panic!("{s:?}"));
        assert_eq!(err.error_id, "profile.foreign_room", "{err:?}");
        let (addr, _t) = serve_with(store.clone(), Some(rt2), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let r = reqwest::Client::new()
            .post(format!("http://{addr}/v1/modules/example/ops/greet"))
            .bearer_auth(&e.token)
            .json(&json!({"name": "x"}))
            .send()
            .await
            .unwrap();
        let code = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        assert_eq!((code, v["error_id"].as_str()), (409, Some("module.upgrade_pending")), "{v}");
        // the tenant itself is open
        let r =
            reqwest::Client::new().get(format!("http://{addr}/v1/types/example:Note/objects")).bearer_auth(&e.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
    });
}

/// All module syncs of a process share its slots ((pool − 3) / 3, a reserve stays for requests): requests to many tenants
/// not yet synced do not start a sync each at once.
#[test]
fn priority_syncs_wait_for_a_free_slot() {
    rt().block_on(async {
        let url = db_named("slots_test");
        let (model, _) = example();
        let first = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap();
        let mut tenants = vec![];
        for _ in 0..6 {
            tenants.push(first.init_tenant(&format!("slots-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant);
        }
        // a new process: the tenants are not synced for it, and their syncs wait for these locks
        let locker = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 2).await.unwrap();
        let hold = locker.client().await.unwrap();
        for t in &tenants {
            hold.execute("DELETE FROM tenant_sync WHERE tenant_id=$1", &[t]).await.unwrap();
            hold.execute("SELECT pg_advisory_lock(hashtextextended('i3cm-sync:' || ($1::uuid)::text, 0))", &[t]).await.unwrap();
        }
        let store = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 12).await.unwrap();
        assert_eq!(store.sync_slots().0, 3, "a pool of 12 gives (12 − 3) / 3 slots");
        for t in &tenants {
            assert!(!store.tenant_open(*t).await.unwrap());
        }
        let waiting = || async {
            hold.query_one("SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND NOT granted AND database=(SELECT oid FROM pg_database WHERE datname=current_database())", &[])
                .await
                .unwrap()
                .get::<_, i64>(0)
        };
        let mut seen = 0;
        for _ in 0..200 {
            seen = waiting().await;
            if seen >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        // give a sync beyond the slots time to show up
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        seen = seen.max(waiting().await);
        assert_eq!(seen, 3, "only as many syncs as slots run at once");
        hold.execute("SELECT pg_advisory_unlock_all()", &[]).await.unwrap();
        for t in &tenants {
            let mut open = false;
            for _ in 0..300 {
                if store.tenant_synced(*t).await.unwrap() {
                    open = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            assert!(open, "every tenant is synced in turn");
        }
        assert!(store.sync_slots().1 <= 4, "{:?}", store.sync_slots());
    });
}

/// A container of catalog X after one of catalog Y synced the tenant (a rollback X→Y→X, mixed
/// operation): its own record no longer counts as complete, so its start sync brings the
/// tenant back to its catalog.
#[test]
fn a_sync_of_another_catalog_makes_the_tenant_sync_again() {
    rt().block_on(async {
        let url = db_named("rollback_test");
        let (model, _) = example();
        let x = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap();
        let t = x.init_tenant(&format!("rb-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        assert!(!x.sync_modules_all_with(false).await.unwrap().iter().any(|s| s.tenant == t), "synced for X");
        let mut cat: Value = serde_json::from_str(&std::fs::read_to_string(model).unwrap()).unwrap();
        cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap()["version"] = json!("1.2.0");
        let p = model.with_file_name("catalog-rollback-y.json");
        std::fs::write(&p, cat.to_string()).unwrap();
        let y = Store::connect(&url, i3cm_server::load_catalog(&p).unwrap(), 8).await.unwrap();
        y.sync_modules(t).await.unwrap();
        let again = x.sync_modules_all_with(false).await.unwrap();
        assert!(again.iter().any(|s| s.tenant == t), "X syncs the tenant again: {again:?}");
    });
}

/// The arts of the example writer's first right in a tenant.
async fn writer_arts(c: &tokio_postgres::Client, t: uuid::Uuid) -> Vec<String> {
    c.query_one("SELECT arts FROM profile_right WHERE tenant_id=$1 AND profile='example:writer' AND idx=0", &[&t]).await.unwrap().get(0)
}

/// The advisory lock a tenant's sync holds from start to record.
const TENANT_SYNC_KEY: &str = "hashtextextended('i3cm-sync:' || ($1::uuid)::text, 0)";

/// A module held after a failed sync whose upgrade writes what its own hooks see: the sync
/// releases it inside its own transaction, so its hooks are not refused as held, and it recovers.
#[test]
fn a_held_module_whose_upgrade_reaches_its_own_hooks_recovers() {
    rt().block_on(async {
        let (cat, dir) = twin_catalog();
        // a database of its own: the twin catalog differs from the example catalog of the shared
        // database, whose syncs (other tests, operator passes over all tenants) would reach this tenant
        let e = Env::with_dir(&cat, &db_named("twin_held_test"), &dir).await;
        e.activate().await;
        let (code, v) = e.post("/v1/modules/twin/activate", json!({})).await;
        assert_eq!(code, 200, "{v}");
        // the twin's upgrade brings the guide back, and the twin has a hook on new templates
        let (code, v) = e.get("/v1/types/example:Template/objects?attr=purpose&eq=guide").await;
        assert_eq!(code, 200, "{v}");
        let guide = v.as_array().and_then(|a| a.first()).cloned().unwrap_or_else(|| panic!("{v}"));
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": guide["id"]}]})).await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        // no sync of this process is running or queued any more (the syncs the activations
        // queued): nothing but this test's own sync releases the twin (the
        // test runs no scheduler, which would retry held modules)
        let mut idle = false;
        for _ in 0..600 {
            let st = e.store.sync_status();
            if st["running"] == json!(0) && st["queuedBackground"] == json!(0) && st["queuedRequested"] == json!(0) {
                idle = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(idle, "{}", e.store.sync_status());
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='twin'", &[&e.tenant]).await.unwrap();
        // held after an earlier failed sync of this catalog
        let catalog: String = c.query_one("SELECT catalog FROM tenant_sync WHERE tenant_id=$1", &[&e.tenant]).await.unwrap().get(0);
        c.execute(
            "INSERT INTO module_held (tenant_id, catalog, module, error_id) VALUES ($1,$2,'twin','example.setup_refused')",
            &[&e.tenant, &catalog],
        )
        .await
        .unwrap();
        let (code, v) = e.post("/v1/modules/twin/ops/greet", json!({"name": "x"})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("module.upgrade_pending")), "{v}");
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(s.changes.iter().any(|c| c == "twin: released after an earlier failed sync"), "{s:?}");
        let held: i64 = c.query_one("SELECT count(*) FROM module_held WHERE tenant_id=$1", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(held, 0);
        let version: Option<String> =
            c.query_one("SELECT version FROM module_version WHERE tenant_id=$1 AND name='twin'", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(version.as_deref(), Some("1.1.0"));
        let (code, v) = e.get("/v1/types/example:Template/objects?attr=purpose&eq=guide").await;
        assert_eq!((code, v.as_array().map(Vec::len)), (200, Some(1)), "{v}");
        let (code, v) = e.post("/v1/modules/twin/ops/greet", json!({"name": "x"})).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// Requested tenants are synced before the rest of the background pass: with one slot and the
/// pass queued for every tenant, the tenant asked for is the next one synced, not the last.
#[test]
fn a_requested_tenant_is_synced_ahead_of_the_background_pass() {
    rt().block_on(async {
        let url = db_named("queue_test");
        let (model, _) = example();
        let first = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap();
        for _ in 0..8 {
            first.init_tenant(&format!("queue-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        }
        let order = first.tenant_ids().await.unwrap();
        let c = first.client().await.unwrap();
        c.execute("DELETE FROM tenant_sync", &[]).await.unwrap();
        // the single slot of the new process waits on the first tenant of the pass
        let hold = first.client().await.unwrap();
        hold.execute(&format!("SELECT pg_advisory_lock({TENANT_SYNC_KEY})"), &[&order[0]]).await.unwrap();
        let store = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 3).await.unwrap();
        assert_eq!(store.sync_slots().0, 1);
        let bg = store.clone();
        let pass = tokio::spawn(async move { bg.sync_modules_all_with(false).await });
        let mut queued = 0;
        for _ in 0..300 {
            queued = store.sync_status()["queuedBackground"].as_u64().unwrap_or(0);
            if queued as usize == order.len() - 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(queued as usize, order.len() - 1, "{}", store.sync_status());
        let last = *order.last().unwrap();
        assert!(!store.tenant_open(last).await.unwrap());
        assert_eq!(store.sync_status()["queuedRequested"], json!(1), "{}", store.sync_status());
        hold.execute("SELECT pg_advisory_unlock_all()", &[]).await.unwrap();
        let all = pass.await.unwrap().unwrap();
        assert_eq!(all.len(), order.len(), "the pass waited for its own tenants: {all:?}");
        // the order of the syncs (each records the start of its locked transaction): the first
        // tenant of the pass, held at the lock, then the requested one
        let synced: Vec<uuid::Uuid> =
            c.query("SELECT tenant_id FROM tenant_sync ORDER BY synced_at", &[]).await.unwrap().iter().map(|r| r.get(0)).collect();
        assert_eq!(synced.len(), order.len());
        let at = synced.iter().position(|t| *t == last).unwrap();
        assert_eq!((synced[0], at), (order[0], 1), "the requested tenant came right after the one under way");
    });
}

/// A database error of the statement (here a CHECK violation raised by a trigger) fails only the
/// module it happened in: the tenant opens with the module held. A fault of the database itself
/// (insufficient resources) fails the sync as a whole: nothing recorded, the tenant stays closed.
#[test]
fn a_statement_error_holds_the_module_and_a_database_fault_keeps_the_tenant_closed() {
    rt().block_on(async {
        let url = db_named("dberr_test");
        let (model, _) = example();
        let x = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap();
        let t = x.init_tenant(&format!("dberr-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        let c = x.client().await.unwrap();
        c.batch_execute(
            "CREATE TABLE IF NOT EXISTS test_refuse (code text);
             CREATE OR REPLACE FUNCTION test_refuse_right() RETURNS trigger LANGUAGE plpgsql AS $$
             DECLARE c text; BEGIN SELECT code INTO c FROM test_refuse LIMIT 1;
               IF c IS NOT NULL AND NEW.profile = 'example:writer' THEN RAISE EXCEPTION 'refused by a test' USING ERRCODE = c; END IF;
               RETURN NEW; END $$;
             DROP TRIGGER IF EXISTS test_refuse_right ON profile_right;
             CREATE TRIGGER test_refuse_right BEFORE INSERT ON profile_right FOR EACH ROW EXECUTE FUNCTION test_refuse_right();
             DELETE FROM test_refuse; INSERT INTO test_refuse VALUES ('23514');",
        )
        .await
        .unwrap();
        // new versions change the writer's rights: its sync writes profile_right
        let variant = |tag: &str, art: &'static str| {
            example_catalog_variant(tag, move |ex| {
                let w = ex["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "example:writer").unwrap();
                w["rights"][0]["art"] = json!(["read", art]);
            })
        };
        let y = Store::connect(&url, i3cm_server::load_catalog(&variant("dberr-y", "write")).unwrap(), 8).await.unwrap();
        let s = y.sync_modules(t).await.unwrap();
        let err = s.failed.iter().find(|e| e.params.get("module") == Some(&json!("example"))).unwrap_or_else(|| panic!("{s:?}"));
        assert_eq!(err.params.get("sqlstate"), Some(&json!("23514")), "{err:?}");
        assert!(y.tenant_synced(t).await.unwrap(), "the tenant opens");
        let held: i64 =
            c.query_one("SELECT count(*) FROM module_held WHERE tenant_id=$1 AND module='example'", &[&t]).await.unwrap().get(0);
        assert_eq!(held, 1);
        // a fault of the database: the sync fails as a whole
        c.execute("UPDATE test_refuse SET code='53300'", &[]).await.unwrap();
        let z = Store::connect(&url, i3cm_server::load_catalog(&variant("dberr-z", "create")).unwrap(), 8).await.unwrap();
        let e = z.sync_modules(t).await.unwrap_err();
        assert_eq!(e.params.get("sqlstate"), Some(&json!("53300")), "{e:?}");
        assert!(!z.tenant_synced(t).await.unwrap(), "the tenant stays closed");
        assert_eq!(z.sync_status()["failing"][0]["failures"], json!(1), "{}", z.sync_status());
        c.execute("DELETE FROM test_refuse", &[]).await.unwrap();
        let s = z.sync_modules(t).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(z.tenant_synced(t).await.unwrap());
        assert_eq!(z.sync_status()["failing"], json!([]));
        c.batch_execute("DROP TRIGGER IF EXISTS test_refuse_right ON profile_right").await.unwrap();
    });
}

/// The live instance started last decides. During a rolling deploy X → Y, an instance of X
/// started before Y keeps serving a tenant Y synced (its own row stale) and does not sync it back,
/// also not on a request; an instance of X started after Y (a rollback) brings it back to X first,
/// and Y, now the older one, serves it as X left it while that instance is live. Once no instance
/// of the later catalog is live any more, the older one is no longer superseded: its heartbeat
/// queues the tenant and syncs it to its own catalog.
#[test]
fn the_live_instance_started_last_decides_which_catalog_a_tenant_follows() {
    rt().block_on(async {
        let url = db_named("stale_test");
        let model = example_catalog_variant("stale-x", |_| {});
        let serving = |m: PathBuf| {
            let url = url.clone();
            async move {
                let s = Store::connect(&url, i3cm_server::load_catalog(&m).unwrap(), 8).await.unwrap();
                s.set_instance_timing(1, 3);
                s.register_instance().await.unwrap();
                s
            }
        };
        let x = serving(model.clone()).await;
        let init = x.init_tenant(&format!("stale-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let t = init.tenant;
        // a second instance of X, started before Y
        let x2 = serving(model.clone()).await;
        assert!(x2.tenant_synced(t).await.unwrap());
        let y = serving(example_catalog_variant("stale-y", |ex| ex["version"] = json!("1.2.0"))).await;
        assert!(x.sync_status()["generation"].as_i64() < y.sync_status()["generation"].as_i64(), "generations increase");
        y.sync_modules(t).await.unwrap();
        tokio::time::sleep(i3cm_store::sync_gate::OPEN_TTL + std::time::Duration::from_secs(1)).await;
        let c = x.client().await.unwrap();
        let (cx, cy) = (x.sync_status()["catalog"].as_str().unwrap().to_string(), y.sync_status()["catalog"].as_str().unwrap().to_string());
        assert_eq!(sync_state(&c, t, &cx).await.as_deref(), Some("stale"));
        // X2 and X are older than Y, which is live: they serve the tenant as Y left it
        assert!(x2.tenant_open(t).await.unwrap(), "X2, started before Y, keeps serving");
        assert!(x.tenant_synced(t).await.unwrap(), "X too");
        // a sync of an older instance (not an operator's) leaves it as it is
        let s = x2.sync_modules(t).await.unwrap();
        assert!(s.changes.is_empty() && s.warnings.iter().any(|w| w.starts_with("superseded")), "{s:?}");
        assert_eq!(x2.sync_status()["supersededTenants"], json!(1), "{}", x2.sync_status());
        // the older container reports module.stale (control panel, operator status) and changes
        // no profiles; the later one does not
        let profiles = "SELECT md5(coalesce((SELECT string_agg(p::text, ',' ORDER BY p::text) FROM profile p WHERE p.tenant_id=$1), '') || coalesce((SELECT string_agg(r::text, ',' ORDER BY r::text) FROM profile_right r WHERE r.tenant_id=$1), ''))";
        let before: String = c.query_one(profiles, &[&t]).await.unwrap().get(0);
        x2.sync_modules(t).await.unwrap();
        let after: String = c.query_one(profiles, &[&t]).await.unwrap().get(0);
        assert_eq!(after, before, "the older container writes no profiles");
        assert_eq!(x2.sync_status()["stale"], json!(true), "{}", x2.sync_status());
        assert_eq!(y.sync_status()["stale"], json!(false), "{}", y.sync_status());
        let (addr, _srv) = serve_with(x2.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let mods: Value = reqwest::Client::new().get(format!("http://{addr}/v1/modules")).bearer_auth(&init.token).send().await.unwrap().json().await.unwrap();
        let example = mods.as_array().unwrap().iter().find(|m| m["name"] == "example").cloned().unwrap();
        assert_eq!(example["stale"]["error_id"], json!("module.stale"), "{example}");
        assert!(example["template"].is_boolean(), "whether the module brings a template: {example}");
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_ne!(sync_state(&c, t, &cy).await.as_deref(), Some("stale"), "Y's record stands");
        // a rollback: an instance of X started after Y brings the tenant back to X first
        let x3 = serving(model.clone()).await;
        assert!(!x3.tenant_open(t).await.unwrap(), "X3 finds the tenant closed");
        let mut open = false;
        for _ in 0..300 {
            if x3.tenant_synced(t).await.unwrap() {
                open = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(open, "X3 synced the tenant back");
        assert_eq!(sync_state(&c, t, &cy).await.as_deref(), Some("stale"));
        tokio::time::sleep(i3cm_store::sync_gate::OPEN_TTL + std::time::Duration::from_secs(1)).await;
        assert!(y.tenant_open(t).await.unwrap(), "Y, now older than X3, serves the tenant as X3 left it");
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(sync_state(&c, t, &cy).await.as_deref(), Some("stale"), "Y did not sync it back");
        y.heartbeat_once().await;
        assert_eq!(y.sync_status()["liveInstances"][&cx], json!(3), "{}", y.sync_status());
        // the instances of X go: Y is no longer superseded and brings the tenant to its catalog
        for i in [&x, &x2, &x3] {
            i.retire_instance().await.unwrap();
        }
        y.heartbeat_once().await;
        let mut back = false;
        for _ in 0..300 {
            // held_modules: the catalog's lifecycle hooks wait for module code (none here)
            if matches!(sync_state(&c, t, &cy).await.as_deref(), Some("complete" | "held_modules")) {
                back = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(back, "Y synced the tenant once no instance of X was live: {:?}", sync_state(&c, t, &cy).await);
        assert_eq!(sync_state(&c, t, &cx).await.as_deref(), Some("stale"));
        assert_eq!(y.sync_status()["supersededTenants"], json!(0), "{}", y.sync_status());
        // an operator's sync is forced: X3, though no longer live, syncs it to its catalog on purpose
        let s = x3.sync_modules_forced(t).await.unwrap();
        assert!(!s.warnings.iter().any(|w| w.starts_with("superseded")), "{s:?}");
        assert_ne!(sync_state(&c, t, &cx).await.as_deref(), Some("stale"));
    });
}

/// A later instance that stops without signing off (a crash) still supersedes for the grace:
/// the older instance serves its tenants as it left them and does not sync them back. After the
/// grace the older instance syncs them to its catalog in the background and serves them as they
/// are meanwhile: no `tenant.syncing` in between. A tenant deleted meanwhile is dropped, not synced.
#[test]
fn an_older_instance_takes_tenants_back_after_the_grace_without_closing_them() {
    rt().block_on(async {
        let url = db_named("grace_test");
        let serving = |m: PathBuf| {
            let url = url.clone();
            async move {
                let s = Store::connect(&url, i3cm_server::load_catalog(&m).unwrap(), 8).await.unwrap();
                s.set_instance_timing(1, 2);
                s.set_instance_grace(4);
                s.register_instance().await.unwrap();
                s
            }
        };
        let x = serving(example_catalog_variant("grace-x", |_| {})).await;
        let t = x.init_tenant(&format!("grace-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        let gone_name = format!("grace-gone-{}", uuid::Uuid::new_v4());
        let gone = x.init_tenant(&gone_name, "admin").await.unwrap().tenant;
        let y = serving(example_catalog_variant("grace-y", |ex| ex["version"] = json!("1.2.0"))).await;
        y.sync_modules(t).await.unwrap();
        y.sync_modules(gone).await.unwrap();
        tokio::time::sleep(i3cm_store::sync_gate::OPEN_TTL + std::time::Duration::from_secs(1)).await;
        let c = x.client().await.unwrap();
        let cx = x.sync_status()["catalog"].as_str().unwrap().to_string();
        assert!(x.tenant_open(t).await.unwrap() && x.tenant_open(gone).await.unwrap(), "X serves both as Y left them");
        // counted by X's heartbeat: give a slow host a few beats
        for _ in 0..20 {
            if x.sync_status()["supersededTenants"] == json!(2) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        assert_eq!(x.sync_status()["supersededTenants"], json!(2), "{}", x.sync_status());
        // Y crashes: its heartbeat stops, its row stays; one tenant is deleted meanwhile
        y.stop_heartbeat();
        x.purge_tenant(&gone_name, Some(&gone_name), "test").await.unwrap();
        // past Y's liveness (2 s), within its grace (4 s more): X still serves t as Y left it
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        assert!(x.tenant_open(t).await.unwrap(), "within the grace the tenant stays open");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(sync_state(&c, t, &cx).await.as_deref(), Some("stale"), "not synced back within the grace");
        // after the grace: open all the time, and synced back to X in the background
        let mut back = false;
        for _ in 0..400 {
            assert!(x.tenant_open(t).await.unwrap(), "never closed while it is taken back");
            if matches!(sync_state(&c, t, &cx).await.as_deref(), Some("complete" | "held_modules")) {
                back = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(back, "X synced the tenant back after the grace: {:?}", sync_state(&c, t, &cx).await);
        x.heartbeat_once().await;
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let rows: i64 = c.query_one("SELECT count(*) FROM tenant_sync WHERE tenant_id=$1", &[&gone]).await.unwrap().get(0);
        assert_eq!(rows, 0, "the deleted tenant is not synced");
        assert_eq!(x.sync_status()["supersededTenants"], json!(0), "{}", x.sync_status());
        assert_eq!(x.sync_status()["failing"], json!([]), "{}", x.sync_status());
    });
}

/// The grace ends `I3CM_INSTANCE_GRACE` seconds after the stopped instance stopped counting as
/// live, not that long after the older instance noticed: its heartbeat takes the tenant back
/// then, without any request. While the take-back has not succeeded, `reclaiming` counts it.
#[test]
fn the_heartbeat_takes_a_tenant_back_when_the_grace_ends() {
    rt().block_on(async {
        let url = db_named("grace_end_test");
        let serving = |m: PathBuf| {
            let url = url.clone();
            async move {
                let s = Store::connect(&url, i3cm_server::load_catalog(&m).unwrap(), 8).await.unwrap();
                s.set_instance_timing(1, 5);
                s.set_instance_grace(2);
                s.register_instance().await.unwrap();
                s
            }
        };
        let x = serving(example_catalog_variant("grace-end-x", |_| {})).await;
        let t = x.init_tenant(&format!("grace-end-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        let y = serving(example_catalog_variant("grace-end-y", |ex| ex["version"] = json!("1.2.0"))).await;
        y.sync_modules(t).await.unwrap();
        tokio::time::sleep(i3cm_store::sync_gate::OPEN_TTL + std::time::Duration::from_secs(1)).await;
        let c = x.client().await.unwrap();
        let cx = x.sync_status()["catalog"].as_str().unwrap().to_string();
        assert!(x.tenant_open(t).await.unwrap(), "X serves the tenant as Y left it");
        y.heartbeat_once().await;
        y.stop_heartbeat();
        let stopped = std::time::Instant::now();
        // live for 5 s after its last heartbeat, then 2 s of grace: X's heartbeat (every second)
        // takes the tenant back at about 7 s; noticing at 5-6 s and adding live and grace (7 s)
        // would only start at 12 s. No request touches the tenant meanwhile.
        let mut back = None;
        while stopped.elapsed() < std::time::Duration::from_secs(20) {
            if matches!(sync_state(&c, t, &cx).await.as_deref(), Some("complete" | "held_modules")) {
                back = Some(stopped.elapsed());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let back = back.expect("X took the tenant back");
        assert!(back >= std::time::Duration::from_secs(6), "not within the grace: {back:?}");
        assert!(back < std::time::Duration::from_secs(11), "taken back when the grace ended, not live+grace after noticing: {back:?}");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(x.sync_status()["reclaiming"], json!(0), "the take-back succeeded: {}", x.sync_status());
    });
}

/// A take-back that keeps failing stays visible: `reclaiming` counts the tenant, and its entry
/// under `failing` says it is being taken back.
#[test]
fn a_failing_take_back_is_counted_as_reclaiming() {
    rt().block_on(async {
        let url = db_named("reclaiming_test");
        let serving = |m: PathBuf| {
            let url = url.clone();
            async move {
                let s = Store::connect(&url, i3cm_server::load_catalog(&m).unwrap(), 8).await.unwrap();
                s.set_instance_timing(1, 2);
                s.set_instance_grace(1);
                s.register_instance().await.unwrap();
                s
            }
        };
        let x = serving(example_catalog_variant("reclaiming-x", |_| {})).await;
        let t = x.init_tenant(&format!("reclaiming-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        let y = serving(example_catalog_variant("reclaiming-y", |ex| ex["version"] = json!("1.2.0"))).await;
        y.sync_modules(t).await.unwrap();
        tokio::time::sleep(i3cm_store::sync_gate::OPEN_TTL + std::time::Duration::from_secs(1)).await;
        assert!(x.tenant_open(t).await.unwrap());
        // the tenant's sync lock is held elsewhere: every take-back waits and fails
        x.set_sync_lock_timeout(1);
        let mut hc = x.client().await.unwrap();
        let hold = hc.transaction().await.unwrap();
        hold.execute(i3cm_store::sync_gate::SYNC_LOCK_SQL, &[&t]).await.unwrap();
        y.stop_heartbeat();
        let mut seen = false;
        for _ in 0..200 {
            let st = x.sync_status();
            let flagged =
                st["failing"].as_array().is_some_and(|f| f.iter().any(|e| e["tenant"] == json!(t) && e["reclaiming"] == json!(true)));
            if st["reclaiming"] == json!(1) && flagged {
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(seen, "a failing take-back is counted: {}", x.sync_status());
        assert!(x.tenant_open(t).await.unwrap(), "the tenant stays open meanwhile");
        hold.rollback().await.unwrap();
    });
}

/// Instances that register while the generation sequence lags far behind the recorded instances
/// (a database restored with an older sequence) all get distinct generations, also when they
/// register at the same time.
#[test]
fn instances_register_with_distinct_generations_after_a_restored_sequence() {
    rt().block_on(async {
        let url = db_named("register_lag_test");
        let m = example_catalog_variant("register-lag", |_| {});
        let first = Store::connect(&url, i3cm_server::load_catalog(&m).unwrap(), 4).await.unwrap();
        let c = first.client().await.unwrap();
        // the database ran migrations already; record instances far ahead of the sequence
        c.execute("INSERT INTO server_instance (generation, catalog, host) SELECT g, 'old', 'old' FROM generate_series(1, 400) g ON CONFLICT DO NOTHING", &[]).await.unwrap();
        c.execute("SELECT setval('server_generation', 1)", &[]).await.unwrap();
        // every insert waits a moment (this test's own database): two fallbacks that move the
        // sequence and insert without serializing take the same generation and one fails
        c.batch_execute(
            "CREATE OR REPLACE FUNCTION slow_instance() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(0.3); RETURN NEW; END $$; \
             DROP TRIGGER IF EXISTS slow_instance ON server_instance; \
             CREATE TRIGGER slow_instance BEFORE INSERT ON server_instance FOR EACH ROW EXECUTE FUNCTION slow_instance();",
        )
        .await
        .unwrap();
        // all connected first, then all register at once
        let mut stores = vec![];
        for _ in 0..8 {
            stores.push(Store::connect(&url, i3cm_server::load_catalog(&m).unwrap(), 2).await.unwrap());
        }
        let go = std::sync::Arc::new(tokio::sync::Barrier::new(stores.len()));
        let mut tasks = vec![];
        for s in stores {
            let go = go.clone();
            tasks.push(tokio::spawn(async move {
                go.wait().await;
                s.register_instance().await
            }));
        }
        let mut gens = std::collections::BTreeSet::new();
        for t in tasks {
            let g = t.await.unwrap().expect("registered");
            assert!(g > 400, "past the recorded instances: {g}");
            assert!(gens.insert(g), "distinct generations: {g} twice");
        }
        c.batch_execute("DROP TRIGGER IF EXISTS slow_instance ON server_instance").await.unwrap();
    });
}

/// Upload a small file as the account of `token` in `e`; answers the ticket.
async fn upload_as(e: &Env, token: &str, bytes: &[u8]) -> String {
    let r = e.http.post(format!("{}/v1/upload-tokens", e.base)).bearer_auth(token).send().await.unwrap();
    let t: Value = r.json().await.unwrap();
    let r = e
        .http
        .post(format!("{}?single=1", t["url"].as_str().unwrap()))
        .header("authorization", format!("Upload {}", t["token"].as_str().unwrap()))
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: Value = r.json().await.unwrap();
    v["ticket"].as_str().unwrap().to_string()
}

/// Upload a small file as the administrator of `e`; answers the ticket.
async fn upload_small(e: &Env, bytes: &[u8]) -> String {
    upload_as(e, &e.token, bytes).await
}

/// Module code built against `i3cm:module@0.7.0` attaches a ticket passed in its parameters as
/// `upload`: whoever holds a ticket may attach it once, the rights on the object decide. A made
/// up ticket and one of another tenant are `ticket.invalid`.
#[test]
fn a_carrier_attaches_a_ticket_its_caller_passed_in() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let h = upload_small(&e, b"%PDF-1.4 one").await;
        let (code, v) = e.op("storeUpload", json!({"upload": h})).await;
        assert_eq!(code, 200, "{v}");
        let doc = v["doc"].as_str().unwrap().to_string();
        let r = e.http.get(format!("{}/v1/objects/{doc}/content", e.base)).bearer_auth(&e.token).send().await.unwrap();
        assert_eq!(r.bytes().await.unwrap().as_ref(), b"%PDF-1.4 one");
        // once only
        let (code, v) = e.op("storeUpload", json!({"upload": h})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("ticket.invalid")), "{v}");
        // a ticket the code made up
        let (code, v) = e.op("storeUpload", json!({"suffix": "made-up"})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("ticket.invalid")), "{v}");
        // a ticket of another account of the tenant works: tickets are not bound to accounts
        let (_, tok) = person(&e, &format!("up{}", rand_u128() % 100000), &[]).await;
        let theirs = upload_as(&e, &tok, b"%PDF-1.4 theirs").await;
        let (code, v) = e.op("storeUpload", json!({"upload": theirs})).await;
        assert_eq!(code, 200, "{v}");
        // one of another tenant does not
        let other = Env::new().await;
        let foreign = upload_small(&other, b"%PDF-1.4 foreign").await;
        let (code, v) = e.op("storeUpload", json!({"upload": foreign})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("ticket.invalid")), "{v}");
    });
}

/// A modules directory with the example module's code and the signed worker `mdplain`, plus an
/// unsigned worker that runs tools (`ocr-probe`, development trust).
fn modules_with_workers(tag: &str) -> PathBuf {
    use i3cm_server::install::{Trust, install_worker};
    let (work, key, signed, _) = worker_packages().clone();
    let (_, ex) = example().clone();
    let mods = work.join(format!("modules-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&mods).unwrap();
    for f in std::fs::read_dir(&ex).unwrap().flatten().filter(|f| f.path().is_file()) {
        std::fs::copy(f.path(), mods.join(f.file_name())).unwrap();
    }
    install_worker(&mods, &signed, &Trust::keys(std::slice::from_ref(&key))).unwrap();
    let tooldir = work.join(format!("ocr-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tooldir).unwrap();
    std::fs::write(
        tooldir.join("worker.json"),
        r#"{"name": "ocr-probe", "version": "0.1.0", "world": "i3cm:worker@0.1.0", "tools": ["ocrmypdf"]}"#,
    )
    .unwrap();
    let o = Command::new("node")
        .arg(root().join("tools/typecat/pack.mjs"))
        .arg("worker")
        .arg(&tooldir)
        .arg("--wasm")
        .arg(root().join("examples/worker-mdplain/target/wasm32-wasip2/release/i3cm_worker_mdplain.wasm"))
        .arg("--out")
        .arg(&tooldir)
        .env_remove("I3CM_SIGNING_KEY")
        .output()
        .unwrap();
    assert!(o.status.success());
    install_worker(&mods, &tooldir.join("ocr-probe-0.1.0.tar.gz"), &Trust { keys: vec![key.clone()], bound: vec![], allow_unsigned: true })
        .unwrap();
    mods
}

/// Previews run on threads of their own: a server with 2 request threads and 20 previews of a
/// worker computing 2 s each still answers `/health` within 100 ms every time; previews over the
/// number of slots wait, and all 20 end.
#[test]
fn previews_leave_the_request_threads_free() {
    let two = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    two.block_on(async {
        let mods = modules_with_workers("threads");
        let e = Env::with_dir(&example().0, &db_url(), &mods).await;
        let h = upload_small(&e, b"# Title\n\nsome text\n").await;
        let mut runs = vec![];
        for _ in 0..20 {
            let (http, url, tok, h) = (e.http.clone(), format!("{}/v1/workers/mdplain/preview", e.base), e.token.clone(), h.clone());
            runs.push(tokio::spawn(async move {
                let r = http.post(url).bearer_auth(tok).json(&json!({"task": {"probe": {"spinMs": 2000}}, "inputs": [{"name": "md", "ticket": h, "mediaType": "text/markdown"}]})).send().await.unwrap();
                r.status().as_u16()
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let mut slowest = std::time::Duration::ZERO;
        for _ in 0..50 {
            let t = std::time::Instant::now();
            let r = e.http.get(format!("{}/health", e.base)).send().await.unwrap();
            assert!(r.status().is_success());
            slowest = slowest.max(t.elapsed());
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let mut codes = vec![];
        for r in runs {
            codes.push(r.await.unwrap());
        }
        assert!(codes.iter().all(|c| *c == 200), "all previews end: {codes:?}");
        assert!(slowest < std::time::Duration::from_millis(100), "/health answered in {slowest:?}");
    });
}

/// A preview the client gives up on keeps its slot until the worker really ends: cancelling
/// requests never lets more workers compute at once than there are slots.
#[test]
fn a_cancelled_preview_holds_its_slot_until_the_worker_ends() {
    rt().block_on(async {
        let mods = modules_with_workers("cancel");
        let e = Env::with_dir(&example().0, &db_url(), &mods).await;
        let h = upload_small(&e, b"# Title\n\nsome text\n").await;
        let (free, total) = e.rt.workers().free_slots();
        assert_eq!(free, total);
        // the client gives up after 500 ms; the worker computes 3 s
        let r = e
            .http
            .post(format!("{}/v1/workers/mdplain/preview", e.base))
            .bearer_auth(&e.token)
            .timeout(std::time::Duration::from_millis(500))
            .json(&json!({"task": {"probe": {"spinMs": 3000}}, "inputs": [{"name": "md", "ticket": h, "mediaType": "text/markdown"}]}))
            .send()
            .await;
        assert!(r.is_err(), "the client gave up");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(e.rt.workers().free_slots().0, total - 1, "the worker still computes and holds its slot");
        let mut back = false;
        for _ in 0..100 {
            if e.rt.workers().free_slots().0 == total {
                back = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(back, "the slot is free once the worker ended");
    });
}

/// `call-data` (WIT 0.7) runs only operations marked `dataSource`: another one is refused with
/// `module.not_data_source` before it runs; a data source called so still cannot write.
#[test]
fn call_data_runs_only_data_sources() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e.op("dataCall", json!({"op": "example:noteData", "params": {}})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["read"], json!(true), "{v}");
        let before = e.notes().await.len();
        let (code, v) = e.op("dataCall", json!({"op": "example:addNote", "params": {"title": "must not exist"}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.not_data_source")), "{v}");
        assert_eq!(e.notes().await.len(), before, "the operation did not run");
        let (code, v) = e.op("dataCall", json!({"op": "example:noteData", "params": {"write": true}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.read_only")), "{v}");
        assert_eq!(e.notes().await.len(), before);
        let (code, v) = e.op("dataCall", json!({"op": "example:nothing", "params": {}})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("module.unknown_operation")), "{v}");
    });
}

/// `run-worker` (WIT 0.7): module code makes a document from a worker in the same order, with the
/// caller's rights; the limits hold (time, memory, output); a worker with tools is refused.
#[test]
fn module_code_runs_a_worker_in_the_order() {
    rt().block_on(async {
        let mods = modules_with_workers("rw");
        let e = Env::with_dir(&example().0, &db_url(), &mods).await;
        e.activate().await;
        let md = "# Title\n\nSome text for the document, long enough to count.\n";
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "s", "types": {"example:Doc": {"name": "src"}}},
            {"op": "text", "id": "s", "textType": "example:md", "content": md}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let src = v["created"]["s"].as_str().unwrap().to_string();
        let input = json!([{"name": "md", "object": src}]);
        // a text and a file of the worker end up on a new document of the same order
        let (code, v) = e.op("makeDoc", json!({"inputs": input, "task": {"probe": {"file": "hello"}}})).await;
        assert_eq!(code, 200, "{v}");
        let doc = v["doc"].as_str().unwrap().to_string();
        assert_eq!(v["run"]["files"][0]["name"], json!("probe.txt"), "{v}");
        assert!(v["run"]["files"][0]["upload"].as_str().is_some_and(|u| u.starts_with("tk_")), "{v}");
        let r = e.http.get(format!("{}/v1/objects/{doc}/content", e.base)).bearer_auth(&e.token).send().await.unwrap();
        assert_eq!(r.bytes().await.unwrap().as_ref(), b"hello");
        let r = e.http.get(format!("{}/v1/objects/{doc}/texts/example:summary", e.base)).bearer_auth(&e.token).send().await.unwrap();
        let summary = r.text().await.unwrap();
        assert!(summary.contains("Some text for the document"), "{summary}");
        // limits
        let started = std::time::Instant::now();
        let (code, v) = e.op("makeDoc", json!({"inputs": input, "task": {"probe": {"spin": true}}})).await;
        assert!(
            code >= 400 && (v["error_id"] == "worker.timeout" || v["error_id"] == "module.timeout" || v["error_id"] == "module.trap"),
            "{code} {v}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "stopped by the deadline");
        let (code, v) = e.op("makeDoc", json!({"inputs": input, "task": {"probe": {"allocMiB": 300}}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("worker.out_of_memory")), "{v}");
        // oversize output: refused, and nothing of it is stored (no upload, no document)
        let db = e.store.client().await.unwrap();
        let count = |sql: &'static str| {
            let (db, t) = (&db, e.tenant);
            async move { db.query_one(sql, &[&t]).await.unwrap().get::<_, i64>(0) }
        };
        let uploads = "SELECT count(*) FROM upload WHERE tenant_id=$1";
        let docs = "SELECT count(*) FROM object WHERE tenant_id=$1";
        let (u0, d0) = (count(uploads).await, count(docs).await);
        let (code, v) = e.op("makeDoc", json!({"inputs": input, "task": {"probe": {"outputMiB": 17}}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("worker.too_large")), "{v}");
        assert_eq!((count(uploads).await, count(docs).await), (u0, d0), "nothing stored");
        let (code, v) = e.op("makeDoc", json!({"worker": "ocr-probe", "inputs": input, "task": {}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("worker.needs_tools")), "{v}");
        // an input the caller cannot read: another tenant's object
        let other = Env::with_dir(&example().0, &db_url(), &mods).await;
        other.activate().await;
        let (code, v) = other
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "s", "types": {"example:Doc": {"name": "x"}}},
            {"op": "text", "id": "s", "textType": "example:md", "content": "# secret"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let foreign = v["created"]["s"].as_str().unwrap().to_string();
        let (code, v) = e.op("makeDoc", json!({"inputs": [{"name": "md", "object": foreign}], "task": {}})).await;
        assert_eq!(code, 404, "{v}");
    });
}

/// Precompiled workers: compiled once per package and wasmtime, kept on the modules volume with
/// the instance's HMAC and taken from there at the next start; gone when the trust is withdrawn.
/// A file with a wrong tag, a link, or a file others may write is not loaded (compiled again);
/// files of another engine stay. A package over the size limit is refused at install.
#[test]
fn workers_are_precompiled_once_and_dropped_when_untrusted() {
    use i3cm_server::install::Trust;
    let mods = modules_with_workers("cache");
    let (_, key, _, _) = worker_packages().clone();
    let with_key = |t: &Trust| {
        let mut w = t.for_workers();
        w.cache_key = Some([7u8; 32]);
        w
    };
    let trusted = Trust { keys: vec![key.clone()], bound: vec![], allow_unsigned: true };
    let load = |t: &i3cm_wasm::worker::WorkerTrust| i3cm_wasm::worker::Workers::load(&mods.join("workers"), t).unwrap();
    let cache = mods.join("workers/.cache");
    let files = |d: &Path| {
        let mut v: Vec<String> =
            std::fs::read_dir(d).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
        v.sort();
        v
    };
    let cwasm = || files(&cache).into_iter().filter(|f| f.ends_with(".cwasm") && !f.starts_with("other-")).collect::<Vec<_>>();
    let started = std::time::Instant::now();
    let w = load(&with_key(&trusted));
    let first = started.elapsed();
    assert_eq!(w.compiled(), 2, "both workers compiled at the first load");
    assert_eq!(cwasm().len(), 2, "{:?}", files(&cache));
    drop(w);
    // a file of another engine (another wasmtime on the same volume) is left alone
    std::fs::write(cache.join("other-0000000000000000.cwasm"), b"other engine").unwrap();
    let started = std::time::Instant::now();
    let w = load(&with_key(&trusted));
    let again = started.elapsed();
    assert_eq!(w.compiled(), 0, "a restart takes the precompiled workers");
    eprintln!("worker load: compiled {first:?}, precompiled {again:?}");
    drop(w);
    // a valid file of one package under another package's name is refused (the tag covers the
    // package and the engine, not only the code)
    let names = cwasm();
    std::fs::copy(cache.join(&names[0]), cache.join(&names[1])).unwrap();
    assert_eq!(load(&with_key(&trusted)).compiled(), 1, "the renamed file is compiled again");
    assert_eq!(load(&with_key(&trusted)).compiled(), 0);
    // another instance's key: the tag does not match, both compile again (and are rewritten)
    let mut foreign = trusted.for_workers();
    foreign.cache_key = Some([8u8; 32]);
    assert_eq!(load(&foreign).compiled(), 2, "a file signed with another key is not loaded");
    assert_eq!(load(&foreign).compiled(), 0);
    // a forged file (code changed, tag kept) is not loaded
    let f = cwasm()[0].clone();
    let mut b = std::fs::read(cache.join(&f)).unwrap();
    let n = b.len();
    b[n - 1] ^= 0xff;
    std::fs::write(cache.join(&f), &b).unwrap();
    assert_eq!(load(&foreign).compiled(), 1, "the changed file is compiled again");
    // a file shorter than the tag is refused and replaced
    let f = cwasm()[0].clone();
    std::fs::write(cache.join(&f), b"too short").unwrap();
    assert_eq!(load(&foreign).compiled(), 1, "the short file is compiled again");
    assert!(std::fs::metadata(cache.join(&f)).unwrap().len() > 32, "replaced by a full file");
    // a link in place of the file is not followed
    #[cfg(unix)]
    {
        let f = cwasm()[0].clone();
        let real = mods.join("elsewhere.cwasm");
        std::fs::rename(cache.join(&f), &real).unwrap();
        std::os::unix::fs::symlink(&real, cache.join(&f)).unwrap();
        assert_eq!(load(&foreign).compiled(), 1, "a link is refused");
        assert!(!std::fs::symlink_metadata(cache.join(&f)).unwrap().file_type().is_symlink(), "replaced by a file of its own");
    }
    // a file others may write is not used
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let f = cwasm()[0].clone();
        std::fs::set_permissions(cache.join(&f), std::fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(load(&foreign).compiled(), 1, "the writable file is compiled again");
    }
    let age = |f: &str, secs: u64| {
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
        std::fs::File::options().write(true).open(cache.join(f)).unwrap().set_modified(t).unwrap();
    };
    // a file of this engine that no worker of the process uses, but of a trusted package (another
    // live process may use it): stays while young, goes after an hour unchanged
    let unused = format!("{}-{}", "ab".repeat(32), cwasm()[0].split_once('-').unwrap().1);
    std::fs::copy(cache.join(cwasm()[0].clone()), cache.join(&unused)).unwrap();
    drop(load(&with_key(&trusted)));
    assert!(files(&cache).contains(&unused), "young unused file stays: {:?}", files(&cache));
    age(&unused, 2 * 3600);
    drop(load(&with_key(&trusted)));
    assert!(!files(&cache).contains(&unused), "unused for an hour: removed: {:?}", files(&cache));
    let engine = cwasm()[0].split_once('-').unwrap().1.to_string();
    let md_sha = serde_json::from_slice::<Value>(&std::fs::read(mods.join("workers/mdplain/installed.json")).unwrap()).unwrap()["sha256"]
        .as_str()
        .unwrap()
        .to_string();
    let md_file = format!("{md_sha}-{engine}");
    // a hit marks the file as used: a file another live process loaded survives this process's
    // prune although this process does not use it (here: mdplain set aside for the second load)
    age(&md_file, 2 * 3600);
    assert_eq!(load(&with_key(&trusted)).compiled(), 0, "hit");
    let fresh = std::fs::metadata(cache.join(&md_file)).unwrap().modified().unwrap().elapsed().unwrap();
    assert!(fresh < std::time::Duration::from_secs(600), "the hit refreshed the file: {fresh:?}");
    let aside = mods.join("mdplain-aside");
    std::fs::rename(mods.join("workers/mdplain"), &aside).unwrap();
    drop(load(&with_key(&trusted)));
    assert!(files(&cache).contains(&md_file), "the file in use elsewhere survives the prune: {:?}", files(&cache));
    std::fs::rename(&aside, mods.join("workers/mdplain")).unwrap();
    // `.cache` replaced by a link to another directory: neither the drop of an untrusted package
    // nor the prune reads or removes anything there
    #[cfg(unix)]
    {
        let real = mods.join("cache-elsewhere");
        std::fs::create_dir_all(&real).unwrap();
        let victims = [format!("{md_sha}-x.cwasm"), format!("{}-{engine}", "cd".repeat(32)), ".tmp-old".to_string()];
        for v in &victims {
            std::fs::write(real.join(v), b"not ours").unwrap();
            let t = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
            std::fs::File::options().write(true).open(real.join(v)).unwrap().set_modified(t).unwrap();
        }
        let saved = mods.join("cache-saved");
        std::fs::rename(&cache, &saved).unwrap();
        std::os::unix::fs::symlink(&real, &cache).unwrap();
        let prod = Trust { keys: vec!["00".repeat(32)], bound: vec![], allow_unsigned: false };
        drop(load(&with_key(&prod)));
        drop(load(&with_key(&trusted)));
        for v in &victims {
            assert!(real.join(v).exists(), "{v} kept behind the link");
        }
        std::fs::remove_file(&cache).unwrap();
        std::fs::rename(&saved, &cache).unwrap();
    }
    // the key withdrawn on a production instance: the signed worker does not load and its file
    // goes at once (also the unsigned one's, which production refuses); the other engine's stays
    let prod = Trust { keys: vec!["00".repeat(32)], bound: vec![], allow_unsigned: false };
    let w = load(&with_key(&prod));
    assert!(w.list().iter().all(|x| !x["loadError"].is_null()), "{:?}", w.list());
    assert!(cwasm().is_empty(), "untrusted: removed at once: {:?}", files(&cache));
    assert!(files(&cache).contains(&"other-0000000000000000.cwasm".to_string()), "the other engine's file stays");
    drop(w);
    // another engine's file goes after 30 days unchanged
    age("other-0000000000000000.cwasm", 31 * 24 * 3600);
    drop(load(&with_key(&prod)));
    assert!(!files(&cache).contains(&"other-0000000000000000.cwasm".to_string()), "{:?}", files(&cache));
    // without a key (I3CM_WORKER_CACHE=off): nothing is written
    let w = load(&trusted.for_workers());
    assert_eq!(w.compiled(), 2);
    assert!(cwasm().is_empty());
    drop(w);
    // 83b: a package over 32 MiB is refused with the limit named
    let big = mods.join("big.tar.gz");
    std::fs::write(&big, vec![0u8; (32 << 20) + 1]).unwrap();
    let e = i3cm_server::install::install_worker(&mods, &big, &trusted).unwrap_err();
    assert!(format!("{e:#}").contains("32 MiB"), "{e:#}");
}

/// Components built against WIT `i3cm:module@0.6.6` keep running on the 0.7 kernel.
#[test]
fn modules_built_against_wit_0_6_keep_running() {
    rt().block_on(async {
        let ex = root().join("examples/example-module");
        let target = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("example-v06");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v06", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success());
        let wasm = target.join("wasm32-wasip2/release/i3cm_example_module.wasm");
        // the component imports the 0.6 interface
        let bytes = std::fs::read(&wasm).unwrap();
        assert!(bytes.windows(b"i3cm:module/host@0.6.6".len()).any(|w| w == b"i3cm:module/host@0.6.6"), "built against 0.6.6");
        let (cat, _) = example().clone();
        let dir = std::env::temp_dir().join(format!("i3cm-v06-mods-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(&wasm, dir.join("example.wasm")).unwrap();
        let e = Env::with_dir(&cat, &db_url(), &dir).await;
        e.activate().await;
        let (code, v) = e.op("greet", json!({"name": "old"})).await;
        assert_eq!((code, v["hello"].as_str()), (200, Some("old")), "{v}");
        let (code, v) = e.op("stamp", json!({"title": "from 0.6"})).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.notes().await.contains(&"from 0.6".to_string()));
        let (code, v) = e.op("dataCall", json!({"op": "example:noteData"})).await;
        assert_eq!(code, 400, "the 0.6 build has no call-data: {v}");
    });
}

/// The example component built against WIT `i3cm:module@0.9.0` (once per test run).
fn v09_component() -> &'static PathBuf {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let ex = root().join("examples/example-module");
        let target = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("example-v09");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v09", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success());
        let wasm = target.join("wasm32-wasip2/release/i3cm_example_module.wasm");
        let bytes = std::fs::read(&wasm).unwrap();
        assert!(bytes.windows(b"i3cm:module/host@0.9.0".len()).any(|w| w == b"i3cm:module/host@0.9.0"), "built against 0.9.0");
        wasm
    })
}

/// An environment running the example component built against 0.9.0.
async fn v09_env() -> Env {
    let (cat, _) = example().clone();
    let dir = std::env::temp_dir().join(format!("i3cm-v09-mods-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(v09_component(), dir.join("example.wasm")).unwrap();
    Env::with_dir(&cat, &db_url(), &dir).await
}

/// Components built against WIT `i3cm:module@0.9.0` search with the rights of their handle; the
/// index holds committed writes, so an order does not find what it wrote itself.
#[test]
fn modules_built_against_wit_0_9_search_committed_objects() {
    rt().block_on(async {
        let e = v09_env().await;
        e.activate().await;
        let (code, v) = e.op("searchAfterWrite", json!({"title": "zebrafinch"})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["found"]["total"], 0, "not within the order: {v}");
        let id = v["id"].as_str().unwrap().to_string();
        let (code, v) = e.op("search", json!({"q": "zebrafinch"})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["total"], 1, "{v}");
        assert_eq!(v["hits"][0]["id"].as_str(), Some(id.as_str()), "{v}");
        let (code, v) = e.op("search", json!({"q": "zebrafinch", "limit": 0})).await;
        assert!(code >= 400 && v.to_string().contains("value.out_of_range"), "{code} {v}");
    });
}

/// Settings per person and module are objects in the person's own room: the person reads and
/// writes them through the shorthand routes, the object API, lists and the mount; nobody else
/// reaches them, not the tenant administrator either. The room holds only settings, one object
/// per module; assignments there are the kernel's, and nothing crosses its boundary.
#[test]
fn settings_are_the_persons_own_objects() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let n = rand_u128();
        let (p1, t1) = person(&e, &format!("set-a-{n}"), &[]).await;
        let (_p2, t2) = person(&e, &format!("set-b-{n}"), &[]).await;
        // before the first write: version 0 and the type's defaults
        let (code, all) = call(&e, Method::GET, &t1, "/v1/settings", None).await;
        assert_eq!(code, 200, "{all}");
        let entry = all.as_array().unwrap().iter().find(|x| x["module"] == "example").cloned().unwrap();
        assert_eq!(
            (entry["type"].as_str(), entry["version"].as_i64(), entry["id"].is_null()),
            (Some("example:Settings"), Some(0), true),
            "{entry}"
        );
        assert_eq!(entry["values"], json!({}));
        let (code, v) = call(&e, Method::GET, &t1, "/v1/settings/nothing", None).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("settings.no_type")), "{v}");
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/nothing", Some(json!({"values": {}}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("settings.no_type")), "{v}");
        // the first write makes the room and the object, the second is a second version
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": true}}))).await;
        assert_eq!(code, 200, "{v}");
        let id = v["id"].as_str().unwrap().to_string();
        let room = v["room"].as_str().unwrap().to_string();
        let first = v["version"].as_i64().unwrap();
        assert!(first > 0, "{v}");
        assert_eq!(v["values"]["notify"], true, "{v}");
        let (code, v) = call(
            &e,
            Method::PUT,
            &t1,
            "/v1/settings/example",
            Some(json!({"values": {"signature": "Kind regards"}, "expectVersion": first})),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["id"].as_str(), Some(id.as_str()), "the same object: {v}");
        assert!(v["version"].as_i64().unwrap() > first, "{v}");
        assert_eq!(
            (v["values"]["notify"].as_bool(), v["values"]["signature"]["content"].as_str()),
            (Some(true), Some("Kind regards")),
            "{v}"
        );
        let (code, h) = call(&e, Method::GET, &t1, &format!("/v1/objects/{id}/versions"), None).await;
        assert_eq!(code, 200, "the person reads the history: {h}");
        // a value that does not fit the type, an old version
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": "yes"}}))).await;
        assert!((400..500).contains(&code), "{code} {v}");
        let (code, v) =
            call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": false}, "expectVersion": first}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("version.changed")), "{v}");
        // the same object through the object API, an order, the list of its type and the mount
        let (code, v) = call(&e, Method::GET, &t1, &format!("/v1/objects/{id}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = call(
            &e,
            Method::POST,
            &t1,
            "/v1/orders",
            Some(json!({"ops": [{"op": "update", "id": id, "types": {"example:Settings": {"notify": false}}}]})),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = call(&e, Method::GET, &t1, "/v1/settings/example", None).await;
        assert_eq!((code, v["values"]["notify"].as_bool()), (200, Some(false)), "{v}");
        let (code, v) = call(&e, Method::GET, &t1, "/v1/types/example:Settings/objects", None).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.to_string().contains(&id), "{v}");
        let (code, v) =
            call(&e, Method::POST, &t1, "/v1/tools/exec", Some(json!({"cwd": "/", "argv": ["ls", format!("/_id/{id}")]}))).await;
        assert_eq!((code, v["status"].as_i64()), (200, Some(0)), "{v}");
        // one object per module, only settings in the room
        let (code, v) = call(
            &e,
            Method::POST,
            &t1,
            "/v1/orders",
            Some(json!({"ops": [{"op": "create", "room": room, "types": {"example:Settings": {}}}]})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("settings.exists")), "{v}");
        let (code, v) = call(
            &e,
            Method::POST,
            &t1,
            "/v1/orders",
            Some(json!({"ops": [{"op": "create", "room": room, "types": {"example:Note": {"title": "mine"}}}]})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("personal.type_not_allowed")), "{v}");
        // nobody else: another person, the tenant administrator (a guardian)
        for (who, token) in [("another person", t2.as_str()), ("the administrator", e.token.as_str())] {
            let (code, v) = call(&e, Method::GET, token, &format!("/v1/objects/{id}"), None).await;
            assert_eq!(code, 404, "{who}: {v}");
            let (code, v) = call(
                &e,
                Method::POST,
                token,
                "/v1/orders",
                Some(json!({"ops": [{"op": "update", "id": id, "types": {"example:Settings": {"notify": true}}}]})),
            )
            .await;
            assert!((400..500).contains(&code), "{who}: {code} {v}");
            let (code, v) = call(&e, Method::GET, token, "/v1/types/example:Settings/objects", None).await;
            assert!(code != 200 || !v.to_string().contains(&id), "{who}: {v}");
            let (code, v) =
                call(&e, Method::POST, token, "/v1/tools/exec", Some(json!({"cwd": "/", "argv": ["ls", format!("/_id/{id}")]}))).await;
            assert!(code != 200 || v["status"] != 0, "{who}: {v}");
            let (code, v) = call(&e, Method::GET, token, "/v1/settings/example", None).await;
            assert_eq!(code, 200, "{v}");
            assert_ne!(v["id"].as_str(), Some(id.as_str()), "{who} has settings of their own: {v}");
        }
        let (code, v) = e.get("/v1/park/base/objects").await;
        assert!(code != 200 || !v.to_string().contains(&id), "{v}");
        // the administrator (a guardian) finds their own settings like anyone else: by id, in
        // lists of the type, with a filter and in the mount
        let ls = |token: String| {
            let e = &e;
            async move {
                call(e, Method::POST, &token, "/v1/tools/exec", Some(json!({"cwd": "/", "argv": ["ls", "/_type/example:Settings"]}))).await
            }
        };
        let (code, v) = ls(e.token.clone()).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["stdout"].as_str().map(str::trim), Some(""), "none yet: {v}");
        let (code, v) = call(&e, Method::PUT, &e.token, "/v1/settings/example", Some(json!({"values": {"notify": true}}))).await;
        assert_eq!(code, 200, "{v}");
        let own = v["id"].as_str().unwrap().to_string();
        let (code, v) = e.get("/v1/types/example:Settings/objects").await;
        assert_eq!(code, 200, "{v}");
        assert!(v.to_string().contains(&own) && !v.to_string().contains(&id), "{v}");
        let (code, v) = e.get("/v1/types/example:Settings/objects?where=notify%20%3D%20true").await;
        assert_eq!(code, 200, "{v}");
        assert!(v.to_string().contains(&own), "{v}");
        let (code, v) = ls(e.token.clone()).await;
        assert_eq!(code, 200, "{v}");
        assert!(!v["stdout"].as_str().unwrap_or_default().trim().is_empty(), "{v}");
        // assignments there are the kernel's; nothing crosses the boundary
        let (code, v) = e.post("/v1/assignments", json!({"profile": "example:writer", "carrier": p1, "room": room})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "someone else learns nothing of the room: {v}");
        let (code, v) = e.post("/v1/assignments", json!({"profile": "base:self", "carrier": p1})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "{v}");
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "outside"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let note = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "place", "id": note, "room": room}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("room.park_boundary")), "{v}");
        let (_, rooms) = e.get("/v1/rooms").await;
        let ex_room = rooms["example"].as_str().unwrap().to_string();
        let (code, v) = call(&e, Method::POST, &t1, "/v1/orders", Some(json!({"ops": [{"op": "place", "id": id, "room": ex_room}]}))).await;
        assert!(code >= 400, "{v}");
        let c = e.store.client().await.unwrap();
        let placed: i64 = c
            .query_one(
                "SELECT count(*) FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&e.tenant, &uuid::Uuid::parse_str(&id).unwrap()],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(placed, 1, "the settings lie only in the person's room");
        // agents and drones have no settings
        let (code, d) = e.post("/v1/drones", json!({"name": format!("set-drone-{n}"), "profiles": ["example:writer"]})).await;
        assert_eq!(code, 200, "{d}");
        let dtoken = d["token"]["token"].as_str().unwrap().to_string();
        let (code, v) = call(&e, Method::GET, &dtoken, "/v1/settings", None).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("settings.not_person")), "{v}");
        let (code, v) = call(&e, Method::PUT, &dtoken, "/v1/settings/example", Some(json!({"values": {}}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("settings.not_person")), "{v}");
        // the room and the settings end with the account
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": p1}]})).await;
        assert_eq!(code, 200, "{v}");
        let rooms: i64 = c
            .query_one(
                "SELECT count(*) FROM person_room WHERE tenant_id=$1 AND account=$2",
                &[&e.tenant, &uuid::Uuid::parse_str(&p1).unwrap()],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(rooms, 1, "kept until the account is purged");
        for gone in [&id, &room] {
            let live: i64 = c
                .query_one(
                    "SELECT count(*) FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                    &[&e.tenant, &uuid::Uuid::parse_str(gone).unwrap()],
                )
                .await
                .unwrap()
                .get(0);
            assert_eq!(live, 0, "{gone} ended with the account");
        }
        let grants: i64 = c
            .query_one(
                "SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND room_id=$2",
                &[&e.tenant, &uuid::Uuid::parse_str(&room).unwrap()],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(grants, 0, "the assignment of base:self ended too");
        assert!(e.store.room_grant_mismatches(e.tenant).await.unwrap().is_empty());
        // purging the account takes the room and everything that lay there along
        let tname: String = c.query_one("SELECT name FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
        let r = e.store.purge_object(&tname, uuid::Uuid::parse_str(&p1).unwrap(), Some(&tname), "test").await.unwrap();
        let ids = r["purged"]["ids"].to_string();
        assert!(ids.contains(&id) && ids.contains(&room), "{r}");
        for gone in [&p1, &id, &room] {
            let n: i64 = c
                .query_one("SELECT count(*) FROM object WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &uuid::Uuid::parse_str(gone).unwrap()])
                .await
                .unwrap()
                .get(0);
            assert_eq!(n, 0, "{gone} purged");
        }
        let rooms: i64 = c
            .query_one(
                "SELECT count(*) FROM person_room WHERE tenant_id=$1 AND account=$2",
                &[&e.tenant, &uuid::Uuid::parse_str(&p1).unwrap()],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(rooms, 0);
    });
}

/// `PUT /v1/settings/{module}` is one transaction: a refused write leaves no room behind. Two
/// first writes at once make one object (the second updates it, or answers `version.changed`
/// when it expected version 0). Named values change, the others stay; `null` clears one.
#[test]
fn writing_settings_is_one_transaction_and_takes_turns() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let n = rand_u128();
        let (_, t1) = person(&e, &format!("put-a-{n}"), &[]).await;
        let room = |token: String| {
            let e = &e;
            async move { call(e, Method::GET, &token, "/v1/settings/example", None).await.1["room"].clone() }
        };
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": "yes"}}))).await;
        assert!((400..500).contains(&code), "{code} {v}");
        assert!(room(t1.clone()).await.is_null(), "a refused first write leaves no room");
        let (code, v) =
            call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": true}, "expectVersion": 5}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("version.changed")), "{v}");
        assert!(room(t1.clone()).await.is_null());
        // two first writes at once
        let put = |token: String, body: Value| {
            let e = &e;
            async move { call(e, Method::PUT, &token, "/v1/settings/example", Some(body)).await }
        };
        let (a, b) =
            tokio::join!(put(t1.clone(), json!({"values": {"notify": true}})), put(t1.clone(), json!({"values": {"signature": "s"}})));
        assert_eq!((a.0, b.0), (200, 200), "{a:?} {b:?}");
        assert_eq!(a.1["id"], b.1["id"], "one object");
        let (_, v) = call(&e, Method::GET, &t1, "/v1/settings/example", None).await;
        assert_eq!(
            (v["values"]["notify"].as_bool(), v["values"]["signature"]["content"].as_str()),
            (Some(true), Some("s")),
            "both writes kept: {v}"
        );
        // null clears a value, the others stay
        let (code, v) = put(t1.clone(), json!({"values": {"signature": null}})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((v["values"]["notify"].as_bool(), v["values"].get("signature").is_none_or(Value::is_null)), (Some(true), true), "{v}");
        let (_, t2) = person(&e, &format!("put-b-{n}"), &[]).await;
        let (a, b) = tokio::join!(
            put(t2.clone(), json!({"values": {"notify": true}, "expectVersion": 0})),
            put(t2.clone(), json!({"values": {"notify": false}, "expectVersion": 0}))
        );
        let mut codes = [(a.0, a.1["error_id"].as_str().map(str::to_string)), (b.0, b.1["error_id"].as_str().map(str::to_string))];
        codes.sort();
        assert_eq!(codes, [(200, None), (409, Some("version.changed".to_string()))], "{a:?} {b:?}");
    });
}

/// Catalog with a second module that has settings and no code, hooks of the example module on
/// settings (a filter on the second module's type, a type hook on every module's settings) and on
/// notes (before an update, in phase transaction), an
/// account that can be a part of a label, and settings and notes that can be parts of each other.
fn settings_catalog() -> PathBuf {
    catalog_variant("settings", |cat| {
        cat["types"].as_array_mut().unwrap().push(json!({"name": "second:Settings", "ns": "second", "local": "Settings", "abstract": false, "extends": "base:PersonSettings",
            "attributes": [{"name": "flag", "vt": {"kind": "boolean"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}));
        cat["modules"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "second", "requires": ["base"], "rooms": [], "profiles": [], "i18n": {}, "aspects": [], "operations": [],
            "hooks": [], "schedules": [], "carriers": [], "filters": [], "mandatory": true, "developmentOnly": false}));
        let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        ex["filters"].as_array_mut().unwrap().push(json!({"name": "example:secondOn", "type": "second:Settings", "where": "flag = true"}));
        ex["hooks"].as_array_mut().unwrap().push(json!({"filter": "@secondOn", "on": "enter", "op": "peekSettings", "phase": "after"}));
        ex["hooks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "base:PersonSettings", "on": "update", "op": "peekSettings", "phase": "after"}));
        // the example module's checks of its notes, before an update and at the end of the transaction
        ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "on": "update", "phase": "before", "op": "checkNote"}));
        ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "phase": "transaction", "op": "txCheck"}));
        let refs = cat["references"].as_array_mut().unwrap();
        refs.push(
            json!({"name": "example:PersonAccount.unit", "holder": {"type": "base:PersonAccount", "end": "unit", "min": 0, "max": 1},
            "target": {"type": "example:Label", "end": "unitMembers", "min": 0, "max": null}, "partOf": true, "ordered": false}),
        );
        refs.push(json!({"name": "example:Settings.whole", "holder": {"type": "example:Settings", "end": "whole", "min": 0, "max": 1},
            "target": {"type": "example:Note", "end": "settingsParts", "min": 0, "max": null}, "partOf": true, "ordered": false}));
        refs.push(json!({"name": "example:Note.ofSettings", "holder": {"type": "example:Note", "end": "ofSettings", "min": 0, "max": 1},
            "target": {"type": "example:Settings", "end": "noteParts", "min": 0, "max": null}, "partOf": true, "ordered": false}));
    })
}

fn settings_db() -> String {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| db_named("settings_test")).clone()
}

/// Module code sees a person's settings only of its own module: hooks of other modules do not run
/// on them, and a handle of another module cannot read them, not even in the person's own request.
/// Parts do not carry settings out of the person's room nor objects into it. Deleting an account
/// that is a part of something ends its room and settings as well.
#[test]
fn settings_stay_with_their_module_their_room_and_their_account() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::with_catalog(&settings_catalog(), &settings_db()).await;
        e.activate().await;
        let n = rand_u128();
        let (p1, t1) = person(&e, &format!("iso-a-{n}"), &["example:writer"]).await;
        // the second module's settings: the example module's hooks do not run on them
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/second", Some(json!({"values": {"flag": true}}))).await;
        assert_eq!(code, 200, "the filter hook of another module did not run: {v}");
        let second = v["id"].as_str().unwrap().to_string();
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/second", Some(json!({"values": {"flag": false}}))).await;
        assert_eq!(code, 200, "the type hook of another module did not run: {v}");
        // the example module's own: its hook runs and reads them
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": true}}))).await;
        assert_eq!(code, 200, "{v}");
        let own = v["id"].as_str().unwrap().to_string();
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": false}}))).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["read"].as_bool()), (400, Some("example.hook_ran"), Some(true)), "{v}");
        // an operation of the example module, in the person's own request
        let (code, v) = call(&e, Method::POST, &t1, "/v1/modules/example/ops/peekSettings", Some(json!({"id": own}))).await;
        assert_eq!(code, 200, "its own module's settings: {v}");
        let (code, v) = call(&e, Method::POST, &t1, "/v1/modules/example/ops/peekSettings", Some(json!({"id": second}))).await;
        assert!((400..500).contains(&code), "another module's settings: {code} {v}");
        // parts cross no boundary: settings into the tree, a note into the person's room
        let (code, v) = call(
            &e,
            Method::POST,
            &t1,
            "/v1/orders",
            Some(json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "a whole"}}}]})),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        let note = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = call(
            &e,
            Method::POST,
            &t1,
            "/v1/orders",
            Some(json!({"ops": [{"op": "link", "reference": "example:Settings.whole", "from": own, "to": note}]})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("room.park_boundary")), "{v}");
        let (code, v) = call(
            &e,
            Method::POST,
            &t1,
            "/v1/orders",
            Some(json!({"ops": [{"op": "link", "reference": "example:Note.ofSettings", "from": note, "to": own}]})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("room.park_boundary")), "{v}");
        let (code, v) = call(
            &e,
            Method::POST,
            &t1,
            "/v1/orders",
            Some(json!({"ops": [
            {"op": "create", "ref": "m", "types": {"example:Note": {"title": "new part"}}},
            {"op": "link", "reference": "example:Note.ofSettings", "from": "m", "to": own}]})),
        )
        .await;
        assert!((400..500).contains(&code), "{code} {v}");
        // an account that is a part of a label ends with it, its room and settings too
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "l", "types": {"example:Label": {"code": format!("unit-{n}")}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let label = v["created"]["l"].as_str().unwrap().to_string();
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:PersonAccount.unit", "from": p1, "to": label}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let room = call(&e, Method::GET, &t1, "/v1/settings/example", None).await.1["room"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": label}]})).await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        for gone in [&p1, &own, &second, &room] {
            let live: i64 = c
                .query_one(
                    "SELECT count(*) FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                    &[&e.tenant, &uuid::Uuid::parse_str(gone).unwrap()],
                )
                .await
                .unwrap()
                .get(0);
            assert_eq!(live, 0, "{gone} ended with the label");
        }
        let grants: i64 = c
            .query_one(
                "SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND room_id=$2",
                &[&e.tenant, &uuid::Uuid::parse_str(&room).unwrap()],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(grants, 0);
    });
}

/// The query in the upgrade notes (CHANGELOG) that lists settings outside a personal room.
const SETTINGS_OUTSIDE_PERSONAL: &str = "SELECT DISTINCT s.tenant_id, s.object_id FROM t_base_personsettings s \
    JOIN object_state st ON st.tenant_id = s.tenant_id AND st.object_id = s.object_id AND st.valid_to IS NULL AND st.deleted_at IS NULL \
    JOIN object_room p ON p.tenant_id = s.tenant_id AND p.object_id = s.object_id AND p.valid_to IS NULL \
    WHERE s.valid_to IS NULL AND s.deleted_at IS NULL \
    AND NOT EXISTS (SELECT 1 FROM room_anc a JOIN person_room r ON r.tenant_id = a.tenant_id AND r.room_id = a.anc_id \
    WHERE a.tenant_id = p.tenant_id AND a.room_id = p.room_id)";

/// Settings lie only in a person's own room: attaching them to an ordinary object, or creating one
/// with them, is refused. And an object that carries the settings of another module anyway
/// (written past the kernel) keeps the hooks of the module of its other types: before, after,
/// delete and transaction.
#[test]
fn settings_on_an_ordinary_object_are_refused_and_never_silence_its_hooks() {
    rt().block_on(async {
        let e = Env::with_catalog(&settings_catalog(), &settings_db()).await;
        e.activate().await;
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "plain"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let note = v["created"]["n"].as_str().unwrap().to_string();
        for t in ["second:Settings", "example:Settings"] {
            let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "attach", "id": note, "type": t, "values": {}}]})).await;
            assert_eq!((code, v["error_id"].as_str()), (409, Some("settings.not_personal")), "{t}: {v}");
            let mut both = json!({"example:Note": {"title": "with settings"}});
            both[t] = json!({});
            let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": both}]})).await;
            assert_eq!((code, v["error_id"].as_str()), (409, Some("settings.not_personal")), "{t}: {v}");
            let mut only = json!({});
            only[t] = json!({});
            let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "types": only}]})).await;
            assert_eq!((code, v["error_id"].as_str()), (409, Some("settings.not_personal")), "{t}: {v}");
        }
        // the note carries the second module's settings anyway
        let c = e.store.client().await.unwrap();
        let id = uuid::Uuid::parse_str(&note).unwrap();
        c.execute(
            "INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) \
             SELECT tenant_id, object_id, 'second:Settings', false, valid_from FROM object_type \
             WHERE tenant_id=$1 AND object_id=$2 AND type_name='example:Note' AND valid_to IS NULL",
            &[&e.tenant, &id],
        )
        .await
        .unwrap();
        for table in ["t_second_settings", "t_base_personsettings"] {
            c.execute(
                &format!(
                    "INSERT INTO {table} (tenant_id, object_id, valid_from) SELECT tenant_id, object_id, valid_from FROM object_type \
                     WHERE tenant_id=$1 AND object_id=$2 AND type_name='example:Note' AND valid_to IS NULL"
                ),
                &[&e.tenant, &id],
            )
            .await
            .unwrap();
        }
        // the query of the upgrade notes lists it
        let listed: Vec<uuid::Uuid> = c
            .query(SETTINGS_OUTSIDE_PERSONAL, &[])
            .await
            .unwrap()
            .iter()
            .filter(|r| r.get::<_, uuid::Uuid>(0) == e.tenant)
            .map(|r| r.get(1))
            .collect();
        assert_eq!(listed, vec![id]);
        let update = |title: &str| json!({"ops": [{"op": "update", "id": note, "types": {"example:Note": {"title": title}}}]});
        let (code, v) = e.post("/v1/orders", update("forbidden now")).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.forbidden_title")), "the before hook ran: {v}");
        let (code, v) = e.post("/v1/orders", update("fail now")).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.after_failed")), "the after hook ran: {v}");
        let (code, v) = e.post("/v1/orders", update("txrefuse now")).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_refused")), "the transaction hook ran: {v}");
        let (code, v) = e.post("/v1/orders", update("nodetach")).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "detach", "id": note, "type": "example:Note"}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.no_detach")), "the delete hook ran: {v}");
    });
}

/// The configuration of a module: one live object per tenant, also when two orders create it at
/// once; read by whoever may read it; its color scheme is a link the module's hook checks, and it
/// protects the scheme object. The module list and the catalog name the start color (null in the
/// module list for a module that names none).
#[test]
fn the_module_configuration_is_one_object_per_tenant() {
    use reqwest::Method;
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let room = rooms["example"].as_str().unwrap().to_string();
        let create = json!({"ops": [{"op": "create", "ref": "c", "room": room, "types": {"example:Config": {"greeting": "hello"}}}]});
        let (code, v) = e.get("/v1/modules/example/config").await;
        assert_eq!(code, 404, "none yet: {v}");
        // two at once: exactly one gets through
        let (a, b) = tokio::join!(e.post("/v1/orders", create.clone()), e.post("/v1/orders", create.clone()));
        let ok: Vec<&(u16, Value)> = [&a, &b].into_iter().filter(|r| r.0 == 200).collect();
        assert_eq!(ok.len(), 1, "{a:?} {b:?}");
        let refused = if a.0 == 200 { &b } else { &a };
        assert_eq!((refused.0, refused.1["error_id"].as_str()), (409, Some("config.exists")), "{refused:?}");
        let cid = ok[0].1["created"]["c"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", create.clone()).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("config.exists")), "{v}");
        // read by who may read it, 404 for everyone else
        let (code, v) = e.get("/v1/modules/example/config").await;
        assert_eq!((code, v["id"].as_str()), (200, Some(cid.as_str())), "{v}");
        let n = rand_u128();
        let (_, nobody) = person(&e, &format!("cfg-none-{n}"), &[]).await;
        let (code, v) = call(&e, Method::GET, &nobody, "/v1/modules/example/config", None).await;
        assert_eq!(code, 404, "{v}");
        let (code, v) = e.get("/v1/modules/nothing/config").await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("config.no_type")), "{v}");
        // the color scheme: a label will do, a note is refused by the module's hook
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "l", "types": {"example:Label": {"code": format!("scheme-{n}")}}},
                    {"op": "create", "ref": "n", "types": {"example:Note": {"title": "not a scheme"}}}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (label, note) = (v["created"]["l"].as_str().unwrap().to_string(), v["created"]["n"].as_str().unwrap().to_string());
        let link = |to: &str| json!({"ops": [{"op": "link", "reference": "base:ModuleConfig.colorScheme", "from": cid, "to": to}]});
        let (code, v) = e.post("/v1/orders", link(&note)).await;
        assert_eq!(v["error_id"].as_str(), Some("example.bad_scheme"), "{code} {v}");
        let (code, v) = e.post("/v1/orders", link(&label)).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.get(&format!("/v1/objects/{cid}/ends/colorScheme")).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.to_string().contains(&label), "{v}");
        // the configuration's link protects the scheme object; unlinked in the same order it goes,
        // and the configuration stays
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": label}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("object.referenced")), "{v}");
        assert_eq!(
            v["params"]["blockers"],
            json!([{"object": cid, "type": "base:ModuleConfig", "field": "colorScheme", "target": label}]),
            "{v}"
        );
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "unlink", "id": cid, "end": "colorScheme"}, {"op": "delete", "id": label}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.get(&format!("/v1/objects/{cid}/ends/colorScheme")).await;
        assert_eq!(code, 200, "{v}");
        assert!(!v.to_string().contains(&label), "{v}");
        let (code, _) = e.get("/v1/modules/example/config").await;
        assert_eq!(code, 200);
        // the start color, the types of settings and configuration
        let (code, list) = e.get("/v1/modules").await;
        assert_eq!(code, 200, "{list}");
        let ex = list.as_array().unwrap().iter().find(|m| m["name"] == "example").unwrap();
        assert_eq!(ex["color"], json!({"start": 7}), "{ex}");
        assert_eq!((ex["settingsType"].as_str(), ex["configType"].as_str()), (Some("example:Settings"), Some("example:Config")), "{ex}");
        let base = list.as_array().unwrap().iter().find(|m| m["name"] == "base").unwrap();
        assert_eq!(base["color"], Value::Null, "no start given: null (the default, 0)");
        let (_, cat) = e.get("/v1/catalog").await;
        let ex = cat["modules"].as_array().unwrap().iter().find(|m| m["name"] == "example").unwrap();
        assert_eq!(ex["color"], json!({"start": 7}));
        let (_, profiles) = e.get("/v1/profiles").await;
        let own = profiles.as_array().unwrap().iter().find(|p| p["name"] == "base:self").unwrap();
        assert_eq!(own["assign"], "data", "{own}");
    });
}

/// The server's checker refuses a module with two subtypes of the settings or the configuration.
#[test]
fn two_settings_or_configuration_types_in_one_module_are_refused_at_load() {
    for (base, id) in [("base:PersonSettings", "settings.multiple"), ("base:ModuleConfig", "config.multiple")] {
        let p = catalog_variant(&format!("two-{id}"), |cat| {
            let types = cat["types"].as_array_mut().unwrap();
            let mut t = types.iter().find(|t| t["name"] == "example:Note").unwrap().clone();
            t["name"] = json!("example:Second");
            t["local"] = json!("Second");
            t["extends"] = json!(base);
            t["attributes"] = json!([]);
            types.push(t);
        });
        let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(e.contains(id), "{base}: {e}");
    }
}

/// The server's checker refuses settings brought by another type or imprinted on one: activating
/// the module would put them on ordinary objects.
#[test]
fn settings_brought_or_imprinted_are_refused_at_load() {
    for (tag, (t, key, other)) in
        [("brought", ("example:Note", "brings", "example:Settings")), ("imprinted", ("example:Settings", "imprintsOn", "example:Note"))]
    {
        let p = catalog_variant(&format!("settings-{tag}"), |cat| {
            let def = cat["types"].as_array_mut().unwrap().iter_mut().find(|x| x["name"] == t).unwrap();
            def[key] = json!([other]);
        });
        let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(e.contains("type.settings_implied"), "{tag}: {e}");
    }
}

/// A module may hook neither the types of a save conflict nor a filter over them, in no phase,
/// and imprint no type on them: the kernel writes and ends every person's cases.
#[test]
fn hooks_on_save_conflicts_are_refused_at_load() {
    for (tag, t, on, phase) in [
        ("content", "base:SavedDocument", "content", "after"),
        ("update", "base:SaveConflict", "update", "before"),
        ("delete", "base:SaveConflict", "delete", "commit"),
        ("transaction", "base:SaveConflict", "delete", "transaction"),
    ] {
        let p = example_catalog_variant(&format!("case-hook-{tag}"), |ex| {
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": t, "on": on, "phase": phase, "op": "onEnter"}));
        });
        let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(e.contains("hook.save_conflict"), "{tag}: {e}");
    }
    let p = example_catalog_variant("case-filter-hook", |ex| {
        let mut f = ex["filters"].as_array().cloned().unwrap_or_default();
        f.push(json!({"name": "example:cases", "type": "base:SaveConflict", "where": "reason = 'hook'"}));
        ex["filters"] = json!(f);
        ex["hooks"].as_array_mut().unwrap().push(json!({"filter": "@example:cases", "on": "enter", "phase": "after", "op": "onEnter"}));
    });
    let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("hook.save_conflict"), "filter: {e}");
    let p = catalog_variant("case-imprint", |cat| {
        let def = cat["types"].as_array_mut().unwrap().iter_mut().find(|x| x["name"] == "example:Note").unwrap();
        def["imprintsOn"] = json!(["base:SaveConflict"]);
    });
    let e = i3cm_server::load_catalog(&p).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("type.imprints_on_save_conflict"), "imprint: {e}");
}

/// The example component built against WIT `i3cm:module@0.10.0` (once per test run).
fn v10_component() -> &'static PathBuf {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let ex = root().join("examples/example-module");
        let target = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("example-v10");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v10", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success());
        let wasm = target.join("wasm32-wasip2/release/i3cm_example_module.wasm");
        let bytes = std::fs::read(&wasm).unwrap();
        assert!(bytes.windows(b"i3cm:module/host@0.10.0".len()).any(|w| w == b"i3cm:module/host@0.10.0"), "built against 0.10.0");
        wasm
    })
}

/// An environment running the example component built against 0.10.0.
async fn v10_env() -> Env {
    let (cat, _) = example().clone();
    let dir = std::env::temp_dir().join(format!("i3cm-v10-mods-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(v10_component(), dir.join("example.wasm")).unwrap();
    Env::with_dir(&cat, &db_url(), &dir).await
}

/// Module code reads the settings of the person who asks with `person-settings` (0.10.0), for its
/// own module: version 0 and `{}` before the first write, what the person wrote after it. A
/// carrier after `impersonate` and a drone get `settings.not_person`.
#[test]
fn module_code_reads_the_settings_of_the_person_who_asks() {
    use reqwest::Method;
    rt().block_on(async {
        let e = v10_env().await;
        e.activate().await;
        let n = rand_u128();
        let (_, t1) = person(&e, &format!("code-a-{n}"), &["example:writer"]).await;
        let (code, v) = call(&e, Method::POST, &t1, "/v1/modules/example/ops/mySettings", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        let s = &v["settings"];
        assert_eq!(
            (s["module"].as_str(), s["type"].as_str(), s["version"].as_i64(), s["id"].is_null()),
            (Some("example"), Some("example:Settings"), Some(0), true),
            "{v}"
        );
        assert_eq!(s["values"], json!({}), "{v}");
        assert!(s.get("room").is_none(), "{v}");
        assert_eq!(v["asSystem"], "settings.not_person", "the module's carrier: {v}");
        let (code, v) = call(&e, Method::PUT, &t1, "/v1/settings/example", Some(json!({"values": {"notify": true}}))).await;
        assert_eq!(code, 200, "{v}");
        let (id, version) = (v["id"].clone(), v["version"].clone());
        let (code, v) = call(&e, Method::POST, &t1, "/v1/modules/example/ops/mySettings", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(
            (&v["settings"]["id"], &v["settings"]["version"], &v["settings"]["values"]["notify"]),
            (&id, &version, &json!(true)),
            "{v}"
        );
        let (code, d) = e.post("/v1/drones", json!({"name": format!("code-drone-{n}"), "profiles": ["example:writer"]})).await;
        assert_eq!(code, 200, "{d}");
        let (code, v) =
            call(&e, Method::POST, d["token"]["token"].as_str().unwrap(), "/v1/modules/example/ops/mySettings", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((v["settings"].is_null(), v["error"].as_str()), (true, Some("settings.not_person")), "a drone: {v}");
    });
}

/// The example component built against WIT `i3cm:module@0.12.0` (once per test run).
fn v12_component() -> &'static PathBuf {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let ex = root().join("examples/example-module");
        let target = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("example-v12");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v12", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component against 0.12.0 failed");
        let wasm = target.join("wasm32-wasip2/release/i3cm_example_module.wasm");
        let bytes = std::fs::read(&wasm).unwrap();
        assert!(bytes.windows(b"i3cm:module/host@0.12.0".len()).any(|w| w == b"i3cm:module/host@0.12.0"), "built against 0.12.0");
        wasm
    })
}

/// An environment running the example component built against 0.12.0.
async fn v12_env() -> Env {
    let (cat, _) = example().clone();
    let dir = std::env::temp_dir().join(format!("i3cm-v12-mods-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(v12_component(), dir.join("example.wasm")).unwrap();
    Env::with_dir(&cat, &db_url(), &dir).await
}

/// A second module `second` running the example's code (0.12.0), with settings of its own and its
/// `mySettings` as a data source, so the example can call it with `call-data`.
async fn nested_settings_env() -> Env {
    let cat = catalog_variant("nested-settings", |cat| {
        cat["types"].as_array_mut().unwrap().push(json!({"name": "second:Settings", "ns": "second", "local": "Settings", "abstract": false, "extends": "base:PersonSettings",
            "attributes": [{"name": "flag", "vt": {"kind": "boolean"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}));
        cat["modules"].as_array_mut().unwrap().push(json!({"name": "second", "requires": ["base"], "rooms": [], "profiles": [], "i18n": {}, "aspects": [],
            "operations": [{"name": "mySettings", "impersonates": ["second:system"], "dataSource": true}],
            "hooks": [], "schedules": [], "carriers": [{"name": "second:system", "profiles": []}], "filters": [], "mandatory": true, "developmentOnly": false}));
    });
    let dir = std::env::temp_dir().join(format!("i3cm-nested-mods-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(v12_component(), dir.join("example.wasm")).unwrap();
    std::fs::copy(v12_component(), dir.join("second.wasm")).unwrap();
    static URL: OnceLock<String> = OnceLock::new();
    Env::with_dir(&cat, URL.get_or_init(|| db_named("nested_settings_test")), &dir).await
}

/// A module called from another module's code in a person's request reads that person's settings
/// of its own module, as when the person calls it directly (each frame narrows the person's own
/// profile from the request, not from the calling module's frame).
#[test]
fn a_module_called_from_another_reads_the_persons_settings() {
    use reqwest::Method;
    rt().block_on(async {
        let e = nested_settings_env().await;
        e.activate().await;
        let (_, t) = person(&e, &format!("nested-{}", rand_u128()), &["example:writer"]).await;
        let (code, v) = call(&e, Method::PUT, &t, "/v1/settings/second", Some(json!({"values": {"flag": true}}))).await;
        assert_eq!(code, 200, "{v}");
        let id = v["id"].clone();
        let (code, direct) = call(&e, Method::POST, &t, "/v1/modules/second/ops/mySettings", Some(json!({}))).await;
        assert_eq!(code, 200, "{direct}");
        assert_eq!((&direct["settings"]["id"], &direct["settings"]["values"]["flag"]), (&id, &json!(true)), "called directly: {direct}");
        let (code, nested) =
            call(&e, Method::POST, &t, "/v1/modules/example/ops/dataCall", Some(json!({"op": "second:mySettings", "params": {}}))).await;
        assert_eq!(code, 200, "{nested}");
        assert_eq!(nested["error"], Value::Null, "called from the example: {nested}");
        assert_eq!(nested["settings"], direct["settings"], "called from the example: {nested}");
        // the example itself still sees only its own settings
        let (code, own) = call(&e, Method::POST, &t, "/v1/modules/example/ops/mySettings", Some(json!({}))).await;
        assert_eq!(code, 200, "{own}");
        assert_eq!((own["settings"]["type"].as_str(), own["settings"]["version"].as_i64()), (Some("example:Settings"), Some(0)), "{own}");
    });
}

/// Module code reads the time in the tenant's zone with `tenant-time` (0.12.0): the zone, now and
/// today as `today()` has it in a filter, and wall-clock times in the zone as instants, across
/// both changes of summer time (a time in the gap moves forward, a doubled time is the earlier).
#[test]
fn module_code_reads_the_time_in_the_tenant_zone() {
    use reqwest::Method;
    rt().block_on(async {
        let e = v12_env().await;
        e.activate().await;
        let (code, v) = call(&e, Method::PUT, &e.token, "/v1/tenant/time-zone", Some(json!({"timeZone": "Europe/Berlin"}))).await;
        assert_eq!(code, 200, "{v}");
        // Berlin midnight of the 16th is 23:00 UTC on the 15th
        let (_, rooms) = e.get("/v1/rooms").await;
        let room = rooms["example"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "after", "room": room, "types": {"example:Note": {"title": "after", "due": "2026-01-15T23:10:00Z"}}},
                    {"op": "create", "ref": "before", "room": room, "types": {"example:Note": {"title": "before", "due": "2026-01-15T22:50:00Z"}}}
                ]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let after = v["created"]["after"].as_str().unwrap().to_string();
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc);
        e.store.set_test_clock(Some(at("2026-01-15T23:30:00Z")));
        let (code, v) = e.op("tenantTime", json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(
            (v["zone"].as_str(), v["now"].as_str(), v["today"].as_str()),
            (Some("Europe/Berlin"), Some("2026-01-15T23:30:00Z"), Some("2026-01-16")),
            "{v}"
        );
        // the same day as today() in a filter
        let (code, list) = e.get("/v1/types/example:Note/objects?where=due%20%3E%3D%20today()&limit=500").await;
        assert_eq!(code, 200, "{list}");
        let ids: Vec<&str> = list.as_array().unwrap().iter().filter_map(|o| o["id"].as_str()).collect();
        assert_eq!(ids, vec![after.as_str()], "{list}");
        e.store.set_test_clock(None);
        let utc = |local: &'static str| {
            let e = &e;
            async move {
                let (code, v) = e.op("tenantTime", json!({"local": local})).await;
                assert_eq!(code, 200, "{local}: {v}");
                v["utc"].as_str().unwrap_or_default().to_string()
            }
        };
        assert_eq!(utc("2026-01-16T23:59:59").await, "2026-01-16T22:59:59Z", "end of a winter day");
        assert_eq!(utc("2026-07-01T00:00").await, "2026-06-30T22:00:00Z", "summer time");
        assert_eq!(utc("2026-03-29T02:30").await, "2026-03-29T01:30:00Z", "in the gap: forward by the gap");
        assert_eq!(utc("2026-10-25T02:30:00").await, "2026-10-25T00:30:00Z", "doubled: the earlier instant");
        for (bad, id) in [(json!({"local": "2026-01-16"}), "time.bad_local"), (json!({"local": "2026-01-16T10:00:00+01:00"}), "time.bad_local"), (json!({"local": "262142-12-31T23:59"}), "time.bad_local"), (json!({"at": "x"}), "time.bad_request"), (json!({"local": 1}), "time.bad_request")] {
            let (code, v) = e.op("tenantTime", bad.clone()).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some(id)), "{bad}: {v}");
        }
    });
}

/// Module code lists the installed modules with `modules` (0.12.0): name, whether the module is
/// active in the tenant, `mandatory` as `GET /v1/modules` gives it, and `color`: `{"start": n}`
/// when the module declares a start number, null when it declares none. The list is the one of
/// `GET /v1/modules`, and it follows an activation.
#[test]
fn module_code_lists_the_modules_with_their_color_start() {
    rt().block_on(async {
        let e = v12_env().await;
        e.activate().await;
        let (code, v) = e.op("modules", json!({})).await;
        assert_eq!(code, 200, "{v}");
        let list = v["modules"].as_array().unwrap_or_else(|| panic!("an array: {v}")).clone();
        let find =
            |list: &[Value], n: &str| list.iter().find(|m| m["name"] == n).cloned().unwrap_or_else(|| panic!("{n} missing: {list:?}"));
        // a module that names a start number, one that names none, one not active in the tenant
        assert_eq!(find(&list, "example"), json!({"name": "example", "active": true, "mandatory": false, "color": {"start": 7}}));
        assert_eq!(find(&list, "base"), json!({"name": "base", "active": true, "mandatory": true, "color": null}));
        assert_eq!(find(&list, "fibu"), json!({"name": "fibu", "active": false, "mandatory": false, "color": null}));
        // the same modules, in the same order, with the same values as GET /v1/modules
        let (code, api) = e.get("/v1/modules").await;
        assert_eq!(code, 200, "{api}");
        let api: Vec<Value> = api
            .as_array()
            .unwrap()
            .iter()
            .map(|m| json!({"name": m["name"], "active": m["active"], "mandatory": m["mandatory"], "color": m["color"]}))
            .collect();
        assert_eq!(list, api);
        // an activation shows in the next order
        let (code, r) = e.post("/v1/modules/fibu/activate", json!({})).await;
        assert_eq!(code, 200, "{r}");
        let (code, v) = e.op("modules", json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(find(v["modules"].as_array().unwrap(), "fibu")["active"], json!(true), "{v}");
    });
}

/// Components built against WIT `i3cm:module@0.10.0` render QR codes (the same SVG as
/// `POST /v1/qr`, the same errors) and pass a fallback room to `may`: an id, or the path of a
/// room of the module.
#[test]
fn modules_built_against_wit_0_10_render_qr_codes_and_pass_a_fallback_to_may() {
    rt().block_on(async {
        let e = v10_env().await;
        e.activate().await;
        let giro = json!({"girocode": {"name": "Red Cross of Belgium", "iban": "BE72000000001616", "bic": "BPOTBEB1", "amount": "1.00", "purpose": "CHAR", "remittance": "Urgency fund"}});
        let (code, v) = e.op("qr", giro.clone()).await;
        assert_eq!(code, 200, "{v}");
        let expected = i3cm_core::qr::render(&serde_json::from_value(giro).unwrap()).unwrap().svg;
        assert_eq!(v["svg"].as_str(), Some(expected.as_str()), "{v}");
        let (code, v) = e.op("qr", json!({"girocode": {"name": "X", "iban": "BE72000000001617"}})).await;
        assert!(code >= 400 && v.to_string().contains("qr.bad_iban"), "{code} {v}");
        let (code, v) = e.op("qr", json!({"text": "hello", "ecLevel": "Z"})).await;
        assert!(code >= 400 && v.to_string().contains("qr.bad_ec_level"), "{code} {v}");
        let (code, v) = e.op("addNote", json!({"title": "model"})).await;
        assert_eq!(code, 200, "{v}");
        let id = v["id"].as_str().unwrap().to_string();
        let (code, v) = e.op("may", json!({"id": id, "art": "create@example:Note"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "beside the model: {v}");
        let (code, v) = e.op("may", json!({"id": id, "art": "create@example:Note", "fallback": "example"})).await;
        assert_eq!((code, v["may"].as_bool()), (200, Some(true)), "a room of the module as fallback: {v}");
        let (code, v) = e.op("may", json!({"id": id, "art": "create@example:Note", "fallback": "no/such/room"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("room.unknown")), "{v}");
        // the search of 0.9 is still there
        let (code, v) = e.op("search", json!({"q": "model"})).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// A tenant created on the command line (not a serving instance: its record carries no
/// generation, and it has no module code) is synced by a running server at the first request:
/// the lifecycle hooks of the mandatory module run there and its operations answer.
#[test]
fn a_tenant_created_on_the_command_line_is_synced_by_the_running_server() {
    rt().block_on(async {
        use sha2::Digest;
        let (_, dir) = example();
        let url = db_named("cli_init_test");
        let v = example_catalog_variant("cli-init", |_| {});
        // the server runs first: the catalog with its checked module code, a serving instance
        let mut model = i3cm_server::load_catalog(&v).unwrap();
        let wasm = std::fs::read(dir.join("example.wasm")).unwrap();
        model.code.insert(
            "example".into(),
            i3cm_core::catalog::ModuleCode { wasm: Some(hex::encode(sha2::Sha256::digest(&wasm))), ui: Default::default(), package: None },
        );
        let server = Store::connect(&url, model, 8).await.unwrap();
        server.register_instance().await.unwrap();
        let rt = i3cm_server::runtime(&server, dir).unwrap();
        let (addr, _t) = serve_with(server.clone(), Some(rt), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        // later, `init-tenant` on the command line: the catalog without module code
        let cli = Store::connect(&url, i3cm_server::load_catalog(&v).unwrap(), 4).await.unwrap();
        let init = cli.init_tenant(&format!("cli-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        assert!(init.warnings.iter().any(|w| w == "example: activate hooks wait for a server with module code"), "{:?}", init.warnings);
        assert!(!server.tenant_synced(init.tenant).await.unwrap(), "the server does not take the command line's record as its own");
        let stamp = || {
            reqwest::Client::new()
                .post(format!("http://{addr}/v1/modules/example/ops/stamp"))
                .bearer_auth(&init.token)
                .json(&json!({"title": "x"}))
                .send()
        };
        let mut code = 0;
        for _ in 0..300 {
            code = stamp().await.unwrap().status().as_u16();
            if code == 200 {
                break;
            }
            assert!(code == 503 || code == 409, "{code}");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(code, 200, "the server synced the tenant and ran the lifecycle hooks");
        let c = server.client().await.unwrap();
        let version: Option<String> = c
            .query_opt("SELECT version FROM module_version WHERE tenant_id=$1 AND name='example'", &[&init.tenant])
            .await
            .unwrap()
            .map(|r| r.get(0));
        assert!(version.is_some(), "the activate hooks ran for the installed version");
    });
}

/// A sync waits for the tenant's lock at most the lock timeout: a sync of another container that
/// hangs fails this one as a whole with `module_sync.lock_timeout`; the tenant stays closed.
#[test]
fn a_sync_that_cannot_get_the_tenant_lock_in_time_fails_as_a_whole() {
    rt().block_on(async {
        let url = db_named("locktimeout_test");
        let x = Store::connect(&url, i3cm_server::load_catalog(&example_catalog_variant("lt-x", |_| {})).unwrap(), 8).await.unwrap();
        let t = x.init_tenant(&format!("lt-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        let y = Store::connect(
            &url,
            i3cm_server::load_catalog(&example_catalog_variant("lt-y", |ex| ex["version"] = json!("1.2.0"))).unwrap(),
            8,
        )
        .await
        .unwrap();
        y.set_sync_lock_timeout(1);
        // another container's sync, hanging with the tenant's lock
        let mut hc = x.client().await.unwrap();
        let hold = hc.transaction().await.unwrap();
        hold.execute(i3cm_store::sync_gate::SYNC_LOCK_SQL, &[&t]).await.unwrap();
        let started = std::time::Instant::now();
        let e = y.sync_modules(t).await.unwrap_err();
        assert_eq!(e.error_id, i3cm_store::sync_gate::LOCK_TIMEOUT_ID, "{e:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "it did not wait for ever");
        assert!(!y.tenant_synced(t).await.unwrap(), "the tenant stays closed");
        // waiting for another instance's sync is counted apart: no failure, no strike
        let st = y.sync_status();
        assert_eq!(
            (st["failing"][0]["failures"].clone(), st["failing"][0]["waits"].clone(), st["failing"][0]["module"].clone()),
            (json!(0), json!(1), Value::Null),
            "{st}"
        );
        hold.rollback().await.unwrap();
        y.sync_modules(t).await.unwrap();
        assert!(y.tenant_synced(t).await.unwrap());
    });
}

/// A fault a module's statements can cause (here 40001) that keeps coming in the same module
/// fails the sync as a whole only `STRIKES` times; then that module is held and the tenant opens.
/// Missing resources (53300) never strike a module: the tenant stays closed. A cancelled
/// statement (57014) is the module's own at once.
#[test]
fn a_module_that_keeps_failing_the_sync_as_a_whole_is_held_after_three_strikes() {
    rt().block_on(async {
        let url = db_named("strikes_test");
        let (model, _) = example();
        let x = Store::connect(&url, i3cm_server::load_catalog(model).unwrap(), 8).await.unwrap();
        let t = x.init_tenant(&format!("strikes-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        let c = x.client().await.unwrap();
        c.batch_execute(
            "CREATE TABLE IF NOT EXISTS test_refuse (code text);
             CREATE OR REPLACE FUNCTION test_refuse_right() RETURNS trigger LANGUAGE plpgsql AS $$
             DECLARE c text; BEGIN SELECT code INTO c FROM test_refuse LIMIT 1;
               IF c IS NOT NULL AND NEW.profile = 'example:writer' THEN RAISE EXCEPTION 'refused by a test' USING ERRCODE = c; END IF;
               RETURN NEW; END $$;
             DROP TRIGGER IF EXISTS test_refuse_right ON profile_right;
             CREATE TRIGGER test_refuse_right BEFORE INSERT ON profile_right FOR EACH ROW EXECUTE FUNCTION test_refuse_right();
             DELETE FROM test_refuse; INSERT INTO test_refuse VALUES ('40001');",
        )
        .await
        .unwrap();
        let variant = |tag: &str, art: &'static str| {
            example_catalog_variant(tag, move |ex| {
                let w = ex["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "example:writer").unwrap();
                w["rights"][0]["art"] = json!(["read", art]);
            })
        };
        // missing resources never strike the module: the sync keeps failing as a whole
        c.execute("UPDATE test_refuse SET code='53300'", &[]).await.unwrap();
        let w = Store::connect(&url, i3cm_server::load_catalog(&variant("strikes-w", "write")).unwrap(), 8).await.unwrap();
        for n in 1..=i3cm_store::sync_gate::STRIKES + 1 {
            let e = w.sync_modules(t).await.unwrap_err();
            assert_eq!(e.params.get("sqlstate"), Some(&json!("53300")), "{e:?}");
            assert_eq!(e.params.get("during"), Some(&json!("example")), "{e:?}");
            assert_eq!(w.sync_status()["failing"][0]["failures"], json!(n));
            assert_eq!(w.sync_status()["failing"][0]["module"], Value::Null, "no strike: {}", w.sync_status());
        }
        assert!(!w.tenant_synced(t).await.unwrap(), "the tenant stays closed");
        c.execute("UPDATE test_refuse SET code='40001'", &[]).await.unwrap();
        let y = Store::connect(&url, i3cm_server::load_catalog(&variant("strikes-y", "write")).unwrap(), 8).await.unwrap();
        for n in 1..=i3cm_store::sync_gate::STRIKES {
            let e = y.sync_modules(t).await.unwrap_err();
            assert_eq!(e.params.get("sqlstate"), Some(&json!("40001")), "{e:?}");
            assert_eq!(y.sync_status()["failing"][0]["failures"], json!(n));
            assert_eq!(y.sync_status()["failing"][0]["module"], json!("example"));
        }
        assert!(!y.tenant_synced(t).await.unwrap());
        let s = y.sync_modules(t).await.unwrap();
        assert!(s.failed.iter().any(|e| e.params.get("module") == Some(&json!("example"))), "{s:?}");
        assert!(y.tenant_synced(t).await.unwrap(), "the tenant opens with the module held");
        let held: i64 =
            c.query_one("SELECT count(*) FROM module_held WHERE tenant_id=$1 AND module='example'", &[&t]).await.unwrap().get(0);
        assert_eq!(held, 1);
        // a cancelled statement is the module's own at once
        c.execute("UPDATE test_refuse SET code='57014'", &[]).await.unwrap();
        let z = Store::connect(&url, i3cm_server::load_catalog(&variant("strikes-z", "create")).unwrap(), 8).await.unwrap();
        let s = z.sync_modules(t).await.unwrap();
        let err = s.failed.iter().find(|e| e.params.get("module") == Some(&json!("example"))).unwrap_or_else(|| panic!("{s:?}"));
        assert_eq!(err.params.get("sqlstate"), Some(&json!("57014")), "{err:?}");
        assert!(z.tenant_synced(t).await.unwrap());
        c.execute("DELETE FROM test_refuse", &[]).await.unwrap();
        c.batch_execute("DROP TRIGGER IF EXISTS test_refuse_right ON profile_right").await.unwrap();
    });
}

/// The state of a tenant's sync record for a catalog (fingerprint).
async fn sync_state(c: &tokio_postgres::Client, t: uuid::Uuid, catalog: &str) -> Option<String> {
    c.query_opt("SELECT state FROM tenant_sync WHERE tenant_id=$1 AND catalog=$2", &[&t, &catalog]).await.unwrap().map(|r| r.get(0))
}

/// A tenant's sync holds its lock from the start to the record: a sync of another catalog that
/// starts meanwhile waits for it as a whole and does not interleave module by module.
#[test]
fn syncs_of_two_catalogs_do_not_interleave_in_a_tenant() {
    rt().block_on(async {
        let url = db_named("interleave_test");
        let x = Store::connect(&url, i3cm_server::load_catalog(&example_catalog_variant("il-x", |_| {})).unwrap(), 8).await.unwrap();
        let t = x.init_tenant(&format!("il-{}", uuid::Uuid::new_v4()), "admin").await.unwrap().tenant;
        // Y's version changes the writer's rights
        let y_cat = example_catalog_variant("il-y", |ex| {
            let w = ex["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "example:writer").unwrap();
            w["rights"][0]["art"] = json!(["read"]);
        });
        let y = Store::connect(&url, i3cm_server::load_catalog(&y_cat).unwrap(), 8).await.unwrap();
        // X's sync is held at its record (a row lock on its tenant_sync row)
        let mut rc = x.client().await.unwrap();
        let rtx = rc.transaction().await.unwrap();
        rtx.query("SELECT 1 FROM tenant_sync WHERE tenant_id=$1 FOR UPDATE", &[&t]).await.unwrap();
        let xs = x.clone();
        let xa = tokio::spawn(async move { xs.sync_modules(t).await });
        let probe = y.client().await.unwrap();
        let mut held = false;
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let got: bool = probe.query_one(&format!("SELECT pg_try_advisory_lock({TENANT_SYNC_KEY})"), &[&t]).await.unwrap().get(0);
            if got {
                probe.execute(&format!("SELECT pg_advisory_unlock({TENANT_SYNC_KEY})"), &[&t]).await.unwrap();
            } else {
                held = true;
                break;
            }
        }
        assert!(held, "the sync holds the tenant's lock while it works");
        // X's record (the INSERT into tenant_sync of this database) waits on the held row lock;
        // other databases of the cluster do not count
        let mut waiting = false;
        for _ in 0..200 {
            let n: i64 = probe
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query ILIKE '%INSERT INTO tenant_sync%'",
                    &[],
                )
                .await
                .unwrap()
                .get(0);
            if n >= 1 {
                waiting = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(waiting, "X waits at its record");
        let ys = y.clone();
        let ya = tokio::spawn(async move { ys.sync_modules(t).await });
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(!ya.is_finished(), "Y waits for X's sync as a whole");
        let before = writer_arts(&probe, t).await;
        assert_ne!(before, vec!["read".to_string()], "Y changed nothing meanwhile");
        rtx.rollback().await.unwrap();
        xa.await.unwrap().unwrap();
        ya.await.unwrap().unwrap();
        let states: Vec<(String, String)> = probe
            .query("SELECT catalog, state FROM tenant_sync WHERE tenant_id=$1", &[&t])
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        assert_eq!(states.iter().filter(|s| s.1 == "held_modules").count(), 1, "{states:?}");
        assert_eq!(states.iter().filter(|s| s.1 == "stale").count(), 1, "{states:?}");
        assert_eq!(writer_arts(&probe, t).await, vec!["read".to_string()], "Y synced after X");
    });
}

/// An installed package with a right that carries a condition (built for 0.11) does not stop the
/// start: it is left out with `module.conditions_unsupported`, the other modules load.
#[test]
fn a_package_with_conditions_is_left_out_at_start() {
    use i3cm_server::install::{Verdict, load_model_checked};
    let dir = std::env::temp_dir().join(format!("i3cm-cond-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    // a small module with one right (tests/fixtures/conditions-module), given a condition
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conditions-module/cond.json");
    let mut part: Value = serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    part["modules"][0]["profiles"][0]["rights"][0]["when"] = json!("name = 'x'");
    std::fs::write(dir.join("cond.json"), serde_json::to_vec(&part).unwrap()).unwrap();
    std::fs::copy(root().join("deploy/modules/office.json"), dir.join("office.json")).unwrap();
    let model = load_model_checked(&i3cm_server::default_catalog(), Some(&dir), &|_, _, _| Verdict::Load).expect("the start goes on");
    let left: Vec<(&str, &str)> = model.not_loaded.iter().map(|n| (n.name.as_str(), n.error_id.as_str())).collect();
    assert!(left.contains(&("cond", "module.conditions_unsupported")), "{left:?}");
    assert!(model.catalog.modules.iter().any(|m| m.name == "office"), "the other module loads");
    assert!(!model.catalog.modules.iter().any(|m| m.name == "cond"));
}

/// Frozen objects and module code: an object created with an `@autoFreeze` type is frozen at
/// the end of the creating order (here the templates the activation sets up), still writable
/// within it; an `upgrade` hook writing a frozen object does not fail, the write is left out
/// and the sync reports it per type as `frozenSkipped`; a `freeze` hook in the phase `commit`
/// refuses on the end state of the order. A new version of a module lists the parts whose
/// whole's rights now reach them (`partsWidened`).
#[test]
fn frozen_objects_in_lifecycle_hooks_auto_freeze_and_freeze_hooks() {
    rt().block_on(async {
        let cat = catalog_variant("autofreeze", |cat| {
            for t in cat["types"].as_array_mut().unwrap() {
                if t["name"] == "example:Template" {
                    t["autoFreeze"] = json!(true);
                }
            }
            cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Doc.note",
                "holder": {"type": "example:Doc", "end": "note", "min": 0, "max": 1},
                "target": {"type": "example:Note", "end": "docs", "min": 0, "max": null}, "partOf": true, "ordered": false, "rightsWidened": true}));
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            let hooks = ex["hooks"].as_array_mut().unwrap();
            hooks.retain(|h| !(h["type"] == "example:Note" && h["phase"] == "commit"));
            hooks.push(json!({"type": "example:Note", "on": "freeze", "phase": "commit", "op": "checkAtEnd"}));
            // a before hook of the update the upgrade hook leaves out: undone with it
            hooks.push(json!({"type": "example:Template", "on": "update", "phase": "before", "op": "echo"}));
        });
        let e = Env::with_catalog(&cat, &db_url()).await;
        e.activate().await;
        let template = |purpose: &'static str| {
            let e = &e;
            async move {
                let (code, v) = e.get(&format!("/v1/types/example:Template/objects?attr=purpose&eq={purpose}")).await;
                assert_eq!(code, 200, "{v}");
                let id = v[0]["id"].as_str().unwrap().to_string();
                let (_, o) = e.get(&format!("/v1/objects/{id}")).await;
                o
            }
        };
        let log = template("setup-log").await;
        assert_eq!(log["frozen"], json!(true), "frozen at the end of the activation: {log}");
        let log_title = |o: &Value| o["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Template").map(|p| p["attributes"]["title"].clone()).unwrap_or(Value::Null);
        assert_eq!(log_title(&log), json!("activate - -> 1.1.0"));
        // written within the creating order, frozen after it
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "t", "types": {"example:Template": {"purpose": "mine", "title": "a"}}}, {"op": "update", "id": "t", "types": {"example:Template": {"title": "b"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let mine = v["created"]["t"].as_str().unwrap().to_string();
        let (_, o) = e.get(&format!("/v1/objects/{mine}")).await;
        assert_eq!((o["frozen"].clone(), log_title(&o)), (json!(true), json!("b")), "{o}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": mine, "types": {"example:Template": {"title": "c"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("object.frozen")), "{v}");

        // an upgrade: the hook's write of the frozen log is left out and counted, with its
        // before hook (whose run leaves no line in the audit trail)
        let c = e.store.client().await.unwrap();
        let echoes = || {
            let c = &c;
            let t = e.tenant;
            async move { c.query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND module='example' AND function='echo'", &[&t]).await.unwrap().get::<_, i64>(0) }
        };
        let echoes_before = echoes().await;
        assert!(echoes_before > 0, "the before hook ran for the update in the order above");
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert_eq!(s.frozen_skipped.get("example:Template"), Some(&1), "{s:?}");
        assert_eq!(log_title(&template("setup-log").await), json!("activate - -> 1.1.0"), "the frozen object kept its data");
        assert_eq!(echoes().await, echoes_before, "the before hook of the skipped update left nothing");
        assert!(s.parts_widened.iter().any(|p| p == &json!({"part": "example:Doc", "end": "note", "whole": "example:Note", "reference": "example:Doc.note"})), "{s:?}");
        // in any other order it stays the error (above); a sync without a new version lists nothing
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.frozen_skipped.is_empty() && s.parts_widened.is_empty(), "{s:?}");
        // what the sync with the new version reported is kept with the tenant (a later sync that
        // reports nothing leaves it), and the upgrade check names it
        let kept: Value = c.query_one("SELECT report FROM tenant_sync WHERE tenant_id=$1 AND report IS NOT NULL", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(kept["frozenSkipped"]["example:Template"], json!(1), "{kept}");
        let rep = i3cm_store::upgrade::check_on(&**c, &e.store.model, None, &Default::default()).await.unwrap();
        let t = rep["tenants"].as_array().unwrap().iter().find(|t| t["id"] == json!(e.tenant)).unwrap();
        assert_eq!(t["frozenSkipped"]["example:Template"], json!(1), "{t}");
        assert!(t["partsWidened"].as_array().unwrap().contains(&json!({"part": "example:Doc", "end": "note", "whole": "example:Note", "reference": "example:Doc.note"})), "{t}");

        // a freeze hook in the phase commit refuses on the end state
        let note = |title: &'static str| {
            let e = &e;
            async move {
                let (code, v) = e.post("/v1/objects", json!({"types": {"example:Note": {"title": title, "status": "open"}}})).await;
                assert_eq!(code, 200, "{v}");
                v["created"]["new"].as_str().unwrap().to_string()
            }
        };
        let veto = note("veto").await;
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "freeze", "id": veto}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.veto")), "{v}");
        let fine = note("fine").await;
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "freeze", "id": fine}, {"op": "update", "id": fine, "types": {"example:Note": {"title": "now a veto"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.veto")), "written after the freeze, seen by the commit hook: {v}");
        let (_, o) = e.get(&format!("/v1/objects/{fine}")).await;
        assert_eq!(o["frozen"], json!(false), "{o}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "freeze", "id": fine}]})).await;
        assert_eq!(code, 200, "{v}");
        let (_, o) = e.get(&format!("/v1/objects/{fine}")).await;
        assert_eq!(o["frozen"], json!(true), "{o}");
    });
}

/// `@requires` holds where an order changes an object's types (create, attach, detach): an
/// object older than the requirement (here: its host type taken away behind the kernel's back,
/// as after a new version added `@requires`) can still be written and linked; attaching the
/// facet without the host, a further type without the host, and detaching the host stay refused.
/// The module sync counts such objects per type as `requiresUnmet`.
#[test]
fn requires_is_checked_where_types_change_and_unmet_ones_are_counted() {
    rt().block_on(async {
        let cat = catalog_variant("requires-unmet", |cat| {
            cat["types"].as_array_mut().unwrap().push(json!({"name": "example:Mark", "ns": "example", "local": "Mark", "abstract": false, "extends": null,
                "attributes": [{"name": "label", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
                "requires": {"mode": "any", "types": ["example:Doc"]}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}));
            cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Doc.about",
                "holder": {"type": "example:Doc", "end": "about", "min": 0, "max": 1},
                "target": {"type": "example:Mark", "end": "docs", "min": 0, "max": null}, "partOf": false, "ordered": false}));
        });
        let e = Env::with_catalog(&cat, &db_url()).await;
        e.activate().await;
        let order = |ops: Value| {
            let e = &e;
            async move { e.post("/v1/orders", json!({ "ops": ops })).await }
        };
        let precondition = |v: &Value| v["violations"].to_string().contains("type.precondition") || v.to_string().contains("type.precondition");
        // facet and host together: fine
        let (code, v) = order(json!([{"op": "create", "ref": "x", "types": {"example:Doc": {"name": "x"}, "example:Mark": {"label": "a"}}},
            {"op": "create", "ref": "y", "types": {"example:Doc": {"name": "y"}, "example:Mark": {"label": "b"}}},
            {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "d"}}},
            {"op": "create", "ref": "t", "types": {"example:Template": {"purpose": "requires-test", "title": "t"}}}]))
        .await;
        assert_eq!(code, 200, "{v}");
        let (x, y, d) = (v["created"]["x"].as_str().unwrap().to_string(), v["created"]["y"].as_str().unwrap().to_string(), v["created"]["d"].as_str().unwrap().to_string());
        let t = v["created"]["t"].as_str().unwrap().to_string();
        // the facet alone: refused at create
        let (code, v) = order(json!([{"op": "create", "ref": "m", "types": {"example:Mark": {"label": "alone"}}}])).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("integrity.violated")), "{v}");
        assert!(precondition(&v), "{v}");
        // detaching the host while the facet requires it: refused
        let (code, v) = order(json!([{"op": "detach", "id": y, "type": "example:Doc"}])).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("integrity.violated")), "{v}");
        assert!(precondition(&v), "{v}");
        // x loses its host behind the kernel's back: an object from before the requirement
        let c = e.store.client().await.unwrap();
        let xid = uuid::Uuid::parse_str(&x).unwrap();
        let n = c.execute("DELETE FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND type_name='example:Doc'", &[&e.tenant, &xid]).await.unwrap();
        assert_eq!(n, 1);
        // its facet's attributes are written, and it is linked at its lookup end: both go on
        let (code, v) = order(json!([{"op": "update", "id": x, "types": {"example:Mark": {"label": "changed"}}}])).await;
        assert_eq!(code, 200, "an update of an object whose types stay is not held to the requirement: {v}");
        let (code, v) = order(json!([{"op": "link", "reference": "example:Doc.about", "from": d, "to": x}])).await;
        assert_eq!(code, 200, "a link at its lookup end neither: {v}");
        // a facet attached to an object without the host: refused
        let (code, v) = order(json!([{"op": "attach", "id": t, "type": "example:Mark", "values": {"label": "no host"}}])).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("integrity.violated")), "{v}");
        assert!(precondition(&v), "{v}");
        // the old object's types change: then it must meet the requirement
        let (code, v) = order(json!([{"op": "attach", "id": x, "type": "example:Template", "values": {"purpose": "requires-test-x", "title": "x"}}])).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("integrity.violated")), "{v}");
        assert!(precondition(&v), "{v}");
        // the module sync of a new version counts it
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert_eq!(s.requires_unmet.get("example:Mark"), Some(&1), "{s:?}");
        assert_eq!(serde_json::to_value(&s).unwrap()["requiresUnmet"]["example:Mark"], json!(1));
        let kept: Value = c.query_one("SELECT report FROM tenant_sync WHERE tenant_id=$1 AND report IS NOT NULL", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(kept["requiresUnmet"]["example:Mark"], json!(1), "{kept}");
        let rep = i3cm_store::upgrade::check_on(&**c, &e.store.model, None, &Default::default()).await.unwrap();
        let t = rep["tenants"].as_array().unwrap().iter().find(|t| t["id"] == json!(e.tenant)).unwrap();
        assert_eq!(t["requiresUnmet"]["example:Mark"], json!(1), "{t}");
        // attaching the host heals it; the next new version counts nothing
        let (code, v) = order(json!([{"op": "attach", "id": x, "type": "example:Doc", "values": {"name": "x again"}}])).await;
        assert_eq!(code, 200, "{v}");
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty() && s.requires_unmet.is_empty(), "{s:?}");
    });
}

/// The public ed25519 key of i3cm-org built into the server.
const I3CM_ORG_KEY: &str = "5a83cb3b5329d7769b722e2c5e60c1b462a4cc4b3fa53591cd30431c05fc57d0";

/// The built-in key file holds exactly the key of i3cm-org, a valid ed25519 public key.
#[test]
fn built_in_key_is_the_key_of_i3cm_org() {
    use i3cm_server::install::Trust;
    assert_eq!(Trust::builtin(), vec![I3CM_ORG_KEY.to_string()]);
    let bytes: [u8; 32] = hex::decode(I3CM_ORG_KEY).unwrap().try_into().unwrap();
    assert!(ed25519_dalek::VerifyingKey::from_bytes(&bytes).is_ok(), "a valid ed25519 point");
    // operator keys (command line, list, file) add to it, never replace it
    let shipped = std::fs::read_to_string(root().join("deploy/keys/i3cm-org.pub")).unwrap();
    let own = "11".repeat(32);
    for t in [
        Trust::build(&shipped, std::slice::from_ref(&own), "", None, false),
        Trust::build(&shipped, &[], &own, None, false),
        Trust::build(&shipped, &[], "", Some(&format!("{own}\n")), false),
    ] {
        assert_eq!(t.keys.len(), 2, "{:?}", t.keys);
        assert!(t.keys.contains(&I3CM_ORG_KEY.to_string()) && t.keys.contains(&own));
    }
}

/// `I3CM_ALLOW_DEVELOPMENT` allows development tenants only; unsigned packages also need
/// `I3CM_ALLOW_UNSIGNED_PACKAGES`, which alone stops every command (the start included).
#[test]
fn unsigned_packages_need_both_switches() {
    use i3cm_server::install::unsigned_switches;
    assert!(!unsigned_switches(false, false).unwrap());
    assert!(!unsigned_switches(true, false).unwrap(), "development alone: no unsigned packages");
    assert!(unsigned_switches(true, true).unwrap());
    let e = unsigned_switches(false, true).unwrap_err();
    assert!(format!("{e:#}").contains("needs I3CM_ALLOW_DEVELOPMENT=true"), "{e:#}");
    let (_, _, _, unsigned) = worker_packages().clone();
    let unsigned = unsigned.to_str().unwrap().to_string();
    let mods = std::env::temp_dir().join(format!("i3cm-switches-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&mods).unwrap();
    let run = |envs: &[(&str, &str)], args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_i3cm-server"))
            .args(args)
            .env_remove("I3CM_ALLOW_DEVELOPMENT")
            .env_remove("I3CM_ALLOW_UNSIGNED_PACKAGES")
            .env_remove("I3CM_TRUSTED_KEYS")
            .env_remove("I3CM_TRUSTED_KEYS_FILE")
            .env("I3CM_MODULES_DIR", &mods)
            // never reached: the package is refused before the database is opened
            .env("I3CM_DATABASE_URL", "postgresql://nobody@127.0.0.1:1/none")
            .envs(envs.iter().copied())
            .output()
            .unwrap()
    };
    let stderr = |o: &std::process::Output| String::from_utf8_lossy(&o.stderr).to_string();
    let dev = [("I3CM_ALLOW_DEVELOPMENT", "true")];
    let both = [("I3CM_ALLOW_DEVELOPMENT", "true"), ("I3CM_ALLOW_UNSIGNED_PACKAGES", "true")];
    // the second switch alone: the start stops with a message, as does any other command
    for args in [&["serve"][..], &["worker", "install", &unsigned][..]] {
        let o = run(&[("I3CM_ALLOW_UNSIGNED_PACKAGES", "true")], args);
        assert!(!o.status.success(), "{o:?}");
        assert!(stderr(&o).contains("needs I3CM_ALLOW_DEVELOPMENT=true"), "{}", stderr(&o));
    }
    // a malformed value of the second switch stops it too
    let o = run(&[("I3CM_ALLOW_DEVELOPMENT", "true"), ("I3CM_ALLOW_UNSIGNED_PACKAGES", "maybe")], &["serve"]);
    assert!(!o.status.success() && stderr(&o).contains("not a yes/no value"), "{}", stderr(&o));
    // development alone: an unsigned worker package is refused, the message names the switch
    let o = run(&dev, &["worker", "install", &unsigned]);
    assert!(!o.status.success(), "{o:?}");
    assert!(stderr(&o).contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{}", stderr(&o));
    assert!(!mods.join("workers/mdplain").exists());
    // development alone: an unsigned module package (no .sig beside it) is refused as well
    let fake = mods.join("example-0.1.0.tar.gz");
    std::fs::write(&fake, b"not even a package").unwrap();
    let o = run(&dev, &["module", "install", fake.to_str().unwrap()]);
    assert!(!o.status.success(), "{o:?}");
    assert!(stderr(&o).contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{}", stderr(&o));
    // without any switch: the same
    let o = run(&[], &["worker", "install", &unsigned]);
    assert!(!o.status.success() && stderr(&o).contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{}", stderr(&o));
    // both: the unsigned worker installs, with a warning
    let o = run(&both, &["worker", "install", &unsigned]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(
        v["warnings"].as_array().is_some_and(|w| w.iter().any(|w| w.as_str().unwrap_or_default().contains("I3CM_ALLOW_UNSIGNED_PACKAGES"))),
        "{v}"
    );
    assert!(mods.join("workers/mdplain").is_dir());
}

/// The second start takes the module code from the precompile cache (`<modules dir>/.cache`),
/// a damaged cache file is compiled again and replaced, two runtimes (containers) on one modules
/// directory share the files.
#[test]
fn module_code_is_precompiled_once() {
    rt().block_on(async {
        let (cat, src) = example().clone();
        let dir = std::env::temp_dir().join(format!("i3cm-precompile-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(src.join("example.wasm"), dir.join("example.wasm")).unwrap();
        let trust = i3cm_server::install::Trust { allow_unsigned: true, ..Default::default() };
        let cache = dir.join(".cache");
        let cwasm = || {
            let mut v: Vec<String> = std::fs::read_dir(&cache)
                .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".cwasm")).collect())
                .unwrap_or_default();
            v.sort();
            v
        };
        let store = Store::connect(&db_url(), i3cm_server::load_catalog(&cat).unwrap(), 4).await.unwrap();
        let started = std::time::Instant::now();
        let first = i3cm_server::runtime_with(&store, &dir, &trust).unwrap();
        let cold = started.elapsed();
        assert_eq!(first.modules_compiled(), 1, "compiled at the first start");
        let files = cwasm();
        assert_eq!(files.len(), 1, "{files:?}");
        let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(std::fs::read(dir.join("example.wasm")).unwrap()));
        assert!(files[0].starts_with(&format!("{sha}-")), "named after the code's sha256: {files:?}");
        // a second container on the same directory and database (another store, same key)
        let other = Store::connect(&db_url(), i3cm_server::load_catalog(&cat).unwrap(), 4).await.unwrap();
        let started = std::time::Instant::now();
        let second = i3cm_server::runtime_with(&other, &dir, &trust).unwrap();
        let warm = started.elapsed();
        assert_eq!(second.modules_compiled(), 0, "the second start loads from the cache");
        eprintln!("module code: compiled {cold:?}, precompiled {warm:?}");
        assert_eq!(cwasm(), files, "the same file, shared");
        // a damaged file: compiled again, replaced, then a hit again
        let f = cache.join(&files[0]);
        let mut b = std::fs::read(&f).unwrap();
        let n = b.len();
        b[n / 2] ^= 0xff;
        std::fs::write(&f, &b).unwrap();
        assert_eq!(i3cm_server::runtime_with(&store, &dir, &trust).unwrap().modules_compiled(), 1, "the damaged file is compiled again");
        assert_eq!(i3cm_server::runtime_with(&store, &dir, &trust).unwrap().modules_compiled(), 0);
        drop((first, second));
    });
}

/// With `I3CM_ALLOW_DEVELOPMENT` alone the operator route refuses a module package without a
/// trusted signature and names the second switch; with both switches a real module package
/// without a signature, and one signed by a key nobody trusts, install with a warning.
#[test]
fn operator_route_and_module_install_follow_both_switches() {
    rt().block_on(async {
        use i3cm_server::install::{Trust, install_with, unsigned_switches};
        let (_, _) = example();
        let db = db_named("pkg_switches");
        let root = root();
        let work = std::env::temp_dir().join(format!("i3cm-pkg-switches-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&work).unwrap();
        let pack = root.join("tools/typecat/pack.mjs");
        // a key nobody trusts
        let out = Command::new("node").arg(&pack).arg("keygen").arg(&work).output().unwrap();
        assert!(out.status.success());
        let wasm = root.join("examples/example-module/ops/target/wasm32-wasip2/release/i3cm_example_module.wasm");
        let build = |out: &str, signed: bool| {
            let mut c = Command::new("node");
            c.arg(&pack)
                .arg(root.join("types"))
                .arg(root.join("examples/example-module"))
                .arg("--wasm")
                .arg(&wasm)
                .args(["--version", "0.6.0", "--out"])
                .arg(work.join(out))
                .env_remove("I3CM_SIGNING_KEY");
            if signed {
                c.arg("--key").arg(work.join("signing.pem"));
            }
            let o = c.output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            work.join(out).join("example-0.6.0.tar.gz")
        };
        let foreign = build("foreign", true);
        let unsigned = build("unsigned", false);
        assert!(!std::path::PathBuf::from(format!("{}.sig", unsigned.display())).exists());
        let base = i3cm_server::default_catalog();
        let shipped = std::fs::read_to_string(root.join("deploy/keys/i3cm-org.pub")).unwrap();
        // the operator route on an instance with the development switch alone
        let dev_only = Trust::build(&shipped, &[], "", None, unsigned_switches(true, false).unwrap());
        assert!(!dev_only.allow_unsigned);
        let entry: Value = serde_json::from_slice(&std::fs::read(work.join("foreign/example-0.6.0.json")).unwrap()).unwrap();
        let reg = work.join("registry.json");
        std::fs::write(
            &reg,
            json!({"format": 1, "modules": [{
                "name": "example", "version": "0.6.0", "requires": ["base"], "sha256": entry["sha256"],
                "package": foreign.display().to_string(), "signature": format!("{}.sig", foreign.display())
            }]})
            .to_string(),
        )
        .unwrap();
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let store = Store::connect(&db, i3cm_server::load_catalog(&base).unwrap(), 4).await.unwrap();
        let op = i3cm_server::Operator {
            token: "x".repeat(40),
            db_url: db.clone(),
            catalog: base.clone(),
            modules_dir: mods.clone(),
            registry: Some(reg.display().to_string()),
            trust: dev_only.clone(),
            reload_trust: false,
        };
        let (addr, _t) = i3cm_server::serve_full(store, None, Some(op), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let r = reqwest::Client::new()
            .post(format!("http://{addr}/v1/operator/modules/install"))
            .bearer_auth("x".repeat(40))
            .json(&json!({"name": "example", "version": "0.6.0"}))
            .send()
            .await
            .unwrap();
        let code = r.status().as_u16();
        let body = r.text().await.unwrap();
        assert_ne!(code, 200, "{body}");
        assert!(body.contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{body}");
        assert!(!mods.join("example.wasm").exists());
        // the command line's way, development alone: both refused, the switch named
        for pkg in [&foreign, &unsigned] {
            let e = install_with(&db, &base, &mods, pkg, &dev_only).await.unwrap_err();
            assert!(format!("{e:#}").contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{e:#}");
        }
        // both switches: the unsigned package installs, with a warning, and so does the foreign one
        let both = Trust::build(&shipped, &[], "", None, unsigned_switches(true, true).unwrap());
        let r = install_with(&db, &base, &mods, &unsigned, &both).await.unwrap();
        assert_eq!(r.module, "example");
        assert!(r.warnings.iter().any(|w| w.contains("I3CM_ALLOW_UNSIGNED_PACKAGES")), "{:?}", r.warnings);
        assert!(mods.join("example.wasm").exists() && mods.join("example.json").exists());
        let mods2 = work.join("modules2");
        std::fs::create_dir_all(&mods2).unwrap();
        let r = install_with(&db_named("pkg_switches2"), &base, &mods2, &foreign, &both).await.unwrap();
        assert!(r.warnings.iter().any(|w| w.contains("does not match any trusted key")), "{:?}", r.warnings);
    });
}

/// A module part already in the modules directory that fails the kernel's catalog check together
/// with the others (here a link hook on an end the facet and its host both declare,
/// `path.ambiguous`) does not stop the start: it is left out, with the modules that require it,
/// and listed with its `loadError`; the other modules load and work. A mandatory module failing
/// the check still stops the start.
#[test]
fn a_module_part_failing_the_catalog_check_is_left_out_at_start() {
    use i3cm_server::install::{Trust, Verdict, load_model_checked};
    let dir = std::env::temp_dir().join(format!("i3cm-catfail-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conditions-module/cond.json");
    let cond: Value = serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    let ty = |name: &str, requires: Option<&str>| {
        let mut t = cond["types"][0].clone();
        t["name"] = json!(format!("amb:{name}"));
        t["ns"] = json!("amb");
        t["local"] = json!(name);
        if let Some(r) = requires {
            t["requires"] = json!({"mode": "any", "types": [r]});
        }
        t
    };
    let end = |t: &str, e: &str| json!({"type": t, "end": e, "min": 0, "max": null});
    let mut module = cond["modules"][0].clone();
    module["name"] = json!("amb");
    module["profiles"] = json!([]);
    module["i18n"] = json!({});
    module["operations"] = json!([{"name": "onLink", "impersonates": []}]);
    module["hooks"] = json!([{"type": "amb:Facet", "on": "link", "end": "x", "phase": "after", "op": "onLink"}]);
    let amb = json!({
        "format": cond["format"],
        "modules": [module],
        "types": [ty("Host", None), ty("Facet", Some("amb:Host")), ty("Note", None)],
        "references": [
            {"name": "amb:Host.x", "holder": end("amb:Host", "x"), "target": end("amb:Note", "hosts"), "partOf": false, "ordered": false},
            {"name": "amb:Facet.x", "holder": end("amb:Facet", "x"), "target": end("amb:Note", "facets"), "partOf": false, "ordered": false}
        ],
        "textTypes": []
    });
    std::fs::write(dir.join("amb.json"), serde_json::to_vec(&amb).unwrap()).unwrap();
    // a module that requires it stays out as well
    let mut dep = cond["modules"][0].clone();
    dep["name"] = json!("ambdep");
    dep["requires"] = json!(["base", "amb"]);
    dep["profiles"] = json!([]);
    dep["i18n"] = json!({});
    std::fs::write(
        dir.join("ambdep.json"),
        serde_json::to_vec(&json!({"format": cond["format"], "modules": [dep], "types": [], "references": [], "textTypes": []})).unwrap(),
    )
    .unwrap();
    std::fs::copy(root().join("deploy/modules/office.json"), dir.join("office.json")).unwrap();
    let base = i3cm_server::default_catalog();
    let model = load_model_checked(&base, Some(&dir), &|_, _, _| Verdict::Load).expect("the start goes on");
    let left: Vec<(&str, &str)> = model.not_loaded.iter().map(|n| (n.name.as_str(), n.error_id.as_str())).collect();
    assert_eq!(left, vec![("amb", "path.ambiguous"), ("ambdep", "path.ambiguous")], "{:?}", model.not_loaded);
    assert!(model.not_loaded[1].hint.contains("requires the module amb"), "{:?}", model.not_loaded);
    assert!(model.catalog.modules.iter().any(|m| m.name == "office"), "the other module loads");
    assert!(!model.catalog.modules.iter().any(|m| m.name == "amb" || m.name == "ambdep"));
    assert!(model.type_def("amb:Host").is_none());
    rt().block_on(async {
        // the server starts and lists the module with its load error
        let db = db_named("catfail_test");
        let trust = Trust { allow_unsigned: true, ..Default::default() };
        let store = i3cm_server::connect_serving(&db, &base, &dir, None, &trust, 4).await.expect("the server starts");
        let init = store.init_tenant(&format!("cf-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let (addr, _t) = serve_with(store.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let list: Value =
            http.get(format!("http://{addr}/v1/modules")).bearer_auth(&init.token).send().await.unwrap().json().await.unwrap();
        let find =
            |n: &str| list.as_array().unwrap().iter().find(|m| m["name"] == n).cloned().unwrap_or_else(|| panic!("{n} listed: {list}"));
        let a = find("amb");
        assert_eq!((a["loaded"].as_bool(), a["active"].as_bool()), (Some(false), Some(false)), "{a}");
        assert_eq!(a["loadError"]["error_id"], "path.ambiguous", "{a}");
        assert!(a["loadError"]["hint"].as_str().is_some_and(|h| h.contains("path.ambiguous")), "{a}");
        assert_eq!(find("ambdep")["loaded"], json!(false));
        assert!(find("office")["loadError"].is_null(), "the other module loads");
        let me = http.get(format!("http://{addr}/v1/me")).bearer_auth(&init.token).send().await.unwrap();
        assert_eq!(me.status(), 200, "the server answers");
    });
    // a mandatory module failing the check still stops the start
    let mut mandatory = amb.clone();
    mandatory["modules"][0]["mandatory"] = json!(true);
    std::fs::write(dir.join("amb.json"), serde_json::to_vec(&mandatory).unwrap()).unwrap();
    let Err(e) = load_model_checked(&base, Some(&dir), &|_, _, _| Verdict::Load) else { panic!("a mandatory module stops the start") };
    assert!(format!("{e:#}").contains("amb") && format!("{e:#}").contains("path.ambiguous"), "{e:#}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Module code names its rooms by name in every room-valued field: a move with a room id in `room`
/// and the name of the module's room in `from` resolves `from`.
#[test]
fn module_code_names_the_room_a_move_leaves() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let (root, ex) = (rooms["root"].as_str().unwrap().to_string(), rooms["example"].as_str().unwrap().to_string());
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "room": ex, "types": {"example:Note": {"title": "mover"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let n = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": [{"op": "move", "id": n, "room": root, "from": "example"}]}})).await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        let rooms: Vec<uuid::Uuid> = c
            .query(
                "SELECT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&e.tenant, &uuid::Uuid::parse_str(&n).unwrap()],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(rooms, vec![uuid::Uuid::parse_str(&root).unwrap()], "moved from the named room to the root");
    });
}

/// Local names (`ref`) belong to one frame of module code: a module called twice in one operation
/// may name its new objects the same; a name made in a callee is not seen by its caller, one made
/// in an earlier order() of the same frame is.
#[test]
fn local_names_belong_to_one_frame() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let create = |title: &str| json!({"ops": [{"op": "create", "ref": "doc", "types": {"example:Note": {"title": title}}}]});
        let call = |title: &str| json!({"op": "example:orderRaw", "params": {"order": create(title)}});
        // two calls of the same operation, both naming their object `doc`
        let (code, v) = e.op("steps", json!({"steps": [call("first doc"), call("second doc")]})).await;
        assert_eq!(code, 200, "{v}");
        let (a, b) = (v["results"][0]["doc"].as_str().unwrap(), v["results"][1]["doc"].as_str().unwrap());
        assert_ne!(a, b, "two objects: {v}");
        // a name from a callee is not seen by the caller
        let (code, v) = e
            .op(
                "steps",
                json!({"steps": [call("callee doc"), {"order": {"ops": [{"op": "update", "id": "doc", "types": {"example:Note": {"title": "x"}}}]}}]}),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("order.unknown_ref")), "{v}");
        // a name from an earlier order() of the same frame is
        let (code, v) = e
            .op(
                "steps",
                json!({"steps": [{"order": create("own doc")}, {"order": {"ops": [{"op": "update", "id": "doc", "types": {"example:Note": {"title": "own doc 2"}}}]}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        assert!(e.notes().await.contains(&"own doc 2".to_string()));
        // the caller's own names come back after a call: its `doc` stays its own
        let (code, v) = e
            .op(
                "steps",
                json!({"steps": [{"order": create("outer doc")}, call("inner doc"), {"order": {"ops": [{"op": "update", "id": "doc", "types": {"example:Note": {"title": "outer doc 2"}}}]}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&"outer doc 2".to_string()) && notes.contains(&"inner doc".to_string()), "{notes:?}");
    });
}

/// Module code holds an object through order(): no version, and the operation goes on.
#[test]
fn module_code_holds_an_object() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "channel"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let n = v["created"]["n"].as_str().unwrap().to_string();
        let (_, before) = e.get(&format!("/v1/objects/{n}")).await;
        let (code, v) = e.op("orderRaw", json!({"order": {"ops": [{"op": "hold", "id": n}]}})).await;
        assert_eq!(code, 200, "{v}");
        let (_, after) = e.get(&format!("/v1/objects/{n}")).await;
        assert_eq!(after["_version"], before["_version"], "held without a version");
    });
}

/// Transaction hooks (phase `transaction`): once at the end of the order, per type, with the list
/// of the changed objects of the type and their kinds of change; a change of a part reaches the
/// whole's hook as `part`; they read as the module's carrier, only read, see the end state with
/// what the order froze, come in pages of 100, and may refuse the order. `on` narrows the kinds
/// (`freeze` for documents here).
#[test]
fn transaction_hooks_get_the_changed_objects_per_type() {
    rt().block_on(async {
        let cat = catalog_variant("txhooks", |cat| {
            cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Doc.note",
                "holder": {"type": "example:Doc", "end": "note", "min": 0, "max": 1},
                "target": {"type": "example:Note", "end": "docs", "min": 0, "max": null}, "partOf": true, "ordered": false, "rightsWidened": true}));
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            let hooks = ex["hooks"].as_array_mut().unwrap();
            hooks.push(json!({"type": "example:Note", "phase": "transaction", "op": "txCheck"}));
            hooks.push(json!({"type": "example:Doc", "phase": "transaction", "on": ["freeze"], "op": "txCheck"}));
            // a hook on attach runs for every type of the object, not only the attached one
            hooks.push(json!({"type": "example:Label", "on": "attach", "phase": "before", "op": "refuse"}));
        });
        let e = Env::with_catalog(&cat, &db_url()).await;
        e.activate().await;
        let carrier = e.store.module_carrier(e.tenant, "example", "example:system").await.unwrap();
        let (_, me) = e.get("/v1/me").await;
        let admin = me["account"].as_str().or(me["id"].as_str()).unwrap().to_string();
        let order = |ops: Value| {
            let e = &e;
            async move { e.post("/v1/orders", json!({ "ops": ops })).await }
        };
        // a note and a document that is part of it
        let (code, v) = order(json!([
            {"op": "create", "ref": "w", "types": {"example:Note": {"title": "whole"}}},
            {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "part"}}},
            {"op": "link", "reference": "example:Doc.note", "from": "d", "to": "w"}]))
        .await;
        assert_eq!(code, 200, "{v}");
        let (w, d) = (v["created"]["w"].as_str().unwrap().to_string(), v["created"]["d"].as_str().unwrap().to_string());

        // changing the part alone: the note's hook gets the note with `part`, as the carrier
        let (code, v) = order(json!([{"op": "update", "id": d, "types": {"example:Doc": {"name": "part txreport"}}}])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        let p = &v["params"];
        assert_eq!(p["changed"], json!([{"id": w, "kinds": ["part"], "deleted": false, "by": admin}]), "{v}");
        assert_eq!((p["type"].as_str(), p["pages"].as_u64(), p["me"].as_str()), (Some("example:Note"), Some(1), Some(carrier.to_string().as_str())), "{v}");
        let (_, o) = e.get(&format!("/v1/objects/{d}")).await;
        let name = o["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Doc").map(|p| p["attributes"]["name"].clone());
        assert_eq!(name, Some(json!("part")), "the refused order left the part as it was: {o}");

        // linking a document as a part: the whole itself gets `part` (and `link`)
        let (code, v) = order(json!([{"op": "create", "ref": "d3", "types": {"example:Doc": {"name": "txreport linked"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let d3 = v["created"]["d3"].as_str().unwrap().to_string();
        let (code, v) = order(json!([{"op": "link", "reference": "example:Doc.note", "from": d3, "to": w}])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        assert_eq!(v["params"]["changed"], json!([{"id": w, "kinds": ["link", "part"], "deleted": false, "by": admin}]), "{v}");

        // `by`: the account that wrote, here the module's carrier acting for the caller
        let (code, v) = e.op("orderAsSystem", json!({"order": [{"op": "create", "types": {"example:Note": {"title": "by txreport"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        let changed = v["params"]["changed"].as_array().unwrap();
        assert_eq!(changed.len(), 1, "{v}");
        assert_eq!(changed[0]["by"], json!(carrier.to_string()), "the carrier wrote, not the caller: {v}");

        // the kinds of change of one object, each once; a refusal names them
        let (code, v) = order(json!([
            {"op": "create", "ref": "n", "types": {"example:Note": {"title": "new"}}},
            {"op": "update", "id": "n", "types": {"example:Note": {"title": "new txrefuse"}}},
            {"op": "update", "id": "n", "types": {"example:Note": {"author": "x"}}}]))
        .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_refused")), "{v}");
        assert_eq!(v["params"]["kinds"], json!(["create", "update"]), "{v}");

        // read-only
        let (code, v) = order(json!([{"op": "update", "id": w, "types": {"example:Note": {"title": "txwrite"}}}])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.read_only")), "{v}");

        // a long list comes in pages of 100
        let mut ops: Vec<Value> = (0..150).map(|i| json!({"op": "create", "types": {"example:Note": {"title": format!("bulk {i}")}}})).collect();
        ops.push(json!({"op": "create", "types": {"example:Note": {"title": "bulk txreport"}}}));
        let (code, v) = order(Value::Array(ops)).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        let len = v["params"]["changed"].as_array().unwrap().len();
        assert_eq!(v["params"]["pages"].as_u64(), Some(2), "{v}");
        assert!((1..=100).contains(&len), "a page holds at most 100 objects: {len}");

        // freezing (`on: freeze`): the document hook runs only for the freeze, on the frozen end state
        let (code, v) = order(json!([{"op": "create", "ref": "f", "types": {"example:Doc": {"name": "txreport frozen"}}}])).await;
        assert_eq!(code, 200, "the document hook asks only for freeze: {v}");
        let f = v["created"]["f"].as_str().unwrap().to_string();
        let (code, v) = order(json!([{"op": "freeze", "id": f}])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        assert_eq!(v["params"]["changed"], json!([{"id": f, "kinds": ["freeze"], "deleted": false, "by": admin}]), "{v}");
        assert_eq!(v["params"]["frozen"], json!(true), "the hook sees what the order froze: {v}");
        let (_, o) = e.get(&format!("/v1/objects/{f}")).await;
        assert_eq!(o["frozen"], json!(false), "refused: not frozen: {o}");

        // deleting the part: `part` at the whole, which is still there
        let (code, v) = order(json!([
            {"op": "update", "id": w, "types": {"example:Note": {"title": "whole txreport"}}},
            {"op": "delete", "id": d}]))
        .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        assert_eq!(v["params"]["changed"], json!([{"id": w, "kinds": ["part", "update"], "deleted": false, "by": admin}]), "{v}");

        // attaching another type to an object that carries example:Label runs the label's attach
        // hook, which may refuse; an object without the label is not concerned
        let (code, v) = order(json!([
            {"op": "create", "ref": "l", "types": {"example:Label": {"code": "attach-me"}}},
            {"op": "attach", "id": "l", "type": "example:Note", "values": {"title": "on a label"}}]))
        .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.refused")), "{v}");
        let (code, v) = order(json!([
            {"op": "create", "ref": "x", "types": {"example:Doc": {"name": "plain doc"}}},
            {"op": "attach", "id": "x", "type": "example:Note", "values": {"title": "on a doc"}}]))
        .await;
        assert_eq!(code, 200, "{v}");
    });
}

/// h) Deleting a whole with the right on its original type alone: the delete hooks of every type
/// it carries still run, those of a type attached later included (here one that refuses), and
/// the whole goes once no hook refuses.
#[test]
fn deleting_a_whole_by_its_original_type_runs_the_hooks_of_all_its_types() {
    use reqwest::Method;
    rt().block_on(async {
        let cat = catalog_variant("whole-hooks", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Label", "on": "delete", "phase": "before", "op": "refuse"}));
            ex["profiles"].as_array_mut().unwrap().push(json!({"name": "example:docEnder", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["read", "delete"], "types": ["example:Doc"], "room": "root"},
                {"sign": "+", "art": ["read"], "types": ["example:Label", "example:Note"], "room": "root"}]}));
        });
        let e = Env::with_catalog(&cat, &db_named("whole_hooks_test")).await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "l", "types": {"example:Doc": {"name": "labelled later"}}},
            {"op": "create", "ref": "n", "types": {"example:Doc": {"name": "noted later"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (l, n) = (v["created"]["l"].as_str().unwrap().to_string(), v["created"]["n"].as_str().unwrap().to_string());
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "attach", "id": l, "type": "example:Label", "values": {"code": "late"}},
            {"op": "attach", "id": n, "type": "example:Note", "values": {"title": "late note"}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (_, ender) = person(&e, &format!("de{}", rand_u128() % 100000), &["example:docEnder"]).await;
        let del = |id: &str| {
            let (e, ender, id) = (&e, ender.clone(), id.to_string());
            async move { call(e, Method::POST, &ender, "/v1/orders", Some(json!({"ops": [{"op": "delete", "id": id}]}))).await }
        };
        // the right on the document passes; the label's hook refuses
        let (code, v) = del(&l).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.refused")), "{v}");
        // the note's and the document's hooks let it go
        let (code, v) = del(&n).await;
        assert_eq!(code, 200, "{v}");
        let (code, _) = e.get(&format!("/v1/objects/{n}")).await;
        assert_eq!(code, 404);
    });
}

/// An object the caller cannot read does not exist for it, whatever rights the caller has on its
/// types: attach, detach and delete answer `object.not_found` as for an unknown id, before the
/// rights and before the state errors (`type.already_attached`, `type.not_attached`), also for a
/// frozen object, and no `before` hook of module code sees the operation. A caller who reads
/// the object gets the specific errors and the hooks run.
#[test]
fn unreadable_objects_tell_nothing_to_attach_detach_and_delete() {
    use reqwest::Method;
    rt().block_on(async {
        let cat = catalog_variant("unreadable", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            let hooks = ex["hooks"].as_array_mut().unwrap();
            hooks.push(json!({"type": "example:Label", "on": "attach", "phase": "before", "op": "refuse"}));
            hooks.push(json!({"type": "example:Label", "on": "delete", "phase": "before", "op": "refuse"}));
            let profiles = ex["profiles"].as_array_mut().unwrap();
            profiles.push(json!({"name": "example:blind", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["create", "delete"], "types": ["example:Note", "example:Doc", "example:Label"], "room": "root"}]}));
            profiles.push(json!({"name": "example:seer", "includes": [], "guardian": false, "rights": [
                {"sign": "+", "art": ["read", "write", "create", "delete"], "types": ["example:Note", "example:Doc", "example:Label"], "room": "root"}]}));
        });
        let e = Env::with_catalog(&cat, &db_named("unreadable_test")).await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
            {"op": "create", "ref": "n", "types": {"example:Note": {"title": "plain note"}}},
            {"op": "create", "ref": "nd", "types": {"example:Note": {"title": "note with doc"}, "example:Doc": {"name": "d"}}},
            {"op": "create", "ref": "f", "types": {"example:Doc": {"name": "frozen doc"}}},
            {"op": "create", "ref": "l", "types": {"example:Label": {"code": "guarded"}}},
            {"op": "freeze", "id": "f"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (n, nd, f, l) = (id("n"), id("nd"), id("f"), id("l"));
        let (_, blind) = person(&e, &format!("bl{}", rand_u128() % 100000), &["example:blind"]).await;
        let (_, seer) = person(&e, &format!("se{}", rand_u128() % 100000), &["example:seer"]).await;
        let order = |token: &str, op: Value| {
            let (e, token) = (&e, token.to_string());
            async move { call(e, Method::POST, &token, "/v1/orders", Some(json!({ "ops": [op] }))).await }
        };
        let unknown = uuid::Uuid::new_v4().to_string();
        let (code, v) = order(&blind, json!({"op": "attach", "id": unknown, "type": "example:Doc", "values": {"name": "x"}})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "an unknown id: {v}");

        let cases = [
            ("attach a new type", json!({"op": "attach", "id": n, "type": "example:Doc", "values": {"name": "x"}}), n.clone(), None),
            (
                "attach an attached type",
                json!({"op": "attach", "id": nd, "type": "example:Doc", "values": {"name": "x"}}),
                nd.clone(),
                Some((409, "type.already_attached")),
            ),
            ("detach an attached type", json!({"op": "detach", "id": nd, "type": "example:Doc"}), nd.clone(), None),
            ("detach a type not attached", json!({"op": "detach", "id": n, "type": "example:Doc"}), n.clone(), Some((400, "type.not_attached"))),
            // a reader may delete a frozen object as a whole: no state error to compare with
            ("delete a frozen object", json!({"op": "delete", "id": f}), f.clone(), None),
            (
                "attach with a refusing before hook",
                json!({"op": "attach", "id": l, "type": "example:Note", "values": {"title": "on a label"}}),
                l.clone(),
                Some((400, "example.refused")),
            ),
            ("delete with a refusing before hook", json!({"op": "delete", "id": l}), l.clone(), Some((400, "example.refused"))),
        ];
        for (what, op, target, seen) in cases {
            let (code, v) = order(&blind, op.clone()).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{what} without read: {v}");
            assert_eq!(v["params"]["id"].as_str(), Some(target.as_str()), "{what}: the answer for an unknown id: {v}");
            if let Some((c, err)) = seen {
                let (code, v) = order(&seer, op).await;
                assert_eq!((code, v["error_id"].as_str()), (c, Some(err)), "{what} as a reader: {v}");
            }
        }
        // nothing changed: the note has no document, the other keeps its, all are there
        let (_, o) = e.get(&format!("/v1/objects/{n}")).await;
        assert!(o["parts"].as_array().unwrap().iter().all(|p| p["type"] != "example:Doc"), "{o}");
        let (_, o) = e.get(&format!("/v1/objects/{nd}")).await;
        assert!(o["parts"].as_array().unwrap().iter().any(|p| p["type"] == "example:Doc"), "{o}");
        for x in [&f, &l] {
            let (code, o) = e.get(&format!("/v1/objects/{x}")).await;
            assert_eq!(code, 200, "{o}");
        }
        // a reader with the rights attaches and detaches as before
        let (code, v) = order(&seer, json!({"op": "attach", "id": n, "type": "example:Doc", "values": {"name": "by a reader"}})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = order(&seer, json!({"op": "detach", "id": n, "type": "example:Doc"})).await;
        assert_eq!(code, 200, "{v}");

        // a room the caller cannot read answers as an unknown room where something there is refused
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "r", "types": {"base:Room": {"name": "closed"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let r = v["created"]["r"].as_str().unwrap().to_string();
        for room in [&r, &unknown] {
            let (code, v) =
                order(&blind, json!({"op": "create", "room": room, "types": {"example:Template": {"purpose": "p", "title": "t"}}})).await;
            assert_eq!((code, v["error_id"].as_str(), v["params"]["room"].as_str()), (404, Some("room.unknown"), Some(room.as_str())), "create: {v}");
            let (code, v) = order(&seer, json!({"op": "place", "id": n, "room": room})).await;
            assert_eq!((code, v["error_id"].as_str(), v["params"]["room"].as_str()), (404, Some("room.unknown"), Some(room.as_str())), "place: {v}");
        }

        // types of a module no longer active: who could read them still cleans the object up,
        // nobody else learns of it
        let c = e.store.client().await.unwrap();
        c.execute("DELETE FROM module_active WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let (code, v) = order(&blind, json!({"op": "delete", "id": nd})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": nd}]})).await;
        assert_eq!(code, 200, "the administrator deletes an object of an inactive module: {v}");
    });
}

/// Transaction hooks of a long transaction run once, at its end, over what all its requests
/// changed: a request that would be refused as an order of its own goes through, the end gets the
/// object once with the kinds of all requests and may refuse the transaction (it is aborted).
#[test]
fn transaction_hooks_run_once_at_the_end_of_a_long_transaction() {
    rt().block_on(async {
        let cat = catalog_variant("txhooks-long", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "phase": "transaction", "op": "txCheck"}));
        });
        let e = Env::with_catalog(&cat, &db_url()).await;
        e.activate().await;
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"transaction": t, "ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "plain"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let n = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"transaction": t, "ops": [{"op": "update", "id": n, "types": {"example:Note": {"title": "late txreport"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "the hook waits for the end: {v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        let changed = v["params"]["changed"].as_array().unwrap();
        assert_eq!(changed.len(), 1, "{v}");
        assert_eq!((changed[0]["id"].as_str(), &changed[0]["kinds"]), (Some(n.as_str()), &json!(["create", "update"])), "{v}");
        let (_, st) = e.get(&format!("/v1/transactions/{t}")).await;
        assert_eq!((st["state"].as_str(), st["cause"].as_str()), (Some("aborted"), Some("rejected")), "{st}");
    });
}

/// A leave filter hook that deletes what points at a deleted object works at the end of a long
/// transaction as at the end of an order: the hook gets `deleted` and `old` (with the references),
/// its deletes run before the reference check, for an object that existed before the transaction
/// and for one an earlier request of it created; a dry run of the end answers the same.
#[test]
fn leave_hooks_release_references_at_the_end_of_a_long_transaction() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let family = |title: &str| {
            json!({"ops": [
                {"op": "create", "ref": "p", "types": {"example:Note": {"title": title, "status": "done"}}},
                {"op": "create", "ref": "c", "types": {"example:Note": {"title": format!("{title} child"), "status": "open"}}},
                {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"}]})
        };

        // an order: the leave hook deletes the child that points at the note
        let (code, v) = e.post("/v1/orders", family("cascade order")).await;
        assert_eq!(code, 200, "{v}");
        let (p, c) = (v["created"]["p"].as_str().unwrap().to_string(), v["created"]["c"].as_str().unwrap().to_string());
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": p}]})).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.get(&format!("/v1/objects/{c}")).await.0 != 200);

        // a note from before the transaction, deleted in its second request
        let (_, v) = e.post("/v1/orders", family("cascade tx")).await;
        let (p, c) = (v["created"]["p"].as_str().unwrap().to_string(), v["created"]["c"].as_str().unwrap().to_string());
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e
            .post("/v1/orders", json!({"transaction": t, "ops": [{"op": "create", "types": {"example:Note": {"title": "unrelated"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": [{"op": "delete", "id": p}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({"dry_run": true})).await;
        assert_eq!(code, 200, "a dry run ends as the end does: {v}");
        assert_eq!(e.get(&format!("/v1/objects/{c}")).await.0, 200, "a dry run keeps nothing");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.get(&format!("/v1/objects/{c}")).await.0 != 200);
        let notes = e.notes().await;
        assert!(notes.iter().any(|n| n.starts_with(&format!("old {p} cascade tx"))), "the hook got the state before: {notes:?}");

        // created by the first request, deleted by the second
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let mut created = family("cascade new");
        created["transaction"] = json!(t);
        let (code, v) = e.post("/v1/orders", created).await;
        assert_eq!(code, 200, "{v}");
        let (p, c) = (v["created"]["p"].as_str().unwrap().to_string(), v["created"]["c"].as_str().unwrap().to_string());
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": [{"op": "delete", "id": p}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({"dry_run": true})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.get(&format!("/v1/objects/{c}")).await.0 != 200);
        assert!(e.notes().await.iter().any(|n| n.starts_with(&format!("old {p} cascade new"))));
    });
}

/// An `after` hook of a delete reads the deleted object in the same order (`get` with its
/// `references`, `ends`), as the caller could read it just before, and unlinks the references
/// that point at it: the delete goes through. Over HTTP, and in a later order, the object is gone.
#[test]
fn after_delete_hooks_read_the_deleted_object_and_release_its_references() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "p", "types": {"example:Note": {"title": "release me"}}},
                    {"op": "create", "ref": "c1", "types": {"example:Note": {"title": "kid one"}}},
                    {"op": "create", "ref": "c2", "types": {"example:Note": {"title": "kid two"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": "c1", "to": "p"},
                    {"op": "link", "reference": "example:Note.parent", "from": "c2", "to": "p"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (p, c1) = (v["created"]["p"].as_str().unwrap().to_string(), v["created"]["c1"].as_str().unwrap().to_string());
        // a note without the hook's title keeps its children: they protect it
        let (_, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "q", "types": {"example:Note": {"title": "keep me"}}},
                    {"op": "create", "ref": "k", "types": {"example:Note": {"title": "kid"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": "k", "to": "q"}]}),
            )
            .await;
        let q = v["created"]["q"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": q}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("object.referenced")), "{v}");

        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": p}]})).await;
        assert_eq!(code, 200, "the hook read the note and unlinked its children: {v}");
        let (code, kid) = e.op("refs", json!({"id": c1})).await;
        assert_eq!(code, 200, "{kid}");
        assert!(kid["references"].get("parent").is_none(), "{kid}");
        // not over HTTP, and not in another order
        assert_eq!(e.get(&format!("/v1/objects/{p}")).await.0, 404);
        let (code, v) = e.op("refs", json!({"id": p})).await;
        assert_ne!(code, 200, "{v}");
        // updated and deleted in one order: the hook reads the state before the order, marked
        // `deleted` (it refuses otherwise)
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "create", "ref": "p", "types": {"example:Note": {"title": "release two"}}},
                    {"op": "create", "ref": "c", "types": {"example:Note": {"title": "kid three"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let p = v["created"]["p"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "update", "id": p, "types": {"example:Note": {"title": "release two, changed"}}},
                    {"op": "delete", "id": p}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.get(&format!("/v1/objects/{p}")).await.0, 404);
    });
}

/// In a long transaction, module code's `get` answers an object an earlier request of the
/// transaction created and a later one deleted with `object.not_found`, as for an object the same
/// order created: the after hook of the delete does not read it, so its children keep pointing at
/// it and the end is refused. A note from before the transaction is read and released.
#[test]
fn after_delete_hooks_do_not_read_what_the_transaction_created() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let family = |title: &str| {
            json!([
                {"op": "create", "ref": "p", "types": {"example:Note": {"title": title}}},
                {"op": "create", "ref": "c", "types": {"example:Note": {"title": format!("{title} kid")}}},
                {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"}])
        };
        // created by the first request, deleted by the second: not read, so not released
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": family("release new")})).await;
        assert_eq!(code, 200, "{v}");
        let p = v["created"]["p"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": [{"op": "delete", "id": p}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!(code, 409, "the child still points at the note: {v}");

        // from before the transaction: read in the request that deletes it, and released
        let (code, v) = e.post("/v1/orders", json!({"ops": family("release old")})).await;
        assert_eq!(code, 200, "{v}");
        let (p, c) = (v["created"]["p"].as_str().unwrap().to_string(), v["created"]["c"].as_str().unwrap().to_string());
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": [{"op": "delete", "id": p}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (code, kid) = e.op("refs", json!({"id": c})).await;
        assert_eq!(code, 200, "{kid}");
        assert!(kid["references"].get("parent").is_none(), "{kid}");
    });
}

/// Module code of a module that names no `minKernel` (or one before 0.13.0-beta.2) reads an
/// object its order deleted as before that release: `object.not_found`. The example's `after`
/// hook then finds no children to release, and the delete is refused for them.
#[test]
fn modules_without_a_recent_min_kernel_do_not_read_what_their_order_deleted() {
    rt().block_on(async {
        for (tag, min) in [("min-kernel-none", None), ("min-kernel-old", Some("0.13.0-beta.1"))] {
            let cat = catalog_variant(tag, |cat| {
                let m = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
                match min {
                    Some(v) => m["minKernel"] = json!(v),
                    None => {
                        m.as_object_mut().unwrap().remove("minKernel");
                    }
                }
            });
            let e = Env::with_catalog(&cat, &db_url()).await;
            e.activate().await;
            let (code, v) = e
                .post(
                    "/v1/orders",
                    json!({"ops": [
                        {"op": "create", "ref": "p", "types": {"example:Note": {"title": "release me"}}},
                        {"op": "create", "ref": "c", "types": {"example:Note": {"title": "kid"}}},
                        {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"}]}),
                )
                .await;
            assert_eq!(code, 200, "{v}");
            let p = v["created"]["p"].as_str().unwrap().to_string();
            let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": p}]})).await;
            assert_eq!((code, v["error_id"].as_str()), (409, Some("object.referenced")), "{tag}: the hook read nothing: {v}");
        }
    });
}

/// The example component built against WIT `i3cm:module@0.13.0` (once per test run), copied out
/// of the target directory.
fn v13_component() -> &'static PathBuf {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let ex = root().join("examples/example-module");
        // the same target directory as the 0.13.0 build of tests/agents.rs: one build serves
        // both test binaries (cargo locks the directory while one of them builds)
        let target = ex.join("ops/target/v13");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v13", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component against 0.13.0 failed");
        let wasm = target.join("wasm32-wasip2/release/i3cm_example_module.wasm");
        let bytes = std::fs::read(&wasm).unwrap();
        assert!(bytes.windows(b"i3cm:module/host@0.13.0".len()).any(|w| w == b"i3cm:module/host@0.13.0"), "built against 0.13.0");
        let copy = std::env::temp_dir().join(format!("i3cm-v13-{}.wasm", std::process::id()));
        std::fs::write(&copy, &bytes).unwrap();
        copy
    })
}

/// An environment running the example component built against 0.13.0, activated.
async fn v13_env() -> Env {
    let (cat, _) = example().clone();
    let dir = std::env::temp_dir().join(format!("i3cm-v13-mods-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(v13_component(), dir.join("example.wasm")).unwrap();
    let e = Env::with_dir(&cat, &db_url(), &dir).await;
    e.activate().await;
    e
}

impl Env {
    /// One action of the example operation `tx` (0.13.0).
    async fn tx(&self, args: Value) -> (u16, Value) {
        self.op("tx", args).await
    }

    /// A note written by the administrator in the room `example`; its id.
    async fn note_in_room(&self, title: &str, more: Value) -> String {
        let (_, rooms) = self.get("/v1/rooms").await;
        let mut types = json!({"example:Note": {"title": title}});
        if let Value::Object(m) = more {
            types.as_object_mut().unwrap().extend(m);
        }
        let (code, v) =
            self.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "room": rooms["example"], "types": types}]})).await;
        assert_eq!(code, 200, "{v}");
        v["created"]["n"].as_str().unwrap().to_string()
    }

    async fn sql_tenant(&self, q: &str) {
        self.store.client().await.unwrap().execute(q, &[&self.tenant]).await.unwrap();
    }
}

/// Module code keeps an explicit transaction open across calls (0.13.0): it opens one, writes in
/// two separate calls, and only the end makes the writes visible; a rollback throws them away.
/// The transaction belongs to the module and the handle's account: the person does not see it
/// through the routes, the module lists it.
#[test]
fn module_code_keeps_a_transaction_open_across_calls() {
    rt().block_on(async {
        let e = v13_env().await;
        let (code, t) = e.tx(json!({"action": "begin", "request": {"ttl": 600}})).await;
        assert_eq!((code, t["state"].as_str(), t["module"].as_str()), (200, Some("open"), Some("example")), "{t}");
        let id = t["id"].as_str().unwrap().to_string();
        for title in ["tx-a", "tx-b"] {
            let (code, v) = e.tx(json!({"action": "write", "transaction": id, "title": title})).await;
            assert_eq!(code, 200, "{v}");
            assert!(v["n"].is_string() && v["conflicts"] == json!([]), "{v}");
        }
        let notes = e.notes().await;
        assert!(!notes.iter().any(|n| n.starts_with("tx-")), "pending until the end: {notes:?}");
        let (code, v) = e.tx(json!({"action": "list", "request": {"state": "open"}})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["items"][0]["id"].as_str(), Some(id.as_str()), "{v}");
        assert_eq!(v["items"][0]["objects"], 2, "{v}");
        // the routes do not reach the module's transaction for the person, but show it to an
        // administrator (as every transaction of the tenant)
        let (_, tok) = person(&e, &format!("tx-{}", uuid::Uuid::new_v4().simple()), &["example:writer"]).await;
        let (code, v) = call(&e, reqwest::Method::POST, &tok, "/v1/modules/example/ops/tx", Some(json!({"action": "begin"}))).await;
        assert_eq!(code, 200, "{v}");
        let own = v["id"].as_str().unwrap().to_string();
        let (code, v) = call(&e, reqwest::Method::GET, &tok, &format!("/v1/transactions/{own}"), None).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("tx.not_found")), "{v}");
        let (code, v) = e.get(&format!("/v1/transactions/{id}")).await;
        assert_eq!((code, v["module"].as_str()), (200, Some("example")), "{v}");
        let (code, v) = e.tx(json!({"action": "end", "transaction": id, "request": {"dry_run": true}})).await;
        assert_eq!((code, v["dry_run"].as_bool()), (200, Some(true)), "{v}");
        assert!(!e.notes().await.iter().any(|n| n.starts_with("tx-")));
        let (code, v) = e.tx(json!({"action": "end", "transaction": id})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&"tx-a".to_string()) && notes.contains(&"tx-b".to_string()), "{notes:?}");
        let (code, v) = e.tx(json!({"action": "write", "transaction": id, "title": "tx-late"})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("tx.not_open")), "{v}");
        // a rollback throws the work away
        let (_, t) = e.tx(json!({"action": "begin"})).await;
        let id = t["id"].as_str().unwrap().to_string();
        let (code, v) = e.tx(json!({"action": "write", "transaction": id, "title": "tx-gone"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.tx(json!({"action": "rollback", "transaction": id})).await;
        assert_eq!((code, v["state"].as_str()), (200, Some("rolledBack")), "{v}");
        assert!(!e.notes().await.contains(&"tx-gone".to_string()));
        // malformed requests
        let (code, v) = e.tx(json!({"action": "begin", "request": [1]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("tx.bad_request")), "{v}");
        let (code, v) = e.tx(json!({"action": "write", "transaction": "nope", "title": "x"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("tx.bad_id")), "{v}");
    });
}

/// The open transactions of an account count together, whichever module or client opened them:
/// the person's own and those module code opens on the person's handle; the module's carrier has
/// a count of its own. Module code as the carrier sees only the carrier's transactions.
#[test]
fn module_transactions_count_per_account() {
    rt().block_on(async {
        let e = v13_env().await;
        e.sql_tenant("UPDATE tenant SET tx_open_max = 2 WHERE id=$1").await;
        let (code, v) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.tx(json!({"action": "begin"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.tx(json!({"action": "begin"})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("tx.too_many")), "{v}");
        for _ in 0..2 {
            let (code, v) = e.tx(json!({"action": "begin", "carrier": true})).await;
            assert_eq!(code, 200, "{v}");
        }
        let (code, v) = e.tx(json!({"action": "begin", "carrier": true})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("tx.too_many")), "{v}");
        let (code, v) = e.tx(json!({"action": "list", "carrier": true})).await;
        assert_eq!((code, v["items"].as_array().map(Vec::len)), (200, Some(2)), "{v}");
        let (code, v) = e.tx(json!({"action": "list"})).await;
        assert_eq!((code, v["items"].as_array().map(Vec::len)), (200, Some(1)), "only the module's own: {v}");
    });
}

/// A module operation called by route with `?transaction=` runs as a request of the caller's
/// transaction: what module code writes there, with the id named or not, stays pending until the
/// caller ends it. An operation that fails inside it aborts the transaction.
#[test]
fn module_operation_joins_the_callers_transaction() {
    rt().block_on(async {
        let e = v13_env().await;
        let (_, t) = e.post("/v1/transactions", json!({})).await;
        let id = t["id"].as_str().unwrap().to_string();
        let (code, v) =
            e.post(&format!("/v1/modules/example/ops/tx?transaction={id}"), json!({"action": "here", "title": "route-a"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .post(&format!("/v1/modules/example/ops/tx?transaction={id}"), json!({"action": "here", "title": "route-b", "transaction": id}))
            .await;
        assert_eq!(code, 200, "{v}");
        // the transaction the operation runs in is not ended from inside it
        let (code, v) = e.post(&format!("/v1/modules/example/ops/tx?transaction={id}"), json!({"action": "end", "transaction": id})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("tx.in_use")), "{v}");
        let (_, info) = e.get(&format!("/v1/transactions/{id}")).await;
        assert_eq!(info["state"], "aborted", "a failed operation inside the transaction aborts it: {info}");
        assert!(!e.notes().await.iter().any(|n| n.starts_with("route-")));
        // again, ended by the caller
        let (_, t) = e.post("/v1/transactions", json!({})).await;
        let id = t["id"].as_str().unwrap().to_string();
        for title in ["route-c", "route-d"] {
            let (code, v) =
                e.post(&format!("/v1/modules/example/ops/tx?transaction={id}"), json!({"action": "here", "title": title})).await;
            assert_eq!(code, 200, "{v}");
        }
        assert!(!e.notes().await.iter().any(|n| n.starts_with("route-")));
        let (code, v) = e.post(&format!("/v1/transactions/{id}/end"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&"route-c".to_string()) && notes.contains(&"route-d".to_string()), "{notes:?}");
        // someone else's or an unknown transaction
        let (code, v) = e
            .post(&format!("/v1/modules/example/ops/tx?transaction={}", uuid::Uuid::new_v4()), json!({"action": "here", "title": "x"}))
            .await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("tx.not_found")), "{v}");
    });
}

/// `expectVersions` of `order` in module code that runs inside the caller's transaction
/// (`?transaction=`) join the transaction's expected versions: not checked when the order runs,
/// but at the end against the valid versions, the first one per object counting. An object
/// another order changed meanwhile refuses the end, and the transaction is rolled back.
#[test]
fn module_orders_in_the_callers_transaction_expect_versions_at_its_end() {
    rt().block_on(async {
        let e = v13_env().await;
        let w = e.note_in_room("exp-write", json!({})).await;
        let r = e.note_in_room("exp-read", json!({})).await;
        let version = |id: String| {
            let e = &e;
            async move { e.get(&format!("/v1/objects/{id}")).await.1["_version"].as_i64().unwrap() }
        };
        let upd = |t: &str| json!([{"op": "update", "id": w, "types": {"example:Note": {"title": t}}}]);
        let in_tx = |t: String, title: &str, expect: Value| {
            let e = &e;
            let body = json!({"order": {"ops": upd(title), "expectVersions": expect}});
            async move { e.post(&format!("/v1/modules/example/ops/orderRaw?transaction={t}"), body).await }
        };
        // the current version: the end commits
        let (_, t) = e.post("/v1/transactions", json!({})).await;
        let id = t["id"].as_str().unwrap().to_string();
        let (code, v) = in_tx(id.clone(), "exp-1", json!({r.clone(): version(r.clone()).await})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{id}/end"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.notes().await.contains(&"exp-1".to_string()));

        // another order changes the object the transaction expects; a current version given later
        // for the same object does not replace the first
        let (_, t) = e.post("/v1/transactions", json!({})).await;
        let id = t["id"].as_str().unwrap().to_string();
        let (code, v) = in_tx(id.clone(), "exp-2", json!({r.clone(): version(r.clone()).await})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": r, "types": {"example:Note": {"title": "exp-changed"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = in_tx(id.clone(), "exp-3", json!({r.clone(): version(r.clone()).await})).await;
        assert_eq!(code, 200, "not checked when the order runs: {v}");
        let (code, v) = e.post(&format!("/v1/transactions/{id}/end"), json!({})).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["id"].as_str()), (409, Some("version.changed"), Some(r.as_str())), "{v}");
        let (_, info) = e.get(&format!("/v1/transactions/{id}")).await;
        assert_eq!(info["state"], "aborted", "{info}");
        let notes = e.notes().await;
        assert!(notes.contains(&"exp-1".to_string()) && !notes.iter().any(|n| n == "exp-2" || n == "exp-3"), "{notes:?}");
    });
}

/// A transaction is a unit of its own: module code that loops over three objects with one
/// transaction each catches the failed end of the second (a stale expected version) and goes on;
/// the first and the third are committed and the operation succeeds.
#[test]
fn module_code_catches_a_failed_transaction_and_goes_on() {
    rt().block_on(async {
        let e = v13_env().await;
        let mut items = vec![];
        for (i, title) in ["each-1", "each-2", "each-3"].iter().enumerate() {
            let id = e.note_in_room(title, json!({})).await;
            let (_, o) = e.get(&format!("/v1/objects/{id}")).await;
            let ver = o["_version"].as_i64().unwrap();
            items.push(json!({"id": id, "title": format!("{title}-done"), "expect": if i == 1 { ver - 1 } else { ver }}));
        }
        let (code, v) = e.tx(json!({"action": "loop", "items": items})).await;
        assert_eq!(code, 200, "{v}");
        let ok: Vec<bool> = v["results"].as_array().unwrap().iter().map(|r| r["ok"].as_bool().unwrap()).collect();
        assert_eq!(ok, vec![true, false, true], "{v}");
        assert!(v["results"][1]["error"].is_string(), "{v}");
        let notes = e.notes().await;
        for t in ["each-1-done", "each-2", "each-3-done"] {
            assert!(notes.contains(&t.to_string()), "{t}: {notes:?}");
        }
        assert!(!notes.contains(&"each-2-done".to_string()), "{notes:?}");
    });
}

/// Module code reports failed processing work with `fail` (0.13.0) as the carrier, which has
/// `write` on the processing type: counted in a transaction of its own, the failure type
/// attached at the limit. An object the open order wrote is refused. A module profile names the
/// generated failure type like any other type, at the room `root`.
#[test]
fn module_code_reports_failed_work() {
    rt().block_on(async {
        let e = v13_env().await;
        let id = e.note_in_room("review-me", json!({"example:Review": {}})).await;
        let req = json!({"type": "example:Review", "message": "the reviewer gave up"});
        let (code, v) = e.tx(json!({"action": "fail", "carrier": true, "id": id, "request": req})).await;
        assert_eq!((code, v["attempts"].as_i64(), v["failed"].as_bool()), (200, Some(1), Some(false)), "{v}");
        let (code, v) = e.tx(json!({"action": "fail", "carrier": true, "id": id, "request": {"type": "example:Review", "message": "again", "final": true}})).await;
        assert_eq!((code, v["failed"].as_bool(), v["failureType"].as_str()), (200, Some(true), Some("example:ReviewFailure")), "{v}");
        let (code, v) = e.tx(json!({"action": "orderThenFail", "carrier": true, "title": "fresh", "request": req})).await;
        assert_eq!(code, 200, "{v}");
        let err: Value = serde_json::from_str(v["error"].as_str().unwrap()).unwrap();
        assert_eq!(err["error_id"], "failure.written_in_order", "{v}");
        // the profile with the generated failure type: its holder lists the failure
        let (_, tok) = person(&e, &format!("f-{}", uuid::Uuid::new_v4().simple()), &["example:failures"]).await;
        let (code, v) = call(&e, reqwest::Method::GET, &tok, "/v1/failures", None).await;
        assert_eq!(code, 200, "{v}");
        assert!(v["failures"].as_array().unwrap().iter().any(|f| f["object"] == json!(id) || f["id"] == json!(id)), "{v}");
    });
}

/// `may-with` with `exceptOwn` (0.13.0): a person who may write a foreign object (`hr:Employee`)
/// but holds no right on the module's facet on it (`example:Badge`) may change it as far as the
/// module asks; plain `may` says no. An object of the module's own types alone gives false; the
/// option is refused for other arts and for one type.
#[test]
fn may_with_except_own_leaves_the_modules_own_types_out() {
    rt().block_on(async {
        let cat = catalog_variant("except-own", |cat| {
            let ty = |name: &str, requires: Value| {
                let (ns, local) = name.split_once(':').unwrap();
                json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
                    "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
                    "requires": {"mode": "any", "types": requires}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
            };
            let types = cat["types"].as_array_mut().unwrap();
            types.push(ty("hr:Employee", json!([])));
            types.push(ty("example:Badge", json!(["hr:Employee"])));
            cat["modules"].as_array_mut().unwrap().push(json!({"name": "hr", "requires": ["base"], "rooms": [], "i18n": {}, "aspects": [],
                "operations": [], "hooks": [], "schedules": [], "carriers": [], "filters": [], "mandatory": true, "developmentOnly": false,
                "profiles": [{"name": "hr:clerk", "includes": [], "guardian": false, "rights": [
                    {"sign": "+", "art": ["read", "write", "delete"], "types": ["hr:Employee"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["example:Badge", "example:Note"], "room": "root"}]}]}));
        });
        let dir = std::env::temp_dir().join(format!("i3cm-v13-mods-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(v13_component(), dir.join("example.wasm")).unwrap();
        let e = Env::with_dir(&cat, &db_url(), &dir).await;
        e.activate().await;
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "a", "types": {"hr:Employee": {"title": "a"}, "example:Badge": {"title": "b"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let emp = v["created"]["a"].as_str().unwrap().to_string();
        let note = e.note_in_room("own only", json!({})).await;
        let (_, tok) = person(&e, &format!("clerk-{}", uuid::Uuid::new_v4().simple()), &["hr:clerk"]).await;
        let ask = |id: &str, art: &str, options: Value| {
            let (e, tok) = (&e, tok.clone());
            let body = json!({"action": "may", "id": id, "art": art, "options": options});
            async move { call(e, reqwest::Method::POST, &tok, "/v1/modules/example/ops/tx", Some(body)).await }
        };
        let (code, v) = ask(&emp, "write", json!({"exceptOwn": true})).await;
        assert_eq!((code, v["may"].as_bool(), v["mayWith"].as_bool()), (200, Some(false), Some(true)), "{v}");
        let (code, v) = ask(&emp, "delete", json!({"exceptOwn": true})).await;
        assert_eq!((code, v["mayWith"].as_bool()), (200, Some(true)), "{v}");
        let (code, v) = ask(&emp, "write", json!({})).await;
        assert_eq!((code, v["mayWith"].as_bool()), (200, Some(false)), "without the option as may: {v}");
        // nothing but the module's own types: no other type to ask for
        let (code, v) = ask(&note, "write", json!({"exceptOwn": true})).await;
        assert_eq!((code, v["mayWith"].as_bool()), (200, Some(false)), "{v}");
        let (code, v) = ask(&emp, "read", json!({"exceptOwn": true})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.bad_art")), "{v}");
        let (code, v) = ask(&emp, "write@hr:Employee", json!({"exceptOwn": true})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.bad_art")), "{v}");
        let (code, v) = ask(&emp, "write", json!({"exceptOwn": "yes"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.bad_may_options")), "{v}");
    });
}

/// `transaction-lock` (0.13.0) holds an object for module code's transaction until it ends:
/// others are refused (`lock.held`), the transaction itself writes it, a rollback ends the lock.
#[test]
fn module_code_locks_objects_for_its_transaction() {
    rt().block_on(async {
        let e = v13_env().await;
        let id = e.note_in_room("held", json!({})).await;
        let (_, t) = e.tx(json!({"action": "begin"})).await;
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e.tx(json!({"action": "lock", "transaction": t, "request": {"objects": [id]}})).await;
        assert_eq!((code, v["mode"].as_str()), (200, Some("write")), "{v}");
        assert!(v["lock"].as_str().unwrap().starts_with("tx_"), "{v}");
        let update = |title: &str| json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"title": title}}}]});
        let (code, v) = e.post("/v1/orders", update("other")).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("lock.held")), "{v}");
        let (code, v) = e.tx(json!({"action": "write", "transaction": t, "id": id, "title": "mine"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.tx(json!({"action": "lock", "transaction": t, "request": {"filter": "@example:open"}})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("tx.unsupported")), "{v}");
        let (code, v) = e.tx(json!({"action": "rollback", "transaction": t})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", update("other")).await;
        assert_eq!(code, 200, "the lock ended with the transaction: {v}");
    });
}

/// A run that ended a transaction and then runs into the order's deadline fails as before
/// (`module.timeout`, its own order rolled back), the ended transaction stays committed, and the
/// one it left open stays open for the next run, which rolls it back.
#[test]
fn ended_transactions_outlive_a_run_that_times_out() {
    rt().block_on(async {
        let e = v13_env().await;
        let (code, v) = e.tx(json!({"action": "endThenSpin", "title": "spun"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.timeout")), "{v}");
        let notes = e.notes().await;
        assert!(notes.contains(&"spun".to_string()), "{notes:?}");
        assert!(!notes.contains(&"spun-open".to_string()) && !notes.contains(&"spun-order".to_string()), "{notes:?}");
        let (code, v) = e.tx(json!({"action": "list", "request": {"state": "open"}})).await;
        assert_eq!((code, v["items"].as_array().map(Vec::len)), (200, Some(1)), "{v}");
        let open = v["items"][0]["id"].as_str().unwrap().to_string();
        let (code, v) = e.tx(json!({"action": "rollback", "transaction": open})).await;
        assert_eq!((code, v["state"].as_str()), (200, Some("rolledBack")), "{v}");
    });
}

/// A statement of a request of an explicit transaction from module code (its own database
/// transaction beside the order) ends with the deadline of that code too: a write waiting for a
/// row lock someone else holds is cancelled as `module.timeout` at the deadline, not after the
/// lock wait of 5 s such requests have, and the transaction is aborted.
#[test]
fn a_statement_of_a_transaction_from_module_code_ends_with_its_deadline() {
    rt().block_on(async {
        let e = v13_env().await;
        let id = e.note_in_room("locked-tx", json!({})).await;
        let (code, t) = e.tx(json!({"action": "begin", "request": {"ttl": 600}})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (h, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        h.batch_execute("BEGIN").await.unwrap();
        let oid: uuid::Uuid = id.parse().unwrap();
        h.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&e.tenant, &oid]).await.unwrap();
        e.rt.set_order_timeout(std::time::Duration::from_millis(500));
        let started = std::time::Instant::now();
        let (code, v) = e.tx(json!({"action": "write", "transaction": t, "id": id, "title": "waits"})).await;
        let took = started.elapsed();
        h.batch_execute("ROLLBACK").await.unwrap();
        e.rt.set_order_timeout(std::time::Duration::from_secs(10));
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.timeout")), "after {took:?}: {v}");
        assert!(took < std::time::Duration::from_secs(3), "cancelled at the deadline, not after the lock wait: {took:?}");
        // the clean-up after the cancelled request is not bound by the deadline that passed
        let (code, v) = e.get(&format!("/v1/transactions/{t}")).await;
        assert_eq!((code, v["state"].as_str()), (200, Some("aborted")), "{v}");
    });
}

/// `end-transaction` called by module code is the kernel's own work: not bound by that code's
/// deadline. An end that waits for a row lock past the deadline of the code that called it still
/// gets the lock when it comes free (within the lock wait) and commits the transaction; only the
/// code itself runs into its deadline afterwards.
#[test]
fn an_end_from_module_code_is_not_bound_by_its_deadline() {
    rt().block_on(async {
        let e = v13_env().await;
        let id = e.note_in_room("end-locked", json!({})).await;
        let (code, t) = e.tx(json!({"action": "begin", "request": {"ttl": 600}})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e.tx(json!({"action": "write", "transaction": t, "id": id, "title": "ended late"})).await;
        assert_eq!(code, 200, "{v}");
        let (h, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        h.batch_execute("BEGIN").await.unwrap();
        let oid: uuid::Uuid = id.parse().unwrap();
        h.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&e.tenant, &oid]).await.unwrap();
        let release = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            h.batch_execute("ROLLBACK").await.unwrap();
        });
        e.rt.set_order_timeout(std::time::Duration::from_millis(500));
        let (code, v) = e.tx(json!({"action": "end", "transaction": t})).await;
        e.rt.set_order_timeout(std::time::Duration::from_secs(10));
        release.await.unwrap();
        // the answer is the code's own (it may have run into its deadline after the end returned)
        assert!(code == 200 || v["error_id"] == "module.timeout", "{code} {v}");
        let (code, v) = e.get(&format!("/v1/transactions/{t}")).await;
        assert_eq!((code, v["state"].as_str()), (200, Some("committed")), "{v}");
        assert!(e.notes().await.contains(&"ended late".to_string()));
    });
}

/// After a failed `order` module code may still read and answer with an error of its own: that
/// error goes out (the order is discarded all the same). Only an error with the id of the failed
/// order goes out as the kernel's, with the kernel's status.
#[test]
fn module_error_after_a_failed_order() {
    rt().block_on(async {
        let e = v13_env().await;
        let id = e.note_in_room("readable", json!({})).await;
        let bad = json!([{"op": "update", "id": uuid::Uuid::new_v4().to_string(), "types": {"example:Note": {"title": "x"}}}]);
        let (kcode, kv) = e.post("/v1/orders", json!({"ops": bad})).await;
        assert_ne!(kcode, 200, "{kv}");
        let (code, v) = e.tx(json!({"action": "ownError", "order": bad, "read": id})).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["read"].as_bool()), (422, Some("example.own"), Some(true)), "{v}");
        let (code, v) = e.tx(json!({"action": "ownError", "order": bad, "read": id, "same": true})).await;
        assert_eq!((code, v["error_id"].as_str()), (kcode, kv["error_id"].as_str()), "{v} {kv}");
    });
}

/// The end of a large transaction: applying it is the kernel's work and does not count against
/// the deadline of module code; each hook of the end gets the whole deadline from its own start.
/// With a deadline far below the time the end needs, the transaction hook still runs and the end
/// succeeds.
#[test]
fn applying_a_large_transaction_leaves_the_hooks_their_deadline() {
    rt().block_on(async {
        let cat = catalog_variant("txhooks-large", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Template", "phase": "transaction", "op": "greet"}));
        });
        let e = Env::with_catalog(&cat, &db_url()).await;
        e.activate().await;
        let deadline = std::time::Duration::from_millis(300);
        e.rt.set_order_timeout(deadline);
        let (_, t) = e.post("/v1/transactions", json!({"ttl": 1800})).await;
        let t = t["id"].as_str().unwrap().to_string();
        for batch in 0..4 {
            let ops: Vec<Value> = (0..200)
                .map(|i| json!({"op": "create", "types": {"example:Template": {"purpose": format!("big-{batch}-{i}"), "title": "t"}}}))
                .collect();
            let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": ops})).await;
            assert_eq!(code, 200, "{v}");
        }
        let started = std::time::Instant::now();
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        let took = started.elapsed();
        assert_eq!(code, 200, "the end took {took:?} with a deadline of {deadline:?}: {v}");
        let (_, st) = e.get(&format!("/v1/transactions/{t}")).await;
        assert_eq!(st["state"], "committed", "{st}");
        eprintln!("end of 800 objects: {took:?} (module deadline {deadline:?})");
    });
}

/// A hook that runs into the deadline is reported as `module.timeout` (400), as an operation is,
/// not as a trap.
#[test]
fn a_hook_past_the_deadline_is_a_timeout() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        e.rt.set_order_timeout(std::time::Duration::from_millis(500));
        let id = e.note_in_room("calm", json!({})).await;
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"title": "spin hook"}}}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.timeout")), "{v}");
        assert_eq!(v["params"]["hook"].as_str(), Some("example:onUpdate"), "{v}");
    });
}

/// A statement module code makes the database run ends with the deadline of that code: a write
/// waiting for a row lock someone else holds is cancelled as `module.timeout` (400) when the
/// deadline passes, not after the lock wait of 5 s, and the kernel's own work afterwards is not
/// bounded by it.
#[test]
fn a_statement_of_module_code_ends_with_its_deadline() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let id = e.note_in_room("locked", json!({})).await;
        let (h, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        h.batch_execute("BEGIN").await.unwrap();
        let oid: uuid::Uuid = id.parse().unwrap();
        h.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&e.tenant, &oid]).await.unwrap();
        e.rt.set_order_timeout(std::time::Duration::from_millis(500));
        let started = std::time::Instant::now();
        let (code, v) =
            e.op("orderRaw", json!({"order": {"ops": [{"op": "update", "id": id, "types": {"example:Note": {"title": "waits"}}}]}})).await;
        let took = started.elapsed();
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.timeout")), "after {took:?}: {v}");
        assert!(took < std::time::Duration::from_secs(3), "cancelled at the deadline, not after the lock wait: {took:?}");
        h.batch_execute("ROLLBACK").await.unwrap();
        // the order left nothing behind, and the kernel's next order is not bounded
        e.rt.set_order_timeout(std::time::Duration::from_secs(10));
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": id, "types": {"example:Note": {"title": "after"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) =
            e.op("orderRaw", json!({"order": {"ops": [{"op": "update", "id": id, "types": {"example:Note": {"title": "again"}}}]}})).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// A request of a transaction from module code that would use an object the open order wrote is
/// refused (`tx.written_in_order`, 409) instead of waiting for that order's row lock; the module
/// catches the error and its order goes on.
#[test]
fn module_transactions_leave_objects_of_the_open_order_alone() {
    rt().block_on(async {
        let e = v13_env().await;
        let id = e.note_in_room("calm", json!({})).await;
        let (code, t) = e.tx(json!({"action": "begin", "carrier": true})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e.tx(json!({"action": "writeThenUse", "carrier": true, "transaction": t, "id": id, "title": "outer"})).await;
        assert_eq!(code, 200, "{v}");
        for k in ["order", "lock"] {
            let err: Value = serde_json::from_str(v[k].as_str().unwrap_or_else(|| panic!("{k}: {v}"))).unwrap();
            assert_eq!((err["error_id"].as_str(), err["status"].as_u64()), (Some("tx.written_in_order"), Some(409)), "{k}: {v}");
        }
        let (_, n) = e.get(&format!("/v1/objects/{id}")).await;
        assert!(n.to_string().contains("\"outer\"") && !n.to_string().contains("outer-tx"), "the open order committed: {n}");
        let (_, st) = e.tx(json!({"action": "list", "carrier": true})).await;
        assert!(st["items"].as_array().unwrap().iter().any(|x| x["id"] == json!(t) && x["state"] == "open"), "{st}");
    });
}

/// Collects log output of a test.
struct LogSink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogSink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The example module's code with every import of the kernel's interfaces renamed to a WIT
/// version no kernel offers (`i3cm:module/host@9.x`), byte for byte as long as the original:
/// a component built against interfaces this kernel does not have.
fn misfit_code(wasm: &[u8]) -> Vec<u8> {
    let (from, to) = (b"i3cm:module/host@0.".as_slice(), b"i3cm:module/host@9.".as_slice());
    let mut out = wasm.to_vec();
    let mut n = 0;
    let mut i = 0;
    while i + from.len() <= out.len() {
        if &out[i..i + from.len()] == from {
            out[i..i + from.len()].copy_from_slice(to);
            n += 1;
            i += from.len();
        } else {
            i += 1;
        }
    }
    assert!(n > 0, "the example code imports i3cm:module/host");
    out
}

/// Module code that does not link against the kernel's interfaces: the installer refuses it with
/// `module.code_mismatch` (naming the import) and changes nothing; such code already in the
/// modules directory leaves only its module out at the start (with its `loadError`, and the
/// modules that require it), the kernel and the tenants that activated it start, its operations
/// are off; a mandatory module with such code still stops the start; installing a fitting
/// version and restarting brings it back.
#[test]
fn module_code_that_does_not_fit_the_kernel_is_refused_at_install_and_left_out_at_start() {
    use i3cm_server::install::{Trust, install_with, verify_with};
    rt().block_on(async {
        let (_, _) = example();
        let db = db_named("misfit_test");
        let work = std::env::temp_dir().join(format!("i3cm-misfit-test-{}", uuid::Uuid::new_v4()));
        let (pkg, key) = example_package(&work, "0.9.0");
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let base = i3cm_server::default_catalog();
        let prod = Trust { keys: vec![key], bound: vec![], allow_unsigned: false };
        let dev = Trust { allow_unsigned: true, ..Default::default() };
        install_with(&db, &base, &mods, &pkg, &prod).await.unwrap();
        let good = std::fs::read(mods.join("example.wasm")).unwrap();
        let part = std::fs::read(mods.join("example.json")).unwrap();
        let files = verify_with(&std::fs::read(&pkg).unwrap(), None, &dev).unwrap().0;
        assert_eq!(files["module.wasm"], good);
        let bad_code = misfit_code(&good);
        // refused at install, nothing changes (database, files, kept package)
        let bad = work.join("dist/example-0.9.1.tar.gz");
        std::fs::write(&bad, repack_with(&std::fs::read(&pkg).unwrap(), "module.wasm", &bad_code)).unwrap();
        let kept = std::fs::read(mods.join(".packages/example.tar.gz")).unwrap();
        let e = format!("{:#}", install_with(&db, &base, &mods, &bad, &dev).await.unwrap_err());
        assert!(e.starts_with("module.code_mismatch:") && e.contains("i3cm:module/host@9."), "{e}");
        let (c, conn) = tokio_postgres::connect(&db, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        let v: String = c.query_one("SELECT version FROM module_install WHERE name='example'", &[]).await.unwrap().get(0);
        assert_eq!(v, "0.9.0", "the installed version stays");
        assert_eq!(std::fs::read(mods.join("example.wasm")).unwrap(), good, "the code stays");
        assert_eq!(std::fs::read(mods.join("example.json")).unwrap(), part, "the part stays");
        assert_eq!(std::fs::read(mods.join(".packages/example.tar.gz")).unwrap(), kept, "the kept package stays");
        // a kernel feature this kernel lacks is refused the same way; one it lists installs
        let mut needs: Value = serde_json::from_slice(&files["module.json"]).unwrap();
        needs["modules"][0]["kernelFeatures"] = json!(["module-transactions", "no-such-feature"]);
        let feat = work.join("dist/example-0.9.2.tar.gz");
        std::fs::write(&feat, repack_with(&std::fs::read(&pkg).unwrap(), "module.json", needs.to_string().as_bytes())).unwrap();
        let e = format!("{:#}", install_with(&db, &base, &mods, &feat, &dev).await.unwrap_err());
        assert!(e.starts_with("module.kernel_feature_missing:") && e.contains("no-such-feature"), "{e}");
        assert_eq!(std::fs::read(mods.join("example.json")).unwrap(), part, "the part stays");
        // a smallest kernel version with a pre-release: a later one is refused, this one installs
        let mut later: Value = serde_json::from_slice(&files["module.json"]).unwrap();
        later["modules"][0]["minKernel"] = json!("99.0.0-alpha.1");
        let lp = work.join("dist/example-0.9.3.tar.gz");
        std::fs::write(&lp, repack_with(&std::fs::read(&pkg).unwrap(), "module.json", later.to_string().as_bytes())).unwrap();
        let e = format!("{:#}", install_with(&db, &base, &mods, &lp, &dev).await.unwrap_err());
        assert!(e.starts_with("module.kernel_too_old:") && e.contains("99.0.0-alpha.1"), "{e}");
        // the kernel's own version, pre-release included, and features it lists: installed
        let mut fits: Value = serde_json::from_slice(&files["module.json"]).unwrap();
        fits["modules"][0]["minKernel"] = json!(i3cm_server::install::KERNEL_VERSION);
        fits["modules"][0]["kernelFeatures"] = json!(["module-transactions"]);
        fits["modules"][0]["version"] = json!("0.9.4");
        let fp = work.join("dist/example-0.9.4.tar.gz");
        std::fs::write(&fp, repack_with(&std::fs::read(&pkg).unwrap(), "module.json", fits.to_string().as_bytes())).unwrap();
        install_with(&db, &base, &mods, &fp, &dev).await.unwrap();
        install_with(&db, &base, &mods, &pkg, &prod).await.unwrap();
        // a tenant activates the module while its code fits
        let http = reqwest::Client::new();
        let store = i3cm_server::connect_serving(&db, &base, &mods, None, &prod, 4).await.unwrap();
        let rt = i3cm_server::runtime_with(&store, &mods, &prod).unwrap();
        let init = store.init_tenant(&format!("mf-{}", uuid::Uuid::new_v4()), "admin").await.unwrap();
        let (addr, _t) = serve_with(store.clone(), Some(rt), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let r = http.post(format!("http://{addr}/v1/modules/example/activate")).bearer_auth(&init.token).json(&json!({})).send().await.unwrap();
        assert_eq!(r.status(), 200);
        drop(store);
        // code that does not fit placed past the installer (an earlier kernel installed it), with
        // a module that requires it and one that does not
        std::fs::write(mods.join("example.wasm"), &bad_code).unwrap();
        let module = |name: &str, requires: &[&str]| json!({"format": 1, "modules": [{"name": name, "requires": requires, "rooms": [], "profiles": [], "i18n": {}}], "types": [], "references": [], "textTypes": []});
        std::fs::write(mods.join("misdep.json"), module("misdep", &["base", "example"]).to_string()).unwrap();
        std::fs::write(mods.join("plain.json"), module("plain", &["base"]).to_string()).unwrap();
        let store = i3cm_server::connect_serving(&db, &base, &mods, None, &dev, 4).await.expect("the kernel starts without the module");
        let gone: Vec<(&str, &str)> = store.model.not_loaded.iter().map(|n| (n.name.as_str(), n.error_id.as_str())).collect();
        assert_eq!(gone, vec![("example", "module.code_mismatch"), ("misdep", "module.code_mismatch")], "{:?}", store.model.not_loaded);
        assert!(store.model.catalog.modules.iter().any(|m| m.name == "plain"));
        let rt = i3cm_server::runtime_with(&store, &mods, &dev).expect("the runtime starts with the others");
        let (addr, _t) = serve_with(store.clone(), Some(rt), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        // the tenant that activated it starts and works; the module is listed with its load error
        let me = http.get(format!("http://{addr}/v1/me")).bearer_auth(&init.token).send().await.unwrap();
        assert_eq!(me.status(), 200);
        let list: Value = http.get(format!("http://{addr}/v1/modules")).bearer_auth(&init.token).send().await.unwrap().json().await.unwrap();
        let find = |n: &str| list.as_array().unwrap().iter().find(|m| m["name"] == n).cloned().unwrap_or_else(|| panic!("{n} listed: {list}"));
        let ex = find("example");
        assert_eq!((ex["loaded"].as_bool(), ex["active"].as_bool()), (Some(false), Some(false)), "{ex}");
        assert_eq!(ex["loadError"]["error_id"], "module.code_mismatch", "{ex}");
        assert!(ex["loadError"]["hint"].as_str().is_some_and(|h| h.contains("i3cm:module/host@9.") && h.contains("restart")), "{ex}");
        assert_eq!(find("misdep")["loaded"], json!(false));
        assert!(find("plain")["loadError"].is_null() && find("base")["loadError"].is_null(), "{list}");
        // its operations are off
        let r = http.post(format!("http://{addr}/v1/modules/example/ops/greet")).bearer_auth(&init.token).json(&json!({})).send().await.unwrap();
        assert_ne!(r.status(), 200, "no operation of a module left out runs");
        // objects of the other modules are written as before
        // (the module sync after the changed module set may answer `tenant.syncing` first: a
        // client repeats after Retry-After)
        let order = json!({"ops": [{"op": "create", "ref": "g", "types": {"base:Group": {"name": "still here"}}}]});
        for attempt in 0.. {
            let r = http.post(format!("http://{addr}/v1/orders")).bearer_auth(&init.token).json(&order).send().await.unwrap();
            let s = r.status();
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if s == 503 && v["error_id"] == "tenant.syncing" && attempt < 60 {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                continue;
            }
            assert_eq!(s, 200, "{v}");
            break;
        }
        drop(store);
        // a mandatory module whose code does not fit stops the start
        let mut mandatory: Value = serde_json::from_slice(&part).unwrap();
        mandatory["modules"][0]["mandatory"] = json!(true);
        std::fs::write(mods.join("example.json"), mandatory.to_string()).unwrap();
        let Err(e) = i3cm_server::connect_serving(&db, &base, &mods, None, &dev, 4).await else { panic!("a mandatory module stops the start") };
        let e = format!("{e:#}");
        assert!(e.contains("mandatory module example") && e.contains("module.code_mismatch") && e.contains("i3cm:module/host@9."), "{e}");
        // a fitting version installed: back after the restart
        std::fs::write(mods.join("example.json"), &part).unwrap();
        install_with(&db, &base, &mods, &pkg, &prod).await.unwrap();
        let store = i3cm_server::connect_serving(&db, &base, &mods, None, &prod, 4).await.unwrap();
        assert!(store.model.not_loaded.iter().all(|n| n.name != "example"), "{:?}", store.model.not_loaded);
        assert!(store.model.catalog.modules.iter().any(|m| m.name == "example" && !store.model.untrusted.contains(&m.name)));
        let rt = i3cm_server::runtime_with(&store, &mods, &prod).unwrap();
        let ctx = store.ctx(init.tenant, init.admin_account).await.unwrap();
        rt.run_op(&ctx, "example", "greet", &json!({}), None).await.expect("the module runs again");
        let _ = std::fs::remove_dir_all(&work);
    });
}

/// A clone in module code and its hooks: `order()` answers the clone under its `ref` and
/// `cloned` beside `conflicts` (and refuses the local name `cloned` only then); the create hooks
/// of every type taken over run for the clone and its parts in every phase, with `op` in the
/// shape of a create and `clonedFrom` naming each object's own source; values the clone gives in
/// `types` are in `op.types` already; the rights to create are checked after the `before` hooks,
/// as for a create; transaction hooks see a `create`.
#[test]
fn clones_run_create_hooks_and_answer_in_module_code() {
    rt().block_on(async {
        let cat = catalog_variant("clonehooks", |cat| {
            cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Doc.note",
                "holder": {"type": "example:Doc", "end": "note", "min": 0, "max": 1},
                "target": {"type": "example:Note", "end": "docs", "min": 0, "max": null}, "partOf": true, "ordered": false, "rightsWidened": true}));
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            let hooks = ex["hooks"].as_array_mut().unwrap();
            for t in ["example:Note", "example:Doc"] {
                for phase in ["before", "after", "commit"] {
                    hooks.push(json!({"type": t, "on": "create", "phase": phase, "op": "hookReport"}));
                }
            }
            hooks.push(json!({"type": "example:Note", "phase": "transaction", "op": "txCheck"}));
            let read = json!({"sign": "+", "art": ["read"], "types": ["example:Note", "example:Doc"], "room": "root"});
            ex["profiles"].as_array_mut().unwrap().push(json!({"name": "example:clone-reader", "rights": [read]}));
            // read where the profile is assigned only
            let here = json!({"sign": "+", "art": ["read"], "types": ["example:Note", "example:Doc"]});
            ex["profiles"].as_array_mut().unwrap().push(json!({"name": "example:clone-room-reader", "rights": [here]}));
        });
        let e = Env::with_catalog(&cat, &db_named("clone_hooks")).await;
        e.activate().await;
        let order = |ops: Value| {
            let e = &e;
            async move { e.post("/v1/orders", json!({ "ops": ops })).await }
        };
        let (code, v) = order(json!([
            {"op": "create", "ref": "w", "types": {"example:Note": {"title": "whole"}}},
            {"op": "create", "ref": "d", "types": {"example:Doc": {"name": "part"}}},
            {"op": "link", "reference": "example:Doc.note", "from": "d", "to": "w"}]))
        .await;
        assert_eq!(code, 200, "{v}");
        let (w, d) = (v["created"]["w"].as_str().unwrap().to_string(), v["created"]["d"].as_str().unwrap().to_string());

        // order() of module code: the clone under its ref, `cloned` beside `conflicts`
        let (code, v) = e.op("orderRaw", json!({"order": [{"op": "clone", "id": w, "ref": "c"}, {"op": "update", "id": "c", "types": {"example:Note": {"title": "copy"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v["c"].is_string(), "{v}");
        assert_eq!(v["cloned"]["c"]["from"], json!(w), "{v}");
        assert_eq!(v["cloned"]["c"]["parts"], json!(1), "{v}");
        assert!(v["conflicts"].is_array(), "{v}");
        let (_, o) = e.get(&format!("/v1/objects/{}", v["c"].as_str().unwrap())).await;
        let title = o["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Note").map(|p| p["attributes"]["title"].clone());
        assert_eq!(title, Some(json!("copy")), "{o}");
        // the local name `cloned` only with a clone in the order
        let (code, v) = e.op("orderRaw", json!({"order": [{"op": "create", "ref": "cloned", "types": {"example:Note": {"title": "a name"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.get("cloned").is_some_and(Value::is_string), "a plain local name without a clone: {v}");
        let (code, v) = e.op("orderRaw", json!({"order": [{"op": "clone", "id": w, "ref": "cloned"}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("order.bad_local")), "{v}");

        // the hooks of the part: create form, `clonedFrom` the source part, in each phase
        for phase in ["before", "after", "commit"] {
            let (code, v) = order(json!([{"op": "update", "id": d, "types": {"example:Doc": {"name": format!("hookreport {phase}")}}}])).await;
            assert_eq!(code, 200, "{v}");
            let (code, v) = order(json!([{"op": "clone", "id": w, "ref": "c"}])).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some("example.hook_report")), "{phase}: {v}");
            let p = &v["params"];
            assert_eq!((p["phase"].as_str(), p["on"].as_str(), p["type"].as_str()), (Some(phase), Some("create"), Some("example:Doc")), "{v}");
            assert_eq!(p["clonedFrom"], json!(d), "{v}");
            if phase == "commit" {
                assert!(p["id"].is_string() && p["id"] != json!(d), "commit hooks get the new id and no `op`: {v}");
                continue;
            }
            assert_eq!(p["op"]["op"], json!("create"), "{v}");
            assert_eq!(p["op"]["types"]["example:Doc"]["name"], json!(format!("hookreport {phase}")), "{v}");
        }
        let (code, v) = order(json!([{"op": "update", "id": d, "types": {"example:Doc": {"name": "part"}}}])).await;
        assert_eq!(code, 200, "{v}");
        // values given with the clone: in `op.types` of the `before` hook already
        let given = json!([{"op": "clone", "id": w, "ref": "c", "types": {"example:Note": {"title": "hookreport before"}}}]);
        let (code, v) = order(given.clone()).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.hook_report")), "{v}");
        assert_eq!(v["params"]["op"]["types"]["example:Note"]["title"], json!("hookreport before"), "{v}");
        // rights after the `before` hooks: a reader meets the hook first, then `rights.denied`
        let (_, reader) = person(&e, &format!("clone-reader-{}", rand_u128()), &["example:clone-reader"]).await;
        let (code, v) = call(&e, reqwest::Method::POST, &reader, "/v1/orders", Some(json!({"ops": given}))).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.hook_report")), "{v}");
        let (code, v) = call(&e, reqwest::Method::POST, &reader, "/v1/orders", Some(json!({"ops": [{"op": "clone", "id": w, "ref": "c"}]}))).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["type"].as_str()), (404, Some("rights.denied"), Some("example:Note")), "{v}");
        // the hook of the whole: `clonedFrom` the source, `ref` as named
        let (code, v) = order(json!([{"op": "update", "id": w, "types": {"example:Note": {"title": "hookreport before"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = order(json!([{"op": "clone", "id": w, "ref": "c"}])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.hook_report")), "{v}");
        assert_eq!((v["params"]["clonedFrom"].clone(), v["params"]["type"].clone()), (json!(w), json!("example:Note")), "{v}");
        assert_eq!(v["params"]["op"]["ref"], json!("c"), "{v}");

        // the clone of a part lies in the rooms of its whole: its hooks see that room as
        // `op.room` only when the caller can read it
        let root: uuid::Uuid = e.store.client().await.unwrap().query_one("SELECT root_room FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
        let (code, v) = order(json!([
            {"op": "create", "ref": "open", "types": {"base:Room": {"name": "clone open"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "open", "to": root.to_string()},
            {"op": "create", "ref": "closed", "types": {"base:Room": {"name": "clone closed"}}},
            {"op": "link", "reference": "base:Room.parent", "from": "closed", "to": root.to_string()},
            {"op": "create", "ref": "w", "room": "closed", "types": {"example:Note": {"title": "hidden whole"}}},
            {"op": "create", "ref": "d", "room": "open", "types": {"example:Doc": {"name": "hookreport before"}}},
            {"op": "link", "reference": "example:Doc.note", "from": "d", "to": "w"}]))
        .await;
        assert_eq!(code, 200, "{v}");
        let (open, closed, part) = (v["created"]["open"].clone(), v["created"]["closed"].clone(), v["created"]["d"].clone());
        // a reader of the part's own room only, not of the whole's
        let (near_id, near) = person(&e, &format!("clone-near-{}", rand_u128()), &[]).await;
        let (code, v) = e.post("/v1/assignments", json!({"profile": "example:clone-room-reader", "carrier": near_id, "room": open})).await;
        assert_eq!(code, 200, "{v}");
        let (code, _) = call(&e, reqwest::Method::GET, &near, &format!("/v1/objects/{}", part.as_str().unwrap()), None).await;
        assert_eq!(code, 200, "the part is readable in its own room");
        let (code, _) = call(&e, reqwest::Method::GET, &near, &format!("/v1/objects/{}", closed.as_str().unwrap()), None).await;
        assert_eq!(code, 404, "the whole's room is not");
        let (code, v) = order(json!([{"op": "clone", "id": part, "ref": "c"}])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.hook_report")), "{v}");
        assert_eq!(v["params"]["op"]["room"], closed, "a caller who reads the room sees it: {v}");
        let (code, v) = call(&e, reqwest::Method::POST, &near, "/v1/orders", Some(json!({"ops": [{"op": "clone", "id": part, "ref": "c"}]}))).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.hook_report")), "{v}");
        assert_eq!(v["params"]["op"]["room"], Value::Null, "a room the caller cannot read is not named: {v}");
        assert!(!v.to_string().contains(closed.as_str().unwrap()), "{v}");

        // a transaction hook sees the clone as a `create` (here with the update after it)
        let (code, v) = order(json!([{"op": "create", "ref": "t", "types": {"example:Note": {"title": "plain"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let t = v["created"]["t"].as_str().unwrap().to_string();
        let (code, v) = order(json!([{"op": "clone", "id": t, "ref": "c"}, {"op": "update", "id": "c", "types": {"example:Note": {"title": "txreport clone"}}}])).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_report")), "{v}");
        let changed = v["params"]["changed"].as_array().unwrap();
        let mine: Vec<&Value> = changed.iter().filter(|c| c["id"] != json!(t)).collect();
        assert_eq!(mine.len(), 1, "{v}");
        assert_eq!(mine[0]["kinds"], json!(["create", "update"]), "{v}");
    });
}

/// References protect their target in module code too: a delete made by a called operation
/// counts at the end of the whole order (`object.referenced` naming the reference), and
/// `blockers` (0.13.0) tells module code beforehand what stands in the way, without changing or
/// aborting the order.
#[test]
fn module_code_asks_for_blockers_and_called_deletes_are_checked() {
    rt().block_on(async {
        let e = v13_env().await;
        let parent = e.note_in_room("parent", json!({})).await;
        let child = e.note_in_room("child", json!({})).await;
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:Note.parent", "from": child, "to": parent}]})).await;
        assert_eq!(code, 200, "{v}");
        let want = json!([{"object": child, "type": "example:Note", "field": "parent", "target": parent}]);
        // asked first: the answer, and the order goes on (the note is written)
        let (code, v) = e.tx(json!({"action": "blockers", "ids": [parent], "title": "after asking"})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["answer"]["blockers"], want, "{v}");
        assert_eq!((v["answer"]["total"].as_i64(), v["answer"]["more_hidden"].as_bool()), (Some(1), Some(false)), "{v}");
        assert!(v["wrote"]["n"].is_string(), "{v}");
        assert!(e.notes().await.contains(&"after asking".to_string()));
        let (code, _) = e.get(&format!("/v1/objects/{parent}")).await;
        assert_eq!(code, 200, "nothing was deleted");
        // asking needs no right to delete: a reader learns what stands in the way
        let (_, tok) = person(&e, &format!("reader-{}", uuid::Uuid::new_v4().simple()), &["example:roomReader"]).await;
        let body = json!({"action": "blockers", "ids": [parent]});
        let (code, v) = call(&e, reqwest::Method::POST, &tok, "/v1/modules/example/ops/tx", Some(body)).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["answer"]["blockers"], want, "{v}");
        // the referencing object deleted along: nothing in the way
        let (code, v) = e.tx(json!({"action": "blockers", "ids": [parent, child]})).await;
        assert_eq!((code, v["answer"]["total"].as_i64()), (200, Some(0)), "{v}");
        // a live id the identity cannot read is unknown to it, as an unknown id
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "room": rooms["root"], "types": {"example:Note": {"title": "outside"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let outside = v["created"]["n"].as_str().unwrap().to_string();
        for id in [outside.clone(), uuid::Uuid::new_v4().to_string()] {
            let body = json!({"action": "blockers", "ids": [id]});
            let (code, v) = call(&e, reqwest::Method::POST, &tok, "/v1/modules/example/ops/tx", Some(body)).await;
            assert_eq!(code, 200, "{v}");
            assert_eq!(v["answer"]["error"]["error_id"], "object.not_found", "{v}");
            assert_eq!(v["answer"]["error"]["params"]["id"], json!(id), "{v}");
        }
        // a refusal of the trial that names what the identity cannot read is told without it:
        // a delete lock of someone the reader cannot read
        let (wid, wtok) = person(&e, &format!("locker-{}", uuid::Uuid::new_v4().simple()), &["example:writer"]).await;
        let (code, lock) =
            call(&e, reqwest::Method::POST, &wtok, "/v1/locks", Some(json!({"objects": [parent], "mode": "delete", "ttl": 60}))).await;
        assert_eq!(code, 200, "{lock}");
        let body = json!({"action": "blockers", "ids": [parent]});
        let (code, v) = call(&e, reqwest::Method::POST, &tok, "/v1/modules/example/ops/tx", Some(body)).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["answer"]["error"]["error_id"], "blockers.unavailable", "{v}");
        assert!(!v["answer"]["error"].to_string().contains(&wid), "{v}");
        // the administrator reads the holder: the refusal itself
        let (code, v) = e.tx(json!({"action": "blockers", "ids": [parent]})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["answer"]["error"]["error_id"], "lock.held", "{v}");
        assert_eq!(v["answer"]["error"]["params"]["holders"], json!([wid]), "{v}");
        let (code, v) = call(&e, reqwest::Method::DELETE, &wtok, &format!("/v1/locks/{}", lock["lock"].as_str().unwrap()), None).await;
        assert!(code < 300, "{v}");
        // a delete in a called operation is checked at the end of the whole order
        let del = json!({"op": "example:orderRaw", "params": {"order": {"ops": [{"op": "delete", "id": parent}]}}});
        let (code, v) = e.op("steps", json!({"steps": [del.clone()]})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("object.referenced")), "{v}");
        assert_eq!(v["params"]["blockers"], want, "{v}");
        // asking first leaves nothing behind: the delete after it answers the same
        let ask = json!({"op": "example:tx", "params": {"action": "blockers", "ids": [parent]}});
        let (code, again) = e.op("steps", json!({"steps": [ask, del.clone()]})).await;
        assert_eq!((code, &again["params"]), (409, &v["params"]), "{again}");
        // deleted earlier in the order (as in a `delete` hook): not deleted again, the answer
        // names what still points at it, and the order goes on to release it
        let ask = json!({"op": "example:tx", "params": {"action": "blockers", "ids": [parent]}});
        let (code, v) = e
            .op(
                "steps",
                json!({"steps": [del.clone(), ask, {"order": {"ops": [{"op": "unlink", "id": child, "end": "parent", "target": parent}]}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["results"][1]["answer"]["blockers"], want, "{v}");
        let (code, _) = e.get(&format!("/v1/objects/{parent}")).await;
        assert_eq!(code, 404);
        let parent = e.note_in_room("parent again", json!({})).await;
        let (code, v) = e
            .post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:Note.parent", "from": child, "to": parent}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let del = json!({"op": "example:orderRaw", "params": {"order": {"ops": [{"op": "delete", "id": parent}]}}});
        // the target deleted first, then the live holder lets go in the same order
        let (code, v) = e.op("steps", json!({"steps": [del, {"order": {"ops": [{"op": "unlink", "id": child, "end": "parent"}]}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, _) = e.get(&format!("/v1/objects/{parent}")).await;
        assert_eq!(code, 404);
    });
}

/// Parts deleted with their whole: `blockers` for the whole this order deleted already names
/// what points at its parts too (as for a live id), and at the end of an explicit transaction a
/// part deleted with its whole in an earlier request leaves its filters with `deleted` and `old`.
#[test]
fn parts_deleted_with_their_whole_count_for_blockers_and_leave_hooks() {
    rt().block_on(async {
        let cat = catalog_variant("wholeparts", |cat| {
            cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Note.whole",
                "holder": {"type": "example:Note", "end": "whole", "min": 0, "max": 1},
                "target": {"type": "example:Note", "end": "wholeParts", "min": 0, "max": null}, "partOf": true, "ordered": false}));
        });
        let dir = std::env::temp_dir().join(format!("i3cm-v13-parts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(v13_component(), dir.join("example.wasm")).unwrap();
        let e = Env::with_dir(&cat, &db_url(), &dir).await;
        e.activate().await;
        let family = |title: &str, status: &str| {
            json!({"ops": [
                {"op": "create", "ref": "w", "types": {"example:Note": {"title": format!("{title} whole"), "status": "open"}}},
                {"op": "create", "ref": "p", "types": {"example:Note": {"title": format!("{title} part"), "status": status}}},
                {"op": "create", "ref": "k", "types": {"example:Note": {"title": format!("{title} kid"), "status": "open"}}},
                {"op": "link", "reference": "example:Note.whole", "from": "p", "to": "w"},
                {"op": "link", "reference": "example:Note.parent", "from": "k", "to": "p"}]})
        };
        let ids = |v: &Value| ["w", "p", "k"].map(|k| v["created"][k].as_str().unwrap().to_string());

        // blockers of a whole deleted earlier in the order: what points at its part
        let (code, v) = e.post("/v1/orders", family("ask", "open")).await;
        assert_eq!(code, 200, "{v}");
        let [w, p, k] = ids(&v);
        let del = json!({"op": "example:orderRaw", "params": {"order": {"ops": [{"op": "delete", "id": w}]}}});
        let ask = json!({"op": "example:tx", "params": {"action": "blockers", "ids": [w]}});
        let unlink = json!({"order": {"ops": [{"op": "unlink", "id": k, "end": "parent", "target": p}]}});
        let (code, v) = e.op("steps", json!({"steps": [del, ask, unlink]})).await;
        assert_eq!(code, 200, "{v}");
        let want = json!([{"object": k, "type": "example:Note", "field": "parent", "target": p}]);
        assert_eq!(v["results"][1]["answer"]["blockers"], want, "{v}");
        assert_eq!(e.get(&format!("/v1/objects/{p}")).await.0, 404, "the part went with its whole");

        // a part (in `@done`, titled "cascade …") deleted with its whole in the second request of
        // a transaction: its leave hook at the end gets `deleted` and `old` and deletes the kid
        let (code, v) = e.post("/v1/orders", family("cascade", "done")).await;
        assert_eq!(code, 200, "{v}");
        let [w, p, k] = ids(&v);
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e
            .post("/v1/orders", json!({"transaction": t, "ops": [{"op": "create", "types": {"example:Note": {"title": "unrelated"}}}]}))
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": [{"op": "delete", "id": w}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({"dry_run": true})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert_ne!(e.get(&format!("/v1/objects/{k}")).await.0, 200);
        assert!(e.notes().await.iter().any(|n| n.starts_with(&format!("old {p} cascade part"))));
    });
}

/// `blockers` and an explicit transaction of module code: a request links a holder to an old
/// part, the open order asks what stands in the way of deleting the part, a later request
/// deletes it. The answer names the link pending in the transaction (as the end would see it),
/// the delete request passes, and the end refuses with the same blocker and commits nothing. A transaction hook asks `blockers` on the end state (of an order and of an
/// explicit transaction). An operation that runs as a request of the transaction sees the links
/// of earlier requests and of its own order.
#[test]
fn blockers_see_the_links_of_an_open_transaction() {
    rt().block_on(async {
        let cat = catalog_variant("txblockers", |cat| {
            cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Note.whole",
                "holder": {"type": "example:Note", "end": "whole", "min": 0, "max": 1},
                "target": {"type": "example:Note", "end": "wholeParts", "min": 0, "max": null}, "partOf": true, "ordered": false}));
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "phase": "transaction", "op": "txCheck"}));
        });
        let dir = std::env::temp_dir().join(format!("i3cm-v13-txblockers-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(v13_component(), dir.join("example.wasm")).unwrap();
        let e = Env::with_dir(&cat, &db_url(), &dir).await;
        e.activate().await;
        let w = e.note_in_room("whole", json!({})).await;
        let p = e.note_in_room("old part", json!({})).await;
        let h = e.note_in_room("folder", json!({})).await;
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "link", "reference": "example:Note.whole", "from": p, "to": w}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.tx(json!({"action": "linkAskDelete", "reference": "example:Note.parent", "holder": h, "target": p})).await;
        println!("linkAskDelete: {code} {v}");
        assert_eq!(code, 200, "{v}");
        let t = v["transaction"].as_str().unwrap().to_string();
        assert!(v["linked"].get("error").is_none(), "{v}");
        let want = json!([{"object": h, "type": "example:Note", "field": "parent", "target": p, "transaction": t}]);
        assert_eq!(v["asked"]["blockers"], want, "the link pending in the transaction stands in the way: {v}");
        assert_eq!(v["asked"]["more_hidden"], json!(false), "{v}");
        // the delete request passes; the end decides, as `blockers` said
        assert!(v["deleted"].get("error").is_none(), "the delete request passes: {v}");
        assert_eq!(v["ended"]["error"]["error_id"], "object.referenced", "{v}");
        assert_eq!(
            v["ended"]["error"]["params"]["blockers"],
            json!([{"object": h, "type": "example:Note", "field": "parent", "target": p}]),
            "{v}"
        );
        assert_eq!(e.get(&format!("/v1/objects/{p}")).await.0, 200, "the part is still there");

        // a transaction hook asks `blockers` on the end state: the link the order made is named
        let x = e.note_in_room("asked", json!({})).await;
        let g = e.note_in_room("holder", json!({})).await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "update", "id": x, "types": {"example:Note": {"title": "txblockers"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": g, "to": x}]}),
            )
            .await;
        println!("transaction hook: {code} {v}");
        assert_eq!(v["error_id"], "example.tx_blockers", "{code} {v}");
        assert_eq!(
            v["params"]["answer"]["blockers"],
            json!([{"object": g, "type": "example:Note", "field": "parent", "target": x}]),
            "{v}"
        );

        // the same at the end of an explicit transaction: the hook sees the link of a request
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"transaction": t, "ops": [
                    {"op": "update", "id": x, "types": {"example:Note": {"title": "txblockers"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": g, "to": x}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        println!("transaction hook at the end: {code} {v}");
        assert_eq!(v["error_id"], "example.tx_blockers", "{code} {v}");
        assert_eq!(
            v["params"]["answer"]["blockers"],
            json!([{"object": g, "type": "example:Note", "field": "parent", "target": x}]),
            "{v}"
        );

        // an operation that runs as a request of the transaction asks: the link of an earlier
        // request and the one its own order just made both count; a later request that deletes
        // the target passes and the end refuses with that link
        let (p2, h2) = (e.note_in_room("part 2", json!({})).await, e.note_in_room("holder 2", json!({})).await);
        let (p3, h3) = (e.note_in_room("part 3", json!({})).await, e.note_in_room("holder 3", json!({})).await);
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"transaction": t, "ops": [{"op": "link", "reference": "example:Note.parent", "from": h2, "to": p2}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .post(
                &format!("/v1/modules/example/ops/tx?transaction={t}"),
                json!({"action": "blockers", "ids": [p2, p3], "link": {"reference": "example:Note.parent", "from": h3, "to": p3}}),
            )
            .await;
        println!("asked in the transaction: {code} {v}");
        assert_eq!(code, 200, "{v}");
        let mut got: Vec<(String, String)> = v["answer"]["blockers"]
            .as_array()
            .unwrap_or_else(|| panic!("{v}"))
            .iter()
            .map(|b| (b["object"].as_str().unwrap_or_default().to_string(), b["target"].as_str().unwrap_or_default().to_string()))
            .collect();
        got.sort();
        let mut want = vec![(h2.clone(), p2.clone()), (h3.clone(), p3.clone())];
        want.sort();
        assert_eq!(got, want, "{v}");
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": [{"op": "delete", "id": p2}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("object.referenced")), "{v}");
        assert_eq!(v["params"]["blockers"], json!([{"object": h2, "type": "example:Note", "field": "parent", "target": p2}]), "{v}");
    });
}

/// An after-delete hook asks for the blockers of the object its order just deleted, as a module
/// account that may not read that object (the carrier `blind` reads notes only in the room
/// `example`): the id needs no read right (the order deleted it), the answer names the holders
/// the carrier reads and counts the others as hidden, and the order goes on.
#[test]
fn a_hook_asks_for_blockers_of_what_its_order_deleted() {
    rt().block_on(async {
        let cat = catalog_variant("askdelete", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["carriers"].as_array_mut().unwrap().push(json!({"name": "example:blind", "profiles": ["example:roomReader"]}));
            ex["operations"].as_array_mut().unwrap().push(json!({"name": "askOnDelete", "impersonates": ["blind"]}));
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "on": "delete", "phase": "after", "op": "askOnDelete"}));
        });
        let dir = std::env::temp_dir().join(format!("i3cm-v13-ask-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(v13_component(), dir.join("example.wasm")).unwrap();
        let e = Env::with_dir(&cat, &db_url(), &dir).await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let note = |r: &str, room: &Value, title: &str| json!({"op": "create", "ref": r, "room": room, "types": {"example:Note": {"title": title}}});
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    note("x", &rooms["root"], "target"),
                    note("h", &rooms["example"], "report holder"),
                    note("g", &rooms["root"], "hidden holder"),
                    {"op": "link", "reference": "example:Note.parent", "from": "h", "to": "x"},
                    {"op": "link", "reference": "example:Note.parent", "from": "g", "to": "x"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (x, h, g) = (id("x"), id("h"), id("g"));
        // the hook reports what it got: the holder it reads named, the other one hidden
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": x}]})).await;
        assert_eq!(v["error_id"], "example.blockers_answer", "{code} {v}");
        let answer = &v["params"]["answer"];
        assert_eq!(answer["blockers"], json!([{"object": h, "type": "example:Note", "field": "parent", "target": x}]), "{v}");
        assert_eq!((answer["total"].as_i64(), answer["more_hidden"].as_bool()), (Some(1), Some(true)), "{v}");
        // asked when nothing reports: the order goes on, letting go of both holders after it
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "update", "id": h, "types": {"example:Note": {"title": "plain holder"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "delete", "id": x},
                    {"op": "unlink", "id": h, "end": "parent"},
                    {"op": "unlink", "id": g, "end": "parent"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, _) = e.get(&format!("/v1/objects/{x}")).await;
        assert_eq!(code, 404);
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// Seats in module code (0.13.0, kernel feature `seats`): the module makes a room of its kind
/// `example:desk` as its carrier and seats the keeper (a seat filled by operation) after asking
/// with `may-caller` whether the person who asked reads the room; `seat-holders` and `seats-of`
/// answer for the carrier; the `seat` hook notes every change.
#[test]
fn module_code_seats_and_hears_of_seating() {
    rt().block_on(async {
        let e = v13_env().await;
        let (code, v) = e.op("seats", json!({"action": "make", "name": "desk-1"})).await;
        assert_eq!(code, 200, "{v}");
        let room = v["r"].as_str().unwrap().to_string();
        let (_, me) = e.get("/v1/me").await;
        let admin = me["id"].as_str().unwrap().to_string();
        // the guardian may not seat the keeper itself: only the module's operation does
        let (code, v) = e.post(&format!("/v1/rooms/{room}/seats/keeper/holders"), json!({"holder": admin})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("seat.operation_only")), "{v}");
        assert_eq!(v["params"]["operation"], "example:seats", "{v}");
        let (code, v) = e.op("seats", json!({"action": "seat", "room": room, "holder": admin})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.op("seats", json!({"action": "holders", "room": room})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["seats"][0]["name"], "keeper", "{v}");
        assert_eq!(v["seats"][0]["holders"][0]["id"].as_str(), Some(admin.as_str()), "{v}");
        assert_eq!(v["seats"][0]["holders"][0]["type"], "account", "{v}");
        let (code, v) = e.op("seats", json!({"action": "of", "carrier": admin})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["seats"][0]["room"].as_str(), Some(room.as_str()), "{v}");
        assert_eq!(v["seats"][0]["kind"], "example:desk", "{v}");
        // the hook heard of it; `may-caller` in a hook answers false (no person asked for it)
        let notes = e.notes().await;
        assert!(notes.contains(&format!("seat add keeper {admin}")), "{notes:?}");
        assert!(notes.contains(&"seat hook caller false".to_string()), "{notes:?}");
        assert!(!notes.contains(&"seat hook caller true".to_string()), "{notes:?}");
        // a seat hook that fails undoes the seating
        let (code, v) = e.post(&format!("/v1/rooms/{room}/seats/helper/holders"), json!({"holder": admin})).await;
        assert_eq!(v["error_id"].as_str(), Some("example.no_helpers"), "{code} {v}");
        let (_, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
        assert_eq!(v["seats"][1]["name"], "helper", "{v}");
        assert_eq!(v["seats"][1]["holders"], json!([]), "{v}");
        // an operation only the kernel starts: no request runs it
        let (code, v) = e.op("deskFile", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("operation.kernel_only")), "{v}");
        // may-caller: the person's own rights, only on what the handle reads
        let (code, v) = e.op("seats", json!({"action": "mayCaller", "id": room, "art": "read"})).await;
        assert_eq!((code, v["may"].as_bool(), v["asDesk"].as_bool()), (200, Some(true), Some(true)), "{v}");
        // a person who cannot read the room is refused by the module
        let (pid, tok) = person(&e, &format!("desk-{}", uuid::Uuid::new_v4().simple()), &["example:writer"]).await;
        let (code, v) = call(
            &e,
            reqwest::Method::POST,
            &tok,
            "/v1/modules/example/ops/seats",
            Some(json!({"action": "seat", "room": room, "holder": pid})),
        )
        .await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.not_yours")), "{v}");
        // unseat: the hook hears it as well
        let (code, v) = e.op("seats", json!({"action": "unseat", "room": room, "holder": admin})).await;
        assert_eq!(code, 200, "{v}");
        let notes = e.notes().await;
        assert_eq!(notes.iter().filter(|n| **n == format!("seat remove keeper {admin}")).count(), 1, "once: {notes:?}");
        assert_eq!(notes.iter().filter(|n| **n == format!("seat add keeper {admin}")).count(), 1, "once: {notes:?}");
        let (_, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
        assert_eq!(v["seats"][0]["holders"], json!([]), "{v}");
        assert_eq!(v["seats"][0]["operation"]["name"], "example:seats", "{v}");
        // kernelOnly and hookOnly: no request runs the seat hook's handler
        let (code, v) = e.op("onSeat", json!({})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.hook_only")), "{v}");
    });
}

/// Module code acting as a carrier that reads no account seats the person whose request it serves
/// and takes them off again (0.13.0, feature `seat-requester`); another holder it cannot read stays
/// unknown to it, as before, and so does the writer in a hook, which serves no person's request.
#[test]
fn a_carrier_seats_the_person_who_asked_without_reading_accounts() {
    rt().block_on(async {
        let e = v13_env().await;
        let (code, v) = e.op("seats", json!({"action": "make", "name": "desk-usher"})).await;
        assert_eq!(code, 200, "{v}");
        let room = v["r"].as_str().unwrap().to_string();
        let (_, me) = e.get("/v1/me").await;
        let admin = me["id"].as_str().unwrap().to_string();
        let (pid, _) = person(&e, &format!("usher-{}", uuid::Uuid::new_v4().simple()), &[]).await;
        // another person: the carrier reads no account, so the holder is unknown to it
        let (code, v) = e.op("seats", json!({"action": "seat", "room": room, "holder": pid, "usher": true})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");
        // the person who asked: seated without a read right on the account
        let (code, v) = e.op("seats", json!({"action": "seat", "room": room, "holder": admin, "usher": true})).await;
        assert_eq!(code, 200, "{v}");
        let (_, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
        assert_eq!(v["seats"][0]["holders"][0]["id"].as_str(), Some(admin.as_str()), "{v}");
        // and taken off again the same way
        let (code, v) = e.op("seats", json!({"action": "unseat", "room": room, "holder": admin, "usher": true})).await;
        assert_eq!(code, 200, "{v}");
        let (_, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
        assert_eq!(v["seats"][0]["holders"], json!([]), "{v}");
        // unseating another person it cannot read stays unknown to it as well
        let (code, v) = e.op("seats", json!({"action": "unseat", "room": room, "holder": pid, "usher": true})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");
        // a hook serves no person's request: seating the writer there needs the read right
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "plain"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        let note = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "update", "id": note, "types": {"example:Note": {"title": format!("usher seat {room}")}}}]}),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");
        assert_eq!(v["params"]["id"].as_str(), Some(admin.as_str()), "the writer: {v}");
        let (_, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
        assert_eq!(v["seats"][0]["holders"], json!([]), "{v}");
    });
}

/// A lifecycle hook that gives a room its kind where the room itself is protected fails with
/// `room.protected`: the sync reports it and the room keeps no kind; lifted, the next sync gives it.
#[test]
fn a_lifecycle_hook_gives_no_kind_to_a_protected_room() {
    rt().block_on(async {
        let e = v13_env().await;
        let (code, v) = e.op("seats", json!({"action": "plain", "name": "shut"})).await;
        assert_eq!(code, 200, "{v}");
        let room = v["r"].as_str().unwrap().to_string();
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "types": {"example:Template": {"purpose": "desk-kind-force", "title": room}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/rooms/{room}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        let upgrade = || async {
            c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
            e.store.sync_modules(e.tenant).await.unwrap()
        };
        let s = upgrade().await;
        let err = s.failed.iter().find(|x| x.params.get("module") == Some(&json!("example"))).unwrap_or_else(|| panic!("{s:?}"));
        assert_eq!((err.error_id.as_str(), err.params.get("room")), ("room.protected", Some(&json!(room))), "{err:?}");
        let (_, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
        assert_eq!(v["kind"], Value::Null, "{v}");
        // lifted: the next sync runs the hook again and gives the kind
        let (code, v) = e.post(&format!("/v1/rooms/{room}/unprotect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let s = upgrade().await;
        assert!(s.failed.is_empty(), "{s:?}");
        let (_, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
        assert_eq!(v["kind"], "example:desk", "{v}");
    });
}

/// A room kind given later (kernel feature `room-kind-later`): the module's carrier `desk` makes
/// rooms without a kind, and gives one of them the kind `example:desk` from its operation, once.
/// The `upgrade` hook gives the noted rooms the kind, but asks `room-protection` first, passes over
/// a protected room and notes it; once the protection is lifted, the operation (as a schedule
/// would) catches up and gives that room the kind, with a version of the room.
#[test]
fn a_room_kind_is_given_later_after_a_protection() {
    rt().block_on(async {
        let e = v13_env().await;
        let plain = |name: &'static str| {
            let e = &e;
            async move {
                let (code, v) = e.op("seats", json!({"action": "plain", "name": name})).await;
                assert_eq!(code, 200, "{v}");
                v["r"].as_str().unwrap().to_string()
            }
        };
        let kind = |room: String| {
            let e = &e;
            async move {
                let (code, v) = e.get(&format!("/v1/rooms/{room}/seats")).await;
                assert_eq!(code, 200, "{v}");
                v["kind"].clone()
            }
        };
        let versions = |room: String| {
            let e = &e;
            async move {
                let (code, v) = e.get(&format!("/v1/objects/{room}/versions")).await;
                assert_eq!(code, 200, "{v}");
                v.as_array().cloned().unwrap_or_default()
            }
        };
        // from the operation, outside a lifecycle hook: once
        let now = plain("now").await;
        assert_eq!(kind(now.clone()).await, Value::Null);
        let (code, v) = e.op("seats", json!({"action": "kind", "room": now})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(kind(now.clone()).await, json!("example:desk"));
        let (code, v) = e.op("seats", json!({"action": "kind", "room": now})).await;
        assert_eq!(code, 200, "the kind the room has changes nothing: {v}");
        // a room the carrier did not make: refused as before
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "r", "room": rooms["example"], "types": {"base:Room": {"name": "theirs"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let theirs = v["created"]["r"].as_str().unwrap().to_string();
        let (code, v) = e.op("seats", json!({"action": "kind", "room": theirs})).await;
        assert_eq!(v["error_id"], "room.kind_fixed", "{code} {v}");
        // two rooms noted for the upgrade hook, one of them protected
        let (open, shut) = (plain("open").await, plain("shut").await);
        for room in [&open, &shut] {
            let (code, v) = e
                .post(
                    "/v1/orders",
                    json!({"ops": [{"op": "create", "types": {"example:Template": {"purpose": "desk-kind", "title": room}}}]}),
                )
                .await;
            assert_eq!(code, 200, "{v}");
        }
        let (code, v) = e.post(&format!("/v1/rooms/{shut}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "the hook does not fail on the protected room: {s:?}");
        assert!(s.changes.iter().any(|x| x.starts_with("example: version")), "{:?}", s.changes);
        assert_eq!(kind(open.clone()).await, json!("example:desk"), "given in the hook");
        assert_eq!(kind(shut.clone()).await, Value::Null, "passed over");
        let (_, noted) = e.get("/v1/types/example:Template/objects?attr=purpose&eq=desk-kind-skipped").await;
        assert_eq!(noted.as_array().map(Vec::len), Some(1), "noted: {noted}");
        // still protected: nothing to catch up yet
        let (code, v) = e.op("seats", json!({"action": "catchUp"})).await;
        assert_eq!((code, &v["done"], &v["still"]), (200, &json!([]), &json!([shut])), "{v}");
        // lifted: the kind now, outside the hook, a version of the room; the note goes
        let (code, v) = e.post(&format!("/v1/rooms/{shut}/unprotect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let before = versions(shut.clone()).await.len();
        let (code, v) = e.op("seats", json!({"action": "catchUp"})).await;
        assert_eq!((code, &v["done"], &v["still"]), (200, &json!([shut]), &json!([])), "{v}");
        assert_eq!(kind(shut.clone()).await, json!("example:desk"));
        let after = versions(shut.clone()).await;
        assert_eq!(after.len(), before + 1, "{after:?}");
        // recorded like the creation (both made in the operation the administrator called)
        let (made, last) = (&after[0], &after[after.len() - 1]);
        assert_eq!((&last["account"], &last["kinds"]), (&made["account"], &json!(["attributes"])), "{after:?}");
        let (_, noted) = e.get("/v1/types/example:Template/objects?attr=purpose&eq=desk-kind-skipped").await;
        assert_eq!(noted, json!([]), "the note is gone");
        // fixed from then on
        let (code, v) = e.op("seats", json!({"action": "catchUp"})).await;
        assert_eq!((code, &v["done"]), (200, &json!([])), "{v}");
    });
}

/// The example component built against 0.13.0 with a catalog variant, activated.
async fn v13_env_with(cat: &Path) -> Env {
    let dir = std::env::temp_dir().join(format!("i3cm-v13-mods-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(v13_component(), dir.join("example.wasm")).unwrap();
    let e = Env::with_dir(cat, &db_url(), &dir).await;
    e.activate().await;
    e
}

/// The title of the note part of an object as `get` answers it.
fn note_title(v: &Value) -> Value {
    v["parts"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note"))
        .map(|p| p["attributes"]["title"].clone())
        .unwrap_or(Value::Null)
}

/// A transaction hook reads an object its order deleted (the example module names `minKernel`
/// 0.13.0-beta.2): as it was before the order, marked `deleted`, both in a single order and at
/// the end of an explicit transaction whose earlier request deleted it.
#[test]
fn transaction_hooks_read_what_the_order_deleted() {
    rt().block_on(async {
        let cat = catalog_variant("txgone", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Note", "phase": "transaction", "op": "txCheck"}));
        });
        let e = v13_env_with(&cat).await;
        // one order deletes the note: its transaction hook reads it
        let n = e.note_in_room("txgone single", json!({})).await;
        let (code, v) = e.post("/v1/orders", json!({"ops": [{"op": "delete", "id": n}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_gone")), "the hook read the deleted note: {v}");
        assert_eq!(v["params"]["id"], json!(n), "{v}");
        assert_eq!(v["params"]["deleted"], json!(true), "{v}");
        assert_eq!(note_title(&v["params"]), json!("txgone single"), "as it was before the order: {v}");
        assert!(v["params"]["kinds"].as_array().unwrap().contains(&json!("delete")), "{v}");
        assert_eq!(e.get(&format!("/v1/objects/{n}")).await.0, 200, "the hook refused: the note is still there");

        // an explicit transaction: a request deletes the note, a later one changes another; the
        // hook at the end reads the deleted note
        let n2 = e.note_in_room("txgone in a transaction", json!({})).await;
        let other = e.note_in_room("other", json!({})).await;
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": [{"op": "delete", "id": n2}]})).await;
        assert_eq!(code, 200, "the request deletes: {v}");
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"transaction": t, "ops": [{"op": "update", "id": other, "types": {"example:Note": {"title": "touched"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "a later request: {v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        println!("end: {code} {v}");
        assert_eq!((code, v["error_id"].as_str()), (400, Some("example.tx_gone")), "the hook at the end read the deleted note: {v}");
        assert_eq!(v["params"]["id"], json!(n2), "{v}");
        assert_eq!(v["params"]["deleted"], json!(true), "{v}");
        assert_eq!(note_title(&v["params"]), json!("txgone in a transaction"), "{v}");
        assert_eq!(e.get(&format!("/v1/objects/{n2}")).await.0, 200, "the end was refused: the note is still there");
    });
}

/// `get-with` (0.13.0): `{"ends": [...]}` reports only the ends named, an empty list no
/// `references`; without options it answers as `get`; malformed options are refused.
#[test]
fn get_with_reports_the_ends_asked_for() {
    rt().block_on(async {
        let e = v13_env().await;
        let a = e.note_in_room("get-with", json!({})).await;
        let parent = e.note_in_room("get-with parent", json!({})).await;
        let child = e.note_in_room("get-with child", json!({})).await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [
                    {"op": "link", "reference": "example:Note.parent", "from": a, "to": parent},
                    {"op": "link", "reference": "example:Note.parent", "from": child, "to": a}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let get_with = |options: Value| {
            let e = &e;
            let a = a.clone();
            async move {
                let (code, v) = e.op("getWith", json!({"id": a, "options": options})).await;
                (code, v)
            }
        };
        let (code, all) = get_with(json!("")).await;
        assert_eq!(code, 200, "{all}");
        assert_eq!(all["references"]["parent"], json!([parent]), "{all}");
        assert_eq!(all["references"]["children"], json!([child]), "{all}");
        let (code, v) = e.op("refs", json!({"id": a})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["references"], all["references"], "without options as get");
        let (code, v) = get_with(json!({"ends": ["children", "nosuchend"]})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["references"], json!({"children": [child]}), "only the end asked for: {v}");
        assert_eq!(note_title(&v), json!("get-with"), "{v}");
        let (code, v) = get_with(json!({"ends": []})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.get("references").is_none(), "no references: {v}");
        assert_eq!(v["_version"], all["_version"], "{v}");
        let (code, v) = get_with(json!({"ends": "children"})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.bad_get_options")), "{v}");
        let (code, v) = get_with(json!({"end": ["children"]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("module.bad_get_options")), "{v}");
    });
}

/// `get` in module code carries `protectedBy` of a write-protected object as
/// `GET /v1/objects/{id}` answers it, and leaves it out otherwise.
#[test]
fn module_code_reads_protected_by() {
    rt().block_on(async {
        let e = v13_env().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "r", "room": rooms["root"], "types": {"base:Room": {"name": "guarded"}}},
                               {"op": "create", "ref": "n", "room": "r", "types": {"example:Note": {"title": "guarded note"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (room, note) = (v["created"]["r"].as_str().unwrap().to_string(), v["created"]["n"].as_str().unwrap().to_string());
        let (code, v) = e.op("getWith", json!({"id": note, "options": ""})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.get("protectedBy").is_none(), "not protected: {v}");
        let (code, v) = e.post(&format!("/v1/rooms/{room}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.op("getWith", json!({"id": note, "options": ""})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["protectedBy"], json!(room), "{v}");
        let (_, rest) = e.get(&format!("/v1/objects/{note}")).await;
        assert_eq!(v["protectedBy"], rest["protectedBy"], "as GET /v1/objects/{{id}} answers: {rest}");
    });
}

/// `room-protection` (0.13.0): module code reads a room's protection as `GET /v1/rooms/{id}`
/// answers it: unprotected, protected by itself, protected by a room above (also one the identity
/// cannot read); a `protect` or `unprotect` earlier in the same run counts, for every handle of the
/// run; a data source (a
/// read-only handle) reads it too; a room the identity neither reads nor may protect, an object
/// that is no room and an unknown id are `room.unknown`.
#[test]
fn module_code_reads_a_rooms_protection() {
    use reqwest::Method;
    rt().block_on(async {
        let e = v13_env().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "o", "room": rooms["root"], "types": {"base:Room": {"name": "outer"}}},
                               {"op": "create", "ref": "i", "room": "o", "types": {"base:Room": {"name": "inner"}}},
                               {"op": "create", "ref": "l", "room": "i", "types": {"base:Room": {"name": "leaf"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (outer, inner, leaf) = (id("o"), id("i"), id("l"));
        let read = |room: &str, first: Value| {
            let e = &e;
            let room = room.to_string();
            async move { e.op("roomProtection", json!({"room": room, "first": first})).await }
        };
        // not protected
        let (code, v) = read(&inner, Value::Null).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["id"], json!(inner), "{v}");
        assert_eq!((&v["protected"], &v["protectedAt"], &v["protectedBy"]), (&json!(false), &Value::Null, &Value::Null), "{v}");
        assert_eq!(v["_may"]["protect"], json!(true), "{v}");
        // a person who reads rooms in `inner` only (assigned before the protection, which refuses it)
        let (pid, pt) = person(&e, &format!("leafreader{}", rand_u128()), &[]).await;
        let (code, v) = e.post("/v1/assignments", json!({"profile": "example:deskAdmin", "carrier": pid, "room": inner})).await;
        assert_eq!(code, 200, "{v}");
        // protected: the room itself, and the room below it through it
        let (code, v) = e.post(&format!("/v1/rooms/{outer}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (code, o) = read(&outer, Value::Null).await;
        assert_eq!(code, 200, "{o}");
        assert_eq!((&o["protected"], &o["protectedBy"]), (&json!(true), &json!(outer)), "{o}");
        assert!(o["protectedAt"].is_string(), "{o}");
        let (_, rest) = e.get(&format!("/v1/rooms/{outer}")).await;
        // (the answer of an operation also carries the order's `_written`)
        let mut answer = o.clone();
        answer.as_object_mut().unwrap().remove("_written");
        assert_eq!(answer, rest, "as GET /v1/rooms/{{id}} answers");
        let (code, v) = read(&inner, Value::Null).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((&v["protected"], &v["protectedBy"], &v["protectedAt"]), (&json!(true), &json!(outer), &o["protectedAt"]), "{v}");
        // a data source (a read-only handle) reads it as well
        let (code, d) = e.op("roomProtectionData", json!({"room": inner})).await;
        assert_eq!(code, 200, "{d}");
        assert_eq!((&d["protected"], &d["protectedBy"]), (&json!(true), &json!(outer)), "{d}");
        // a person who reads rooms in `inner` only: `protectedBy` names `outer`, which the person
        // cannot read, and the person may not protect
        let (code, v) = call(&e, Method::GET, &pt, &format!("/v1/rooms/{outer}"), None).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("room.unknown")), "the person does not read outer: {v}");
        let (code, v) = call(&e, Method::POST, &pt, "/v1/modules/example/ops/roomProtection", Some(json!({"room": leaf}))).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((&v["protected"], &v["protectedBy"], &v["_may"]["protect"]), (&json!(true), &json!(outer), &json!(false)), "{v}");
        // a lift earlier in the same run counts
        let (code, v) = read(&inner, json!([{"op": "unprotect", "room": outer}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((&v["protected"], &v["protectedBy"]), (&json!(false), &Value::Null), "{v}");
        let (_, rest) = e.get(&format!("/v1/rooms/{outer}")).await;
        assert_eq!(rest["protected"], json!(false), "{rest}");
        // also for another handle of the run, made before the lift: it writes there
        let (code, v) = e.post(&format!("/v1/rooms/{outer}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .op(
                "roomProtection",
                json!({"room": inner, "readAs": "desk", "first": [{"op": "unprotect", "room": outer}],
                       "then": [{"op": "create", "ref": "n", "room": inner, "types": {"base:Room": {"name": "after the lift"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((&v["protected"], &v["protectedBy"]), (&json!(false), &Value::Null), "another handle of the run: {v}");
        // and the other way: a protection set through the caller's handle binds the earlier one
        let (code, v) = e
            .op(
                "roomProtection",
                json!({"room": inner, "readAs": "desk", "first": [{"op": "protect", "room": inner}],
                       "then": [{"op": "create", "ref": "n", "room": inner, "types": {"base:Room": {"name": "under the protection"}}}]}),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (403, Some("room.protected")), "another handle of the run: {v}");
        let (_, rest) = e.get(&format!("/v1/rooms/{inner}")).await;
        assert_eq!(rest["protected"], json!(false), "the failed run left no protection: {rest}");
        // and so does a protection
        let (code, v) = read(&leaf, json!([{"op": "protect", "room": inner}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((&v["protected"], &v["protectedBy"]), (&json!(true), &json!(inner)), "{v}");
        let (_, rest) = e.get(&format!("/v1/rooms/{leaf}")).await;
        assert_eq!(rest["protectedBy"], json!(inner), "{rest}");
        // a room the identity cannot read, no room, no such object, no id
        let (_, ut) = person(&e, &format!("nobody{}", rand_u128()), &[]).await;
        let (code, v) = call(&e, Method::POST, &ut, "/v1/modules/example/ops/roomProtection", Some(json!({"room": outer}))).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["room"].as_str()), (400, Some("room.unknown"), Some(outer.as_str())), "{v}");
        let note = e.note_in_room("no room", json!({})).await;
        for id in [note, uuid::Uuid::new_v4().to_string()] {
            let (code, v) = read(&id, Value::Null).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some("room.unknown")), "{v}");
        }
        let (code, v) = read("no-id", Value::Null).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("object.bad_id")), "{v}");
    });
}

/// A module's carrier holds `protect` on the module's own rooms without reading the room objects:
/// `room-protection` answers it there all the same (as `GET /v1/rooms/{id}` does), and the
/// carrier protects the room and lifts the protection again.
#[test]
fn a_carrier_reads_the_protection_of_its_rooms_it_cannot_read() {
    rt().block_on(async {
        let e = v13_env().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let room = rooms["example"].as_str().unwrap().to_string();
        let as_system = |first: Value| {
            let e = &e;
            let room = room.clone();
            async move { e.op("roomProtection", json!({"room": room, "as": "system", "first": first})).await }
        };
        let (code, v) = as_system(Value::Null).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["reads"], json!(false), "the carrier does not read its room: {v}");
        let p = &v["protection"];
        assert_eq!((&p["id"], &p["protected"], &p["_may"]["protect"]), (&json!(room), &json!(false), &json!(true)), "{v}");
        let (code, v) = as_system(json!([{"op": "protect", "room": room}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((&v["protection"]["protected"], &v["protection"]["protectedBy"]), (&json!(true), &json!(room)), "{v}");
        let (_, rest) = e.get(&format!("/v1/rooms/{room}")).await;
        assert_eq!(rest["protected"], json!(true), "{rest}");
        let (code, v) = as_system(json!([{"op": "unprotect", "room": room}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["protection"]["protected"], json!(false), "{v}");
        let (_, rest) = e.get(&format!("/v1/rooms/{room}")).await;
        assert_eq!(rest["protected"], json!(false), "{rest}");
    });
}

/// What one frame of module code reads is kept only until it writes, and the rights of each
/// handle still hold on what was read: the person does not read a note the carrier read in the
/// same frame, nor find it with `query`; after the carrier changed a note and linked a child to
/// it, the next `get` and `ends` see the change.
#[test]
fn reads_of_a_frame_are_fresh_after_writes_and_keep_the_rights() {
    use reqwest::Method;
    rt().block_on(async {
        let cat = catalog_variant("cacheprobe", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["operations"].as_array_mut().unwrap().push(json!({"name": "cacheProbe", "impersonates": ["example:system"]}));
            ex["operations"].as_array_mut().unwrap().push(json!({"name": "cacheWrite", "impersonates": []}));
            ex["hooks"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type": "example:Label", "on": "create", "phase": "after", "op": "cacheWrite"}));
        });
        let e = v13_env_with(&cat).await;
        let visible = e.note_in_room("probe visible", json!({})).await;
        // a note at the root, a child of the visible one: the room reader does not read it, the
        // carrier does
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "n", "types": {"example:Note": {"title": "probe hidden"}}},
                    {"op": "link", "reference": "example:Note.parent", "from": "n", "to": visible}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let hidden = v["created"]["n"].as_str().unwrap().to_string();
        let (_, token) = person(&e, &format!("probe-{}", rand_u128()), &["example:roomReader"]).await;
        let (code, v) =
            call(&e, Method::POST, &token, "/v1/modules/example/ops/cacheProbe", Some(json!({"visible": visible, "hidden": hidden}))).await;
        println!("cacheProbe: {code} {v}");
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["before"], json!("probe visible"), "{v}");
        assert_eq!(v["again"], json!("probe visible"), "{v}");
        assert_eq!(v["systemReads"], json!("probe hidden"), "the carrier reads it: {v}");
        assert_eq!(v["personReads"], Value::Null, "the person still does not: {v}");
        assert_eq!(v["personQueries"], json!(false), "nor finds it: {v}");
        assert_eq!(v["after"], json!("changed in the frame"), "the read after the write sees it: {v}");
        assert_eq!(v["childrenBefore"], json!([]), "{v}");
        assert_eq!(v["childrenAfter"].as_array().map(|a| a.len()), Some(1), "the child linked in the frame: {v}");
        // the carrier's reads of the hidden child give the person nothing (ends, references)
        let has = |x: &Value| x.as_array().is_some_and(|a| a.contains(&json!(hidden)));
        assert!(has(&v["systemChildren"]) && has(&v["systemRefs"]), "the carrier reads the hidden child: {v}");
        assert!(!has(&v["personChildren"]), "the person's ends leave it out: {v}");
        assert!(!has(&v["personRefs"]), "the person's references leave it out: {v}");
        // writes by a called operation and by a hook of an order are seen by the next read
        assert_eq!(v["afterCall"], json!("changed by a call"), "{v}");
        assert_eq!(v["afterHook"], json!("changed by a hook"), "the hook's write is seen: {v}");
        // `blockers` after a write that changes the answer asks anew
        assert_ne!(v["blockersBefore"], v["blockersAfter"], "{v}");
    });
}

/// The end of an explicit transaction: the budget of module code counts only the time of module
/// code. The kernel's own work before a hook (applying many objects, slowed down here past the
/// budget of module code in all) does not eat the hook's budget; kernel work past the
/// transaction's deadline aborts the transaction as expired, with an error in the log naming the
/// transaction, the tenant and the phase.
#[test]
fn end_budget_counts_module_code_and_the_deadline_bounds_the_kernel() {
    use tracing::instrument::WithSubscriber;
    rt().block_on(async {
        let cat = catalog_variant("endbudget", |cat| {
            let ex = cat["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
            ex["operations"].as_array_mut().unwrap().push(json!({"name": "txBusy", "impersonates": []}));
            ex["hooks"].as_array_mut().unwrap().push(json!({"type": "example:Template", "phase": "transaction", "op": "txBusy"}));
        });
        let e = v13_env_with(&cat).await;
        /// A transaction with 300 labels and three templates, written with the usual budget.
        async fn open(e: &Env) -> String {
            let (code, t) = e.post("/v1/transactions", json!({})).await;
            assert_eq!(code, 200, "{t}");
            let t = t["id"].as_str().unwrap().to_string();
            for k in 0..3 {
                let mut ops: Vec<Value> = (0..100)
                    .map(
                        |i| json!({"op": "create", "types": {"example:Label": {"code": format!("many {} {k}/{i}", uuid::Uuid::new_v4())}}}),
                    )
                    .collect();
                ops.push(json!({"op": "create", "types": {"example:Template": {"purpose": format!("busy {k} {}", uuid::Uuid::new_v4()), "title": format!("busy {k}")}}}));
                let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": ops})).await;
                assert_eq!(code, 200, "{v}");
            }
            t
        }
        let t = open(&e).await;
        // at the end, module code may run 60 ms per hook and 1.8 s in all; the kernel takes 2 s
        // longer than it would after applying the transaction
        e.rt.set_order_timeout(std::time::Duration::from_millis(60));
        e.rt.set_end_kernel(None, std::time::Duration::from_millis(2000));
        let began = std::time::Instant::now();
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        println!("end after slow kernel work: {code} in {} ms: {v}", began.elapsed().as_millis());
        e.rt.set_order_timeout(std::time::Duration::from_secs(10));
        assert_eq!(code, 200, "the hook got its budget after the kernel's work: {v}");
        let (_, info) = e.get(&format!("/v1/transactions/{t}")).await;
        assert_eq!(info["state"], "committed", "{info}");

        // the kernel's own work may take no time at all: the end stops at its first check, the
        // transaction is aborted as expired and the log names it
        let t = open(&e).await;
        e.rt.set_end_kernel(Some(std::time::Duration::ZERO), std::time::Duration::from_millis(20));
        let (_, me) = e.get("/v1/me").await;
        let admin = uuid::Uuid::parse_str(me["account"].as_str().or(me["id"].as_str()).unwrap()).unwrap();
        let ctx = e.store.ctx(e.tenant, admin).await.unwrap();
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let sink = log.clone();
        let sub = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || LogSink(sink.clone()))
            .with_max_level(tracing::Level::ERROR)
            .finish();
        let tid = uuid::Uuid::parse_str(&t).unwrap();
        let r = e.store.end_transaction(&ctx, tid, &Default::default()).with_subscriber(sub).await;
        e.rt.set_end_kernel(None, std::time::Duration::ZERO);
        let err = r.expect_err("the end passed the deadline");
        println!("end past the deadline: {err:?}");
        assert_eq!(err.error_id, "tx.expired", "{err:?}");
        let phase = err.params["phase"].as_str().expect("the phase").to_string();
        let (_, info) = e.get(&format!("/v1/transactions/{t}")).await;
        assert_eq!((info["state"].as_str(), info["cause"].as_str()), (Some("aborted"), Some("expired")), "{info}");
        let text = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        println!("log: {text}");
        assert!(text.contains("ERROR") && text.contains("passed the transaction's deadline"), "{text}");
        assert!(text.contains(&t) && text.contains(&e.tenant.to_string()) && text.contains(&phase), "{text}");
    });
}

/// A filter bound on a type holds for objects of its subtypes too, also with several bound
/// filters (the kernel asks a filter only for objects of its type, the subtypes included): a note
/// of a type that extends `example:Note` enters and leaves `@done`.
#[test]
fn bound_filters_hold_for_subtypes() {
    rt().block_on(async {
        let cat = catalog_variant("subnote", |cat| {
            cat["types"].as_array_mut().unwrap().push(
                json!({"name": "example:SubNote", "ns": "example", "local": "SubNote", "abstract": false,
                "extends": "example:Note", "attributes": [], "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [],
                "content": null, "textTypes": []}),
            );
        });
        let e = Env::with_catalog(&cat, &db_named("bound_subtypes")).await;
        e.activate().await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "n", "types": {"example:SubNote": {"title": "sub", "status": "open"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let n = v["created"]["n"].as_str().unwrap().to_string();
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": n, "types": {"example:SubNote": {"status": "done"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.notes().await.contains(&format!("enter {n}")), "the enter hook of @done ran for the subtype");
        let (code, v) =
            e.post("/v1/orders", json!({"ops": [{"op": "update", "id": n, "types": {"example:SubNote": {"status": "open"}}}]})).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.notes().await.contains(&format!("leave {n}")), "the leave hook of @done ran for the subtype");
    });
}

/// Module code that protects a room or lifts its protection in one `order()` acts with the new
/// state in its next `order()` of the same run: lifted, it writes there; protected again, it is
/// refused (and the whole order is rolled back).
#[test]
fn a_protection_set_by_module_code_acts_in_its_next_order() {
    rt().block_on(async {
        let e = Env::new().await;
        e.activate().await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "r", "room": rooms["root"], "types": {"base:Room": {"name": "vault"}}},
                               {"op": "create", "ref": "n", "room": "r", "types": {"example:Note": {"title": "kept"}}}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (r, n) = (v["created"]["r"].as_str().unwrap().to_string(), v["created"]["n"].as_str().unwrap().to_string());
        let (code, v) = e.post(&format!("/v1/rooms/{r}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let update = |title: &str| json!([{"op": "update", "id": n, "types": {"example:Note": {"title": title}}}]);
        // lifted in the first order(), written in the second
        let (code, v) = e.op("orderRaw", json!({"first": [{"op": "unprotect", "room": r}], "order": update("changed")})).await;
        assert_eq!(code, 200, "{v}");
        let (_, o) = e.get(&format!("/v1/objects/{n}")).await;
        assert_eq!(
            o["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Note").unwrap()["attributes"]["title"],
            "changed",
            "{o}"
        );
        // protected in the first order(), refused in the second
        let (code, v) = e.op("orderRaw", json!({"first": [{"op": "protect", "room": r}], "order": update("again")})).await;
        // (module code hands the refusal back; it keeps the kernel's 403)
        assert_eq!((code, v["error_id"].as_str(), v["params"]["room"].as_str()), (403, Some("room.protected"), Some(r.as_str())), "{v}");
        let (_, s) = e.get(&format!("/v1/rooms/{r}")).await;
        assert_eq!(s["protected"], false, "the refused order took its protect back: {s}");
    });
}

/// Module code lifts a protection and freezes a whole with parts in the same run: the end of the
/// run checks the parts against the protection the run left, not the one it began with; a
/// protection set again after the freeze holds as before.
#[test]
fn a_run_lifts_a_protection_and_freezes_a_whole_with_parts() {
    rt().block_on(async {
        let cat = catalog_variant("freeze-after-unprotect", |cat| {
            cat["references"].as_array_mut().unwrap().push(json!({"name": "example:Note.folder",
                "holder": {"type": "example:Note", "end": "folder", "min": 0, "max": 1},
                "target": {"type": "example:Doc", "end": "notes", "min": 0, "max": null}, "partOf": true, "ordered": false}));
        });
        let e = v13_env_with(&cat).await;
        let (_, rooms) = e.get("/v1/rooms").await;
        let (code, v) = e
            .post(
                "/v1/orders",
                json!({"ops": [{"op": "create", "ref": "r", "room": rooms["root"], "types": {"base:Room": {"name": "archive"}}},
                               {"op": "create", "ref": "d", "room": "r", "types": {"example:Doc": {"name": "project"}}},
                               {"op": "create", "ref": "n", "room": "r", "types": {"example:Note": {"title": "part"}}},
                               {"op": "link", "reference": "example:Note.folder", "from": "n", "to": "d"}]}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
        let (room, doc, note) = (id("r"), id("d"), id("n"));
        let (code, v) = e.post(&format!("/v1/rooms/{room}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .op(
                "roomProtection",
                json!({"room": room, "first": [{"op": "unprotect", "room": room}, {"op": "freeze", "id": doc},
                                                {"op": "protect", "room": room}]}),
            )
            .await;
        assert_eq!(code, 200, "lifted, frozen with its part, protected again: {v}");
        assert_eq!(v["protected"], json!(true), "{v}");
        for x in [&doc, &note] {
            let (_, o) = e.get(&format!("/v1/objects/{x}")).await;
            assert_eq!(o["frozen"], json!(true), "{o}");
        }
    });
}

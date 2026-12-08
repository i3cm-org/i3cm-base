//! Kernel support for the studio (milestone 0.7): development tenants, modules only for
//! development tenants, checking module sources (typecat + catalog checker) and the sources of
//! installed modules.

use i3cm_server::{EmbeddedDb, serve_with};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

static DB_URL: OnceLock<String> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(PathBuf, PathBuf)>> = std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = Command::new(&pg_ctl)
            .args(["stop", "-m", "immediate", "-D"])
            .arg(&data)
            .output();
        let _ = std::fs::remove_dir_all(&data);
    }
}

fn db_url() -> String {
    DB_URL
        .get_or_init(|| {
            std::thread::spawn(|| {
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(async {
                    let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                    let url = db.database("studio_test").await.unwrap();
                    let st = db.pg.settings();
                    *PG_STOP.lock().unwrap() =
                        Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                    unsafe { atexit(stop_pg) };
                    Box::leak(Box::new(db));
                    url
                })
            })
            .join()
            .unwrap()
        })
        .clone()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Catalog: kernel types, the bundled dms module (sources from deploy/modules) and `devonly`.
fn catalog() -> &'static PathBuf {
    static C: OnceLock<PathBuf> = OnceLock::new();
    C.get_or_init(|| {
        let root = root();
        let out =
            std::env::temp_dir().join(format!("i3cm-studio-test-{}.json", std::process::id()));
        let st = Command::new("node")
            .arg(root.join("tools/typecat/typecat.mjs"))
            .arg(root.join("types"))
            .args(["--module"])
            .arg(root.join("deploy/modules/src/dms"))
            .args(["--module"])
            .arg(root.join("tests/modules/devonly"))
            .arg("--out")
            .arg(&out)
            .status()
            .expect("node");
        assert!(st.success(), "typecat failed");
        out
    })
}

struct Env {
    base: String,
    token: String,
    tenant: uuid::Uuid,
    http: reqwest::Client,
}

impl Env {
    async fn new(development: bool) -> Env {
        let store = Store::connect(&db_url(), i3cm_server::load_catalog(catalog()).unwrap(), 8)
            .await
            .unwrap();
        let init = store
            .init_tenant_with(&format!("s-{}", uuid::Uuid::new_v4()), "admin", development)
            .await
            .unwrap();
        let (addr, _t) = serve_with(store, None, "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        Env {
            base: format!("http://{addr}"),
            token: init.token,
            tenant: init.tenant,
            http: reqwest::Client::new(),
        }
    }
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn get(&self, path: &str) -> (u16, Value) {
        let r = self
            .http
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap())
}

const MODULE_TS: &str = r#"export const module = { name: "probe", requires: ["base", "dms"] };
export const rooms: string[] = [];
export const profiles = [];
"#;

#[test]
fn development_only_modules_need_a_development_tenant() {
    rt().block_on(async {
        let e = Env::new(false).await;
        let (code, v) = e.get("/v1/me").await;
        assert_eq!(
            (code, v["_tenant"]["development"].as_bool()),
            (200, Some(false)),
            "{v}"
        );
        assert!(
            v["_tenant"]["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("s-")),
            "the tenant's name: {v}"
        );
        let (code, v) = e.post("/v1/modules/devonly/activate", json!({})).await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (400, Some("module.development_only")),
            "{v}"
        );

        let d = Env::new(true).await;
        let (_, v) = d.get("/v1/me").await;
        assert_eq!(v["_tenant"]["development"].as_bool(), Some(true));
        let (code, v) = d.post("/v1/modules/devonly/activate", json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (_, v) = d.get("/v1/modules").await;
        let m = v
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "devonly")
            .unwrap()
            .clone();
        assert_eq!(
            (m["developmentOnly"].as_bool(), m["active"].as_bool()),
            (Some(true), Some(true))
        );
    })
}

#[test]
fn check_reports_all_issues_with_positions_in_development_tenants_only() {
    rt().block_on(async {
        let files = json!([
            {"path": "i3cm/module.ts", "text": MODULE_TS},
            {"path": "i3cm/types/a.ts", "text": "import { ns, Ref } from \"@i3cm/lib\";\nimport { Document } from \"@i3cm/dms\";\n@ns(\"probe\") export class A {\n  _bad!: string;\n  doc!: Ref<Document, \"probes\">;\n  missing!: Nope;\n}\n"}
        ]);
        let e = Env::new(false).await;
        let (code, v) = e.post("/v1/catalog/check", json!({"modules": [{"name": "probe", "files": files}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("check.not_development")), "{v}");

        let d = Env::new(true).await;
        let (code, v) = d.post("/v1/catalog/check", json!({"modules": [{"name": "probe", "files": files}]})).await;
        assert_eq!(code, 200, "{v}");
        assert!(v["catalog"].is_null());
        let issues = v["issues"].as_array().unwrap();
        let ts = issues.iter().find(|i| i["source"] == "typescript").expect("typescript issue");
        assert_eq!((ts["file"].as_str(), ts["line"].as_i64()), (Some("probe:i3cm/types/a.ts"), Some(6)), "{v}");
        let tc = issues.iter().find(|i| i["error_id"] == "typecat.reserved_name").expect("typecat issue");
        assert_eq!(tc["line"].as_i64(), Some(4));

        // fixed: builds against the installed dms (its sources from the package), no issues
        let good = json!([
            {"path": "i3cm/module.ts", "text": MODULE_TS},
            {"path": "i3cm/types/a.ts", "text": "import { ns, Ref } from \"@i3cm/lib\";\nimport { Document } from \"@i3cm/dms\";\n@ns(\"probe\") export class A {\n  title!: string;\n  doc!: Ref<Document, \"probes\">;\n}\n"}
        ]);
        let (code, v) = d.post("/v1/catalog/check", json!({"modules": [{"name": "probe", "files": good}]})).await;
        assert_eq!(code, 200, "{v}");
        // (installed modules may bring warnings of their own, e.g. parts whose rights widened)
        let mine = v["issues"].as_array().unwrap().iter().filter(|i| i["file"].as_str().is_some_and(|f| f.starts_with("probe:")) || i["severity"] == "error").count();
        assert_eq!(mine, 0, "{v}");
        assert!(v["catalog"]["types"].as_array().unwrap().iter().any(|t| t["name"] == "probe:A"));
        assert_eq!(v["positions"]["type:probe:A"]["file"].as_str(), Some("probe:i3cm/types/a.ts"));
        assert_eq!(v["positions"]["type:dms:Document"]["file"].as_str(), Some("dms:i3cm/types/documents.ts"));
        assert_eq!(v["positions"]["type:base:Person"]["file"].as_str(), Some("kernel:base/parties.ts"));

        let (code, v) = d.post("/v1/catalog/check", json!({"modules": [{"name": "probe", "files": [{"path": "../x.ts", "text": ""}]}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("check.bad_path")));

        // any signed-in account of a development tenant may check, not only guardians
        let admin = i3cm_client::Client::new(&d.base, &d.token);
        let mut o = i3cm_client::Order::new();
        o.create("p", None, json!({"base:Person": {"firstName": "Dev", "lastName": "plain"}, "base:PersonAccount": {"login": "plain"}}));
        let id = admin.order(&o).await.unwrap().created["p"];
        let plain = Env { token: admin.create_token(id).await.unwrap(), ..d };
        let (code, v) = plain.post("/v1/catalog/check", json!({"modules": [{"name": "probe", "files": good}]})).await;
        assert_eq!(code, 200, "a developer without guardian role: {v}");
        let plain_e = { let a = i3cm_client::Client::new(&e.base, &e.token); let mut o = i3cm_client::Order::new();
            o.create("p", None, json!({"base:Person": {"firstName": "Dev", "lastName": "plain"}, "base:PersonAccount": {"login": "plain"}}));
            let id = a.order(&o).await.unwrap().created["p"]; Env { token: a.create_token(id).await.unwrap(), ..e } };
        let (code, v) = plain_e.post("/v1/catalog/check", json!({"modules": [{"name": "probe", "files": good}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("check.not_development")), "{v}");
    })
}

/// At most two checks of a tenant run at the same time: the third is refused with
/// `429 check.busy` until one of them ended.
#[test]
fn a_third_check_of_a_tenant_at_the_same_time_is_busy() {
    rt().block_on(async {
        let d = Env::new(true).await;
        let body = json!({"modules": [{"name": "probe", "files": [{"path": "i3cm/module.ts", "text": MODULE_TS}]}]});
        // two checks of the tenant hold their places (as long-running ones would)
        let first = i3cm_api::dev::CHECKS.enter(d.tenant).unwrap();
        let second = i3cm_api::dev::CHECKS.enter(d.tenant).unwrap();
        let (code, v) = d.post("/v1/catalog/check", body.clone()).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["scope"].as_str()), (429, Some("check.busy"), Some("tenant")), "{v}");
        assert!(v["hint"].as_str().is_some_and(|h| !h.is_empty()), "{v}");
        // another tenant is not held up by them
        let other = Env::new(true).await;
        let (code, v) = other.post("/v1/catalog/check", body.clone()).await;
        assert_eq!(code, 200, "{v}");
        // once one ended, the next goes through
        drop(first);
        let (code, v) = d.post("/v1/catalog/check", body.clone()).await;
        assert_eq!(code, 200, "{v}");
        drop(second);
    })
}

#[test]
fn sources_of_installed_modules() {
    rt().block_on(async {
        let e = Env::new(false).await;
        let (code, v) = e.get("/v1/modules/dms/sources").await;
        assert_eq!(code, 200, "{v}");
        let files = v["files"].as_array().unwrap();
        assert!(files.iter().any(|f| f["path"] == "i3cm/module.ts"));
        let (code, v) = e.get("/v1/modules/devonly/sources").await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (404, Some("module.not_installed")),
            "inactive outside development: {v}"
        );
        let d = Env::new(true).await;
        let (code, v) = d.get("/v1/modules/devonly/sources").await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (404, Some("module.no_sources")),
            "{v}"
        );
    })
}

#[test]
fn ui_files_of_installed_modules_are_served_without_token_and_only_from_the_ui_directory() {
    rt().block_on(async {
        let e = Env::new(false).await;
        let ui = root().join("deploy/modules/ui");
        // files of a loaded module only (dms); a directory of no loaded module serves nothing
        let probe = ui.join("dms");
        let stray = ui.join("zzprobe");
        std::fs::create_dir_all(&stray).unwrap();
        std::fs::write(stray.join("zzprobe.js"), "x").unwrap();
        std::fs::create_dir_all(&probe).unwrap();
        std::fs::write(probe.join("zzprobe.js"), "export const a = 1;\n").unwrap();
        std::fs::write(probe.join(".hidden.js"), "x").unwrap();
        // a file outside the ui directory, reachable only by climbing out of it
        let secret = root().join("deploy/modules/zzsecret.js");
        std::fs::write(&secret, "secret").unwrap();
        let http = reqwest::Client::new();
        let get = |p: &str| http.get(format!("{}{p}", e.base)).send();
        let r = get("/v1/ui/modules/dms/zzprobe.js").await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(
            r.headers()["content-type"],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert_eq!(r.text().await.unwrap(), "export const a = 1;\n");
        assert_eq!(
            get("/v1/ui/modules/dms.html")
                .await
                .unwrap()
                .status()
                .as_u16(),
            200,
            "templates too"
        );
        for bad in [
            "/v1/ui/modules/dms%2F..%2F..%2Fzzsecret.js",
            "/v1/ui/modules/..%2Fzzsecret.js",
            "/v1/ui/modules/dms/.hidden.js",
            "/v1/ui/modules/dms/zzprobe.wasm",
            "/v1/ui/modules/nope.js",
            "/v1/ui/modules/zzprobe/zzprobe.js",
        ] {
            let r = get(bad).await.unwrap();
            assert_eq!(r.status().as_u16(), 404, "{bad}");
        }
        std::fs::remove_file(probe.join("zzprobe.js")).unwrap();
        std::fs::remove_file(probe.join(".hidden.js")).unwrap();
        let _ = std::fs::remove_dir(&probe);
        std::fs::remove_dir_all(&stray).unwrap();
        std::fs::remove_file(&secret).unwrap();
        // /v1/modules names the entry of a module's browser code (none for dms)
        let (code, v) = e.get("/v1/modules").await;
        assert_eq!(code, 200);
        let dms = v
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "dms")
            .unwrap();
        assert!(dms["ui"].is_null() && dms["i18n"].is_null(), "{dms}");
    })
}

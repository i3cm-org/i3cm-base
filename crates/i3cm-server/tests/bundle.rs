//! The published packages of `deploy/modules.lock.json` as the image bundles them. These tests
//! need the bundle the image build writes: the modules kept in `deploy/modules` plus the packages,
//! `cp -R deploy/modules <dir> && node tools/typecat/bundle.mjs deploy/modules.lock.json --out <dir>`,
//! named by `I3CM_TEST_BUNDLE`. They fetch nothing themselves and are ignored by default; run them
//! with `I3CM_TEST_BUNDLE=<dir> cargo test -p i3cm-server --test bundle -- --ignored`.

use i3cm_server::{EmbeddedDb, serve_with};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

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

fn db_url() -> String {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        std::thread::spawn(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                let url = db.database("bundle_test").await.unwrap();
                let st = db.pg.settings();
                *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn bundle() -> PathBuf {
    PathBuf::from(std::env::var("I3CM_TEST_BUNDLE").expect("set I3CM_TEST_BUNDLE to the bundled modules directory"))
}

/// The kernel catalog, as the image builds it.
fn kernel() -> PathBuf {
    let out = std::env::temp_dir().join(format!("i3cm-bundle-kernel-{}.json", std::process::id()));
    let st = Command::new("node")
        .arg(root().join("tools/typecat/typecat.mjs"))
        .arg(root().join("types"))
        .arg("--out")
        .arg(&out)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    out
}

/// The modules of the image before the packages: the modules kept in `deploy/modules` and the
/// copy of dms it carried then (`tests/fixtures/dms-copy`, no version, no code).
fn earlier_image() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("i3cm-bundle-earlier-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(root().join("deploy/modules")).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "json" || x == "wasm") {
            std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
        }
    }
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dms-copy/dms.json"), dir.join("dms.json")).unwrap();
    dir
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap())
}

/// dms and mail (which requires dms) are mandatory and their code loads; both are active in a
/// new tenant from its creation. A tenant of the earlier image, with the copied dms active and a
/// document in it, gets mail at the module sync of the first start, and dms moves to the
/// package's version with its document kept. Over the API both show as mandatory and active.
#[test]
#[ignore]
fn published_packages_are_mandatory_and_synced_into_tenants_of_the_earlier_image() {
    let bundle = bundle();
    rt().block_on(async {
        let kernel = kernel();
        let url = db_url();
        let name = |p: &str| format!("{p}-{}", uuid::Uuid::new_v4());
        // a tenant of the earlier image, with a document of the copied dms
        let before = Store::connect(&url, i3cm_server::install::load_model(&kernel, Some(&earlier_image())).unwrap(), 4).await.unwrap();
        assert!(before.model.catalog.modules.iter().all(|m| m.name != "mail"));
        let old = before.init_tenant(&name("old"), "admin").await.unwrap();
        assert!(before.module_active(old.tenant, "dms").await.unwrap());
        let (addr, t) = serve_with(before.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let http = reqwest::Client::new();
        let order = |addr: std::net::SocketAddr, token: String, title: &'static str| {
            let http = http.clone();
            async move {
                let r = http
                    .post(format!("http://{addr}/v1/orders"))
                    .bearer_auth(token)
                    .json(&json!({"ops": [{"op": "create", "types": {"dms:Document": {"title": title}}}]}))
                    .send()
                    .await
                    .unwrap();
                let code = r.status().as_u16();
                let v: Value = r.json().await.unwrap();
                assert_eq!(code, 200, "{v}");
            }
        };
        order(addr, old.token.to_string(), "Statutes").await;
        drop(t);

        // the image with the packages
        let model = i3cm_server::install::load_model(&kernel, Some(&bundle)).unwrap();
        for (m, requires) in [("dms", vec!["base"]), ("mail", vec!["base", "dms"])] {
            let def = model.catalog.modules.iter().find(|x| x.name == m).unwrap_or_else(|| panic!("{m} is bundled"));
            assert_eq!(def.mandatory, i3cm_core::catalog::Mandatory::Yes, "{m}");
            assert_eq!(def.requires, requires, "{m}");
        }
        let store = Store::connect(&url, model, 4).await.unwrap();
        let rt = i3cm_server::runtime(&store, &bundle).expect("the code of the packages loads");
        let new = store.init_tenant(&name("new"), "admin").await.unwrap();
        for m in ["tasks", "dms", "mail"] {
            assert!(store.module_active(new.tenant, m).await.unwrap(), "{m} in a new tenant");
        }
        // the tenant of the earlier image: the module sync sets mail up (its version recorded),
        // with the dms it requires, which moves to the package's version
        let c = store.client().await.unwrap();
        let version = |t: uuid::Uuid, m: &'static str| {
            let c = &c;
            async move {
                c.query_opt("SELECT version FROM module_version WHERE tenant_id=$1 AND name=$2", &[&t, &m])
                    .await
                    .unwrap()
                    .and_then(|r| r.get::<_, Option<String>>(0))
            }
        };
        let package = |m: &str| store.model.catalog.modules.iter().find(|x| x.name == m).and_then(|x| x.version.clone());
        assert!(package("dms").is_some() && package("mail").is_some(), "the packages name their versions");
        assert_eq!(version(old.tenant, "mail").await, None, "mail was never set up in the tenant of the earlier image");
        assert_ne!(version(old.tenant, "dms").await, package("dms"));
        let s = store.sync_modules(old.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        for m in ["tasks", "dms", "mail"] {
            assert!(store.module_active(old.tenant, m).await.unwrap(), "{m} after the sync: {s:?}");
            if m != "tasks" {
                assert_eq!(version(old.tenant, m).await, package(m), "{m}: {s:?}");
            }
        }
        let (addr, _t) = serve_with(store.clone(), Some(rt), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let docs: Value = http
            .get(format!("http://{addr}/v1/types/dms:Document/objects"))
            .bearer_auth(old.token.to_string())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(docs.as_array().is_some_and(|a| a.len() == 1), "the document of the copied dms is kept: {docs}");
        for token in [new.token.to_string(), old.token.to_string()] {
            order(addr, token.clone(), "Minutes").await;
            let mods: Value = http.get(format!("http://{addr}/v1/modules")).bearer_auth(&token).send().await.unwrap().json().await.unwrap();
            for m in ["dms", "mail"] {
                let e = mods.as_array().unwrap().iter().find(|x| x["name"] == m).unwrap();
                assert_eq!((e["mandatory"].as_bool(), e["active"].as_bool()), (Some(true), Some(true)), "{e}");
            }
        }
        // a second sync has nothing left to do
        let s = store.sync_modules(old.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
    });
}

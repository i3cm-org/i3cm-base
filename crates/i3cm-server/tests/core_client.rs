//! The drones' client (`i3cm-core-client`) against a real server: upload tokens, single uploads
//! and sessions, resume, renewal of a refused token, and tickets for existing content.

use i3cm_client::{Client, Order};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_core_client as cc;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use serde_json::json;
use std::sync::OnceLock;
use uuid::Uuid;

static DB_URL: OnceLock<String> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>> =
    std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = std::process::Command::new(&pg_ctl)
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
                    let url = db.database("core_client_test").await.unwrap();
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

fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog())
        .expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    c.types.push(
        serde_json::from_value(json!({"name": "f:File", "ns": "f", "local": "File", "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": {"mediaType": null}, "textTypes": []}))
        .unwrap(),
    );
    c.modules.push(serde_json::from_value(json!({"name": "f", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": []})).unwrap());
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    token: String,
    store: Store,
    dir: std::path::PathBuf,
}

async fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("i3cm-cc-{}", Uuid::new_v4()));
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&dir)
        .unwrap();
    let init = store
        .init_tenant(&format!("t-{}", Uuid::new_v4()), "admin")
        .await
        .unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let base = format!("http://{addr}");
    Env {
        admin: Client::new(&base, &init.token),
        base,
        token: init.token,
        store,
        dir,
    }
}

impl Env {
    async fn file(&self) -> Uuid {
        let mut o = Order::new();
        o.create("x", None, json!({"f:File": {"title": "x"}}));
        self.admin.order(&o).await.unwrap().created["x"]
    }

    async fn attach(&self, id: Uuid, ticket: &str) {
        let mut o = Order::new();
        o.content_ticket(id, ticket, "application/octet-stream", Some("f.bin"));
        self.admin.order(&o).await.unwrap();
    }

    fn drone(&self) -> cc::Client {
        let mut c = cc::Client::new(&self.base, &self.token);
        c.backoff = std::time::Duration::ZERO;
        c.single_limit = 1000;
        c.part_size = 2000;
        c
    }

    fn write(&self, name: &str, bytes: &[u8]) -> (std::path::PathBuf, String) {
        let p = self.dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        let sha = cc::sha256_file(&p).unwrap();
        (p, sha)
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap()
}

#[tokio::test]
async fn the_drone_client_uploads_with_tokens_and_tickets() {
    let env = env().await;
    // one request
    let (small, small_sha) = env.write("small.bin", b"a small file");
    let c = env.drone();
    let (p, s) = (small.clone(), small_sha.clone());
    let up = blocking(move || {
        c.upload(
            &p,
            &s,
            Some("text/plain"),
            Some("klein ä.txt"),
            None,
            &mut |_| {},
        )
    })
    .await
    .expect("single upload");
    assert!(
        up.ticket.starts_with("tk_") && up.sha256 == small_sha && up.size == 12,
        "{up:?}"
    );
    let f = env.file().await;
    env.attach(f, &up.ticket).await;
    assert_eq!(env.admin.get_content(f).await.unwrap(), b"a small file");

    // a session with three parts; the session id is heard
    let big: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let (bigp, big_sha) = env.write("big.bin", &big);
    let c = env.drone();
    let (p, s) = (bigp.clone(), big_sha.clone());
    let (up, opened) = blocking(move || {
        let mut opened = String::new();
        let up = c.upload(&p, &s, None, None, None, &mut |id| opened = id.to_string());
        (up, opened)
    })
    .await;
    let up = up.expect("session upload");
    assert!(!opened.is_empty());
    assert_eq!((up.sha256.as_str(), up.size), (big_sha.as_str(), 5000));
    let g = env.file().await;
    env.attach(g, &up.ticket).await;
    assert_eq!(env.admin.get_content(g).await.unwrap(), big);

    // resuming a session that is over (completed) opens a new one and still ends with a ticket
    let c = env.drone();
    let (p, s, o) = (bigp.clone(), big_sha.clone(), opened.clone());
    let again = blocking(move || c.upload(&p, &s, None, None, Some(&o), &mut |_| {}))
        .await
        .expect("resume of a finished session");
    assert_ne!(again.ticket, up.ticket);

    // resuming an interrupted session sends only the missing parts
    let c = env.drone();
    let t = blocking({
        let c = c.clone();
        move || c.post("/v1/upload-tokens", &json!({}), None).unwrap().body
    })
    .await;
    let url = t["url"].as_str().unwrap().to_string();
    let auth = format!("Upload {}", t["token"].as_str().unwrap());
    let http = reqwest::Client::new();
    let s: serde_json::Value = http
        .post(format!("{url}/sessions"))
        .header("authorization", &auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    let r = http
        .put(format!("{url}/sessions/{sid}/parts/2"))
        .header("authorization", &auth)
        .body(big[2000..4000].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let (p, s2, sid2) = (bigp.clone(), big_sha.clone(), sid.clone());
    let resumed = blocking(move || c.upload(&p, &s2, None, None, Some(&sid2), &mut |_| {}))
        .await
        .expect("resumed upload");
    assert_eq!(resumed.size, 5000);
    let h = env.file().await;
    env.attach(h, &resumed.ticket).await;
    assert_eq!(env.admin.get_content(h).await.unwrap(), big);

    // a ticket for content that exists already carries its checksum
    let c = env.drone();
    let fs = f.to_string();
    let t = blocking(move || c.content_ticket(&fs))
        .await
        .expect("content ticket");
    assert_eq!((t.sha256.as_str(), t.size), (small_sha.as_str(), 12));
    let k = env.file().await;
    env.attach(k, &t.ticket).await;
    assert_eq!(env.admin.get_content(k).await.unwrap(), b"a small file");

    // a used ticket is told apart
    let c = env.drone();
    let used = up.ticket.clone();
    let e = blocking(move || c.post("/v1/orders", &json!({"ops": [{"op": "content", "id": k, "ticket": used, "mediaType": "text/plain"}]}), None)).await.unwrap_err();
    assert!(cc::is_ticket_invalid(&e), "{e}");
}

/// The server refuses an upload token that has grown too old; the client takes a new one once and
/// the upload goes through.
#[tokio::test]
async fn the_drone_client_renews_a_refused_upload_token() {
    let env = env().await;
    let mut l = env.store.blob_limits();
    l.token_max_age = 1;
    env.store.set_blob_limits(l);
    let (p, sha) = env.write("a.bin", b"first");
    let c = env.drone();
    let c2 = c.clone();
    let (p1, s1) = (p.clone(), sha.clone());
    blocking(move || c2.upload(&p1, &s1, None, None, None, &mut |_| {}))
        .await
        .expect("first upload");
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let (p2, sha2) = env.write("b.bin", b"second");
    let up = blocking(move || c.upload(&p2, &sha2, None, None, None, &mut |_| {}))
        .await
        .expect("upload after renewal");
    assert!(up.ticket.starts_with("tk_"));
}

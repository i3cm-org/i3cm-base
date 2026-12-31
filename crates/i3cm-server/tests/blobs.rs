//! Blobs per tenant, upload tokens and pickup tickets, counted references and the collector.

use i3cm_client::{Client, Order};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::sync::OnceLock;
use uuid::Uuid;

static DB_URL: OnceLock<String> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>> = std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = std::process::Command::new(&pg_ctl).args(["stop", "-m", "immediate", "-D"]).arg(&data).output();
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
                    let url = db.database("blobs_test").await.unwrap();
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

/// The kernel catalog plus a module `f` with a file type.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    c.types.push(
        serde_json::from_value(json!({"name": "f:File", "ns": "f", "local": "File", "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": {"mediaType": null}, "textTypes": []}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "f", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": [
            {"name": "f:writer", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["f:File"], "room": "root"}]}
        ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    store: Store,
    tenant: Uuid,
    name: String,
    dir: std::path::PathBuf,
}

async fn env_in(dir: &std::path::Path) -> Env {
    let store = Store::connect(&db_url(), model(), 8).await.unwrap().with_files(dir).unwrap();
    let name = format!("t-{}", Uuid::new_v4());
    let init = store.init_tenant(&name, "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), base, store, tenant: init.tenant, name, dir: dir.to_path_buf() }
}

async fn env() -> Env {
    env_in(&std::env::temp_dir().join(format!("i3cm-blobs-{}", Uuid::new_v4()))).await
}

fn sha_hex(b: &[u8]) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b))
}

fn err_id(e: i3cm_client::ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

impl Env {
    async fn user(&self, profile: Option<&str>) -> Client {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        if let Some(p) = profile {
            self.admin.assign(p, id).await.unwrap();
        }
        let tok = self.admin.create_token(id).await.unwrap();
        Client::new(&self.base, &tok)
    }

    async fn file(&self) -> Uuid {
        let mut o = Order::new();
        o.create("x", None, json!({"f:File": {"title": "x"}}));
        self.admin.order(&o).await.unwrap().created["x"]
    }

    async fn attach(&self, c: &Client, id: Uuid, ticket: &str) -> Result<(), String> {
        let mut o = Order::new();
        o.content_ticket(id, ticket, "application/octet-stream", None);
        c.order(&o).await.map(|_| ()).map_err(err_id)
    }

    /// The counters of the tenant's blobs and a recount over the rows that name them.
    async fn refs_match(&self) -> (usize, Vec<String>) {
        let c = self.store.client().await.unwrap();
        let rows = c
            .query(
                "SELECT b.sha256, b.refs, \
                   (SELECT count(*) FROM content x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size) \
                 + (SELECT count(*) FROM wopi_buffer x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size) \
                 + (SELECT count(*) FROM pickup x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size) \
                 FROM tenant_blob b WHERE b.tenant_id=$1",
                &[&self.tenant],
            )
            .await
            .unwrap();
        let bad = rows
            .iter()
            .filter(|r| r.get::<_, i64>(1) != r.get::<_, i64>(2))
            .map(|r| format!("{}: {} vs {}", r.get::<_, String>(0), r.get::<_, i64>(1), r.get::<_, i64>(2)))
            .collect();
        (rows.len(), bad)
    }
}

async fn up(url: &str, token: &str, body: &[u8]) -> (u16, Value) {
    let r = reqwest::Client::new()
        .post(format!("{url}?single=1"))
        .header("authorization", format!("Upload {token}"))
        .body(body.to_vec())
        .send()
        .await
        .unwrap();
    let st = r.status().as_u16();
    (st, r.json().await.unwrap_or(Value::Null))
}

/// An upload token of an account that became a module's carrier after it was issued is refused
/// at the next upload: a carrier never holds a token.
#[tokio::test]
async fn an_upload_token_ends_when_its_account_becomes_a_carrier() {
    let env = env().await;
    let mut o = Order::new();
    o.create(
        "p",
        None,
        json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
    );
    let id = env.admin.order(&o).await.unwrap().created["p"];
    let u = Client::new(&env.base, &env.admin.create_token(id).await.unwrap());
    let t = u.upload_token().await.unwrap();
    let (url, tok) = (t["url"].as_str().unwrap().to_string(), t["token"].as_str().unwrap().to_string());
    assert_eq!(up(&url, &tok, b"before").await.0, 200);

    env.store
        .client()
        .await
        .unwrap()
        .execute(
            "INSERT INTO module_carrier (tenant_id, module, name, account) VALUES ($1, 'gone', 'gone:keeper', $2)",
            &[&env.tenant, &id],
        )
        .await
        .unwrap();
    let (st, v) = up(&url, &tok, b"after").await;
    assert_eq!((st, v["error_id"].as_str()), (401, Some("upload.bad_token")), "{v}");
}

/// 124: a token of another tenant, a too old and a forged one are refused before the database is
/// asked (a server whose database pool is closed still answers 401); the answer for content that
/// exists already looks like any other.
#[tokio::test]
async fn upload_tokens_are_checked_before_the_database() {
    let env = env().await;
    let t = env.admin.upload_token().await.unwrap();
    let (url, tok) = (t["url"].as_str().unwrap().to_string(), t["token"].as_str().unwrap().to_string());
    assert!(url.ends_with(&format!("/upload/{}", env.tenant)), "{url}");

    // a second server on the same instance whose database is gone
    let cut = Store::connect(&db_url(), model(), 2).await.unwrap().with_files(&env.dir).unwrap();
    let (addr, _task) = serve(cut.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    cut.pool.close();
    let cut_url = format!("http://{addr}/upload/{}", env.tenant);
    let other_url = format!("http://{addr}/upload/{}", Uuid::new_v4());
    let (p, s) = tok.split_once('.').unwrap();
    let mut sig: Vec<char> = s.chars().collect();
    sig[3] = if sig[3] == 'A' { 'B' } else { 'A' };
    let forged = format!("{p}.{}", sig.into_iter().collect::<String>());
    assert_eq!(up(&cut_url, &forged, b"x").await, (401, up(&cut_url, &forged, b"x").await.1));
    assert_eq!(up(&cut_url, &forged, b"x").await.1["error_id"], "upload.bad_token");
    assert_eq!(up(&other_url, &tok, b"x").await.1["error_id"], "upload.wrong_tenant");
    assert_eq!(up(&cut_url, "garbage", b"x").await.1["error_id"], "upload.bad_token");
    // with a valid token the same server needs its database
    assert!(up(&cut_url, &tok, b"x").await.0 >= 500);

    // too old: the maximum age is a setting of the server
    let mut l = env.store.blob_limits();
    l.token_max_age = 1;
    env.store.set_blob_limits(l.clone());
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let (st, v) = up(&url, &tok, b"x").await;
    assert_eq!((st, v["error_id"].as_str()), (401, Some("upload.token_expired")), "{v}");
    l.token_max_age = 3600;
    env.store.set_blob_limits(l);

    // the same content twice: the answers differ only in the ticket
    let t = env.admin.upload_token().await.unwrap();
    let (url, tok) = (t["url"].as_str().unwrap().to_string(), t["token"].as_str().unwrap().to_string());
    let (s1, a) = up(&url, &tok, b"same").await;
    let (s2, b) = up(&url, &tok, b"same").await;
    assert_eq!((s1, s2), (200, 200));
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&a), keys(&b));
    assert_eq!((a["sha256"].clone(), a["size"].clone()), (b["sha256"].clone(), b["size"].clone()));
    assert_ne!(a["ticket"], b["ticket"]);
}

/// 125: the hash alone attaches nothing; a ticket counts once, also for two orders at the same
/// time; a failed order keeps it; another tenant's ticket is `ticket.invalid`; `content/ticket`
/// needs read; an account at its limit of bytes not yet attached or of tickets is refused, others
/// go on.
#[tokio::test]
async fn tickets_are_attached_once() {
    let env = env().await;
    let (f1, f2) = (env.file().await, env.file().await);
    let data = b"ticket bytes";
    let t = env.admin.upload(data).await.unwrap();

    // the hash is not a ticket
    let r: Result<Value, _> = env
        .admin
        .post_value("/orders", &json!({"ops": [{"op": "content", "id": f1, "sha256": sha_hex(data), "mediaType": "text/plain"}]}))
        .await;
    assert_eq!(err_id(r.unwrap_err()), "content.source");
    let mut o = Order::new();
    o.content_ticket(f1, &sha_hex(data), "text/plain", None);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "ticket.invalid");

    // two orders at once: one gets it
    let (a, b) = tokio::join!(env.attach(&env.admin, f1, &t), env.attach(&env.admin, f2, &t));
    let mut res = vec![a, b];
    res.sort();
    assert_eq!(res, vec![Ok(()), Err("ticket.invalid".to_string())], "exactly one order takes the ticket");

    // a failed order leaves the ticket valid
    let t2 = env.admin.upload(b"second").await.unwrap();
    let mut o = Order::new();
    o.content_ticket(f1, &t2, "text/plain", None);
    o.update(f1, json!({"f:File": {"nope": 1}}));
    assert!(env.admin.order(&o).await.is_err());
    env.attach(&env.admin, f2, &t2).await.unwrap();
    assert_eq!(env.admin.get_content(f2).await.unwrap(), b"second");

    // a ticket of another tenant
    let other = env_in(&env.dir).await;
    let foreign = other.admin.upload(b"foreign").await.unwrap();
    assert_eq!(env.attach(&env.admin, f1, &foreign).await, Err("ticket.invalid".into()));

    // content/ticket needs read; the new ticket attaches the same content elsewhere
    let nobody = env.user(None).await;
    let r: Result<Value, _> = nobody.post_value(&format!("/objects/{f2}/content/ticket"), &json!({})).await;
    assert_eq!(r.unwrap_err().status(), Some(404));
    let again = env.admin.content_ticket(f2).await.unwrap();
    env.attach(&env.admin, f1, &again).await.unwrap();
    assert_eq!(env.admin.get_content(f1).await.unwrap(), b"second");

    // limits per account: bytes not yet attached (uploads over several tokens, open sessions)
    let mut l = env.store.blob_limits();
    l.staged_per_account = 100;
    l.tickets_per_account = 2;
    env.store.set_blob_limits(l);
    let u1 = env.user(None).await;
    let u2 = env.user(None).await;
    u1.upload(&[1u8; 60]).await.unwrap();
    assert_eq!(err_id(u1.upload(&[2u8; 60]).await.unwrap_err()), "upload.staging_full");
    let t = u1.upload_token().await.unwrap();
    let (url, tok) = (t["url"].as_str().unwrap().to_string(), t["token"].as_str().unwrap().to_string());
    let s: Value = reqwest::Client::new()
        .post(format!("{url}/sessions"))
        .header("authorization", format!("Upload {tok}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let r = reqwest::Client::new()
        .put(format!("{url}/sessions/{}/parts/1", s["id"].as_str().unwrap()))
        .header("authorization", format!("Upload {tok}"))
        .body(vec![3u8; 50])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);
    u2.upload(&[4u8; 60]).await.expect("another account goes on");
    // tickets for existing content per account
    env.admin.content_ticket(f1).await.unwrap();
    env.admin.content_ticket(f1).await.unwrap();
    assert_eq!(err_id(env.admin.content_ticket(f1).await.unwrap_err()), "ticket.too_many");
    let (_, bad) = env.refs_match().await;
    assert!(bad.is_empty(), "{bad:?}");
}

/// A request of an upload session with `Authorization: Upload <token>`: status and answer.
async fn session_req(method: reqwest::Method, url: &str, token: &str, body: Vec<u8>) -> (u16, Value) {
    let r = reqwest::Client::new().request(method, url).header("authorization", format!("Upload {token}")).body(body).send().await.unwrap();
    let st = r.status().as_u16();
    (st, r.json().await.unwrap_or(Value::Null))
}

/// Url and token of a fresh upload token of `c`.
async fn token_of(c: &Client) -> (String, String) {
    let t = c.upload_token().await.unwrap();
    (t["url"].as_str().unwrap().to_string(), t["token"].as_str().unwrap().to_string())
}

/// A part sent again: the same bytes answer as the first time and change nothing, other bytes
/// (of the same or another size) are `upload.part_conflict`; the session completes with the
/// bytes received first.
#[tokio::test]
async fn a_part_is_kept_once() {
    use reqwest::Method;
    let env = env().await;
    let (url, tok) = token_of(&env.admin).await;
    let (st, s) = session_req(Method::POST, &format!("{url}/sessions"), &tok, vec![]).await;
    assert_eq!(st, 200, "{s}");
    let sid = s["id"].as_str().unwrap().to_string();
    let part = |n: i32| format!("{url}/sessions/{sid}/parts/{n}");
    let first = session_req(Method::PUT, &part(1), &tok, b"first part ".to_vec()).await;
    assert_eq!(first.0, 200, "{}", first.1);
    assert_eq!(session_req(Method::PUT, &part(1), &tok, b"first part ".to_vec()).await, first, "an identical repeat");
    for other in [b"other bytes".to_vec(), b"short".to_vec(), b"a longer other part".to_vec()] {
        let (st, v) = session_req(Method::PUT, &part(1), &tok, other).await;
        assert_eq!((st, v["error_id"].as_str()), (409, Some("upload.part_conflict")), "{v}");
    }
    assert_eq!(session_req(Method::PUT, &part(2), &tok, b"second".to_vec()).await.0, 200);
    let (_, info) = session_req(Method::GET, &format!("{url}/sessions/{sid}"), &tok, vec![]).await;
    assert_eq!(info["bytes"], json!(17), "{info}");
    let (st, done) = session_req(Method::POST, &format!("{url}/sessions/{sid}/complete"), &tok, br#"{"parts": 2}"#.to_vec()).await;
    assert_eq!(st, 200, "{done}");
    assert_eq!(done["sha256"], json!(sha_hex(b"first part second")));
    let left: Vec<_> = std::fs::read_dir(env.dir.join("tmp")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.is_empty(), "repeated and refused parts leave no copies: {left:?}");
}

/// The owner releases a ticket or a session it no longer needs: the bytes no longer count against
/// `upload.staging_full`, a second release is no error, a released ticket or session is not used
/// afterwards, another account is refused, and releasing an attached ticket touches nothing.
#[tokio::test]
async fn tickets_and_sessions_are_released_by_their_owner() {
    use reqwest::Method;
    let env = env().await;
    let mut l = env.store.blob_limits();
    l.staged_per_account = 100;
    env.store.set_blob_limits(l);
    let u1 = env.user(None).await;
    let u2 = env.user(None).await;
    let release = |c: &Client, t: &str| {
        let (c, body) = (c.clone(), json!({"ticket": t}));
        async move { c.post_value("/tickets/release", &body).await }
    };

    // tickets
    let t1 = u1.upload(&[1u8; 60]).await.unwrap();
    assert_eq!(err_id(u1.upload(&[2u8; 60]).await.unwrap_err()), "upload.staging_full");
    let e = release(&u2, &t1).await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(404), Some("rights.denied")), "another account");
    assert_eq!(release(&u1, &t1).await.unwrap(), json!({"released": true}));
    assert_eq!(release(&u1, &t1).await.unwrap(), json!({"released": false}), "a second release");
    let t2 = u1.upload(&[2u8; 60]).await.expect("the released bytes no longer count");
    let f = env.file().await;
    assert_eq!(env.attach(&env.admin, f, &t1).await, Err("ticket.invalid".into()), "a released ticket attaches nothing");
    env.attach(&env.admin, f, &t2).await.unwrap();
    assert_eq!(release(&u1, &t2).await.unwrap(), json!({"released": false}), "an attached ticket");
    assert_eq!(env.admin.get_content(f).await.unwrap(), vec![2u8; 60], "its content stays");
    // a ticket of another tenant is not found there and stays valid in its own
    let other = env_in(&env.dir).await;
    let foreign = other.admin.upload(b"foreign").await.unwrap();
    assert_eq!(release(&env.admin, &foreign).await.unwrap(), json!({"released": false}));
    let g = other.file().await;
    other.attach(&other.admin, g, &foreign).await.expect("untouched by the other tenant");
    let e = release(&u1, "not-a-ticket").await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(400), Some("request.invalid")));
    // a ticket for existing content counts in ticket.too_many until released
    let mut l = env.store.blob_limits();
    l.tickets_per_account = 1;
    env.store.set_blob_limits(l);
    let ct = env.admin.content_ticket(f).await.unwrap();
    assert_eq!(err_id(env.admin.content_ticket(f).await.unwrap_err()), "ticket.too_many");
    assert_eq!(release(&env.admin, &ct).await.unwrap(), json!({"released": true}));
    env.admin.content_ticket(f).await.expect("the released ticket no longer counts");

    // sessions
    let (url, tok) = token_of(&u1).await;
    let (_, s) = session_req(Method::POST, &format!("{url}/sessions"), &tok, vec![]).await;
    let sid = s["id"].as_str().unwrap().to_string();
    let at = format!("{url}/sessions/{sid}");
    assert_eq!(session_req(Method::PUT, &format!("{at}/parts/1"), &tok, vec![3u8; 60]).await.0, 200);
    assert_eq!(err_id(u1.upload(&[4u8; 60]).await.unwrap_err()), "upload.staging_full");
    let (url2, tok2) = token_of(&u2).await;
    let (st, v) = session_req(Method::DELETE, &format!("{url2}/sessions/{sid}"), &tok2, vec![]).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("rights.denied")), "another account: {v}");
    assert!(env.dir.join("staging").join(format!("session-{sid}")).is_dir());
    assert_eq!(session_req(Method::DELETE, &at, &tok, vec![]).await, (200, json!({"id": sid, "released": true})));
    assert!(!env.dir.join("staging").join(format!("session-{sid}")).exists(), "the parts go at once");
    assert_eq!(session_req(Method::DELETE, &at, &tok, vec![]).await, (200, json!({"id": sid, "released": false})));
    let (st, v) = session_req(Method::PUT, &format!("{at}/parts/2"), &tok, vec![5u8; 10]).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("upload.session_not_found")), "{v}");
    let (st, v) = session_req(Method::POST, &format!("{at}/complete"), &tok, br#"{"parts": 1}"#.to_vec()).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("upload.session_not_found")), "{v}");
    u1.upload(&[4u8; 60]).await.expect("the released session no longer counts");
    let (_, bad) = env.refs_match().await;
    assert!(bad.is_empty(), "{bad:?}");
}

/// 126: the same content in two tenants lies twice; purging one tenant leaves the other's
/// content readable; the counters match a recount after many random operations.
#[tokio::test]
async fn blobs_are_kept_per_tenant_and_counted() {
    let env = env().await;
    let other = env_in(&env.dir).await;
    let data = b"shared bytes";
    let (fa, fb) = (env.file().await, other.file().await);
    let ta = env.admin.upload(data).await.unwrap();
    env.attach(&env.admin, fa, &ta).await.unwrap();
    let tb = other.admin.upload(data).await.unwrap();
    other.attach(&other.admin, fb, &tb).await.unwrap();
    let fs = env.store.files().unwrap();
    let pa = fs.tenant_blob_path(env.tenant, &sha_hex(data), data.len() as i64);
    let pb = fs.tenant_blob_path(other.tenant, &sha_hex(data), data.len() as i64);
    assert!(pa.is_file() && pb.is_file() && pa != pb);
    env.store.purge_tenant(&other.name, Some(&other.name), "test").await.unwrap();
    assert!(!fs.tenant_blob_dir(other.tenant).exists(), "the purged tenant's blobs are gone");
    assert_eq!(env.admin.get_content(fa).await.unwrap(), data);

    // random operations: uploads, attachments, new tickets, deletions for good
    let mut files = vec![fa];
    let mut tickets: Vec<String> = vec![];
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for i in 0..300 {
        match next() % 5 {
            0 => tickets.push(env.admin.upload(format!("v{}", next() % 7).as_bytes()).await.unwrap()),
            1 if !tickets.is_empty() => {
                let t = tickets.remove((next() as usize) % tickets.len());
                let f = files[(next() as usize) % files.len()];
                env.attach(&env.admin, f, &t).await.unwrap();
            }
            2 => files.push(env.file().await),
            3 if files.len() > 1 => {
                let f = files.remove(1 + (next() as usize) % (files.len() - 1));
                env.store.purge_object(&env.name, f, Some(&env.name), "test").await.unwrap();
            }
            _ => {
                let f = files[(next() as usize) % files.len()];
                if env.admin.get_content(f).await.is_ok() {
                    tickets.push(env.admin.content_ticket(f).await.unwrap_or_default());
                    tickets.retain(|t| !t.is_empty());
                }
            }
        }
        if i % 100 == 99 {
            let mut l = env.store.blob_limits();
            l.tickets_per_account = 100_000;
            env.store.set_blob_limits(l);
        }
    }
    let (n, bad) = env.refs_match().await;
    assert!(n > 1, "blobs counted: {n}");
    assert!(bad.is_empty(), "counters differ from a recount: {bad:?}");
}

/// 127: the collector removes only blobs with no reference after the grace period, keeps its
/// budget, corrects a counter that is too low instead of deleting, frees the blobs of expired
/// tickets, runs once per instance, removes files without a row with `files`, and names no
/// checksum in its errors.
#[tokio::test]
async fn the_collector_removes_only_unreferenced_blobs() {
    let env = env().await;
    let fs = env.store.files().unwrap();
    let mut l = env.store.blob_limits();
    l.gc_grace = 1;
    env.store.set_blob_limits(l.clone());
    let c = env.store.client().await.unwrap();

    // an attached blob stays; a blob whose ticket expired goes after the grace period
    let f = env.file().await;
    let kept = b"attached";
    let t = env.admin.upload(kept).await.unwrap();
    env.attach(&env.admin, f, &t).await.unwrap();
    let gone = b"expires";
    env.admin.upload(gone).await.unwrap();
    let pg = fs.tenant_blob_path(env.tenant, &sha_hex(gone), gone.len() as i64);
    let pk = fs.tenant_blob_path(env.tenant, &sha_hex(kept), kept.len() as i64);
    c.execute(
        "UPDATE pickup SET expires_at = now() - interval '1 second' WHERE tenant_id=$1 AND sha256=$2",
        &[&env.tenant, &sha_hex(gone)],
    )
    .await
    .unwrap();
    let r = env.store.gc_blobs(Some(env.tenant), false).await.unwrap();
    assert_eq!(r["removed"], 0, "within the grace period: {r}");
    assert!(pg.is_file());
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let r = env.store.gc_blobs(Some(env.tenant), false).await.unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    assert!(!pg.is_file() && pk.is_file());

    // uploading the same content again brings it back with a fresh counter
    let t = env.admin.upload(gone).await.unwrap();
    assert!(pg.is_file());
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    env.store.gc_blobs(Some(env.tenant), false).await.unwrap();
    assert!(pg.is_file(), "a valid ticket keeps its blob");
    env.attach(&env.admin, f, &t).await.unwrap();

    // a counter too low is corrected, nothing is removed
    c.execute(
        "UPDATE tenant_blob SET refs=0, unref_at = now() - interval '1 hour' WHERE tenant_id=$1 AND sha256=$2",
        &[&env.tenant, &sha_hex(kept)],
    )
    .await
    .unwrap();
    let r = env.store.gc_blobs(Some(env.tenant), false).await.unwrap();
    assert_eq!((r["mismatches"].as_u64(), r["removed"].as_u64()), (Some(1), Some(0)), "{r}");
    assert!(pk.is_file());
    let (_, bad) = env.refs_match().await;
    assert!(bad.is_empty(), "{bad:?}");

    // the budget: none left, nothing removed
    env.admin.upload(b"budget").await.unwrap();
    c.execute("DELETE FROM pickup WHERE tenant_id=$1 AND sha256=$2", &[&env.tenant, &sha_hex(b"budget")]).await.unwrap();
    c.execute("UPDATE tenant_blob SET unref_at = now() - interval '1 hour' WHERE tenant_id=$1 AND refs=0", &[&env.tenant]).await.unwrap();
    let mut lb = l.clone();
    lb.gc_budget = std::time::Duration::ZERO;
    env.store.set_blob_limits(lb);
    let r = env.store.gc_blobs(Some(env.tenant), false).await.unwrap();
    assert_eq!((r["removed"].as_u64(), r["unfinishedTenants"].as_u64()), (Some(0), Some(1)), "{r}");
    env.store.set_blob_limits(l.clone());

    // one run per instance
    let guard = env.store.client().await.unwrap();
    guard.execute("SELECT pg_advisory_lock($1)", &[&0x6933_636d_6763_0002i64]).await.unwrap();
    assert_eq!(env.store.gc_blobs(Some(env.tenant), false).await.unwrap()["skipped"], true);
    guard.execute("SELECT pg_advisory_unlock($1)", &[&0x6933_636d_6763_0002i64]).await.unwrap();
    let r = env.store.gc_blobs(Some(env.tenant), false).await.unwrap();
    assert_eq!(r["removed"], 1, "{r}");

    // a file without a row goes with `files` once it is older than the grace period
    let stray = fs.tenant_blob_path(env.tenant, &"ab".repeat(32), 3);
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    std::fs::write(&stray, b"abc").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&stray)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
        .unwrap();
    let r = env.store.gc_blobs(Some(env.tenant), true).await.unwrap();
    assert_eq!(r["strayFiles"], 1, "{r}");
    assert!(!stray.exists() && pk.is_file());

    // errors name no checksum
    let mut o = Order::new();
    o.content_ticket(f, "tk_nothing", "text/plain", None);
    let e = format!("{:?}", env.admin.order(&o).await.unwrap_err());
    assert!(!e.contains(&sha_hex(kept)) && !e.contains(&sha_hex(gone)), "{e}");
    let (_, bad) = env.refs_match().await;
    assert!(bad.is_empty(), "{bad:?}");
}

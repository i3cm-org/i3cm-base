//! Redaction: values replaced in every version (attributes, texts, content), the object frozen
//! (also an account, confirmed), the log without old values, tickets and autosaves dropped,
//! replaced blobs removed at once where nothing else names them, the operator route, and the
//! transaction of `purge-object`.

use i3cm_client::{Client, ClientError, Order};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use i3cm_store::redact::Redaction;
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
                    let url = db.database("redact_test").await.unwrap();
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

/// The kernel catalog plus a module `r`: documents with content, a required unique `code`, a
/// title, a text that is content (`r:body`) and a derived one (`r:md`); pages as parts of a
/// document.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let attr = |name: &str, required: bool, unique: bool| json!({"name": name, "vt": {"kind": "string"}, "required": required, "list": false, "indexed": true, "unique": unique, "searchable": "A"});
    let ty = |name: &str, extends: Option<&str>, attrs: Vec<Value>, content: Value, texts: &[&str]| {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": extends, "attributes": attrs,
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": content,
            "textTypes": texts}))
        .unwrap()
    };
    c.types.push(ty(
        "r:Doc",
        None,
        vec![attr("title", false, false), attr("code", true, true)],
        json!({"mediaType": null}),
        &["r:body", "r:md"],
    ));
    c.types.push(ty("r:SubDoc", Some("r:Doc"), vec![], json!({"mediaType": null}), &[]));
    c.types.push(ty("r:Page", None, vec![attr("title", false, false)], Value::Null, &[]));
    c.types.push(ty("r:Tag", None, vec![attr("label", false, false)], Value::Null, &[]));
    c.types.push(ty("r:Pdf", None, vec![attr("title", false, false)], json!({"mediaType": "application/pdf"}), &[]));
    for (name, derived) in [("r:body", false), ("r:md", true)] {
        c.text_types.push(
            serde_json::from_value(json!({"name": name, "mediaType": "text/plain", "owner": "r:Doc", "grep": true, "derived": derived}))
                .unwrap(),
        );
    }
    c.references.push(
        serde_json::from_value(json!({"name": "r:Page.doc", "holder": {"type": "r:Page", "end": "doc", "min": 0, "max": 1},
            "target": {"type": "r:Doc", "end": "pages", "min": 0, "max": null}, "partOf": true, "ordered": false, "mutual": false}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "r", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": []}))
            .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    admin_id: Uuid,
    base: String,
    store: Store,
    tenant: Uuid,
}

async fn store() -> Store {
    Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-redact-{}", Uuid::new_v4())))
        .unwrap()
}

async fn env_on(store: Store) -> Env {
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), admin_id: init.admin_account, base, store, tenant: init.tenant }
}

async fn env() -> Env {
    env_on(store().await).await
}

/// A word of its own per test, so the search over every table finds only what the test wrote.
fn word() -> String {
    format!("geheim{}", Uuid::new_v4().simple())
}

fn sha_hex(data: &[u8]) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(data))
}

fn err_id(e: ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

impl Env {
    /// A document with content and the text `r:body`.
    async fn doc(&self, title: &str, code: &str, data: &[u8]) -> Uuid {
        let mut o = Order::new();
        o.create("d", None, json!({"r:Doc": {"title": title, "code": code}}));
        o.content("d", data, "text/plain", Some("d.txt"));
        o.text("d", "r:body", title);
        self.admin.order(&o).await.unwrap().created["d"]
    }

    async fn redact(&self, body: Value, confirm: bool) -> Result<Value, String> {
        let r = Redaction::parse(&body).map_err(|e| e.error_id)?;
        self.store.redact(self.tenant, &r, confirm, "test").await.map_err(|e| e.error_id)
    }

    /// Rows of the tenant in any table that hold `w` anywhere (text of the whole row).
    async fn rows_with(&self, w: &str) -> Vec<String> {
        let c = self.store.client().await.unwrap();
        let tables: Vec<String> = c
            .query("SELECT table_name::text FROM information_schema.columns WHERE table_schema = current_schema() AND column_name = 'tenant_id' ORDER BY 1", &[])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut out = vec![];
        for t in tables {
            let n: i64 = c
                .query_one(
                    &format!("SELECT count(*) FROM \"{t}\" x WHERE x.tenant_id=$1 AND x::text LIKE '%' || $2 || '%'"),
                    &[&self.tenant, &w],
                )
                .await
                .unwrap()
                .get(0);
            if n > 0 {
                out.push(format!("{t}: {n}"));
            }
        }
        out
    }
}

/// 129: after the redaction every version, text and the content give the replacements; no row of
/// the tenant holds the old values; the object is frozen and `_version` rose; the log holds no old
/// value; a required attribute without replacement, an unknown attribute and a wrong value are
/// refused; a ticket on the old content no longer holds; a second redaction of the frozen object
/// works and is a version again.
#[tokio::test]
async fn every_version_holds_the_replacement() {
    let env = env().await;
    let w = word();
    let code = format!("C-{}", Uuid::new_v4().simple());
    let d = env.doc(&format!("{w} one"), &code, format!("{w} bytes one").as_bytes()).await;
    let mut o = Order::new();
    o.update(d, json!({"r:Doc": {"title": format!("{w} two")}}));
    let mut keyed = Order::new();
    keyed.update(d, json!({"r:Doc": {"title": format!("{w} keyed")}}));
    env.admin.order_with_key(&keyed, &format!("k-{w}")).await.unwrap();
    let keyed: i64 = env
        .store
        .client()
        .await
        .unwrap()
        .query_one(
            "SELECT count(*) FROM idempotency WHERE tenant_id=$1 AND response::text LIKE '%' || $2 || '%'",
            &[&env.tenant, &d.to_string()],
        )
        .await
        .unwrap()
        .get(0);
    assert!(keyed >= 1, "the keyed order's answer names the object");
    o.content(d, format!("{w} bytes two").as_bytes(), "text/plain", Some(&format!("{w}.txt")));
    o.text(d, "r:body", &format!("{w} body two"));
    o.text(d, "r:md", &format!("{w} md"));
    env.admin.order(&o).await.unwrap();
    let before = env.admin.get_object(d, None).await.unwrap();
    let versions: Vec<i64> = env.admin.versions(d).await.unwrap().iter().map(|v| v.version).collect();
    assert!(versions.len() >= 2, "{versions:?}");
    let old_ticket = env.admin.content_ticket(d).await.unwrap();
    let up = env.admin.upload_with(b"redacted", Some("text/plain"), Some("r.txt")).await.unwrap();

    // refused before anything is written
    for (body, want) in [
        (json!({"object": d, "reason": "r", "attributes": {"r:Doc.code": null}}), "redact.required"),
        (json!({"object": d, "reason": "r", "attributes": {"r:Doc.nope": "x"}}), "redact.unknown_attribute"),
        (json!({"object": d, "reason": "r", "attributes": {"r:Page.title": "x"}}), "redact.unknown_attribute"),
        (json!({"object": d, "reason": "r", "texts": {"r:none": "x"}}), "redact.unknown_attribute"),
        (json!({"object": d, "reason": "r", "attributes": {"r:Doc.code": 5}}), "redact.invalid_value"),
        (json!({"object": d, "reason": "r", "attributes": {"r:Doc.title": "a", "r:SubDoc.title": "b"}}), "redact.bad_input"),
        (json!({"object": d, "reason": "r", "texts": {"r:body": 5}}), "redact.invalid_value"),
        (json!({"object": d, "attributes": {"r:Doc.title": "x"}}), "redact.reason_required"),
        (json!({"object": Uuid::new_v4(), "reason": "r", "attributes": {"r:Doc.title": "x"}}), "object.not_found"),
    ] {
        assert_eq!(env.redact(body.clone(), false).await.unwrap_err(), want, "{body}");
    }
    assert!(!env.admin.get_object(d, None).await.unwrap().frozen, "nothing written");

    let res = env
        .redact(
            json!({"object": d, "reason": "court order", "attributes": {"r:Doc.title": "xxx"}, "texts": {"r:body": "[removed]", "r:md": null},
                "content": {"ticket": up["ticket"], "deleteBlob": false}}),
            false,
        )
        .await
        .unwrap();
    let red = &res["redacted"];
    assert_eq!(red["alreadyFrozen"], false, "{res}");
    assert_eq!(red["frozen"], json!([d]));
    assert!(red.get("blobShared").is_none(), "only with deleteBlob: {res}");
    assert!(red["answersDropped"].as_i64().unwrap() >= keyed, "the stored answers naming the object or a part went: {res}");
    let left: i64 = env
        .store
        .client()
        .await
        .unwrap()
        .query_one(
            "SELECT count(*) FROM idempotency WHERE tenant_id=$1 AND response::text LIKE '%' || $2 || '%'",
            &[&env.tenant, &d.to_string()],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(left, 0);
    assert!(!res.to_string().contains(&sha_hex(format!("{w} bytes one").as_bytes())), "no hash in the answer");

    for v in &versions {
        let at = env.admin.get_object(d, Some(*v)).await.unwrap();
        assert_eq!(at.attr("title"), Some(&json!("xxx")), "version {v}");
        assert_eq!(env.admin.get_content_at(d, *v).await.unwrap(), b"redacted", "version {v}");
        assert_eq!(env.admin.get_text_at(d, "r:body", *v).await.unwrap(), "[removed]", "version {v}");
    }
    let now = env.admin.get_object(d, None).await.unwrap();
    assert!(now.frozen, "frozen");
    assert!(now.version > before.version, "_version rose: {} > {}", now.version, before.version);
    assert!(!now.texts.contains(&"r:md".to_string()), "the text ended in every version");
    assert_eq!(now.attr("code"), Some(&json!(code)), "other attributes stay");
    assert_eq!(env.rows_with(&w).await, Vec::<String>::new(), "no row of the tenant holds an old value");

    // the log: the replacements, the reason and the transaction; no old value
    let c = env.store.client().await.unwrap();
    let row = c
        .query_one(
            "SELECT summary, txn, who FROM purge_log WHERE tenant_id=$1 AND kind='redact' AND target=$2",
            &[&env.tenant, &d.to_string()],
        )
        .await
        .unwrap();
    let (summary, txn, who): (Value, Option<i64>, String) = (row.get(0), row.get(1), row.get(2));
    assert_eq!(txn, red["txn"].as_i64(), "the log names the transaction");
    assert_eq!(who, "test");
    assert_eq!(summary["values"]["t_r_doc"], json!({"title": "xxx"}));
    assert_eq!(summary["values"]["content"]["sha256"], json!(sha_hex(b"redacted")));
    assert_eq!(summary["texts"], json!({"r:body": "[removed]", "r:md": null}));
    assert_eq!(summary["reason"], "court order");
    assert!(!summary.to_string().contains(&w), "{summary}");
    let f: String =
        c.query_one("SELECT function FROM txn WHERE tenant_id=$1 AND id=$2", &[&env.tenant, &txn.unwrap()]).await.unwrap().get(0);
    assert_eq!(f, "redact");

    // the ticket on the old content no longer holds
    let other_code = format!("D-{}", Uuid::new_v4().simple());
    let other = env.doc("other", &other_code, b"other").await;
    let mut o = Order::new();
    o.content_ticket(other, &old_ticket, "text/plain", None);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "ticket.invalid");

    // the frozen object refuses writing; a second redaction is a version again
    let mut o = Order::new();
    o.update(d, json!({"r:Doc": {"title": "again"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.frozen");
    // a replacement another object holds at a unique attribute
    assert_eq!(
        env.redact(json!({"object": d, "reason": "r", "attributes": {"r:Doc.code": other_code}}), false).await.unwrap_err(),
        "value.not_unique"
    );
    let res = env.redact(json!({"object": d, "reason": "second", "attributes": {"r:Doc.code": "C-redacted"}}), false).await.unwrap();
    assert_eq!(res["redacted"]["alreadyFrozen"], true);
    let again = env.admin.get_object(d, None).await.unwrap();
    assert!(again.version > now.version && again.frozen_version == now.frozen_version, "a version, frozen as before");
    assert_eq!(again.attr("code"), Some(&json!("C-redacted")));
}

/// `deleteBlob`: a replaced blob nothing else names goes at once (row and file); one another
/// object still uses stays and the answer says `blobShared`; tickets on the replaced blobs and the
/// object's autosaves are dropped either way.
#[tokio::test]
async fn delete_blob_removes_what_nothing_else_names() {
    let env = env().await;
    let w = word();
    let alone = format!("{w} alone");
    let shared = format!("{w} shared");
    let a = env.doc("a", &format!("A-{w}"), alone.as_bytes()).await;
    let b = env.doc("b", &format!("B-{w}"), shared.as_bytes()).await;
    let _c = env.doc("c", &format!("C-{w}"), shared.as_bytes()).await;
    let ticket_a = env.admin.content_ticket(a).await.unwrap();
    // an autosave of the office for `a` (as the office leaves one)
    let pg = env.store.client().await.unwrap();
    pg.execute(
        "INSERT INTO wopi_buffer (tenant_id, object_id, sha256, size, media_type, lease_id, account) VALUES ($1,$2,$3,$4,'text/plain','l',$5)",
        &[&env.tenant, &a, &sha_hex(alone.as_bytes()), &(alone.len() as i64), &env.admin_id],
    )
    .await
    .unwrap();
    assert!(env.store.blob_file(env.tenant, &sha_hex(alone.as_bytes()), alone.len() as i64).is_some());

    let up = env.admin.upload(b"gone").await.unwrap();
    let res = env
        .redact(json!({"object": a, "reason": "r", "content": {"ticket": up, "deleteBlob": true, "mediaType": "text/plain"}}), false)
        .await
        .unwrap();
    let red = &res["redacted"];
    assert_eq!((red["blobsDeleted"].as_u64(), red["blobShared"].as_bool()), (Some(1), Some(false)), "{res}");
    assert_eq!((red["ticketsDropped"].as_u64(), red["autosavesDropped"].as_u64()), (Some(1), Some(1)), "{res}");
    assert!(env.store.blob_file(env.tenant, &sha_hex(alone.as_bytes()), alone.len() as i64).is_none(), "the file is gone");
    let n: i64 = pg
        .query_one("SELECT count(*) FROM tenant_blob WHERE tenant_id=$1 AND sha256=$2", &[&env.tenant, &sha_hex(alone.as_bytes())])
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0, "the row is gone");
    let mut o = Order::new();
    o.content_ticket(b, &ticket_a, "text/plain", None);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "ticket.invalid");
    assert_eq!(env.admin.get_content(a).await.unwrap(), b"gone");

    let up = env.admin.upload(b"gone too").await.unwrap();
    let res = env
        .redact(json!({"object": b, "reason": "r", "content": {"ticket": up, "deleteBlob": true, "mediaType": "text/plain"}}), false)
        .await
        .unwrap();
    assert_eq!((res["redacted"]["blobsDeleted"].as_u64(), res["redacted"]["blobShared"].as_bool()), (Some(0), Some(true)), "{res}");
    assert!(env.store.blob_file(env.tenant, &sha_hex(shared.as_bytes()), shared.len() as i64).is_some(), "the other document keeps it");
    assert_eq!(env.admin.get_content(_c).await.unwrap(), shared.as_bytes());
}

/// 209: an account (a type that is never frozen otherwise) is redacted only with the
/// confirmation; without it nothing is written. Afterwards it is frozen and refuses every write
/// with `object.frozen`; the operation `freeze` still answers `object.no_freeze`. Parts freeze
/// with their whole.
#[tokio::test]
async fn redacting_freezes_also_accounts_when_confirmed() {
    let env = env().await;
    let mut o = Order::new();
    o.create(
        "p",
        None,
        json!({"base:Person": {"lastName": "Doe"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
    );
    let p = env.admin.order(&o).await.unwrap().created["p"];
    let body = json!({"object": p, "reason": "right to be forgotten", "attributes": {"base:Person.lastName": "X"}});
    assert_eq!(env.redact(body.clone(), false).await.unwrap_err(), "redact.freeze_structure");
    let v = env.admin.get_object(p, None).await.unwrap();
    assert!(!v.frozen && v.attr("lastName") == Some(&json!("Doe")), "nothing written");
    let c = env.store.client().await.unwrap();
    let logged: i64 = c
        .query_one("SELECT count(*) FROM purge_log WHERE tenant_id=$1 AND target=$2", &[&env.tenant, &p.to_string()])
        .await
        .unwrap()
        .get(0);
    assert_eq!(logged, 0);

    env.redact(body, true).await.unwrap();
    let v = env.admin.get_object(p, None).await.unwrap();
    assert!(v.frozen && v.attr("lastName") == Some(&json!("X")));
    let mut o = Order::new();
    o.update(p, json!({"base:Person": {"lastName": "Y"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.frozen");
    let mut o = Order::new();
    o.update(p, json!({"base:PersonAccount": {"deactivated": true}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.frozen");
    let mut o = Order::new();
    o.freeze(p);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.no_freeze");

    // a document with a page: the page freezes with it, its values stay
    let w = word();
    let d = env.doc("d", &format!("P-{w}"), b"d").await;
    let mut o = Order::new();
    o.create("pg", None, json!({"r:Page": {"title": "page"}}));
    o.link("r:Page.doc", "pg", d);
    let pg = env.admin.order(&o).await.unwrap().created["pg"];
    let res = env.redact(json!({"object": d, "reason": "r", "attributes": {"r:Doc.title": "x"}}), false).await.unwrap();
    let mut frozen: Vec<Uuid> = serde_json::from_value(res["redacted"]["frozen"].clone()).unwrap();
    frozen.sort();
    let mut want = vec![d, pg];
    want.sort();
    assert_eq!(frozen, want);
    let page = env.admin.get_object(pg, None).await.unwrap();
    assert!(page.frozen && page.attr("title") == Some(&json!("page")));
}

/// The operator route in the operator tenant: a person with `base:operator` redacts an object of
/// another tenant; audited in both tenants. A tenant's administrator cannot.
#[tokio::test]
async fn the_operator_route() {
    let store = store().await;
    let ops = store.init_operator_tenant("ops", "alice", None).await.unwrap();
    let env = env_on(store).await;
    let w = word();
    let d = env.doc("d", &format!("O-{w}"), b"d").await;
    let http = reqwest::Client::new();
    let url = format!("{}/v1/operator/tenants/{}/redact", env.base, env.tenant);
    let body = json!({"object": d, "reason": "by the operator", "attributes": {"r:Doc.title": "x"}});
    let r = http.post(&url).bearer_auth(env.admin.token()).json(&body).send().await.unwrap();
    assert_ne!(r.status().as_u16(), 200, "a tenant administrator is no operator");
    assert!(!env.admin.get_object(d, None).await.unwrap().frozen);
    let r = http
        .post(&url)
        .bearer_auth(&ops.token)
        .json(&json!({"object": d, "reason": "r", "attributes": {"r:Doc.title": "x"}, "freezeStructure": "yes"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    let r = http.post(&url).bearer_auth(&ops.token).json(&body).send().await.unwrap();
    let st = r.status().as_u16();
    let v: Value = r.json().await.unwrap();
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["redacted"]["object"], json!(d));
    let now = env.admin.get_object(d, None).await.unwrap();
    assert!(now.frozen && now.attr("title") == Some(&json!("x")));
    let c = env.store.client().await.unwrap();
    let who: String =
        c.query_one("SELECT who FROM purge_log WHERE tenant_id=$1 AND target=$2", &[&env.tenant, &d.to_string()]).await.unwrap().get(0);
    assert_eq!(who, "operator:alice");
    let here: i64 = c
        .query_one(
            "SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action='object.redacted' AND target=$2",
            &[&env.tenant, &d.to_string()],
        )
        .await
        .unwrap()
        .get(0);
    let count = |action: &'static str| {
        let c = &c;
        async move {
            c.query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action=$2", &[&ops.tenant, &action])
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    assert_eq!((here, count("operator.redact_requested").await, count("operator.redacted").await), (1, 1, 1));
    // a refused redaction leaves its request and the refusal, not a redaction
    let r = http
        .post(&url)
        .bearer_auth(&ops.token)
        .json(&json!({"object": d, "reason": "r", "attributes": {"r:Doc.nope": "x"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    assert_eq!(
        (count("operator.redact_requested").await, count("operator.redacted").await, count("operator.redact_refused").await),
        (2, 1, 1)
    );
}

/// `purge-object` is a transaction of the tenant with its number, and the log names it.
#[tokio::test]
async fn purging_an_object_is_a_numbered_transaction() {
    let env = env().await;
    let w = word();
    let d = env.doc("d", &format!("G-{w}"), b"d").await;
    let name: String =
        env.store.client().await.unwrap().query_one("SELECT name FROM tenant WHERE id=$1", &[&env.tenant]).await.unwrap().get(0);
    env.store.purge_object(&name, d, Some(&name), "test").await.unwrap();
    let c = env.store.client().await.unwrap();
    let row = c
        .query_one("SELECT t.function, t.seq FROM purge_log p JOIN txn t ON t.tenant_id=p.tenant_id AND t.id=p.txn WHERE p.tenant_id=$1 AND p.target=$2", &[&env.tenant, &d.to_string()])
        .await
        .unwrap();
    let (f, seq): (String, Option<i64>) = (row.get(0), row.get(1));
    assert_eq!(f, "purge");
    let last: i64 = c.query_one("SELECT seq FROM tenant_clock WHERE tenant_id=$1", &[&env.tenant]).await.unwrap().get(0);
    assert_eq!(seq, Some(last), "the purge is the tenant's last transaction");
}

/// The search index keeps no old word: neither of a deleted object nor of a type detached earlier.
#[tokio::test]
async fn the_search_index_forgets_deleted_objects_and_detached_types() {
    let env = env().await;
    let w = word();
    let d = env.doc(&format!("{w} title"), &format!("S-{}", Uuid::new_v4().simple()), b"s").await;
    let mut o = Order::new();
    o.delete(d);
    env.admin.order(&o).await.unwrap();
    assert!(
        env.rows_with(&w).await.iter().any(|t| t.starts_with("search_doc")),
        "the deleted object is indexed: {:?}",
        env.rows_with(&w).await
    );
    env.redact(json!({"object": d, "reason": "r", "attributes": {"r:Doc.title": "x"}, "texts": {"r:body": "x"}}), false).await.unwrap();
    assert_eq!(env.rows_with(&w).await, Vec::<String>::new());

    let w2 = word();
    let e = env.doc("e", &format!("T-{}", Uuid::new_v4().simple()), b"e").await;
    let mut o = Order::new();
    o.attach(e, "r:Tag", json!({"label": format!("{w2} tag")}));
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.detach(e, "r:Tag");
    env.admin.order(&o).await.unwrap();
    assert!(env.rows_with(&w2).await.iter().any(|t| t.starts_with("t_r_tag")), "{:?}", env.rows_with(&w2).await);
    env.redact(json!({"object": e, "reason": "r", "attributes": {"r:Tag.label": null}}), false).await.unwrap();
    assert_eq!(env.rows_with(&w2).await, Vec::<String>::new());
}

/// The content of a replacement follows the type's rules: the media type it declares.
#[tokio::test]
async fn a_replacement_content_follows_the_types_rules() {
    let env = env().await;
    let mut o = Order::new();
    o.create("p", None, json!({"r:Pdf": {"title": "p"}}));
    o.content("p", b"%PDF-1", "application/pdf", Some("p.pdf"));
    let p = env.admin.order(&o).await.unwrap().created["p"];
    let up = env.admin.upload_with(b"plain", Some("text/plain"), Some("r.txt")).await.unwrap();
    assert_eq!(
        env.redact(json!({"object": p, "reason": "r", "content": {"ticket": up["ticket"]}}), false).await.unwrap_err(),
        "redact.invalid_value"
    );
    // refused before anything was written: the ticket still holds
    env.redact(
        json!({"object": p, "reason": "r", "content": {"ticket": up["ticket"], "mediaType": "application/pdf", "filename": "removed.pdf"}}),
        false,
    )
    .await
    .unwrap();
    let v = env.admin.get_object(p, None).await.unwrap();
    assert_eq!(v.content.as_ref().and_then(|c| c["mediaType"].as_str()), Some("application/pdf"));
    assert_eq!(env.admin.get_content(p).await.unwrap(), b"plain");
}

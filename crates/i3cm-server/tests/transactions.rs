//! Explicit transactions: pending versions seen only by the transaction (reads, lists,
//! search, history, backup), the end making all of it valid under one number, rollback, the
//! deadline, temporary conflicts that refuse only the request, other errors that abort the
//! transaction, pending unique values (`value.reserved`), expected versions, broken locks, the
//! delete lock on what a transaction only links to, the limits per tenant, several writes of the
//! content or a text of one object, and the tickets a transaction attaches.

use i3cm_client::{Client, ClientError, ListQuery, Order};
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

/// Stop the embedded PostgreSQL when the test binary exits.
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
                    let url = db.database("tx_test").await.unwrap();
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

/// The kernel catalog plus a module `x`: items with a searchable title and a unique key, and a
/// profile that writes them.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    c.types.push(
        serde_json::from_value(json!({"name": "x:Item", "ns": "x", "local": "Item", "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": false, "searchable": "A"},
                           {"name": "key", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": true}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    // a shared object items point to (a lookup), and a second type it carries
    for local in ["Scheme", "Tag"] {
        c.types.push(
            serde_json::from_value(json!({"name": format!("x:{local}"), "ns": "x", "local": local, "abstract": false, "extends": null,
                "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
                "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
            .unwrap(),
        );
    }
    // a document with content and a text
    c.types.push(
        serde_json::from_value(json!({"name": "x:Doc", "ns": "x", "local": "Doc", "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": {"mediaType": null}, "textTypes": ["x:body"]}))
        .unwrap(),
    );
    c.text_types.push(
        serde_json::from_value(json!({"name": "x:body", "mediaType": "text/plain", "owner": "x:Doc", "grep": true, "derived": false}))
            .unwrap(),
    );
    c.references.push(
        serde_json::from_value(json!({"name": "x:Item.scheme", "holder": {"type": "x:Item", "end": "scheme", "min": 0, "max": 1},
            "target": {"type": "x:Scheme", "end": "users", "min": 0, "max": null}, "partOf": false, "ordered": false}))
        .unwrap(),
    );
    let plus = |art: &[&str], types: &[&str]| json!({"sign": "+", "art": art, "types": types, "room": "root"});
    c.modules.push(
        serde_json::from_value(json!({"name": "x", "requires": ["base"], "rooms": [], "mandatory": true,
            "i18n": {"en": "x-Item-name = { $title }\n"},
            "profiles": [{"name": "x:writer", "rights": [plus(&["read", "write", "create", "delete", "history"], &["x:Item", "x:Doc"])]},
                         {"name": "x:reader", "rights": [plus(&["read"], &["x:Scheme", "x:Tag"])]}]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    store: Store,
    tenant: Uuid,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-tx-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), base, store, tenant: init.tenant }
}

async fn sql() -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c
}

impl Env {
    async fn user(&self) -> (Uuid, Client) {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        self.admin.assign("x:writer", id).await.unwrap();
        let tok = self.admin.create_token(id).await.unwrap();
        (id, Client::new(&self.base, &tok))
    }

    async fn item(&self, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("i", None, json!({"x:Item": {"title": title}}));
        self.admin.order(&o).await.unwrap().created["i"]
    }

    async fn limit(&self, col: &str, v: i64) {
        sql().await.execute(&format!("UPDATE tenant SET {col} = {v} WHERE id=$1"), &[&self.tenant]).await.unwrap();
    }
}

async fn begin(c: &Client, body: Value) -> Uuid {
    let v = c.post_value("/transactions", &body).await.unwrap();
    assert_eq!(v["state"], "open", "{v}");
    v["id"].as_str().unwrap().parse().unwrap()
}

/// An order in transaction `t` (none: an order of its own).
async fn order(c: &Client, t: Option<Uuid>, ops: Vec<Value>) -> Result<Value, ClientError> {
    let mut body = json!({ "ops": ops });
    if let Some(t) = t {
        body["transaction"] = json!(t.to_string());
    }
    c.post_value("/orders", &body).await
}

fn create(local: &str, values: Value) -> Value {
    json!({"op": "create", "ref": local, "types": {"x:Item": values}})
}

fn update(id: Uuid, values: Value) -> Value {
    json!({"op": "update", "id": id.to_string(), "types": {"x:Item": values}})
}

/// Begins a transaction with a one-second deadline and runs `ops` in it. Under load the first
/// order can miss that deadline itself; then it begins again, at most five times.
async fn begin_short(c: &Client, ops: impl Fn() -> Vec<Value>) -> Uuid {
    for _ in 0..5 {
        let t = begin(c, json!({"ttl": 1})).await;
        match order(c, Some(t), ops()).await {
            Ok(_) => return t,
            Err(e) => assert!(matches!(err_id(e).as_str(), "tx.expired" | "tx.not_open")),
        }
    }
    panic!("five transactions in a row expired before their first order");
}

/// The error of a request to a transaction past its deadline: `tx.expired`, or `tx.not_open`
/// when the sweep of `deadline_rolls_back` aborted it first.
fn expired(id: String) {
    assert!(matches!(id.as_str(), "tx.expired" | "tx.not_open"), "{id}");
}

fn err_id(e: ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

async fn state(c: &Client, t: Uuid) -> Value {
    c.get_q_value(&format!("/transactions/{t}"), &[]).await.unwrap()
}

async fn title(c: &Client, id: Uuid) -> Option<String> {
    let v = c.get_object(id, None).await.ok()?;
    v.types.iter().find(|t| t.type_name == "x:Item").map(|t| t.display_name.clone())
}

async fn listed(c: &Client) -> Vec<String> {
    c.list("x:Item", &ListQuery::default()).await.unwrap().iter().map(|s| s.id.to_string()).collect()
}

/// Every line of the backup of the tenant after `after`.
async fn backup(e: &Env, after: i64) -> Vec<Value> {
    let mut rx = e.store.backup_changes(e.tenant, after, 100_000).await.unwrap();
    let mut out = vec![];
    while let Some(l) = rx.recv().await {
        for line in l.unwrap().lines() {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                out.push(v);
            }
        }
    }
    out
}

async fn last_seq(e: &Env) -> i64 {
    sql().await.query_one("SELECT coalesce(max(seq), 0) FROM txn WHERE tenant_id=$1", &[&e.tenant]).await.unwrap().get(0)
}

/// What a transaction writes is pending: nobody else sees it (by id, in lists, in the search,
/// in the history, in the backup), the transaction itself does in its next request and in its
/// objects; the end makes all of it valid at once, as one version under the end's number, and
/// the backup lists it under the end's `seq`.
#[tokio::test]
async fn pending_until_the_end() {
    let e = env().await;
    let (_, u) = e.user().await;
    let x = e.item("old").await;
    let before = e.admin.get_object(x, None).await.unwrap().version;
    let seq0 = last_seq(&e).await;
    let t = begin(&u, json!({})).await;
    let r = order(&u, Some(t), vec![create("n", json!({"title": "fresh"})), update(x, json!({"title": "newer"}))]).await.unwrap();
    let n: Uuid = r["created"]["n"].as_str().unwrap().parse().unwrap();
    // nobody else sees it, the writer outside the transaction neither
    for c in [&e.admin, &u] {
        assert_eq!(title(c, x).await.as_deref(), Some("old"));
        assert_eq!(title(c, n).await, None, "a pending object is not found");
        let l = listed(c).await;
        assert!(l.contains(&x.to_string()) && !l.contains(&n.to_string()), "{l:?}");
    }
    assert_eq!(e.admin.get_object(x, None).await.unwrap().version, before, "the version stays");
    let hits = e.admin.get_q_value("/search", &[("q", "fresh")]).await.map(|v| v.to_string()).unwrap_or_default();
    assert!(!hits.contains(&n.to_string()), "{hits}");
    let versions = e.admin.get_q_value(&format!("/objects/{x}/versions"), &[]).await.unwrap().to_string();
    let lines = backup(&e, seq0).await;
    assert!(!lines.iter().any(|l| l.to_string().contains(&n.to_string())), "nothing pending in the backup");
    // the transaction sees its own work, in the next request and in its objects
    order(&u, Some(t), vec![update(n, json!({"title": "fresh2"}))]).await.unwrap();
    let objs = u.get_q_value(&format!("/transactions/{t}/objects"), &[]).await.unwrap();
    let items = objs["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{objs}");
    assert!(objs.to_string().contains("fresh2") && objs.to_string().contains("newer"), "{objs}");
    assert_eq!(title(&e.admin, n).await, None);
    assert_eq!(state(&u, t).await["objects"], 2);
    // the end: all at once, one version
    let end = u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    let txn = end["txn"].as_i64().unwrap();
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("newer"));
    assert_eq!(title(&e.admin, n).await.as_deref(), Some("fresh2"));
    assert_eq!(e.admin.get_object(x, None).await.unwrap().version, txn);
    assert_eq!(e.admin.get_object(n, None).await.unwrap().version, txn);
    let after = e.admin.get_q_value(&format!("/objects/{x}/versions"), &[]).await.unwrap().to_string();
    assert_ne!(versions, after);
    let st = state(&u, t).await;
    assert_eq!((st["state"].as_str(), st["txn"].as_i64()), (Some("committed"), Some(txn)), "{st}");
    // the backup lists the new rows under the end's seq, and no number of the requests
    let seq: i64 = sql().await.query_one("SELECT seq FROM txn WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &txn]).await.unwrap().get(0);
    let lines = backup(&e, seq0).await;
    let of_n: Vec<&Value> = lines.iter().filter(|l| l.to_string().contains(&n.to_string())).collect();
    assert!(!of_n.is_empty());
    assert!(of_n.iter().all(|l| l["seq"] == seq), "{of_n:?}");
    assert!(!lines.iter().any(|l| l["row"].get("pendingTx").is_some() || l["row"].get("closingTx").is_some()));
    let calls: Vec<i64> = sql()
        .await
        .query("SELECT txn FROM tx_call WHERE tenant_id=$1 AND tx=$2", &[&e.tenant, &t])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(calls.len(), 2);
    let seqs: Vec<Option<i64>> = sql()
        .await
        .query("SELECT seq FROM txn WHERE tenant_id=$1 AND id = ANY($2)", &[&e.tenant, &calls])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(seqs.iter().all(Option::is_none), "requests of a transaction get no seq");
    // no rows with marks are left
    let marks: i64 = sql()
        .await
        .query_one("SELECT count(*) FROM t_x_item WHERE tenant_id=$1 AND (pending_tx IS NOT NULL OR closing_tx IS NOT NULL)", &[&e.tenant])
        .await
        .unwrap()
        .get(0);
    assert_eq!(marks, 0);
    // the lock of the transaction ended: anyone writes again
    order(&e.admin, None, vec![update(x, json!({"title": "later"}))]).await.unwrap();
}

/// Rollback throws all of it away: the object created goes, the changed one keeps its state,
/// its lock ends.
#[tokio::test]
async fn rollback_throws_away() {
    let e = env().await;
    let (_, u) = e.user().await;
    let x = e.item("old").await;
    let t = begin(&u, json!({})).await;
    let r = order(&u, Some(t), vec![create("n", json!({"title": "fresh"})), update(x, json!({"title": "newer"}))]).await.unwrap();
    let n: Uuid = r["created"]["n"].as_str().unwrap().parse().unwrap();
    let v = u.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await.unwrap();
    assert_eq!(v["state"], "rolledBack");
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("old"));
    let gone: i64 =
        sql().await.query_one("SELECT count(*) FROM object WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &n]).await.unwrap().get(0);
    assert_eq!(gone, 0);
    let rows: i64 = sql()
        .await
        .query_one(
            "SELECT count(*) FROM t_x_item WHERE tenant_id=$1 AND (object_id=$2 OR pending_tx IS NOT NULL OR closing_tx IS NOT NULL)",
            &[&e.tenant, &n],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(rows, 0);
    order(&e.admin, None, vec![update(x, json!({"title": "free"}))]).await.unwrap();
    // a request after the end is refused
    assert_eq!(err_id(order(&u, Some(t), vec![update(x, json!({"title": "y"}))]).await.unwrap_err()), "tx.not_open");
}

/// The failed attempts of work a request of a transaction detaches (or of an object it deletes)
/// stay until the end: a rollback keeps the count, the end drops it.
#[tokio::test]
async fn attempts_of_detached_work_go_at_the_end() {
    let e = env().await;
    let db = sql().await;
    let attempts = async |id: Uuid| -> i64 {
        db.query_one("SELECT count(*) FROM failure_attempt WHERE tenant_id=$1 AND object_id=$2", &[&e.tenant, &id]).await.unwrap().get(0)
    };
    let mut ids = vec![];
    for _ in 0..4 {
        let mut o = Order::new();
        o.create("i", None, json!({"x:Item": {"title": "work"}, "x:Tag": {"title": "t"}}));
        let id = e.admin.order(&o).await.unwrap().created["i"];
        db.execute(
            "INSERT INTO failure_attempt (tenant_id, object_id, type_name, attempts, message) VALUES ($1,$2,'x:Tag',2,'failed')",
            &[&e.tenant, &id],
        )
        .await
        .unwrap();
        ids.push(id);
    }
    let detach = |id: Uuid| json!({"op": "detach", "id": id, "type": "x:Tag"});
    let delete = |id: Uuid| json!({"op": "delete", "id": id});
    for (id, op, end, left) in [
        (ids[0], detach(ids[0]), "rollback", 1),
        (ids[1], detach(ids[1]), "end", 0),
        (ids[2], delete(ids[2]), "rollback", 1),
        (ids[3], delete(ids[3]), "end", 0),
    ] {
        let t = begin(&e.admin, json!({})).await;
        order(&e.admin, Some(t), vec![op]).await.unwrap();
        assert_eq!(attempts(id).await, 1, "kept while the transaction is open");
        e.admin.post_value(&format!("/transactions/{t}/{end}"), &json!({})).await.unwrap();
        assert_eq!(attempts(id).await, left, "{end}");
    }
}

/// Past its deadline a transaction is rolled back: by the next request (`tx.expired`) or by the
/// sweep.
#[tokio::test]
async fn deadline_rolls_back() {
    let e = env().await;
    let (_, u) = e.user().await;
    let x = e.item("old").await;
    let t = begin_short(&u, || vec![update(x, json!({"title": "newer"}))]).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(err_id(order(&u, Some(t), vec![update(x, json!({"title": "y"}))]).await.unwrap_err()), "tx.expired");
    let st = state(&u, t).await;
    assert_eq!((st["state"].as_str(), st["cause"].as_str()), (Some("aborted"), Some("expired")), "{st}");
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("old"));
    // the sweep
    let t2 = begin_short(&u, || vec![update(x, json!({"title": "newer"}))]).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert!(e.store.sweep_transactions().await.unwrap() >= 1);
    assert_eq!(state(&u, t2).await["state"], "aborted");
    order(&e.admin, None, vec![update(x, json!({"title": "free"}))]).await.unwrap();
}

/// A lock held by someone else refuses only the request: the transaction stays open with its
/// work. Writing an object the transaction holds is refused outside of it, also for its owner.
/// Any other error aborts the transaction.
#[tokio::test]
async fn conflicts_and_aborts() {
    let e = env().await;
    let (_, u) = e.user().await;
    let (_, w) = e.user().await;
    let (x, y) = (e.item("x").await, e.item("y").await);
    let t1 = begin(&u, json!({})).await;
    let t2 = begin(&w, json!({})).await;
    order(&u, Some(t1), vec![update(x, json!({"title": "x1"}))]).await.unwrap();
    order(&w, Some(t2), vec![update(y, json!({"title": "y2"}))]).await.unwrap();
    // outside, also the owner: lock.held
    for c in [&e.admin, &u] {
        assert_eq!(err_id(order(c, None, vec![update(x, json!({"title": "o"}))]).await.unwrap_err()), "lock.held");
    }
    // another transaction's object: refuses the request only
    assert_eq!(
        err_id(order(&u, Some(t1), vec![create("n", json!({"title": "n"})), update(y, json!({"title": "y1"}))]).await.unwrap_err()),
        "lock.held"
    );
    assert_eq!(state(&u, t1).await["state"], "open");
    assert_eq!(state(&u, t1).await["objects"], 1, "the refused request left nothing");
    // any other error aborts
    assert_eq!(err_id(order(&u, Some(t1), vec![update(Uuid::new_v4(), json!({"title": "?"}))]).await.unwrap_err()), "object.not_found");
    let st = state(&u, t1).await;
    assert_eq!((st["state"].as_str(), st["cause"].as_str()), (Some("aborted"), Some("rejected")), "{st}");
    assert_eq!(st["error"]["error_id"], "object.not_found");
    order(&e.admin, None, vec![update(x, json!({"title": "free"}))]).await.unwrap();
    // only its owner uses a transaction
    assert_eq!(err_id(order(&u, Some(t2), vec![update(y, json!({"title": "?"}))]).await.unwrap_err()), "tx.not_found");
    w.post_value(&format!("/transactions/{t2}/end"), &json!({})).await.unwrap();
    assert_eq!(title(&e.admin, y).await.as_deref(), Some("y2"));
}

/// A pending unique value counts as taken (`value.reserved`, only the request is refused), free
/// again after a rollback; after the end it is a valid value.
#[tokio::test]
async fn pending_unique_values_are_reserved() {
    let e = env().await;
    let (_, u) = e.user().await;
    let key = format!("k-{}", Uuid::new_v4().simple());
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![create("a", json!({"title": "a", "key": key}))]).await.unwrap();
    let err = order(&e.admin, None, vec![create("b", json!({"title": "b", "key": key}))]).await.unwrap_err();
    let ClientError::Api { error_id, params, .. } = err else { panic!() };
    assert_eq!(error_id, "value.reserved");
    assert!(params["until"].as_str().is_some_and(|s| s.ends_with('Z')), "{params}");
    // another transaction: refused, stays open
    let (_, w) = e.user().await;
    let t2 = begin(&w, json!({})).await;
    assert_eq!(err_id(order(&w, Some(t2), vec![create("b", json!({"key": key}))]).await.unwrap_err()), "value.reserved");
    assert_eq!(state(&w, t2).await["state"], "open");
    u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert_eq!(err_id(order(&e.admin, None, vec![create("b", json!({"key": key}))]).await.unwrap_err()), "value.not_unique");
    // rolled back: free again
    let key2 = format!("k-{}", Uuid::new_v4().simple());
    order(&w, Some(t2), vec![create("c", json!({"key": key2}))]).await.unwrap();
    w.post_value(&format!("/transactions/{t2}/rollback"), &json!({})).await.unwrap();
    order(&e.admin, None, vec![create("c", json!({"key": key2}))]).await.unwrap();
}

/// Expected versions are checked at the end, also for an object the transaction did not write;
/// a difference aborts it.
#[tokio::test]
async fn expected_versions_at_the_end() {
    let e = env().await;
    let (_, u) = e.user().await;
    let (x, y) = (e.item("x").await, e.item("y").await);
    let vy = e.admin.get_object(y, None).await.unwrap().version;
    let vx = e.admin.get_object(x, None).await.unwrap().version;
    // written twice in the transaction: the expected version is the valid one, not its own
    let t = begin(&u, json!({"expect": {x.to_string(): vx}})).await;
    order(&u, Some(t), vec![update(x, json!({"title": "1"}))]).await.unwrap();
    order(&u, Some(t), vec![update(x, json!({"title": "2"}))]).await.unwrap();
    u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    // an object only read: changed meanwhile
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![update(x, json!({"title": "3"}))]).await.unwrap();
    order(&e.admin, None, vec![update(y, json!({"title": "changed"}))]).await.unwrap();
    let err = u.post_value(&format!("/transactions/{t}/end"), &json!({"expect": {y.to_string(): vy}})).await.unwrap_err();
    assert_eq!(err_id(err), "version.changed");
    assert_eq!(state(&u, t).await["state"], "aborted");
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("2"));
}

/// Breaking (or releasing) the lock of a transaction aborts it.
#[tokio::test]
async fn broken_lock_aborts() {
    let e = env().await;
    let (_, u) = e.user().await;
    let x = e.item("x").await;
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![update(x, json!({"title": "x1"}))]).await.unwrap();
    let lock = format!("tx_{}", t.simple());
    let http = reqwest::Client::new();
    let r = http.delete(format!("{}/v1/locks/{lock}?break=true", e.base)).bearer_auth(e.admin.token()).send().await.unwrap();
    assert!(r.status().is_success(), "{}", r.text().await.unwrap());
    let st = state(&u, t).await;
    assert_eq!((st["state"].as_str(), st["cause"].as_str()), (Some("aborted"), Some("broken")), "{st}");
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("x"));
    order(&e.admin, None, vec![update(x, json!({"title": "free"}))]).await.unwrap();
}

/// The limits per tenant: the deadline, the objects per transaction (exceeding them aborts) and
/// the open transactions per account. The carrier lists its open transactions.
#[tokio::test]
async fn limits_per_tenant() {
    let e = env().await;
    let (_, u) = e.user().await;
    let err = u.post_value("/transactions", &json!({"ttl": 999_999})).await.unwrap_err();
    assert_eq!(err_id(err), "tx.bad_ttl");
    e.limit("tx_objects_max", 2).await;
    let t = begin(&u, json!({})).await;
    let err = order(&u, Some(t), vec![create("a", json!({})), create("b", json!({})), create("c", json!({}))]).await.unwrap_err();
    assert_eq!(err_id(err), "tx.too_large");
    assert_eq!(state(&u, t).await["state"], "aborted");
    e.limit("tx_open_max", 1).await;
    let t1 = begin(&u, json!({})).await;
    assert_eq!(err_id(u.post_value("/transactions", &json!({})).await.unwrap_err()), "tx.too_many");
    let open = u.get_q_value("/transactions", &[("state", "open")]).await.unwrap();
    let ids: Vec<&str> = open["items"].as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
    assert_eq!(ids, vec![t1.to_string().as_str()]);
    // an administrator sees and aborts it
    let all = e.admin.get_q_value("/transactions", &[("all", "true"), ("state", "open")]).await.unwrap();
    assert!(all.to_string().contains(&t1.to_string()));
    let ctx = e.store.ctx(e.tenant, sql().await.query_one("SELECT owner FROM tx WHERE id=$1", &[&t1]).await.unwrap().get(0)).await.unwrap();
    assert_eq!(err_id_store(e.store.break_transaction(&ctx, t1).await.unwrap_err()), "rights.denied");
}

fn err_id_store(e: i3cm_core::BaseError) -> String {
    e.error_id
}

/// The order of the ends: a transaction begun first and ended last has the larger `seq`; the
/// `seq` is given at the end, strictly growing, and is the number a reader of the changes takes
/// (`txn` comes from the begin of the end's request and does not follow the order of ends).
#[tokio::test]
async fn seq_follows_the_order_of_ends() {
    let e = env().await;
    let (_, u) = e.user().await;
    let (x, y) = (e.item("x").await, e.item("y").await);
    let long = begin(&u, json!({})).await;
    order(&u, Some(long), vec![update(x, json!({"title": "x1"}))]).await.unwrap();
    let short = begin(&u, json!({})).await;
    order(&u, Some(short), vec![update(y, json!({"title": "y1"}))]).await.unwrap();
    assert!(state(&u, long).await["seq"].is_null(), "no seq before the end");
    u.post_value(&format!("/transactions/{short}/end"), &json!({})).await.unwrap();
    let plain = order(&e.admin, None, vec![create("p", json!({"title": "p"}))]).await.unwrap();
    u.post_value(&format!("/transactions/{long}/end"), &json!({})).await.unwrap();
    let (s1, s2) = (state(&u, short).await, state(&u, long).await);
    let seq_of = |txn: i64| async move {
        sql().await.query_one("SELECT seq FROM txn WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &txn]).await.unwrap().get::<_, i64>(0)
    };
    let sp = seq_of(plain["txn"].as_i64().unwrap()).await;
    let (a, b) = (s1["seq"].as_i64().unwrap(), s2["seq"].as_i64().unwrap());
    assert!(a < sp && sp < b, "{a} {sp} {b}");
    assert_eq!(b, seq_of(s2["txn"].as_i64().unwrap()).await);
}

/// Two requests of one transaction write the same object: after the end only the last state is a
/// version; the transaction is one step.
#[tokio::test]
async fn one_version_per_transaction() {
    let e = env().await;
    let (_, u) = e.user().await;
    let x = e.item("x").await;
    let n0 = e.admin.get_q_value(&format!("/objects/{x}/versions"), &[]).await.unwrap().as_array().unwrap().len();
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![update(x, json!({"title": "1"}))]).await.unwrap();
    order(&u, Some(t), vec![update(x, json!({"title": "2"}))]).await.unwrap();
    order(&u, Some(t), vec![update(x, json!({"title": "3"}))]).await.unwrap();
    let end = u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    let vs = e.admin.get_q_value(&format!("/objects/{x}/versions"), &[]).await.unwrap();
    let vs = vs.as_array().unwrap();
    assert_eq!(vs.len(), n0 + 1, "{vs:?}");
    assert_eq!(vs.last().unwrap()["version"], end["txn"]);
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("3"));
    let rows: i64 =
        sql().await.query_one("SELECT count(*) FROM t_x_item WHERE tenant_id=$1 AND object_id=$2", &[&e.tenant, &x]).await.unwrap().get(0);
    assert_eq!(rows, 2, "the first state and the end's");
}

/// A dry run in a transaction checks the order against its pending state and changes nothing, a
/// failing one does not abort it; a dry run of the end runs the end and its checks, rolls back
/// and leaves the transaction open.
#[tokio::test]
async fn dry_runs_change_nothing() {
    let e = env().await;
    let (_, u) = e.user().await;
    let x = e.item("x").await;
    let t = begin(&u, json!({})).await;
    let r = order(&u, Some(t), vec![create("n", json!({"title": "n"}))]).await.unwrap();
    let n = r["created"]["n"].as_str().unwrap().to_string();
    // sees the pending object
    let mut body =
        json!({"ops": [{"op": "update", "id": n, "types": {"x:Item": {"title": "dry"}}}], "transaction": t.to_string(), "dry_run": true});
    let d = u.post_value("/orders", &body).await.unwrap();
    assert_eq!(d["dry_run"], true, "{d}");
    // failing: answers, stays open
    body["ops"] = json!([update(Uuid::new_v4(), json!({"title": "?"}))]);
    assert_eq!(err_id(u.post_value("/orders", &body).await.unwrap_err()), "object.not_found");
    let st = state(&u, t).await;
    assert_eq!((st["state"].as_str(), st["objects"].as_i64()), (Some("open"), Some(1)), "{st}");
    // a dry run of the end
    order(&u, Some(t), vec![update(x, json!({"title": "x1"}))]).await.unwrap();
    let d = u.post_value(&format!("/transactions/{t}/end"), &json!({"dry_run": true})).await.unwrap();
    assert_eq!(d["dry_run"], true, "{d}");
    assert_eq!(state(&u, t).await["state"], "open");
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("x"));
    // a failing dry run of the end answers and leaves it open
    let vx = e.admin.get_object(x, None).await.unwrap().version;
    let err =
        u.post_value(&format!("/transactions/{t}/end"), &json!({"dry_run": true, "expect": {x.to_string(): vx - 1}})).await.unwrap_err();
    assert_eq!(err_id(err), "version.changed");
    assert_eq!(state(&u, t).await["state"], "open");
    u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("x1"));
    assert!(title(&e.admin, n.parse().unwrap()).await.is_some());
}

/// Review fixes: an object the transaction created is unknown to everyone else (as an id that
/// does not exist); two transactions that take one unique value at the same time get it once;
/// a read lock of the transaction becomes a write lock when asked for; its lock is not presented
/// outside of it; the first expected version of an object counts; an error before the request
/// entered the transaction as its owner leaves it alone; at-version reads see the end only.
#[tokio::test]
async fn review_round_one() {
    let e = env().await;
    let (_, u) = e.user().await;
    let (_, w) = e.user().await;
    let x = e.item("x").await;
    let vx = e.admin.get_object(x, None).await.unwrap().version;
    let t = begin(&u, json!({"expect": {x.to_string(): vx}})).await;
    let r = order(&u, Some(t), vec![create("n", json!({"title": "n"}))]).await.unwrap();
    let n: Uuid = r["created"]["n"].as_str().unwrap().parse().unwrap();
    let unknown = err_id(w.get_object(Uuid::new_v4(), None).await.unwrap_err());
    assert_eq!(err_id(w.get_object(n, None).await.unwrap_err()), unknown);
    assert_eq!(err_id(e.admin.get_object(n, None).await.unwrap_err()), unknown);
    // read lock, then write lock
    let g = u.post_value(&format!("/transactions/{t}/locks"), &json!({"objects": [x], "mode": "read"})).await.unwrap();
    assert_eq!((g["mode"].as_str(), g["lock"].as_str()), (Some("read"), Some(format!("tx_{}", t.simple()).as_str())), "{g}");
    let g = u.post_value(&format!("/transactions/{t}/locks"), &json!({"objects": [x], "mode": "write"})).await.unwrap();
    assert_eq!(g["mode"], "write", "{g}");
    // the lock is not presented outside the transaction
    let body = json!({"ops": [update(x, json!({"title": "o"}))], "locks": [format!("tx_{}", t.simple())]});
    assert_eq!(err_id(u.post_value("/orders", &body).await.unwrap_err()), "tx.lock_needs_transaction");
    // an error before the request entered the transaction: it stays open
    let bad = json!({"ops": [update(x, json!({"title": "o"}))], "transaction": t.to_string(), "expectVersions": {"nope": 1}});
    assert_eq!(err_id(u.post_value("/orders", &bad).await.unwrap_err()), "order.bad_expect");
    let other = json!({"ops": [{"op": "update", "id": Uuid::new_v4().to_string(), "types": {}}], "transaction": t.to_string()});
    assert!(w.post_value("/orders", &other).await.is_err());
    assert_eq!(state(&u, t).await["state"], "open");
    // a later expected version does not replace the first one
    let later =
        json!({"ops": [update(x, json!({"title": "x1"}))], "transaction": t.to_string(), "expectVersions": {x.to_string(): vx + 1000}});
    u.post_value("/orders", &later).await.unwrap();
    let objs = u.get_q_value(&format!("/transactions/{t}/objects"), &[]).await.unwrap();
    assert!(objs["items"].as_array().unwrap().iter().all(|i| i["readable"] == true), "{objs}");
    let end = u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    let c = end["txn"].as_i64().unwrap();
    // at-version reads: before the end the old state, at the end the new one
    let at = |v: i64| {
        let a = e.admin.clone();
        async move { a.get_q_value(&format!("/objects/{x}"), &[("at", v.to_string().as_str())]).await.unwrap()["types"].to_string() }
    };
    assert!(at(c - 1).await.contains("\"x\""), "{}", at(c - 1).await);
    assert!(at(c).await.contains("x1"), "{}", at(c).await);
    // two transactions take one unique value at the same time: one gets it
    let key = format!("k-{}", Uuid::new_v4().simple());
    let (t1, t2) = (begin(&u, json!({})).await, begin(&w, json!({})).await);
    let (a, b) = tokio::join!(
        order(&u, Some(t1), vec![create("a", json!({"key": key}))]),
        order(&w, Some(t2), vec![create("b", json!({"key": key}))])
    );
    let errs: Vec<String> = [a, b].into_iter().filter_map(|r| r.err()).map(err_id).collect();
    assert_eq!(errs, vec!["value.reserved".to_string()]);
}

/// Review round two: changing a unique value to one a transaction holds pending is refused, also
/// when the transaction changes its own pending value (the old one is free again); a lock by
/// filter is not taken for a transaction; without transaction hooks nothing is kept per order; an
/// object an open transaction wrote is not purged.
#[tokio::test]
async fn review_round_two() {
    let e = env().await;
    let (_, u) = e.user().await;
    let (k1, k2, k3) =
        (format!("a-{}", Uuid::new_v4().simple()), format!("b-{}", Uuid::new_v4().simple()), format!("c-{}", Uuid::new_v4().simple()));
    let x = e.item("x").await;
    let t = begin(&u, json!({})).await;
    let r = order(&u, Some(t), vec![create("n", json!({"key": k1}))]).await.unwrap();
    let n: Uuid = r["created"]["n"].as_str().unwrap().parse().unwrap();
    // the transaction changes its pending value: the new one is held, the old one is free
    order(&u, Some(t), vec![update(n, json!({"key": k2}))]).await.unwrap();
    assert_eq!(err_id(order(&e.admin, None, vec![create("b", json!({"key": k2}))]).await.unwrap_err()), "value.reserved");
    order(&e.admin, None, vec![create("a", json!({"key": k1}))]).await.unwrap();
    // an update of a valid object to the held value is refused as well
    order(&u, Some(t), vec![update(x, json!({"key": k3}))]).await.unwrap();
    let y = e.item("y").await;
    assert_eq!(err_id(order(&e.admin, None, vec![update(y, json!({"key": k3}))]).await.unwrap_err()), "value.reserved");
    // no lock by filter for a transaction
    let err = u.post_value(&format!("/transactions/{t}/locks"), &json!({"filter": "x:any"})).await.unwrap_err();
    assert_eq!(err_id(err), "tx.unsupported");
    assert_eq!(state(&u, t).await["state"], "open");
    // no transaction hooks declared: nothing kept per order
    let kept: i64 = sql()
        .await
        .query_one("SELECT count(*) FROM tx_call WHERE tenant_id=$1 AND tx=$2 AND changes IS NOT NULL", &[&e.tenant, &t])
        .await
        .unwrap()
        .get(0);
    assert_eq!(kept, 0);
    // purging an object the transaction wrote waits for its end
    let name: String = sql().await.query_one("SELECT name FROM tenant WHERE id=$1", &[&e.tenant]).await.unwrap().get(0);
    let err = e.store.purge_object(&name, x, Some(&name), "test").await.unwrap_err();
    assert_eq!(err.error_id, "purge.in_transaction");
    u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert_eq!(err_id(order(&e.admin, None, vec![create("c", json!({"key": k2}))]).await.unwrap_err()), "value.not_unique");
    e.store.purge_object(&name, x, Some(&name), "test").await.unwrap();
}

/// A write of a unique value takes an advisory lock only while a transaction of the tenant is
/// open: bulk orders of a tenant without one take none.
#[tokio::test]
async fn unique_writes_lock_only_with_open_transactions() {
    let e = env().await;
    let (_, u) = e.user().await;
    let locks = |open: bool| {
        let tenant = e.tenant;
        async move {
            let mut c = sql().await;
            let tx = c.transaction().await.unwrap();
            tx.execute(
                "INSERT INTO t_x_item (tenant_id, object_id, valid_from, key) VALUES ($1, $2, 1, $3)",
                &[&tenant, &Uuid::new_v4(), &format!("raw-{}", Uuid::new_v4().simple())],
            )
            .await
            .unwrap();
            let n: i64 =
                tx.query_one("SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND pid=pg_backend_pid()", &[]).await.unwrap().get(0);
            tx.rollback().await.unwrap();
            assert_eq!(n, i64::from(open), "open transaction: {open}");
        }
    };
    locks(false).await;
    let t = begin(&u, json!({})).await;
    locks(true).await;
    u.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await.unwrap();
    locks(false).await;
}

/// A transaction that links to an object it does not write (a reader picks a shared scheme)
/// holds that object with a delete lock only: others still write it, but nobody deletes it or
/// detaches the type the link needs until the transaction ends or rolls back. Once the
/// transaction writes the object, the lock becomes a write lock. The end checks the targets once
/// more.
#[tokio::test]
async fn link_targets_are_held_against_delete_only() {
    let e = env().await;
    let (uid, u) = e.user().await;
    e.admin.assign("x:reader", uid).await.unwrap();
    let scheme = |title: &str| {
        let a = e.admin.clone();
        let title = title.to_string();
        async move {
            let mut o = Order::new();
            o.create("s", None, json!({"x:Scheme": {"title": title}, "x:Tag": {"title": "t"}}));
            a.order(&o).await.unwrap().created["s"]
        }
    };
    let link = |item: Uuid, s: Uuid| json!({"op": "link", "reference": "x:Item.scheme", "from": item.to_string(), "to": s.to_string()});
    let delete = |s: Uuid| json!({"op": "delete", "id": s.to_string()});
    let detach = |s: Uuid, ty: &str| json!({"op": "detach", "id": s.to_string(), "type": ty});
    let rename = |s: Uuid, title: &str| json!({"op": "update", "id": s.to_string(), "types": {"x:Scheme": {"title": title}}});
    let mode = |t: Uuid, id: Uuid| {
        let tenant = e.tenant;
        async move {
            sql()
                .await
                .query_opt(
                    "SELECT mode FROM lease WHERE tenant_id=$1 AND id=$2 AND object_id=$3",
                    &[&tenant, &format!("tx_{}", t.simple()), &id],
                )
                .await
                .unwrap()
                .map(|r| r.get::<_, String>(0))
        }
    };

    // the end makes the link valid; meanwhile others write the scheme, but neither delete it
    // nor detach the type the link needs
    let item = e.item("mine").await;
    let s = scheme("blue").await;
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![link(item, s)]).await.unwrap();
    assert_eq!(mode(t, item).await.as_deref(), Some("write"));
    assert_eq!(mode(t, s).await.as_deref(), Some("delete"));
    order(&e.admin, None, vec![rename(s, "green")]).await.unwrap();
    // the pending link protects the scheme like a live one: the refusal names the transaction
    let err = order(&e.admin, None, vec![delete(s)]).await.unwrap_err();
    let ClientError::Api { error_id, params, .. } = &err else { panic!("{err}") };
    assert_eq!(error_id, "object.referenced", "{err}");
    assert_eq!(params["blockers"], json!([{"object": item, "type": "x:Item", "field": "scheme", "target": s, "transaction": t}]), "{err}");
    assert_eq!(err_id(order(&e.admin, None, vec![detach(s, "x:Scheme")]).await.unwrap_err()), "lock.held");
    // a lock for writing is free to take as well (presented by its holder)
    let g = e.admin.post_value("/locks", &json!({"objects": [s], "mode": "write", "ttl": 10})).await.unwrap();
    let held = json!({"ops": [rename(s, "teal")], "locks": [g["lock"]], "release": true});
    e.admin.post_value("/orders", &held).await.unwrap();
    assert_eq!(state(&u, t).await["state"], "open");
    u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert_eq!(mode(t, s).await, None);
    let valid: i64 = sql()
        .await
        .query_one(
            "SELECT count(*) FROM r_x_item_scheme WHERE tenant_id=$1 AND a_id=$2 AND b_id=$3 AND valid_to IS NULL AND pending_tx IS NULL",
            &[&e.tenant, &item, &s],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(valid, 1, "the link is valid");
    order(&e.admin, None, vec![detach(s, "x:Tag")]).await.unwrap();

    // a rollback frees the scheme
    let item = e.item("mine 2").await;
    let s = scheme("red").await;
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![link(item, s)]).await.unwrap();
    assert_eq!(err_id(order(&e.admin, None, vec![delete(s)]).await.unwrap_err()), "object.referenced");
    u.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await.unwrap();
    order(&e.admin, None, vec![detach(s, "x:Scheme")]).await.unwrap();
    order(&e.admin, None, vec![delete(s)]).await.unwrap();

    // what the transaction writes later is locked for writing from then on
    let item = e.item("mine 3").await;
    let s = scheme("grey").await;
    let t = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(t), vec![link(item, s)]).await.unwrap();
    assert_eq!(mode(t, s).await.as_deref(), Some("delete"));
    order(&e.admin, Some(t), vec![rename(s, "black")]).await.unwrap();
    assert_eq!(mode(t, s).await.as_deref(), Some("write"));
    assert_eq!(err_id(order(&u, None, vec![update(item, json!({"title": "?"}))]).await.unwrap_err()), "lock.held");
    e.admin.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();

    // without its lock (removed here by hand) the pending link still protects the target; the
    // end checks the target once more: gone meanwhile (here: marked by hand), the end is refused
    let item = e.item("mine 4").await;
    let s = scheme("white").await;
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![link(item, s)]).await.unwrap();
    sql()
        .await
        .execute("DELETE FROM lease WHERE tenant_id=$1 AND id=$2 AND object_id=$3", &[&e.tenant, &format!("tx_{}", t.simple()), &s])
        .await
        .unwrap();
    assert_eq!(err_id(order(&e.admin, None, vec![delete(s)]).await.unwrap_err()), "object.referenced");
    sql()
        .await
        .execute("UPDATE object_state SET deleted_at=now() WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &s])
        .await
        .unwrap();
    let err = u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap_err();
    assert!(err.to_string().contains("reference.target_deleted"), "{err}");
    assert_eq!(err_id(err), "integrity.violated");

    // a transaction that detaches the type its own pending link needs: refused at its end
    let item = e.item("mine 5").await;
    let s = scheme("brown").await;
    let t = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(t), vec![link(item, s)]).await.unwrap();
    order(&e.admin, Some(t), vec![detach(s, "x:Scheme")]).await.unwrap();
    let err = e.admin.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap_err();
    assert!(err.to_string().contains("reference.type_lost"), "{err}");
    assert_eq!(err_id(err), "integrity.violated");

    // a deleted holder keeps its link open, but it holds no type: the target may lose it
    let item = e.item("mine 6").await;
    let s = scheme("grey").await;
    order(&e.admin, None, vec![link(item, s)]).await.unwrap();
    order(&e.admin, None, vec![delete(item)]).await.unwrap();
    order(&e.admin, None, vec![detach(s, "x:Scheme")]).await.unwrap();

    // an object another transaction deletes is not linked to, in a transaction or outside
    let item = e.item("mine 6").await;
    let s = scheme("pink").await;
    let t = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(t), vec![delete(s)]).await.unwrap();
    assert_eq!(err_id(order(&u, None, vec![link(item, s)]).await.unwrap_err()), "lock.held");
    let tu = begin(&u, json!({})).await;
    assert_eq!(err_id(order(&u, Some(tu), vec![link(item, s)]).await.unwrap_err()), "lock.held");
    assert_eq!(state(&u, tu).await["state"], "open");
    e.admin.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    u.post_value(&format!("/transactions/{tu}/rollback"), &json!({})).await.unwrap();

    // the lock list names a transaction's lock once, with its strongest mode
    let item = e.item("mine 7").await;
    let s = scheme("cyan").await;
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![link(item, s)]).await.unwrap();
    let locks = u.get_q_value("/locks", &[]).await.unwrap();
    let mine: Vec<&Value> =
        locks["locks"].as_array().unwrap().iter().filter(|l| l["lock"].as_str() == Some(format!("tx_{}", t.simple()).as_str())).collect();
    assert_eq!(mine.len(), 1, "{locks}");
    assert_eq!(mine[0]["mode"], "write", "{locks}");
    u.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await.unwrap();
}

/// A delete lock on what ends with an object (here an assignment of an account) stops the
/// delete of the object as well.
#[tokio::test]
async fn delete_locks_on_what_ends_with_an_object() {
    let e = env().await;
    let (holder, _) = e.user().await;
    let (p, _) = e.user().await;
    let a = e.admin.assign("x:reader", p).await.unwrap();
    let c = sql().await;
    c.execute(
        "INSERT INTO lease (tenant_id, id, object_id, mode, holder, expires_at) VALUES ($1, 'l_cascade', $2, 'delete', $3, now() + interval '1 hour')",
        &[&e.tenant, &a, &holder],
    )
    .await
    .unwrap();
    let del = json!({"op": "delete", "id": p.to_string()});
    assert_eq!(err_id(order(&e.admin, None, vec![del.clone()]).await.unwrap_err()), "lock.held");
    c.execute("DELETE FROM lease WHERE tenant_id=$1 AND id='l_cascade'", &[&e.tenant]).await.unwrap();
    order(&e.admin, None, vec![del]).await.unwrap();
}

async fn doc(e: &Env) -> Uuid {
    let mut o = Order::new();
    o.create("d", None, json!({"x:Doc": {"title": "d"}}));
    e.admin.order(&o).await.unwrap().created["d"]
}

fn content(id: &str, ticket: &str) -> Value {
    json!({"op": "content", "id": id, "ticket": ticket, "mediaType": "text/plain"})
}

fn text(id: &str, body: Option<&str>) -> Value {
    json!({"op": "text", "id": id, "textType": "x:body", "content": body})
}

async fn rows(e: &Env, table: &str, id: Uuid) -> i64 {
    sql()
        .await
        .query_one(&format!("SELECT count(*) FROM {table} WHERE tenant_id=$1 AND object_id=$2"), &[&e.tenant, &id])
        .await
        .unwrap()
        .get(0)
}

/// The counters of the tenant's blobs that differ from a recount over the rows that name them.
async fn refs_off(e: &Env) -> Vec<String> {
    sql()
        .await
        .query(
            "SELECT b.sha256 || ': ' || b.refs || ' vs ' || ( \
               (SELECT count(*) FROM content x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size) \
             + (SELECT count(*) FROM wopi_buffer x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size) \
             + (SELECT count(*) FROM pickup x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size)) \
             FROM tenant_blob b WHERE b.tenant_id=$1 AND b.refs <> ( \
               (SELECT count(*) FROM content x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size) \
             + (SELECT count(*) FROM wopi_buffer x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size) \
             + (SELECT count(*) FROM pickup x WHERE x.tenant_id=b.tenant_id AND x.sha256=b.sha256 AND x.size=b.size))",
            &[&e.tenant],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

/// Several orders of one transaction write the content of the same object (created in it or
/// existing, also the same bytes again): the end makes one version with the last content.
#[tokio::test]
async fn content_written_twice_in_a_transaction() {
    let e = env().await;
    let (_, u) = e.user().await;
    let d = doc(&e).await;
    let mut o = Order::new();
    o.content_ticket(d, &e.admin.upload(b"d0").await.unwrap(), "text/plain", None);
    e.admin.order(&o).await.unwrap();
    let n0 = e.admin.get_q_value(&format!("/objects/{d}/versions"), &[]).await.unwrap().as_array().unwrap().len();
    let ds = d.to_string();
    let t = begin(&u, json!({})).await;
    let r = order(
        &u,
        Some(t),
        vec![
            json!({"op": "create", "ref": "n", "types": {"x:Doc": {"title": "n"}}}),
            content("n", &u.upload(b"n1").await.unwrap()),
            content(&ds, &u.upload(b"d1").await.unwrap()),
        ],
    )
    .await
    .unwrap();
    let n: Uuid = r["created"]["n"].as_str().unwrap().parse().unwrap();
    let ns = n.to_string();
    order(&u, Some(t), vec![content(&ns, &u.upload(b"n2").await.unwrap()), content(&ds, &u.upload(b"d2").await.unwrap())]).await.unwrap();
    // the same bytes again
    order(&u, Some(t), vec![content(&ns, &u.upload(b"n2").await.unwrap()), content(&ds, &u.upload(b"d2").await.unwrap())]).await.unwrap();
    let end = u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert!(end["txn"].as_i64().is_some(), "{end}");
    assert_eq!(e.admin.get_content(n).await.unwrap(), b"n2");
    assert_eq!(e.admin.get_content(d).await.unwrap(), b"d2");
    let vs = e.admin.get_q_value(&format!("/objects/{d}/versions"), &[]).await.unwrap();
    assert_eq!(vs.as_array().unwrap().len(), n0 + 1, "{vs}");
    assert_eq!((rows(&e, "content", d).await, rows(&e, "content", n).await), (2, 1), "the first content and the end's");
    assert_eq!(refs_off(&e).await, Vec::<String>::new());
}

/// The same with a text: several orders of one transaction set it (and end it in between) on a
/// new and an existing object; the end makes one version with the last text.
#[tokio::test]
async fn text_written_twice_in_a_transaction() {
    let e = env().await;
    let (_, u) = e.user().await;
    let d = doc(&e).await;
    let ds = d.to_string();
    order(&e.admin, None, vec![text(&ds, Some("d0"))]).await.unwrap();
    let t = begin(&u, json!({})).await;
    let r = order(
        &u,
        Some(t),
        vec![json!({"op": "create", "ref": "n", "types": {"x:Doc": {"title": "n"}}}), text("n", Some("n1")), text(&ds, Some("d1"))],
    )
    .await
    .unwrap();
    let ns = r["created"]["n"].as_str().unwrap().to_string();
    let n: Uuid = ns.parse().unwrap();
    order(&u, Some(t), vec![text(&ns, Some("n2")), text(&ds, Some("d2"))]).await.unwrap();
    order(&u, Some(t), vec![text(&ns, Some("n2")), text(&ds, None)]).await.unwrap();
    order(&u, Some(t), vec![text(&ds, Some("d3"))]).await.unwrap();
    let end = u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert!(end["txn"].as_i64().is_some(), "{end}");
    assert_eq!(e.admin.get_text(n, "x:body").await.unwrap(), "n2");
    assert_eq!(e.admin.get_text(d, "x:body").await.unwrap(), "d3");
    assert_eq!((rows(&e, "text_part", d).await, rows(&e, "text_part", n).await), (2, 1), "the first text and the end's");
}

/// Without a transaction: one order writes the content and a text of one object twice; the
/// object gets one version with the last of each. A text set and ended in one order is gone.
#[tokio::test]
async fn content_written_twice_in_one_order() {
    let e = env().await;
    let d = doc(&e).await;
    let ds = d.to_string();
    let a = &e.admin;
    order(a, None, vec![content(&ds, &a.upload(b"v0").await.unwrap()), text(&ds, Some("t0"))]).await.unwrap();
    let n0 = a.get_q_value(&format!("/objects/{d}/versions"), &[]).await.unwrap().as_array().unwrap().len();
    order(
        a,
        None,
        vec![
            content(&ds, &a.upload(b"v1").await.unwrap()),
            text(&ds, Some("t1")),
            content(&ds, &a.upload(b"v2").await.unwrap()),
            text(&ds, Some("t2")),
        ],
    )
    .await
    .unwrap();
    assert_eq!(a.get_content(d).await.unwrap(), b"v2");
    assert_eq!(a.get_text(d, "x:body").await.unwrap(), "t2");
    assert_eq!(a.get_q_value(&format!("/objects/{d}/versions"), &[]).await.unwrap().as_array().unwrap().len(), n0 + 1);
    assert_eq!((rows(&e, "content", d).await, rows(&e, "text_part", d).await), (2, 2));
    assert_eq!(refs_off(&e).await, Vec::<String>::new());
    // a new object, its text set and ended in one order
    let r = order(
        a,
        None,
        vec![
            json!({"op": "create", "ref": "n", "types": {"x:Doc": {"title": "n"}}}),
            content("n", &a.upload(b"n1").await.unwrap()),
            content("n", &a.upload(b"n1").await.unwrap()),
            text("n", Some("x")),
            text("n", None),
        ],
    )
    .await
    .unwrap();
    let n: Uuid = r["created"]["n"].as_str().unwrap().parse().unwrap();
    assert_eq!(a.get_content(n).await.unwrap(), b"n1");
    assert!(a.get_text(n, "x:body").await.is_err());
    assert_eq!((rows(&e, "content", n).await, rows(&e, "text_part", n).await), (1, 0));
}

/// A ticket an order of a transaction attaches is held by it: nobody else (nor the
/// transaction again) attaches it; a rollback or an abort (by an error, at the deadline) gives it
/// back, the end uses it up.
#[tokio::test]
async fn tickets_come_back_after_a_rollback() {
    let e = env().await;
    let (_, u) = e.user().await;
    let d = doc(&e).await;
    let ds = d.to_string();
    let tk = u.upload(b"held").await.unwrap();
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![content(&ds, &tk)]).await.unwrap();
    // another object (the transaction holds `d`), by the uploader and by someone else
    let d2 = doc(&e).await.to_string();
    assert_eq!(err_id(order(&u, None, vec![content(&d2, &tk)]).await.unwrap_err()), "ticket.invalid");
    assert_eq!(err_id(order(&e.admin, None, vec![content(&d2, &tk)]).await.unwrap_err()), "ticket.invalid");
    let v = u.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await.unwrap();
    assert_eq!(v["state"], "rolledBack");
    assert!(e.admin.get_content(d).await.is_err(), "no content after the rollback");
    assert_eq!(refs_off(&e).await, Vec::<String>::new());
    // nor again in the transaction: that error aborts it, which gives the ticket back too
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![content(&ds, &tk)]).await.unwrap();
    assert_eq!(err_id(order(&u, Some(t), vec![content(&ds, &tk)]).await.unwrap_err()), "ticket.invalid");
    assert_eq!(state(&u, t).await["state"], "aborted");
    // aborted at its deadline (by the next request; the sweep takes the same way, and it is left
    // to `deadline_rolls_back`, which counts what it aborts)
    let t = begin_short(&u, || vec![content(&ds, &tk)]).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    expired(err_id(order(&u, Some(t), vec![content(&ds, &tk)]).await.unwrap_err()));
    let st = state(&u, t).await;
    assert_eq!((st["state"].as_str(), st["cause"].as_str()), (Some("aborted"), Some("expired")), "{st}");
    // the end uses it
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![content(&ds, &tk)]).await.unwrap();
    u.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert_eq!(e.admin.get_content(d).await.unwrap(), b"held");
    assert_eq!(err_id(order(&u, None, vec![content(&ds, &tk)]).await.unwrap_err()), "ticket.invalid");
    let held: i64 =
        sql().await.query_one("SELECT count(*) FROM pickup WHERE tenant_id=$1 AND held_tx IS NOT NULL", &[&e.tenant]).await.unwrap().get(0);
    assert_eq!(held, 0);
    assert_eq!(refs_off(&e).await, Vec::<String>::new());
    // a plain order after a rollback attaches it as before
    let tk = u.upload(b"plain").await.unwrap();
    let t = begin(&u, json!({})).await;
    order(&u, Some(t), vec![content(&ds, &tk)]).await.unwrap();
    u.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await.unwrap();
    order(&u, None, vec![content(&ds, &tk)]).await.unwrap();
    assert_eq!(e.admin.get_content(d).await.unwrap(), b"plain");
}

/// Whether `n` sessions wait for a row lock `holder` holds (within three seconds), directly or
/// behind another waiter (the second waiter for a row waits for the first).
async fn waiting_for(holder: &tokio_postgres::Client, n: i64) -> bool {
    for _ in 0..150 {
        let k: i64 = holder
            .query_one(
                "WITH RECURSIVE w(pid) AS (SELECT pid FROM pg_stat_activity WHERE pg_backend_pid() = ANY(pg_blocking_pids(pid)) \
                 UNION SELECT a.pid FROM pg_stat_activity a JOIN w ON w.pid = ANY(pg_blocking_pids(a.pid))) SELECT count(*) FROM w",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if k >= n {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

/// Two ends at the same time, and an end beside an order, on one object: the end locks what it
/// depends on before its checks, so they run one after the other and the later one checks what
/// the earlier one left. Transaction A links an item to a scheme, transaction B detaches the type
/// the link needs from it: never both commit. A row lock held by the test lines them up (the
/// first to wait goes first), so the outcome does not depend on timing.
#[tokio::test]
async fn ends_at_the_same_time_run_one_after_the_other() {
    let e = env().await;
    let (uid, u) = e.user().await;
    e.admin.assign("x:reader", uid).await.unwrap();
    let scheme = || {
        let a = e.admin.clone();
        async move {
            let mut o = Order::new();
            o.create("s", None, json!({"x:Scheme": {"title": "s"}, "x:Tag": {"title": "t"}}));
            a.order(&o).await.unwrap().created["s"]
        }
    };
    let link = |item: Uuid, s: Uuid| json!({"op": "link", "reference": "x:Item.scheme", "from": item.to_string(), "to": s.to_string()});
    let detach = |s: Uuid| json!({"op": "detach", "id": s.to_string(), "type": "x:Scheme"});
    let has_scheme = |s: Uuid| {
        let a = e.admin.clone();
        async move { a.get_object(s, None).await.unwrap().types.iter().any(|t| t.type_name == "x:Scheme") }
    };
    let valid_links = |s: Uuid| {
        let tenant = e.tenant;
        async move {
            sql()
                .await
                .query_one(
                    "SELECT count(*) FROM r_x_item_scheme WHERE tenant_id=$1 AND b_id=$2 AND valid_to IS NULL AND pending_tx IS NULL",
                    &[&tenant, &s],
                )
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    let hold = |s: Uuid| {
        let tenant = e.tenant;
        async move {
            let h = sql().await;
            h.batch_execute("BEGIN").await.unwrap();
            h.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &s]).await.unwrap();
            h
        }
    };
    let end = |c: &Client, t: Uuid| {
        let c = c.clone();
        tokio::spawn(async move { c.post_value(&format!("/transactions/{t}/end"), &json!({})).await })
    };

    // two ends: B detached the type first (pending), A links afterwards; both end at once
    let item = e.item("a").await;
    let s = scheme().await;
    let b = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(b), vec![detach(s)]).await.unwrap();
    let a = begin(&u, json!({})).await;
    order(&u, Some(a), vec![link(item, s)]).await.unwrap();
    let h = hold(s).await;
    let end_a = end(&u, a);
    assert!(waiting_for(&h, 1).await, "the end of A waits for the scheme before its checks");
    let end_b = end(&e.admin, b);
    assert!(waiting_for(&h, 2).await, "the end of B waits for the scheme");
    h.batch_execute("COMMIT").await.unwrap();
    let (ra, rb) = (end_a.await.unwrap(), end_b.await.unwrap());
    assert!(ra.is_ok(), "A went first: {ra:?}");
    let err = rb.unwrap_err();
    assert!(err.to_string().contains("reference.type_lost"), "{err}");
    assert_eq!(err_id(err), "integrity.violated");
    assert_eq!(state(&e.admin, b).await["state"], "aborted");
    assert!(has_scheme(s).await);
    assert_eq!(valid_links(s).await, 1);

    // the other way round: B waits first and commits, A then sees the type gone
    let item = e.item("b").await;
    let s = scheme().await;
    let b = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(b), vec![detach(s)]).await.unwrap();
    let a = begin(&u, json!({})).await;
    order(&u, Some(a), vec![link(item, s)]).await.unwrap();
    let h = hold(s).await;
    let end_b = end(&e.admin, b);
    assert!(waiting_for(&h, 1).await);
    let end_a = end(&u, a);
    assert!(waiting_for(&h, 2).await);
    h.batch_execute("COMMIT").await.unwrap();
    let (ra, rb) = (end_a.await.unwrap(), end_b.await.unwrap());
    assert!(rb.is_ok(), "B went first: {rb:?}");
    let err = ra.unwrap_err();
    assert!(err.to_string().contains("reference.type_lost"), "{err}");
    assert_eq!(err_id(err), "integrity.violated");
    assert!(!has_scheme(s).await);
    assert_eq!(valid_links(s).await, 0);

    // an order beside an end: the order links first, the end of B waits and then counts the link
    let item = e.item("c").await;
    let s = scheme().await;
    let b = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(b), vec![detach(s)]).await.unwrap();
    let h = hold(s).await;
    let plain = {
        let u = u.clone();
        let op = link(item, s);
        tokio::spawn(async move { order(&u, None, vec![op]).await })
    };
    assert!(waiting_for(&h, 1).await);
    let end_b = end(&e.admin, b);
    assert!(waiting_for(&h, 2).await);
    h.batch_execute("COMMIT").await.unwrap();
    let (rp, rb) = (plain.await.unwrap(), end_b.await.unwrap());
    assert!(rp.is_ok(), "the order went first: {rp:?}");
    let err = rb.unwrap_err();
    assert!(err.to_string().contains("reference.type_lost"), "{err}");
    assert!(has_scheme(s).await);
    assert_eq!(valid_links(s).await, 1);

    // and the end first: the order waits for it and does not link to the detached scheme
    let item = e.item("d").await;
    let s = scheme().await;
    let b = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(b), vec![detach(s)]).await.unwrap();
    let h = hold(s).await;
    let end_b = end(&e.admin, b);
    assert!(waiting_for(&h, 1).await);
    let plain = {
        let u = u.clone();
        let op = link(item, s);
        tokio::spawn(async move { order(&u, None, vec![op]).await })
    };
    assert!(waiting_for(&h, 2).await);
    h.batch_execute("COMMIT").await.unwrap();
    let (rp, rb) = (plain.await.unwrap(), end_b.await.unwrap());
    assert!(rb.is_ok(), "the end went first: {rb:?}");
    assert!(rp.is_err(), "{rp:?}");
    assert!(!has_scheme(s).await);
    assert_eq!(valid_links(s).await, 0);

    // an end that does not get its locks within the lock wait: order.retry, the transaction stays
    // open and ends once the object is free
    let s = scheme().await;
    let b = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(b), vec![json!({"op": "update", "id": s.to_string(), "types": {"x:Scheme": {"title": "z"}}})]).await.unwrap();
    let h = hold(s).await;
    let err = e.admin.post_value(&format!("/transactions/{b}/end"), &json!({})).await.unwrap_err();
    assert_eq!(err_id(err), "order.retry");
    assert_eq!(state(&e.admin, b).await["state"], "open");
    h.batch_execute("COMMIT").await.unwrap();
    e.admin.post_value(&format!("/transactions/{b}/end"), &json!({})).await.unwrap();
    assert_eq!(state(&e.admin, b).await["state"], "committed");

    // a lock the end runs into after taking its locks (here the transaction's own bookkeeping rows,
    // held by the test; in practice a deadlock when two ends share an object and both then write
    // it): everything of the end is rolled back, the transaction stays open, and the error says
    // to repeat the end
    let x = e.item("after the locks").await;
    let b = begin(&e.admin, json!({})).await;
    order(&e.admin, Some(b), vec![update(x, json!({"title": "pending"}))]).await.unwrap();
    let h = sql().await;
    h.batch_execute("BEGIN").await.unwrap();
    // the end reads them first and deletes them as it switches to valid, after its checks
    h.execute("SELECT 1 FROM tx_object WHERE tenant_id=$1 AND tx=$2 FOR UPDATE", &[&e.tenant, &b]).await.unwrap();
    let r = reqwest::Client::new()
        .post(format!("{}/v1/transactions/{b}/end", e.base))
        .bearer_auth(e.admin.token())
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error_id"], "order.retry", "{v}");
    assert!(v["hint"].as_str().is_some_and(|h| h.contains("repeat the end")), "{v}");
    assert_eq!(state(&e.admin, b).await["state"], "open");
    h.batch_execute("COMMIT").await.unwrap();
    e.admin.post_value(&format!("/transactions/{b}/end"), &json!({})).await.unwrap();
    assert_eq!(state(&e.admin, b).await["state"], "committed");
    assert_eq!(title(&e.admin, x).await.as_deref(), Some("pending"));
}

/// Group memberships change rights like assignments: creating or deleting one inside a
/// transaction is refused with `tx.unsupported` (and aborts the transaction); outside of one it
/// goes through.
#[tokio::test]
async fn memberships_are_refused_in_a_transaction() {
    let e = env().await;
    let (p, _) = e.user().await;
    let g =
        order(&e.admin, None, vec![json!({"op": "create", "ref": "g", "types": {"base:Group": {"name": "g"}}})]).await.unwrap()["created"]
            ["g"]
            .as_str()
            .unwrap()
            .to_string();
    let member = |g: &str| {
        vec![
            json!({"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}}),
            json!({"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": g}),
            json!({"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": p.to_string()}),
        ]
    };
    let t = begin(&e.admin, json!({})).await;
    let err = order(&e.admin, Some(t), member(&g)).await.unwrap_err();
    assert_eq!((err.status(), err_id(err)), (Some(400), "tx.unsupported".to_string()));
    assert_eq!(state(&e.admin, t).await["state"], "aborted");
    // outside of a transaction it goes through; deleting it in one is refused as well
    let m = order(&e.admin, None, member(&g)).await.unwrap()["created"]["m"].as_str().unwrap().to_string();
    let t = begin(&e.admin, json!({})).await;
    let err = order(&e.admin, Some(t), vec![json!({"op": "delete", "id": m})]).await.unwrap_err();
    assert_eq!(err_id(err), "tx.unsupported");
    assert!(e.admin.get_object(m.parse().unwrap(), None).await.is_ok(), "the membership stays");
}

/// An end the client stops waiting for (it closes the connection while the end runs) runs on to
/// its outcome: the transaction does not stay `ending` until its deadline.
#[tokio::test]
async fn an_end_runs_on_when_the_client_goes() {
    let e = env().await;
    let (_, u) = e.user().await;
    let t = begin(&u, json!({})).await;
    let ops: Vec<Value> = (0..1500).map(|i| create(&format!("n{i}"), json!({"title": format!("item {i}")}))).collect();
    let r = order(&u, Some(t), ops).await.unwrap();
    let last: Uuid = r["created"]["n1499"].as_str().unwrap().parse().unwrap();
    // the client gives up long before the end is done: its request future and connection go
    let gone =
        tokio::time::timeout(std::time::Duration::from_millis(20), u.post_value(&format!("/transactions/{t}/end"), &json!({}))).await;
    assert!(gone.is_err(), "the end of 1500 objects took less than 20 ms; the test proves nothing: {gone:?}");
    let mut st = state(&u, t).await;
    for _ in 0..600 {
        if st["state"] != "ending" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        st = state(&u, t).await;
    }
    assert_eq!(st["state"], "committed", "{st}");
    assert_eq!(title(&u, last).await.as_deref(), Some("item 1499"));
}

/// Measurement, not run by default: the end of a transaction of `I3CM_TX_OBJECTS` (10,001) new
/// objects, its time (`cargo test … -- --ignored --nocapture`).
#[tokio::test]
#[ignore]
async fn measure_a_large_end() {
    let n: usize = std::env::var("I3CM_TX_OBJECTS").ok().and_then(|v| v.parse().ok()).unwrap_or(10_001);
    let e = env().await;
    let (_, u) = e.user().await;
    let t = begin(&u, json!({})).await;
    for chunk in (0..n).collect::<Vec<_>>().chunks(1000) {
        let ops: Vec<Value> = chunk.iter().map(|i| create(&format!("n{i}"), json!({"title": format!("item {i}")}))).collect();
        order(&u, Some(t), ops).await.unwrap();
    }
    let start = std::time::Instant::now();
    let r = u.post_value(&format!("/transactions/{t}/end"), &json!({})).await;
    eprintln!("end of {n} objects: {:?}, ok={}", start.elapsed(), r.is_ok());
    assert!(r.is_ok(), "{r:?}");
}

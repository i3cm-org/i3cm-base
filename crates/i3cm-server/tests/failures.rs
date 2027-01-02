//! Failures of processing work: `fail` counts attempts with a waiting time, the limit (or a final
//! attempt) attaches the generated failure type with a log, a lock by filter leaves such objects
//! out, an expired lock counts, the failure list shows failures by the right on the failure type,
//! and retry and discard resolve them. Failure types are the kernel's alone.

use i3cm_client::{Client, ClientError, Order};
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
                    let url = db.database("failures_test").await.unwrap();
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

/// The fields typecat gives every generated failure type.
fn failure_attributes() -> Value {
    let f = |name: &str, kind: &str, required: bool| json!({"name": name, "vt": {"kind": kind}, "required": required, "list": false, "indexed": false, "unique": false});
    json!([
        f("message", "string", true),
        f("tool", "string", false),
        f("toolVersion", "string", false),
        f("failedAt", "datetime", true),
        f("attempts", "int", true),
        f("final", "boolean", false),
        f("processingType", "string", true),
        f("context", "string", true),
        f("resolution", "string", false),
        f("resolvedAt", "datetime", false),
        f("resolvedBy", "string", false)
    ])
}

/// The kernel catalog plus a module `w`: documents (`w:Doc`) with the facet `w:Note`, the order
/// subtype `w:Unpack`
/// (2 attempts, context `w:unpack`) and the result type `w:Render` (1 attempt), each with its
/// generated failure type, as typecat writes them.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let title = json!([{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": false}]);
    let ty = |v: Value| serde_json::from_value(v).unwrap();
    let base = |name: &str, local: &str| {
        json!({"name": name, "ns": "w", "local": local, "abstract": false, "extends": null, "attributes": [],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
    };
    let mut doc = base("w:Doc", "Doc");
    doc["attributes"] = title.clone();
    c.types.push(ty(doc));
    let mut note = base("w:Note", "Note");
    note["attributes"] = json!([
        {"name": "label", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false},
        {"name": "kind", "vt": {"kind": "string"}, "required": true, "list": false, "indexed": false, "unique": false}
    ]);
    note["requires"] = json!({"mode": "any", "types": ["w:Doc"]});
    c.types.push(ty(note));
    let mut unpack = base("w:Unpack", "Unpack");
    unpack["requires"] = json!({"mode": "any", "types": ["w:Doc"]});
    unpack["retries"] = json!(2);
    unpack["failureType"] = json!("w:UnpackFailure");
    unpack["failureContext"] = json!("w:unpack");
    c.types.push(ty(unpack));
    let mut render = base("w:Render", "Render");
    render["attributes"] = title;
    render["retries"] = json!(1);
    render["failureType"] = json!("w:RenderFailure");
    render["failureContext"] = json!("w:Render");
    c.types.push(ty(render));
    for (f, of) in [("UnpackFailure", "w:Unpack"), ("RenderFailure", "w:Render")] {
        let mut t = base(&format!("w:{f}"), f);
        t["extends"] = json!("base:Failure");
        t["attributes"] = failure_attributes();
        t["requires"] = json!({"mode": "any", "types": [of]});
        t["failureOf"] = json!(of);
        c.types.push(ty(t));
    }
    let plus = |art: &[&str], types: &[&str]| json!({"sign": "+", "art": art, "types": types, "room": "root"});
    c.modules.push(
        serde_json::from_value(json!({"name": "w", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
        "filters": [{"name": "w:needsUnpack", "type": "w:Unpack", "where": "_frozen = false"},
                    {"name": "w:freezable", "type": "w:Render", "where": "_freezable = true"}],
        "profiles": [
            {"name": "w:drone", "rights": [plus(&["read", "write", "create", "delete"], &["w:Doc", "w:Unpack", "w:Render"])]},
            {"name": "w:reader", "rights": [plus(&["read"], &["w:Doc", "w:Unpack"])]},
            {"name": "w:roomDrone", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["w:Doc", "w:Unpack"]}]},
            {"name": "w:docDrone", "rights": [plus(&["read", "write"], &["w:Doc"]), plus(&["read"], &["w:Unpack"])]},
            {"name": "w:failures", "rights": [plus(&["read", "delete"], &["w:UnpackFailure"])]},
            {"name": "w:failureReader", "rights": [plus(&["read"], &["w:UnpackFailure"])]},
            {"name": "w:renderWriter", "rights": [plus(&["read"], &["w:Doc", "w:Unpack"]), plus(&["read", "write"], &["w:Render"])]},
            {"name": "w:unpackWriter", "rights": [plus(&["read"], &["w:Doc"]), plus(&["read", "write"], &["w:Unpack"])]}
        ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    store: Store,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-failures-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), base, store }
}

impl Env {
    async fn user(&self, profile: &str) -> (Uuid, Client) {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        self.admin.assign(profile, id).await.unwrap();
        let tok = self.admin.create_token(id).await.unwrap();
        (id, Client::new(&self.base, &tok))
    }

    /// A document with the order subtype `w:Unpack`.
    async fn doc(&self) -> Uuid {
        let mut o = Order::new();
        o.create("d", None, json!({"w:Doc": {"title": "d"}}));
        o.attach("d", "w:Unpack", json!({}));
        self.admin.order(&o).await.unwrap().created["d"]
    }

    async fn sql(&self, q: &str, id: Uuid) {
        self.store.client().await.unwrap().execute(q, &[&id]).await.unwrap();
    }
}

fn err_id(e: ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

async fn lock_filter(c: &Client) -> Value {
    c.post_value("/locks", &json!({"filter": "@w:needsUnpack", "limit": 10})).await.unwrap()
}

fn locked(v: &Value) -> Vec<String> {
    v["objects"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

async fn fail(c: &Client, id: Uuid, body: Value) -> Result<Value, ClientError> {
    c.post_value(&format!("/objects/{id}/fail"), &body).await
}

/// Attempts below the limit wait; the last one attaches the failure type with a log while the
/// drone still holds its lock; then the filter leaves the object out, it cannot be frozen, the
/// list shows it by the right on the failure type, and a retry brings it back with the counter
/// set back.
#[tokio::test]
async fn attempts_failure_list_and_retry() {
    let env = env().await;
    let d = env.doc().await;
    let (_, drone) = env.user("w:drone").await;
    let l1 = lock_filter(&drone).await;
    assert_eq!(locked(&l1), vec![d.to_string()]);
    let a1 = fail(&drone, d, json!({"type": "w:Unpack", "message": "tool crashed"})).await.unwrap();
    assert_eq!(a1["attempts"], 1);
    assert_eq!(a1["retries"], 2);
    assert_eq!(a1["failed"], false);
    assert!(a1["retryAfter"].is_string(), "{a1}");
    let lk = l1["lock"].as_str().unwrap();
    drone.post_value(&format!("/locks/{lk}/release"), &json!({"ids": [d]})).await.unwrap();
    let l2 = lock_filter(&drone).await;
    assert!(l2["lock"].is_null(), "waits for its next attempt: {l2}");
    env.sql("UPDATE failure_attempt SET retry_after = now() - interval '1 second' WHERE object_id=$1", d).await;
    let l3 = lock_filter(&drone).await;
    assert_eq!(locked(&l3), vec![d.to_string()], "after the waiting time");

    // the last attempt, under the drone's own lock
    let a2 = fail(
        &drone,
        d,
        json!({"type": "w:Unpack", "message": "tool crashed again", "tool": "unzip", "toolVersion": "6.0", "log": "step 3: exit 2"}),
    )
    .await
    .unwrap();
    assert_eq!(a2["attempts"], 2);
    assert_eq!(a2["failed"], true);
    assert_eq!(a2["failureType"], "w:UnpackFailure");
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(v.has_type("w:UnpackFailure") && v.has_type("w:Unpack"), "failure attached, the work still hangs on the object");
    assert_eq!(v.attr("message").and_then(Value::as_str), Some("tool crashed again"));
    let lk3 = l3["lock"].as_str().unwrap();
    drone.post_value(&format!("/locks/{lk3}/release"), &json!({"ids": [d]})).await.unwrap();
    assert!(lock_filter(&drone).await["lock"].is_null(), "an open failure is left out");
    assert_eq!(err_id(fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err()), "failure.open");

    // the failure keeps the object from being frozen, and only the kernel attaches or detaches it
    let mut o = Order::new();
    o.freeze(d);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.no_freeze");
    let mut o = Order::new();
    o.detach(d, "w:UnpackFailure");
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "failure.kernel_only");
    let d2 = env.doc().await;
    let mut o = Order::new();
    o.attach(
        d2,
        "w:UnpackFailure",
        json!({"message": "m", "failedAt": "2026-12-24T00:00:00Z", "attempts": 1, "processingType": "w:Unpack", "context": "w:unpack"}),
    );
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "failure.kernel_only");

    // the list: the administrator sees all, with the log
    let list = env.admin.get_q_value("/failures", &[]).await.unwrap();
    let fs = list["failures"].as_array().unwrap();
    assert_eq!(fs.len(), 1, "{list}");
    assert_eq!(fs[0]["id"], d.to_string());
    assert_eq!(fs[0]["context"], "w:unpack");
    assert_eq!(fs[0]["processingType"], "w:Unpack");
    assert_eq!(fs[0]["mainType"], "w:Doc");
    assert_eq!(fs[0]["tool"], "unzip");
    assert_eq!(fs[0]["attempts"], 2);
    assert_eq!(fs[0]["log"]["log"], "step 3: exit 2");
    assert_eq!(fs[0]["readable"], true);
    assert!(fs[0]["rooms"].as_array().is_some_and(|r| !r.is_empty()), "{list}");
    let by_ctx = env.admin.get_q_value("/failures", &[("context", "w:other")]).await.unwrap();
    assert!(by_ctx["failures"].as_array().unwrap().is_empty());
    // a failure reader who cannot read the document sees the failure, not the document
    let (_, fr) = env.user("w:failureReader").await;
    let list = fr.get_q_value("/failures", &[("context", "w:unpack")]).await.unwrap();
    let fs = list["failures"].as_array().unwrap();
    assert_eq!(fs.len(), 1, "{list}");
    assert_eq!(fs[0]["readable"], false);
    assert!(fs[0].get("types").is_none() && fs[0].get("rooms").is_none() && fs[0].get("mainType").is_none(), "{list}");
    if let Ok(v) = fr.get_object(d, None).await {
        assert!(!v.has_type("w:Doc") && v.attr("title").is_none(), "only the failure part shows, not the document");
    }
    assert_eq!(err_id(fr.post_value(&format!("/failures/{d}/w:Unpack/retry"), &json!({})).await.unwrap_err()), "rights.denied");
    // a reader of the document has no right on failures
    let (_, rd) = env.user("w:reader").await;
    assert!(rd.get_q_value("/failures", &[]).await.unwrap()["failures"].as_array().unwrap().is_empty());

    // retry: the failure goes, the counter starts anew, the drone finds the work again
    let (who, fa) = env.user("w:failures").await;
    let r = fa.post_value(&format!("/failures/{d}/w:Unpack/retry"), &json!({})).await.unwrap();
    assert_eq!(r["resolution"], "retried");
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(!v.has_type("w:UnpackFailure") && v.has_type("w:Unpack"));
    let vs = env.admin.versions(d).await.unwrap();
    assert!(vs.len() >= 3, "attaching and resolving are versions of the object: {vs:?}");
    let _ = who;
    assert!(env.admin.get_q_value("/failures", &[]).await.unwrap()["failures"].as_array().unwrap().is_empty());
    assert!(locked(&lock_filter(&drone).await).contains(&d.to_string()), "found again after the retry");
    let a = fail(&drone, d, json!({"type": "w:Unpack", "message": "again"})).await.unwrap();
    assert_eq!(a["attempts"], 1, "counted anew after the retry");
    assert_eq!(err_id(fa.post_value(&format!("/failures/{d}/w:Unpack/retry"), &json!({})).await.unwrap_err()), "failure.not_found");
}

/// A final attempt attaches the failure at once; discarding takes failure and work off.
#[tokio::test]
async fn final_attempt_and_discard() {
    let env = env().await;
    let d = env.doc().await;
    let (_, drone) = env.user("w:drone").await;
    let a = fail(&drone, d, json!({"type": "w:Unpack", "message": "too large for this unpacker", "final": true})).await.unwrap();
    assert_eq!(a["attempts"], 1);
    assert_eq!(a["failed"], true);
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(v.has_type("w:UnpackFailure"));
    assert_eq!(v.attr("final"), Some(&json!(true)));
    let r = env.admin.post_value(&format!("/failures/{d}/w:Unpack/discard"), &json!({})).await.unwrap();
    assert_eq!(r["resolution"], "discarded");
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(!v.has_type("w:UnpackFailure") && !v.has_type("w:Unpack"), "failure and work are gone");
    // now the document can be frozen
    let mut o = Order::new();
    o.freeze(d);
    env.admin.order(&o).await.unwrap();
}

/// A result object (its own type is the processing type): discarding leaves the failure with the
/// resolution `discarded`, so a condition "no result" does not find the work again.
#[tokio::test]
async fn result_object_keeps_a_discarded_failure() {
    let env = env().await;
    let (_, drone) = env.user("w:drone").await;
    let mut o = Order::new();
    o.create("r", None, json!({"w:Render": {"title": "r"}}));
    let r = drone.order(&o).await.unwrap().created["r"];
    let a = fail(&drone, r, json!({"type": "w:Render", "message": "renderer failed"})).await.unwrap();
    assert_eq!(a["failed"], true, "one attempt only");
    let freezable = || async {
        let v = env.admin.get_q_value("/types/w:Render/objects", &[("where", "@w:freezable")]).await.unwrap();
        let list = v.as_array().cloned().unwrap_or_else(|| v["objects"].as_array().cloned().unwrap_or_default());
        list.iter().any(|o| o["id"].as_str() == Some(r.to_string().as_str()))
    };
    assert!(!freezable().await, "an open failure holds the object open");
    let x = env.admin.post_value(&format!("/failures/{r}/w:Render/discard"), &json!({})).await.unwrap();
    assert_eq!(x["resolution"], "discarded");
    let v = env.admin.get_object(r, None).await.unwrap();
    assert!(v.has_type("w:Render") && v.has_type("w:RenderFailure"));
    assert_eq!(v.attr("resolution").and_then(Value::as_str), Some("discarded"));
    assert!(env.admin.get_q_value("/failures", &[]).await.unwrap()["failures"].as_array().unwrap().is_empty());
    // a resolved failure no longer keeps the result from being frozen
    assert!(freezable().await, "a resolved failure does not");
    let mut o = Order::new();
    o.freeze(r);
    env.admin.order(&o).await.unwrap();
}

/// A lock by filter that expires while the work still hangs on the object counts one attempt,
/// once; a released lock counts nothing.
#[tokio::test]
async fn an_expired_lock_counts() {
    let env = env().await;
    let d = env.doc().await;
    let e = env.doc().await;
    let (_, drone) = env.user("w:drone").await;
    let l = lock_filter(&drone).await;
    assert_eq!(locked(&l).len(), 2);
    let lk = l["lock"].as_str().unwrap();
    drone.post_value(&format!("/locks/{lk}/release"), &json!({"ids": [e]})).await.unwrap();
    env.sql("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1", d).await;
    assert_eq!(env.store.count_expired_locks().await.unwrap(), 1);
    assert_eq!(env.store.count_expired_locks().await.unwrap(), 0, "counted once");
    let c = env.store.client().await.unwrap();
    let n: i32 = c.query_one("SELECT attempts FROM failure_attempt WHERE object_id=$1", &[&d]).await.unwrap().get(0);
    assert_eq!(n, 1);
    assert!(c.query_opt("SELECT 1 FROM failure_attempt WHERE object_id=$1", &[&e]).await.unwrap().is_none());
    // the second expiry reaches the limit (2) and attaches the failure
    env.sql("UPDATE failure_attempt SET retry_after = NULL WHERE object_id=$1", d).await;
    let l = lock_filter(&drone).await;
    assert!(locked(&l).contains(&d.to_string()));
    env.sql("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1", d).await;
    assert_eq!(env.store.count_expired_locks().await.unwrap(), 1);
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(v.has_type("w:UnpackFailure"));
    assert_eq!(v.attr("message").and_then(Value::as_str), Some(i3cm_store::failures::LOCK_EXPIRED_MESSAGE));
}

/// What `fail` refuses: no right, no processing type, a type the object does not carry, a bad
/// message, a log above the limit.
#[tokio::test]
async fn fail_refusals() {
    let env = env().await;
    let d = env.doc().await;
    let (_, rd) = env.user("w:reader").await;
    let (_, drone) = env.user("w:drone").await;
    assert_eq!(err_id(fail(&rd, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err()), "rights.denied");
    assert_eq!(err_id(fail(&drone, d, json!({"type": "w:Doc", "message": "x"})).await.unwrap_err()), "failure.not_processing");
    assert_eq!(err_id(fail(&drone, d, json!({"type": "w:Render", "message": "x"})).await.unwrap_err()), "failure.not_attached");
    assert_eq!(err_id(fail(&drone, d, json!({"type": "w:Unpack", "message": "  "})).await.unwrap_err()), "failure.bad_message");
    let big = "x".repeat(i3cm_store::failures::MAX_FAILURE_LOG + 1);
    assert_eq!(
        err_id(fail(&drone, d, json!({"type": "w:Unpack", "message": "x", "log": big})).await.unwrap_err()),
        "failure.log_too_large"
    );
    // a failure log is the kernel's
    let mut o = Order::new();
    o.create("l", None, json!({"base:FailureLog": {"object": d.to_string(), "processingType": "w:Unpack", "context": "w:unpack"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "base.managed");
}

/// `fail` checks: a valid write lock of someone else refuses it, a caller who cannot read the
/// object learns nothing about its state, NUL characters are dropped from the log.
#[tokio::test]
async fn fail_locks_visibility_and_nul() {
    let env = env().await;
    let d = env.doc().await;
    let (_, drone) = env.user("w:drone").await;
    let l = env.admin.post_value("/locks", &json!({"objects": [d]})).await.unwrap();
    assert_eq!(err_id(fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err()), "lock.held");
    let lk = l["lock"].as_str().unwrap();
    env.admin.post_value(&format!("/locks/{lk}/release"), &json!({"ids": [d]})).await.unwrap();
    // without any lock (module code after a rollback) the right to write suffices
    let a = fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap();
    assert_eq!(a["counted"], true);
    // no read on the object: not found, before failure.not_attached would tell its types
    let (_, fr) = env.user("w:failureReader").await;
    assert_eq!(err_id(fail(&fr, d, json!({"type": "w:Render", "message": "x"})).await.unwrap_err()), "rights.denied");
    let a = fail(&drone, d, json!({"type": "w:Unpack", "message": "nul\0here", "log": "a\0b", "final": true})).await.unwrap();
    assert_eq!(a["failed"], true);
    let list = env.admin.get_q_value("/failures", &[]).await.unwrap();
    assert_eq!(list["failures"][0]["log"]["log"], "ab", "{list}");
    assert_eq!(list["failures"][0]["message"], "nulhere");
}

/// One transaction per count: the sweep's count of an expired lock and a late `fail` of its
/// holder are the same attempt; when attaching fails, counter and claim roll back and the next
/// sweep counts; an object that left the lock's filter is not counted.
#[tokio::test]
async fn sweep_and_fail_count_once_and_atomically() {
    let env = env().await;
    let d = env.doc().await;
    let (_, drone) = env.user("w:drone").await;
    let attempts = |id: Uuid| {
        let store = env.store.clone();
        async move {
            let c = store.client().await.unwrap();
            c.query_opt("SELECT attempts FROM failure_attempt WHERE object_id=$1", &[&id]).await.unwrap().map(|r| r.get::<_, i32>(0))
        }
    };
    assert_eq!(locked(&lock_filter(&drone).await), vec![d.to_string()]);
    env.sql("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1", d).await;
    assert_eq!(env.store.count_expired_locks().await.unwrap(), 1);
    let late = fail(&drone, d, json!({"type": "w:Unpack", "message": "late"})).await.unwrap();
    assert_eq!(late["counted"], false, "{late}");
    assert_eq!(late["attempts"], 1);
    assert_eq!(attempts(d).await, Some(1));

    // the second expiry would attach the failure; a write lock of someone else makes that fail
    env.sql("UPDATE failure_attempt SET retry_after = NULL WHERE object_id=$1", d).await;
    env.sql("DELETE FROM lease WHERE object_id=$1", d).await;
    assert_eq!(locked(&lock_filter(&drone).await), vec![d.to_string()]);
    env.sql("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1", d).await;
    let other = env.admin.post_value("/locks", &json!({"objects": [d]})).await.unwrap();
    assert_eq!(env.store.count_expired_locks().await.unwrap(), 0);
    assert_eq!(attempts(d).await, Some(1), "the counter rolled back");
    let lk = other["lock"].as_str().unwrap();
    env.admin.post_value(&format!("/locks/{lk}/release"), &json!({"ids": [d]})).await.unwrap();
    assert_eq!(env.store.count_expired_locks().await.unwrap(), 1, "the next sweep counts it");
    assert!(env.admin.get_object(d, None).await.unwrap().has_type("w:UnpackFailure"));

    // an object that left the filter (`_frozen = false`) is not counted, and the lock is claimed
    let e = env.doc().await;
    assert!(locked(&lock_filter(&drone).await).contains(&e.to_string()));
    env.sql("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1", e).await;
    let mut o = Order::new();
    o.freeze(e);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.store.count_expired_locks().await.unwrap(), 0);
    assert_eq!(attempts(e).await, None);
}

/// The attempts go with the work: detaching the processing type or deleting the object.
#[tokio::test]
async fn attempts_go_with_the_work() {
    let env = env().await;
    let (_, drone) = env.user("w:drone").await;
    let d = env.doc().await;
    let e = env.doc().await;
    for x in [d, e] {
        fail(&drone, x, json!({"type": "w:Unpack", "message": "x"})).await.unwrap();
    }
    let n = |id: Uuid| {
        let store = env.store.clone();
        async move {
            store.client().await.unwrap().query_opt("SELECT 1 FROM failure_attempt WHERE object_id=$1", &[&id]).await.unwrap().is_some()
        }
    };
    assert!(n(d).await && n(e).await);
    let mut o = Order::new();
    o.detach(d, "w:Unpack");
    env.admin.order(&o).await.unwrap();
    assert!(!n(d).await, "detached");
    let mut o = Order::new();
    o.delete(e);
    env.admin.order(&o).await.unwrap();
    assert!(!n(e).await, "deleted");
}

/// The queue of a drone counts what a lock by filter would take: no object with an open failure
/// or in its waiting time.
#[tokio::test]
async fn queue_leaves_out_failed_and_waiting_work() {
    let env = env().await;
    let (_, drone) = env.user("w:drone").await;
    let [a, b, c] = [env.doc().await, env.doc().await, env.doc().await];
    fail(&drone, a, json!({"type": "w:Unpack", "message": "x"})).await.unwrap();
    fail(&drone, b, json!({"type": "w:Unpack", "message": "x", "final": true})).await.unwrap();
    let _ = c;
    let dr =
        env.admin.post_value("/drones", &json!({"name": format!("q-{}", Uuid::new_v4().simple()), "profiles": ["w:drone"]})).await.unwrap();
    let id: Uuid = dr["id"].as_str().unwrap().parse().unwrap();
    let mut o = Order::new();
    o.attach(id, "base:DroneConfig", json!({"filters": ["w:needsUnpack"]}));
    env.admin.order(&o).await.unwrap();
    let v = env.admin.get_q_value(&format!("/drones/{id}"), &[]).await.unwrap();
    assert_eq!(v["queue"][0]["open"], 1, "{v}");
}

/// A drone without `write` on the processing type reports a failure with its own valid lock by
/// filter on that type; without the lock, after it expired, or with the lock of someone else,
/// it is refused.
#[tokio::test]
async fn fail_with_an_own_lock_by_filter() {
    let env = env().await;
    let d = env.doc().await;
    let (_, drone) = env.user("w:docDrone").await;
    assert_eq!(err_id(fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err()), "rights.denied");
    let l = lock_filter(&drone).await;
    assert!(locked(&l).contains(&d.to_string()), "{l}");
    let a = fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap();
    assert_eq!((a["counted"].clone(), a["attempts"].clone()), (json!(true), json!(1)), "{a}");
    // the report claimed the lock's work: a repeat with the same lock is the same attempt
    let a = fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap();
    assert_eq!((a["counted"].clone(), a["attempts"].clone()), (json!(false), json!(1)), "{a}");
    // an expired lock by filter is no longer a right
    env.sql("UPDATE failure_attempt SET retry_after = NULL WHERE object_id=$1", d).await;
    env.sql("DELETE FROM lease WHERE object_id=$1", d).await;
    let l = lock_filter(&drone).await;
    assert!(locked(&l).contains(&d.to_string()), "{l}");
    env.sql("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1", d).await;
    assert_eq!(err_id(fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err()), "rights.denied");
    // a lock by filter of someone else does not count for the reporter
    env.sql("DELETE FROM lease WHERE object_id=$1", d).await;
    let (_, other) = env.user("w:docDrone").await;
    let l = lock_filter(&other).await;
    assert!(locked(&l).contains(&d.to_string()), "{l}");
    let err = fail(&drone, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err();
    assert_eq!(err_id(err), "rights.denied");
}

/// A report repeated with the same `Idempotency-Key` (its answer got lost) gets the first answer
/// and counts once, also without a lock.
#[tokio::test]
async fn fail_with_an_idempotency_key_counts_once() {
    let env = env().await;
    let d = env.doc().await;
    let mut o = Order::new();
    o.create(
        "p",
        None,
        json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
    );
    let id = env.admin.order(&o).await.unwrap().created["p"];
    env.admin.assign("w:drone", id).await.unwrap();
    let tok = env.admin.create_token(id).await.unwrap();
    let http = reqwest::Client::new();
    let send = || {
        http.post(format!("{}/v1/objects/{d}/fail", env.base))
            .bearer_auth(&tok)
            .header("Idempotency-Key", "fail-once")
            .json(&json!({"type": "w:Unpack", "message": "x"}))
            .send()
    };
    let first = send().await.unwrap();
    assert_eq!(first.status().as_u16(), 200);
    let a: Value = first.json().await.unwrap();
    let again = send().await.unwrap();
    assert_eq!(again.headers().get("idempotent-replay").and_then(|v| v.to_str().ok()), Some("true"));
    let b: Value = again.json().await.unwrap();
    assert_eq!((a["attempts"].clone(), b["attempts"].clone()), (json!(1), json!(1)), "{a} {b}");
    let list = env.admin.get_q_value("/failures", &[]).await.unwrap();
    assert!(list["failures"].as_array().unwrap().is_empty(), "one attempt of two allowed: {list}");
}

fn open_failures(list: &Value) -> Vec<String> {
    list["failures"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_string()).collect()
}

/// Work that fails finally again after a retry gets a fresh failure: open, listed, kept from
/// being frozen, left out by a lock by filter, and resolved by retry and discard as the first.
#[tokio::test]
async fn failing_again_after_a_retry_opens_a_fresh_failure() {
    let env = env().await;
    let d = env.doc().await;
    let (_, drone) = env.user("w:drone").await;
    let fin = |m: &str| json!({"type": "w:Unpack", "message": m, "final": true, "tool": "unzip", "toolVersion": "6.0"});
    assert_eq!(fail(&drone, d, fin("first")).await.unwrap()["failed"], true);
    let r = env.admin.post_value(&format!("/failures/{d}/w:Unpack/retry"), &json!({})).await.unwrap();
    assert_eq!(r["resolution"], "retried");
    // the second final failure names no tool: nothing of the first one stays
    let a = fail(&drone, d, json!({"type": "w:Unpack", "message": "second", "final": true})).await.unwrap();
    assert_eq!(a["failed"], true, "{a}");
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(v.has_type("w:UnpackFailure"));
    assert_eq!(v.attr("message").and_then(Value::as_str), Some("second"));
    for k in ["resolution", "resolvedAt", "resolvedBy", "tool", "toolVersion"] {
        assert!(v.attr(k).is_none_or(Value::is_null), "{k} of the earlier failure stayed: {:?}", v.attr(k));
    }
    let list = env.admin.get_q_value("/failures", &[]).await.unwrap();
    assert_eq!(open_failures(&list), vec![d.to_string()], "{list}");
    assert!(!locked(&lock_filter(&drone).await).contains(&d.to_string()), "an open failure is left out");
    let mut o = Order::new();
    o.freeze(d);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.no_freeze");
    // retry works again, and so does discard on the next final failure
    let r = env.admin.post_value(&format!("/failures/{d}/w:Unpack/retry"), &json!({})).await.unwrap();
    assert_eq!(r["resolution"], "retried");
    assert!(open_failures(&env.admin.get_q_value("/failures", &[]).await.unwrap()).is_empty());
    let l = lock_filter(&drone).await;
    assert!(locked(&l).contains(&d.to_string()), "found again after the retry");
    assert_eq!(fail(&drone, d, fin("third")).await.unwrap()["failed"], true, "under the drone's own lock");
    drone.post_value(&format!("/locks/{}/release", l["lock"].as_str().unwrap()), &json!({"ids": [d]})).await.unwrap();
    assert_eq!(open_failures(&env.admin.get_q_value("/failures", &[]).await.unwrap()), vec![d.to_string()]);
    let r = env.admin.post_value(&format!("/failures/{d}/w:Unpack/discard"), &json!({})).await.unwrap();
    assert_eq!(r["resolution"], "discarded");
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(!v.has_type("w:UnpackFailure") && !v.has_type("w:Unpack"));
    // the work attached anew after a discard fails with a fresh failure as well
    let mut o = Order::new();
    o.attach(d, "w:Unpack", json!({}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(fail(&drone, d, fin("fourth")).await.unwrap()["failed"], true);
    assert_eq!(open_failures(&env.admin.get_q_value("/failures", &[]).await.unwrap()), vec![d.to_string()]);
    // the processing type stays while its failure hangs: the failure type requires it
    let mut o = Order::new();
    o.detach(d, "w:Unpack");
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "integrity.violated");
    let r = env.admin.post_value(&format!("/failures/{d}/w:Unpack/discard"), &json!({})).await.unwrap();
    assert_eq!(r["resolution"], "discarded");
}

/// A facet attached anew after a detach starts with the values given now: the values of the
/// earlier attachment stay only in the object's versions.
#[tokio::test]
async fn a_facet_attached_anew_starts_empty() {
    let env = env().await;
    let d = env.doc().await;
    let mut o = Order::new();
    o.attach(d, "w:Note", json!({"label": "first", "kind": "k"}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(d, None).await.unwrap().attr("label").and_then(Value::as_str), Some("first"));
    let mut o = Order::new();
    o.detach(d, "w:Note");
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.attach(d, "w:Note", json!({"kind": "k"}));
    env.admin.order(&o).await.unwrap();
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(v.has_type("w:Note"));
    assert!(v.attr("label").is_none_or(Value::is_null), "the earlier value stayed: {:?}", v.attr("label"));
    // and within one order: detach and attach anew with a value
    let mut o = Order::new();
    o.detach(d, "w:Note");
    o.attach(d, "w:Note", json!({"label": "second", "kind": "k"}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(d, None).await.unwrap().attr("label").and_then(Value::as_str), Some("second"));
    // a required attribute is not brought back either: attaching anew without it is refused
    let mut o = Order::new();
    o.detach(d, "w:Note");
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.attach(d, "w:Note", json!({"label": "third"}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "value.required");
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(!v.has_type("w:Note"), "the refused order changed nothing");
}

/// A failure an earlier version attached anew with the resolution of the failure before it is
/// opened again at the next start; a failure resolved after it failed stays resolved.
#[tokio::test]
async fn the_start_repairs_a_failure_attached_anew_with_an_old_resolution() {
    let env = env().await;
    let (_, drone) = env.user("w:drone").await;
    let d = env.doc().await;
    assert_eq!(fail(&drone, d, json!({"type": "w:Unpack", "message": "m", "final": true})).await.unwrap()["failed"], true);
    // what an earlier version left: the new failure with the resolution of the one before
    env.sql(
        "UPDATE t_w_unpackfailure SET \"resolution\"='retried', \"resolvedAt\"=\"failedAt\" - interval '1 hour', \"resolvedBy\"='x' \
         WHERE object_id=$1 AND valid_to IS NULL",
        d,
    )
    .await;
    assert!(open_failures(&env.admin.get_q_value("/failures", &[]).await.unwrap()).is_empty(), "stuck");
    // a discarded failure on a result object, resolved after it failed
    let mut o = Order::new();
    o.create("r", None, json!({"w:Render": {"title": "r"}}));
    let r = drone.order(&o).await.unwrap().created["r"];
    assert_eq!(fail(&drone, r, json!({"type": "w:Render", "message": "m"})).await.unwrap()["failed"], true);
    env.sql("UPDATE t_w_renderfailure SET \"failedAt\"=\"failedAt\" - interval '1 hour' WHERE object_id=$1 AND valid_to IS NULL", r).await;
    env.admin.post_value(&format!("/failures/{r}/w:Render/discard"), &json!({})).await.unwrap();
    let _again = Store::connect(&db_url(), model(), 2).await.unwrap();
    assert_eq!(open_failures(&env.admin.get_q_value("/failures", &[]).await.unwrap()), vec![d.to_string()]);
    let v = env.admin.get_object(d, None).await.unwrap();
    assert!(v.attr("resolution").is_none_or(Value::is_null));
    let x = env.admin.post_value(&format!("/failures/{d}/w:Unpack/retry"), &json!({})).await.unwrap();
    assert_eq!(x["resolution"], "retried");
    assert!(!env.admin.get_object(d, None).await.unwrap().has_type("w:UnpackFailure"));
    let v = env.admin.get_object(r, None).await.unwrap();
    assert_eq!(v.attr("resolution").and_then(Value::as_str), Some("discarded"), "resolved after it failed: stays");
}

/// A write-protected object: a report without a lock is refused with `room.protected`, also for
/// a caller who holds `write` on the processing type; under the caller's own lock by filter it
/// counts.
#[tokio::test]
async fn fail_on_a_write_protected_object_needs_the_lock() {
    let env = env().await;
    let root = env.admin.rooms().await.unwrap()["root"];
    let mut o = Order::new();
    o.create("r", Some(root), json!({"base:Room": {"name": "guarded"}}));
    let room = env.admin.order(&o).await.unwrap().created["r"];
    let mut o = Order::new();
    o.create("d", Some(room), json!({"w:Doc": {"title": "d"}}));
    o.attach("d", "w:Unpack", json!({}));
    let d = env.admin.order(&o).await.unwrap().created["d"];
    let (_, holder) = env.user("w:drone").await;
    let (_, other) = env.user("w:drone").await;
    let l = lock_filter(&holder).await;
    assert!(locked(&l).contains(&d.to_string()), "{l}");
    env.admin.post_value(&format!("/rooms/{room}/protect"), &json!({})).await.unwrap();
    match fail(&other, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err() {
        ClientError::Api { status, error_id, params, .. } => {
            assert_eq!((status, error_id.as_str()), (403, "room.protected"), "{params}");
            assert_eq!((params["room"].clone(), params["art"].clone()), (json!(room.to_string()), json!("write")), "{params}");
        }
        e => panic!("{e}"),
    }
    let a = fail(&holder, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap();
    assert_eq!((a["counted"].clone(), a["attempts"].clone()), (json!(true), json!(1)), "under the lock: {a}");
}

/// Refusals of a failure report under a protection that are not the lock's: a caller without
/// `write` gets `rights.denied` naming no room; a caller whose `write` lies only in the protected
/// room gets `room.protected` naming it, also for an object that lies outside by a placement of
/// its own (not write-protected).
#[tokio::test]
async fn fail_refusals_under_a_protection() {
    let env = env().await;
    let root = env.admin.rooms().await.unwrap()["root"];
    let mut o = Order::new();
    o.create("r", Some(root), json!({"base:Room": {"name": "guarded"}}));
    let room = env.admin.order(&o).await.unwrap().created["r"];
    let mut o = Order::new();
    o.create("f", Some(root), json!({"base:Room": {"name": "free"}}));
    let free = env.admin.order(&o).await.unwrap().created["f"];
    let mut o = Order::new();
    o.create("d", Some(room), json!({"w:Doc": {"title": "d"}}));
    o.attach("d", "w:Unpack", json!({}));
    let d = env.admin.order(&o).await.unwrap().created["d"];
    let mut o = Order::new();
    o.place(d, free);
    env.admin.order(&o).await.unwrap();
    let (_, reader) = env.user("w:reader").await;
    let mut o = Order::new();
    o.create(
        "p",
        None,
        json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
    );
    let pid = env.admin.order(&o).await.unwrap().created["p"];
    env.admin.assign_in("w:roomDrone", pid, room).await.unwrap();
    let inside = Client::new(&env.base, &env.admin.create_token(pid).await.unwrap());
    env.admin.post_value(&format!("/rooms/{room}/protect"), &json!({})).await.unwrap();
    let v = env.admin.get_q_value(&format!("/objects/{d}"), &[]).await.unwrap();
    assert!(v.get("protectedBy").is_none(), "an own placement outside: not write-protected: {v}");
    match fail(&reader, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err() {
        ClientError::Api { status, error_id, params, .. } => {
            assert_eq!((status, error_id.as_str()), (404, "rights.denied"), "{params}");
            assert!(params.get("room").is_none(), "{params}");
        }
        e => panic!("{e}"),
    }
    match fail(&inside, d, json!({"type": "w:Unpack", "message": "x"})).await.unwrap_err() {
        ClientError::Api { status, error_id, params, .. } => {
            assert_eq!((status, error_id.as_str()), (403, "room.protected"), "{params}");
            assert_eq!((params["room"].clone(), params["art"].clone()), (json!(room.to_string()), json!("write")), "{params}");
        }
        e => panic!("{e}"),
    }
}

/// A lock by filter takes what the caller may write for the filter's type: `write` on it, or on
/// the type it requires (the document it hangs on); write on another type of the object does not
/// count.
#[tokio::test]
async fn a_lock_by_filter_needs_write_on_the_filters_type() {
    let env = env().await;
    let d = env.doc().await;
    let mut o = Order::new();
    o.attach(d, "w:Render", json!({}));
    env.admin.order(&o).await.unwrap();
    let (_, render) = env.user("w:renderWriter").await;
    let (_, unpack) = env.user("w:unpackWriter").await;
    let (_, doc) = env.user("w:docDrone").await;
    assert!(locked(&lock_filter(&render).await).is_empty(), "write on another type of the object does not count");
    // write on the document the processing type requires
    assert_eq!(locked(&lock_filter(&doc).await), vec![d.to_string()]);
    // write on the filter's type; `d` is held by the other drone now
    let d2 = env.doc().await;
    assert_eq!(locked(&lock_filter(&unpack).await), vec![d2.to_string()]);
    // a failure type is the kernel's alone: writable for nobody else, the administrator included
    let q = |w: &str| i3cm_client::ListQuery { where_: Some(w.into()), ..Default::default() };
    assert!(env.admin.list("w:Unpack", &q("_writable('w:UnpackFailure')")).await.unwrap().is_empty());
    assert!(!env.admin.list("w:Unpack", &q("_writable('w:Unpack')")).await.unwrap().is_empty());
}

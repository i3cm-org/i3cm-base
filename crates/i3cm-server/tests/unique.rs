//! Unique values and deleted objects: a deleted object holds no `@unique` or `@uniqueIn` value,
//! except one declared `@identifying`, which stays taken until the object is removed for good.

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
                    let url = db.database("unique_test").await.unwrap();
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

/// The kernel catalog plus a module `u`: items with a name unique per tenant, a message id that
/// is unique and `@identifying`, a code unique per room and a hash unique per room and
/// `@identifying`; documents (`u:Doc`) whose subtype `u:Scan` makes `h` unique per room among
/// scans, `@identifying` on the class; the module's configuration `u:Config` (one live object per
/// tenant).
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let s = json!({"kind": "string"});
    let attr = |name: &str, unique: bool, unique_in: bool, identifying: bool| {
        let mut a = json!({"name": name, "vt": s, "required": false, "list": false, "indexed": unique || unique_in, "unique": unique});
        if unique_in {
            a["uniqueIn"] = json!("room");
        }
        if identifying {
            a["identifying"] = json!(true);
        }
        a
    };
    let ty = |name: &str, extends: Option<&str>, attrs: Vec<Value>, extra: Value| {
        let (ns, local) = name.split_once(':').unwrap();
        let mut t = json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": extends,
            "attributes": attrs, "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []});
        for (k, v) in extra.as_object().unwrap() {
            t[k] = v.clone();
        }
        serde_json::from_value(t).unwrap()
    };
    c.types.push(ty(
        "u:Item",
        None,
        vec![
            attr("name", true, false, false),
            attr("msgId", true, false, true),
            attr("code", false, true, false),
            attr("hash", false, true, true),
        ],
        json!({}),
    ));
    c.types.push(ty("u:Doc", None, vec![attr("h", false, false, false)], json!({})));
    c.types.push(ty("u:Scan", Some("u:Doc"), vec![], json!({"uniqueInRoom": ["h"], "identifying": ["h"]})));
    c.types.push(ty("u:Config", Some("base:ModuleConfig"), vec![attr("greeting", false, false, false)], json!({})));
    c.modules.push(
        serde_json::from_value(json!({"name": "u", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": []}))
            .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    store: Store,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8).await.unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), store }
}

impl Env {
    async fn create(&self, t: &str, attrs: Value) -> Result<Uuid, ClientError> {
        let mut o = Order::new();
        o.create("x", None, json!({t: attrs}));
        Ok(self.admin.order(&o).await?.created["x"])
    }

    async fn delete(&self, id: Uuid) {
        let mut o = Order::new();
        o.delete(id);
        self.admin.order(&o).await.unwrap();
    }
}

fn err_id(e: &ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

fn params(e: &ClientError) -> Value {
    match e {
        ClientError::Api { params, .. } => params.clone(),
        _ => Value::Null,
    }
}

/// Created, deleted, created again with the same values: `@unique` and `@uniqueIn` values are
/// free once their object is deleted (also within one order); a live holder still refuses.
#[tokio::test]
async fn deleted_objects_free_their_unique_values() {
    let env = env().await;
    let first = env.create("u:Item", json!({"name": "n1", "code": "c1"})).await.unwrap();
    let e = env.create("u:Item", json!({"name": "n1"})).await.unwrap_err();
    assert_eq!(err_id(&e), "value.not_unique", "{e}");
    let e = env.create("u:Item", json!({"code": "c1"})).await.unwrap_err();
    assert_eq!(err_id(&e), "integrity.not_unique", "{e}");
    env.delete(first).await;
    let second = env.create("u:Item", json!({"name": "n1", "code": "c1"})).await.expect("the values are free after the delete");
    // deleting and creating in one order
    let mut o = Order::new();
    o.delete(second);
    o.create("x", None, json!({"u:Item": {"name": "n1", "code": "c1"}}));
    let third = env.admin.order(&o).await.expect("free within the same order").created["x"];
    // the type rows of the deleted objects carry the mark
    let c = env.store.client().await.unwrap();
    let marked: i64 = c
        .query_one(
            "SELECT count(*) FROM t_u_item WHERE object_id = ANY($1) AND valid_to IS NULL AND deleted_at IS NOT NULL",
            &[&vec![first, second]],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(marked, 2);
    assert!(env.admin.get_object(third, None).await.is_ok());
    // an object created and deleted in one order leaves nothing taken
    let mut o = Order::new();
    o.create("x", None, json!({"u:Item": {"name": "n2"}}));
    o.delete("x");
    env.admin.order(&o).await.unwrap();
    env.create("u:Item", json!({"name": "n2"})).await.expect("n2 is free");
}

/// `@identifying` values stay taken while their object is deleted: `value.not_unique` with
/// `deleted`, without naming the deleted object; until it is removed for good.
#[tokio::test]
async fn identifying_values_stay_taken_while_deleted() {
    let env = env().await;
    let item = env.create("u:Item", json!({"msgId": "<m1@x>", "hash": "h1"})).await.unwrap();
    let mut o = Order::new();
    o.create("s", None, json!({"u:Scan": {"h": "sh"}}));
    let scan = env.admin.order(&o).await.unwrap().created["s"];
    // live: as for any unique value
    let e = env.create("u:Item", json!({"msgId": "<m1@x>"})).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["deleted"].clone()), ("value.not_unique".to_string(), Value::Null), "{e}");
    env.delete(item).await;
    env.delete(scan).await;
    for (t, attrs, attr) in
        [("u:Item", json!({"msgId": "<m1@x>"}), "msgId"), ("u:Item", json!({"hash": "h1"}), "hash"), ("u:Scan", json!({"h": "sh"}), "h")]
    {
        let e = env.create(t, attrs).await.unwrap_err();
        let p = params(&e);
        assert_eq!((e.status(), err_id(&e)), (Some(409), "value.not_unique".to_string()), "{e}");
        assert_eq!((p["deleted"].clone(), p["attribute"].clone()), (json!(true), json!(attr)), "{p}");
        assert!(!p.to_string().contains(&item.to_string()) && !p.to_string().contains(&scan.to_string()), "not named: {p}");
        assert!(e.to_string().contains("deleted"), "{e}");
    }
    // a plain `h` on a document (not a scan) is not held
    let mut o = Order::new();
    o.create("d", None, json!({"u:Doc": {"h": "sh"}}));
    env.admin.order(&o).await.expect("only scans count");
    // removed for good: free
    let c = env.store.client().await.unwrap();
    let name: String =
        c.query_one("SELECT t.name FROM tenant t JOIN object o ON o.tenant_id=t.id WHERE o.id=$1", &[&item]).await.unwrap().get(0);
    env.store.purge_object(&name, item, Some(&name), "test").await.unwrap();
    env.create("u:Item", json!({"msgId": "<m1@x>", "hash": "h1"})).await.expect("free after the removal for good");
}

/// A type taken off before the object was deleted does not hold its `@identifying` value; one
/// still attached when it was deleted does.
#[tokio::test]
async fn a_type_taken_off_before_the_delete_holds_nothing() {
    let env = env().await;
    let mut o = Order::new();
    o.create("x", None, json!({"u:Doc": {"h": "-"}, "u:Item": {"msgId": "<off@x>", "hash": "off"}}));
    let x = env.admin.order(&o).await.unwrap().created["x"];
    let mut o = Order::new();
    o.detach(x, "u:Item");
    env.admin.order(&o).await.unwrap();
    env.delete(x).await;
    env.create("u:Item", json!({"msgId": "<off@x>", "hash": "off"})).await.expect("the detached type held nothing");
}

/// Objects deleted before deleting marked the rows of their types: the schema gives those rows
/// the object's mark once, so the plain unique values are free and `@identifying` ones held;
/// running it again changes nothing.
#[tokio::test]
async fn rows_of_objects_deleted_earlier_get_the_mark() {
    let env = env().await;
    let plain = env.create("u:Item", json!({"name": "old-plain"})).await.unwrap();
    let ident = env.create("u:Item", json!({"msgId": "<old@x>"})).await.unwrap();
    env.delete(plain).await;
    env.delete(ident).await;
    // as an earlier version left them
    let c = env.store.client().await.unwrap();
    c.execute("UPDATE t_u_item SET deleted_at=NULL WHERE object_id = ANY($1) AND valid_to IS NULL", &[&vec![plain, ident]]).await.unwrap();
    assert_eq!(err_id(&env.create("u:Item", json!({"name": "old-plain"})).await.unwrap_err()), "value.not_unique", "held by the old row");
    let stmt = i3cm_store::schema::deleted_rows_backfill("t_u_item");
    c.execute("DELETE FROM schema_state WHERE hash=$1", &[&i3cm_store::schema_ensure::hash(&stmt)]).await.unwrap();
    for _ in 0..2 {
        Store::connect(&db_url(), model(), 2).await.expect("the schema with the mark");
        let marked: i64 = c
            .query_one(
                "SELECT count(*) FROM t_u_item x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL \
                 WHERE x.object_id = ANY($1) AND x.valid_to IS NULL AND x.deleted_at = s.deleted_at",
                &[&vec![plain, ident]],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(marked, 2);
    }
    env.create("u:Item", json!({"name": "old-plain"})).await.expect("free after the mark");
    let e = env.create("u:Item", json!({"msgId": "<old@x>"})).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["deleted"].clone()), ("value.not_unique".to_string(), json!(true)), "{e}");
}

/// The configuration of a module, deleted, comes again: the deleted one no longer counts for the
/// one live configuration per tenant (`config.exists`), also where an earlier version deleted it
/// without marking the rows of its types (the schema marks them once).
#[tokio::test]
async fn a_deleted_configuration_makes_room_for_a_new_one() {
    let env = env().await;
    let first = env.create("u:Config", json!({"greeting": "a"})).await.unwrap();
    let e = env.create("u:Config", json!({"greeting": "b"})).await.unwrap_err();
    assert_eq!(err_id(&e), "config.exists", "{e}");
    env.delete(first).await;
    let second = env.create("u:Config", json!({"greeting": "b"})).await.expect("a new configuration after the delete");

    // as an earlier version left a deleted one: its rows unmarked, so the index still counts it
    env.delete(second).await;
    let c = env.store.client().await.unwrap();
    let tables = ["t_u_config", "t_base_moduleconfig"];
    for tb in tables {
        c.execute(&format!("UPDATE {tb} SET deleted_at=NULL WHERE object_id=$1 AND valid_to IS NULL"), &[&second]).await.unwrap();
    }
    assert_eq!(err_id(&env.create("u:Config", json!({"greeting": "c"})).await.unwrap_err()), "config.exists", "the old rows count");
    // (only now: a test opening the schema meanwhile would run the statement before the check)
    for tb in tables {
        let stmt = i3cm_store::schema::deleted_rows_backfill(tb);
        c.execute("DELETE FROM schema_state WHERE hash=$1", &[&i3cm_store::schema_ensure::hash(&stmt)]).await.unwrap();
    }
    Store::connect(&db_url(), model(), 2).await.expect("the schema with the mark");
    env.create("u:Config", json!({"greeting": "c"})).await.expect("a new configuration once the old rows are marked");
}

//! A type that becomes a folder type in an update: the new version of a module declares `extends
//! base:Folder` for a type with objects and names, in `folderTypes`, where the type kept its
//! items and its name before (`itemsFrom`, `nameFrom`). The module sync gives every object the
//! folder part, moves the values (frozen objects included, with a version of the kernel's own)
//! and reports `types.supertype_added`; a type whose objects are rooms is refused
//! (`folder.attach_room`).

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
                    let url = db.database("folder_upgrade_test").await.unwrap();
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

fn kernel_catalog() -> Catalog {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    serde_json::from_str(&json).unwrap()
}

fn attr(name: &str) -> Value {
    json!({"name": name, "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false})
}

fn ty(name: &str, extends: Option<&str>, attributes: &[&str]) -> Value {
    let (ns, local) = name.split_once(':').unwrap();
    json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": extends,
        "attributes": attributes.iter().map(|a| attr(a)).collect::<Vec<_>>(),
        "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
}

/// Version 1: `fz:Binder` with its own `name` and strong `items`; `fw:Space`, a type some of
/// whose objects are rooms; `fz:Shelf`, a folder type in both versions. Version 2: both extend
/// `base:Folder`; the binder drops `name` and `items` and names them in `itemsFrom` and
/// `nameFrom`.
fn catalog(v2: bool) -> Catalog {
    catalog_as(v2, if v2 { "2.0.0" } else { "1.0.0" })
}

/// [`catalog`] with the version number `version` for both modules.
fn catalog_as(v2: bool, version: &str) -> Catalog {
    let mut c = kernel_catalog();
    let folder = v2.then_some("base:Folder");
    for t in [
        ty("fz:Doc", None, &["title"]),
        ty("fz:Binder", folder, if v2 { &[] } else { &["name"] }),
        ty("fw:Space", folder, if v2 { &[] } else { &["title"] }),
        ty("fz:Shelf", Some("base:Folder"), &[]),
    ] {
        c.types.push(serde_json::from_value(t).unwrap());
    }
    if !v2 {
        c.references.push(
            serde_json::from_value(
                json!({"name": "fz:Binder.items", "holder": {"type": "fz:Binder", "end": "items", "min": 0, "max": null},
                "target": {"type": "fz:Doc", "end": "binders", "min": 0, "max": null}, "partOf": false, "ordered": false}),
            )
            .unwrap(),
        );
    }
    let folder_types = if v2 { json!([{"type": "fz:Binder", "itemsFrom": "items", "nameFrom": "name"}]) } else { json!([]) };
    c.modules.push(
        serde_json::from_value(json!({"name": "fz", "version": version, "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "folderTypes": folder_types, "profiles": []}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(
            json!({"name": "fw", "version": version, "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": []}),
        )
        .unwrap(),
    );
    c
}

async fn server(store: Store) -> String {
    let (addr, _task) = serve(store, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    format!("http://{addr}")
}

async fn make(c: &Client, room: Uuid, types: Value) -> Uuid {
    let mut o = Order::new();
    o.create("x", Some(room), types);
    c.order(&o).await.unwrap().created["x"]
}

async fn get(base: &str, c: &Client, path: &str) -> Value {
    let r = reqwest::Client::new().get(format!("{base}/v1{path}")).bearer_auth(c.token()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "{path}");
    r.json().await.unwrap()
}

fn ids(list: &Value) -> Vec<Uuid> {
    let mut v: Vec<Uuid> = list.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().parse().unwrap()).collect();
    v.sort();
    v
}

fn sorted(mut v: Vec<Uuid>) -> Vec<Uuid> {
    v.sort();
    v
}

#[tokio::test]
async fn a_type_becomes_a_folder_type_with_its_items_and_name() {
    let store = Store::connect(&db_url(), Model::new(catalog(false)).unwrap(), 8).await.unwrap();
    let tenant_name = format!("t-{}", Uuid::new_v4());
    let init = store.init_tenant(&tenant_name, "admin").await.unwrap();
    let base1 = server(store.clone()).await;
    let admin = Client::new(&base1, &init.token);
    let root = admin.rooms().await.unwrap()["root"];
    let room = make(&admin, root, json!({"base:Room": {"name": "work"}})).await;
    let d1 = make(&admin, room, json!({"fz:Doc": {"title": "d1"}})).await;
    let d2 = make(&admin, room, json!({"fz:Doc": {"title": "d2"}})).await;
    let d3 = make(&admin, room, json!({"fz:Doc": {"title": "d3"}})).await;
    let b1 = make(&admin, room, json!({"fz:Binder": {"name": "Contracts"}})).await;
    let b2 = make(&admin, room, json!({"fz:Binder": {"name": "Old"}})).await;
    let mut o = Order::new();
    o.link("fz:Binder.items", b1, d1).link("fz:Binder.items", b1, d2).link("fz:Binder.items", b2, d3);
    admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.freeze(b2);
    admin.order(&o).await.unwrap();
    // the strong reference protects its documents
    let mut o = Order::new();
    o.delete(d1);
    assert!(admin.order(&o).await.is_err(), "a binder of version 1 protects what it holds");
    // a space that is a room: its type cannot become a folder type later
    let space = make(&admin, root, json!({"base:Room": {"name": "space"}, "fw:Space": {"title": "s"}})).await;

    // the dry run of version 2 names what the sync would do
    let dry = store.install_dry_run(Model::new(catalog(true)).unwrap(), "fz").await.unwrap();
    let ours = dry.iter().find(|t| t["name"] == tenant_name.as_str()).expect("the tenant is in the dry run");
    let first = &ours["report"]["changes"][0];
    assert_eq!(first["id"], "types.supertype_added", "{ours}");
    assert_eq!((first["params"]["type"].as_str(), first["params"]["objects"].as_i64()), (Some("fz:Binder"), Some(2)), "{ours}");

    // version 2: the sync moves the binders
    let upgraded = Store::connect(&db_url(), Model::new(catalog(true)).unwrap(), 8).await.unwrap();
    let s = upgraded.sync_modules_named(&tenant_name).await.unwrap();
    let e = s.change_entries.iter().find(|e| e["params"]["type"] == "fz:Binder").unwrap_or_else(|| panic!("{s:?}"));
    assert_eq!(e["id"], "types.supertype_added");
    assert_eq!(
        e["params"],
        json!({"module": "fz", "type": "fz:Binder", "supertype": "base:Folder", "objects": 2, "frozen": 1, "items": 3, "names": 2}),
        "{e}"
    );
    assert_eq!(s.report()["changes"][0]["id"], "types.supertype_added", "{}", s.report());
    let refused = s.failed.iter().find(|e| e.params.get("module").and_then(Value::as_str) == Some("fw")).unwrap_or_else(|| panic!("{s:?}"));
    assert_eq!(refused.error_id, "folder.attach_room", "{refused:?}");
    assert_eq!(refused.params["id"], space.to_string());

    let base2 = server(upgraded.clone()).await;
    let admin = Client::new(&base2, &init.token);
    // items and name through base:Folder and base:Structure
    let v = get(&base2, &admin, &format!("/folders/{b1}")).await;
    assert_eq!(v["name"], "Contracts", "{v}");
    let v = get(&base2, &admin, &format!("/folders/{b1}/items")).await;
    assert_eq!(ids(&v["items"]), sorted(vec![d1, d2]), "{v}");
    let v = admin.get_object(b1, None).await.unwrap();
    let part = v.parts.iter().find(|p| p.type_name == "base:Structure").expect("the name lies in base:Structure");
    assert_eq!(part.attributes["name"], "Contracts");
    // the reverse end at every type names the binder
    let at = admin.ends(d1, "_folders", 10, 0).await.unwrap();
    assert_eq!(at.iter().map(|x| x.id).collect::<Vec<_>>(), vec![b1]);
    // the old values are gone from the database
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    let n: i64 = c
        .query_one("SELECT count(*) FROM r_fz_binder_items WHERE a_id = ANY($1) AND valid_to IS NULL", &[&vec![b1, b2]])
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0, "the old links ended");
    let n: i64 = c
        .query_one(
            "SELECT count(*) FROM t_fz_binder WHERE object_id = ANY($1) AND valid_to IS NULL AND \"name\" IS NOT NULL",
            &[&vec![b1, b2]],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0, "the old names emptied");
    // the frozen binder keeps its content as it was, and has a version of the kernel's
    let v = get(&base2, &admin, &format!("/folders/{b2}")).await;
    assert_eq!(v["name"], "Old", "{v}");
    let v = get(&base2, &admin, &format!("/folders/{b2}/items")).await;
    assert_eq!(ids(&v["items"]), vec![d3], "{v}");
    let versions = admin.versions(b2).await.unwrap();
    let last = versions.last().unwrap();
    assert!(last.kinds.contains(&"migration".to_string()), "{versions:?}");
    assert!(admin.versions(b1).await.unwrap().last().unwrap().kinds.contains(&"migration".to_string()));
    // filing protects nothing now: the document goes, its filing ends
    let mut o = Order::new();
    o.delete(d1);
    admin.order(&o).await.unwrap();
    let v = get(&base2, &admin, &format!("/folders/{b1}/items")).await;
    assert_eq!(ids(&v["items"]), vec![d2], "{v}");
    // nothing left to move: a second sync reports nothing
    let s = upgraded.sync_modules_named(&tenant_name).await.unwrap();
    assert!(s.change_entries.is_empty(), "{s:?}");
}

/// Whether the move is due goes by the data, not by the version the tenant recorded: a package
/// built again under the same version moves too. A binder that is a folder already through
/// another type keeps its name, and its old items join the ones it files (each once). An open
/// transaction with a binder of its own, or with a pending item of a binder that is a folder
/// already, blocks the move (`folder.move_blocked`, the module's sync fails) until it ends; the
/// next sync moves. One that creates new folders of the module's folder types blocks nothing.
#[tokio::test]
async fn the_move_goes_by_the_data_merges_and_waits_for_open_transactions() {
    let store = Store::connect(&db_url(), Model::new(catalog_as(false, "1.0.0")).unwrap(), 8).await.unwrap();
    let tenant_name = format!("t-{}", Uuid::new_v4());
    let init = store.init_tenant(&tenant_name, "admin").await.unwrap();
    let base1 = server(store.clone()).await;
    let admin = Client::new(&base1, &init.token);
    let root = admin.rooms().await.unwrap()["root"];
    let room = make(&admin, root, json!({"base:Room": {"name": "work"}})).await;
    let d1 = make(&admin, room, json!({"fz:Doc": {"title": "d1"}})).await;
    let d2 = make(&admin, room, json!({"fz:Doc": {"title": "d2"}})).await;
    let b = make(&admin, room, json!({"fz:Binder": {"name": "Binder"}, "fz:Shelf": {}, "base:Folder": {"name": "Shelf"}})).await;
    let mut o = Order::new();
    o.link("fz:Binder.items", b, d1).link("fz:Binder.items", b, d2).link("base:Folder.items", b, d2);
    admin.order(&o).await.unwrap();
    // a binder created in a transaction still open
    let t: Uuid = admin.post_value("/transactions", &json!({})).await.unwrap()["id"].as_str().unwrap().parse().unwrap();
    admin
        .post_value(
            "/orders",
            &json!({"transaction": t.to_string(), "ops": [{"op": "create", "ref": "x", "room": room.to_string(), "types": {"fz:Binder": {"name": "pending"}}}]}),
        )
        .await
        .unwrap();
    // a transaction still open that files another item in the binder that is a folder already:
    // the move holds the binder back as well (its pending link the move would not see)
    let t2: Uuid = admin.post_value("/transactions", &json!({})).await.unwrap()["id"].as_str().unwrap().parse().unwrap();
    admin
        .post_value(
            "/orders",
            &json!({"transaction": t2.to_string(), "ops": [{"op": "link", "reference": "base:Folder.items", "from": b.to_string(), "to": d1.to_string()}]}),
        )
        .await
        .unwrap();

    // version 2 under the number of version 1
    let upgraded = Store::connect(&db_url(), Model::new(catalog_as(true, "1.0.0")).unwrap(), 8).await.unwrap();
    let s = upgraded.sync_modules_named(&tenant_name).await.unwrap();
    let blocked = s.failed.iter().find(|e| e.params.get("module").and_then(Value::as_str) == Some("fz")).unwrap_or_else(|| panic!("{s:?}"));
    assert_eq!((blocked.error_id.as_str(), &blocked.params["type"]), ("folder.move_blocked", &json!("fz:Binder")), "{blocked:?}");
    // the first transaction ends; the second one still holds the binder
    admin.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await.unwrap();
    let s = upgraded.sync_modules_named(&tenant_name).await.unwrap();
    let blocked = s.failed.iter().find(|e| e.params.get("module").and_then(Value::as_str) == Some("fz")).unwrap_or_else(|| panic!("{s:?}"));
    assert_eq!((blocked.error_id.as_str(), &blocked.params["type"]), ("folder.move_blocked", &json!("fz:Binder")), "{blocked:?}");
    // both ended; the next sync moves
    admin.post_value(&format!("/transactions/{t2}/rollback"), &json!({})).await.unwrap();
    let s = upgraded.sync_modules_named(&tenant_name).await.unwrap();
    assert!(!s.failed.iter().any(|e| e.params.get("module").and_then(Value::as_str) == Some("fz")), "{s:?}");
    let e = s.change_entries.iter().find(|e| e["params"]["type"] == "fz:Binder").unwrap_or_else(|| panic!("{s:?}"));
    assert_eq!(
        e["params"],
        json!({"module": "fz", "type": "fz:Binder", "supertype": "base:Folder", "objects": 1, "frozen": 0, "items": 1, "names": 0}),
        "{e}"
    );
    let base2 = server(upgraded.clone()).await;
    let admin = Client::new(&base2, &init.token);
    let v = get(&base2, &admin, &format!("/folders/{b}")).await;
    assert_eq!(v["name"], "Shelf", "the name it had stays: {v}");
    let v = get(&base2, &admin, &format!("/folders/{b}/items")).await;
    assert_eq!(ids(&v["items"]), sorted(vec![d1, d2]), "{v}");
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    let n: i64 = c.query_one("SELECT count(*) FROM r_fz_binder_items WHERE a_id = $1 AND valid_to IS NULL", &[&b]).await.unwrap().get(0);
    assert_eq!(n, 0, "the old links ended");
    let n: i64 = c
        .query_one("SELECT count(*) FROM t_fz_binder WHERE object_id = $1 AND valid_to IS NULL AND \"name\" IS NOT NULL", &[&b])
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0, "the old name emptied");
    // nothing left to move
    let s = upgraded.sync_modules_named(&tenant_name).await.unwrap();
    assert!(s.change_entries.is_empty(), "{s:?}");
    // an open transaction that creates folders of the module's folder types (their folder part
    // pending) holds nothing back: nothing of them needs the move
    let t3: Uuid = admin.post_value("/transactions", &json!({})).await.unwrap()["id"].as_str().unwrap().parse().unwrap();
    admin
        .post_value(
            "/orders",
            &json!({"transaction": t3.to_string(), "ops": [
                {"op": "create", "ref": "s", "room": room.to_string(), "types": {"fz:Shelf": {}, "base:Folder": {"name": "new shelf"}}},
                {"op": "create", "ref": "b", "room": room.to_string(), "types": {"fz:Binder": {}, "base:Folder": {"name": "new binder"}}}]}),
        )
        .await
        .unwrap();
    let s = upgraded.sync_modules_named(&tenant_name).await.unwrap();
    assert!(!s.failed.iter().any(|e| e.params.get("module").and_then(Value::as_str) == Some("fz")), "{s:?}");
    assert!(s.change_entries.is_empty(), "{s:?}");
    admin.post_value(&format!("/transactions/{t3}/rollback"), &json!({})).await.unwrap();
}

//! Structures and folders: `base:Structure` (the name of rooms and folders), `base:Folder` with
//! its tree over `parent`, its whole over `of`, what it files in `items` (`@weak`), coincident
//! structures (room and folder at once), the compartments and accepted types of a module's
//! folder type, and the routes under `/v1/folders`.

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
                    let url = db.database("folders_test").await.unwrap();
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

fn ty(name: &str, extends: Option<&str>) -> Value {
    let (ns, local) = name.split_once(':').unwrap();
    json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": extends,
        "attributes": if extends.is_some() { json!([]) } else { json!([{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}]) },
        "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
}

/// The kernel catalog plus a module `fx`: documents and notes, projects, a binder (a folder type
/// with a compartment `contracts` that accepts documents only) and a project folder (a folder
/// type that is a part of its project over a narrower reference).
fn catalog() -> Catalog {
    let mut c = kernel_catalog();
    for t in [
        ty("fx:Doc", None),
        ty("fx:Note", None),
        ty("fx:Project", None),
        ty("fx:Binder", Some("base:Folder")),
        ty("fx:ProjectFolder", Some("base:Folder")),
        ty("fy:Case", Some("base:Folder")),
    ] {
        c.types.push(serde_json::from_value(t).unwrap());
    }
    c.references.push(
        serde_json::from_value(json!({"name": "fx:Note.about", "holder": {"type": "fx:Note", "end": "about", "min": 0, "max": 1},
            "target": {"type": "fx:Doc", "end": "notes", "min": 0, "max": null}, "partOf": false, "ordered": false}))
        .unwrap(),
    );
    c.references.push(
        serde_json::from_value(
            json!({"name": "fx:ProjectFolder.project", "holder": {"type": "fx:ProjectFolder", "end": "project", "min": 0, "max": 1},
            "target": {"type": "fx:Project", "end": "folders", "min": 0, "max": null}, "partOf": true, "ordered": false}),
        )
        .unwrap(),
    );
    let all = ["fx:Doc", "fx:Note", "fx:Project", "fx:Binder", "fx:ProjectFolder", "base:Folder"];
    c.modules.push(
        serde_json::from_value(json!({"name": "fy", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "folderTypes": [{"type": "fy:Case", "compartments": [{"key": "files", "title": {"en": "Files"}}]}], "profiles": []}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "fx", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "folderTypes": [{"type": "fx:Binder", "compartments": [{"key": "contracts", "title": {"de": "Verträge", "en": "Contracts"}}], "accepts": ["fx:Doc"]}],
            "profiles": [
                {"name": "fx:clerk", "rights": [{"sign": "+", "art": ["read", "write", "create", "delete"], "types": all}]},
                {"name": "fx:docs", "rights": [{"sign": "+", "art": ["read", "write", "create", "delete"], "types": ["fx:Doc"]},
                    {"sign": "+", "art": ["read"], "types": ["base:Folder", "fx:Binder"]}]},
                {"name": "fx:deleter", "rights": [{"sign": "+", "art": ["read", "delete"], "types": ["fx:Doc"]}]},
                {"name": "fx:rooms", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["base:Room"]}]},
                {"name": "fx:folders", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Folder"]}]},
                {"name": "fx:folderwriter", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["base:Folder"]}]},
                {"name": "fx:roombuilder", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["base:Room"]},
                    {"sign": "block", "art": ["read", "create"], "types": ["base:Folder"]}]},
                {"name": "fx:binders", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["fx:Binder"]}]},
                {"name": "fx:bindermaker", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["fx:Binder"]}]},
                {"name": "fx:bindernofolder", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["fx:Binder"]},
                    {"sign": "block", "art": ["create"], "types": ["base:Folder"]}]},
                {"name": "fx:notes", "rights": [{"sign": "+", "art": ["read"], "types": ["fx:Note"]}]}
            ]}))
        .unwrap(),
    );
    c
}

struct Env {
    admin: Client,
    base: String,
    root: Uuid,
    http: reqwest::Client,
}

async fn env() -> Env {
    env_with(catalog()).await
}

async fn env_with(c: Catalog) -> Env {
    let store = Store::connect(&db_url(), Model::new(c).unwrap(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-folders-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    let root = admin.rooms().await.unwrap()["root"];
    Env { admin, base, root, http: reqwest::Client::new() }
}

fn err_id(e: i3cm_client::ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

impl Env {
    /// A person with a login and one profile assigned in `room` (the root without one).
    async fn user(&self, profile: &str, room: Option<Uuid>) -> Client {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": profile}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        self.admin.assign_in(profile, id, room.unwrap_or(self.root)).await.unwrap();
        let tok = self.admin.create_token(id).await.unwrap();
        Client::new(&self.base, &tok)
    }

    /// A person with a login and several profiles, each assigned in its room.
    async fn user_in(&self, assigned: &[(&str, Uuid)]) -> Client {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "several"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        for (profile, room) in assigned {
            self.admin.assign_in(profile, id, *room).await.unwrap();
        }
        let tok = self.admin.create_token(id).await.unwrap();
        Client::new(&self.base, &tok)
    }

    async fn make(&self, room: Uuid, types: Value) -> Uuid {
        let mut o = Order::new();
        o.create("x", Some(room), types);
        self.admin.order(&o).await.unwrap().created["x"]
    }

    async fn room(&self, name: &str) -> Uuid {
        self.make(self.root, json!({"base:Room": {"name": name}})).await
    }

    async fn folder(&self, room: Uuid, name: &str) -> Uuid {
        self.make(room, json!({"base:Folder": {"name": name}})).await
    }

    async fn sub(&self, room: Uuid, parent: Uuid, name: &str) -> Uuid {
        let mut o = Order::new();
        o.create("x", Some(room), json!({"base:Folder": {"name": name}}));
        o.link("base:Folder.parent", "x", parent);
        self.admin.order(&o).await.unwrap().created["x"]
    }

    /// A request to the API with `c`'s token: status and JSON body.
    async fn call(&self, c: &Client, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(method, format!("{}/v1{path}", self.base)).bearer_auth(c.token());
        if let Some(b) = body {
            r = r.json(&b);
        }
        let resp = r.send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, c: &Client, path: &str) -> Value {
        let (s, v) = self.call(c, reqwest::Method::GET, path, None).await;
        assert_eq!(s, 200, "{path}: {v}");
        v
    }
}

fn ids(list: &Value) -> Vec<Uuid> {
    list.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().parse().unwrap()).collect()
}

/// `base:Structure` holds the name of rooms and folders; the rights on `base:Room` cover it at a
/// room, those on `base:Folder` at a folder. Rights never name `base:Structure`, and modules do not
/// derive from it.
#[tokio::test]
async fn the_name_of_a_structure_follows_its_room_or_folder() {
    let env = env().await;
    let home = env.room("home").await;
    let r = env.make(home, json!({"base:Room": {"name": "r1"}})).await;
    let v = env.admin.get_object(r, None).await.unwrap();
    let part = v.parts.iter().find(|p| p.type_name == "base:Structure").expect("the name lies in base:Structure");
    assert_eq!(part.attributes["name"], "r1");
    // the room's name is written as before, under base:Room
    let mut o = Order::new();
    o.update(r, json!({"base:Room": {"name": "r2"}}));
    env.admin.order(&o).await.unwrap();

    // a right on base:Room reads and writes the name of a room, not of a folder
    let rooms = env.user("fx:rooms", Some(home)).await;
    let v = rooms.get_object(r, None).await.unwrap();
    assert!(v.parts.iter().any(|p| p.type_name == "base:Structure" && p.attributes["name"] == "r2"));
    let mut o = Order::new();
    o.update(r, json!({"base:Room": {"name": "r3"}}));
    rooms.order(&o).await.unwrap();
    let f = env.folder(home, "f").await;
    assert_eq!(err_id(rooms.get_object(f, None).await.unwrap_err()), "object.not_found", "a room right reads no folder");
    // a right on base:Folder reads the folder's name, not the room's
    let folders = env.user("fx:folders", Some(home)).await;
    let v = folders.get_object(f, None).await.unwrap();
    assert!(v.parts.iter().any(|p| p.type_name == "base:Structure" && p.attributes["name"] == "f"));
    assert_eq!(err_id(folders.get_object(r, None).await.unwrap_err()), "object.not_found");

    // rights naming base:Structure are refused at load, a module type derived from it too
    let mut c = catalog();
    c.modules.last_mut().unwrap().profiles.push(
        serde_json::from_value(json!({"name": "fx:structure", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Structure"]}]}))
            .unwrap(),
    );
    assert_eq!(Model::new(c).unwrap_err().error_id, "rights.structure_type");
    let mut c = catalog();
    c.types.push(serde_json::from_value(ty("fx:Shelf", Some("base:Structure"))).unwrap());
    assert_eq!(Model::new(c).unwrap_err().error_id, "type.structural_subtype");
}

/// Folders form trees over `parent`: a cycle is refused, and a folder is a part of one whole
/// only (its parent folder, or its object over `of` or a folder type's own reference).
#[tokio::test]
async fn folders_form_trees_with_one_whole() {
    let env = env().await;
    let a = env.folder(env.root, "a").await;
    let b = env.sub(env.root, a, "b").await;
    let c = env.sub(env.root, b, "c").await;
    for (from, to) in [(a, c), (a, a), (b, c)] {
        let mut o = Order::new();
        o.link("base:Folder.parent", from, to);
        let e = err_id(env.admin.order(&o).await.unwrap_err());
        assert!(e == "folder.cycle" || e == "integrity.violated", "{from} -> {to}: {e}");
    }
    let mut o = Order::new();
    o.link("base:Folder.parent", a, c);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.cycle");

    // a top folder of a project: no parent besides
    let p = env.make(env.root, json!({"fx:Project": {"title": "p"}})).await;
    let mut o = Order::new();
    o.create("d", Some(env.root), json!({"base:Folder": {"name": "d"}}));
    o.link("base:Folder.of", "d", p);
    let d = env.admin.order(&o).await.unwrap().created["d"];
    let mut o = Order::new();
    o.link("base:Folder.parent", d, a);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.two_wholes");
    let mut o = Order::new();
    o.link("base:Folder.of", b, p);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.two_wholes");
    // a folder type's own part reference counts as a whole as well
    let mut o = Order::new();
    o.create("pf", Some(env.root), json!({"fx:ProjectFolder": {}, "base:Folder": {"name": "pf"}}));
    o.link("fx:ProjectFolder.project", "pf", p);
    let pf = env.admin.order(&o).await.unwrap().created["pf"];
    let mut o = Order::new();
    o.link("base:Folder.of", pf, p);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.two_wholes");

    // the folders of the project: GET /v1/folders?of=
    let v = env.get(&env.admin, &format!("/folders?of={p}")).await;
    let mut got = ids(&v["folders"]);
    got.sort();
    let mut want = vec![d, pf];
    want.sort();
    assert_eq!(got, want);
}

/// Folders nest without a depth limit: a chain of 5 and of 30 folders is linked (no
/// `partOf.too_deep`), and every sub-folder lies where the top folder lies, also after the top
/// folder moved to another room.
#[tokio::test]
async fn folders_nest_without_a_depth_limit() {
    let env = env().await;
    for depth in [5usize, 30] {
        let here = env.room(&format!("here-{depth}")).await;
        let there = env.room(&format!("there-{depth}")).await;
        let mut o = Order::new();
        o.create("f0", Some(here), json!({"base:Folder": {"name": "f0"}}));
        for i in 1..depth {
            o.create(&format!("f{i}"), Some(here), json!({"base:Folder": {"name": format!("f{i}")}}));
            o.link("base:Folder.parent", format!("f{i}"), format!("f{}", i - 1));
        }
        let res = env.admin.order(&o).await.unwrap();
        let top = res.created["f0"];
        let deepest = res.created[&format!("f{}", depth - 1)];
        // one more level on an existing chain
        let extra = env.sub(here, deepest, "extra").await;
        let mut o = Order::new();
        o.move_to(top, there);
        env.admin.order(&o).await.unwrap();
        for x in [deepest, extra] {
            let v = env.admin.get_object(x, None).await.unwrap();
            assert!(v.rooms.contains(&there), "depth {depth}: the part follows its top folder: {:?}", v.rooms);
        }
        // a right on folders in the new room reads the deepest folder
        let reader = env.user("fx:folders", Some(there)).await;
        reader.get_object(extra, None).await.unwrap();
        // the path names every level
        let v = env.get(&env.admin, &format!("/folders/{extra}")).await;
        assert_eq!(v["path"].as_array().unwrap().len(), depth, "{v}");
        assert_eq!(v["parent"].as_str().unwrap(), deepest.to_string());
    }
}

/// A coincident structure (room and folder at once) is created as one; its parent folder is
/// the kernel's and follows its room; it files nothing in `items`; a room never becomes a
/// folder later.
#[tokio::test]
async fn coincident_structures_follow_their_room() {
    let env = env().await;
    let both = |name: &str| json!({"base:Room": {"name": name}, "base:Folder": {}});
    let p = env.make(env.root, both("p")).await;
    let q = env.make(env.root, both("q")).await;
    let plain = env.room("plain").await;
    let c = env.make(p, both("c")).await;
    let v = env.get(&env.admin, &format!("/folders/{c}")).await;
    assert_eq!(v["coincident"], true);
    assert_eq!(v["room"].as_str().unwrap(), c.to_string());
    assert_eq!(v["parent"].as_str().unwrap(), p.to_string(), "the parent folder is the room's parent");
    // a room lies in its parent only
    assert_eq!(env.admin.get_object(c, None).await.unwrap().rooms, vec![p]);
    // `parent` and `children` stay the room's ends on a room that is a folder too
    let end_ids = |v: &Value| v.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let v = env.get(&env.admin, &format!("/objects/{c}/ends/parent")).await;
    assert_eq!(end_ids(&v), vec![p.to_string()], "the parent room: {v}");
    let v = env.get(&env.admin, &format!("/objects/{p}/ends/children")).await;
    assert!(end_ids(&v).contains(&c.to_string()), "the child rooms: {v}");

    // the parent folder is the kernel's
    let other = env.folder(env.root, "other").await;
    let mut o = Order::new();
    o.link("base:Folder.parent", c, other);
    let e = err_id(env.admin.order(&o).await.unwrap_err());
    assert!(e == "folder.coincident_parent" || e == "integrity.violated", "{e}");
    let mut o = Order::new();
    o.link("base:Folder.parent", other, p);
    assert_eq!(
        err_id(env.admin.order(&o).await.unwrap_err()),
        "folder.coincident_parent",
        "a sub-folder of a coincident structure is a sub-room"
    );
    let mut o = Order::new();
    o.link("base:Folder.of", c, p);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.two_wholes");

    // moving the room moves the folder: under another coincident structure, under a plain room
    let mut o = Order::new();
    o.link("base:Room.parent", c, q);
    env.admin.order(&o).await.unwrap();
    let v = env.get(&env.admin, &format!("/folders/{c}")).await;
    assert_eq!(v["parent"].as_str().unwrap(), q.to_string());
    assert_eq!(env.admin.get_object(c, None).await.unwrap().rooms, vec![q]);
    let mut o = Order::new();
    o.link("base:Room.parent", c, plain);
    env.admin.order(&o).await.unwrap();
    let v = env.get(&env.admin, &format!("/folders/{c}")).await;
    assert!(v["parent"].is_null(), "{v}");
    let top = env.get(&env.admin, "/folders").await;
    assert!(ids(&top["folders"]).contains(&c), "now a top folder");

    // its content are its placements, never items
    let doc = env.make(q, json!({"fx:Doc": {"title": "d"}})).await;
    let mut o = Order::new();
    o.link("base:Folder.items", q, doc);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.coincident_items");
    let v = env.get(&env.admin, &format!("/folders/{q}/items")).await;
    assert_eq!(ids(&v["items"]), vec![doc], "{v}");
    // its folder operations come with a room kind: none yet
    let (s, v) = env.call(&env.admin, reqwest::Method::POST, &format!("/folders/{q}/items"), Some(json!({"object": doc}))).await;
    assert_eq!((s, v["error_id"].as_str().unwrap()), (409, "folder.coincident"));

    // a room becomes a folder only when it is created as one
    let mut o = Order::new();
    o.attach(plain, "base:Folder", json!({}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.attach_room");
    let mut o = Order::new();
    o.attach(plain, "fx:Binder", json!({}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.attach_room");
}

/// A folder type's compartments come with each new folder of the type and stay with it; its
/// `accepts` limits what is filed below it.
#[tokio::test]
async fn compartments_stay_with_their_folder() {
    let env = env().await;
    let b = env.make(env.root, json!({"fx:Binder": {}, "base:Folder": {"name": "binder"}})).await;
    let v = env.get(&env.admin.clone().with_lang("de"), &format!("/folders/{b}")).await;
    let comps = v["compartments"].as_array().unwrap();
    assert_eq!(comps.len(), 1, "{v}");
    assert_eq!(comps[0]["key"], "contracts");
    let k: Uuid = comps[0]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(comps[0]["name"], "Contracts");
    let de = env.admin.clone().with_lang("de");
    let (_, v) = env.call(&de, reqwest::Method::GET, &format!("/folders/{k}"), None).await;
    assert_eq!(v["compartment"], "contracts", "{v}");

    // neither renamed, moved nor deleted on its own; `compartment` is the kernel's
    let other = env.folder(env.root, "other").await;
    let mut o = Order::new();
    o.update(k, json!({"base:Folder": {"name": "x"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.compartment_fixed");
    let mut o = Order::new();
    o.update(other, json!({"base:Folder": {"compartment": "contracts"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.compartment_fixed");
    let mut o = Order::new();
    o.delete(k);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.compartment_fixed");
    let mut o = Order::new();
    o.ops.push(json!({"op": "unlink", "id": k, "end": "parent"}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.compartment_fixed");

    // the binder accepts documents, in the compartment and in a sub-folder of it too
    let doc = env.make(env.root, json!({"fx:Doc": {"title": "contract"}})).await;
    let note = env.make(env.root, json!({"fx:Note": {"title": "note"}})).await;
    let below = env.sub(env.root, k, "below").await;
    for f in [b, k, below] {
        let mut o = Order::new();
        o.link("base:Folder.items", f, note);
        assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.type_not_accepted", "{f}");
        let mut o = Order::new();
        o.link("base:Folder.items", f, doc);
        env.admin.order(&o).await.unwrap();
    }
    // the compartment goes with its binder, the documents stay
    let mut o = Order::new();
    o.delete(b);
    env.admin.order(&o).await.unwrap();
    for x in [k, below] {
        assert!(env.admin.get_object(x, None).await.map(|v| v.deleted).unwrap_or(true), "{x} goes with the binder");
    }
    assert!(!env.admin.get_object(doc, None).await.unwrap().deleted);
}

/// Filing protects nothing: deleting a filed object ends its filing in every folder, also in
/// folders the deleting caller can neither read nor write.
#[tokio::test]
async fn deleting_an_object_ends_its_filing_everywhere() {
    let env = env().await;
    let room = env.room("work").await;
    let f = env.folder(room, "f").await;
    let g = env.folder(env.root, "g").await;
    let doc = env.make(room, json!({"fx:Doc": {"title": "d"}})).await;
    for x in [f, g] {
        let mut o = Order::new();
        o.link("base:Folder.items", x, doc);
        env.admin.order(&o).await.unwrap();
    }
    let deleter = env.user("fx:deleter", Some(room)).await;
    let mut o = Order::new();
    o.delete(doc);
    deleter.order(&o).await.unwrap();
    for x in [f, g] {
        let v = env.get(&env.admin, &format!("/folders/{x}/items")).await;
        assert_eq!(v["items"], json!([]), "{v}");
        assert_eq!(v["hidden"], 0);
    }
}

/// The folder routes: the top folders, sub-folders paged, what a folder files with the number of
/// entries the caller cannot read, filing and taking out, new sub-folders, renaming, deleting.
#[tokio::test]
async fn the_folder_routes() {
    let env = env().await;
    let room = env.room("office").await;
    let top = env.folder(room, "Archive").await;
    let mut subs = vec![];
    for n in ["b", "a", "c"] {
        subs.push(env.sub(room, top, n).await);
    }
    // a reader of documents and folders in the room
    let docs = env.user("fx:docs", Some(room)).await;
    let v = env.get(&docs, "/folders").await;
    assert_eq!(ids(&v["folders"]), vec![top], "{v}");
    assert_eq!(v["folders"][0]["hasChildren"], true);
    let v = env.get(&docs, "/folders?q=arch").await;
    assert_eq!(ids(&v["folders"]), vec![top]);
    let v = env.get(&docs, "/folders?q=nothing").await;
    assert_eq!(ids(&v["folders"]), Vec::<Uuid>::new());

    // sub-folders by name, a page at a time
    let mut seen = vec![];
    let mut cursor: Option<String> = None;
    loop {
        let path = match &cursor {
            Some(c) => format!("/folders/{top}/children?limit=1&cursor={c}"),
            None => format!("/folders/{top}/children?limit=1"),
        };
        let v = env.get(&docs, &path).await;
        seen.extend(v["children"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()));
        match v["next"].as_str() {
            Some(n) => cursor = Some(n.to_string()),
            None => break,
        }
    }
    assert_eq!(seen, vec!["a", "b", "c"]);

    // what the folder files: a note the reader cannot read counts in `hidden` only
    let doc = env.make(room, json!({"fx:Doc": {"title": "Invoice"}})).await;
    let note = env.make(room, json!({"fx:Note": {"title": "secret"}})).await;
    let clerk = env.user("fx:clerk", Some(room)).await;
    for x in [doc, note] {
        let (s, v) = env.call(&clerk, reqwest::Method::POST, &format!("/folders/{top}/items"), Some(json!({"object": x}))).await;
        assert_eq!(s, 200, "{v}");
    }
    let v = env.get(&docs, &format!("/folders/{top}/items")).await;
    assert_eq!(ids(&v["items"]), vec![doc], "{v}");
    assert_eq!(v["hidden"], 1);
    let v = env.get(&docs, &format!("/folders/{top}/items?q=zzz")).await;
    assert_eq!(v["items"], json!([]));
    assert_eq!(v["hidden"], 1, "hidden counts all entries, whatever q says");
    // the reader may not write the folder: filing is refused
    let (s, v) = env.call(&docs, reqwest::Method::POST, &format!("/folders/{top}/items"), Some(json!({"object": doc}))).await;
    assert_eq!((s, v["error_id"].as_str().unwrap()), (404, "rights.denied"), "{v}");
    // taking out an entry the caller cannot read answers as a missing one
    for x in [note, Uuid::new_v4()] {
        let (s, v) = env.call(&docs, reqwest::Method::DELETE, &format!("/folders/{top}/items/{x}"), None).await;
        assert_eq!((s, v["error_id"].as_str().unwrap()), (404, "folder.item_unknown"), "{v}");
    }
    let (s, _) = env.call(&clerk, reqwest::Method::DELETE, &format!("/folders/{top}/items/{doc}"), None).await;
    assert_eq!(s, 200);
    let v = env.get(&clerk, &format!("/folders/{top}/items")).await;
    assert_eq!(ids(&v["items"]), vec![note]);

    // a new sub-folder, renamed, deleted
    let (s, v) = env.call(&clerk, reqwest::Method::POST, &format!("/folders/{top}/children"), Some(json!({"name": "d"}))).await;
    assert_eq!(s, 200, "{v}");
    let d: Uuid = v["created"]["folder"].as_str().unwrap().parse().unwrap();
    let v = env.get(&clerk, &format!("/folders/{d}")).await;
    assert_eq!(v["parent"].as_str().unwrap(), top.to_string());
    assert_eq!(v["path"][0]["title"], "Archive");
    assert_eq!(v["_may"]["rename"], true, "{v}");
    let (s, v) = env.call(&clerk, reqwest::Method::PATCH, &format!("/folders/{d}"), Some(json!({"name": "e"}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(env.get(&clerk, &format!("/folders/{d}")).await["name"], "e");
    let (s, v) = env.call(&clerk, reqwest::Method::DELETE, &format!("/folders/{d}?dry_run=true"), None).await;
    assert_eq!(s, 200, "{v}");
    let (s, _) = env.call(&clerk, reqwest::Method::DELETE, &format!("/folders/{d}"), None).await;
    assert_eq!(s, 200);
    let (s, v) = env.call(&clerk, reqwest::Method::GET, &format!("/folders/{d}"), None).await;
    assert_eq!((s, v["error_id"].as_str().unwrap()), (404, "object.not_found"));

    // the catalog lists the folder types
    let cat = env.get(&env.admin, "/catalog").await;
    let fx = cat["modules"].as_array().unwrap().iter().find(|m| m["name"] == "fx").unwrap();
    assert_eq!(fx["folderTypes"][0]["type"], "fx:Binder");
    assert_eq!(fx["folderTypes"][0]["compartments"][0]["title"]["de"], "Verträge");
}

fn listed(v: &[i3cm_client::Summary]) -> Vec<Uuid> {
    v.iter().map(|s| s.id).collect()
}

/// Lists over `base:Structure` take the right on the room part of rooms and on the folder part
/// of the rest: a right on folders lists no room, a right on rooms no folder, and a block on
/// folders neither hides rooms nor stops creating one.
#[tokio::test]
async fn structure_lists_follow_the_part_of_each_object() {
    let env = env().await;
    let home = env.room("home").await;
    let sub = env.make(home, json!({"base:Room": {"name": "sub"}})).await;
    let f = env.folder(home, "f").await;
    let q = i3cm_client::ListQuery::default();
    let folders = env.user("fx:folders", Some(home)).await;
    let got = listed(&folders.list("base:Structure", &q).await.unwrap());
    assert!(got.contains(&f) && !got.contains(&sub), "a right on folders lists no room: {got:?}");
    let rooms = env.user("fx:rooms", Some(home)).await;
    let got = listed(&rooms.list("base:Structure", &q).await.unwrap());
    assert!(got.contains(&sub) && !got.contains(&f), "a right on rooms lists no folder: {got:?}");
    let builder = env.user("fx:roombuilder", Some(home)).await;
    let got = listed(&builder.list("base:Structure", &q).await.unwrap());
    assert!(got.contains(&sub) && !got.contains(&f), "a block on folders hides no room: {got:?}");
    let mut o = Order::new();
    o.create("r", Some(home), json!({"base:Room": {"name": "new"}}));
    builder.order(&o).await.expect("a block on folders does not stop creating a room");
    let mut o = Order::new();
    o.create("x", Some(home), json!({"base:Folder": {"name": "x"}}));
    assert_eq!(err_id(builder.order(&o).await.unwrap_err()), "rights.denied");
}

/// No cycle over any part reference: a folder is no part of itself over `of`, nor of a folder
/// below it.
#[tokio::test]
async fn folders_are_no_part_of_themselves() {
    let env = env().await;
    let a = env.folder(env.root, "a").await;
    let b = env.sub(env.root, a, "b").await;
    for (from, to) in [(a, b), (a, a)] {
        let mut o = Order::new();
        o.link("base:Folder.of", from, to);
        assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.cycle", "{from} of {to}");
    }
}

/// A sub-folder changes its parent: it needs write on the parent folder, and a frozen parent
/// takes none.
#[tokio::test]
async fn a_sub_folder_needs_a_writable_parent() {
    let env = env().await;
    let mine = env.room("mine").await;
    let theirs = env.room("theirs").await;
    let p = env.folder(theirs, "p").await;
    let writer = env.user_in(&[("fx:folderwriter", mine), ("fx:folders", theirs)]).await;
    let mut o = Order::new();
    o.create("x", Some(mine), json!({"base:Folder": {"name": "x"}}));
    o.link("base:Folder.parent", "x", p);
    assert_eq!(err_id(writer.order(&o).await.unwrap_err()), "rights.denied");
    let (s, v) = env.call(&writer, reqwest::Method::POST, &format!("/folders/{p}/children"), Some(json!({"name": "y"}))).await;
    assert_eq!((s, v["error_id"].as_str().unwrap()), (404, "rights.denied"), "{v}");
    // a frozen parent takes no sub-folder, also from who may write it
    let mut o = Order::new();
    o.freeze(p);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.create("x", Some(theirs), json!({"base:Folder": {"name": "x"}}));
    o.link("base:Folder.parent", "x", p);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.frozen");
}

/// A folder is cloned with its compartments (taken over from the source); a compartment given to
/// the clone is refused.
#[tokio::test]
async fn a_folder_is_cloned_with_its_compartments() {
    let env = env().await;
    let b = env.make(env.root, json!({"fx:Binder": {}, "base:Folder": {"name": "binder"}})).await;
    let mut o = Order::new();
    o.clone_object("c", b, Some(env.root));
    let c = env.admin.order(&o).await.unwrap().created["c"];
    let v = env.get(&env.admin, &format!("/folders/{c}")).await;
    let comps = v["compartments"].as_array().unwrap();
    assert_eq!(comps.len(), 1, "{v}");
    assert_eq!(comps[0]["key"], "contracts");
    let mut o = Order::new();
    o.ops.push(json!({"op": "clone", "ref": "c", "id": b, "room": env.root, "types": {"base:Folder": {"compartment": "x"}}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.compartment_fixed");
}

/// The folder routes need read on the folder part: a right on another type of the object is
/// not enough. A right on a folder type covers the folder part of its folders and their
/// compartments.
#[tokio::test]
async fn folder_routes_need_read_on_the_folder_part() {
    let env = env().await;
    let room = env.room("r").await;
    let f = env.make(room, json!({"base:Folder": {"name": "noted"}, "fx:Note": {"title": "n"}})).await;
    let notes = env.user("fx:notes", Some(room)).await;
    notes.get_object(f, None).await.expect("the note is readable");
    let (s, v) = env.call(&notes, reqwest::Method::GET, &format!("/folders/{f}"), None).await;
    assert_eq!((s, v["error_id"].as_str().unwrap()), (404, "object.not_found"), "{v}");
    let v = env.get(&notes, "/folders").await;
    assert!(!ids(&v["folders"]).contains(&f), "{v}");
    let (s, _) = env.call(&notes, reqwest::Method::GET, &format!("/folders/{f}/items"), None).await;
    assert_eq!(s, 404);

    // a right on fx:Binder reads the binder and its compartment, no other folder
    let b = env.make(room, json!({"fx:Binder": {}, "base:Folder": {"name": "binder"}})).await;
    let binders = env.user("fx:binders", Some(room)).await;
    let v = env.get(&binders, &format!("/folders/{b}")).await;
    assert!(v["types"].as_array().unwrap().iter().any(|t| t == "base:Folder"), "{v}");
    assert_eq!(v["_may"]["file"], true, "write on the folder type writes the folder part: {v}");
    let k: Uuid = v["compartments"][0]["id"].as_str().unwrap().parse().unwrap();
    env.get(&binders, &format!("/folders/{k}")).await;
    let v = env.get(&binders, "/folders").await;
    assert_eq!(ids(&v["folders"]), vec![b], "{v}");
}

/// Sub-folders made through the routes and compartments lie where their folder lies, and move
/// with it alone; a compartment is neither placed nor taken out on its own.
#[tokio::test]
async fn sub_folders_and_compartments_move_with_their_folder() {
    let env = env().await;
    let here = env.room("here").await;
    let there = env.room("there").await;
    let top = env.folder(here, "top").await;
    let (s, v) = env.call(&env.admin, reqwest::Method::POST, &format!("/folders/{top}/children"), Some(json!({"name": "d"}))).await;
    assert_eq!(s, 200, "{v}");
    let d: Uuid = v["created"]["folder"].as_str().unwrap().parse().unwrap();
    let b = env.make(here, json!({"fx:Binder": {}, "base:Folder": {"name": "binder"}})).await;
    let k: Uuid = env.get(&env.admin, &format!("/folders/{b}")).await["compartments"][0]["id"].as_str().unwrap().parse().unwrap();
    for x in [top, b] {
        let mut o = Order::new();
        o.move_to(x, there);
        env.admin.order(&o).await.unwrap();
    }
    for x in [d, k] {
        let v = env.admin.get_object(x, None).await.unwrap();
        assert_eq!(v.rooms, vec![there], "{x} moved with its folder");
    }
    let mut o = Order::new();
    o.place(k, here);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.compartment_fixed");
    let mut o = Order::new();
    o.move_to(k, here);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "folder.compartment_fixed");
}

/// A sub-folder lies only where its parent lies: it moves to another parent with one `link`
/// `replace: true` (its own sub-folders with it). The plain link is refused at the full end, and
/// ending the old parent link first leaves it in no room.
#[tokio::test]
async fn a_sub_folder_moves_to_another_parent_with_replace() {
    let env = env().await;
    let here = env.room("here").await;
    let there = env.room("there").await;
    let a = env.folder(here, "a").await;
    let b = env.folder(there, "b").await;
    let d = env.sub(here, a, "d").await;
    let e = env.sub(here, d, "e").await;
    assert_eq!(env.admin.get_object(d, None).await.unwrap().rooms, vec![here]);
    let mut o = Order::new();
    o.link("base:Folder.parent", d, b);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "integrity.violated");
    let (s, v) = env
        .call(
            &env.admin,
            reqwest::Method::POST,
            "/orders",
            Some(json!({"ops": [
                {"op": "unlink", "reference": "base:Folder.parent", "id": d, "end": "parent"},
                {"op": "link", "reference": "base:Folder.parent", "from": d, "to": b}
            ]})),
        )
        .await;
    assert_eq!((s, v["error_id"].as_str()), (409, Some("object.last_room")), "{v}");
    let mut o = Order::new();
    o.link_replace("base:Folder.parent", d, b);
    env.admin.order(&o).await.unwrap();
    for x in [d, e] {
        assert_eq!(env.admin.get_object(x, None).await.unwrap().rooms, vec![there], "{x} lies where its new parent lies");
    }
    let v = env.get(&env.admin, &format!("/folders/{d}")).await;
    assert_eq!(v["parent"].as_str(), Some(b.to_string().as_str()), "{v}");
    let v = env.get(&env.admin, &format!("/folders/{a}")).await;
    assert_eq!(v["hasChildren"], json!(false), "{v}");
}

/// An object is filed in a folder once, however often it is filed; taking it out ends the
/// filing.
#[tokio::test]
async fn an_object_is_filed_once() {
    let env = env().await;
    let f = env.folder(env.root, "f").await;
    let doc = env.make(env.root, json!({"fx:Doc": {"title": "d"}})).await;
    let mut o = Order::new();
    o.link("base:Folder.items", f, doc);
    o.link("base:Folder.items", f, doc);
    env.admin.order(&o).await.unwrap();
    let (s, v) = env.call(&env.admin, reqwest::Method::POST, &format!("/folders/{f}/items"), Some(json!({"object": doc}))).await;
    assert_eq!(s, 200, "{v}");
    let (s, _) = env.call(&env.admin, reqwest::Method::DELETE, &format!("/folders/{f}/items/{doc}"), None).await;
    assert_eq!(s, 200);
    let v = env.get(&env.admin, &format!("/folders/{f}/items")).await;
    assert_eq!(v["items"], json!([]), "{v}");
}

/// What the folder answers carry for the frame: `of` with the object's title for who reads it,
/// `folder` on entries that are folders (of any folder type), `typeTitles`, and how many folders
/// file an object that is deleted.
#[tokio::test]
async fn folder_answers_name_what_the_frame_shows() {
    let env = env().await;
    let room = env.room("work").await;
    let p = env.make(room, json!({"fx:Project": {"title": "Apollo"}})).await;
    let mut o = Order::new();
    o.create("d", Some(room), json!({"base:Folder": {"name": "docs"}}));
    o.link("base:Folder.of", "d", p);
    let d = env.admin.order(&o).await.unwrap().created["d"];
    let v = env.get(&env.admin, &format!("/folders/{d}")).await;
    assert_eq!(v["of"]["id"].as_str().unwrap(), p.to_string(), "{v}");
    assert!(v["of"]["title"].is_string(), "{v}");
    assert!(v["type"].is_string(), "a folder names its own type: {v}");
    let folders = env.user("fx:folders", Some(room)).await;
    let v = env.get(&folders, &format!("/folders/{d}")).await;
    assert_eq!(v["of"]["id"].as_str().unwrap(), p.to_string(), "{v}");
    assert!(v["of"].get("title").is_none(), "no title of an object the caller cannot read: {v}");

    // entries that are folders, of a folder type too, with their supertypes and type titles
    let b = env.make(env.root, json!({"fx:Binder": {}, "base:Folder": {"name": "binder"}})).await;
    let doc = env.make(env.root, json!({"fx:Doc": {"title": "Invoice"}})).await;
    for x in [b, doc] {
        let mut o = Order::new();
        o.link("base:Folder.items", d, x);
        env.admin.order(&o).await.unwrap();
    }
    let v = env.get(&env.admin, &format!("/folders/{d}/items")).await;
    let entry = |id: Uuid| v["items"].as_array().unwrap().iter().find(|e| e["id"] == json!(id)).cloned().unwrap();
    assert_eq!(entry(b)["folder"], true, "{v}");
    assert_eq!(entry(doc)["folder"], false, "{v}");
    // `type`: the first type of its own the caller reads
    assert_eq!(entry(doc)["type"], "fx:Doc", "{v}");
    assert!(["fx:Binder", "base:Folder"].contains(&entry(b)["type"].as_str().unwrap_or("")), "{v}");
    let eb = entry(b);
    let types: Vec<&str> = eb["types"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(types.contains(&"base:Folder") && types.contains(&"fx:Binder"), "{types:?}");
    assert!(v["typeTitles"]["base:Folder"].is_string(), "{v}");
    assert!(v["typeTitles"]["fx:Doc"].is_string(), "{v}");
    let v = env.get(&env.admin, &format!("/folders/{b}")).await;
    assert!(v["typeTitles"]["fx:Doc"].is_string(), "the accepted types are titled: {v}");
    let v = env.get(&env.admin, "/folders").await;
    assert!(v["typeTitles"]["base:Folder"].is_string(), "{v}");

    // a delete names how many folders file the object, in its dry run and in object.referenced
    let other = env.folder(env.root, "other").await;
    let mut o = Order::new();
    o.link("base:Folder.items", other, doc);
    env.admin.order(&o).await.unwrap();
    let (s, v) = env.call(&env.admin, reqwest::Method::DELETE, &format!("/objects/{doc}?dry_run=true"), None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["params"]["folders"], 2, "{v}");
    let note = env.make(env.root, json!({"fx:Note": {"title": "about"}})).await;
    let mut o = Order::new();
    o.link("fx:Note.about", note, doc);
    env.admin.order(&o).await.unwrap();
    let (s, v) = env.call(&env.admin, reqwest::Method::DELETE, &format!("/objects/{doc}"), None).await;
    assert_eq!((s, v["error_id"].as_str().unwrap()), (409, "object.referenced"), "{v}");
    assert_eq!(v["params"]["folders"], 2, "{v}");
}

/// A sub-folder made through the route is of the parent's folder type unless the caller names
/// one; a type that is no folder is refused, and naming a folder type needs the right to create
/// it.
#[tokio::test]
async fn a_new_sub_folder_takes_a_folder_type() {
    let env = env().await;
    let room = env.room("r").await;
    let b = env.make(room, json!({"fx:Binder": {}, "base:Folder": {"name": "binder"}})).await;
    let mkdir = |c: &Client, parent: Uuid, body: Value| {
        let (env, c) = (&env, c.clone());
        async move { env.call(&c, reqwest::Method::POST, &format!("/folders/{parent}/children"), Some(body)).await }
    };
    let (s, v) = mkdir(&env.admin, b, json!({"name": "inner"})).await;
    assert_eq!(s, 200, "{v}");
    let inner: Uuid = v["created"]["folder"].as_str().unwrap().parse().unwrap();
    let v = env.get(&env.admin, &format!("/folders/{inner}")).await;
    assert!(v["types"].as_array().unwrap().iter().any(|t| t == "fx:Binder"), "the parent's folder type: {v}");
    assert_eq!(v["compartments"].as_array().unwrap().len(), 1, "with its compartments: {v}");
    let (s, v) = mkdir(&env.admin, b, json!({"name": "plain", "type": "base:Folder"})).await;
    assert_eq!(s, 200, "{v}");
    let plain: Uuid = v["created"]["folder"].as_str().unwrap().parse().unwrap();
    let v = env.get(&env.admin, &format!("/folders/{plain}")).await;
    assert!(!v["types"].as_array().unwrap().iter().any(|t| t == "fx:Binder"), "{v}");
    for t in ["fx:Doc", "base:Room", "base:Structure", "x:Nope"] {
        let (_, v) = mkdir(&env.admin, b, json!({"name": "x", "type": t})).await;
        assert_eq!(v["error_id"], "folder.not_a_folder_type", "{t}: {v}");
    }
    // a writer of plain folders makes plain sub-folders, no binders
    let writer = env.user("fx:folderwriter", Some(room)).await;
    let (s, v) = mkdir(&writer, plain, json!({"name": "ok"})).await;
    assert_eq!(s, 200, "{v}");
    let (_, v) = mkdir(&writer, plain, json!({"name": "no", "type": "fx:Binder"})).await;
    assert_eq!(v["error_id"], "rights.denied", "{v}");
    // `_may.mkdir` says what the route does without a type: a sub-folder of the binder is a
    // binder, so a writer of plain folders may not, a maker of binders may
    let v = env.get(&writer, &format!("/folders/{b}")).await;
    assert_eq!(v["_may"]["mkdir"], false, "{v}");
    let (s, v) = mkdir(&writer, b, json!({"name": "no"})).await;
    assert_eq!((s, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    let maker = env.user("fx:bindermaker", Some(room)).await;
    let v = env.get(&maker, &format!("/folders/{b}")).await;
    assert_eq!(v["_may"]["mkdir"], true, "{v}");
    let (s, v) = mkdir(&maker, b, json!({"name": "made"})).await;
    assert_eq!(s, 200, "{v}");
    let v = env.get(&maker, &format!("/folders/{plain}")).await;
    assert_eq!(v["_may"]["mkdir"], false, "no right on plain folders: {v}");
    // a block on base:Folder refuses the folder part of a new binder, in _may as in the route
    let blocked = env.user("fx:bindernofolder", Some(room)).await;
    let v = env.get(&blocked, &format!("/folders/{b}")).await;
    assert_eq!(v["_may"]["mkdir"], false, "{v}");
    let (s, v) = mkdir(&blocked, b, json!({"name": "no"})).await;
    assert_eq!((s, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
}

/// A right on one module's folder type reaches the compartments and sub-folders of its own
/// folders only, never those of another module's folder type in the same room.
#[tokio::test]
async fn a_folder_type_right_reaches_only_its_own_folders() {
    let env = env().await;
    let room = env.room("shared").await;
    let b = env.make(room, json!({"fx:Binder": {}, "base:Folder": {"name": "binder"}})).await;
    let case = env.make(room, json!({"fy:Case": {}, "base:Folder": {"name": "case"}})).await;
    let first = |v: &Value| -> Uuid { v["compartments"][0]["id"].as_str().unwrap().parse().unwrap() };
    let kb = first(&env.get(&env.admin, &format!("/folders/{b}")).await);
    let kc = first(&env.get(&env.admin, &format!("/folders/{case}")).await);
    let sub = env.sub(room, case, "sub").await;
    let binders = env.user("fx:binders", Some(room)).await;
    let v = env.get(&binders, &format!("/folders/{kb}")).await;
    assert_eq!(v["_may"]["file"], true, "{v}");
    for x in [case, kc, sub] {
        let (s, v) = env.call(&binders, reqwest::Method::GET, &format!("/folders/{x}"), None).await;
        assert_eq!(s, 404, "{x}: {v}");
        let mut o = Order::new();
        o.update(x, json!({"base:Folder": {"name": "taken"}}));
        assert!(binders.order(&o).await.is_err(), "{x}");
    }
    let got = listed(&binders.list("base:Folder", &i3cm_client::ListQuery::default()).await.unwrap());
    assert!(got.contains(&kb) && !got.contains(&kc) && !got.contains(&sub), "{got:?}");
}

/// The kernel catalog plus a module `fp` with a room `fp`: projects with a project folder (a
/// folder type, part of its project) and an administrator profile whose rights act in that room.
fn project_catalog() -> Catalog {
    let mut c = kernel_catalog();
    for t in [ty("fp:Project", None), ty("fp:ProjectFolder", Some("base:Folder"))] {
        c.types.push(serde_json::from_value(t).unwrap());
    }
    c.references.push(
        serde_json::from_value(
            json!({"name": "fp:ProjectFolder.project", "holder": {"type": "fp:ProjectFolder", "end": "project", "min": 0, "max": 1},
            "target": {"type": "fp:Project", "end": "projectFolder", "min": 0, "max": 1}, "partOf": true, "ordered": false}),
        )
        .unwrap(),
    );
    let admin = |create_folder: bool| {
        let folder_arts = if create_folder { json!(["read", "write", "create"]) } else { json!(["read", "write"]) };
        json!([
            {"sign": "+", "art": ["read", "write", "create"], "types": ["fp:Project"], "room": "fp"},
            {"sign": "+", "art": folder_arts, "types": ["fp:ProjectFolder"], "room": "fp"},
            {"sign": "+", "art": ["read"], "types": ["base:Room"], "room": "fp"}
        ])
    };
    c.modules.push(
        serde_json::from_value(json!({"name": "fp", "requires": ["base"], "rooms": ["fp"], "i18n": {}, "mandatory": true,
        "folderTypes": [{"type": "fp:ProjectFolder"}],
        "profiles": [
            {"name": "fp:admin", "rights": admin(false)},
            {"name": "fp:admin2", "rights": admin(true)},
            {"name": "fp:roomreader", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Room"], "room": "root"}]}
        ]}))
        .unwrap(),
    );
    c
}

/// A clone creates the parts of its source with the caller's rights: a project with a project
/// folder (a folder type) needs `create` on that folder type, also from an administrator whose
/// rights act in the module room. Such rights act inside the room, which lies in the root: the
/// room itself stays unreadable to them, and a refusal there is the answer for an unknown room.
/// Who reads the room is told the right that is missing, with the folder type.
#[tokio::test]
async fn a_clone_with_a_folder_part_needs_create_on_its_folder_type() {
    let env = env_with(project_catalog()).await;
    let fp = env.admin.rooms().await.unwrap()["fp"];
    let mut o = Order::new();
    o.create("p", Some(fp), json!({"fp:Project": {"title": "p"}}));
    o.create("f", Some(fp), json!({"fp:ProjectFolder": {}, "base:Folder": {"name": "pf"}}));
    o.link("fp:ProjectFolder.project", "f", "p");
    let p = env.admin.order(&o).await.unwrap().created["p"];
    let bare = env.make(fp, json!({"fp:Project": {"title": "bare"}})).await;
    let clone = |c: &Client, x: Uuid| {
        let c = c.clone();
        async move {
            let mut o = Order::new();
            o.clone_object("c", x, Some(fp));
            c.order(&o).await
        }
    };

    let admin = env.user("fp:admin", None).await;
    let (s, _) = env.call(&admin, reqwest::Method::GET, &format!("/objects/{fp}"), None).await;
    assert_eq!(s, 404, "rights acting in the room do not read the room itself");
    clone(&admin, bare).await.expect("a project without a folder is cloned");
    assert_eq!(err_id(clone(&admin, p).await.unwrap_err()), "room.unknown");

    let reader = env.user_in(&[("fp:admin", env.root), ("fp:roomreader", env.root)]).await;
    let (s, _) = env.call(&reader, reqwest::Method::GET, &format!("/objects/{fp}"), None).await;
    assert_eq!(s, 200);
    let e = clone(&reader, p).await.unwrap_err();
    let params = match &e {
        i3cm_client::ClientError::Api { params, .. } => params.clone(),
        _ => Value::Null,
    };
    assert_eq!(err_id(e), "rights.denied");
    assert_eq!((params["art"].as_str(), params["type"].as_str()), (Some("create"), Some("fp:ProjectFolder")), "{params}");

    let admin2 = env.user("fp:admin2", None).await;
    clone(&admin2, p).await.expect("with create on the folder type the project is cloned with its folder");
}

/// `may(room, "create@<folder type>")` answers as an order creating such a folder decides: a
/// right on the folder type covers the folder part and the name of the structure, so no right on
/// `base:Folder` or `base:Structure` is needed.
#[tokio::test]
async fn may_create_a_folder_type_follows_the_order() {
    let store = Store::connect(&db_url(), Model::new(project_catalog()).unwrap(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-folders-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    let fp = admin.rooms().await.unwrap()["fp"];
    let person = |profile: &'static str| {
        let admin = admin.clone();
        async move {
            let mut o = Order::new();
            o.create(
                "p",
                None,
                json!({"base:Person": {"lastName": profile}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
            );
            let id = admin.order(&o).await.unwrap().created["p"];
            admin.assign_in(profile, id, init.root_room).await.unwrap();
            id
        }
    };
    let may = |account: Uuid| {
        let store = store.clone();
        async move {
            let c = store.client().await.unwrap();
            let ctx = store.ctx(init.tenant, account).await.unwrap();
            store
                .may_on_with(&**c, &ctx, fp, i3cm_core::Art::Create, Some("fp:ProjectFolder"), i3cm_store::CreateOn::Like(None))
                .await
                .unwrap()
        }
    };
    let with_create = person("fp:admin2").await;
    assert!(may(with_create).await, "create on the folder type covers its folder part and name");
    let without = person("fp:admin").await;
    assert!(!may(without).await, "no create on the folder type");
    // the order agrees
    let tok = admin.create_token(with_create).await.unwrap();
    let mut o = Order::new();
    o.create("f", Some(fp), json!({"fp:ProjectFolder": {}, "base:Folder": {"name": "pf"}}));
    Client::new(&base, &tok).order(&o).await.expect("the order creates it");
}

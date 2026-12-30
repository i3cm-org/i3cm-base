//! Placement rules, room ends, assurances, the rules run of a module update and lifecycle hooks in
//! sections. The module `rules` (tests/fixtures/rules-module) declares the rules; its code is the
//! example module's component.

use i3cm_server::{EmbeddedDb, serve_with};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use uuid::Uuid;

static DB: OnceLock<&'static EmbeddedDb> = OnceLock::new();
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

/// A database of the shared embedded server (one per catalog), created once.
fn db_named(name: &str) -> String {
    static URLS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
    let mut urls = URLS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, u)) = urls.iter().find(|(n, _)| n == name) {
        return u.clone();
    }
    let url = create_db(name);
    urls.push((name.to_string(), url.clone()));
    url
}

fn create_db(name: &str) -> String {
    let name = name.to_string();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = *DB.get_or_init(|| {
                std::thread::spawn(|| {
                    let rt = tokio::runtime::Runtime::new().unwrap();
                    rt.block_on(async {
                        let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                        let st = db.pg.settings();
                        *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                        unsafe { atexit(stop_pg) };
                        &*Box::leak(Box::new(db))
                    })
                })
                .join()
                .unwrap()
            });
            db.database(&name).await.unwrap()
        })
    })
    .join()
    .unwrap()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// The example component (as the code of both modules) and the catalog with the example module
/// and the rules module; returns (catalog, code dir).
fn build() -> &'static (PathBuf, PathBuf) {
    static EX: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    EX.get_or_init(|| {
        let root = root();
        let ex = root.join("examples/example-module");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component failed (rustup target add wasm32-wasip2)");
        let out = std::env::temp_dir().join(format!("i3cm-rules-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        let st = Command::new("node")
            .arg(root.join("tools/typecat/typecat.mjs"))
            .arg(root.join("types"))
            .arg("--module")
            .arg(&ex)
            .arg("--module")
            .arg(root.join("crates/i3cm-server/tests/fixtures/rules-module"))
            .arg("--out")
            .arg(&cat)
            .status()
            .expect("node");
        assert!(st.success(), "typecat failed");
        let wasm = ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm");
        std::fs::copy(&wasm, out.join("example.wasm")).unwrap();
        std::fs::copy(&wasm, out.join("rules.wasm")).unwrap();
        (cat, out)
    })
}

/// The catalog with the rules module changed by `edit`.
fn variant(tag: &str, edit: impl Fn(&mut Value)) -> PathBuf {
    let (cat, dir) = build();
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(cat).unwrap()).unwrap();
    let m = v["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "rules").unwrap();
    edit(m);
    let p = dir.join(format!("catalog-{tag}.json"));
    std::fs::write(&p, v.to_string()).unwrap();
    p
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap())
}

struct Env {
    base: String,
    token: String,
    store: Store,
    tenant: Uuid,
    name: String,
    http: reqwest::Client,
    /// A token of the rules module's carrier account (`rules:system`), made with the test hook
    /// (the kernel issues none for carriers).
    carrier: String,
    carrier_id: Uuid,
    _rt: Option<i3cm_wasm::Runtime>,
}

impl Env {
    async fn new(catalog: &Path, url: &str) -> Env {
        let (_, dir) = build();
        let data = std::env::temp_dir().join(format!("i3cm-rules-data-{}", Uuid::new_v4()));
        let store = Store::connect(url, i3cm_server::load_catalog(catalog).unwrap(), 16).await.unwrap().with_files(&data).unwrap();
        let rt = i3cm_server::runtime_with(&store, dir, &i3cm_server::install::Trust { keys: vec![], bound: vec![], allow_unsigned: true })
            .unwrap();
        let name = format!("r-{}", Uuid::new_v4());
        let init = store.init_tenant(&name, "admin").await.unwrap();
        let (addr, _t) = serve_with(store.clone(), Some(rt.clone()), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let mut e = Env {
            base: format!("http://{addr}"),
            token: init.token,
            store,
            tenant: init.tenant,
            name,
            http: reqwest::Client::new(),
            carrier: String::new(),
            carrier_id: Uuid::nil(),
            _rt: Some(rt),
        };
        for m in ["example", "rules"] {
            let (code, v) = e.post(&format!("/v1/modules/{m}/activate"), json!({})).await;
            assert_eq!(code, 200, "{v}");
        }
        e.carrier_id = e.store.account_by_login(e.tenant, "rules:system").await.unwrap();
        e.carrier = e.store.test_token_unguarded(e.tenant, e.carrier_id, None).await.unwrap().token;
        e
    }

    /// The same database and tenant, served by a store with another catalog (and no module code).
    async fn other(&self, catalog: &Path, url: &str) -> Env {
        let store = Store::connect(url, i3cm_server::load_catalog(catalog).unwrap(), 16).await.unwrap();
        let (addr, _t) = serve_with(store.clone(), None, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        Env {
            base: format!("http://{addr}"),
            token: self.token.clone(),
            store,
            tenant: self.tenant,
            name: self.name.clone(),
            http: reqwest::Client::new(),
            carrier: self.carrier.clone(),
            carrier_id: self.carrier_id,
            _rt: None,
        }
    }

    async fn post_as(&self, token: &str, path: &str, body: Value) -> (u16, Value) {
        for attempt in 0.. {
            let r = self.http.post(format!("{}{path}", self.base)).bearer_auth(token).json(&body).send().await.unwrap();
            let code = r.status().as_u16();
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if code == 409 && v["error_id"] == "order.retry" && attempt < 5 {
                tokio::time::sleep(std::time::Duration::from_millis(50 << attempt)).await;
                continue;
            }
            return (code, v);
        }
        unreachable!()
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.post_as(&self.token, path, body).await
    }

    /// An order as the administrator.
    async fn order(&self, ops: Value) -> (u16, Value) {
        self.post("/v1/orders", json!({ "ops": ops })).await
    }

    /// An order as the module's carrier: module code that impersonates it (the operation
    /// `orderAsSystem`); the created objects under `created`.
    async fn carrier_order(&self, ops: Value) -> (u16, Value) {
        let (code, v) = self.post("/v1/modules/rules/ops/orderAsSystem", json!({ "order": ops })).await;
        if code != 200 {
            return (code, v);
        }
        let out = v.get("result").cloned().unwrap_or(v);
        (code, json!({ "created": out }))
    }

    /// The current placements of an object: (room, origin).
    async fn rooms(&self, id: Uuid) -> Vec<(Uuid, String)> {
        let c = self.store.client().await.unwrap();
        let mut v: Vec<(Uuid, String)> = c
            .query("SELECT room_id, origin FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&self.tenant, &id])
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        v.sort();
        v
    }

    async fn module_room(&self, key: &str) -> Uuid {
        let c = self.store.client().await.unwrap();
        c.query_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name=$2", &[&self.tenant, &key]).await.unwrap().get(0)
    }

    async fn root(&self) -> Uuid {
        let c = self.store.client().await.unwrap();
        c.query_one("SELECT root_room FROM tenant WHERE id=$1", &[&self.tenant]).await.unwrap().get(0)
    }

    /// The parent of a room.
    async fn parent(&self, room: Uuid) -> Uuid {
        let c = self.store.client().await.unwrap();
        c.query_one("SELECT anc_id FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND depth=1", &[&self.tenant, &room])
            .await
            .unwrap()
            .get(0)
    }

    /// New rooms (as the carrier; `under`: the parent, else root): their ids in order.
    async fn rooms_new(&self, names: &[(&str, Option<Uuid>)]) -> Vec<Uuid> {
        let ops: Vec<Value> = names
            .iter()
            .enumerate()
            .map(|(i, (n, under))| match under {
                Some(u) => json!({"op": "create", "ref": format!("r{i}"), "room": u, "types": {"base:Room": {"name": n}}}),
                None => json!({"op": "create", "ref": format!("r{i}"), "types": {"base:Room": {"name": n}}}),
            })
            .collect();
        let (code, v) = self.carrier_order(Value::Array(ops)).await;
        assert_eq!(code, 200, "{v}");
        (0..names.len()).map(|i| id(&v["created"][format!("r{i}")])).collect()
    }
}

fn id(v: &Value) -> Uuid {
    Uuid::parse_str(v.as_str().unwrap_or_else(|| panic!("no id: {v}"))).unwrap()
}

fn refused(code: u16, v: &Value, error: &str) {
    assert_eq!((code, v["error_id"].as_str()), (409, Some(error)), "{v}");
}

/// A rule places while its trigger holds and takes back exactly its placement; two rules
/// into one room keep it while one holds; `remove` on a rule's placement is refused; without the
/// carrier's right the order fails naming the rule; the last placement falls back, or, without a
/// fallback, is refused.
#[test]
fn place_rules_follow_their_trigger_and_fall_back() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_test")).await;
        let (root, active, home) = (e.root().await, e.module_room("rules/active").await, e.module_room("rules").await);
        let (code, v) = e.order(json!([{"op": "create", "ref": "c", "types": {"rules:Card": {"title": "c", "state": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["movements"], json!(1), "{v}");
        let c = id(&v["created"]["c"]);
        assert_eq!(e.rooms(c).await, sorted(vec![(root, String::new()), (active, "rule:rules:openCard".into())]));
        // the view names the rule's placement `rule`
        let view: Value =
            e.http.get(format!("{}/v1/objects/{c}", e.base)).bearer_auth(&e.token).send().await.unwrap().json().await.unwrap();
        let mut origins: Vec<(String, String)> = view["placements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["room"].as_str().unwrap().to_string(), p["origin"].as_str().unwrap().to_string()))
            .collect();
        origins.sort();
        assert_eq!(
            origins,
            sorted(vec![(root, "own".into()), (active, "rule".into())]).into_iter().map(|(r, o)| (r.to_string(), o)).collect::<Vec<_>>(),
            "{view}"
        );
        // a batch read (the placements of all its objects in one query) shows the same rooms
        // and origins
        let (code, b) = e.post("/v1/objects/batch", json!({"ids": [c, Uuid::new_v4()]})).await;
        assert_eq!(code, 200, "{b}");
        assert_eq!((&b["objects"][0]["rooms"], &b["objects"][0]["placements"]), (&view["rooms"], &view["placements"]), "{b}");
        // a new object like it takes only its own placements, as ordinary ones
        let (code, v) = e.order(json!([{"op": "create", "ref": "d", "sameRoomsAs": c, "types": {"rules:Doc": {"title": "like c"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(id(&v["created"]["d"])).await, vec![(root, String::new())]);
        // a second rule into the same room
        let (code, v) = e.order(json!([{"op": "update", "id": c, "types": {"rules:Card": {"hot": "yes"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(json!([{"op": "update", "id": c, "types": {"rules:Card": {"state": "closed"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(
            e.rooms(c).await,
            sorted(vec![(root, String::new()), (active, "rule:rules:hotCard".into())]),
            "the other rule keeps the room"
        );
        // the rule's placement is the rule's
        let (code, v) = e.order(json!([{"op": "remove", "id": c, "room": active}])).await;
        refused(code, &v, "placement.owned");
        assert_eq!(v["params"]["rule"], json!("rules:hotCard"), "{v}");
        // the ordinary placement may go: the rule's is the last one now
        let (code, v) = e.order(json!([{"op": "remove", "id": c, "room": root}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(json!([{"op": "update", "id": c, "types": {"rules:Card": {"hot": "no"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(c).await, vec![(home, String::new())], "into the fallback room");
        // the carrier lacks the right to place: the order fails, naming the rule
        let c2 = e.store.client().await.unwrap();
        c2.execute("DELETE FROM room_grant WHERE tenant_id=$1 AND holder=$2", &[&e.tenant, &e.carrier_id]).await.unwrap();
        let (code, v) = e.order(json!([{"op": "create", "types": {"rules:Card": {"title": "d", "state": "open"}}}])).await;
        refused(code, &v, "placement.denied");
        assert_eq!((v["params"]["rule"].as_str(), v["params"]["art"].as_str()), (Some("rules:openCard"), Some("read")), "{v}");
        e.store.rebuild_room_grant(e.tenant).await.unwrap();
        // a rule without fallback: the last placement does not go
        let rooms = e.rooms_new(&[("p1", None), ("p2", None)]).await;
        let (code, v) = e
            .carrier_order(json!([
                {"op": "create", "ref": "p", "types": {"rules:Pin": {"title": "pin"}}},
                {"op": "link", "reference": "rules:Pin.at", "from": "p", "to": rooms[0]},
                {"op": "link", "reference": "rules:Pin.at", "from": "p", "to": rooms[1]}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        let p = id(&v["created"]["p"]);
        let (code, v) = e.order(json!([{"op": "remove", "id": p, "room": root}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.carrier_order(json!([{"op": "unlink", "id": p, "end": "at", "target": rooms[0]}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(p).await, vec![(rooms[1], "rule:rules:pinned".to_string())]);
        let (code, v) = e.carrier_order(json!([{"op": "unlink", "id": p, "end": "at"}])).await;
        refused(code, &v, "placement.last_room");
    });
}

/// A step whose second end belongs to a type of the module attached to the object reached: a task
/// lies in the room of the tray attached to its assignee. An assignee without a tray reaches no
/// room, and the rule counts as not holding (no error; the last placement falls back as without
/// the link); a tray attached later files the task there.
#[test]
fn a_step_reads_the_room_end_of_an_attached_type() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_attached")).await;
        let (root, home) = (e.root().await, e.module_room("rules").await);
        let trays = e.rooms_new(&[("tray a", None), ("tray b", None)]).await;
        let account = |n: &str| json!({"base:Person": {"lastName": n}, "base:PersonAccount": {"login": format!("{n}-{}", Uuid::new_v4())}});
        let (code, v) = e
            .order(json!([{"op": "create", "ref": "a", "types": account("a")}, {"op": "create", "ref": "b", "types": account("b")}]))
            .await;
        assert_eq!(code, 200, "{v}");
        let (a, b) = (id(&v["created"]["a"]), id(&v["created"]["b"]));
        let (code, v) = e.order(json!([{"op": "attach", "id": a, "type": "rules:Tray", "values": {}}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.carrier_order(json!([{"op": "link", "reference": "rules:Tray.taskRoom", "from": a, "to": trays[0]}])).await;
        assert_eq!(code, 200, "{v}");
        // given to the account with a tray: into the tray's room
        let (code, v) = e
            .order(json!([
                {"op": "create", "ref": "t", "types": {"rules:Task": {"title": "t"}}},
                {"op": "link", "reference": "rules:Task.assignees", "from": "t", "to": a}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        let t = id(&v["created"]["t"]);
        assert_eq!(e.rooms(t).await, sorted(vec![(root, String::new()), (trays[0], "rule:rules:tasksAtTray".into())]));
        // given to the account without one: no room, and no error
        let (code, v) = e
            .order(json!([
                {"op": "create", "ref": "u", "types": {"rules:Task": {"title": "u"}}},
                {"op": "link", "reference": "rules:Task.assignees", "from": "u", "to": b}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(id(&v["created"]["u"])).await, vec![(root, String::new())]);
        // the tray's room is the task's last: handed to the account without a tray, it falls back
        let (code, v) = e.order(json!([{"op": "remove", "id": t, "room": root}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .order(json!([
                {"op": "unlink", "id": t, "end": "assignees", "target": a},
                {"op": "link", "reference": "rules:Task.assignees", "from": t, "to": b}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(t).await, vec![(home, String::new())], "into the fallback room");
        // a tray attached to that account later files the task there
        let (code, v) = e.order(json!([{"op": "attach", "id": b, "type": "rules:Tray", "values": {}}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.carrier_order(json!([{"op": "link", "reference": "rules:Tray.taskRoom", "from": b, "to": trays[1]}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(t).await, sorted(vec![(home, String::new()), (trays[1], "rule:rules:tasksAtTray".into())]));
    });
}

/// Deleting a whole counts every live placement, a rule's included: a pin that lies only where its
/// rule put it is deleted by who may delete pins in that room.
#[test]
fn an_object_placed_only_by_a_rule_is_deleted_by_a_right_there() {
    rt().block_on(async {
        let cat = variant("pindel", |m| {
            let mut p = m["profiles"].as_array().unwrap().iter().find(|p| p["name"] == "rules:guest").unwrap().clone();
            p["name"] = json!("rules:pinDeleter");
            p["rights"][0]["art"] = json!(["read", "delete"]);
            p["rights"][0]["types"] = json!(["rules:Pin"]);
            m["profiles"].as_array_mut().unwrap().push(p);
        });
        let e = Env::new(&cat, &db_named("rules_pindel")).await;
        let root = e.root().await;
        let rooms = e.rooms_new(&[("d1", None)]).await;
        let (code, v) = e
            .carrier_order(json!([
                {"op": "create", "ref": "p", "types": {"rules:Pin": {"title": "pin"}}},
                {"op": "link", "reference": "rules:Pin.at", "from": "p", "to": rooms[0]}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        let p = id(&v["created"]["p"]);
        let (code, v) = e.order(json!([{"op": "remove", "id": p, "room": root}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(p).await, vec![(rooms[0], "rule:rules:pinned".to_string())]);
        let (code, v) = e
            .order(json!([{"op": "create", "ref": "u", "types": {"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": "u"}}}]))
            .await;
        assert_eq!(code, 200, "{v}");
        let u = id(&v["created"]["u"]);
        let (code, v) = e.post("/v1/assignments", json!({"profile": "rules:pinDeleter", "carrier": u, "room": rooms[0]})).await;
        assert_eq!(code, 200, "{v}");
        let ut = e.store.create_token_unchecked(e.tenant, u, None).await.unwrap().token;
        let (code, v) = e.post_as(&ut, "/v1/orders", json!({"ops": [{"op": "delete", "id": p}]})).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// A placement rule on a type of a module it requires, its target a room of its own: a note of
/// `example` that is done lies in the archive of `rules` while it is done. The placement is the
/// rule's: neither the administrator nor the carrier of the module the type belongs to takes it
/// away; it goes when the trigger ends.
#[test]
fn a_rule_files_objects_of_a_required_module_into_its_own_room() {
    rt().block_on(async {
        let cat = variant("foreign", |m| {
            m["requires"].as_array_mut().unwrap().push(json!("example"));
            for p in m["profiles"].as_array_mut().unwrap() {
                if p["name"] == "rules:worker" {
                    p["rights"][0]["types"].as_array_mut().unwrap().push(json!("example:Note"));
                }
            }
            m["placements"].as_array_mut().unwrap().push(json!({"name": "doneNotes", "type": "example:Note", "on": "status", "is": ["done"], "action": "place", "target": "@rules/archive", "fallback": "@rules"}));
        });
        let e = Env::new(&cat, &db_named("rules_foreign")).await;
        let (root, archive) = (e.root().await, e.module_room("rules/archive").await);
        let (code, v) = e.order(json!([{"op": "create", "ref": "n", "types": {"example:Note": {"title": "filed", "status": "done"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let n = id(&v["created"]["n"]);
        assert_eq!(e.rooms(n).await, sorted(vec![(root, String::new()), (archive, "rule:rules:doneNotes".into())]));
        let (code, v) = e.order(json!([{"op": "remove", "id": n, "room": archive}])).await;
        refused(code, &v, "placement.owned");
        // nor the carrier of the type's module: it may not remove from that room at all, and as it
        // cannot read the room, the room is unknown to it
        let (code, v) = e.post("/v1/modules/example/ops/orderAsSystem", json!({"order": [{"op": "remove", "id": n, "room": archive}]})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("room.unknown")), "{v}");
        assert!(e.rooms(n).await.contains(&(archive, "rule:rules:doneNotes".into())));
        let (code, v) = e.order(json!([{"op": "update", "id": n, "types": {"example:Note": {"status": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(n).await, vec![(root, String::new())]);
    });
}

/// A rule does not carry a person's settings out of the person's own room: a rule of `rules` that
/// would file the settings of `example` into its archive passes them over, the person's write
/// goes through, and the settings stay in the person's room.
#[test]
fn a_rule_does_not_carry_settings_out_of_the_personal_room() {
    rt().block_on(async {
        let cat = variant("settings", |m| {
            m["requires"].as_array_mut().unwrap().push(json!("example"));
            for p in m["profiles"].as_array_mut().unwrap() {
                if p["name"] == "rules:worker" {
                    p["rights"][0]["types"].as_array_mut().unwrap().push(json!("example:Settings"));
                }
            }
            m["placements"].as_array_mut().unwrap().push(json!({"name": "settingsOut", "type": "example:Settings", "on": "notify", "is": [true], "action": "place", "target": "@rules/archive", "fallback": "@rules"}));
        });
        let e = Env::new(&cat, &db_named("rules_settings")).await;
        let login = format!("p-{}", Uuid::new_v4());
        let (code, v) = e
            .order(json!([{"op": "create", "ref": "p", "types": {"base:Person": {"lastName": login}, "base:PersonAccount": {"login": login}}}]))
            .await;
        assert_eq!(code, 200, "{v}");
        let person = id(&v["created"]["p"]);
        let (code, t) = e.post("/v1/tokens", json!({"account": person, "label": "test", "ttl": 1})).await;
        assert_eq!(code, 200, "{t}");
        let token = t["token"].as_str().unwrap().to_string();
        let put = |values: Value| {
            let (http, url, token) = (e.http.clone(), format!("{}/v1/settings/example", e.base), token.clone());
            async move {
                let r = http.put(url).bearer_auth(token).json(&json!({ "values": values })).send().await.unwrap();
                (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
            }
        };
        let (code, v) = put(json!({"notify": true})).await;
        assert_eq!(code, 200, "the rule passes the settings over, the write goes through: {v}");
        let settings = id(&v["id"]);
        let room = id(&v["room"]);
        assert_eq!(e.rooms(settings).await, vec![(room, String::new())], "the settings stay in the person's room");
        let (code, v) = put(json!({"notify": false})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = put(json!({"notify": true})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(settings).await, vec![(room, String::new())], "the settings stay in the person's room");
    });
}

/// An object in a person's own room that a rule would file once it is given to something over the
/// rule's first end (here the person's settings, given a favourite label): the order goes through,
/// and the object is not moved; it stays private.
#[test]
fn a_rule_passes_over_an_object_in_the_personal_room() {
    rt().block_on(async {
        let cat = variant("personal", |m| {
            m["requires"].as_array_mut().unwrap().push(json!("example"));
            m["placements"].as_array_mut().unwrap().push(json!({"name": "favouritesOut", "type": "example:Settings", "on": "favourite", "action": "place", "target": "@rules/archive", "fallback": "@rules"}));
        });
        let e = Env::new(&cat, &db_named("rules_personal")).await;
        let (code, v) = e.order(json!([{"op": "create", "ref": "l", "types": {"example:Label": {"code": "F"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let label = id(&v["created"]["l"]);
        let r = e
            .http
            .put(format!("{}/v1/settings/example", e.base))
            .bearer_auth(&e.token)
            .json(&json!({"values": {"notify": true}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let v: Value = r.json().await.unwrap();
        let (settings, room) = (id(&v["id"]), id(&v["room"]));
        let (code, v) = e.order(json!([{"op": "link", "reference": "example:Settings.favourite", "from": settings, "to": label}])).await;
        assert_eq!(code, 200, "the rule passes the object over, the order goes on: {v}");
        assert_eq!(e.rooms(settings).await, vec![(room, String::new())], "not moved");
    });
}

/// The catalog with `rules` filing done notes of `example` into its archive, two facets of
/// `example` on notes: `example:Tag` marked `@movesWithHost` (without effect), `example:Stamp`
/// not, and `example:Todo`, a type of its own that can be attached to any object; `block` adds a
/// block on `place` of tags to the carrier of `rules`.
fn facet_catalog(tag: &str, block: bool) -> PathBuf {
    let (cat, dir) = build();
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(cat).unwrap()).unwrap();
    let facet = |local: &str, moves: bool| {
        let mut t = json!({"name": format!("example:{local}"), "ns": "example", "local": local, "abstract": false, "extends": null,
            "attributes": [{"name": "mark", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": ["example:Note"]}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []});
        if moves {
            t["movesWithHost"] = json!(true);
        }
        t
    };
    v["types"].as_array_mut().unwrap().push(facet("Tag", true));
    v["types"].as_array_mut().unwrap().push(facet("Stamp", false));
    let mut todo = facet("Todo", false);
    todo["requires"]["types"] = json!([]);
    v["types"].as_array_mut().unwrap().push(todo);
    let m = v["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "rules").unwrap();
    m["requires"].as_array_mut().unwrap().push(json!("example"));
    for p in m["profiles"].as_array_mut().unwrap() {
        if p["name"] == "rules:worker" {
            p["rights"][0]["types"].as_array_mut().unwrap().push(json!("example:Note"));
            // reading the facets is no right to move them
            p["rights"]
                .as_array_mut()
                .unwrap()
                .push(json!({"sign": "+", "art": ["read"], "types": ["example:Tag", "example:Stamp"], "room": "root"}));
            if block {
                p["rights"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"sign": "block", "art": ["place"], "types": ["example:Tag"], "room": "root"}));
            }
        }
    }
    m["placements"].as_array_mut().unwrap().push(json!({"name": "doneNotes", "type": "example:Note", "on": "status", "is": ["done"], "action": "place", "target": "@rules/archive", "fallback": "@rules"}));
    let p = dir.join(format!("catalog-{tag}.json"));
    std::fs::write(&p, v.to_string()).unwrap();
    p
}

/// A facet goes with its host without a right of its own, marked `@movesWithHost` or not: a
/// placement rule of another module files a note carrying a facet with `place` on notes only, and
/// module code (or a person) places it the same way; a block on the facet's type still refuses.
#[test]
fn facets_go_with_their_host_without_a_right_of_their_own() {
    rt().block_on(async {
        let e = Env::new(&facet_catalog("moves", false), &db_named("rules_moves")).await;
        let (root, archive, home) = (e.root().await, e.module_room("rules/archive").await, e.module_room("rules").await);
        // the rule files a note with either facet
        for (local, mark) in [("example:Tag", "t"), ("example:Stamp", "l")] {
            let (code, v) = e
                .order(json!([{"op": "create", "ref": "n", "types": {"example:Note": {"title": mark, "status": "done"}, local: {"mark": mark}}}]))
                .await;
            assert_eq!(code, 200, "{v}");
            let n = id(&v["created"]["n"]);
            assert_eq!(e.rooms(n).await, sorted(vec![(root, String::new()), (archive, "rule:rules:doneNotes".into())]));
        }
        // an order (module code as the carrier, as a person's order is checked) places and removes
        // the notes with `place` and `remove` on notes
        let (code, v) = e
            .order(json!([{"op": "create", "ref": "a", "types": {"example:Note": {"title": "a", "status": "open"}, "example:Tag": {"mark": "a"}}},
                {"op": "create", "ref": "b", "types": {"example:Note": {"title": "b", "status": "open"}, "example:Stamp": {"mark": "b"}}}]))
            .await;
        assert_eq!(code, 200, "{v}");
        for x in [id(&v["created"]["a"]), id(&v["created"]["b"])] {
            let (code, v) = e.carrier_order(json!([{"op": "place", "id": x, "room": home}])).await;
            assert_eq!(code, 200, "{v}");
            assert_eq!(e.rooms(x).await, sorted(vec![(root, String::new()), (home, String::new())]));
            let (code, v) = e.carrier_order(json!([{"op": "remove", "id": x, "room": root}])).await;
            assert_eq!(code, 200, "{v}");
            assert_eq!(e.rooms(x).await, vec![(home, String::new())]);
        }

        // a block on the marked facet's type still stops the rule and the order
        let e = Env::new(&facet_catalog("moves-block", true), &db_named("rules_moves_block")).await;
        let home = e.module_room("rules").await;
        let (code, v) = e
            .order(json!([{"op": "create", "ref": "n", "types": {"example:Note": {"title": "tagged", "status": "done"}, "example:Tag": {"mark": "t"}}}]))
            .await;
        refused(code, &v, "placement.denied");
        let (code, v) = e
            .order(json!([{"op": "create", "ref": "a", "types": {"example:Note": {"title": "a", "status": "open"}, "example:Tag": {"mark": "a"}}}]))
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.carrier_order(json!([{"op": "place", "id": id(&v["created"]["a"]), "room": home}])).await;
        assert_ne!(code, 200, "a block on the facet's type: {v}");
        assert!(v.to_string().contains("rights.denied"), "{v}");
    });
}

/// A type another account attached later (not a facet) goes with the object: a placement rule
/// whose carrier has `place` on notes only files a note that carries it, and the carrier moves it
/// by `place`, `remove` and `move`. A note created with that type has two original types: the
/// right on one of them suffices.
#[test]
fn types_attached_later_go_with_the_object() {
    rt().block_on(async {
        let e = Env::new(&facet_catalog("later", false), &db_named("rules_later")).await;
        let (root, archive, home) = (e.root().await, e.module_room("rules/archive").await, e.module_room("rules").await);
        let (code, v) = e.order(json!([{"op": "create", "ref": "n", "types": {"example:Note": {"title": "n", "status": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let n = id(&v["created"]["n"]);
        let (code, v) = e.order(json!([{"op": "attach", "id": n, "type": "example:Todo", "values": {"mark": "work"}}])).await;
        assert_eq!(code, 200, "{v}");
        // the rule files it once it is done
        let (code, v) = e.order(json!([{"op": "update", "id": n, "types": {"example:Note": {"status": "done"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(n).await, sorted(vec![(root, String::new()), (archive, "rule:rules:doneNotes".into())]));
        // the carrier places, removes and moves it with its rights on notes
        let (code, v) = e.carrier_order(json!([{"op": "place", "id": n, "room": home}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.carrier_order(json!([{"op": "remove", "id": n, "room": root}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(n).await, sorted(vec![(home, String::new()), (archive, "rule:rules:doneNotes".into())]));
        let (code, v) = e.carrier_order(json!([{"op": "move", "id": n, "room": root, "from": home}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(n).await, sorted(vec![(root, String::new()), (archive, "rule:rules:doneNotes".into())]));
        // created with both types: one original type the carrier may place suffices
        let (code, v) = e
            .order(json!([{"op": "create", "ref": "m", "types": {"example:Note": {"title": "m", "status": "done"}, "example:Todo": {"mark": "m"}}}]))
            .await;
        assert_eq!(code, 200, "{v}");
        let m = id(&v["created"]["m"]);
        assert_eq!(e.rooms(m).await, sorted(vec![(root, String::new()), (archive, "rule:rules:doneNotes".into())]));
    });
}

/// A placement rule fires in an explicit transaction for a note created in an earlier request
/// of it: every type the note carries there counts as original, so the carrier's `place` on
/// notes suffices, also with a type it has no right on.
#[test]
fn a_rule_files_an_object_created_earlier_in_the_transaction() {
    rt().block_on(async {
        let e = Env::new(&facet_catalog("tx", false), &db_named("rules_tx")).await;
        let (root, archive) = (e.root().await, e.module_room("rules/archive").await);
        let (code, t) = e.post("/v1/transactions", json!({})).await;
        assert_eq!(code, 200, "{t}");
        let t = t["id"].as_str().unwrap().to_string();
        let ops = json!([{"op": "create", "ref": "n", "types": {"example:Note": {"title": "n", "status": "open"}}}]);
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": ops})).await;
        assert_eq!(code, 200, "{v}");
        let n = id(&v["created"]["n"]);
        let ops = json!([{"op": "attach", "id": n, "type": "example:Todo", "values": {"mark": "work"}}]);
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": ops})).await;
        assert_eq!(code, 200, "{v}");
        let ops = json!([{"op": "update", "id": n, "types": {"example:Note": {"status": "done"}}}]);
        let (code, v) = e.post("/v1/orders", json!({"transaction": t, "ops": ops})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post(&format!("/v1/transactions/{t}/end"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(n).await, sorted(vec![(root, String::new()), (archive, "rule:rules:doneNotes".into())]));
    });
}

/// The catalog of [`facet_catalog`] whose rule takes a done note out of `rules/active` once it
/// filed it (`leave`); `block` adds a block on `remove` of stamps to the carrier.
fn leave_catalog(tag: &str, block: bool) -> PathBuf {
    let p = facet_catalog(tag, false);
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let m = v["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "rules").unwrap();
    let r = m["placements"].as_array_mut().unwrap().iter_mut().find(|r| r["name"] == "doneNotes").unwrap();
    r["leave"] = json!("@rules/active");
    if block {
        for p in m["profiles"].as_array_mut().unwrap() {
            if p["name"] == "rules:worker" {
                p["rights"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"sign": "block", "art": ["remove"], "types": ["example:Stamp"], "room": "root"}));
            }
        }
    }
    std::fs::write(&p, v.to_string()).unwrap();
    p
}

/// A rule that takes an object out of a room (`leave`) needs `remove` there on `*` or on one
/// original type: a facet goes along without a right of its own, a block on any type of the
/// object stops it.
#[test]
fn a_rule_leaves_a_room_by_the_original_type_and_stops_at_a_block() {
    rt().block_on(async {
        let note = |stamp: bool| {
            let mut types = json!({"example:Note": {"title": "n", "status": "open"}});
            if stamp {
                types["example:Stamp"] = json!({"mark": "s"});
            }
            types
        };
        let e = Env::new(&leave_catalog("leave", false), &db_named("rules_leave")).await;
        let (active, archive) = (e.module_room("rules/active").await, e.module_room("rules/archive").await);
        let (code, v) = e.order(json!([{"op": "create", "ref": "n", "room": active, "types": note(true)}])).await;
        assert_eq!(code, 200, "{v}");
        let n = id(&v["created"]["n"]);
        let (code, v) = e.order(json!([{"op": "update", "id": n, "types": {"example:Note": {"status": "done"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.rooms(n).await, vec![(archive, "rule:rules:doneNotes".to_string())]);

        let e = Env::new(&leave_catalog("leave-block", true), &db_named("rules_leave_block")).await;
        let (active, archive) = (e.module_room("rules/active").await, e.module_room("rules/archive").await);
        for stamp in [false, true] {
            let (code, v) = e.order(json!([{"op": "create", "ref": "n", "room": active, "types": note(stamp)}])).await;
            assert_eq!(code, 200, "{v}");
            let n = id(&v["created"]["n"]);
            let (code, v) = e.order(json!([{"op": "update", "id": n, "types": {"example:Note": {"status": "done"}}}])).await;
            if stamp {
                refused(code, &v, "placement.denied");
                assert_eq!(e.rooms(n).await, vec![(active, String::new())]);
            } else {
                assert_eq!(code, 200, "{v}");
                assert_eq!(e.rooms(n).await, vec![(archive, "rule:rules:doneNotes".to_string())]);
            }
        }
    });
}

/// Taking an object this order created out of a room again (`remove`, here by the carrier) needs
/// no `remove` there, but a block on `remove` of one of its types still stops it; a rule that
/// takes such an object out of a room (`leave`) stops at the block as well.
#[test]
fn a_block_on_remove_stops_taking_out_an_object_of_the_same_order() {
    rt().block_on(async {
        for block in [false, true] {
            let tag = if block { "remove-new-block" } else { "remove-new" };
            // the carrier creates stamps as well
            let cat = leave_catalog(tag, block);
            let mut c: Value = serde_json::from_str(&std::fs::read_to_string(&cat).unwrap()).unwrap();
            let m = c["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "rules").unwrap();
            let worker = m["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "rules:worker").unwrap();
            worker["rights"]
                .as_array_mut()
                .unwrap()
                .push(json!({"sign": "+", "art": ["read", "create"], "types": ["example:Stamp"], "room": "root"}));
            std::fs::write(&cat, c.to_string()).unwrap();
            let e = Env::new(&cat, &db_named(&format!("rules_{}", tag.replace('-', "_")))).await;
            let (active, archive) = (e.module_room("rules/active").await, e.module_room("rules/archive").await);
            let note = |status: &str| json!({"example:Note": {"title": "n", "status": status}, "example:Stamp": {"mark": "s"}});
            let (code, v) = e
                .carrier_order(json!([
                    {"op": "create", "ref": "n", "room": active, "types": note("open")},
                    {"op": "place", "id": "n", "room": archive},
                    {"op": "remove", "id": "n", "room": active}
                ]))
                .await;
            if block {
                assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
                assert_eq!((v["params"]["art"].as_str(), v["params"]["type"].as_str()), (Some("remove"), Some("example:Stamp")), "{v}");
            } else {
                assert_eq!(code, 200, "{v}");
                assert_eq!(e.rooms(id(&v["created"]["n"])).await, vec![(archive, String::new())]);
            }
            // the rule's `leave` for an object of the same order
            let (code, v) = e.order(json!([{"op": "create", "ref": "n", "room": active, "types": note("done")}])).await;
            if block {
                refused(code, &v, "placement.denied");
            } else {
                assert_eq!(code, 200, "{v}");
                assert_eq!(e.rooms(id(&v["created"]["n"])).await, vec![(archive, "rule:rules:doneNotes".to_string())]);
            }
        }
    });
}

fn sorted(mut v: Vec<(Uuid, String)>) -> Vec<(Uuid, String)> {
    v.sort();
    v
}

/// `reparent` hangs a project's room under the archive and back to the fallback; a changed
/// far end moves every document reaching it, and `movements` counts them.
#[test]
fn reparent_and_reevaluation_move_rooms_and_documents() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_test")).await;
        let (root, archive, home) = (e.root().await, e.module_room("rules/archive").await, e.module_room("rules").await);
        let r = e.rooms_new(&[("one", None), ("two", None)]).await;
        let (code, v) = e
            .carrier_order(json!([
                {"op": "create", "ref": "p", "types": {"rules:Project": {"title": "p"}}},
                {"op": "link", "reference": "rules:Project.room", "from": "p", "to": r[0]}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        let p = id(&v["created"]["p"]);
        // documents of the project lie in its room (written by an ordinary user path)
        let (code, v) = e
            .order(json!([
                {"op": "create", "ref": "a", "types": {"rules:Doc": {"title": "a"}}},
                {"op": "link", "reference": "rules:Doc.project", "from": "a", "to": p},
                {"op": "create", "ref": "b", "types": {"rules:Doc": {"title": "b"}}},
                {"op": "link", "reference": "rules:Doc.project", "from": "b", "to": p}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        let docs = [id(&v["created"]["a"]), id(&v["created"]["b"])];
        for d in docs {
            assert_eq!(e.rooms(d).await, sorted(vec![(root, String::new()), (r[0], "rule:rules:docsAtProject".into())]));
        }
        // the far end changes: both documents move along
        let moved = e.store.repair_room_end(&e.name, p, "room", Some(r[1]), "test", "move the project").await.unwrap();
        assert_eq!(moved.movements, 4, "two placements written, two ended: {moved:?}");
        for d in docs {
            assert_eq!(e.rooms(d).await, sorted(vec![(root, String::new()), (r[1], "rule:rules:docsAtProject".into())]));
        }
        // archived: the project's room hangs under the archive, and back once it is not
        let (code, v) = e.order(json!([{"op": "update", "id": p, "types": {"rules:Project": {"status": "archived"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.parent(r[1]).await, archive);
        let (code, v) = e.order(json!([{"op": "update", "id": p, "types": {"rules:Project": {"status": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.parent(r[1]).await, home, "into the fallback");
        // the documents stayed where the project's room is
        for d in docs {
            assert!(e.rooms(d).await.contains(&(r[1], "rule:rules:docsAtProject".into())));
        }
        let m: Value = e.http.get(format!("{}/v1/metrics", e.base)).bearer_auth(&e.token).send().await.unwrap().json().await.unwrap();
        assert!(m["placementMovements"].as_u64().unwrap_or(0) >= 4, "{m}");
    });
}

/// Only the declaring module's code, acting as its carrier, sets or ends a room end: not a user,
/// not the admin, not a token of the carrier's account, not for a room of the same order, not by deleting the room, not a hook or an operation
/// of the module without `impersonate`, not the carrier of another module. The operator repairs it
/// with `repair room-end`.
#[test]
fn room_ends_belong_to_the_carrier() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_test")).await;
        let r = e.rooms_new(&[("mine", None), ("theirs", None), ("third", None)]).await;
        let (code, v) = e.carrier_order(json!([
            {"op": "create", "ref": "p", "types": {"rules:Project": {"title": "p"}}},
            {"op": "link", "reference": "rules:Project.room", "from": "p", "to": r[0]}
        ]))
        .await;
        assert_eq!(code, 200, "{v}");
        let p = id(&v["created"]["p"]);
        let link = |to: Uuid| json!([{"op": "unlink", "id": p, "end": "room"}, {"op": "link", "reference": "rules:Project.room", "from": p, "to": to}]);
        // the admin, with every right
        let (code, v) = e.order(link(r[1])).await;
        refused(code, &v, "placement.end_reserved");
        assert_eq!(v["params"]["end"], json!("room"), "{v}");
        assert!(v["params"]["rule"].is_string() || v["params"]["assurance"].is_string(), "{v}");
        // a token of the carrier's account: the kernel issues none, and one made anyway is no module code
        let (code, v) = e.post("/v1/tokens", json!({"account": e.carrier_id})).await;
        assert_eq!((code, v["error_id"].as_str()), (403, Some("token.carrier_refused")), "{v}");
        let (code, v) = e.post_as(&e.carrier, "/v1/orders", json!({"ops": link(r[1])})).await;
        refused(code, &v, "placement.end_reserved");
        // on creation, and for a room of the same order
        let (code, v) = e.order(json!([
            {"op": "create", "ref": "n", "types": {"base:Room": {"name": "new"}}},
            {"op": "create", "ref": "q", "types": {"rules:Project": {"title": "q"}}},
            {"op": "link", "reference": "rules:Project.room", "from": "q", "to": "n"}
        ]))
        .await;
        refused(code, &v, "placement.end_reserved");
        // a user who may write projects and remove rooms
        let (code, v) = e.order(json!([{"op": "create", "ref": "u", "types": {"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": "u"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let u = id(&v["created"]["u"]);
        let (code, v) = e.post("/v1/assignments", json!({"profile": "rules:worker", "carrier": u})).await;
        assert_eq!(code, 200, "{v}");
        let ut = e.store.create_token_unchecked(e.tenant, u, None).await.unwrap().token;
        let (code, v) = e.post_as(&ut, "/v1/orders", json!({"ops": link(r[1])})).await;
        refused(code, &v, "placement.end_reserved");
        // deleting the room the end points at ends the link
        let (code, v) = e.order(json!([{"op": "delete", "id": r[0]}])).await;
        refused(code, &v, "placement.end_reserved");
        // an operation of the module without impersonate, and the hook in the caller's identity
        let (code, v) = e.post("/v1/modules/rules/ops/orderRaw", json!({"order": link(r[1])})).await;
        refused(code, &v, "placement.end_reserved");
        let (code, v) = e.order(json!([{"op": "update", "id": p, "types": {"rules:Project": {"hookOps": link(r[1]).to_string()}}}])).await;
        refused(code, &v, "placement.end_reserved");
        // the carrier of another module (with the rights to write projects)
        let sys = e.store.account_by_login(e.tenant, "example:system").await.unwrap();
        let (code, v) = e.post("/v1/assignments", json!({"profile": "rules:worker", "carrier": sys})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/modules/example/ops/orderAsSystem", json!({"order": link(r[1])})).await;
        refused(code, &v, "placement.end_reserved");
        // the module with impersonate: an operation and a hook
        let (code, v) = e.post("/v1/modules/rules/ops/orderAsSystem", json!({"order": link(r[1])})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(json!([{"op": "update", "id": p, "types": {"rules:Project": {"hookOpsSystem": link(r[0]).to_string()}}}])).await;
        assert_eq!(code, 200, "{v}");
        // a document follows the end; the operator moves the end, the rule follows
        let (code, v) = e.order(json!([
            {"op": "create", "ref": "d", "types": {"rules:Doc": {"title": "d"}}},
            {"op": "link", "reference": "rules:Doc.project", "from": "d", "to": p}
        ]))
        .await;
        assert_eq!(code, 200, "{v}");
        let d = id(&v["created"]["d"]);
        assert!(e.rooms(d).await.contains(&(r[0], "rule:rules:docsAtProject".into())));
        let fixed = e.store.repair_room_end(&e.name, p, "room", Some(r[2]), "operator", "wrong room").await.unwrap();
        assert_eq!(fixed.before, vec![r[0]]);
        assert_eq!(fixed.movements, 2, "{fixed:?}");
        assert!(e.rooms(d).await.contains(&(r[2], "rule:rules:docsAtProject".into())), "re-evaluated");
        let c = e.store.client().await.unwrap();
        let f: Option<String> = c.query_one("SELECT function FROM txn WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &fixed.txn]).await.unwrap().get(0);
        assert_eq!(f.as_deref(), Some("repair"));
        let n: i64 = c.query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action='repair.room_end' AND target LIKE '%wrong room%'", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(n, 1);
        // a repair that would hang a room under itself is refused: an archived project's room
        // cannot be the archive
        let (code, v) = e.carrier_order(json!([{"op": "create", "ref": "q", "types": {"rules:Project": {"title": "q"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let q = id(&v["created"]["q"]);
        let (code, v) = e.order(json!([{"op": "update", "id": q, "types": {"rules:Project": {"status": "archived"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let err = e.store.repair_room_end(&e.name, q, "room", Some(e.module_room("rules/archive").await), "operator", "cycle").await.unwrap_err();
        assert_eq!(err.error_id, "room.cycle", "{err:?}");
        // the repair checks the room itself, also while no rule moves anything: not the root, not
        // across the park boundary, not above where a `reparent` rule hangs the room
        let (code, v) = e.carrier_order(json!([{"op": "create", "ref": "q", "types": {"rules:Project": {"title": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let open = id(&v["created"]["q"]);
        let err = e.store.repair_room_end(&e.name, open, "room", Some(e.root().await), "operator", "root").await.unwrap_err();
        assert_eq!(err.error_id, "repair.bad_room", "{err:?}");
        for target in ["rules", "rules/archive"] {
            let err = e.store.repair_room_end(&e.name, open, "room", Some(e.module_room(target).await), "operator", "above").await.unwrap_err();
            assert_eq!(err.error_id, "room.cycle", "{target}: {err:?}");
        }
        let park = e.rooms_new(&[("a park", None)]).await[0];
        let c = e.store.client().await.unwrap();
        c.execute("INSERT INTO module_room (tenant_id, name, room_id) VALUES ($1, 'zz:park', $2)", &[&e.tenant, &park]).await.unwrap();
        let err = e.store.repair_room_end(&e.name, open, "room", Some(park), "operator", "park").await.unwrap_err();
        assert_eq!(err.error_id, "room.park_boundary", "{err:?}");
        c.execute("DELETE FROM module_room WHERE tenant_id=$1 AND name='zz:park'", &[&e.tenant]).await.unwrap();
        let fine = e.store.repair_room_end(&e.name, open, "room", Some(r[1]), "operator", "fine").await.unwrap();
        assert_eq!(fine.room, Some(r[1]));
        // clear: the end is empty afterwards
        let cleared = e.store.repair_room_end(&e.name, p, "room", None, "operator", "cleanup").await;
        assert_eq!(cleared.as_ref().map_err(|e| e.error_id.clone()).err().as_deref(), Some("placement.no_target"), "a document of the project needs its room: {cleared:?}");
        let (code, v) = e.order(json!([{"op": "delete", "id": d}])).await;
        assert_eq!(code, 200, "{v}");
        let cleared = e.store.repair_room_end(&e.name, p, "room", None, "operator", "cleanup").await.unwrap();
        assert_eq!((cleared.before, cleared.room), (vec![r[2]], None));
        let err = e.store.repair_room_end(&e.name, p, "docs", None, "operator", "x").await.unwrap_err();
        assert_eq!(err.error_id, "repair.not_a_room_end");
    });
}

/// Assurances refuse orders that break them, over a second membership and over
/// `POST /v1/assignments`; of two orders that only together break one, at most one commits.
#[test]
fn assurances_refuse_what_breaks_them() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_test")).await;
        let r = e.rooms_new(&[("project", None), ("elsewhere", None)]).await;
        // a guest holds the profile in the project's subtree, at a room beside the contracts (an
        // assignment at the project's room itself would reach everything below it)
        let c = e.rooms_new(&[("contracts", Some(r[0])), ("other contracts", Some(r[0])), ("public", Some(r[0]))]).await;
        let (code, v) = e.carrier_order(json!([
            {"op": "create", "ref": "p", "types": {"rules:Project": {"title": "p"}}},
            {"op": "link", "reference": "rules:Project.room", "from": "p", "to": r[0]},
            {"op": "link", "reference": "rules:Project.contracts", "from": "p", "to": c[0]}
        ]))
        .await;
        assert_eq!(code, 200, "{v}");
        let p = id(&v["created"]["p"]);
        // requires: the contracts lie in the project's room
        let (code, v) = e.carrier_order(json!([{"op": "unlink", "id": p, "end": "contracts"}, {"op": "link", "reference": "rules:Project.contracts", "from": p, "to": r[1]}])).await;
        refused(code, &v, "assurance.violated");
        assert_eq!((v["params"]["assurance"].as_str(), v["params"]["reason"].as_str()), (Some("rules:contractsInside"), Some("requires")), "{v}");
        // excludes, over a second membership: a guest of the project in a group that reaches the contracts
        let (code, v) = e.order(json!([
            {"op": "create", "ref": "u", "types": {"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": "u"}}},
            {"op": "create", "ref": "g1", "types": {"base:Group": {"name": "guests"}}},
            {"op": "create", "ref": "g2", "types": {"base:Group": {"name": "clerks"}}},
            {"op": "create", "ref": "m1", "types": {"base:GroupMembership": {}}},
            {"op": "link", "reference": "base:GroupMembership.group", "from": "m1", "to": "g1"},
            {"op": "link", "reference": "base:GroupMembership.member", "from": "m1", "to": "u"}
        ]))
        .await;
        assert_eq!(code, 200, "{v}");
        let (u, g1, g2) = (id(&v["created"]["u"]), id(&v["created"]["g1"]), id(&v["created"]["g2"]));
        let (code, v) = e.post("/v1/assignments", json!({"profile": "rules:guest", "carrier": g1, "room": c[2]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.post("/v1/assignments", json!({"profile": "rules:clerk", "carrier": g2, "room": c[0]})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(json!([
            {"op": "create", "ref": "m2", "types": {"base:GroupMembership": {}}},
            {"op": "link", "reference": "base:GroupMembership.group", "from": "m2", "to": g2},
            {"op": "link", "reference": "base:GroupMembership.member", "from": "m2", "to": u}
        ]))
        .await;
        refused(code, &v, "assurance.violated");
        assert_eq!(v["params"]["reason"], json!("excludes"), "{v}");
        // directly over POST /v1/assignments
        let (code, v) = e.post("/v1/assignments", json!({"profile": "rules:clerk", "carrier": u, "room": c[0]})).await;
        refused(code, &v, "assurance.violated");
        // two orders that only together break it: the second sees the first
        let (code, v) = e.order(json!([{"op": "create", "ref": "w", "types": {"base:Person": {"lastName": "w"}, "base:PersonAccount": {"login": "w"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let w = id(&v["created"]["w"]);
        let (a, b) = tokio::join!(
            e.post("/v1/assignments", json!({"profile": "rules:guest", "carrier": w, "room": c[2]})),
            e.post("/v1/assignments", json!({"profile": "rules:clerk", "carrier": w, "room": c[0]}))
        );
        assert!(!(a.0 == 200 && b.0 == 200), "both committed: {a:?} {b:?}");
        assert!(a.0 == 200 || b.0 == 200, "one goes through: {a:?} {b:?}");
        // also when one of them only moves the excluded end: x reaches the other contracts room
        let (code, v) = e.order(json!([{"op": "create", "ref": "x", "types": {"base:Person": {"lastName": "x"}, "base:PersonAccount": {"login": "x"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let x = id(&v["created"]["x"]);
        let (code, v) = e.post("/v1/assignments", json!({"profile": "rules:guest", "carrier": x, "room": c[2]})).await;
        assert_eq!(code, 200, "{v}");
        let (a, b) = tokio::join!(
            e.carrier_order(json!([{"op": "unlink", "id": p, "end": "contracts"}, {"op": "link", "reference": "rules:Project.contracts", "from": p, "to": c[1]}])),
            e.post("/v1/assignments", json!({"profile": "rules:clerk", "carrier": x, "room": c[1]}))
        );
        assert!(!(a.0 == 200 && b.0 == 200), "both committed: {a:?} {b:?}");
    });
}

/// Changed rules are applied to the stock of each tenant: placements of the old rule are taken
/// back, those of the new one written; a tenant whose stock breaks a changed assurance is held
/// (`module.assurance_failed`, its writers get `module.upgrade_pending`) and does not hold up the
/// next one.
#[test]
fn a_module_update_applies_its_rules_to_the_stock() {
    rt().block_on(async {
        let url = db_named("rules_update");
        let one = Env::new(&build().0, &url).await;
        let two = Env::new(&build().0, &url).await;
        let (active, archive) = (one.module_room("rules/active").await, one.module_room("rules/archive").await);
        let (code, v) = one.order(json!([{"op": "create", "ref": "c", "types": {"rules:Card": {"title": "c", "state": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let card = id(&v["created"]["c"]);
        assert!(one.rooms(card).await.contains(&(active, "rule:rules:openCard".into())));
        // in the second tenant a project whose contracts lie inside its room
        let r = two.rooms_new(&[("project", None)]).await;
        let c = two.rooms_new(&[("contracts", Some(r[0]))]).await;
        let (code, v) = two
            .carrier_order(json!([
                {"op": "create", "ref": "p", "types": {"rules:Project": {"title": "p"}}},
                {"op": "link", "reference": "rules:Project.room", "from": "p", "to": r[0]},
                {"op": "link", "reference": "rules:Project.contracts", "from": "p", "to": c[0]}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        // the update: open cards go to the archive; the room must lie inside the contracts
        let changed = variant("update", |m| {
            for p in m["placements"].as_array_mut().unwrap() {
                if p["name"] == "openCard" {
                    p["target"] = json!("@rules/archive");
                }
            }
            m["assurances"] = json!([{"name": "roomInContracts", "per": "rules:Project", "room": "contracts", "requires": "room"}]);
        });
        let one2 = one.other(&changed, &url).await;
        let two2 = two.other(&changed, &url).await;
        assert_eq!(one2.store.pending_rules(one.tenant).await.unwrap(), vec!["rules".to_string()]);
        let s = one2.store.sync_modules(one.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(s.changes.iter().any(|x| x.starts_with("rules: placement rules applied")), "{s:?}");
        let rooms = one.rooms(card).await;
        assert!(
            rooms.contains(&(archive, "rule:rules:openCard".into())) && !rooms.iter().any(|(r, _)| *r == active),
            "withdrawn, then granted: {rooms:?}"
        );
        let (code, v) = one2.order(json!([{"op": "update", "id": card, "types": {"rules:Card": {"title": "done"}}}])).await;
        assert_eq!(code, 200, "{v}");
        // the second tenant breaks the new assurance: held, and the first one is not
        let s = two2.store.sync_modules(two.tenant).await.unwrap();
        let err = s.failed.iter().find(|x| x.params.get("module") == Some(&json!("rules"))).unwrap_or_else(|| panic!("{s:?}"));
        assert_eq!(err.error_id, "module.assurance_failed", "{err:?}");
        let (code, v) = two2.order(json!([{"op": "create", "types": {"rules:Card": {"title": "x"}}}])).await;
        refused(code, &v, "module.upgrade_pending");
        let (code, v) = one2.order(json!([{"op": "create", "types": {"rules:Card": {"title": "y"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert!(one2.store.pending_rules(one.tenant).await.unwrap().is_empty());
        assert_eq!(two2.store.pending_rules(two.tenant).await.unwrap(), vec!["rules".to_string()]);
        // a version without any rule takes back what the rules placed
        let none = variant("none", |m| {
            m["placements"] = json!([]);
            m["assurances"] = json!([]);
        });
        let one3 = one.other(&none, &url).await;
        assert_eq!(one3.store.pending_rules(one.tenant).await.unwrap(), vec!["rules".to_string()]);
        let s = one3.store.sync_modules(one.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        let rooms = one.rooms(card).await;
        assert!(!rooms.is_empty() && rooms.iter().all(|(_, o)| o.is_empty()), "only ordinary placements left: {rooms:?}");
        assert!(one3.store.pending_rules(one.tenant).await.unwrap().is_empty());
    });
}

/// The state of a tenant's latest sync record.
async fn sync_state(store: &Store, tenant: Uuid) -> String {
    let c = store.client().await.unwrap();
    c.query_one("SELECT state FROM tenant_sync WHERE tenant_id=$1 ORDER BY synced_at DESC LIMIT 1", &[&tenant]).await.unwrap().get(0)
}

/// A rules run that breaks off leaves the tenant's sync record incomplete: the next start (or
/// retry) runs it again and completes it.
#[test]
fn an_interrupted_rules_run_is_taken_up_again() {
    rt().block_on(async {
        let url = db_named("rules_resume");
        let one = Env::new(&build().0, &url).await;
        let (active, archive) = (one.module_room("rules/active").await, one.module_room("rules/archive").await);
        let (code, v) = one.order(json!([{"op": "create", "ref": "c", "types": {"rules:Card": {"title": "c", "state": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let card = id(&v["created"]["c"]);
        assert!(one.rooms(card).await.contains(&(active, "rule:rules:openCard".into())));
        let changed = variant("resume", |m| {
            for p in m["placements"].as_array_mut().unwrap() {
                if p["name"] == "openCard" {
                    p["target"] = json!("@rules/archive");
                }
            }
        });
        let one2 = one.other(&changed, &url).await;
        // the run breaks off in the middle: the database refuses the rule's new placements
        let c = one.store.client().await.unwrap();
        c.batch_execute(
            "CREATE FUNCTION rules_test_break() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF NEW.origin = 'rule:rules:openCard' THEN RAISE EXCEPTION 'interrupted'; END IF; RETURN NEW; END $$; \
             CREATE TRIGGER rules_test_break BEFORE INSERT ON object_room FOR EACH ROW EXECUTE FUNCTION rules_test_break();",
        )
        .await
        .unwrap();
        let s = one2.store.sync_modules(one.tenant).await.unwrap();
        assert!(s.failed.iter().any(|e| e.params.get("module") == Some(&json!("rules"))), "{s:?}");
        assert_ne!(sync_state(&one.store, one.tenant).await, "complete", "the record waits for the run");
        assert_eq!(one2.store.pending_rules(one.tenant).await.unwrap(), vec!["rules".to_string()]);
        // the start after the cause is gone takes up every tenant whose record is incomplete
        c.batch_execute("DROP TRIGGER rules_test_break ON object_room").await.unwrap();
        let all = one2.store.sync_modules_all_with(false).await.unwrap();
        let s = all.iter().find(|s| s.tenant == one.tenant).unwrap_or_else(|| panic!("not taken up: {all:?}"));
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(s.changes.iter().any(|x| x.starts_with("rules: placement rules applied")), "{s:?}");
        assert!(one2.store.pending_rules(one.tenant).await.unwrap().is_empty());
        assert!(one.rooms(card).await.contains(&(archive, "rule:rules:openCard".into())));
        assert_eq!(sync_state(&one.store, one.tenant).await, "complete");
    });
}

/// A lifecycle hook that answers `more` runs again in an order of its own, with the `state`
/// it handed on, until it ends.
#[test]
fn upgrade_hooks_run_in_sections() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_test")).await;
        let (code, v) = e.order(json!([{"op": "create", "types": {"example:Template": {"purpose": "sections", "title": "3"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE module_version SET version='0.9.0' WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap();
        let s = e.store.sync_modules(e.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        let r = e
            .http
            .get(format!("{}/v1/types/example:Template/objects?attr=purpose&eq=section-log&limit=50", e.base))
            .bearer_auth(&e.token)
            .send()
            .await
            .unwrap();
        let logs: Value = r.json().await.unwrap();
        let logs = logs.as_array().cloned().unwrap_or_default();
        assert_eq!(logs.len(), 3, "{logs:?}");
        let mut titles = vec![];
        let mut txns = std::collections::BTreeSet::new();
        for l in &logs {
            let row =
                c.query_one("SELECT created_txn FROM object WHERE tenant_id=$1 AND id=$2", &[&e.tenant, &id(&l["id"])]).await.unwrap();
            txns.insert(row.get::<_, i64>(0));
            let o = e
                .http
                .get(format!("{}/v1/objects/{}", e.base, l["id"].as_str().unwrap()))
                .bearer_auth(&e.token)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            titles.push(
                o["parts"].as_array().unwrap().iter().find(|p| p["type"] == "example:Template").unwrap()["attributes"]["title"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        titles.sort();
        assert_eq!(titles, vec!["section 0 of 3", "section 1 of 3", "section 2 of 3"]);
        assert_eq!(txns.len(), 3, "one order per section");
        let marker: Option<Value> =
            c.query_one("SELECT sections FROM module_version WHERE tenant_id=$1 AND name='example'", &[&e.tenant]).await.unwrap().get(0);
        assert_eq!(marker, None, "no section left open");
        let (code, v) = e.post("/v1/modules/example/ops/greet", json!({"name": "x"})).await;
        assert_eq!(code, 200, "the module answers again: {v}");
    });
}

/// A room whose room end belonged to an object deleted since is free again: the deleted holder
/// keeps its link for its history, but deleting the room is no longer the carrier's alone.
#[test]
fn a_room_end_of_a_deleted_object_no_longer_holds_its_room() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_test")).await;
        let r = e.rooms_new(&[("left", None)]).await;
        let (code, v) = e
            .carrier_order(json!([
                {"op": "create", "ref": "p", "types": {"rules:Project": {"title": "p"}}},
                {"op": "link", "reference": "rules:Project.room", "from": "p", "to": r[0]}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        let p = id(&v["created"]["p"]);
        let (code, v) = e.order(json!([{"op": "delete", "id": r[0]}])).await;
        refused(code, &v, "placement.end_reserved");
        let (code, v) = e.order(json!([{"op": "delete", "id": p}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(json!([{"op": "delete", "id": r[0]}])).await;
        assert_eq!(code, 200, "the room is free once its project is gone: {v}");
    });
}

/// A rule neither puts an object into a protected room nor takes one out of it, nor moves a
/// protected room: the object is passed over and the order goes on. The order that lifts the
/// protection lets the rules act on it.
#[test]
fn rules_wait_at_a_protected_room() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_test")).await;
        let (root, active, archive) = (e.root().await, e.module_room("rules/active").await, e.module_room("rules/archive").await);
        let er = &e;
        let protect = |room: Uuid, on: bool| {
            let path = format!("/v1/rooms/{room}/{}", if on { "protect" } else { "unprotect" });
            async move {
                let (code, v) = er.post(&path, json!({})).await;
                assert_eq!(code, 200, "{v}");
            }
        };
        let rule = (active, "rule:rules:openCard".to_string());
        // into the protected room: passed over, placed once it is lifted
        protect(active, true).await;
        let (code, v) = e.order(json!([{"op": "create", "ref": "c", "types": {"rules:Card": {"title": "c", "state": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let c = id(&v["created"]["c"]);
        assert_eq!(e.rooms(c).await, vec![(root, String::new())]);
        protect(active, false).await;
        assert!(e.rooms(c).await.contains(&rule), "placed after the lift");
        // out of it: the placement stays while protected
        protect(active, true).await;
        let (code, v) = e.order(json!([{"op": "update", "id": c, "types": {"rules:Card": {"state": "closed"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.rooms(c).await.contains(&rule), "not taken out");
        protect(active, false).await;
        assert_eq!(e.rooms(c).await, vec![(root, String::new())], "taken out after the lift");
        // a protected room is not moved by a rule
        let r = e.rooms_new(&[("protected project", None)]).await;
        let (code, v) = e
            .carrier_order(json!([
                {"op": "create", "ref": "p", "types": {"rules:Project": {"title": "p"}}},
                {"op": "link", "reference": "rules:Project.room", "from": "p", "to": r[0]}
            ]))
            .await;
        assert_eq!(code, 200, "{v}");
        let p = id(&v["created"]["p"]);
        let before = e.parent(r[0]).await;
        protect(r[0], true).await;
        let (code, v) = e.order(json!([{"op": "update", "id": p, "types": {"rules:Project": {"status": "archived"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.parent(r[0]).await, before, "stays while protected");
        protect(r[0], false).await;
        assert_eq!(e.parent(r[0]).await, archive, "moved after the lift");
    });
}

/// A rules run that would place an object into a protected room passes it over and completes:
/// the module is not held and its rules are not pending; lifting the protection places it.
#[test]
fn a_rules_run_passes_over_a_protected_room() {
    rt().block_on(async {
        let url = db_named("rules_protect");
        let one = Env::new(&build().0, &url).await;
        let (active, archive) = (one.module_room("rules/active").await, one.module_room("rules/archive").await);
        let (code, v) = one.order(json!([{"op": "create", "ref": "c", "types": {"rules:Card": {"title": "c", "state": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let card = id(&v["created"]["c"]);
        let (code, v) = one.post(&format!("/v1/rooms/{archive}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let changed = variant("protect", |m| {
            for p in m["placements"].as_array_mut().unwrap() {
                if p["name"] == "openCard" {
                    p["target"] = json!("@rules/archive");
                }
            }
        });
        let one2 = one.other(&changed, &url).await;
        let s = one2.store.sync_modules(one.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(one2.store.pending_rules(one.tenant).await.unwrap().is_empty());
        let rooms = one.rooms(card).await;
        assert!(!rooms.iter().any(|(r, _)| *r == archive || *r == active), "passed over: {rooms:?}");
        let (code, v) = one2.post(&format!("/v1/rooms/{archive}/unprotect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert!(one.rooms(card).await.contains(&(archive, "rule:rules:openCard".into())), "placed after the lift");
    });
}

/// The notes of the objects rules passed over at `room`.
async fn deferred(e: &Env, room: Uuid) -> Vec<Uuid> {
    let c = e.store.client().await.unwrap();
    c.query("SELECT object_id FROM rules_deferred WHERE tenant_id=$1 AND room_id=$2", &[&e.tenant, &room])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

/// Lifting a protection always succeeds when its own checks pass: a rule that fails for an
/// object it passed over there leaves that object as it was, and its note stays for the next
/// time the rules look at it.
#[test]
fn a_failing_rule_does_not_hold_the_lift() {
    rt().block_on(async {
        let e = Env::new(&build().0, &db_named("rules_protect_fail")).await;
        let (root, active) = (e.root().await, e.module_room("rules/active").await);
        let (code, v) = e.post(&format!("/v1/rooms/{active}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(json!([{"op": "create", "ref": "c", "types": {"rules:Card": {"title": "c", "state": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let card = id(&v["created"]["c"]);
        assert_eq!(deferred(&e, active).await, vec![card], "noted");
        // the database refuses the rule's placement of this card
        let c = e.store.client().await.unwrap();
        c.batch_execute(&format!(
            "CREATE FUNCTION rules_test_refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF NEW.object_id = '{card}' AND NEW.origin = 'rule:rules:openCard' THEN RAISE EXCEPTION 'refused'; END IF; RETURN NEW; END $$; \
             CREATE TRIGGER rules_test_refuse BEFORE INSERT ON object_room FOR EACH ROW EXECUTE FUNCTION rules_test_refuse();"
        ))
        .await
        .unwrap();
        let (code, v) = e.post(&format!("/v1/rooms/{active}/unprotect"), json!({})).await;
        c.batch_execute("DROP TRIGGER rules_test_refuse ON object_room; DROP FUNCTION rules_test_refuse()").await.unwrap();
        assert_eq!(code, 200, "the lift succeeds: {v}");
        let lifted: bool = c
            .query_one("SELECT NOT EXISTS (SELECT 1 FROM room_protect WHERE tenant_id=$1 AND room_id=$2)", &[&e.tenant, &active])
            .await
            .unwrap()
            .get(0);
        assert!(lifted, "lifted");
        assert_eq!(e.rooms(card).await, vec![(root, String::new())], "the card stays as it was");
        assert_eq!(deferred(&e, active).await, vec![card], "the note stays");
        // the next write of the card lets the rule act
        let (code, v) = e.order(json!([{"op": "update", "id": card, "types": {"rules:Card": {"title": "c2"}}}])).await;
        assert_eq!(code, 200, "{v}");
        assert!(e.rooms(card).await.contains(&(active, "rule:rules:openCard".into())), "placed at the next write");
    });
}

/// A module version that drops a rule does not take an object out of a protected room: the
/// placement of the dropped rule stays and is noted; lifting the protection ends it.
#[test]
fn a_dropped_rule_waits_at_a_protected_room() {
    rt().block_on(async {
        let url = db_named("rules_protect_drop");
        let one = Env::new(&build().0, &url).await;
        let (root, active) = (one.root().await, one.module_room("rules/active").await);
        let (code, v) = one.order(json!([{"op": "create", "ref": "c", "types": {"rules:Card": {"title": "c", "state": "open"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let card = id(&v["created"]["c"]);
        let rule = (active, "rule:rules:openCard".to_string());
        assert!(one.rooms(card).await.contains(&rule));
        let (code, v) = one.post(&format!("/v1/rooms/{active}/protect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        let changed = variant("drop", |m| m["placements"].as_array_mut().unwrap().retain(|p| p["name"] != "openCard"));
        let one2 = one.other(&changed, &url).await;
        let s = one2.store.sync_modules(one.tenant).await.unwrap();
        assert!(s.failed.is_empty(), "{s:?}");
        assert!(one2.store.pending_rules(one.tenant).await.unwrap().is_empty());
        assert!(one.rooms(card).await.contains(&rule), "not taken out while protected");
        assert_eq!(deferred(&one, active).await, vec![card], "noted");
        let (code, v) = one2.post(&format!("/v1/rooms/{active}/unprotect"), json!({})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(one.rooms(card).await, vec![(root, String::new())], "taken out after the lift");
        assert!(deferred(&one, active).await.is_empty(), "the note is gone");
    });
}

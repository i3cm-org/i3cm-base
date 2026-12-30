//! Rooms protected against writing: a path through a protected room (the room itself or one
//! above it) grants only `read`, `history` and `derive`; every other art is refused there with
//! `room.protected` (403, `room` the protecting room, `art`), for persons, administrators and a
//! module's carrier alike. Rights from an unprotected room of the same object still count.

use i3cm_client::{Client, ClientError, Order};
use i3cm_core::{Catalog, Model};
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
                    let url = db.database("room_protect_test").await.unwrap();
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

/// The kernel catalog plus a module `rp` with a room `desk`: documents with content, a text and
/// a derived text. Profiles: `rp:writer` (every art on documents and rooms but `grant`) and
/// `rp:keeper` (`protect` on rooms) act where they are assigned, `rp:all` (`*` on `*`) at the
/// root; the carrier `rp:system` writes documents and rooms in `desk`.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Doc", "ns": "rp", "local": "Doc", "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": {"mediaType": null},
            "textTypes": ["rp:note", "rp:ocr"]}))
        .unwrap(),
    );
    for (name, derived) in [("rp:note", false), ("rp:ocr", true)] {
        c.text_types.push(
            serde_json::from_value(json!({"name": name, "mediaType": "text/plain", "owner": "rp:Doc", "grep": false, "derived": derived}))
                .unwrap(),
        );
    }
    let all = ["read", "write", "create", "place", "remove", "delete", "freeze", "history", "derive", "hide"];
    c.modules.push(
        serde_json::from_value(json!({"name": "rp", "requires": ["base"], "rooms": ["desk"], "mandatory": true,
            "i18n": {"en": "rp-Doc-name = { $title }\n"},
            "profiles": [
                {"name": "rp:writer", "rights": [{"sign": "+", "art": all, "types": ["rp:Doc", "base:Room"]}]},
                {"name": "rp:all", "rights": [{"sign": "+", "art": ["*"], "types": ["*"], "room": "root"}]},
                {"name": "rp:keeper", "rights": [{"sign": "+", "art": ["read", "protect"], "types": ["base:Room"]}]},
                {"name": "rp:sys", "assign": "account", "rights": [
                    {"sign": "+", "art": ["read", "write", "create", "delete"], "types": ["rp:Doc", "base:Room"], "room": "desk"}]}
            ],
            "carriers": [{"name": "rp:system", "profiles": ["rp:sys"]}]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    root: Uuid,
    http: reqwest::Client,
    store: Store,
    tenant: Uuid,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-room-protect-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    let root = admin.rooms().await.unwrap()["root"];
    Env { admin, base, root, http: reqwest::Client::new(), store, tenant: init.tenant }
}

fn one(f: impl FnOnce(&mut Order)) -> Order {
    let mut o = Order::new();
    f(&mut o);
    o
}

/// `(status, error id, params)` of a refusal.
fn refusal(e: ClientError) -> (u16, String, Value) {
    match e {
        ClientError::Api { status, error_id, params, .. } => (status, error_id, params),
        e => panic!("not an answer of the kernel: {e}"),
    }
}

/// Assert `room.protected` (403) naming room `room` and art `art`.
fn assert_protected(e: ClientError, room: Uuid, art: &str, what: &str) {
    let (status, id, params) = refusal(e);
    assert_eq!((status, id.as_str()), (403, "room.protected"), "{what}: {params}");
    assert_eq!(params["room"], json!(room.to_string()), "{what}: {params}");
    assert_eq!(params["art"], json!(art), "{what}: {params}");
}

impl Env {
    /// A person with a login and a client; `profiles` assigned at their rooms.
    async fn person(&self, name: &str, profiles: &[(&str, Uuid)]) -> (Uuid, Client) {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": name}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        for (p, r) in profiles {
            self.admin.assign_in(p, id, *r).await.unwrap();
        }
        let tok = self.admin.create_token(id).await.unwrap();
        (id, Client::new(&self.base, &tok))
    }

    async fn room(&self, parent: Uuid, name: &str) -> Uuid {
        let mut o = Order::new();
        o.create("r", Some(parent), json!({"base:Room": {"name": name}}));
        self.admin.order(&o).await.unwrap().created["r"]
    }

    async fn doc(&self, room: Uuid, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("d", Some(room), json!({"rp:Doc": {"title": title}}));
        o.content("d", b"v1", "text/plain", Some("d.txt"));
        o.text("d", "rp:note", "note");
        self.admin.order(&o).await.unwrap().created["d"]
    }

    async fn call(&self, c: &Client, method: reqwest::Method, path: &str) -> (u16, Value) {
        let resp = self.http.request(method, format!("{}/v1{path}", self.base)).bearer_auth(c.token()).send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    async fn protect(&self, c: &Client, room: Uuid) -> (u16, Value) {
        self.call(c, reqwest::Method::POST, &format!("/rooms/{room}/protect")).await
    }

    async fn unprotect(&self, c: &Client, room: Uuid) -> (u16, Value) {
        self.call(c, reqwest::Method::POST, &format!("/rooms/{room}/unprotect")).await
    }

    async fn room_get(&self, c: &Client, room: Uuid) -> Value {
        let (code, v) = self.call(c, reqwest::Method::GET, &format!("/rooms/{room}")).await;
        assert_eq!(code, 200, "{v}");
        v
    }

    /// The audit lines `action` naming `target`.
    async fn audit(&self, action: &str, target: Uuid) -> i64 {
        let c = self.store.client().await.unwrap();
        c.query_one(
            "SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action=$2 AND target=$3",
            &[&self.tenant, &action, &target.to_string()],
        )
        .await
        .unwrap()
        .get(0)
    }

    /// An order as code of module `rp` running as its carrier.
    async fn as_carrier(&self, ops: Vec<Value>) -> Result<i3cm_store::order::OrderResult, i3cm_core::BaseError> {
        let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": ops})).unwrap();
        self.store.execute_as_carrier(self.tenant, "rp", "rp:system", &order).await
    }
}

/// Protecting and lifting are idempotent, each change is one line in the audit trail, the room
/// (and a room below it) shows the protection, and `_may.protect` follows the right.
#[tokio::test]
async fn protect_and_unprotect_are_idempotent_and_shown() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let b = env.room(a, "b").await;
    let (_, writer) = env.person("w", &[("rp:writer", a)]).await;
    let (_, keeper) = env.person("k", &[("rp:keeper", a)]).await;
    let v = env.room_get(&env.admin, a).await;
    assert_eq!((v["protected"].clone(), v["protectedBy"].clone(), v["_may"]["protect"].clone()), (json!(false), Value::Null, json!(true)));
    for _ in 0..2 {
        let (code, v) = env.protect(&env.admin, a).await;
        assert_eq!(code, 200, "{v}");
    }
    assert_eq!(env.audit("protect", a).await, 1, "the second protect changed nothing");
    let v = env.room_get(&env.admin, a).await;
    assert_eq!((v["protected"].clone(), v["protectedBy"].clone()), (json!(true), json!(a.to_string())), "{v}");
    assert!(v["protectedAt"].is_string(), "{v}");
    let v = env.room_get(&env.admin, b).await;
    assert_eq!((v["protected"].clone(), v["protectedBy"].clone()), (json!(true), json!(a.to_string())), "inherited: {v}");
    // a protected room below names itself
    assert_eq!(env.protect(&env.admin, b).await.0, 200);
    assert_eq!(env.room_get(&env.admin, b).await["protectedBy"], json!(b.to_string()));
    assert_eq!(env.unprotect(&env.admin, b).await.0, 200);
    // who may write there but not protect: `_may.protect` false, the operation refused
    assert_eq!(env.room_get(&writer, a).await["_may"]["protect"], false);
    let (code, v) = env.protect(&writer, b).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    // the right `protect` at the room, inherited from above
    assert_eq!(env.room_get(&keeper, b).await["_may"]["protect"], true);
    for _ in 0..2 {
        let (code, v) = env.unprotect(&keeper, a).await;
        assert_eq!(code, 200, "{v}");
    }
    assert_eq!(env.audit("unprotect", a).await, 1, "the second unprotect changed nothing");
    assert_eq!(env.room_get(&keeper, b).await["protected"], false);
    // the root is never protected; an object that is no room is unknown
    let (code, v) = env.protect(&env.admin, env.root).await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("room.root_fixed")), "{v}");
    assert_eq!(env.room_get(&env.admin, env.root).await["_may"]["protect"], false);
    let d = env.doc(a, "d").await;
    let (code, v) = env.protect(&env.admin, d).await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("room.unknown")), "{v}");
    // the order operations do the same
    env.admin.order(&one(|o| { o.protect(a).protect(a); })).await.unwrap();
    assert_eq!(env.audit("protect", a).await, 2);
    env.admin.order(&one(|o| { o.unprotect(a); })).await.unwrap();
    assert_eq!(env.room_get(&env.admin, a).await["protected"], false);
}

/// Every art but `read`, `history` and `derive` is refused inside a protection, for the object,
/// for the room and its sub rooms; lifting it lets them through again and changed nothing.
#[tokio::test]
async fn every_writing_art_is_refused_under_protection() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let sub = env.room(a, "sub").await;
    let other = env.room(env.root, "other").await;
    let d = env.doc(a, "d").await;
    let deep = env.doc(sub, "deep").await;
    let outside = env.doc(other, "outside").await;
    let (_, p) = env.person("p", &[("rp:all", env.root)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let refused: Vec<(&str, Order, Uuid)> = vec![
        ("write", one(|o| { o.update(d, json!({"rp:Doc": {"title": "x"}})); }), a),
        ("write", one(|o| { o.update(deep, json!({"rp:Doc": {"title": "x"}})); }), a),
        ("write", one(|o| { o.text(d, "rp:note", "changed"); }), a),
        ("write", one(|o| { o.content(d, b"v2", "text/plain", None); }), a),
        ("create", one(|o| { o.create("n", Some(a), json!({"rp:Doc": {"title": "n"}})); }), a),
        ("create", one(|o| { o.create("n", Some(sub), json!({"base:Room": {"name": "n"}})); }), a),
        ("delete", one(|o| { o.delete(d); }), a),
        ("freeze", one(|o| { o.freeze(d); }), a),
        ("hide", one(|o| { o.hide(d, None); }), a),
        ("place", one(|o| { o.place(outside, a); }), a),
        ("remove", one(|o| { o.move_to(d, other); }), a),
        // the protected room itself: renamed, deleted, moved; its sub room
        ("write", one(|o| { o.update(a, json!({"base:Room": {"name": "renamed"}})); }), a),
        ("delete", one(|o| { o.delete(sub); }), a),
        ("remove", one(|o| { o.move_to(a, other); }), a),
        ("remove", one(|o| { o.move_to(sub, other); }), a),
    ];
    for (art, o, room) in refused {
        let what = format!("{art}: {:?}", o.ops);
        let e = p.order(&o).await.expect_err(&what);
        assert_protected(e, room, art, &what);
    }
    // reading, earlier versions and derived texts stay
    assert_eq!(p.get_object(d, None).await.unwrap().attr("title"), Some(&json!("d")));
    assert!(!p.versions(d).await.unwrap().is_empty());
    p.order(&one(|o| {
        o.text(d, "rp:ocr", "recognised");
    }))
    .await
    .unwrap();
    assert_eq!(p.get_text(d, "rp:ocr").await.unwrap(), "recognised");
    // an object outside the protection, and placing an object from the protection elsewhere
    p.order(&one(|o| {
        o.update(outside, json!({"rp:Doc": {"title": "free"}}));
    }))
    .await
    .unwrap();
    // `_may` tells it
    let v = p.get_q_value(&format!("/objects/{d}"), &[]).await.unwrap();
    assert_eq!((v["_may"]["write"].clone(), v["_may"]["delete"].clone()), (json!(false), json!(false)), "{v}");
    // lifted: everything as before, and it writes again
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    p.order(&one(|o| {
        o.update(d, json!({"rp:Doc": {"title": "x"}}));
        o.create("n", Some(sub), json!({"base:Room": {"name": "n"}}));
        o.freeze(deep);
    }))
    .await
    .unwrap();
    assert_eq!(p.get_object(d, None).await.unwrap().attr("title"), Some(&json!("x")));
}

/// A frozen object stays frozen under a protection and after it; freezing is refused while it
/// holds, and lifting it changes no object.
#[tokio::test]
async fn freezing_and_protection() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let frozen = env.doc(a, "frozen").await;
    let open = env.doc(a, "open").await;
    env.admin.order(&one(|o| { o.freeze(frozen); })).await.unwrap();
    let before = env.admin.get_q_value(&format!("/objects/{open}"), &[]).await.unwrap();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let e = env.admin.order(&one(|o| { o.freeze(open); })).await.unwrap_err();
    assert_protected(e, a, "freeze", "freeze");
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    let v = env.admin.get_q_value(&format!("/objects/{frozen}"), &[]).await.unwrap();
    assert_eq!(v["frozen"], true, "{v}");
    let after = env.admin.get_q_value(&format!("/objects/{open}"), &[]).await.unwrap();
    assert_eq!(before["_version"], after["_version"], "protecting and lifting version no object in the room");
}

/// The guardian role is bound as well: an administrator lifts the protection first.
#[tokio::test]
async fn administrators_are_bound() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let d = env.doc(a, "d").await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let e = env.admin.order(&one(|o| { o.update(d, json!({"rp:Doc": {"title": "x"}})); })).await.unwrap_err();
    assert_protected(e, a, "write", "update");
    let e = env.admin.order(&one(|o| { o.delete(a); })).await.unwrap_err();
    assert_protected(e, a, "delete", "delete the room");
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    env.admin.order(&one(|o| { o.update(d, json!({"rp:Doc": {"title": "x"}})); })).await.unwrap();
}

/// An object in two rooms: the rights of the unprotected room still count; through the protected
/// room alone it is refused.
#[tokio::test]
async fn an_unprotected_room_of_the_object_still_counts() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let o2 = env.room(env.root, "o").await;
    let d = env.doc(a, "d").await;
    env.admin.order(&one(|o| { o.place(d, o2); })).await.unwrap();
    let (_, via_other) = env.person("o", &[("rp:writer", o2)]).await;
    let (_, via_a) = env.person("a", &[("rp:writer", a)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    via_other.order(&one(|o| { o.update(d, json!({"rp:Doc": {"title": "via o"}})); })).await.unwrap();
    let e = via_a.order(&one(|o| { o.update(d, json!({"rp:Doc": {"title": "via a"}})); })).await.unwrap_err();
    assert_protected(e, a, "write", "through the protected room");
    assert_eq!(via_a.get_object(d, None).await.unwrap().attr("title"), Some(&json!("via o")), "reading through it stays");
}

/// Assignments in a protected room stay and keep giving reading; new ones and ending them are
/// refused until the protection is lifted.
#[tokio::test]
async fn assignments_stay_and_cannot_change() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let d = env.doc(a, "d").await;
    let (pid, p) = env.person("p", &[]).await;
    let asg = env.admin.assign_in("rp:writer", pid, a).await.unwrap();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    assert_eq!(p.get_object(d, None).await.unwrap().attr("title"), Some(&json!("d")));
    let e = env.admin.unassign(asg).await.unwrap_err();
    assert_protected(e, a, "grant", "end an assignment");
    let e = env.admin.assign_in("rp:keeper", pid, a).await.unwrap_err();
    assert_protected(e, a, "grant", "a new assignment");
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    env.admin.unassign(asg).await.unwrap();
    assert!(p.get_object(d, None).await.is_err(), "the assignment ended");
}

/// A module's carrier is bound like anyone, but holds `protect` on the module's own rooms: its
/// upgrade lifts the protection, writes and sets it again in one order. A room outside them (which
/// it does not read) does not exist for it.
#[tokio::test]
async fn a_modules_carrier_lifts_and_sets_again_in_one_order() {
    let env = env().await;
    let desk = env.admin.rooms().await.unwrap()["desk"];
    let d = env.doc(desk, "d").await;
    assert_eq!(env.protect(&env.admin, desk).await.0, 200);
    let update = json!({"op": "update", "id": d.to_string(), "types": {"rp:Doc": {"title": "migrated"}}});
    let e = env.as_carrier(vec![update.clone()]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), e.params["room"].as_str(), e.params["art"].as_str()), ("room.protected", Some(desk.to_string().as_str()), Some("write")), "{e:?}");
    env.as_carrier(vec![
        json!({"op": "unprotect", "room": desk.to_string()}),
        update,
        json!({"op": "protect", "room": desk.to_string()}),
    ])
    .await
    .unwrap();
    assert_eq!(env.admin.get_object(d, None).await.unwrap().attr("title"), Some(&json!("migrated")));
    assert_eq!(env.room_get(&env.admin, desk).await["protected"], true, "protected again");
    let elsewhere = env.room(env.root, "elsewhere").await;
    let e = env.as_carrier(vec![json!({"op": "protect", "room": elsewhere.to_string()})]).await.unwrap_err();
    assert_eq!(e.error_id, "object.not_found", "a room it neither reads nor may protect does not exist for it: {e:?}");
}

/// The refusal names the protecting room and the art, with a hint in the caller's language.
#[tokio::test]
async fn the_refusal_names_room_and_art_with_a_hint() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let sub = env.room(a, "sub").await;
    let d = env.doc(sub, "d").await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let resp = env
        .http
        .post(format!("{}/v1/orders", env.base))
        .bearer_auth(env.admin.token())
        .header("Accept-Language", "de")
        .json(&json!({"ops": [{"op": "update", "id": d, "types": {"rp:Doc": {"title": "x"}}}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 403);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error_id"], "room.protected", "{v}");
    assert_eq!((v["params"]["room"].as_str(), v["params"]["art"].as_str()), (Some(a.to_string().as_str()), Some("write")), "{v}");
    assert!(v["hint"].as_str().is_some_and(|h| h.contains("schreibgeschützt")), "{v}");
}

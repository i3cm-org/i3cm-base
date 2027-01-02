//! Rooms protected against writing: a path through a protected room (the room itself or one
//! above it) grants only `read`, `history` and `derive`; every other art is refused there with
//! `room.protected` (403, `room` the protecting room, `art`), for persons, administrators and a
//! module's carrier alike. Rights from an unprotected room of the same object still count where
//! the object lies there by a placement of its own; a placement rule's or a whole's placement
//! there does not lift the protection.

use i3cm_client::{Client, ClientError, Order};
use i3cm_core::catalog::Art;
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

/// The kernel catalog plus a module `rp` with a room `desk`: documents with content, a text and
/// a derived text, parts of other documents (`whole`) and pointing to others (`see`, both ends
/// data), a type `rp:Tag` without attributes, cards (`rp:Card`) that a placement rule puts into
/// `desk` when their title is `pinned`, notes (`rp:Note`) attached to cards, and a room kind `rp:box` with a seat `member` filled
/// by grant. Profiles: `rp:writer` (every art on documents and rooms but `grant`), `rp:keeper`
/// (`protect` on rooms), `rp:reader` (reading), `rp:editor` (reading and writing, no
/// `derive`) and `rp:annotator` (reading cards, attaching notes) act where they are assigned, `rp:docMaker`
/// (documents only, not rooms) at the root, `rp:all` (`*` on `*`) at the root; the carrier
/// `rp:system` writes documents, rooms and cards in `desk`. Open work: documents with the
/// processing type `rp:Work` attached (filter `rp:working`), receipts (`rp:Receipt`,
/// `@autoFreeze`) in the state `draft` (filter `rp:drafting`) and the first card titled `queued`
/// (filter `rp:queued`, with `first`); the module `rq`, not active, marks documents titled
/// `rq-open`.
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
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Tag", "ns": "rp", "local": "Tag", "abstract": false, "extends": null,
            "attributes": [], "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Card", "ns": "rp", "local": "Card", "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false},
                {"name": "note", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Note", "ns": "rp", "local": "Note", "abstract": false, "extends": null,
            "attributes": [], "requires": {"mode": "any", "types": ["rp:Card"]}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    // a subtype of documents, and pages: parts of a document, written through it
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Memo", "ns": "rp", "local": "Memo", "abstract": false, "extends": "rp:Doc",
            "attributes": [], "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Page", "ns": "rp", "local": "Page", "abstract": false, "extends": null,
            "attributes": [{"name": "n", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    c.references.push(
        serde_json::from_value(json!({"name": "rp:Page.doc", "holder": {"type": "rp:Page", "end": "doc", "min": 0, "max": 1},
            "target": {"type": "rp:Doc", "end": "pages", "min": 0, "max": null}, "partOf": true, "mutual": false, "ordered": false}))
        .unwrap(),
    );
    for (name, end, back, part, mutual) in [("rp:Doc.whole", "whole", "parts", true, false), ("rp:Doc.see", "see", "seenBy", false, true)] {
        c.references.push(
            serde_json::from_value(json!({"name": name, "holder": {"type": "rp:Doc", "end": end, "min": 0, "max": 1},
                "target": {"type": "rp:Doc", "end": back, "min": 0, "max": null}, "partOf": part, "mutual": mutual, "ordered": false}))
            .unwrap(),
        );
    }
    for (name, derived) in [("rp:note", false), ("rp:ocr", true)] {
        c.text_types.push(
            serde_json::from_value(json!({"name": name, "mediaType": "text/plain", "owner": "rp:Doc", "grep": false, "derived": derived}))
                .unwrap(),
        );
    }
    // open work: the processing type `rp:Work` on documents (one attempt, with its generated
    // failure type) and receipts (`rp:Receipt`, `@autoFreeze`) while they are drafts
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Work", "ns": "rp", "local": "Work", "abstract": false, "extends": null,
            "attributes": [], "requires": {"mode": "any", "types": ["rp:Doc"]}, "imprintsOn": [], "brings": [], "content": null, "textTypes": [],
            "retries": 1, "failureType": "rp:WorkFailure", "failureContext": "rp:Work"}))
        .unwrap(),
    );
    c.types.push(
        serde_json::from_value(json!({"name": "rp:WorkFailure", "ns": "rp", "local": "WorkFailure", "abstract": false, "extends": "base:Failure",
            "attributes": failure_attributes(), "requires": {"mode": "any", "types": ["rp:Work"]}, "imprintsOn": [], "brings": [], "content": null,
            "textTypes": [], "failureOf": "rp:Work"}))
        .unwrap(),
    );
    c.types.push(
        serde_json::from_value(json!({"name": "rp:Receipt", "ns": "rp", "local": "Receipt", "abstract": false, "extends": null, "autoFreeze": true,
            "attributes": [{"name": "state", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    let all = ["read", "write", "create", "place", "remove", "delete", "freeze", "history", "derive", "hide"];
    c.modules.push(
        serde_json::from_value(json!({"name": "rp", "requires": ["base"], "rooms": ["desk"], "mandatory": true,
            "filters": [{"name": "rp:working", "type": "rp:Work", "where": "_frozen = false", "openWork": true},
                        {"name": "rp:drafting", "type": "rp:Receipt", "where": "state = 'draft'", "openWork": true},
                        {"name": "rp:queued", "type": "rp:Card", "where": "title = 'queued'", "first": {"n": 1}, "openWork": true}],
            "i18n": {"en": "rp-Doc-name = { $title }\n"},
            "roomKinds": [{"name": "box", "title": {"en": "Box"},
                "seats": [{"name": "member", "title": {"en": "Member"}, "profiles": ["rp:reader"], "fill": "grant"}]}],
            "profiles": [
                {"name": "rp:writer", "rights": [{"sign": "+", "art": all, "types": ["rp:Doc", "rp:Tag", "base:Room"]}]},
                {"name": "rp:reader", "rights": [{"sign": "+", "art": ["read"], "types": ["rp:Doc", "base:Room"]}]},
                {"name": "rp:editor", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["rp:Doc", "base:Room"]}]},
                {"name": "rp:all", "rights": [{"sign": "+", "art": ["*"], "types": ["*"], "room": "root"}]},
                {"name": "rp:annotator", "rights": [{"sign": "+", "art": ["read", "create"], "types": ["rp:Card", "rp:Note", "base:Room"], "room": "root"}]},
                {"name": "rp:groupWriter", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["base:Group"], "room": "root"}]},
                {"name": "rp:docMaker", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["rp:Doc"], "room": "root"}]},
                {"name": "rp:keeper", "rights": [{"sign": "+", "art": ["read", "protect"], "types": ["base:Room"]}]},
                {"name": "rp:sys", "assign": "account", "rights": [
                    {"sign": "+", "art": ["read", "write", "create", "delete"], "types": ["rp:Doc", "base:Room"], "room": "desk"},
                    {"sign": "+", "art": ["read", "write", "create", "place", "remove"], "types": ["rp:Card"], "room": "desk"}]}
            ],
            "placements": [{"name": "pinned", "type": "rp:Card", "on": "title", "is": ["pinned"], "action": "place", "target": "@desk", "fallback": "@desk"}],
            "carriers": [{"name": "rp:system", "profiles": ["rp:sys"]}]}))
        .unwrap(),
    );
    // a module not active in the test tenants, with a filter of open work on documents
    c.modules.push(
        serde_json::from_value(json!({"name": "rq", "requires": ["rp"], "rooms": [], "i18n": {}, "mandatory": false, "profiles": [],
            "filters": [{"name": "rq:titled", "type": "rp:Doc", "where": "title = 'rq-open'", "openWork": true}]}))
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
    admin_id: Uuid,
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
    Env { admin, base, root, http: reqwest::Client::new(), store, tenant: init.tenant, admin_id: init.admin_account }
}

fn one(f: impl FnOnce(&mut Order) -> &mut Order) -> Order {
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

    /// `POST` of a JSON body as `c`.
    async fn post(&self, c: &Client, path: &str, body: Value) -> (u16, Value) {
        let resp = self.http.post(format!("{}/v1{path}", self.base)).bearer_auth(c.token()).json(&body).send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    /// An order of raw operations as `c`.
    async fn raw(&self, c: &Client, ops: Value) -> (u16, Value) {
        self.post(c, "/orders", json!({ "ops": ops })).await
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
    env.admin.order(&one(|o| o.protect(a).protect(a))).await.unwrap();
    assert_eq!(env.audit("protect", a).await, 2);
    env.admin.order(&one(|o| o.unprotect(a))).await.unwrap();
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
        ("write", one(|o| o.update(d, json!({"rp:Doc": {"title": "x"}}))), a),
        ("write", one(|o| o.update(deep, json!({"rp:Doc": {"title": "x"}}))), a),
        ("write", one(|o| o.text(d, "rp:note", "changed")), a),
        ("write", one(|o| o.content(d, b"v2", "text/plain", None)), a),
        ("create", one(|o| o.create("n", Some(a), json!({"rp:Doc": {"title": "n"}}))), a),
        ("create", one(|o| o.create("n", Some(sub), json!({"base:Room": {"name": "n"}}))), a),
        ("delete", one(|o| o.delete(d)), a),
        ("freeze", one(|o| o.freeze(d)), a),
        ("hide", one(|o| o.hide(d, None)), a),
        ("place", one(|o| o.place(outside, a)), a),
        // a move places the write-protected object elsewhere first
        ("place", one(|o| o.move_to(d, other)), a),
        // the protected room itself: renamed, deleted, moved; its sub room
        ("write", one(|o| o.update(a, json!({"base:Room": {"name": "renamed"}}))), a),
        ("delete", one(|o| o.delete(sub)), a),
        ("remove", one(|o| o.move_to(a, other)), a),
        ("remove", one(|o| o.move_to(sub, other)), a),
    ];
    for (art, o, room) in refused {
        let what = format!("{art}: {:?}", o.ops);
        let e = p.order(&o).await.expect_err(&what);
        assert_protected(e, room, art, &what);
    }
    // reading, earlier versions and derived texts stay
    assert_eq!(p.get_object(d, None).await.unwrap().attr("title"), Some(&json!("d")));
    assert!(!p.versions(d).await.unwrap().is_empty());
    p.order(&one(|o| o.text(d, "rp:ocr", "recognised"))).await.unwrap();
    assert_eq!(p.get_text(d, "rp:ocr").await.unwrap(), "recognised");
    // an object outside the protection, and placing an object from the protection elsewhere
    p.order(&one(|o| o.update(outside, json!({"rp:Doc": {"title": "free"}})))).await.unwrap();
    // `_may` tells it
    let v = p.get_q_value(&format!("/objects/{d}"), &[]).await.unwrap();
    assert_eq!((v["_may"]["write"].clone(), v["_may"]["delete"].clone()), (json!(false), json!(false)), "{v}");
    // lifted: everything as before, and it writes again
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    p.order(&one(|o| {
        o.update(d, json!({"rp:Doc": {"title": "x"}})).create("n", Some(sub), json!({"base:Room": {"name": "n"}})).freeze(deep)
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
    env.admin.order(&one(|o| o.freeze(frozen))).await.unwrap();
    let before = env.admin.get_q_value(&format!("/objects/{open}"), &[]).await.unwrap();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let e = env.admin.order(&one(|o| o.freeze(open))).await.unwrap_err();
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
    let e = env.admin.order(&one(|o| o.update(d, json!({"rp:Doc": {"title": "x"}})))).await.unwrap_err();
    assert_protected(e, a, "write", "update");
    let e = env.admin.order(&one(|o| o.delete(a))).await.unwrap_err();
    assert_protected(e, a, "delete", "delete the room");
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    env.admin.order(&one(|o| o.update(d, json!({"rp:Doc": {"title": "x"}})))).await.unwrap();
}

/// An object in two rooms: the rights of the unprotected room still count; through the protected
/// room alone it is refused.
#[tokio::test]
async fn an_unprotected_room_of_the_object_still_counts() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let o2 = env.room(env.root, "o").await;
    let d = env.doc(a, "d").await;
    env.admin.order(&one(|o| o.place(d, o2))).await.unwrap();
    let (_, via_other) = env.person("o", &[("rp:writer", o2)]).await;
    let (_, via_a) = env.person("a", &[("rp:writer", a)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    via_other.order(&one(|o| o.update(d, json!({"rp:Doc": {"title": "via o"}})))).await.unwrap();
    let e = via_a.order(&one(|o| o.update(d, json!({"rp:Doc": {"title": "via a"}})))).await.unwrap_err();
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
    assert_eq!(
        (e.error_id.as_str(), e.params["room"].as_str(), e.params["art"].as_str()),
        ("room.protected", Some(desk.to_string().as_str()), Some("write")),
        "{e:?}"
    );
    env.as_carrier(vec![json!({"op": "unprotect", "room": desk.to_string()}), update, json!({"op": "protect", "room": desk.to_string()})])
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
    assert!(v["hint"].as_str().is_some_and(|h| h.contains("übergeordneten Raum")), "{v}");
}

/// `(status, error id, room, art)` of an answer.
type Answer = (u16, String, String, String);

fn answer(r: (u16, Value)) -> Answer {
    let (code, v) = r;
    let s = |x: &Value| x.as_str().unwrap_or_default().to_string();
    (code, s(&v["error_id"]), s(&v["params"]["room"]), s(&v["params"]["art"]))
}

/// The protected room itself takes no type and keeps its parent link; inside it nothing is
/// attached, detached, linked or unlinked. Linking to an object outside stays.
#[tokio::test]
async fn attach_detach_link_and_unlink_at_a_protected_room() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let d = env.doc(a, "d").await;
    let out = env.doc(other, "out").await;
    let out2 = env.doc(other, "out2").await;
    // a room that is a document as well, and a link from inside to outside, made before
    let w = env
        .admin
        .order(&one(|o| o.create("b", Some(a), json!({"base:Room": {"name": "b"}, "rp:Doc": {"title": "b"}})).link("rp:Doc.see", d, out)))
        .await
        .unwrap();
    let b = w.created["b"];
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let p = |art: &str| (403, "room.protected".to_string(), a.to_string(), art.to_string());
    let cases: Vec<(&str, Value, Answer)> = vec![
        ("attach to the room", json!([{"op": "attach", "id": a, "type": "rp:Tag", "values": {}}]), p("create")),
        ("attach to a room below", json!([{"op": "attach", "id": b, "type": "rp:Tag", "values": {}}]), p("create")),
        ("detach from a room below", json!([{"op": "detach", "id": b, "type": "rp:Doc"}]), p("delete")),
        ("attach inside", json!([{"op": "attach", "id": d, "type": "rp:Tag", "values": {}}]), p("create")),
        ("unlink the parent of the room", json!([{"op": "unlink", "id": a, "end": "parent"}]), p("remove")),
        ("link the room elsewhere", json!([{"op": "link", "reference": "base:Room.parent", "from": a, "to": other}]), p("remove")),
        ("link from inside", json!([{"op": "link", "reference": "rp:Doc.see", "from": d, "to": out2}]), p("write")),
        ("link to inside", json!([{"op": "link", "reference": "rp:Doc.see", "from": out2, "to": d}]), p("write")),
        ("unlink inside", json!([{"op": "unlink", "id": d, "end": "see"}]), p("write")),
    ];
    for (what, ops, want) in cases {
        assert_eq!(answer(env.raw(&env.admin, ops).await), want, "{what}");
    }
    // the protected room b itself: its own types stay
    let (code, v) = env.raw(&env.admin, json!([{"op": "update", "id": b, "types": {"rp:Doc": {"title": "x"}}}])).await;
    assert_eq!((code, v["error_id"].as_str()), (403, Some("room.protected")), "{v}");
    // outside: as before
    let (code, v) = env.raw(&env.admin, json!([{"op": "link", "reference": "rp:Doc.see", "from": out2, "to": out}])).await;
    assert_eq!(code, 200, "{v}");
    // lifted: all of it again
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    let (code, v) = env
        .raw(
            &env.admin,
            json!([{"op": "attach", "id": a, "type": "rp:Tag", "values": {}}, {"op": "detach", "id": b, "type": "rp:Doc"},
                   {"op": "unlink", "id": d, "end": "see"}]),
        )
        .await;
    assert_eq!(code, 200, "{v}");
}

/// The seats of a protected room stay as they are: nobody is seated or unseated, a holder does
/// not take itself off either. Deleting an account elsewhere still ends its seats, memberships
/// and assignments there (the life of an account is not held up by a protection).
#[tokio::test]
async fn seats_stay_and_accounts_still_end() {
    let env = env().await;
    let desk = env.admin.rooms().await.unwrap()["desk"];
    let w = env
        .as_carrier(vec![
            json!({"op": "create", "ref": "r", "room": desk.to_string(), "types": {"base:Room": {"name": "box", "kind": "rp:box"}}}),
        ])
        .await
        .unwrap();
    let bx = w.created["r"];
    let a = env.room(env.root, "a").await;
    let d = env.doc(a, "d").await;
    let (pid, p) = env.person("p", &[]).await;
    let (qid, _) = env.person("q", &[]).await;
    let (holder, h) = env.person("h", &[("rp:writer", a)]).await;
    env.admin.order(&one(|o| o.seat(bx, "member", pid))).await.unwrap();
    assert!(h.get_object(d, None).await.is_ok());
    assert_eq!(env.protect(&env.admin, bx).await.0, 200);
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let e = env.admin.order(&one(|o| o.seat(bx, "member", qid))).await.unwrap_err();
    assert_protected(e, bx, "grant", "seat");
    let e = env.admin.order(&one(|o| o.unseat(bx, "member", pid))).await.unwrap_err();
    assert_protected(e, bx, "grant", "unseat");
    let e = p.order(&one(|o| o.unseat(bx, "member", pid))).await.unwrap_err();
    assert_protected(e, bx, "grant", "the holder takes itself off");
    let (code, v) = env.call(&p, reqwest::Method::GET, "/me/seats").await;
    assert_eq!(code, 200, "{v}");
    assert!(v.to_string().contains(&bx.to_string()), "still seated: {v}");
    // deleting the accounts ends their seat and their assignment in the protected rooms
    env.admin.order(&one(|o| o.delete(pid))).await.unwrap();
    env.admin.order(&one(|o| o.delete(holder))).await.unwrap();
    let c = env.store.client().await.unwrap();
    let left: i64 = c
        .query_one("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder = ANY($2)", &[&env.tenant, &vec![pid, holder]])
        .await
        .unwrap()
        .get(0);
    assert_eq!(left, 0, "nothing acts for the deleted accounts");
    assert_eq!(env.unprotect(&env.admin, bx).await.0, 200);
    env.admin.order(&one(|o| o.seat(bx, "member", qid))).await.unwrap();
}

/// Deleting a whole outside does not take its parts out of a protected area: a part that lies
/// there by a placement of its own refuses the delete, unless it lies by one of its own in an
/// unprotected room as well.
#[tokio::test]
async fn a_whole_outside_does_not_take_its_parts_out() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let free = env.room(env.root, "free").await;
    let whole = env.doc(other, "whole").await;
    let part = env.doc(a, "part").await;
    let whole2 = env.doc(other, "whole2").await;
    let part2 = env.doc(a, "part2").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", part, whole).link("rp:Doc.whole", part2, whole2).place(part2, free))).await.unwrap();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let e = env.admin.order(&one(|o| o.delete(whole))).await.unwrap_err();
    assert_protected(e, a, "delete", "a part only in the protected room");
    assert!(env.admin.get_object(part, None).await.is_ok());
    env.admin.order(&one(|o| o.delete(whole2))).await.unwrap();
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    env.admin.order(&one(|o| o.delete(whole))).await.unwrap();
}

/// A refusal is `room.protected` only where the protection caused it: a caller without the
/// right gets `rights.denied`, inside and outside the protection.
#[tokio::test]
async fn a_missing_right_stays_rights_denied() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let d = env.doc(a, "d").await;
    let out = env.doc(other, "out").await;
    let (_, reader) = env.person("r", &[("rp:reader", a), ("rp:reader", other), ("rp:writer", a)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let e = reader.order(&one(|o| o.update(d, json!({"rp:Doc": {"title": "x"}})))).await.unwrap_err();
    assert_protected(e, a, "write", "the protection took the right");
    // the same request right after, on an object outside it may only read
    let (code, id, room, _) = answer(env.raw(&reader, json!([{"op": "update", "id": out, "types": {"rp:Doc": {"title": "x"}}}])).await);
    assert_eq!((code, id.as_str(), room.as_str()), (404, "rights.denied", ""), "a missing right names no room");
    // both in one order: the first refusal is told, and it is the missing right
    let (code, id, room, _) = answer(
        env.raw(&reader, json!([{"op": "update", "id": out, "types": {"rp:Doc": {"title": "x"}}}, {"op": "update", "id": d, "types": {"rp:Doc": {"title": "y"}}}]))
            .await,
    );
    assert_eq!((code, id.as_str(), room.as_str()), (404, "rights.denied", ""));
}

/// A lock for writing inside a protection is refused as `room.protected`; one for derived texts
/// (`derive` stays) and one outside are not.
#[tokio::test]
async fn a_lock_inside_is_refused_as_protected() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let d = env.doc(a, "d").await;
    let d2 = env.doc(a, "d2").await;
    let (_, editor) = env.person("e", &[("rp:editor", a)]).await;
    let (_, writer) = env.person("w", &[("rp:writer", a)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let r = env.post(&editor, "/locks", json!({"objects": [d], "ttl": 60})).await;
    assert_eq!(answer(r), (403, "room.protected".into(), a.to_string(), "write".into()));
    let (code, v) = env.post(&writer, "/locks", json!({"objects": [d], "ttl": 60})).await;
    assert_eq!(code, 200, "a lock for derived texts: {v}");
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    let (code, v) = env.post(&editor, "/locks", json!({"objects": [d2], "ttl": 60})).await;
    assert_eq!(code, 200, "lifted: {v}");
}

impl Env {
    /// `protectedBy` of object `id` as `c` reads it (`None`: absent).
    async fn protected_by(&self, c: &Client, id: Uuid) -> Option<String> {
        let v = c.get_q_value(&format!("/objects/{id}"), &[]).await.unwrap();
        v.get("protectedBy").map(|r| r.as_str().expect("an id").to_string())
    }
}

/// `room.protected` for an update of `id` as `c`, its `params.room` returned.
async fn refused_update(c: &Client, id: Uuid, what: &str) -> String {
    let e = c.order(&one(|o| o.update(id, json!({"rp:Doc": {"title": "x"}})))).await.expect_err(what);
    let (status, eid, params) = refusal(e);
    assert_eq!((status, eid.as_str()), (403, "room.protected"), "{what}: {params}");
    params["room"].as_str().expect("room named").to_string()
}

/// Only an object's own placements outside every protected area lift the protection; a
/// placement by a placement rule does not. `protectedBy` names the room the refusal names, a
/// protected room above the object's room included, and is absent where the object is writable.
#[tokio::test]
async fn only_own_placements_lift_a_protection() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let sub = env.room(a, "sub").await;
    let other = env.room(env.root, "other").await;
    let (_, p) = env.person("p", &[("rp:all", env.root)]).await;
    let both = env.doc(a, "both").await;
    env.admin.order(&one(|o| o.place(both, other))).await.unwrap();
    let inside = env.doc(sub, "inside").await;
    // a pinned card: the rule `pinned` places it in `desk`; moved from there into the protected
    // room, it keeps the rule's placement in `desk` and has its own in `a`
    let desk = env.admin.rooms().await.unwrap()["desk"];
    let card = env.admin.order(&one(|o| o.create("c", Some(desk), json!({"rp:Card": {"title": "pinned"}})))).await.unwrap().created["c"];
    env.admin.order(&one(|o| o.move_to(card, a))).await.unwrap();
    let v = env.admin.get_q_value(&format!("/objects/{card}"), &[]).await.unwrap();
    assert!(v["placements"].as_array().unwrap().contains(&json!({"room": desk.to_string(), "origin": "rule"})), "{v}");
    assert!(v["placements"].as_array().unwrap().contains(&json!({"room": a.to_string(), "origin": "own"})), "{v}");
    assert!(v.get("protectedBy").is_none(), "nothing protected yet: {v}");
    assert_eq!(env.protect(&env.admin, a).await.0, 200);

    // an own placement outside: writable, no `protectedBy`
    p.order(&one(|o| o.update(both, json!({"rp:Doc": {"title": "free"}})))).await.unwrap();
    assert_eq!(env.protected_by(&p, both).await, None);
    // own placements inside only (below the protected room): refused, the room above named
    let room = refused_update(&p, inside, "inside").await;
    assert_eq!(room, a.to_string());
    assert_eq!(env.protected_by(&p, inside).await, Some(room), "protectedBy is the refusal's room");
    // a rule's placement in an unprotected room does not lift it, neither for writing nor deleting
    let e = p.order(&one(|o| o.update(card, json!({"rp:Card": {"note": "x"}})))).await.unwrap_err();
    assert_protected(e, a, "write", "a card with a rule placement outside");
    let e = env.admin.order(&one(|o| o.delete(card))).await.unwrap_err();
    assert_protected(e, a, "delete", "deleting the card");
    assert_eq!(env.protected_by(&p, card).await, Some(a.to_string()));
    let v = p.get_q_value(&format!("/objects/{card}"), &[]).await.unwrap();
    assert_eq!(v["_may"]["write"], false, "{v}");
    // the protected room itself names itself, whoever reads it
    assert_eq!(env.protected_by(&env.admin, a).await, Some(a.to_string()));
    assert_eq!(env.protected_by(&p, sub).await, Some(a.to_string()));
    // a protected room below names itself for what lies in it
    assert_eq!(env.protect(&env.admin, sub).await.0, 200);
    assert_eq!(refused_update(&p, inside, "inside sub").await, sub.to_string());
    assert_eq!(env.protected_by(&p, inside).await, Some(sub.to_string()));
    // lifted: writable again, no `protectedBy`
    assert_eq!(env.unprotect(&env.admin, sub).await.0, 200);
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    p.order(&one(|o| o.update(card, json!({"rp:Card": {"note": "y"}})).update(inside, json!({"rp:Doc": {"title": "y"}})))).await.unwrap();
    for id in [card, inside, a] {
        assert_eq!(env.protected_by(&p, id).await, None, "lifted: {id}");
    }
}

/// A part's placement through its whole does not lift the protection of its own placement; an
/// own placement outside does, whatever its whole's placement inside.
#[tokio::test]
async fn a_wholes_placement_does_not_lift_a_protection() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let (_, p) = env.person("p", &[("rp:all", env.root)]).await;
    // the whole lies unprotected, the part by its own placement in the protected room
    let whole = env.doc(other, "whole").await;
    let part = env.doc(a, "part").await;
    // the reverse: the whole lies in the protected room, the part by its own placement outside
    let whole2 = env.doc(a, "whole2").await;
    let part2 = env.doc(other, "part2").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", part, whole).link("rp:Doc.whole", part2, whole2))).await.unwrap();
    let v = env.admin.get_q_value(&format!("/objects/{part}"), &[]).await.unwrap();
    assert!(v["placements"].as_array().unwrap().contains(&json!({"room": other.to_string(), "origin": "whole"})), "{v}");
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let room = refused_update(&p, part, "a part lying outside only through its whole").await;
    assert_eq!(room, a.to_string());
    assert_eq!(env.protected_by(&p, part).await, Some(room));
    // the whole outside stays writable
    p.order(&one(|o| o.update(whole, json!({"rp:Doc": {"title": "w"}})))).await.unwrap();
    assert_eq!(env.protected_by(&p, whole).await, None);
    // the part with an own placement outside is written, although its whole lies inside
    p.order(&one(|o| o.update(part2, json!({"rp:Doc": {"title": "p2"}})))).await.unwrap();
    assert_eq!(env.protected_by(&p, part2).await, None);
    assert_eq!(refused_update(&p, whole2, "the whole inside").await, a.to_string());
    assert_eq!(env.protected_by(&p, whole2).await, Some(a.to_string()));
}

impl Env {
    /// What `may(id, art[@only])` of module code answers for `account` (as `_may` is computed).
    async fn may(&self, account: Uuid, id: Uuid, art: Art, only: Option<&str>) -> bool {
        let c = self.store.client().await.unwrap();
        let ctx = self.store.ctx(self.tenant, account).await.unwrap();
        self.store.may_on(&**c, &ctx, id, art, only).await.unwrap()
    }

    /// A pinned card made in `desk` (the rule `pinned` places it there) and moved into `room`:
    /// its own placement in `room`, the rule's in `desk`.
    async fn pinned_card(&self, room: Uuid) -> Uuid {
        let desk = self.admin.rooms().await.unwrap()["desk"];
        let card =
            self.admin.order(&one(|o| o.create("c", Some(desk), json!({"rp:Card": {"title": "pinned"}})))).await.unwrap().created["c"];
        self.admin.order(&one(|o| o.move_to(card, room))).await.unwrap();
        card
    }
}

/// A write-protected object (here with a rule's placement outside) is neither placed nor moved
/// elsewhere, gets no new part, is neither hidden nor shown again and takes no write lock; `may`
/// says so for each of these arts. Lifted, all of it works.
#[tokio::test]
async fn a_protected_object_is_not_placed_attached_hidden_or_locked() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let card = env.pinned_card(a).await;
    let hidden = env.pinned_card(a).await;
    env.admin.order(&one(|o| o.hide(hidden, None))).await.unwrap();
    let (pid, p) = env.person("p", &[("rp:all", env.root)]).await;
    let (nid, annotator) = env.person("n", &[("rp:annotator", env.root)]).await;
    assert!(env.may(pid, card, Art::Place, None).await, "place before");
    assert!(env.may(nid, card, Art::Create, Some("rp:Note")).await, "create@rp:Note before");
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let pa = |art: &str| (403, "room.protected".to_string(), a.to_string(), art.to_string());
    let cases: Vec<(&str, Value, Answer)> = vec![
        ("place", json!([{"op": "place", "id": card, "room": other}]), pa("place")),
        ("attach", json!([{"op": "attach", "id": card, "type": "rp:Tag", "values": {}}]), pa("create")),
        ("hide", json!([{"op": "hide", "id": card}]), pa("hide")),
        ("unhide", json!([{"op": "unhide", "id": hidden}]), pa("hide")),
    ];
    for (what, ops, want) in cases {
        assert_eq!(answer(env.raw(&p, ops).await), want, "{what}");
    }
    let (code, id, room, _) = answer(env.raw(&p, json!([{"op": "move", "id": card, "room": other}])).await);
    assert_eq!((code, id.as_str(), room.as_str()), (403, "room.protected", a.to_string().as_str()), "move");
    // attaching a note the annotator may create: refused, and no write lock through it either
    let (code, id, room, _) = answer(env.raw(&annotator, json!([{"op": "attach", "id": card, "type": "rp:Note", "values": {}}])).await);
    assert_eq!((code, id.as_str(), room.as_str()), (403, "room.protected", a.to_string().as_str()), "attach a note");
    let r = env.post(&annotator, "/locks", json!({"objects": [card], "ttl": 60})).await;
    assert_eq!(answer(r), pa("write"), "write lock");
    // `may` answers false for each of them, reading stays
    for (art, only) in [(Art::Place, None), (Art::Remove, None), (Art::Hide, None), (Art::Create, Some("rp:Tag")), (Art::Write, None)] {
        assert!(!env.may(pid, card, art, only).await, "{art:?} {only:?}");
    }
    assert!(!env.may(nid, card, Art::Create, Some("rp:Note")).await, "create@rp:Note");
    assert!(env.may(pid, card, Art::Read, None).await);
    let v = p.get_q_value(&format!("/objects/{card}"), &[]).await.unwrap();
    assert_eq!((v["protectedBy"].clone(), v["_may"]["write"].clone()), (json!(a.to_string()), json!(false)), "{v}");
    // lifted: everything again
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    let (code, v) = env
        .raw(&p, json!([{"op": "place", "id": card, "room": other}, {"op": "attach", "id": card, "type": "rp:Tag", "values": {}}, {"op": "unhide", "id": hidden}]))
        .await;
    assert_eq!(code, 200, "{v}");
    assert!(env.may(nid, card, Art::Create, Some("rp:Note")).await);
}

/// With a protected room inside a protected room, the nearest one is named: by `protectedBy`
/// and by every refusal (`params.room`), whatever the art.
#[tokio::test]
async fn nested_protection_names_the_nearest_room() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let sub = env.room(a, "sub").await;
    let other = env.room(env.root, "other").await;
    let d = env.doc(sub, "d").await;
    let whole = env.doc(other, "whole").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", d, whole))).await.unwrap();
    let (_, p) = env.person("p", &[("rp:all", env.root)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    assert_eq!(env.protect(&env.admin, sub).await.0, 200);
    assert_eq!(env.protected_by(&p, d).await, Some(sub.to_string()));
    assert_eq!(env.room_get(&p, sub).await["protectedBy"], json!(sub.to_string()));
    let s = |art: &str| (403, "room.protected".to_string(), sub.to_string(), art.to_string());
    let cases: Vec<(&str, Value, Answer)> = vec![
        ("update", json!([{"op": "update", "id": d, "types": {"rp:Doc": {"title": "x"}}}]), s("write")),
        ("attach", json!([{"op": "attach", "id": d, "type": "rp:Tag", "values": {}}]), s("create")),
        ("delete", json!([{"op": "delete", "id": d}]), s("delete")),
        ("place", json!([{"op": "place", "id": d, "room": other}]), s("place")),
        ("remove", json!([{"op": "remove", "id": d, "room": sub}]), s("remove")),
        ("create inside", json!([{"op": "create", "ref": "n", "room": sub, "types": {"rp:Doc": {"title": "n"}}}]), s("create")),
        ("delete the whole outside", json!([{"op": "delete", "id": whole}]), s("delete")),
    ];
    for (what, ops, want) in cases {
        assert_eq!(answer(env.raw(&p, ops).await), want, "{what}");
    }
}

/// Freezing, hiding or showing again a whole outside does not take a part along that is
/// write-protected on its own: refused with the part's `protectedBy`.
#[tokio::test]
async fn a_whole_outside_does_not_freeze_or_hide_a_protected_part() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let whole = env.doc(other, "whole").await;
    let part = env.doc(a, "part").await;
    let shown = env.doc(other, "shown").await;
    let part2 = env.doc(a, "part2").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", part, whole).link("rp:Doc.whole", part2, shown))).await.unwrap();
    env.admin.order(&one(|o| o.hide(shown, None))).await.unwrap();
    let (_, p) = env.person("p", &[("rp:all", env.root)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    assert_eq!(env.protected_by(&p, part).await, Some(a.to_string()));
    let pa = |art: &str| (403, "room.protected".to_string(), a.to_string(), art.to_string());
    let cases: Vec<(&str, Value, Answer)> = vec![
        ("freeze the whole", json!([{"op": "freeze", "id": whole}]), pa("freeze")),
        ("hide the whole", json!([{"op": "hide", "id": whole}]), pa("hide")),
        ("show the whole again", json!([{"op": "unhide", "id": shown}]), pa("hide")),
    ];
    for (what, ops, want) in cases {
        assert_eq!(answer(env.raw(&p, ops).await), want, "{what}");
    }
    let v = env.admin.get_q_value(&format!("/objects/{part}"), &[]).await.unwrap();
    assert_eq!(v["frozen"], false, "{v}");
    // lifted: the whole takes its part along
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    let (code, v) = env.raw(&p, json!([{"op": "freeze", "id": whole}, {"op": "unhide", "id": shown}])).await;
    assert_eq!(code, 200, "{v}");
    let v = env.admin.get_q_value(&format!("/objects/{part}"), &[]).await.unwrap();
    assert_eq!(v["frozen"], true, "{v}");
}

/// Attaching to an object with a rule's placement in another protected room names the room its
/// `protectedBy` names (the one of its own placement), whichever placement a path check meets
/// first.
#[tokio::test]
async fn attach_names_the_objects_protected_by() {
    // placements are read in the order of their room ids: `a` after `desk`, so that a path
    // check meets the rule's placement in `desk` first. A tenant whose `desk` lies in the lower
    // half of the ids makes that near certain within the tries below.
    let mut env = env().await;
    let mut desk = env.admin.rooms().await.unwrap()["desk"];
    for _ in 0..32 {
        if desk.as_bytes()[0] < 0x80 {
            break;
        }
        env = self::env().await;
        desk = env.admin.rooms().await.unwrap()["desk"];
    }
    let mut a = env.room(env.root, "a").await;
    for _ in 0..64 {
        if a > desk {
            break;
        }
        a = env.room(env.root, "a").await;
    }
    assert!(a > desk, "a room after desk");
    let card = env.pinned_card(a).await;
    let (_, p) = env.person("p", &[("rp:all", env.root)]).await;
    assert_eq!(env.protect(&env.admin, desk).await.0, 200);
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    assert_eq!(env.protected_by(&p, card).await, Some(a.to_string()));
    let r = env.raw(&p, json!([{"op": "attach", "id": card, "type": "rp:Tag", "values": {}}])).await;
    assert_eq!(answer(r), (403, "room.protected".to_string(), a.to_string(), "create".to_string()));
    let e = p.order(&one(|o| o.update(card, json!({"rp:Card": {"note": "x"}})))).await.unwrap_err();
    assert_protected(e, a, "write", "update");
}

/// Changing a group in a protected room needs `grant`, refused there like writing; a caller
/// without the right to attach gets `rights.denied` naming no room; freezing a whole in the same
/// order as linking a write-protected part to it is refused.
#[tokio::test]
async fn grant_attach_without_the_right_and_freezing_a_whole_with_a_new_part() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let g = env.admin.order(&one(|o| o.create("g", Some(a), json!({"base:Group": {"name": "g"}})))).await.unwrap().created["g"];
    let d = env.doc(a, "d").await;
    let whole = env.doc(other, "whole").await;
    let (_, reader) = env.person("r", &[("rp:reader", a)]).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    assert_eq!(env.protected_by(&env.admin, g).await, Some(a.to_string()));
    let (code, v) = env.raw(&env.admin, json!([{"op": "update", "id": g, "types": {"base:Group": {"name": "renamed"}}}])).await;
    assert_eq!(answer((code, v)), (403, "room.protected".into(), a.to_string(), "grant".into()), "grant on the group");
    // a reader lacks the right to attach anyway: the usual refusal, no room named
    let (code, v) = env.raw(&reader, json!([{"op": "attach", "id": d, "type": "rp:Tag", "values": {}}])).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    assert!(v["params"].get("room").is_none(), "{v}");
    // the whole frozen, then the protected part linked to it in the same order
    let (code, v) = env
        .raw(&env.admin, json!([{"op": "freeze", "id": whole}, {"op": "link", "reference": "rp:Doc.whole", "from": d, "to": whole}]))
        .await;
    let (code, id, room, _) = answer((code, v));
    assert_eq!((code, id.as_str(), room.as_str()), (403, "room.protected", a.to_string().as_str()));
    let v = env.admin.get_q_value(&format!("/objects/{whole}"), &[]).await.unwrap();
    assert_eq!(v["frozen"], false, "the order changed nothing: {v}");
}

/// A part frozen already does not change when its whole is frozen: its protection does not stop
/// the freeze.
#[tokio::test]
async fn a_frozen_protected_part_does_not_stop_freezing_its_whole() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let whole = env.doc(other, "whole").await;
    let part = env.doc(a, "part").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", part, whole).freeze(part))).await.unwrap();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    env.admin.order(&one(|o| o.freeze(whole))).await.unwrap();
    let v = env.admin.get_q_value(&format!("/objects/{whole}"), &[]).await.unwrap();
    assert_eq!(v["frozen"], true, "{v}");
}

/// A part of a frozen whole counts as protected at the end of an order only through a room
/// protected both at the `freeze` and at the end: lifted after the freeze, or protected after it,
/// the part is frozen with its whole; protected throughout, it refuses.
#[tokio::test]
async fn a_freeze_checks_parts_by_the_protection_at_the_freeze_and_at_the_end() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let frozen = |v: &Value| v["frozen"] == json!(true);
    // lifted after the freeze, the part linked then
    let w1 = env.doc(other, "w1").await;
    let p1 = env.doc(a, "p1").await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    env.admin.order(&one(|o| o.freeze(w1).unprotect(a).link("rp:Doc.whole", p1, w1))).await.expect("lifted after the freeze");
    for x in [w1, p1] {
        assert!(frozen(&env.admin.get_q_value(&format!("/objects/{x}"), &[]).await.unwrap()), "{x}");
    }
    // protected after the freeze
    let w2 = env.doc(other, "w2").await;
    let p2 = env.doc(a, "p2").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", p2, w2))).await.unwrap();
    env.admin.order(&one(|o| o.freeze(w2).protect(a))).await.expect("protected after the freeze");
    assert!(frozen(&env.admin.get_q_value(&format!("/objects/{p2}"), &[]).await.unwrap()));
    // protected throughout: refused
    let w3 = env.doc(other, "w3").await;
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    let p3 = env.doc(a, "p3").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", p3, w3))).await.unwrap();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let e = env.admin.order(&one(|o| o.freeze(w3))).await.unwrap_err();
    assert_protected(e, a, "freeze", "a part protected throughout");
}

impl Env {
    /// The ids of type `t` the caller lists with filter `w`, sorted.
    async fn ids_where(&self, c: &Client, t: &str, w: &str) -> Vec<Uuid> {
        let q = i3cm_client::ListQuery { where_: Some(w.to_string()), limit: Some(200), ..Default::default() };
        let mut v: Vec<Uuid> = c.list(t, &q).await.unwrap_or_else(|e| panic!("{w}: {e}")).into_iter().map(|s| s.id).collect();
        v.sort();
        v
    }
}

fn sorted(mut v: Vec<Uuid>) -> Vec<Uuid> {
    v.sort();
    v
}

/// `_writable('<type>')`: what the caller may write as an order would, by the rights on the
/// type named, not frozen, and with the protection as writing applies it (placement by placement).
#[tokio::test]
async fn writable_follows_rights_freezing_and_protection() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let b = env.room(env.root, "b").await;
    let o2 = env.room(env.root, "o2").await;
    let da = env.doc(a, "da").await;
    let db = env.doc(b, "db").await;
    let frozen = env.doc(a, "frozen").await;
    let both = env.doc(a, "both").await;
    env.admin.order(&one(|o| o.place(both, o2).freeze(frozen))).await.unwrap();
    let (_, ed) = env.person("ed", &[("rp:editor", a), ("rp:reader", b), ("rp:editor", o2)]).await;
    let (_, via_a) = env.person("va", &[("rp:editor", a)]).await;
    let w = "_writable('rp:Doc')";
    assert_eq!(env.ids_where(&ed, "rp:Doc", w).await, sorted(vec![da, both]), "write on Doc, not frozen");
    assert_eq!(env.ids_where(&ed, "rp:Doc", &format!("not({w})")).await, sorted(vec![db, frozen]));
    assert_eq!(env.ids_where(&ed, "rp:Doc", "_writable('Doc') and title = 'da'").await, vec![da], "local name, combined");
    assert_eq!(env.ids_where(&via_a, "rp:Doc", w).await, sorted(vec![da, both]));
    // protected: `da` goes; `both` stays for whoever writes it through its other room, not for
    // whoever reaches it only through the protected one
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    assert_eq!(env.ids_where(&ed, "rp:Doc", w).await, vec![both]);
    assert_eq!(env.ids_where(&via_a, "rp:Doc", w).await, Vec::<Uuid>::new());
    // the protected room itself is not writable, its name not either
    assert_eq!(env.ids_where(&env.admin, "base:Room", "_writable('base:Room') and name = 'a'").await, Vec::<Uuid>::new());
    assert_eq!(env.ids_where(&env.admin, "base:Room", "_writable('base:Room') and name = 'b'").await, vec![b]);
    // the answers agree with writing itself
    ed.order(&one(|o| o.update(both, json!({"rp:Doc": {"title": "both2"}})))).await.unwrap();
    assert!(via_a.order(&one(|o| o.update(both, json!({"rp:Doc": {"title": "x"}})))).await.is_err());
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    assert_eq!(env.ids_where(&via_a, "rp:Doc", w).await, sorted(vec![da, both]));

    // a type not attached yet: the right to attach it; attached: write on it
    let c1 = env.admin.order(&one(|o| o.create("c", Some(a), json!({"rp:Card": {"title": "c1"}})))).await.unwrap().created["c"];
    let c2 =
        env.admin.order(&one(|o| o.create("c", Some(a), json!({"rp:Card": {"title": "c2"}, "rp:Note": {}})))).await.unwrap().created["c"];
    let (_, ann) = env.person("ann", &[("rp:annotator", env.root)]).await;
    assert_eq!(env.ids_where(&ann, "rp:Card", "_writable('rp:Note')").await, vec![c1], "may attach, may not write an attached one");
    assert_eq!(env.ids_where(&ann, "rp:Card", "_writable('rp:Card')").await, Vec::<Uuid>::new(), "no write on Card");
    let _ = c2;
    // a type neither carried nor attachable is refused
    let q = i3cm_client::ListQuery { where_: Some("_writable('rp:Note')".into()), ..Default::default() };
    let e = env.admin.list("rp:Doc", &q).await.unwrap_err();
    assert_eq!(refusal(e).1, "path.unknown_writable");
}

/// `_writable` through a whole under a protection elsewhere, on a subtype, and on a type whose
/// writing needs `grant`.
#[tokio::test]
async fn writable_through_wholes_subtypes_and_grant_types() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let elsewhere = env.room(env.root, "elsewhere").await;
    let closed = env.room(env.root, "closed").await;
    let d = env.doc(a, "d").await;
    let r = env.admin.order(&one(|o| o.create("p", Some(elsewhere), json!({"rp:Page": {"n": "1"}})))).await.unwrap();
    let page = r.created["p"];
    env.admin.order(&one(|o| o.link("rp:Page.doc", page, d))).await.unwrap();
    let r = env.admin.order(&one(|o| o.create("m", Some(a), json!({"rp:Memo": {"title": "memo"}})))).await.unwrap();
    let memo = r.created["m"];
    let (_, ed) = env.person("ed", &[("rp:editor", a)]).await;
    assert_eq!(env.protect(&env.admin, closed).await.0, 200, "a protection elsewhere: the rights count placement by placement");
    // the page only through its document
    ed.order(&one(|o| o.update(page, json!({"rp:Page": {"n": "2"}})))).await.expect("the editor writes the page through its document");
    assert_eq!(env.ids_where(&ed, "rp:Page", "_writable('rp:Page')").await, vec![page]);
    // a memo is a document
    assert_eq!(env.ids_where(&ed, "rp:Doc", "_writable('rp:Doc')").await, sorted(vec![d, memo]));
    // groups are written with grant
    let g = env.admin.order(&one(|o| o.create("g", None, json!({"base:Group": {"name": "team"}})))).await.unwrap().created["g"];
    let (_, gw) = env.person("gw", &[("rp:groupWriter", env.root)]).await;
    let w = "_writable('base:Group') and name = 'team'";
    assert_eq!(env.ids_where(&gw, "base:Group", w).await, Vec::<Uuid>::new(), "write without grant");
    assert!(gw.order(&one(|o| o.update(g, json!({"base:Group": {"name": "x"}})))).await.is_err(), "as the order answers");
    assert_eq!(env.ids_where(&env.admin, "base:Group", w).await, vec![g]);
}

/// `(status, error id, params)` of a raw answer.
fn answered(code: u16, v: &Value) -> (u16, &str, Value) {
    (code, v["error_id"].as_str().unwrap_or(""), v["params"].clone())
}

impl Env {
    /// Attach the processing type `rp:Work` to `id`: work still open.
    async fn start_work(&self, id: Uuid) {
        self.admin.order(&one(|o| o.attach(id, "rp:Work", json!({})))).await.unwrap();
    }

    async fn finish_work(&self, id: Uuid) {
        self.admin.order(&one(|o| o.detach(id, "rp:Work"))).await.unwrap();
    }
}

/// A `protect` that would make an object still being worked on write-protected (in the room or
/// a room below it) is refused with `room.open_processing`; an object with an own placement
/// outside, and one whose work failed for good, do not stop it; once the work is done it passes.
#[tokio::test]
async fn open_work_keeps_a_room_from_being_protected() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let sub = env.room(a, "sub").await;
    let other = env.room(env.root, "other").await;
    let deep = env.doc(sub, "deep").await;
    let both = env.doc(a, "both").await;
    env.admin.order(&one(|o| o.place(both, other))).await.unwrap();
    let failed = env.doc(a, "failed").await;
    env.doc(a, "idle").await;
    for d in [deep, both, failed] {
        env.start_work(d).await;
    }
    // the work on `failed` fails for good: it carries the failure type and blocks nothing
    let v = env
        .admin
        .post_value(&format!("/objects/{failed}/fail"), &json!({"type": "rp:Work", "message": "broken", "final": true}))
        .await
        .unwrap();
    assert_eq!(v["failed"], true, "{v}");
    let (code, v) = env.protect(&env.admin, a).await;
    let (code, id, params) = answered(code, &v);
    assert_eq!((code, id), (409, "room.open_processing"), "{v}");
    assert_eq!(params["count"], json!("1"), "only the object below without an own placement outside: {v}");
    assert_eq!(params["ids"], json!(deep.to_string()), "{v}");
    assert_eq!(params["filters"], json!("rp:working"), "{v}");
    assert!(v["hint"].as_str().is_some_and(|h| !h.is_empty()), "{v}");
    assert_eq!(env.room_get(&env.admin, a).await["protected"], false, "nothing protected");
    // a caller who reads none of the open objects gets the count, no ids
    let (_, keeper) = env.person("k", &[("rp:keeper", a)]).await;
    let (code, v) = env.protect(&keeper, a).await;
    let (code, id, params) = answered(code, &v);
    assert_eq!((code, id, params["count"].clone(), params.get("ids").cloned()), (409, "room.open_processing", json!("1"), None), "{v}");
    // the filter shows that it marks open work
    let f = env.admin.get_q_value("/filters", &[]).await.unwrap();
    let w = f["filters"].as_array().unwrap().iter().find(|x| x["name"] == "rp:working").cloned().unwrap();
    assert_eq!(w["openWork"], true, "{f}");
    // the work done: the room is protected, with open work outside it untouched
    env.finish_work(deep).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    assert_eq!(env.protected_by(&env.admin, both).await, None);
}

/// Taking away the last own placement outside a protection of an object still being worked on
/// is refused (`remove`, and the `remove` of a `move`); done, it passes. A room holding open work
/// is not moved under a protected room either (that needs `place` inside the protection).
#[tokio::test]
async fn open_work_keeps_its_last_placement_outside_a_protection() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let other = env.room(env.root, "other").await;
    let x = env.doc(a, "x").await;
    env.admin.order(&one(|o| o.place(x, other))).await.unwrap();
    env.start_work(x).await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200, "an own placement outside: not made write-protected");
    let (code, v) = env.raw(&env.admin, json!([{"op": "remove", "id": x, "room": other}])).await;
    let (code, id, params) = answered(code, &v);
    assert_eq!(
        (code, id, params["count"].clone(), params["ids"].clone()),
        (409, "room.open_processing", json!("1"), json!(x.to_string())),
        "{v}"
    );
    assert_eq!(params["filters"], json!("rp:working"), "{v}");
    // moved elsewhere it keeps an own placement outside: fine
    let third = env.room(env.root, "third").await;
    let (code, v) = env.raw(&env.admin, json!([{"op": "move", "id": x, "room": third, "from": other}])).await;
    assert_eq!(code, 200, "{v}");
    env.finish_work(x).await;
    let (code, v) = env.raw(&env.admin, json!([{"op": "remove", "id": x, "room": third}])).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(env.protected_by(&env.admin, x).await, Some(a.to_string()));
    // a room with open work is not hung under the protected room
    let r = env.room(env.root, "r").await;
    let inner = env.doc(r, "inner").await;
    env.start_work(inner).await;
    let (code, v) = env.raw(&env.admin, json!([{"op": "move", "id": r, "room": a}])).await;
    assert_eq!((code, v["error_id"].as_str()), (403, Some("room.protected")), "{v}");
}

/// Freezing an object still being worked on, or a whole with such a part, is refused with
/// `object.open_work` on the end state of the order: work finished in the same order lets it pass.
#[tokio::test]
async fn open_work_is_not_frozen() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let d = env.doc(a, "d").await;
    env.start_work(d).await;
    let (code, v) = env.raw(&env.admin, json!([{"op": "freeze", "id": d}])).await;
    let (code, id, params) = answered(code, &v);
    assert_eq!((code, id), (409, "object.open_work"), "{v}");
    assert_eq!(
        (params["id"].clone(), params["whole"].clone(), params["filter"].clone()),
        (json!(d.to_string()), json!(d.to_string()), json!("rp:working")),
        "{v}"
    );
    // a whole with an open part
    let whole = env.doc(a, "whole").await;
    let part = env.doc(a, "part").await;
    env.admin.order(&one(|o| o.link("rp:Doc.whole", part, whole))).await.unwrap();
    env.start_work(part).await;
    let (code, v) = env.raw(&env.admin, json!([{"op": "freeze", "id": whole}])).await;
    let (code, id, params) = answered(code, &v);
    assert_eq!(
        (code, id, params["id"].clone(), params["whole"].clone()),
        (409, "object.open_work", json!(part.to_string()), json!(whole.to_string())),
        "{v}"
    );
    // the work finished after the freeze in the same order: frozen
    let (code, v) = env.raw(&env.admin, json!([{"op": "freeze", "id": whole}, {"op": "detach", "id": part, "type": "rp:Work"}])).await;
    assert_eq!(code, 200, "{v}");
    assert!(env.admin.get_object(part, None).await.unwrap().frozen);
    env.admin.order(&one(|o| o.detach(d, "rp:Work").freeze(d))).await.unwrap();
    assert!(env.admin.get_object(d, None).await.unwrap().frozen);
}

/// An `@autoFreeze` object created as open work refuses its order, as a failed freeze does.
#[tokio::test]
async fn open_work_refuses_an_auto_freeze() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let (code, v) =
        env.raw(&env.admin, json!([{"op": "create", "ref": "r", "room": a, "types": {"rp:Receipt": {"state": "draft"}}}])).await;
    let (code, id, params) = answered(code, &v);
    assert_eq!((code, id, params["filter"].clone()), (409, "object.open_work", json!("rp:drafting")), "{v}");
    let (code, v) = env.raw(&env.admin, json!([{"op": "create", "ref": "r", "room": a, "types": {"rp:Receipt": {"state": "done"}}}])).await;
    assert_eq!(code, 200, "{v}");
    let id: Uuid = serde_json::from_value(v["created"]["r"].clone()).unwrap();
    assert!(env.admin.get_object(id, None).await.unwrap().frozen);
}

/// The check on `protect` is one statement over the room's objects: a room with 2000 documents,
/// one of them open.
#[tokio::test]
async fn open_work_check_on_a_large_room() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    for batch in 0..4 {
        let mut o = Order::new();
        for i in 0..500 {
            o.create(&format!("d{i}"), Some(a), json!({"rp:Doc": {"title": format!("d{batch}-{i}")}}));
        }
        env.admin.order(&o).await.unwrap();
    }
    let open = env.doc(a, "open").await;
    env.start_work(open).await;
    let t = std::time::Instant::now();
    let (code, v) = env.protect(&env.admin, a).await;
    let refused = t.elapsed();
    assert_eq!((code, v["params"]["count"].clone()), (409, json!("1")), "{v}");
    env.finish_work(open).await;
    let t = std::time::Instant::now();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let passed = t.elapsed();
    eprintln!("protect of a room with 2001 objects: refused in {refused:?}, passed in {passed:?}");
}

/// A filter of open work is evaluated without a caller: the catalog load refuses `%me` in it,
/// also through a named filter it uses.
#[test]
fn a_filter_of_open_work_cannot_use_me() {
    for (filters, what) in [
        (json!([{"name": "rp:mine", "type": "rp:Doc", "where": "_createdBy = %me", "openWork": true}]), "itself"),
        (
            json!([{"name": "rp:own", "type": "rp:Doc", "where": "_createdBy = %me"},
                   {"name": "rp:mine", "type": "rp:Doc", "where": "@own and title = 'x'", "openWork": true}]),
            "through a named filter",
        ),
    ] {
        let mut c = model().catalog.clone();
        let m = c.modules.iter_mut().find(|m| m.name == "rp").unwrap();
        m.filters = serde_json::from_value(filters).unwrap();
        let Err(e) = Model::new(c) else { panic!("{what}: loaded") };
        assert_eq!((e.error_id.as_str(), e.params["filter"].clone()), ("filter.open_work_me", json!("rp:mine")), "{what}: {e:?}");
    }
    // without openWork, %me stays allowed
    let mut c = model().catalog.clone();
    c.modules.iter_mut().find(|m| m.name == "rp").unwrap().filters =
        serde_json::from_value(json!([{"name": "rp:mine", "type": "rp:Doc", "where": "_createdBy = %me"}])).unwrap();
    Model::new(c).unwrap();
}

/// Only the first card of the window of `rp:queued` is open; a filter of a module not active in
/// the tenant marks nothing.
#[tokio::test]
async fn open_work_by_a_window_and_not_by_an_inactive_module() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let mut ids = vec![];
    for _ in 0..2 {
        ids.push(env.admin.order(&one(|o| o.create("c", Some(a), json!({"rp:Card": {"title": "queued"}})))).await.unwrap().created["c"]);
    }
    env.doc(a, "rq-open").await;
    let (code, v) = env.protect(&env.admin, a).await;
    let (code, id, params) = answered(code, &v);
    assert_eq!(
        (code, id, params["count"].clone(), params["ids"].clone()),
        (409, "room.open_processing", json!("1"), json!(ids[0].to_string())),
        "{v}"
    );
    assert_eq!(params["filters"], json!("rp:queued"), "the inactive module's filter counts nothing: {v}");
    env.admin
        .order(&one(|o| o.update(ids[0], json!({"rp:Card": {"title": "sent"}})).update(ids[1], json!({"rp:Card": {"title": "sent"}}))))
        .await
        .unwrap();
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
}

impl Env {
    /// An order as the administrator, kept open: apply `op`, finish later.
    async fn open_order(&self, op: Value) -> (i3cm_store::session::Session, i3cm_store::context::Ctx) {
        let mut ctx = self.store.ctx(self.tenant, self.admin_id).await.unwrap();
        let mut s = self.store.begin(&ctx, &i3cm_store::session::Audit::default()).await.unwrap();
        let op: i3cm_store::Op = serde_json::from_value(op).unwrap();
        s.apply(&self.store, &mut ctx, &op).await.unwrap();
        (s, ctx)
    }
}

/// Orders that run at the same time: a `protect` that passed its check is refused at its commit
/// when another order committed open work in the room meanwhile; an order that leaves work open
/// is refused at its commit when another order protected the room meanwhile.
#[tokio::test]
async fn open_work_and_a_protection_committed_meanwhile() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let x = env.doc(a, "x").await;
    let (s, mut ctx) = env.open_order(json!({"op": "protect", "room": a})).await;
    env.start_work(x).await;
    let e = s.finish(&env.store, &mut ctx, true).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), e.params["count"].clone()), ("room.open_processing", json!("1")), "{e:?}");
    assert!(e.params.get("ids").is_none(), "no ids at commit: {e:?}");
    assert_eq!(env.room_get(&env.admin, a).await["protected"], false);
    // the other way round, in a room below the protected one
    let b = env.room(env.root, "b").await;
    let sub = env.room(b, "sub").await;
    let y = env.doc(sub, "y").await;
    let (s, mut ctx) = env.open_order(json!({"op": "attach", "id": y, "type": "rp:Work", "values": {}})).await;
    assert_eq!(env.protect(&env.admin, b).await.0, 200, "the work is not committed yet");
    let e = s.finish(&env.store, &mut ctx, true).await.unwrap_err();
    assert_eq!(e.error_id, "room.open_processing", "{e:?}");
    assert!(!env.admin.get_object(y, None).await.unwrap().has_type("rp:Work"));
    // a room with open work moved under a room below one protected meanwhile (the move holds
    // only its new parent)
    let c = env.room(env.root, "c").await;
    let cs = env.room(c, "cs").await;
    let r = env.room(env.root, "r").await;
    let z = env.doc(r, "z").await;
    env.start_work(z).await;
    let (s, mut ctx) = env.open_order(json!({"op": "move", "id": r, "room": cs})).await;
    assert_eq!(env.protect(&env.admin, c).await.0, 200, "r does not lie below c yet");
    let e = s.finish(&env.store, &mut ctx, true).await.unwrap_err();
    assert_eq!(e.error_id, "room.open_processing", "{e:?}");
}

/// What the requests of an explicit transaction wrote is pending, unseen by a `protect` in the
/// meantime: its end is refused when it would leave open work write-protected.
#[tokio::test]
async fn open_work_of_an_explicit_transaction_and_a_protection_meanwhile() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let x = env.doc(a, "x").await;
    let t = env.admin.post_value("/transactions", &json!({})).await.unwrap()["id"].as_str().unwrap().to_string();
    let (code, v) = env
        .post(&env.admin, "/orders", json!({"transaction": t, "ops": [{"op": "attach", "id": x, "type": "rp:Work", "values": {}}]}))
        .await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(env.protect(&env.admin, a).await.0, 200, "the work is pending");
    let (code, v) = env.post(&env.admin, &format!("/transactions/{t}/end"), json!({})).await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("room.open_processing")), "{v}");
    assert!(!env.admin.get_object(x, None).await.unwrap().has_type("rp:Work"));
}

/// An unresolved failure keeps its object from counting as open work; once the failure is
/// resolved and kept on the object, the filter decides again.
#[tokio::test]
async fn a_resolved_failure_no_longer_shields_open_work() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let d = env.doc(a, "d").await;
    env.start_work(d).await;
    let v =
        env.admin.post_value(&format!("/objects/{d}/fail"), &json!({"type": "rp:Work", "message": "broken", "final": true})).await.unwrap();
    assert_eq!(v["failed"], true, "{v}");
    assert_eq!(env.protect(&env.admin, a).await.0, 200, "unresolved: no open work");
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    env.store
        .client()
        .await
        .unwrap()
        .execute(
            "UPDATE t_rp_workfailure SET \"resolution\"='discarded', \"resolvedAt\"=now(), \"resolvedBy\"='x' WHERE tenant_id=$1 AND object_id=$2",
            &[&env.tenant, &d],
        )
        .await
        .unwrap();
    let (code, v) = env.protect(&env.admin, a).await;
    assert_eq!(
        (code, v["error_id"].as_str(), v["params"]["ids"].clone()),
        (409, Some("room.open_processing"), json!(d.to_string())),
        "{v}"
    );
}

/// Open work already write-protected (old stock) does not refuse a write of a room above it,
/// neither in a plain order nor at the end of an explicit transaction.
#[tokio::test]
async fn old_open_work_under_protection_does_not_refuse_a_rename_above() {
    let env = env().await;
    let p = env.room(env.root, "p").await;
    let a = env.room(p, "a").await;
    let x = env.doc(a, "x").await;
    env.start_work(x).await;
    // protected as the kernel could have before the filter was marked
    env.store
        .client()
        .await
        .unwrap()
        .execute("INSERT INTO room_protect (tenant_id, room_id, by_account) VALUES ($1, $2, $3)", &[&env.tenant, &a, &env.admin_id])
        .await
        .unwrap();
    env.admin.order(&one(|o| o.update(p, json!({"base:Room": {"name": "p2"}})))).await.unwrap();
    let t = env.admin.post_value("/transactions", &json!({})).await.unwrap()["id"].as_str().unwrap().to_string();
    let (code, v) = env
        .post(&env.admin, "/orders", json!({"transaction": t, "ops": [{"op": "update", "id": p, "types": {"base:Room": {"name": "p3"}}}]}))
        .await;
    assert_eq!(code, 200, "{v}");
    let (code, v) = env.post(&env.admin, &format!("/transactions/{t}/end"), json!({})).await;
    assert_eq!(code, 200, "{v}");
}

/// A caller refused by a protection in a room it does not read is told `room.protected`, as a
/// caller who reads the room; the protecting room is named only to a caller who reads it. Lifted,
/// the same caller creates there.
#[tokio::test]
async fn a_caller_who_cannot_read_a_protected_room_is_told_it_is_protected() {
    let env = env().await;
    let a = env.room(env.root, "a").await;
    let s = env.room(a, "s").await;
    assert_eq!(env.protect(&env.admin, a).await.0, 200);
    let create = |room: Uuid| one(move |o| o.create("d", Some(room), json!({"rp:Doc": {"title": "made"}})));
    let (_, maker) = env.person("maker", &[("rp:docMaker", env.root)]).await;
    for (room, what) in [(a, "the protected room"), (s, "a room below it")] {
        let (status, id, params) = refusal(maker.order(&create(room)).await.unwrap_err());
        assert_eq!((status, id.as_str()), (403, "room.protected"), "{what}: {params}");
        assert_eq!(params.get("room"), None, "{what}: the caller does not read the room: {params}");
        assert_eq!(params["art"], json!("create"), "{what}: {params}");
    }
    let (_, reader) = env.person("maker-reader", &[("rp:all", env.root)]).await;
    assert_protected(reader.order(&create(s)).await.unwrap_err(), a, "create", "a caller who reads the rooms");
    assert_eq!(env.unprotect(&env.admin, a).await.0, 200);
    maker.order(&create(s)).await.unwrap();
}

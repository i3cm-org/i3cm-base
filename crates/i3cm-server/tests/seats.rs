//! Room kinds and seats: `roomKinds` of a module, `base:Room.kind`, the seats of a kind (seat
//! groups of the kernel), `seat` and `unseat` (order operations and routes), `fill` and `single`,
//! the references a module derives from seats (`@seat`), and the routes that list seats.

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
                    let url = db.database("seats_test").await.unwrap();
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

fn reference(name: &str, holder: (&str, &str, Option<u32>), target: (&str, &str), seat: Option<Value>) -> Value {
    let mut r = json!({"name": name, "holder": {"type": holder.0, "end": holder.1, "min": 0, "max": holder.2},
        "target": {"type": target.0, "end": target.1, "min": 0, "max": null}, "partOf": false, "ordered": false});
    if let Some(s) = seat {
        r["seat"] = s;
    }
    r
}

/// The kernel catalog plus a module `sx` with mailboxes: a room kind `sx:mailbox` serving
/// `sx:Mailbox` over `room`, with a single `owner` seat and a `reader` seat filled by grant, a
/// `clerk` seat filled by operation and a `porter` seat whose profile reads nothing there; `owner` and `readers` of a mailbox derive from the seats.
/// `sx:old` is a retired kind, `sx:binder` a folder kind. `sx:locker` serves `sx:Locker`, a
/// type extending `sx:Parcel`, over the room reference of `sx:Parcel`: a parcel linked to a
/// locker room becomes served when it gets the type `sx:Locker`.
fn catalog() -> Catalog {
    let mut c = kernel_catalog();
    c.types.push(serde_json::from_value(ty("sx:Mailbox", None)).unwrap());
    c.types.push(serde_json::from_value(ty("sx:Parcel", None)).unwrap());
    c.types.push(serde_json::from_value(ty("sx:Locker", Some("sx:Parcel"))).unwrap());
    for r in [
        reference("sx:Mailbox.room", ("sx:Mailbox", "room", Some(1)), ("base:Room", "mailboxes"), None),
        reference(
            "sx:Mailbox.owner",
            ("sx:Mailbox", "owner", Some(1)),
            ("base:Account", "ownedMailboxes"),
            Some(json!({"kind": "sx:mailbox", "seats": ["owner"]})),
        ),
        reference(
            "sx:Mailbox.readers",
            ("sx:Mailbox", "readers", None),
            ("base:Carrier", "readMailboxes"),
            Some(json!({"kind": "sx:mailbox", "seats": ["reader", "owner"]})),
        ),
        reference("sx:Parcel.room", ("sx:Parcel", "room", Some(1)), ("base:Room", "parcels"), None),
        reference(
            "sx:Locker.keepers",
            ("sx:Locker", "keepers", None),
            ("base:Carrier", "keptLockers"),
            Some(json!({"kind": "sx:locker", "seats": ["keeper"]})),
        ),
    ] {
        c.references.push(serde_json::from_value(r).unwrap());
    }
    c.modules.push(serde_json::from_value(module()).unwrap());
    // a second module with a kind and a carrier of its own: a kind of another module
    c.modules.push(
        serde_json::from_value(json!({"name": "sy", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "roomKinds": [{"name": "tray", "title": {"en": "Tray"}, "seats": []}],
            "profiles": [{"name": "sy:clerk", "assign": "account", "rights": [
                {"sign": "+", "art": ["read", "write", "create"], "types": ["base:Room"], "room": "root"}]}],
            "carriers": [{"name": "sy:clerk", "profiles": ["sy:clerk"]}]}))
        .unwrap(),
    );
    c
}

fn module() -> Value {
    json!({"name": "sx", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
        "roomKinds": [
            {"name": "mailbox", "title": {"en": "Mailbox", "de": "Postfach"}, "serves": {"type": "sx:Mailbox", "via": "room"},
             "seats": [
                {"name": "owner", "title": {"en": "Owner"}, "profiles": ["sx:owner"], "single": true, "fill": "grant"},
                {"name": "reader", "title": {"en": "Reader"}, "profiles": ["sx:reader"], "fill": "grant"},
                {"name": "clerk", "title": {"en": "Clerk"}, "profiles": ["sx:reader"], "fill": "operation"},
                {"name": "porter", "title": {"en": "Porter"}, "profiles": ["sx:porter"], "fill": "grant"}
             ]},
            {"name": "old", "title": {"en": "Old"}, "retired": true, "seats": []},
            {"name": "binder", "title": {"en": "Binder"}, "folder": true, "seats": []},
            {"name": "locker", "title": {"en": "Locker"}, "serves": {"type": "sx:Locker", "via": "room"},
             "seats": [{"name": "keeper", "title": {"en": "Keeper"}, "profiles": ["sx:reader"], "fill": "grant"}]}
        ],
        "profiles": [
            {"name": "sx:owner", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["sx:Mailbox", "base:Room"]}]},
            {"name": "sx:reader", "rights": [{"sign": "+", "art": ["read"], "types": ["sx:Mailbox", "base:Room"]}]},
            {"name": "sx:porter", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Person"]}]},
            {"name": "sx:granter", "rights": [
                {"sign": "+", "art": ["grant"], "types": ["base:GroupMembership"]},
                {"sign": "+", "art": ["read", "write"], "types": ["sx:Mailbox", "base:Room", "base:Person", "base:Account", "base:Group"]}]},
            {"name": "sx:viewer", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Room", "base:Account", "base:Person", "base:Group"]}]},
            {"name": "sx:people", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Account", "base:Person", "base:Group"], "room": "root"}]},
            {"name": "sx:accounts", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Account", "base:Person"], "room": "root"}]},
            {"name": "sx:remover", "rights": [{"sign": "+", "art": ["read", "grant"], "types": ["base:Group"], "room": "root"}]},
            {"name": "sx:blind", "rights": [{"sign": "block", "art": ["read"], "types": ["base:Room"]}]},
            {"name": "sx:janitor", "assign": "account", "rights": [
                {"sign": "+", "art": ["read", "delete"], "types": ["base:Room"], "room": "root"}]},
            {"name": "sx:desk", "assign": "account", "rights": [
                {"sign": "+", "art": ["grant"], "types": ["base:GroupMembership"], "room": "root"},
                {"sign": "+", "art": ["read", "write", "create"], "types": ["sx:Mailbox", "base:Room", "base:Folder", "base:Person", "base:Account", "base:Group"], "room": "root"}]},
            {"name": "sx:steward", "assign": "account", "rights": [
                {"sign": "+", "art": ["grant"], "types": ["base:GroupMembership", "base:Assignment"], "room": "root"},
                {"sign": "+", "art": ["read"], "types": ["base:Group"], "room": "root"}]},
            {"name": "sx:roomread", "rights": [{"sign": "+", "art": ["read"], "types": ["sx:Mailbox", "base:Room", "base:Person"]}]},
            {"name": "sx:mover", "assign": "account", "rights": [
                {"sign": "+", "art": ["grant"], "types": ["base:GroupMembership", "base:Assignment"], "room": "root"},
                {"sign": "+", "art": ["read", "write", "create", "delete"], "types": ["sx:Mailbox", "base:Room", "base:Person", "base:Account", "base:Group", "base:GroupMembership", "base:Assignment"], "room": "root"}]}
        ],
        "carriers": [{"name": "sx:desk", "profiles": ["sx:desk"]}, {"name": "sx:janitor", "profiles": ["sx:janitor"]}, {"name": "sx:mover", "profiles": ["sx:mover"]}, {"name": "sx:steward", "profiles": ["sx:steward"]}]})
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
    let store = Store::connect(&db_url(), Model::new(catalog()).unwrap(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-seats-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    let root = admin.rooms().await.unwrap()["root"];
    Env { admin, base, root, http: reqwest::Client::new(), store, tenant: init.tenant }
}

fn err_id(e: i3cm_client::ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

impl Env {
    /// A person with a login, its account and a client; `profiles` assigned at their rooms.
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

    async fn make(&self, room: Uuid, types: Value) -> Uuid {
        let mut o = Order::new();
        o.create("x", Some(room), types);
        self.admin.order(&o).await.unwrap().created["x"]
    }

    /// An order as code of module `sx` running as its carrier `sx:desk`.
    async fn as_module(&self, ops: Vec<Value>) -> Result<i3cm_store::order::OrderResult, String> {
        self.as_carrier("sx:desk", ops).await
    }

    /// An order as code of module `sx` running as its carrier `carrier`.
    async fn as_carrier(&self, carrier: &str, ops: Vec<Value>) -> Result<i3cm_store::order::OrderResult, String> {
        let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": ops})).unwrap();
        self.store.execute_as_carrier(self.tenant, "sx", carrier, &order).await.map_err(|e| {
            eprintln!("as module: {e:?}");
            e.error_id
        })
    }

    /// A mailbox room (kind `sx:mailbox`, made by the module) with its mailbox.
    async fn mailbox(&self, name: &str) -> (Uuid, Uuid) {
        let w = self
            .as_module(vec![
                json!({"op": "create", "ref": "r", "room": self.root.to_string(), "types": {"base:Room": {"name": name, "kind": "sx:mailbox"}}}),
                json!({"op": "create", "ref": "m", "room": "r", "types": {"sx:Mailbox": {"title": format!("box {name}")}}}),
                json!({"op": "link", "reference": "sx:Mailbox.room", "from": "m", "to": "r"}),
            ])
            .await
            .unwrap();
        (w.created["r"], w.created["m"])
    }

    /// A room of kind `kind` made by the module (with `base:Folder` when `folder`).
    async fn kind_room(&self, kind: &str, folder: bool) -> Result<Uuid, String> {
        let mut types = json!({"base:Room": {"name": "x", "kind": kind}});
        if folder {
            types["base:Folder"] = json!({});
        }
        let w = self.as_module(vec![json!({"op": "create", "ref": "r", "room": self.root.to_string(), "types": types})]).await?;
        Ok(w.created["r"])
    }

    async fn group(&self, name: &str, members: &[Uuid]) -> Uuid {
        let g = self.make(self.root, json!({"base:Group": {"name": name}})).await;
        for (i, m) in members.iter().enumerate() {
            let mut o = Order::new();
            let l = format!("k{i}");
            o.create(&l, Some(self.root), json!({"base:GroupMembership": {}}));
            o.link("base:GroupMembership.group", l.as_str(), g);
            o.link("base:GroupMembership.member", l.as_str(), *m);
            self.admin.order(&o).await.unwrap();
        }
        g
    }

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

    async fn seat(&self, c: &Client, room: Uuid, seat: &str, holder: Uuid) -> Result<(), String> {
        let mut o = Order::new();
        o.seat(room, seat, holder);
        c.order(&o).await.map(|_| ()).map_err(|e| {
            eprintln!("seat {seat}: {e:?}");
            err_id(e)
        })
    }

    async fn unseat(&self, c: &Client, room: Uuid, seat: &str, holder: Uuid) -> Result<(), String> {
        let mut o = Order::new();
        o.unseat(room, seat, holder);
        c.order(&o).await.map(|_| ()).map_err(err_id)
    }

    /// An order of raw operations: (status, answer).
    async fn raw(&self, c: &Client, ops: Value) -> (u16, Value) {
        let resp = self
            .http
            .post(format!("{}/v1/orders", self.base))
            .bearer_auth(c.token())
            .header("idempotency-key", Uuid::new_v4().to_string())
            .json(&json!({"ops": ops}))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    /// The ids at end `end` of object `id`, as the admin reads them.
    async fn ends(&self, id: Uuid, end: &str) -> Vec<Uuid> {
        let v = self.get(&self.admin, &format!("/objects/{id}/ends/{end}")).await;
        let mut out: Vec<Uuid> = v.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().parse().unwrap()).collect();
        out.sort();
        out
    }
}

fn seat_of<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["seats"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("no seat {name}: {v}"))
}

fn holder_ids(seat: &Value) -> Vec<Uuid> {
    let mut v: Vec<Uuid> = seat["holders"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap().parse().unwrap()).collect();
    v.sort();
    v
}

/// A module declares room kinds; the catalog check refuses bad ones.
#[test]
fn room_kinds_are_checked_at_load() {
    Model::new(catalog()).unwrap();
    let with = |f: &dyn Fn(&mut Value)| {
        let mut c = kernel_catalog();
        c.types.push(serde_json::from_value(ty("sx:Mailbox", None)).unwrap());
        c.references.push(
            serde_json::from_value(reference("sx:Mailbox.room", ("sx:Mailbox", "room", Some(1)), ("base:Room", "mailboxes"), None))
                .unwrap(),
        );
        let mut m = module();
        // without the types of the locker kind
        m["roomKinds"].as_array_mut().unwrap().retain(|k| k["name"] != "locker");
        f(&mut m);
        c.modules.push(serde_json::from_value(m).unwrap());
        Model::new(c).map(|_| ()).map_err(|e| e.error_id)
    };
    assert_eq!(with(&|_| {}), Ok(()));
    assert_eq!(with(&|m| m["roomKinds"][0]["seats"][0]["fill"] = json!("anyone")), Err("roomKinds.bad_definition".into()));
    assert_eq!(with(&|m| m["roomKinds"][0]["seats"][0]["profiles"] = json!([])), Err("roomKinds.bad_definition".into()));
    assert_eq!(with(&|m| m["roomKinds"][0]["seats"][1]["name"] = json!("owner")), Err("roomKinds.bad_definition".into()));
    assert_eq!(with(&|m| m["roomKinds"][0]["serves"]["via"] = json!("nothing")), Err("roomKinds.bad_definition".into()));
    assert_eq!(with(&|m| m["roomKinds"][0]["seats"][0]["operation"] = json!("missing")), Err("roomKinds.bad_definition".into()));
    assert_eq!(with(&|m| m["roomKinds"][2]["folderOperations"] = json!({"copy": {"op": "x"}})), Err("roomKinds.bad_definition".into()));
    // the profiles of a seat: the module's own, without a fixed room, no data profile
    assert_eq!(with(&|m| m["roomKinds"][0]["seats"][0]["profiles"] = json!(["base:admin"])), Err("seat.foreign_profile".into()));
    assert_eq!(
        with(&|m| m["profiles"][0]["rights"][0]["room"] = json!("home")),
        Err("seat.profile_fixed_room".into()),
        "a right with a room of its own"
    );
    assert_eq!(with(&|m| m["profiles"][0]["assign"] = json!("data")), Err("seat.profile_fixed_room".into()));
    // a hook on seats names a kind that exists and runs after
    assert_eq!(
        with(&|m| {
            m["operations"] = json!([{"name": "x"}]);
            m["hooks"] = json!([{"kind": "sx:nothing", "on": "seat", "phase": "after", "op": "x"}]);
        }),
        Err("seat.unknown".into())
    );
    // @seat: a kind of the module, on the served type, a single reference for one single seat
    let derived = |seat: Value, holder_max: Option<u32>, target: &str| {
        let mut c = catalog();
        c.references.retain(|r| r.name != "sx:Mailbox.owner");
        c.references.push(
            serde_json::from_value(reference("sx:Mailbox.owner", ("sx:Mailbox", "owner", holder_max), (target, "owned"), Some(seat)))
                .unwrap(),
        );
        Model::new(c).map(|_| ()).map_err(|e| e.error_id)
    };
    assert_eq!(derived(json!({"kind": "sx:mailbox", "seats": ["owner"]}), Some(1), "base:Account"), Ok(()));
    assert_eq!(derived(json!({"kind": "sx:nothing", "seats": ["owner"]}), Some(1), "base:Account"), Err("seat.bad_derived".into()));
    assert_eq!(derived(json!({"kind": "sx:mailbox", "seats": ["nobody"]}), Some(1), "base:Account"), Err("seat.bad_derived".into()));
    assert_eq!(derived(json!({"kind": "sx:mailbox", "seats": ["reader"]}), Some(1), "base:Carrier"), Err("seat.bad_derived".into()));
    assert_eq!(derived(json!({"kind": "sx:mailbox", "seats": ["reader"]}), None, "base:Account"), Err("seat.bad_derived".into()));
}

/// A room is given a kind when it is created; the kind is fixed afterwards. The path names the
/// kind of each room; the seats route lists every seat of the kind, empty ones included.
#[tokio::test]
async fn a_room_kind_is_set_at_creation_and_lists_its_seats() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("anna").await;
    let path = env.get(&env.admin, &format!("/rooms/{room}/path")).await;
    let last = path.as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "sx:mailbox");
    assert_eq!(path[0]["kind"], Value::Null, "the root has no kind");
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(v["kind"], "sx:mailbox");
    assert_eq!(v["kindTitle"], "Mailbox");
    assert_eq!(v["module"], "sx");
    assert_eq!(v["serves"][0]["id"], json!(mailbox));
    let names: Vec<&str> = v["seats"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["owner", "reader", "clerk", "porter"]);
    let owner = seat_of(&v, "owner");
    assert_eq!(owner["single"], true);
    assert_eq!(owner["fill"], "grant");
    assert_eq!(owner["holders"], json!([]));
    assert_eq!(owner["profiles"][0]["name"], "sx:owner");
    assert_eq!(owner["profiles"][0]["assign"], "person");
    assert_eq!(owner["_may"]["seat"], true, "the guardian grants memberships");
    assert_eq!(seat_of(&v, "clerk")["_may"]["seat"], false, "filled by operation");
    // a room without a kind has no seats
    let plain = env.make(env.root, json!({"base:Room": {"name": "plain"}})).await;
    let v = env.get(&env.admin, &format!("/rooms/{plain}/seats")).await;
    assert_eq!(v["kind"], Value::Null);
    assert_eq!(v["seats"], json!([]));

    // the kind is fixed: neither changed nor taken away
    let mut o = Order::new();
    o.update(room, json!({"base:Room": {"kind": "sx:binder"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "room.kind_fixed");
    let mut o = Order::new();
    o.update(room, json!({"base:Room": {"kind": ""}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "room.kind_fixed");
    // a room without a kind gets one only in the module's upgrade hook
    let mut o = Order::new();
    o.update(plain, json!({"base:Room": {"kind": "sx:mailbox"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "room.kind_fixed");
    // only the module gives a room a kind; unknown and retired kinds, a folder kind without
    // base:Folder
    let mut o = Order::new();
    o.create("r", Some(env.root), json!({"base:Room": {"name": "x", "kind": "sx:mailbox"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "room.kind_foreign", "not even the guardian");
    let mut o = Order::new();
    o.create("r", Some(env.root), json!({"base:Room": {"name": "x", "kind": "sx:nothing"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "room.kind_unknown");
    assert_eq!(env.kind_room("sx:nothing", false).await, Err("room.kind_unknown".into()));
    assert_eq!(env.kind_room("sx:old", false).await, Err("room.kind_retired".into()));
    assert_eq!(env.kind_room("sx:binder", false).await, Err("room.kind_needs_folder".into()));
    let binder = env.kind_room("sx:binder", true).await.unwrap();
    let f = env.get(&env.admin, &format!("/folders/{binder}")).await;
    assert_eq!(f["kind"], "sx:binder");
    assert_eq!(f["operations"], json!({}));
    // outside a lifecycle hook the module gives no kind to a room it did not create
    assert_eq!(
        env.as_module(vec![json!({"op": "update", "id": plain.to_string(), "types": {"base:Room": {"kind": "sx:mailbox"}}})]).await.err(),
        Some("room.kind_fixed".into())
    );
    // a seat of a room without a kind, or a seat the kind does not declare
    assert_eq!(env.seat(&env.admin, plain, "owner", env.admin_id().await).await, Err("seat.unknown".into()));
    assert_eq!(env.seat(&env.admin, room, "boss", env.admin_id().await).await, Err("seat.unknown".into()));
}

impl Env {
    async fn admin_id(&self) -> Uuid {
        self.admin.me().await.unwrap().id
    }
}

/// Outside a lifecycle hook (`room-kind-later`) the carrier of the kind's module gives a room it
/// created itself, and that has no kind yet, the kind: from its own code, with a version like any
/// update, under the room's protection. The kind stays fixed then; a room someone else created,
/// a retired, unknown or other module's kind (`room.kind_foreign`), and anyone but that carrier
/// are refused.
#[tokio::test]
async fn the_carrier_gives_its_own_room_a_kind_later() {
    let env = env().await;
    let plain = |by: &'static str| {
        let env = &env;
        async move {
            let ops = vec![json!({"op": "create", "ref": "r", "room": env.root.to_string(), "types": {"base:Room": {"name": "later"}}})];
            env.as_carrier(by, ops).await.unwrap().created["r"]
        }
    };
    let set = |room: Uuid, kind: &str| json!({"op": "update", "id": room.to_string(), "types": {"base:Room": {"kind": kind}}});
    // its own room without a kind: the kind, with a version
    let room = plain("sx:desk").await;
    let before = env.admin.versions(room).await.unwrap().len();
    env.as_module(vec![set(room, "sx:mailbox")]).await.unwrap();
    assert_eq!(env.admin.versions(room).await.unwrap().len(), before + 1, "a version");
    let path = env.get(&env.admin, &format!("/rooms/{room}/path")).await;
    assert_eq!(path.as_array().unwrap().last().unwrap()["kind"], "sx:mailbox");
    assert_eq!(env.get(&env.admin, &format!("/rooms/{room}/seats")).await["kind"], "sx:mailbox");
    // set once: fixed as before; naming the kind it has changes nothing
    assert_eq!(env.as_module(vec![set(room, "sx:binder")]).await.err(), Some("room.kind_fixed".into()));
    assert_eq!(env.as_module(vec![set(room, "")]).await.err(), Some("room.kind_fixed".into()));
    env.as_module(vec![set(room, "sx:mailbox")]).await.unwrap();
    assert_eq!(env.admin.versions(room).await.unwrap().len(), before + 1, "no version");
    // a room another carrier of the module created, or a person
    let other = plain("sx:mover").await;
    assert_eq!(env.as_module(vec![set(other, "sx:mailbox")]).await.err(), Some("room.kind_fixed".into()));
    let made = env.make(env.root, json!({"base:Room": {"name": "made"}})).await;
    assert_eq!(env.as_module(vec![set(made, "sx:mailbox")]).await.err(), Some("room.kind_fixed".into()));
    // a retired kind, one nobody declares, one of another module
    let own = plain("sx:desk").await;
    assert_eq!(env.as_module(vec![set(own, "sx:old")]).await.err(), Some("room.kind_retired".into()));
    assert_eq!(env.as_module(vec![set(own, "sx:nothing")]).await.err(), Some("room.kind_unknown".into()));
    assert_eq!(env.as_module(vec![set(own, "sy:tray")]).await.err(), Some("room.kind_foreign".into()), "as in a hook");
    // the carrier of another module on a room it created itself
    let ops = vec![json!({"op": "create", "ref": "r", "room": env.root.to_string(), "types": {"base:Room": {"name": "theirs"}}})];
    let theirs = env.store.execute_as_carrier(env.tenant, "sy", "sy:clerk", &serde_json::from_value(json!({"ops": ops})).unwrap()).await;
    let theirs = theirs.unwrap().created["r"];
    let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": [set(theirs, "sx:mailbox")]})).unwrap();
    let e = env.store.execute_as_carrier(env.tenant, "sy", "sy:clerk", &order).await.unwrap_err();
    assert_eq!(e.error_id, "room.kind_foreign", "{e:?}");
    // the module's own code through the caller's handle (no carrier): as anyone else
    let admin = env.admin_id().await;
    let mut ctx = env.store.ctx(env.tenant, admin).await.unwrap();
    ctx.order.module = Some("sx".into());
    ctx.module_code = Some("sx".into());
    let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": [set(made, "sx:mailbox")]})).unwrap();
    assert_eq!(env.store.execute(&mut ctx, &order).await.unwrap_err().error_id, "room.kind_fixed");
    // anyone but the carrier that created it: another carrier, the guardian
    assert_eq!(env.as_carrier("sx:mover", vec![set(own, "sx:mailbox")]).await.err(), Some("room.kind_fixed".into()));
    let mut o = Order::new();
    o.update(own, json!({"base:Room": {"kind": "sx:mailbox"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "room.kind_fixed", "not even the guardian");
    // a protected room: refused as any write, until the protection is lifted
    let (code, v) = env.call(&env.admin, reqwest::Method::POST, &format!("/rooms/{own}/protect"), None).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(env.as_module(vec![set(own, "sx:mailbox")]).await.err(), Some("room.protected".into()));
    assert_eq!(env.get(&env.admin, &format!("/rooms/{own}/seats")).await["kind"], Value::Null);
    let (code, v) = env.call(&env.admin, reqwest::Method::POST, &format!("/rooms/{own}/unprotect"), None).await;
    assert_eq!(code, 200, "{v}");
    env.as_module(vec![set(own, "sx:mailbox")]).await.unwrap();
    assert_eq!(env.get(&env.admin, &format!("/rooms/{own}/seats")).await["kind"], "sx:mailbox");
    // a kind with `folder`: the room becomes a coincident structure, its coincident child room
    // hangs in it
    let outer = plain("sx:desk").await;
    let w = env
        .as_module(vec![
            json!({"op": "create", "ref": "c", "room": outer.to_string(), "types": {"base:Room": {"name": "inner"}, "base:Folder": {}}}),
        ])
        .await
        .unwrap();
    let inner = w.created["c"];
    assert_eq!(env.get(&env.admin, &format!("/folders/{inner}")).await["parent"], Value::Null, "no folder above yet");
    env.as_module(vec![set(outer, "sx:binder")]).await.unwrap();
    let f = env.get(&env.admin, &format!("/folders/{outer}")).await;
    assert_eq!((&f["kind"], &f["coincident"]), (&json!("sx:binder"), &json!(true)), "{f}");
    let f = env.get(&env.admin, &format!("/folders/{inner}")).await;
    assert_eq!(f["parent"].as_str(), Some(outer.to_string().as_str()), "{f}");
    assert_eq!(env.as_module(vec![set(outer, "sx:mailbox")]).await.err(), Some("room.kind_fixed".into()));
}

/// Seating gives the holder the seat's profiles at the room; a single seat takes one holder;
/// the references derived from the seats follow; `unseat` takes all of it back.
#[tokio::test]
async fn seating_grants_the_profiles_and_derives_the_references() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("bert").await;
    let (anna, anna_c) = env.person("anna", &[]).await;
    let (bert, _) = env.person("bert", &[]).await;
    assert_eq!(err_id(anna_c.get_object(mailbox, None).await.unwrap_err()), "object.not_found");
    // the route
    let (s, v) =
        env.call(&env.admin, reqwest::Method::POST, &format!("/rooms/{room}/seats/owner/holders"), Some(json!({"holder": anna}))).await;
    assert_eq!(s, 200, "{v}");
    // the holder reads the mailbox through the seat's profile at the room
    anna_c.get_object(mailbox, None).await.unwrap();
    assert_eq!(env.ends(mailbox, "owner").await, [anna]);
    assert_eq!(env.ends(mailbox, "readers").await, [anna], "readers derive from reader and owner");
    // seating again changes nothing
    env.seat(&env.admin, room, "owner", anna).await.unwrap();
    // single: a second holder is refused, naming the first
    assert_eq!(env.seat(&env.admin, room, "owner", bert).await, Err("seat.single_taken".into()));
    // unseat and seat in one order hands the seat on
    let mut o = Order::new();
    o.unseat(room, "owner", anna);
    o.seat(room, "owner", bert);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.ends(mailbox, "owner").await, [bert]);
    assert_eq!(err_id(anna_c.get_object(mailbox, None).await.unwrap_err()), "object.not_found", "the rights went with the seat");
    // a group on a single seat is refused; on a seat for several it is fine
    let g = env.group("team", &[anna]).await;
    assert_eq!(env.seat(&env.admin, room, "owner", g).await, Err("seat.holder_invalid".into()));
    env.seat(&env.admin, room, "reader", g).await.unwrap();
    anna_c.get_object(mailbox, None).await.unwrap();
    // a deactivated account takes no seat
    let (carl, _) = env.person("carl", &[]).await;
    let mut o = Order::new();
    o.update(carl, json!({"base:Account": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.seat(room, "reader", carl);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("seat.holder_invalid"), "{e:?}");
    match &e {
        i3cm_client::ClientError::Api { params, .. } => assert_eq!(params["reason"], "deactivated", "{params}"),
        other => panic!("{other:?}"),
    }
    // a seat it already holds stays: seating it again changes nothing
    let (dora, _) = env.person("dora", &[]).await;
    env.seat(&env.admin, room, "reader", dora).await.unwrap();
    let mut o = Order::new();
    o.update(dora, json!({"base:Account": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    env.seat(&env.admin, room, "reader", dora).await.unwrap();
    let mut o = Order::new();
    o.unseat(room, "reader", dora);
    env.admin.order(&o).await.unwrap();
    let mut want = vec![bert, g];
    want.sort();
    assert_eq!(env.ends(mailbox, "readers").await, want);
    // the seats route names the holders
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "owner")), [bert]);
    let h = &seat_of(&v, "owner")["holders"][0];
    assert_eq!(h["type"], "account");
    assert_eq!(h["displayName"].as_str().map(|s| s.contains("bert")), Some(true), "{h}");
    let h = &seat_of(&v, "reader")["holders"][0];
    assert_eq!(h["type"], "group");
    assert!(h.get("title").is_some(), "{h}");
    // unseat by route; a holder not seated
    let (s, v) = env.call(&env.admin, reqwest::Method::DELETE, &format!("/rooms/{room}/seats/reader/holders/{g}"), None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(env.unseat(&env.admin, room, "reader", g).await, Err("seat.not_holder".into()));
    assert_eq!(env.ends(mailbox, "readers").await, [bert]);
    // a frozen mailbox keeps its derived values
    let mut o = Order::new();
    o.freeze(mailbox);
    env.admin.order(&o).await.unwrap();
    env.seat(&env.admin, room, "reader", anna).await.unwrap();
    assert_eq!(env.ends(mailbox, "readers").await, [bert]);
}

/// Who seats: `grant` on memberships at the room and the profiles' rights; a seat filled by
/// operation only by the module's code; every holder leaves a seat filled by grant on its own.
#[tokio::test]
async fn who_may_seat_and_unseat() {
    let env = env().await;
    let (room, _) = env.mailbox("carl").await;
    let (anna, anna_c) = env.person("anna", &[("sx:viewer", room)]).await;
    let (bert, bert_c) = env.person("bert", &[("sx:granter", room), ("sx:viewer", room)]).await;
    env.admin.assign("sx:people", bert).await.unwrap();
    // without grant
    anna_c.get_object(room, None).await.unwrap();
    anna_c.get_object(anna, None).await.unwrap();
    assert_eq!(env.seat(&anna_c, room, "reader", anna).await, Err("rights.denied".into()));
    let v = env.get(&anna_c, &format!("/rooms/{room}/seats")).await;
    assert_eq!(seat_of(&v, "reader")["_may"]["seat"], false);
    // with grant and the rights of the profiles
    env.seat(&bert_c, room, "reader", anna).await.unwrap();
    env.seat(&bert_c, room, "owner", anna).await.unwrap();
    // filled by operation: not by a person, not even the guardian
    assert_eq!(env.seat(&bert_c, room, "clerk", anna).await, Err("seat.operation_only".into()));
    assert_eq!(env.seat(&env.admin, room, "clerk", anna).await, Err("seat.operation_only".into()));
    // the module's code as its carrier fills it, and takes its own assignments back
    env.as_module(vec![json!({"op": "seat", "room": room.to_string(), "seat": "clerk", "holder": anna.to_string()})]).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "clerk")), [anna]);
    env.as_module(vec![json!({"op": "unseat", "room": room.to_string(), "seat": "owner", "holder": anna.to_string()})]).await.unwrap();
    // the holder leaves on its own; the seats route offers it
    let v = env.get(&anna_c, &format!("/rooms/{room}/seats")).await;
    let me = &seat_of(&v, "reader")["holders"][0];
    assert_eq!(me["me"], true);
    assert_eq!(me["_may"]["unseat"], true);
    env.unseat(&anna_c, room, "reader", anna).await.unwrap();
    // but takes nobody else off
    env.seat(&bert_c, room, "reader", bert).await.unwrap();
    assert_eq!(env.unseat(&anna_c, room, "reader", bert).await, Err("object.not_found".into()), "a holder anna does not read");
    env.admin.assign("sx:people", anna).await.unwrap();
    assert_eq!(env.unseat(&anna_c, room, "reader", bert).await, Err("rights.denied".into()));
}

/// Seat groups, their assignments and memberships are the kernel's: no one writes them directly,
/// no one names a group like one, and a seat group holds no other seat.
#[tokio::test]
async fn seat_groups_are_the_kernels() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("dora").await;
    let (anna, _) = env.person("anna", &[]).await;
    env.seat(&env.admin, room, "reader", anna).await.unwrap();
    let groups = env.admin.list("base:Group", &i3cm_client::ListQuery::default()).await.unwrap();
    let seat_group = groups.iter().find(|g| g.display_name.contains("seat:") || g.display_name.contains("Reader")).map(|g| g.id);
    let all: Vec<Uuid> = groups.iter().map(|g| g.id).collect();
    let without = env.admin.list("base:Group", &i3cm_client::ListQuery { seats: Some(false), ..Default::default() }).await.unwrap();
    let without: Vec<Uuid> = without.iter().map(|g| g.id).collect();
    assert_eq!(all.len(), without.len() + 1, "seats=false leaves the seat group out");
    let sg = *all.iter().find(|g| !without.contains(g)).unwrap();
    if let Some(s) = seat_group {
        assert_eq!(s, sg);
    }
    // no direct write
    let mut o = Order::new();
    o.delete(sg);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    let mut o = Order::new();
    o.update(sg, json!({"base:Group": {"name": "mine"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    let (bert, _) = env.person("bert", &[]).await;
    let mut o = Order::new();
    o.create("k", Some(env.root), json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "k", sg);
    o.link("base:GroupMembership.member", "k", bert);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    // a seat group is no member and no holder elsewhere
    let other = env.group("other", &[]).await;
    let mut o = Order::new();
    o.create("k", Some(env.root), json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "k", other);
    o.link("base:GroupMembership.member", "k", sg);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.holder_invalid");
    assert_eq!(env.seat(&env.admin, room, "owner", sg).await, Err("seat.holder_invalid".into()));
    // the names and the mark of seat groups
    let mut o = Order::new();
    o.create("g", Some(env.root), json!({"base:Group": {"name": "seat:fake"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "group.name_reserved");
    let mut o = Order::new();
    o.create("g", Some(env.root), json!({"base:Group": {"name": "fake", "seat": "sx:mailbox/owner"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    // a reference derived from seats is the kernel's
    let mut o = Order::new();
    o.link("sx:Mailbox.readers", mailbox, bert);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "attribute.derived");
    // GET /v1/types names what a reference derives from
    let t = env.get(&env.admin, "/types/sx:Mailbox").await;
    let r = t["references"].as_array().unwrap().iter().find(|r| r["name"] == "sx:Mailbox.owner").unwrap();
    assert_eq!(r["derived"]["seat"], "sx:mailbox/owner");
    let r = t["references"].as_array().unwrap().iter().find(|r| r["name"] == "sx:Mailbox.readers").unwrap();
    assert_eq!(r["derived"]["seat"], json!(["sx:mailbox/reader", "sx:mailbox/owner"]));
}

/// The seats a carrier holds: itself or through its groups.
#[tokio::test]
async fn the_seats_a_carrier_holds() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("emil").await;
    let (anna, anna_c) = env.person("anna", &[]).await;
    let (bert, bert_c) = env.person("bert", &[]).await;
    let g = env.group("team", &[bert]).await;
    env.seat(&env.admin, room, "owner", anna).await.unwrap();
    env.seat(&env.admin, room, "reader", g).await.unwrap();
    let v = env.get(&anna_c, "/me/seats").await;
    let s = &v["seats"][0];
    assert_eq!(s["room"], json!(room));
    assert_eq!(s["seat"], "owner");
    assert_eq!(s["seatTitle"], "Owner");
    assert_eq!(s["kind"], "sx:mailbox");
    assert_eq!(s["module"], "sx");
    assert_eq!(s["holder"], json!(anna));
    assert_eq!(s["_may"]["unseat"], true);
    assert_eq!(s["serves"][0]["id"], json!(mailbox));
    assert!(s.get("via").is_none());
    let v = env.get(&bert_c, "/me/seats").await;
    let s = &v["seats"][0];
    assert_eq!(s["seat"], "reader");
    assert_eq!(s["via"]["id"], json!(g));
    assert_eq!(s["_may"]["unseat"], false, "a seat held through a group is left with the group");
    let v = env.get(&env.admin, &format!("/carriers/{bert}/seats")).await;
    assert_eq!(v["seats"].as_array().unwrap().len(), 1);
    let v = env.get(&env.admin, &format!("/carriers/{g}/seats")).await;
    assert_eq!(v["seats"][0]["seat"], "reader");
    // a caller who reads neither the carrier nor the room learns nothing
    let (_, stranger) = env.person("stranger", &[]).await;
    let (s, _) = env.call(&stranger, reqwest::Method::GET, &format!("/carriers/{anna}/seats"), None).await;
    assert_eq!(s, 404);
    let (s, _) = env.call(&stranger, reqwest::Method::GET, &format!("/rooms/{room}/seats"), None).await;
    assert_eq!(s, 404);
}

/// Deleting a holder takes it off its seats; the derived references follow.
#[tokio::test]
async fn deleting_a_holder_ends_its_seats() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("fred").await;
    let g = env.group("team", &[]).await;
    env.seat(&env.admin, room, "reader", g).await.unwrap();
    assert_eq!(env.ends(mailbox, "readers").await, [g]);
    let mut o = Order::new();
    o.delete(g);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.ends(mailbox, "readers").await, Vec::<Uuid>::new());
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(seat_of(&v, "reader")["holders"], json!([]));
}

/// Deleting a room ends its seats with it, as the kernel: a module's carrier with the right to
/// delete rooms and no `grant` deletes a room with an occupied single seat and a seat held by a
/// group (as a mail module deletes the room of a deleted mailbox); the seat groups, their
/// memberships and assignments are gone. Other groups in a room keep their checks.
#[tokio::test]
async fn deleting_a_room_ends_its_seats_as_the_kernel() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("gina").await;
    let (anna, anna_c) = env.person("anna", &[]).await;
    let g = env.group("team", &[]).await;
    env.seat(&env.admin, room, "owner", anna).await.unwrap();
    env.seat(&env.admin, room, "reader", g).await.unwrap();
    let all = i3cm_client::ListQuery::default();
    let before = env.admin.list("base:Group", &all).await.unwrap().len();
    // the mailbox goes first, then its room
    let mut o = Order::new();
    o.delete(mailbox);
    env.admin.order(&o).await.unwrap();
    env.as_carrier("sx:janitor", vec![json!({"op": "delete", "id": room.to_string()})]).await.unwrap();
    assert_eq!(env.admin.list("base:Group", &all).await.unwrap().len(), before - 2, "both seat groups went with the room");
    assert_eq!(env.get(&anna_c, "/me/seats").await["seats"], json!([]));
    assert_eq!(env.get(&env.admin, &format!("/carriers/{g}/seats")).await["seats"], json!([]));
    // a plain group in a room still needs grant to end with it
    let other = env.make(env.root, json!({"base:Room": {"name": "other"}})).await;
    env.make(other, json!({"base:Group": {"name": "plain"}})).await;
    assert_eq!(
        env.as_carrier("sx:janitor", vec![json!({"op": "delete", "id": other.to_string()})]).await.err(),
        Some("rights.denied".into())
    );
}

/// No one makes a group a seat group by attaching `base:Group`: neither with the mark nor with a
/// seat group's name, also not after detaching it in the same order; a seat group's type is not
/// detached and a seat group is not cloned.
#[tokio::test]
async fn seat_groups_are_not_forged_by_attach_or_clone() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("hans").await;
    let (anna, _) = env.person("anna", &[]).await;
    env.seat(&env.admin, room, "reader", anna).await.unwrap();
    let name = format!("seat:{room}:reader");
    // a mailbox that becomes a group
    let mut o = Order::new();
    o.attach(mailbox, "base:Group", json!({"name": "x", "seat": "sx:mailbox/reader"}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    let mut o = Order::new();
    o.attach(mailbox, "base:Group", json!({"name": name}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "group.name_reserved");
    // a group detached and attached again in one order
    let g = env.make(room, json!({"base:Group": {"name": "g"}, "sx:Mailbox": {"title": "both"}})).await;
    let mut o = Order::new();
    o.detach(g, "base:Group");
    o.attach(g, "base:Group", json!({"name": name, "seat": "sx:mailbox/reader"}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    // the seat group itself
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "reader")), [anna]);
    let groups = env.admin.list("base:Group", &i3cm_client::ListQuery::default()).await.unwrap();
    let plain = env.admin.list("base:Group", &i3cm_client::ListQuery { seats: Some(false), ..Default::default() }).await.unwrap();
    let sg = groups.iter().map(|g| g.id).find(|id| !plain.iter().any(|p| p.id == *id)).unwrap();
    let mut o = Order::new();
    o.detach(sg, "base:Group");
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    let mut o = Order::new();
    o.clone_object("c", sg, Some(env.root));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "object.no_clone");
    // no group is cloned, so a clone of a plain group does not take a seat group's name either
    let plain_g = env.group("plain", &[]).await;
    let (s, v) = env
        .raw(&env.admin, json!([{"op": "clone", "ref": "c", "id": plain_g, "room": env.root, "types": {"base:Group": {"name": name}}}]))
        .await;
    assert_eq!((s, v["error_id"].as_str()), (409, Some("object.no_clone")), "{v}");
    // the seat still has its holder, and only the kernel's group counts
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "reader")), [anna]);
}

/// The kind a room has is no write: a reader may name it in an update (nothing changes, no
/// version), as an update with no values at all; with anything else the update needs `write` as
/// always.
#[tokio::test]
async fn naming_the_kind_a_room_has_writes_nothing() {
    let env = env().await;
    let (room, _) = env.mailbox("ida").await;
    let (_, anna_c) = env.person("anna", &[("sx:viewer", room)]).await;
    let before = env.admin.versions(room).await.unwrap().len();
    let mut o = Order::new();
    o.update(room, json!({"base:Room": {"kind": "sx:mailbox"}}));
    anna_c.order(&o).await.unwrap();
    assert_eq!(env.admin.versions(room).await.unwrap().len(), before, "no version");
    // nor does an update left with no value: the kind next to an empty type, an empty type, none
    for types in [json!({"base:Room": {"kind": "sx:mailbox"}, "base:Folder": {}}), json!({"base:Room": {}}), json!({})] {
        let mut o = Order::new();
        o.update(room, types.clone());
        anna_c.order(&o).await.unwrap_or_else(|e| panic!("{types}: {e:?}"));
        assert_eq!(env.admin.versions(room).await.unwrap().len(), before, "no version for {types}");
    }
    let mut o = Order::new();
    o.update(room, json!({"base:Room": {"kind": "sx:mailbox", "name": "renamed"}}));
    assert_eq!(err_id(anna_c.order(&o).await.unwrap_err()), "rights.denied");
    let mut o = Order::new();
    o.update(room, json!({"base:Room": {"kind": "sx:binder"}}));
    assert_eq!(err_id(anna_c.order(&o).await.unwrap_err()), "room.kind_fixed");
    // a room without a kind: no kind is no change either
    let plain = env.make(env.root, json!({"base:Room": {"name": "plain"}})).await;
    let (_, bert_c) = env.person("bert", &[("sx:viewer", plain)]).await;
    let before = env.admin.versions(plain).await.unwrap().len();
    let mut o = Order::new();
    o.update(plain, json!({"base:Room": {"kind": null}}));
    bert_c.order(&o).await.unwrap();
    assert_eq!(env.admin.versions(plain).await.unwrap().len(), before, "no version");
    // the guardian renames a room and names its kind in one update
    let before = env.admin.versions(room).await.unwrap().len();
    let mut o = Order::new();
    o.update(room, json!({"base:Room": {"kind": "sx:mailbox", "name": "renamed"}}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.versions(room).await.unwrap().len(), before + 1);
}

/// The derived references follow the served object: one linked to a seated room later gets the
/// holders, one let go of it loses them, one moved to another room gets that room's, and a clone
/// gets them from its room.
#[tokio::test]
async fn derived_references_follow_the_served_object() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("jan").await;
    let (room2, _) = env.mailbox("kai").await;
    let (anna, _) = env.person("anna", &[]).await;
    let (bert, _) = env.person("bert", &[]).await;
    env.seat(&env.admin, room, "owner", anna).await.unwrap();
    env.seat(&env.admin, room2, "owner", bert).await.unwrap();
    // created and linked after the seating
    let mut o = Order::new();
    o.create("m", Some(room), json!({"sx:Mailbox": {"title": "second"}}));
    o.link("sx:Mailbox.room", "m", room);
    let m2 = env.admin.order(&o).await.unwrap().created["m"];
    assert_eq!(env.ends(m2, "owner").await, [anna]);
    assert_eq!(env.ends(m2, "readers").await, [anna]);
    // moved to the other room in one order
    let (s, v) = env
        .raw(
            &env.admin,
            json!([{"op": "unlink", "id": m2, "end": "room"}, {"op": "link", "reference": "sx:Mailbox.room", "from": m2, "to": room2}]),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(env.ends(m2, "owner").await, [bert]);
    // let go of its room
    let (s, v) = env.raw(&env.admin, json!([{"op": "unlink", "id": m2, "end": "room"}])).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(env.ends(m2, "owner").await, Vec::<Uuid>::new());
    assert_eq!(env.ends(m2, "readers").await, Vec::<Uuid>::new());
    // a clone of a served object lies at the same room and gets its holders from there
    let mut o = Order::new();
    o.clone_object("c", mailbox, Some(room));
    let c = env.admin.order(&o).await.unwrap().created["c"];
    assert_eq!(env.ends(c, "owner").await, [anna]);
    assert_eq!(env.ends(mailbox, "owner").await, [anna]);
    // seating afterwards reaches the clone as well
    let mut o = Order::new();
    o.unseat(room, "owner", anna);
    o.seat(room, "owner", bert);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.ends(c, "owner").await, [bert]);
    assert_eq!(env.ends(mailbox, "owner").await, [bert]);
}

/// `fill: "operation"` governs seating only: the granter, the holder itself and the module's
/// carrier take a holder off such a seat; the seats routes offer it.
#[tokio::test]
async fn an_operation_seat_is_left_as_any_other() {
    let env = env().await;
    let (room, _) = env.mailbox("lea").await;
    let (anna, anna_c) = env.person("anna", &[("sx:viewer", room)]).await;
    let (bert, bert_c) = env.person("bert", &[("sx:granter", room), ("sx:viewer", room)]).await;
    env.admin.assign("sx:people", bert).await.unwrap();
    let clerk_op = json!({"op": "seat", "room": room.to_string(), "seat": "clerk", "holder": anna.to_string()});
    env.as_module(vec![clerk_op.clone()]).await.unwrap();
    // the granter: may not seat, may unseat
    let v = env.get(&bert_c, &format!("/rooms/{room}/seats")).await;
    let clerk = seat_of(&v, "clerk");
    assert_eq!(clerk["_may"]["seat"], false);
    assert_eq!(clerk["_may"]["unseat"], true);
    assert_eq!(env.seat(&bert_c, room, "clerk", anna).await, Err("seat.operation_only".into()));
    env.unseat(&bert_c, room, "clerk", anna).await.unwrap();
    // the holder itself
    env.as_module(vec![clerk_op.clone()]).await.unwrap();
    let v = env.get(&anna_c, &format!("/rooms/{room}/seats")).await;
    let clerk = seat_of(&v, "clerk");
    assert_eq!(clerk["_may"]["unseat"], false, "anna grants nothing");
    assert_eq!(clerk["holders"][0]["_may"]["unseat"], true, "but leaves on her own");
    let v = env.get(&anna_c, "/me/seats").await;
    assert_eq!(v["seats"][0]["seat"], "clerk");
    assert_eq!(v["seats"][0]["_may"]["unseat"], true);
    env.unseat(&anna_c, room, "clerk", anna).await.unwrap();
    // the module's carrier
    env.as_module(vec![clerk_op.clone()]).await.unwrap();
    env.as_module(vec![json!({"op": "unseat", "room": room.to_string(), "seat": "clerk", "holder": anna.to_string()})]).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(seat_of(&v, "clerk")["holders"], json!([]));
}

/// A holder leaves its seat on its own (the seat `porter` reads nothing of the room; holding a
/// seat at a room makes the room itself readable, a block included, so a holder always reads
/// the room it leaves). At a room it cannot read the operation does not tell a seat it does not
/// hold from an unknown room.
#[tokio::test]
async fn a_holder_leaves_its_seat_and_learns_nothing_of_other_rooms() {
    let env = env().await;
    let (room, _) = env.mailbox("mia").await;
    let (other, _) = env.mailbox("nils").await;
    let (anna, anna_c) = env.person("anna", &[]).await;
    env.seat(&env.admin, room, "porter", anna).await.unwrap();
    let v = env.get(&anna_c, "/me/seats").await;
    assert_eq!(v["seats"][0]["seat"], "porter", "{v}");
    assert_eq!(v["seats"][0]["_may"]["unseat"], true);
    // a room she does not read: no seat, an unknown seat, an unknown room all look the same
    let (s, _) = env.call(&anna_c, reqwest::Method::GET, &format!("/rooms/{other}/seats"), None).await;
    assert_eq!(s, 404);
    assert_eq!(env.unseat(&anna_c, other, "owner", anna).await, Err("object.not_found".into()));
    assert_eq!(env.unseat(&anna_c, other, "boss", anna).await, Err("object.not_found".into()));
    assert_eq!(env.unseat(&anna_c, Uuid::new_v4(), "owner", anna).await, Err("object.not_found".into()));
    // a block on rooms does not hide the room she holds the seat at; she leaves it, and then the
    // room is unknown to her
    env.admin.assign_in("sx:blind", anna, env.root).await.unwrap();
    env.get(&anna_c, &format!("/rooms/{room}/seats")).await;
    env.unseat(&anna_c, room, "porter", anna).await.unwrap();
    assert_eq!(env.get(&anna_c, "/me/seats").await["seats"], json!([]));
    assert_eq!(env.unseat(&anna_c, room, "porter", anna).await, Err("object.not_found".into()));
}

/// The seats of a carrier name the group it holds a seat through only to a caller who reads the
/// group (with its title); the holder itself sees its own group in its list.
#[tokio::test]
async fn the_group_a_seat_is_held_through_shows_to_its_readers() {
    let env = env().await;
    let (room, _) = env.mailbox("olga").await;
    let (bert, bert_c) = env.person("bert", &[]).await;
    let g = env.group("team", &[bert]).await;
    env.seat(&env.admin, room, "reader", g).await.unwrap();
    // reads bert and the room, not the group (it lies in the root)
    let (_, carl_c) = env.person("carl", &[("sx:viewer", room)]).await;
    let carl = carl_c.me().await.unwrap().id;
    env.admin.assign("sx:accounts", carl).await.unwrap();
    let v = env.get(&carl_c, &format!("/carriers/{bert}/seats")).await;
    assert_eq!(v["seats"][0]["seat"], "reader", "{v}");
    assert!(v["seats"][0].get("via").is_none(), "{v}");
    // who reads the group sees it with its title
    let v = env.get(&env.admin, &format!("/carriers/{bert}/seats")).await;
    assert_eq!(v["seats"][0]["via"]["id"], json!(g));
    assert!(v["seats"][0]["via"]["title"].is_string(), "{v}");
    // bert's own list names his group
    let v = env.get(&bert_c, "/me/seats").await;
    assert_eq!(v["seats"][0]["via"]["id"], json!(g));
}

/// Deleting a holder takes it off its seats without `grant` at the seat's room, and a frozen
/// served object, which keeps its derived reference to the holder, does not stand in the way.
#[tokio::test]
async fn deleting_a_holder_needs_no_grant_at_its_seats() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("paul").await;
    let (_, remover) = env.person("remover", &[]).await;
    let rid = remover.me().await.unwrap().id;
    env.admin.assign("sx:remover", rid).await.unwrap();
    let g = env.group("team", &[]).await;
    env.seat(&env.admin, room, "reader", g).await.unwrap();
    assert_eq!(env.ends(mailbox, "readers").await, [g]);
    // grant on groups in the root, none on memberships at the mailbox room
    let mut o = Order::new();
    o.delete(g);
    remover.order(&o).await.unwrap();
    assert_eq!(env.ends(mailbox, "readers").await, Vec::<Uuid>::new());
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(seat_of(&v, "reader")["holders"], json!([]));
    // a frozen mailbox keeps its reference to the holder; the holder is deleted all the same
    let g2 = env.group("team2", &[]).await;
    env.seat(&env.admin, room, "reader", g2).await.unwrap();
    assert_eq!(env.ends(mailbox, "readers").await, [g2]);
    let mut o = Order::new();
    o.freeze(mailbox);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.delete(g2);
    remover.order(&o).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(seat_of(&v, "reader")["holders"], json!([]));
    assert_eq!(frozen_readers(&env, mailbox).await, [g2], "the frozen mailbox still holds the deleted holder");
}

/// The live targets of `sx:Mailbox.readers` at `mailbox`, read in the database (a deleted target
/// is not listed by the routes).
async fn frozen_readers(env: &Env, mailbox: Uuid) -> Vec<Uuid> {
    let c = sql().await;
    let m = i3cm_core::Model::new(catalog()).unwrap();
    let tb = i3cm_store::schema::ref_table(m.ref_def("sx:Mailbox.readers").unwrap());
    c.query(&format!("SELECT b_id FROM {tb} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL ORDER BY 1"), &[&env.tenant, &mailbox])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

async fn sql() -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c
}

/// The seat lock of a room (see the order's `lock_seats`) as another transaction takes it.
async fn hold_seat_lock(c: &mut tokio_postgres::Client, tenant: Uuid, room: Uuid) -> tokio_postgres::Transaction<'_> {
    let tx = c.transaction().await.unwrap();
    tx.execute(
        "SELECT pg_advisory_xact_lock(hashtextextended('i3cm-seats:' || ($1::uuid)::text || ':' || ($2::uuid)::text, 0))",
        &[&tenant, &room],
    )
    .await
    .unwrap();
    tx
}

/// Seating at a room and writing the derived references of an object linked to it wait for each
/// other (the room's seat lock): an order that links a mailbox to a room while another seats
/// there sees the holder the other one seated, and the other way round.
#[tokio::test]
async fn seating_and_linking_at_a_room_wait_for_each_other() {
    let env = env().await;
    let (room, _) = env.mailbox("quirin").await;
    let (anna, _) = env.person("anna", &[]).await;
    let mut c = sql().await;
    // seating waits while another transaction holds the room
    let tx = hold_seat_lock(&mut c, env.tenant, room).await;
    let admin = env.admin.clone();
    let seat = tokio::spawn(async move {
        let mut o = Order::new();
        o.seat(room, "owner", anna);
        admin.order(&o).await.map(|_| ()).map_err(err_id)
    });
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert!(!seat.is_finished(), "seating waits for the seat lock");
    tx.rollback().await.unwrap();
    seat.await.unwrap().unwrap();
    // so does linking a served object to the room, and then it sees the holder
    let tx = hold_seat_lock(&mut c, env.tenant, room).await;
    let admin = env.admin.clone();
    let link = tokio::spawn(async move {
        let mut o = Order::new();
        o.create("m", Some(room), json!({"sx:Mailbox": {"title": "late"}}));
        o.link("sx:Mailbox.room", "m", room);
        admin.order(&o).await.map(|r| r.created["m"]).map_err(err_id)
    });
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert!(!link.is_finished(), "writing derived references waits for the seat lock");
    tx.rollback().await.unwrap();
    let m = link.await.unwrap().unwrap();
    assert_eq!(env.ends(m, "owner").await, [anna]);
    // the real race: seating and linking at the same time, many times; every mailbox ends with
    // the holder
    let (bert, _) = env.person("bert", &[]).await;
    for i in 0..6 {
        let (r, _) = env.mailbox(&format!("race{i}")).await;
        let (a, b) = (env.admin.clone(), env.admin.clone());
        let seat = tokio::spawn(async move {
            let mut o = Order::new();
            o.seat(r, "reader", bert);
            a.order(&o).await.map(|_| ()).map_err(err_id)
        });
        let link = tokio::spawn(async move {
            let mut o = Order::new();
            o.create("m", Some(r), json!({"sx:Mailbox": {"title": "racing"}}));
            o.link("sx:Mailbox.room", "m", r);
            b.order(&o).await.map(|r| r.created["m"]).map_err(err_id)
        });
        seat.await.unwrap().unwrap();
        let m = link.await.unwrap().unwrap();
        assert_eq!(env.ends(m, "readers").await, [bert], "round {i}");
    }
}

/// A lock of someone else on an object a room serves stops a seating at the room only where a
/// derived reference of the object changes; to a caller who does not read the object the
/// refusal names neither the object nor the lock's holder.
#[tokio::test]
async fn a_lock_on_a_served_object_stops_only_a_change_of_it() {
    let env = env().await;
    let (room, _) = env.mailbox("rosa").await;
    // a mailbox the room serves that lies elsewhere
    let vault = env.make(env.root, json!({"base:Room": {"name": "vault"}})).await;
    let hidden = env.make(vault, json!({"sx:Mailbox": {"title": "hidden"}})).await;
    let mut o = Order::new();
    o.link("sx:Mailbox.room", hidden, room);
    env.admin.order(&o).await.unwrap();
    let (anna, _) = env.person("anna", &[]).await;
    let (bert, bert_c) = env.person("bert", &[("sx:granter", room), ("sx:viewer", room)]).await;
    env.admin.assign("sx:people", bert).await.unwrap();
    assert_eq!(err_id(bert_c.get_object(hidden, None).await.unwrap_err()), "object.not_found");
    let lock: Value = env.admin.post_value("/locks", &json!({"objects": [hidden], "ttl": 60})).await.unwrap();
    let lock = lock["lock"].as_str().unwrap().to_string();
    // the porter derives nothing: seating and unseating pass
    env.seat(&bert_c, room, "porter", anna).await.unwrap();
    env.unseat(&bert_c, room, "porter", anna).await.unwrap();
    // a reader changes the hidden mailbox: refused, naming nothing of it
    let admin = env.admin_id().await;
    let seat_reader = json!([{"op": "seat", "room": room, "seat": "reader", "holder": anna}]);
    let (s, v) = env.raw(&bert_c, seat_reader.clone()).await;
    assert_eq!((s, v["error_id"].as_str()), (409, Some("lock.held")), "{v}");
    let text = v.to_string();
    assert!(!text.contains(&hidden.to_string()) && !text.contains(&admin.to_string()), "{v}");
    // who reads it learns which object it is and who holds the lock
    let (s, v) = env.raw(&env.admin, seat_reader.clone()).await;
    assert_eq!((s, v["error_id"].as_str()), (409, Some("lock.held")), "{v}");
    assert!(v.to_string().contains(&hidden.to_string()), "{v}");
    // the lock released, the seating goes through
    let (s, v) = env.call(&env.admin, reqwest::Method::DELETE, &format!("/locks/{lock}"), None).await;
    assert!(s < 300, "{v}");
    let (s, v) = env.raw(&bert_c, seat_reader).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(env.ends(hidden, "readers").await, [anna]);
}

/// An object linked to a seated room that gets the served type later (attach) gets the
/// references derived from the room's seats.
#[tokio::test]
async fn attaching_the_served_type_derives_the_references() {
    let env = env().await;
    let room = env.kind_room("sx:locker", false).await.unwrap();
    let (anna, _) = env.person("anna", &[]).await;
    env.seat(&env.admin, room, "keeper", anna).await.unwrap();
    let p = env.make(room, json!({"sx:Parcel": {"title": "parcel"}})).await;
    let mut o = Order::new();
    o.link("sx:Parcel.room", p, room);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.attach(p, "sx:Locker", json!({}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.ends(p, "keepers").await, [anna]);
}

/// The kind's module, running as its carrier, may seat on a seat filled by operation (`_may`).
#[tokio::test]
async fn the_modules_carrier_may_fill_an_operation_seat() {
    let env = env().await;
    let (room, _) = env.mailbox("sven").await;
    let a = env.store.module_carrier(env.tenant, "sx", "sx:desk").await.unwrap();
    let mut ctx = env.store.ctx(env.tenant, a).await.unwrap();
    ctx.module_code = Some("sx".into());
    let v = env.store.room_seats(&ctx, room, "en").await.unwrap();
    assert_eq!(seat_of(&v, "clerk")["_may"]["seat"], true, "{v}");
    // the same carrier without the module's code running: not
    ctx.module_code = None;
    let v = env.store.room_seats(&ctx, room, "en").await.unwrap();
    assert_eq!(seat_of(&v, "clerk")["_may"]["seat"], false, "{v}");
}

impl Env {
    /// Group `name` lying in room `room` with `members`, holding `profiles` at their rooms.
    async fn group_in(&self, room: Uuid, name: &str, members: &[Uuid], profiles: &[(&str, Uuid)]) -> (Uuid, Vec<Uuid>) {
        let g = self.make(room, json!({"base:Group": {"name": name}})).await;
        for (i, m) in members.iter().enumerate() {
            let mut o = Order::new();
            let l = format!("k{i}");
            o.create(&l, Some(room), json!({"base:GroupMembership": {}}));
            o.link("base:GroupMembership.group", l.as_str(), g);
            o.link("base:GroupMembership.member", l.as_str(), *m);
            self.admin.order(&o).await.unwrap();
        }
        let mut asg = vec![];
        for (p, r) in profiles {
            asg.push(self.admin.assign_in(p, g, *r).await.unwrap());
        }
        (g, asg)
    }

    /// An order as code of module `sx` running as its carrier `sx:mover`, with the error itself.
    async fn as_mover(&self, ops: Vec<Value>) -> Result<i3cm_store::order::OrderResult, i3cm_core::BaseError> {
        let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": ops})).unwrap();
        self.store.execute_as_carrier(self.tenant, "sx", "sx:mover", &order).await
    }

    /// The same as the carrier `sx:steward` (grant at the root, reads groups, no accounts).
    async fn as_steward(&self, ops: Vec<Value>) -> Result<i3cm_store::order::OrderResult, i3cm_core::BaseError> {
        let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": ops})).unwrap();
        self.store.execute_as_carrier(self.tenant, "sx", "sx:steward", &order).await
    }
}

fn adopt(room: Uuid, seat: &str, group: Uuid) -> Value {
    json!({"op": "adopt", "room": room.to_string(), "seat": seat, "group": group.to_string()})
}

/// `adopt` keeps a deactivated member of the group it adopts, and seating that member again
/// afterwards changes nothing.
#[tokio::test]
async fn adopt_keeps_deactivated_members() {
    let env = env().await;
    let (room, _) = env.mailbox("eve").await;
    let (anna, _) = env.person("anna", &[]).await;
    let (bert, _) = env.person("bert", &[]).await;
    let (g, _) = env.group_in(room, "readers of eve", &[anna, bert], &[("sx:reader", room)]).await;
    let mut o = Order::new();
    o.update(bert, json!({"base:Account": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    env.as_mover(vec![adopt(room, "reader", g)]).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    let mut both = vec![anna, bert];
    both.sort();
    assert_eq!(holder_ids(seat_of(&v, "reader")), both);
    env.seat(&env.admin, room, "reader", bert).await.unwrap();
}

/// `adopt`: a group whose assignments are exactly a seat's profiles at the room becomes that
/// seat's group, renamed and marked by the kernel; its members hold the seat with the rights they
/// had, the seat hook hears each of them (`add`), the derived references follow, and from then on
/// the seat is the kernel's like any other.
#[tokio::test]
async fn adopt_turns_a_group_into_a_seat() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("ada").await;
    let (anna, anna_c) = env.person("anna", &[]).await;
    let (bert, bert_c) = env.person("bert", &[]).await;
    let (carl, carl_c) = env.person("carl", &[]).await;
    let (g, asg) = env.group_in(room, "readers of ada", &[anna, bert], &[("sx:reader", room)]).await;
    anna_c.get_object(mailbox, None).await.unwrap();
    bert_c.get_object(mailbox, None).await.unwrap();
    // in a session: the seat changes the hooks would hear
    let a = env.store.module_carrier(env.tenant, "sx", "sx:mover").await.unwrap();
    let mut ctx = env.store.ctx(env.tenant, a).await.unwrap();
    ctx.order.module = Some("sx".into());
    ctx.module_code = Some("sx".into());
    let mut s = env.store.begin(&ctx, &i3cm_store::session::Audit::default()).await.unwrap();
    let op: i3cm_store::order::Op = serde_json::from_value(adopt(room, "reader", g)).unwrap();
    s.apply(&env.store, &mut ctx, &op).await.unwrap();
    let mut heard: Vec<(Uuid, bool, String)> = s.take_seat_changes().into_iter().map(|c| (c.holder, c.add, c.seat)).collect();
    heard.sort();
    let mut want = vec![(anna, true, "reader".to_string()), (bert, true, "reader".to_string())];
    want.sort();
    assert_eq!(heard, want, "the seat hook hears each member once, add");
    s.finish(&env.store, &mut ctx, true).await.unwrap();
    // the seat lists the members; the group is renamed, its assignment's origin the seat's
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    let mut both = vec![anna, bert];
    both.sort();
    assert_eq!(holder_ids(seat_of(&v, "reader")), both);
    let gv = env.get(&env.admin, &format!("/objects/{g}")).await;
    assert!(gv.to_string().contains(&format!("seat:{room}:reader")), "{gv}");
    let list = env.get(&env.admin, &format!("/assignments?carrier={g}")).await;
    let list = list.as_array().cloned().unwrap_or_else(|| list["items"].as_array().cloned().unwrap_or_default());
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["id"].as_str(), Some(asg[0].to_string().as_str()), "the same assignment: no gap");
    assert_eq!(list[0]["origin"], "seat:sx:mailbox/reader", "{list:?}");
    // the rights stay: no more, no less
    anna_c.get_object(mailbox, None).await.unwrap();
    bert_c.get_object(mailbox, None).await.unwrap();
    assert_eq!(err_id(carl_c.get_object(mailbox, None).await.unwrap_err()), "object.not_found");
    assert_eq!(env.ends(mailbox, "readers").await, both, "derived references written");
    // from now on the seat is the kernel's: seating goes into the same group, direct writes are refused
    env.seat(&env.admin, room, "reader", carl).await.unwrap();
    carl_c.get_object(mailbox, None).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "reader")).len(), 3, "{v}");
    env.unseat(&env.admin, room, "reader", anna).await.unwrap();
    assert_eq!(err_id(anna_c.get_object(mailbox, None).await.unwrap_err()), "object.not_found");
    let mut o = Order::new();
    o.update(g, json!({"base:Group": {"name": "again"}}));
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.kernel_only");
    // a second group for the same seat: the seat has its group already
    let (h, _) = env.group_in(room, "more readers", &[anna], &[("sx:reader", room)]).await;
    assert_eq!(env.as_mover(vec![adopt(room, "reader", h)]).await.unwrap_err().error_id, "seat.adopt_exists");
    // adopting the seat group again: it is one already
    assert_eq!(env.as_mover(vec![adopt(room, "porter", g)]).await.unwrap_err().error_id, "seat.holder_invalid");
}

/// `adopt` refuses a group that does not match the seat (`seat.adopt_mismatch`, naming the
/// difference) and a caller who is not a carrier of the kind's module; the module ends the
/// group's assignment at another room in the same order first.
#[tokio::test]
async fn adopt_refuses_what_does_not_match() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("bea").await;
    let (other, _) = env.mailbox("other").await;
    let (anna, anna_c) = env.person("anna", &[]).await;
    let (bert, _) = env.person("bert", &[]).await;
    // a profile beyond the seat's
    let (g, _) = env.group_in(room, "extra", &[anna], &[("sx:reader", room), ("sx:porter", room)]).await;
    let e = env.as_mover(vec![adopt(room, "reader", g)]).await.unwrap_err();
    assert_eq!(e.error_id, "seat.adopt_mismatch", "{e:?}");
    assert_eq!(e.params["reason"], "assignments", "{e:?}");
    assert_eq!(e.params["extra"][0]["profile"], "sx:porter", "{e:?}");
    assert_eq!(e.params["missing"], json!([]), "{e:?}");
    // a profile of the seat missing
    let (g, _) = env.group_in(room, "none", &[anna], &[]).await;
    let e = env.as_mover(vec![adopt(room, "reader", g)]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["missing"]), ("seat.adopt_mismatch", &json!(["sx:reader"])), "{e:?}");
    // an assignment at another room
    let (g, asg) = env.group_in(room, "two rooms", &[anna], &[("sx:reader", room), ("sx:reader", other)]).await;
    let e = env.as_mover(vec![adopt(room, "reader", g)]).await.unwrap_err();
    assert_eq!(e.error_id, "seat.adopt_mismatch", "{e:?}");
    assert_eq!(e.params["extra"][0]["room"].as_str(), Some(other.to_string().as_str()), "{e:?}");
    // a caller who is not the module's carrier: not even the guardian
    let mut o = Order::new();
    o.delete(asg[1]);
    o.adopt(room, "reader", g);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "seat.operation_only");
    // ... the module ends the other assignment in the same order, then adopts
    env.as_mover(vec![json!({"op": "delete", "id": asg[1].to_string()}), adopt(room, "reader", g)]).await.unwrap();
    anna_c.get_object(mailbox, None).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "reader")), [anna]);
    // single: a group of two members, or with a group as member
    let (g, _) = env.group_in(room, "owners", &[anna, bert], &[("sx:owner", room)]).await;
    let e = env.as_mover(vec![adopt(room, "owner", g)]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["reason"]), ("seat.adopt_mismatch", &json!("single")), "{e:?}");
    let inner = env.group("inner", &[anna]).await;
    let (g, _) = env.group_in(room, "nested owner", &[inner], &[("sx:owner", room)]).await;
    let e = env.as_mover(vec![adopt(room, "owner", g)]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["reason"]), ("seat.adopt_mismatch", &json!("single")), "{e:?}");
    // a group that is itself a member of another group
    let (g, _) = env.group_in(room, "member", &[anna], &[("sx:porter", room)]).await;
    env.group("outer", &[g]).await;
    let e = env.as_mover(vec![adopt(room, "porter", g)]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["reason"]), ("seat.adopt_mismatch", &json!("member")), "{e:?}");
    // a group that lies elsewhere
    let (g, _) = env.group_in(env.root, "elsewhere", &[anna], &[("sx:porter", room)]).await;
    let e = env.as_mover(vec![adopt(room, "porter", g)]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["reason"]), ("seat.adopt_mismatch", &json!("room")), "{e:?}");
}

/// `adopt` asks of each member what `seat` asks of its holder: a member the caller cannot see
/// refuses the adoption with one `seat.adopt_mismatch` (`reason: "members"`) that names no member
/// and no count; an extra assignment at a room the caller cannot read is not listed, `hidden: true`
/// says there is one (a room where the caller holds an assignment itself it reads). The caller's
/// own account needs no read right.
#[tokio::test]
async fn adopt_names_nothing_the_caller_cannot_see() {
    let env = env().await;
    let (room, mailbox) = env.mailbox("seen").await;
    let other = env.make(env.root, json!({"base:Room": {"name": "unseen"}})).await;
    let steward = env.store.module_carrier(env.tenant, "sx", "sx:steward").await.unwrap();
    env.admin.assign_in("sx:roomread", steward, room).await.unwrap();
    let (anna, _) = env.person("anna", &[]).await;
    let (bert, _) = env.person("bert", &[]).await;
    // members the steward cannot read: one refusal, the same for one member and for two
    let (g, _) = env.group_in(room, "two unseen", &[anna, bert], &[("sx:reader", room)]).await;
    let e = env.as_steward(vec![adopt(room, "reader", g)]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["reason"]), ("seat.adopt_mismatch", &json!("members")), "{e:?}");
    let keys: Vec<&str> = e.params.keys().map(String::as_str).filter(|k| *k != "op_index").collect();
    assert_eq!(keys, ["group", "reason", "room", "seat"], "{e:?}");
    let text = format!("{e:?}");
    assert!(!text.contains(&anna.to_string()) && !text.contains(&bert.to_string()), "no member named: {text}");
    let (one, _) = env.group_in(room, "one unseen", &[anna], &[("sx:reader", room)]).await;
    let e1 = env.as_steward(vec![adopt(room, "reader", one)]).await.unwrap_err();
    assert_eq!((e1.error_id.as_str(), &e1.params["reason"]), ("seat.adopt_mismatch", &json!("members")), "{e1:?}");
    // a group the steward reads as the member, with an extra assignment at a room the steward
    // cannot read (it holds nothing there itself)
    let inner = env.group("inner", &[]).await;
    let (h, asg) = env.group_in(room, "with inner", &[inner], &[("sx:reader", room), ("sx:porter", other)]).await;
    let e = env.as_steward(vec![adopt(room, "reader", h)]).await.unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["reason"]), ("seat.adopt_mismatch", &json!("assignments")), "{e:?}");
    assert_eq!((e.params.get("extra"), e.params.get("hidden")), (Some(&json!([])), Some(&json!(true))), "{e:?}");
    assert!(!format!("{e:?}").contains(&other.to_string()), "the unreadable room is not named: {e:?}");
    // the mover reads that room: it is named to it
    let e = env.as_mover(vec![adopt(room, "reader", h)]).await.unwrap_err();
    assert_eq!(e.params["extra"][0]["room"].as_str(), Some(other.to_string().as_str()), "{e:?}");
    assert!(e.params.get("hidden").is_none(), "{e:?}");
    // without the other assignment the steward adopts that group
    let mut o = Order::new();
    o.delete(asg[1]);
    env.admin.order(&o).await.unwrap();
    env.as_steward(vec![adopt(room, "reader", h)]).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "reader")), [inner]);
    assert_eq!(env.ends(mailbox, "readers").await, [inner]);
    // its own account needs no read right: a group with the steward as member it adopts as well
    let (own, _) = env.group_in(room, "the steward", &[steward], &[("sx:porter", room)]).await;
    env.as_steward(vec![adopt(room, "porter", own)]).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "porter")), [steward]);
}

/// `adopt` locks the group before it reads the group's assignments and members: an order still
/// open that gives the group an assignment is waited for and then seen (here one the seat does not
/// have: refused). An order that links a membership to a group an open `adopt` holds waits as well
/// and is then refused as one into a seat group.
#[tokio::test]
async fn adopt_and_links_to_the_group_go_one_after_the_other() {
    let env = env().await;
    let (room, _) = env.mailbox("race").await;
    let (anna, _) = env.person("anna", &[]).await;
    let (bert, _) = env.person("bert", &[]).await;
    let audit = i3cm_store::session::Audit::default();
    let admin = env.admin_id().await;
    let op = |v: Value| -> i3cm_store::order::Op { serde_json::from_value(v).unwrap() };
    // an assignment linked in an order still open: the adoption waits and then sees it
    let (g, _) = env.group_in(room, "racers", &[anna], &[("sx:reader", room)]).await;
    let mut actx = env.store.ctx(env.tenant, admin).await.unwrap();
    let mut s = env.store.begin(&actx, &audit).await.unwrap();
    s.apply(
        &env.store,
        &mut actx,
        &op(json!({"op": "create", "ref": "a", "room": room.to_string(), "types": {"base:Assignment": {"profile": "sx:porter"}}})),
    )
    .await
    .unwrap();
    s.apply(&env.store, &mut actx, &op(json!({"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": g.to_string()})))
        .await
        .unwrap();
    let store = env.store.clone();
    let tenant = env.tenant;
    let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": [adopt(room, "reader", g)]})).unwrap();
    let adoption = tokio::spawn(async move { store.execute_as_carrier(tenant, "sx", "sx:mover", &order).await });
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert!(!adoption.is_finished(), "the adoption waits for the order linking to its group");
    s.finish(&env.store, &mut actx, true).await.unwrap();
    let e = adoption.await.unwrap().unwrap_err();
    assert_eq!((e.error_id.as_str(), &e.params["reason"]), ("seat.adopt_mismatch", &json!("assignments")), "{e:?}");
    assert_eq!(e.params["extra"][0]["profile"], "sx:porter", "{e:?}");
    // an adoption still open: a membership linked to the group waits, then is refused
    let (g, _) = env.group_in(room, "adopted", &[anna], &[("sx:reader", room)]).await;
    let mover = env.store.module_carrier(env.tenant, "sx", "sx:mover").await.unwrap();
    let mut mctx = env.store.ctx(env.tenant, mover).await.unwrap();
    mctx.order.module = Some("sx".into());
    mctx.module_code = Some("sx".into());
    let mut s = env.store.begin(&mctx, &audit).await.unwrap();
    s.apply(&env.store, &mut mctx, &op(adopt(room, "reader", g))).await.unwrap();
    let base = env.base.clone();
    let token = env.admin.token().to_string();
    let linking = tokio::spawn(async move {
        let mut o = Order::new();
        o.create("k", Some(room), json!({"base:GroupMembership": {}}));
        o.link("base:GroupMembership.group", "k", g);
        o.link("base:GroupMembership.member", "k", bert);
        Client::new(&base, &token).order(&o).await.map(|_| ()).map_err(err_id)
    });
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    s.finish(&env.store, &mut mctx, true).await.unwrap();
    let r = linking.await.unwrap();
    assert!(r == Err("seat.kernel_only".into()) || r == Err("order.retry".into()), "{r:?}");
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "reader")), [anna], "{v}");
}

/// An explicit transaction never holds a pending membership or assignment at a group: writing
/// either inside one is refused (`tx.unsupported`), so `adopt`, which reads only valid rows, misses
/// nothing an open transaction would make valid at its end. The group is adopted meanwhile.
#[tokio::test]
async fn open_transactions_link_no_membership_or_assignment_to_a_group() {
    let env = env().await;
    let (room, _) = env.mailbox("open").await;
    let (anna, _) = env.person("anna", &[]).await;
    let (bert, _) = env.person("bert", &[]).await;
    let (g, _) = env.group_in(room, "pending", &[anna], &[("sx:reader", room)]).await;
    let admin = &env.admin;
    let in_tx = |ops: Value| async move {
        let t: Uuid = admin.post_value("/transactions", &json!({})).await.unwrap()["id"].as_str().unwrap().parse().unwrap();
        let r = admin.post_value("/orders", &json!({"transaction": t.to_string(), "ops": ops})).await.map(|_| ()).map_err(err_id);
        (t, r)
    };
    let (t1, r) = in_tx(json!([
        {"op": "create", "ref": "k", "room": room.to_string(), "types": {"base:GroupMembership": {}}},
        {"op": "link", "reference": "base:GroupMembership.group", "from": "k", "to": g.to_string()},
        {"op": "link", "reference": "base:GroupMembership.member", "from": "k", "to": bert.to_string()}]))
    .await;
    assert_eq!(r, Err("tx.unsupported".to_string()));
    let (t2, r) = in_tx(json!([
        {"op": "create", "ref": "a", "room": room.to_string(), "types": {"base:Assignment": {"profile": "sx:porter"}}},
        {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": g.to_string()}]))
    .await;
    assert_eq!(r, Err("tx.unsupported".to_string()));
    env.as_mover(vec![adopt(room, "reader", g)]).await.unwrap();
    let v = env.get(&env.admin, &format!("/rooms/{room}/seats")).await;
    assert_eq!(holder_ids(seat_of(&v, "reader")), [anna], "{v}");
    for t in [t1, t2] {
        let _ = env.admin.post_value(&format!("/transactions/{t}/rollback"), &json!({})).await;
    }
}

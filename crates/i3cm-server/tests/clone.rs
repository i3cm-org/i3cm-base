//! Cloning (`{"op": "clone"}`): what a clone takes over and what it leaves out, the order of its
//! checks, clones of parts, required values on the end state, `_may.clone` and the type
//! description.

use i3cm_client::{Client, ClientError, Order};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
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
                    let url = db.database("clone_test").await.unwrap();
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

/// The kernel catalog plus a module `c`: documents with content, a content text and a derived
/// one, a unique number and a code left out of clones; pages as their parts; facets (a job marked
/// `@noFreeze`, a flag a named filter names, a mark kept with `@keepOnClone`, a lock part that
/// cannot be cloned); tickets that cannot be cloned; topics a document points to; serials with a
/// required value left out of clones; needs with a required topic. Module `c2` brings a seal
/// that cannot be cloned, attachable to documents.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let at = |n: &str| json!({"name": n, "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false});
    let ty = |name: &str, attrs: Value, requires: &[&str], extra: Value| {
        let (ns, local) = name.split_once(':').unwrap();
        let mut t = json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null, "attributes": attrs,
            "requires": {"mode": "any", "types": requires}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []});
        for (k, v) in extra.as_object().unwrap() {
            t[k] = v.clone();
        }
        serde_json::from_value(t).unwrap()
    };
    let unique = json!({"name": "number", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": true});
    let code = json!({"name": "code", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false, "noClone": true});
    c.types.push(ty(
        "c:Doc",
        json!([at("title"), unique, code]),
        &[],
        json!({"content": {"mediaType": null}, "textTypes": ["c:txt", "c:md"]}),
    ));
    c.types.push(ty("c:Page", json!([at("title")]), &[], json!({})));
    c.types.push(ty("c:Note", json!([at("title")]), &[], json!({})));
    c.types.push(ty("c:Lock", json!([at("title")]), &[], json!({"notClonable": true})));
    c.types.push(ty("c:Job", json!([at("step")]), &["c:Doc"], json!({"noFreeze": true})));
    c.types.push(ty("c:Flag", json!([at("flag")]), &["c:Doc"], json!({})));
    c.types.push(ty("c:Mark", json!([at("mark")]), &["c:Doc"], json!({"keepOnClone": true})));
    c.types.push(ty("c:Ticket", json!([at("title")]), &[], json!({"notClonable": true})));
    c.types.push(ty("c:Topic", json!([at("title")]), &[], json!({})));
    c.types.push(ty("c:Receipt", json!([at("title")]), &[], json!({"autoFreeze": true})));
    let serial = json!({"name": "serial", "vt": {"kind": "string"}, "required": true, "list": false, "indexed": false, "unique": false, "noClone": true});
    c.types.push(ty("c:Serial", json!([at("title"), serial]), &[], json!({})));
    c.types.push(ty("c:Need", json!([at("title")]), &[], json!({})));
    c.types.push(ty("c2:Seal", json!([at("by")]), &["c:Doc"], json!({"notClonable": true})));
    for (name, derived) in [("c:txt", false), ("c:md", true)] {
        c.text_types.push(
            serde_json::from_value(json!({"name": name, "mediaType": "text/plain", "owner": "c:Doc", "grep": true, "derived": derived}))
                .unwrap(),
        );
    }
    let r = |name: &str, holder: &str, hend: &str, hmin: u32, target: &str, tend: &str, part_of: bool, extra: Value| {
        let mut v = json!({"name": name, "holder": {"type": holder, "end": hend, "min": hmin, "max": 1},
            "target": {"type": target, "end": tend, "min": 0, "max": null}, "partOf": part_of, "ordered": false});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value(v).unwrap()
    };
    c.references.push(r("c:Page.doc", "c:Page", "doc", 0, "c:Doc", "pages", true, json!({})));
    c.references.push(r("c:Note.doc", "c:Note", "doc", 0, "c:Doc", "notes", true, json!({})));
    c.references.push(r("c:Lock.doc", "c:Lock", "doc", 0, "c:Doc", "locks", true, json!({})));
    c.references.push(r("c:Doc.topic", "c:Doc", "topic", 0, "c:Topic", "docs", false, json!({})));
    c.references.push(r("c:Doc.secret", "c:Doc", "secret", 0, "c:Topic", "secretOf", false, json!({"noClone": true})));
    c.references.push(r("c:Need.topic", "c:Need", "topic", 1, "c:Topic", "needs", false, json!({})));
    let plus = |art: &[&str], types: &[&str]| json!({"sign": "+", "art": art, "types": types, "room": "root"});
    let all =
        ["c:Doc", "c:Page", "c:Note", "c:Lock", "c:Job", "c:Flag", "c:Mark", "c:Ticket", "c:Topic", "c:Receipt", "c:Serial", "c:Need"];
    c.modules.push(
        serde_json::from_value(json!({"name": "c", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "filters": [{"name": "c:flagged", "type": "c:Flag", "where": "flag = 'x'"}, {"name": "c:marked", "type": "c:Mark", "where": "mark = 'x'"}],
            "profiles": [
                {"name": "c:all", "rights": [plus(&["*"], &all)]},
                {"name": "c:docs", "rights": [plus(&["read", "create"], &["c:Doc", "c:Topic", "c:Page"]),
                    {"sign": "block", "art": ["read"], "types": ["c:Note"], "room": "root"}]},
                {"name": "c:docs-reader", "rights": [plus(&["read"], &["c:Doc", "c:Topic"])]}
            ]}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(
            json!({"name": "c2", "requires": ["base", "c"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": []}),
        )
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
}

async fn env() -> Env {
    let store = i3cm_store::Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-clone-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), base }
}

impl Env {
    /// A person with a login and profiles at the root: its client.
    async fn user(&self, profiles: &[&str]) -> Client {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        for p in profiles {
            self.admin.assign(p, id).await.unwrap();
        }
        let tok = self.admin.create_token(id).await.unwrap();
        Client::new(&self.base, &tok)
    }

    async fn room(&self, name: &str) -> Uuid {
        let mut o = Order::new();
        o.create("r", None, json!({"base:Room": {"name": name}}));
        self.admin.order(&o).await.unwrap().created["r"]
    }

    /// Freeze `id` after taking off the job (a `@noFreeze` facet).
    async fn freeze(&self, id: Uuid) {
        let mut o = Order::new();
        o.detach(id, "c:Job");
        o.freeze(id);
        self.admin.order(&o).await.unwrap();
    }

    async fn make(&self, t: &str, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("x", None, json!({t: {"title": title}}));
        self.admin.order(&o).await.unwrap().created["x"]
    }

    /// A document with content, both texts, a topic and a secret, two pages and the facets.
    async fn doc(&self) -> (Uuid, Uuid, Vec<Uuid>) {
        let topic = self.make("c:Topic", "topic").await;
        let mut o = Order::new();
        o.create(
            "d",
            None,
            json!({"c:Doc": {"title": "original", "number": format!("N-{}", Uuid::new_v4().simple()), "code": "secret code"},
            "c:Job": {"step": "send"}, "c:Flag": {"flag": "x"}, "c:Mark": {"mark": "x"}}),
        );
        o.content("d", b"bytes", "text/plain", Some("d.txt"));
        o.text("d", "c:txt", "plain");
        o.text("d", "c:md", "derived");
        o.link("c:Doc.topic", "d", topic);
        o.link("c:Doc.secret", "d", topic);
        o.create("p1", None, json!({"c:Page": {"title": "one"}}));
        o.link("c:Page.doc", "p1", "d");
        o.create("p2", None, json!({"c:Page": {"title": "two"}}));
        o.link("c:Page.doc", "p2", "d");
        let r = self.admin.order(&o).await.unwrap();
        (r.created["d"], topic, vec![r.created["p1"], r.created["p2"]])
    }
}

fn clone_op(id: Uuid, local: &str, room: Option<Uuid>) -> Value {
    let mut op = json!({"op": "clone", "id": id, "ref": local});
    if let Some(r) = room {
        op["room"] = json!(r);
    }
    op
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

fn attr(v: &i3cm_client::ObjectView, t: &str, a: &str) -> Value {
    v.parts.iter().find(|p| p.type_name == t).and_then(|p| p.attributes.get(a).cloned()).unwrap_or(Value::Null)
}

fn types(v: &i3cm_client::ObjectView) -> Vec<String> {
    let mut t: Vec<String> = v.types.iter().map(|s| s.type_name.clone()).collect();
    t.sort();
    t
}

/// A clone takes over types, values, content, texts, the links the source holds and its parts,
/// and links to its source; it leaves out unique values, what `@noClone` marks, facets marked
/// `@noFreeze` and facets a named filter names (unless `@keepOnClone`). The answer names the
/// clone under its `ref` and reports what it left out; the `ref` works in the operations after it.
#[tokio::test]
async fn a_clone_takes_over_what_the_source_holds() {
    let env = env().await;
    let (d, topic, pages) = env.doc().await;
    let before = env.admin.get_object(d, None).await.unwrap();
    let room = env.room("target").await;
    let v = env
        .admin
        .post_value(
            "/orders",
            &json!({"ops": [clone_op(d, "c", Some(room)), {"op": "update", "id": "c", "types": {"c:Doc": {"title": "copy"}}}]}),
        )
        .await
        .unwrap();
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    assert_eq!(
        v["cloned"]["c"],
        json!({"from": d, "parts": 2, "omitted": {"unreadable": 0, "deletedLinks": [], "noClone": ["c:Flag", "c:Job"]}}),
        "{v}"
    );
    let created: Vec<String> = v["_written"]["created"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert_eq!(created.len(), 3, "the clone and its two pages: {v}");
    assert!(created.contains(&c.to_string()));
    let o = env.admin.get_object(c, None).await.unwrap();
    assert_eq!(types(&o), vec!["c:Doc".to_string(), "c:Mark".to_string()]);
    assert_eq!(attr(&o, "c:Doc", "title"), json!("copy"), "the update after the clone");
    assert_eq!(attr(&o, "c:Doc", "number"), Value::Null, "unique values stay empty");
    assert_eq!(attr(&o, "c:Doc", "code"), Value::Null, "@noClone");
    assert_eq!(attr(&o, "c:Mark", "mark"), json!("x"), "@keepOnClone");
    assert_eq!(o.rooms, vec![room]);
    assert!(!o.frozen);
    assert_eq!(o.content.as_ref().unwrap()["sha256"], before.content.as_ref().unwrap()["sha256"], "content by its hash");
    assert_eq!(env.admin.get_content(c).await.unwrap(), b"bytes");
    assert_eq!(env.admin.get_text(c, "c:txt").await.unwrap(), "plain");
    assert_eq!(env.admin.get_text(c, "c:md").await.unwrap(), "derived");
    let ends = |id: Uuid, end: &'static str| {
        let admin = &env.admin;
        async move { admin.ends(id, end, 50, 0).await.unwrap().into_iter().map(|s| s.id).collect::<Vec<Uuid>>() }
    };
    assert_eq!(ends(c, "topic").await, vec![topic], "a link the source holds");
    assert!(ends(c, "secret").await.is_empty(), "a reference marked @noClone");
    assert_eq!(ends(c, "clonedFrom").await, vec![d]);
    assert_eq!(ends(d, "clones").await, vec![c]);
    let copies = ends(c, "pages").await;
    assert_eq!(copies.len(), 2, "the parts are cloned along");
    let mut from: Vec<Uuid> = vec![];
    for p in &copies {
        assert!(!pages.contains(p), "new objects");
        from.extend(ends(*p, "clonedFrom").await);
        let po = env.admin.get_object(*p, None).await.unwrap();
        assert!(po.rooms.contains(&room), "a part lies where its whole lies: {:?}", po.rooms);
    }
    from.sort();
    let mut want = pages.clone();
    want.sort();
    assert_eq!(from, want, "each part links to its own source");
    assert_eq!(ends(d, "pages").await.len(), 2, "the source keeps its parts");
    // the source got no version and stays as it was
    let after = env.admin.get_object(d, None).await.unwrap();
    assert_eq!(after.version, before.version);
    assert_eq!(attr(&after, "c:Doc", "title"), json!("original"));
    // the client's helper and `cloned` of its answer
    let mut o = Order::new();
    o.clone_object("again", d, None);
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!(r.cloned["again"]["from"], json!(d));
}

/// A frozen source gives an open clone (also of an `@autoFreeze` type), and `_may.clone` stays
/// true on the frozen source.
#[tokio::test]
async fn a_frozen_source_gives_an_open_clone() {
    let env = env().await;
    let (d, _, _) = env.doc().await;
    env.freeze(d).await;
    let src = env.admin.get_object(d, None).await.unwrap();
    assert!(src.frozen);
    assert_eq!(src.may.unwrap().clone, Some(true));
    let mut o = Order::new();
    o.clone_object("c", d, None);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    let v = env.admin.get_object(c, None).await.unwrap();
    assert!(!v.frozen, "the clone is open");
    assert_eq!(attr(&v, "c:Doc", "title"), json!("original"));
    let receipt = env.make("c:Receipt", "paid").await;
    assert!(env.admin.get_object(receipt, None).await.unwrap().frozen, "@autoFreeze at creation");
    let mut o = Order::new();
    o.clone_object("c", receipt, None);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    assert!(!env.admin.get_object(c, None).await.unwrap().frozen, "@autoFreeze does not freeze a clone");
}

/// `@notClonable` refuses with `object.no_clone` (the type named only to who reads it), also for
/// a facet of another module and for the structural types of the base; nothing is created. A part
/// that cannot be cloned is left out and listed. `_may.clone` and the type description say it.
#[tokio::test]
async fn what_cannot_be_cloned_is_refused() {
    let env = env().await;
    let ticket = env.make("c:Ticket", "t").await;
    let mut o = Order::new();
    o.clone_object("c", ticket, None);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_id(&e), "object.no_clone", "{e:?}");
    assert_eq!(params(&e)["type"], json!("c:Ticket"));
    assert_eq!(params(&e)["id"], json!(ticket.to_string()));
    assert_eq!(env.admin.get_object(ticket, None).await.unwrap().may.unwrap().clone, Some(false));
    // a document with a seal of module c2: refused, whoever reads it; the seal is named only to who reads it
    let (d, _, _) = env.doc().await;
    let mut o = Order::new();
    o.attach(d, "c2:Seal", json!({"by": "notary"}));
    env.admin.order(&o).await.unwrap();
    let count = |c: Client| async move { c.list("c:Doc", &Default::default()).await.unwrap().len() };
    let n = count(env.admin.clone()).await;
    let mut o = Order::new();
    o.clone_object("c", d, None);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["type"].clone()), ("object.no_clone".to_string(), json!("c2:Seal")), "{e:?}");
    assert_eq!(count(env.admin.clone()).await, n, "nothing created");
    let docs = env.user(&["c:docs"]).await;
    let e = docs.order(&o).await.unwrap_err();
    assert_eq!(err_id(&e), "object.no_clone", "{e:?}");
    assert!(params(&e).get("type").is_none(), "the seal is not readable for this caller: {e:?}");
    // structural types of the base
    let room = env.room("r").await;
    let mut o = Order::new();
    o.clone_object("c", room, None);
    assert_eq!(err_id(&env.admin.order(&o).await.unwrap_err()), "object.no_clone");
    let mut o = Order::new();
    o.create("g", None, json!({"base:Group": {"name": "g"}}));
    let g = env.admin.order(&o).await.unwrap().created["g"];
    let mut o = Order::new();
    o.clone_object("c", g, None);
    assert_eq!(err_id(&env.admin.order(&o).await.unwrap_err()), "object.no_clone");
    // a part that cannot be cloned: left out, listed
    let (d, _, _) = env.doc().await;
    let mut o = Order::new();
    o.create("l", None, json!({"c:Lock": {"title": "lock"}}));
    o.link("c:Lock.doc", "l", d);
    env.admin.order(&o).await.unwrap();
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["parts"], json!(2), "{v}");
    assert_eq!(v["cloned"]["c"]["omitted"]["noClone"], json!(["c:Flag", "c:Job", "c:Lock"]), "{v}");
    // the type description
    let t = env.admin.get_q_value("/types/c:Ticket", &[]).await.unwrap();
    assert_eq!(t["clonable"], json!(false), "{t}");
    let t = env.admin.get_q_value("/types/c:Job", &[]).await.unwrap();
    assert_eq!((t["clonable"].clone(), t["leftOutOnClone"].clone()), (json!(true), json!(true)), "{t}");
    let t = env.admin.get_q_value("/types/c:Mark", &[]).await.unwrap();
    assert_eq!(t["leftOutOnClone"], json!(false), "{t}");
}

/// Who cannot read the source gets `object.not_found`; parts a caller cannot read are counted,
/// not named; the caller needs `create` for what the clone takes over.
#[tokio::test]
async fn rights_decide_what_a_clone_takes() {
    let env = env().await;
    let (d, _, _) = env.doc().await;
    let stranger = env.user(&[]).await;
    let mut o = Order::new();
    o.clone_object("c", d, None);
    assert_eq!(err_id(&stranger.order(&o).await.unwrap_err()), "object.not_found");
    let reader = env.user(&["c:docs-reader"]).await;
    assert_eq!(err_id(&reader.order(&o).await.unwrap_err()), "rights.denied", "read alone does not create");
    let mut o = Order::new();
    o.create("n", None, json!({"c:Note": {"title": "blocked"}}));
    o.link("c:Note.doc", "n", d);
    env.admin.order(&o).await.unwrap();
    let docs = env.user(&["c:docs"]).await;
    let v = docs.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    // the pages come with the rights on the document; the blocked note and the facets (c:Job,
    // c:Flag, c:Mark) are not readable: counted only
    assert_eq!(v["cloned"]["c"], json!({"from": d, "parts": 2, "omitted": {"unreadable": 4, "deletedLinks": [], "noClone": []}}), "{v}");
    // a deleted source does not exist
    let gone = env.make("c:Topic", "gone").await;
    let mut o = Order::new();
    o.delete(gone);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.clone_object("c", gone, None);
    assert_eq!(err_id(&env.admin.order(&o).await.unwrap_err()), "object.not_found");
}

/// A link of a frozen source to a deleted object is not taken over and is listed; a required one
/// ends as `value.required` on the end state, unless a later operation of the order sets it. A
/// required value marked `@noClone` likewise.
#[tokio::test]
async fn required_values_are_checked_on_the_end_state() {
    let env = env().await;
    let topic = env.make("c:Topic", "t").await;
    let mut o = Order::new();
    o.create("n", None, json!({"c:Need": {"title": "need"}}));
    o.link("c:Need.topic", "n", topic);
    o.freeze("n");
    let n = env.admin.order(&o).await.unwrap().created["n"];
    let mut o = Order::new();
    o.delete(topic);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.clone_object("c", n, None);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["attribute"].clone()), ("value.required".to_string(), json!("topic")), "{e:?}");
    let other = env.make("c:Topic", "other").await;
    o.link("c:Need.topic", "c", other);
    let v = env.admin.post_value("/orders", &json!({"ops": o.ops})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["omitted"]["deletedLinks"], json!(["topic"]), "{v}");
    // a required value marked @noClone
    let mut o = Order::new();
    o.create("s", None, json!({"c:Serial": {"title": "s", "serial": "S-1"}}));
    let s = env.admin.order(&o).await.unwrap().created["s"];
    let mut o = Order::new();
    o.clone_object("c", s, None);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["attribute"].clone()), ("value.required".to_string(), json!("serial")), "{e:?}");
    o.update("c", json!({"c:Serial": {"serial": "S-2"}}));
    let c = env.admin.order(&o).await.unwrap().created["c"];
    let v = env.admin.get_object(c, None).await.unwrap();
    assert_eq!((attr(&v, "c:Serial", "serial"), attr(&v, "c:Serial", "title")), (json!("S-2"), json!("s")));
}

/// The clone of a part hangs at the same whole and lies in its rooms: `room` is refused there,
/// and so is a frozen whole.
#[tokio::test]
async fn a_clone_of_a_part_hangs_at_the_same_whole() {
    let env = env().await;
    let room = env.room("r").await;
    let (d, _, pages) = env.doc().await;
    let mut o = Order::new();
    o.move_to(d, room);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.clone_object("c", pages[0], Some(room));
    assert_eq!(err_id(&env.admin.order(&o).await.unwrap_err()), "clone.room_at_part");
    let mut o = Order::new();
    o.clone_object("c", pages[0], None);
    let r = env.admin.order(&o).await.unwrap();
    let c = r.created["c"];
    assert_eq!(r.cloned["c"]["parts"], json!(0));
    let wholes = env.admin.ends(c, "doc", 10, 0).await.unwrap();
    assert_eq!(wholes.iter().map(|s| s.id).collect::<Vec<_>>(), vec![d]);
    assert_eq!(env.admin.ends(d, "pages", 10, 0).await.unwrap().len(), 3);
    assert!(env.admin.get_object(c, None).await.unwrap().rooms.contains(&room));
    env.freeze(d).await;
    let mut o = Order::new();
    o.clone_object("c", pages[1], None);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_id(&e), "object.frozen", "{e:?}");
}

/// A ref used twice is refused; a clone in an explicit transaction reports in its request.
#[tokio::test]
async fn clones_in_orders_and_transactions() {
    let env = env().await;
    let (d, _, _) = env.doc().await;
    let e = env
        .admin
        .post_value(
            "/orders",
            &json!({"ops": [{"op": "create", "ref": "c", "types": {"c:Topic": {"title": "t"}}}, clone_op(d, "c", None)]}),
        )
        .await
        .unwrap_err();
    assert_eq!(err_id(&e), "order.duplicate_ref", "{e:?}");
    let t = env.admin.post_value("/transactions", &json!({})).await.unwrap();
    let tid = t["id"].as_str().unwrap().to_string();
    let v = env.admin.post_value("/orders", &json!({"transaction": tid, "ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["parts"], json!(2), "{v}");
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    env.admin.post_value(&format!("/transactions/{tid}/end"), &json!({})).await.unwrap();
    assert_eq!(env.admin.ends(c, "pages", 10, 0).await.unwrap().len(), 2);
}

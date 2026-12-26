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
/// required value left out of clones; needs with a required topic; pages that point to each other
/// and a document to its first page; a configuration (a subtype of `base:ModuleConfig`); a link of
/// topics to documents whose end is named `clones`, as packages built before the name was reserved
/// have it. Module `c2` brings a seal that cannot be cloned, attachable to documents. Module `tk`
/// brings tasks marked `@noClone` that are no facet, their steps and deadlines (a facet of tasks).
/// Pages take pins (a facet marked `@noClone`), facets that require a pin, one after the other,
/// one that requires a page and a pin, and one that requires a pin or a page; tacks hang at pins
/// and at the facet that requires a pin, and a document can point to a pin. A page can also be a part of a
/// note, and so can a twig, a part of documents declared after notes (pages before). Module `c3`
/// imprints a posting with an account (a topic) on every fee of `c`.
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
    c.types.push(ty("c:Twig", json!([at("title")]), &[], json!({})));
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
    c.types.push(ty("c:Config", json!([at("title")]), &[], json!({"extends": "base:ModuleConfig"})));
    c.types.push(ty("tk:Task", json!([at("task")]), &[], json!({"noClone": true})));
    c.types.push(ty("tk:Step", json!([at("step")]), &[], json!({})));
    c.types.push(ty("tk:Deadline", json!([at("due")]), &["tk:Task"], json!({})));
    c.types.push(ty("c:Pin", json!([at("pin")]), &["c:Page"], json!({"noClone": true})));
    c.types.push(ty("c:PinNote", json!([at("note")]), &["c:Pin"], json!({})));
    c.types.push(ty("c:PinMore", json!([at("more")]), &["c:PinNote"], json!({})));
    c.types.push(ty("c:Both", json!([at("both")]), &[], json!({"requires": {"mode": "all", "types": ["c:Page", "c:Pin"]}})));
    c.types.push(ty("c:Either", json!([at("either")]), &["c:Pin", "c:Page"], json!({})));
    c.types.push(ty("c:Tack", json!([at("title")]), &[], json!({})));
    c.types.push(ty("c:Fee", json!([at("title")]), &[], json!({})));
    c.types.push(ty("c3:Posting", json!([at("code")]), &["c:Fee"], json!({"imprintsOn": ["c:Fee"]})));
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
    c.references.push(r("c:Page.see", "c:Page", "see", 0, "c:Page", "seenBy", false, json!({})));
    c.references.push(r("c:Doc.first", "c:Doc", "first", 0, "c:Page", "firstOf", false, json!({})));
    c.references.push(r("c:Topic.clones", "c:Topic", "clones", 0, "c:Doc", "topicCopies", false, json!({})));
    c.references.push(r("c:Page.note", "c:Page", "note", 0, "c:Note", "notePages", true, json!({})));
    c.references.push(r("c:Twig.doc", "c:Twig", "doc", 0, "c:Doc", "twigs", true, json!({})));
    c.references.push(r("c:Twig.note", "c:Twig", "note", 0, "c:Note", "noteTwigs", true, json!({})));
    c.references.push(r("c:Tack.pin", "c:Tack", "pin", 0, "c:Pin", "tacks", true, json!({})));
    c.references.push(r("c:Tack.pinNote", "c:Tack", "pinNote", 0, "c:PinNote", "noteTacks", true, json!({})));
    c.references.push(r("c:Doc.pinned", "c:Doc", "pinned", 0, "c:Pin", "pinnedBy", false, json!({})));
    c.references.push(r("c3:Posting.account", "c3:Posting", "account", 0, "c:Topic", "postings", false, json!({})));
    let plus = |art: &[&str], types: &[&str]| json!({"sign": "+", "art": art, "types": types, "room": "root"});
    let all = [
        "c:Doc",
        "c:Page",
        "c:Note",
        "c:Twig",
        "c:Lock",
        "c:Job",
        "c:Flag",
        "c:Mark",
        "c:Ticket",
        "c:Topic",
        "c:Receipt",
        "c:Serial",
        "c:Need",
        "c:Fee",
        "c:Tack",
    ];
    c.modules.push(
        serde_json::from_value(json!({"name": "c", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "filters": [{"name": "c:flagged", "type": "c:Flag", "where": "flag = 'x'"}, {"name": "c:marked", "type": "c:Mark", "where": "mark = 'x'"},
                {"name": "c:withOriginal", "type": "c:Topic", "where": "clones.title = 'original'"}],
            "profiles": [
                {"name": "c:all", "rights": [plus(&["*"], &all)]},
                {"name": "c:docs", "rights": [plus(&["read", "create"], &["c:Doc", "c:Topic", "c:Page"]),
                    {"sign": "block", "art": ["read"], "types": ["c:Note"], "room": "root"}]},
                {"name": "c:docs-reader", "rights": [plus(&["read"], &["c:Doc", "c:Topic"])]},
                {"name": "c:fees", "rights": [plus(&["read", "create", "write", "delete"], &["c:Fee", "c:Topic"])]}
            ]}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(
            json!({"name": "c2", "requires": ["base", "c"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": []}),
        )
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "c3", "requires": ["base", "c"], "rooms": [], "i18n": {}, "mandatory": true,
            "profiles": [{"name": "c3:all", "rights": [plus(&["*"], &["c3:Posting"])]}]}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "tk", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": []}))
            .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    store: i3cm_store::Store,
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
    Env { admin: Client::new(&base, &init.token), base, store }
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
        json!({"from": d, "parts": 2, "omitted": {"unreadable": 0, "deletedLinks": [], "noClone": ["c:Flag", "c:Job"], "prerequisite": []}}),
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
    for p in &copies {
        assert!(!pages.contains(p), "new objects");
        assert!(ends(*p, "clonedFrom").await.is_empty(), "only the clone itself links to its source");
        let po = env.admin.get_object(*p, None).await.unwrap();
        assert!(po.rooms.contains(&room), "a part lies where its whole lies: {:?}", po.rooms);
    }
    for p in &pages {
        assert!(ends(*p, "clones").await.is_empty(), "no source part is held by a copy");
    }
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
    let e = reader.order(&o).await.unwrap_err();
    assert_eq!(
        (err_id(&e), params(&e)["type"].clone()),
        ("rights.denied".to_string(), json!("c:Doc")),
        "read alone does not create: {e:?}"
    );
    let mut o = Order::new();
    o.create("n", None, json!({"c:Note": {"title": "blocked"}}));
    o.link("c:Note.doc", "n", d);
    env.admin.order(&o).await.unwrap();
    let docs = env.user(&["c:docs"]).await;
    let v = docs.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    // the pages come with the rights on the document; the blocked note and the facets (c:Job,
    // c:Flag, c:Mark) are not readable: counted only
    assert_eq!(
        v["cloned"]["c"],
        json!({"from": d, "parts": 2, "omitted": {"unreadable": 4, "deletedLinks": [], "noClone": [], "prerequisite": []}}),
        "{v}"
    );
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

/// Links between objects of the source point between their clones when both ends are cloned (a
/// link to a later part as well as to an earlier one, and from the whole to a part); links out of
/// the cloned set keep their target.
#[tokio::test]
async fn links_inside_the_source_point_inside_the_clone() {
    let env = env().await;
    let (d, topic, pages) = env.doc().await;
    let mut o = Order::new();
    o.link("c:Doc.first", d, pages[0]);
    o.link("c:Page.see", pages[0], pages[1]);
    o.link("c:Page.see", pages[1], pages[0]);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.clone_object("c", d, None);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    let ends = |id: Uuid, end: &'static str| {
        let admin = &env.admin;
        async move { admin.ends(id, end, 50, 0).await.unwrap().into_iter().map(|s| s.id).collect::<Vec<Uuid>>() }
    };
    let mut by_title = std::collections::BTreeMap::new();
    for p in ends(c, "pages").await {
        let v = env.admin.get_object(p, None).await.unwrap();
        by_title.insert(attr(&v, "c:Page", "title").as_str().unwrap().to_string(), p);
    }
    let (one, two) = (by_title["one"], by_title["two"]);
    assert_eq!(ends(c, "first").await, vec![one], "from the whole to the clone of its part");
    assert_eq!(ends(one, "see").await, vec![two], "to a part cloned after the holder");
    assert_eq!(ends(two, "see").await, vec![one], "to a part cloned before the holder");
    assert_eq!(ends(c, "topic").await, vec![topic], "a link out of the source keeps its target");
    // the source keeps its own links
    assert_eq!(ends(pages[0], "see").await, vec![pages[1]]);
    assert_eq!(ends(pages[0], "seenBy").await, vec![pages[1]]);
    assert_eq!(ends(d, "first").await, vec![pages[0]]);
    // the clone of one part alone: its link to the other part keeps the original target
    let mut o = Order::new();
    o.clone_object("p", pages[0], None);
    let p = env.admin.order(&o).await.unwrap().created["p"];
    assert_eq!(ends(p, "see").await, vec![pages[1]]);
}

/// `types` of a clone sets values over those taken over, before the hooks and the checks of the
/// end state (a unique or required value too); a type the clone does not carry is 400
/// `clone.unknown_type`, also one the clone leaves out.
#[tokio::test]
async fn a_clone_takes_values_given_with_it() {
    let env = env().await;
    let (d, _, _) = env.doc().await;
    let number = format!("N-{}", Uuid::new_v4().simple());
    let op = json!({"op": "clone", "id": d, "ref": "c", "types": {"c:Doc": {"title": "given", "number": number}, "c:Mark": {"mark": "y"}}});
    let v = env.admin.post_value("/orders", &json!({"ops": [op]})).await.unwrap();
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    let o = env.admin.get_object(c, None).await.unwrap();
    assert_eq!(attr(&o, "c:Doc", "title"), json!("given"));
    assert_eq!(attr(&o, "c:Doc", "number"), json!(number), "a unique value given anew");
    assert_eq!(attr(&o, "c:Mark", "mark"), json!("y"));
    assert_eq!(env.admin.get_text(c, "c:txt").await.unwrap(), "plain", "the rest is taken over");
    // a required value left out of clones, given with the clone
    let mut o = Order::new();
    o.create("s", None, json!({"c:Serial": {"title": "s", "serial": "S-1"}}));
    let s = env.admin.order(&o).await.unwrap().created["s"];
    let op = json!({"op": "clone", "id": s, "ref": "c", "types": {"c:Serial": {"serial": "S-2"}}});
    let v = env.admin.post_value("/orders", &json!({"ops": [op]})).await.unwrap();
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    assert_eq!(attr(&env.admin.get_object(c, None).await.unwrap(), "c:Serial", "serial"), json!("S-2"));
    // only types the clone carries
    for t in ["c:Topic", "c:Job", "no:Such"] {
        let op = json!({"op": "clone", "id": d, "ref": "c", "types": {t: {"title": "x"}}});
        let e = env.admin.post_value("/orders", &json!({"ops": [op]})).await.unwrap_err();
        assert_eq!((err_id(&e), params(&e)["type"].clone()), ("clone.unknown_type".to_string(), json!(t)), "{e:?}");
    }
    let op = json!({"op": "clone", "id": d, "ref": "c", "types": {"c:Doc": {"nothing": "x"}}});
    let e = env.admin.post_value("/orders", &json!({"ops": [op]})).await.unwrap_err();
    assert_eq!(err_id(&e), "attribute.unknown", "{e:?}");
}

/// Only `clone` links an object to its source: `link` on `base:clonedFrom` is 400
/// `reference.kernel_managed`; `unlink` ends the link.
#[tokio::test]
async fn the_link_to_the_source_is_made_by_the_clone_alone() {
    let env = env().await;
    let a = env.make("c:Topic", "a").await;
    let b = env.make("c:Topic", "b").await;
    let mut o = Order::new();
    o.link("base:clonedFrom", a, b);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["reference"].clone()), ("reference.kernel_managed".to_string(), json!("base:clonedFrom")), "{e:?}");
    let (d, _, _) = env.doc().await;
    let mut o = Order::new();
    o.clone_object("c", d, None);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    assert_eq!(env.admin.ends(c, "clonedFrom", 10, 0).await.unwrap().len(), 1);
    env.admin.post_value("/orders", &json!({"ops": [{"op": "unlink", "id": c, "end": "clonedFrom"}]})).await.unwrap();
    assert!(env.admin.ends(c, "clonedFrom", 10, 0).await.unwrap().is_empty());
    assert!(env.admin.ends(d, "clones", 10, 0).await.unwrap().is_empty());
}

/// A module end named like an end of `base:clonedFrom` (a package built before the names were
/// reserved) loads; at its type it keeps the name: the ends request and a path over it in a named
/// filter read the module's end, not `path.ambiguous`. Elsewhere the kernel's end stays.
#[tokio::test]
async fn a_module_end_named_clones_hides_the_kernel_end_at_its_type() {
    let env = env().await;
    let (d, _, _) = env.doc().await;
    let topic = env.make("c:Topic", "holder").await;
    let mut o = Order::new();
    o.link("c:Topic.clones", topic, d);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.clone_object("c", topic, None);
    let copy = env.admin.order(&o).await.unwrap().created["c"];
    let ids = |v: Vec<i3cm_client::Summary>| v.into_iter().map(|s| s.id).collect::<Vec<Uuid>>();
    assert_eq!(ids(env.admin.ends(topic, "clones", 10, 0).await.unwrap()), vec![d], "the module's end, not the copy");
    assert_eq!(ids(env.admin.ends(copy, "clones", 10, 0).await.unwrap()), vec![d], "taken over by the clone");
    assert_eq!(ids(env.admin.ends(copy, "clonedFrom", 10, 0).await.unwrap()), vec![topic], "the kernel's other end");
    let q = i3cm_client::ListQuery { where_: Some("@c:withOriginal".into()), ..Default::default() };
    let mut found = ids(env.admin.list("c:Topic", &q).await.unwrap());
    found.sort();
    let mut want = vec![topic, copy];
    want.sort();
    assert_eq!(found, want, "a path over the module's end");
    // an object of the module's type and an unrelated one: still the module's end, also to unlink
    let mut o = Order::new();
    o.attach(topic, "tk:Step", json!({"step": "one"}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(ids(env.admin.ends(topic, "clones", 10, 0).await.unwrap()), vec![d], "with a type of another module");
    env.admin.post_value("/orders", &json!({"ops": [{"op": "unlink", "id": topic, "end": "clones"}]})).await.unwrap();
    assert!(env.admin.ends(topic, "clones", 10, 0).await.unwrap().is_empty(), "the module's link ended");
    assert_eq!(ids(env.admin.ends(copy, "clonedFrom", 10, 0).await.unwrap()), vec![topic], "the kernel's link stays");
    // the kernel's end at other types
    let mut o = Order::new();
    o.clone_object("c", d, None);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    assert_eq!(ids(env.admin.ends(d, "clones", 10, 0).await.unwrap()), vec![c]);
}

/// A frozen source gives the state it was frozen in, also where it changed since (a derived text).
#[tokio::test]
async fn a_frozen_source_gives_its_frozen_state() {
    let env = env().await;
    let (d, _, _) = env.doc().await;
    env.freeze(d).await;
    let mut o = Order::new();
    o.text(d, "c:md", "written after freezing");
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_text(d, "c:md").await.unwrap(), "written after freezing");
    let mut o = Order::new();
    o.clone_object("c", d, None);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    assert_eq!(env.admin.get_text(c, "c:md").await.unwrap(), "derived", "the text as frozen");
    assert_eq!(env.admin.get_text(c, "c:txt").await.unwrap(), "plain");
    assert_eq!(attr(&env.admin.get_object(c, None).await.unwrap(), "c:Doc", "title"), json!("original"));
}

/// A type marked `@noClone` that is no facet stays with the original when the object carries a
/// type of another module (a task attached to a document); an object of the module's types alone
/// is cloned whole.
#[tokio::test]
async fn a_no_clone_type_that_is_no_facet_stays_with_a_foreign_object() {
    let env = env().await;
    let (d, _, _) = env.doc().await;
    let mut o = Order::new();
    o.attach(d, "tk:Task", json!({"task": "review"}));
    env.admin.order(&o).await.unwrap();
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["omitted"]["noClone"], json!(["c:Flag", "c:Job", "tk:Task"]), "{v}");
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    assert_eq!(types(&env.admin.get_object(c, None).await.unwrap()), vec!["c:Doc".to_string(), "c:Mark".to_string()]);
    let mut o = Order::new();
    o.create("t", None, json!({"tk:Task": {"task": "own"}, "tk:Step": {"step": "one"}}));
    let t = env.admin.order(&o).await.unwrap().created["t"];
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(t, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["omitted"]["noClone"], json!([]), "{v}");
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    let o = env.admin.get_object(c, None).await.unwrap();
    assert_eq!(types(&o), vec!["tk:Step".to_string(), "tk:Task".to_string()]);
    assert_eq!(attr(&o, "tk:Task", "task"), json!("own"));
}

/// A type whose prerequisite a clone leaves out is left out as well, and so on: a deadline of a
/// task that stays with the original, facets that require a pin a part carries, one after the
/// other, and a facet that requires a page and a pin. A facet that still has one of its hosts stays.
#[tokio::test]
async fn a_type_whose_prerequisite_is_left_out_is_left_out_too() {
    let env = env().await;
    let (d, _, pages) = env.doc().await;
    let mut o = Order::new();
    o.attach(d, "tk:Task", json!({"task": "review"}));
    o.attach(d, "tk:Deadline", json!({"due": "friday"}));
    o.attach(pages[0], "c:Pin", json!({"pin": "x"}));
    o.attach(pages[0], "c:PinNote", json!({"note": "x"}));
    o.attach(pages[0], "c:PinMore", json!({"more": "x"}));
    o.attach(pages[0], "c:Both", json!({"both": "x"}));
    o.attach(pages[0], "c:Either", json!({"either": "x"}));
    env.admin.order(&o).await.unwrap();
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["omitted"]["noClone"], json!(["c:Flag", "c:Job", "c:Pin", "tk:Task"]), "{v}");
    assert_eq!(v["cloned"]["c"]["omitted"]["prerequisite"], json!(["c:Both", "c:PinMore", "c:PinNote", "tk:Deadline"]), "{v}");
    assert_eq!(v["cloned"]["c"]["omitted"]["unreadable"], json!(0), "{v}");
    assert_eq!(v["cloned"]["c"]["parts"], json!(2), "{v}");
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    assert_eq!(types(&env.admin.get_object(c, None).await.unwrap()), vec!["c:Doc".to_string(), "c:Mark".to_string()]);
    let mut seen = vec![];
    for s in env.admin.ends(c, "pages", 50, 0).await.unwrap() {
        seen.push(types(&env.admin.get_object(s.id, None).await.unwrap()));
    }
    seen.sort();
    assert_eq!(seen, vec![vec!["c:Either".to_string(), "c:Page".to_string()], vec!["c:Page".to_string()]]);
    // the page alone: what it leaves out is reported the same way
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(pages[0], "p", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["p"]["omitted"]["noClone"], json!(["c:Pin"]), "{v}");
    assert_eq!(v["cloned"]["p"]["omitted"]["prerequisite"], json!(["c:Both", "c:PinMore", "c:PinNote"]), "{v}");
}

/// A type whose prerequisite the source itself already misses (as after a new version of a
/// module added `@requires`) is not left out: the clone fails on its end state as before.
#[tokio::test]
async fn a_type_whose_prerequisite_the_source_misses_still_fails() {
    let env = env().await;
    let mut o = Order::new();
    o.create("x", None, json!({"c:Topic": {"title": "t"}, "c:Page": {"title": "p"}, "c:Either": {"either": "x"}}));
    let x = env.admin.order(&o).await.unwrap().created["x"];
    // the page goes behind the kernel's back: the facet misses its host at the source
    let c = env.store.client().await.unwrap();
    let n = c.execute("DELETE FROM object_type WHERE object_id=$1 AND type_name='c:Page'", &[&x]).await.unwrap();
    assert_eq!(n, 1);
    let e = env.admin.post_value("/orders", &json!({"ops": [clone_op(x, "c", None)]})).await.unwrap_err();
    assert_eq!(err_id(&e), "integrity.violated", "{e:?}");
    assert!(format!("{e:?}").contains("type.precondition"), "{e:?}");
}

/// Parts and links follow the types of the clone: parts that hang at a type the clone leaves
/// out (`@noClone`, or for want of its prerequisite) are left out with it, reported by that
/// type, and so is a link to an object of the clone whose clone lost the type the reference
/// targets.
#[tokio::test]
async fn parts_and_links_follow_the_types_of_the_clone() {
    let env = env().await;
    let (d, _, pages) = env.doc().await;
    let mut o = Order::new();
    o.attach(pages[0], "c:Pin", json!({"pin": "x"}));
    o.attach(pages[0], "c:PinNote", json!({"note": "x"}));
    o.create("t1", None, json!({"c:Tack": {"title": "at the pin"}}));
    o.link("c:Tack.pin", "t1", pages[0]);
    o.create("t2", None, json!({"c:Tack": {"title": "at the note"}}));
    o.link("c:Tack.pinNote", "t2", pages[0]);
    o.link("c:Doc.pinned", d, pages[0]);
    env.admin.order(&o).await.unwrap();
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(
        v["cloned"]["c"],
        json!({"from": d, "parts": 2, "omitted": {"unreadable": 0, "deletedLinks": [], "noClone": ["c:Flag", "c:Job", "c:Pin"],
            "prerequisite": ["c:PinNote"]}}),
        "{v}"
    );
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    assert!(env.admin.ends(c, "pinned", 50, 0).await.unwrap().is_empty());
    let cloned = env.admin.ends(c, "pages", 50, 0).await.unwrap();
    assert_eq!(cloned.len(), 2);
    for p in cloned {
        assert_eq!(types(&env.admin.get_object(p.id, None).await.unwrap()), vec!["c:Page".to_string()]);
    }
    // the page alone: its tacks stay with the original as well
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(pages[0], "p", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["p"]["parts"], json!(0), "{v}");
    assert_eq!(v["cloned"]["p"]["omitted"]["prerequisite"], json!(["c:PinNote"]), "{v}");
}

/// Subtypes of the base's types that cannot be cloned (here of `base:ModuleConfig`) cannot be
/// cloned either.
#[tokio::test]
async fn a_module_subtype_of_a_structural_type_cannot_be_cloned() {
    let env = env().await;
    let cfg = env.make("c:Config", "settings").await;
    let mut o = Order::new();
    o.clone_object("c", cfg, None);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["type"].clone()), ("object.no_clone".to_string(), json!("c:Config")), "{e:?}");
    let t = env.admin.get_q_value("/types/c:Config", &[]).await.unwrap();
    assert_eq!(t["clonable"], json!(false), "{t}");
}

/// A part that hangs at two objects of the source (a page of the document and of its note) is
/// cloned once and hangs at both their clones.
#[tokio::test]
async fn a_part_reached_twice_is_cloned_once() {
    let env = env().await;
    let mut o = Order::new();
    o.create("d", None, json!({"c:Doc": {"title": "d"}}));
    o.create("n", None, json!({"c:Note": {"title": "n"}}));
    o.link("c:Note.doc", "n", "d");
    o.create("p", None, json!({"c:Page": {"title": "p"}}));
    o.link("c:Page.doc", "p", "d");
    o.link("c:Page.note", "p", "n");
    let r = env.admin.order(&o).await.unwrap();
    let (d, n, p) = (r.created["d"], r.created["n"], r.created["p"]);
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["parts"], json!(2), "{v}");
    assert_eq!(v["_written"]["created"].as_array().map(Vec::len), Some(3), "{v}");
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    let ends = |id: Uuid, end: &'static str| {
        let admin = &env.admin;
        async move { admin.ends(id, end, 10, 0).await.unwrap().into_iter().map(|s| s.id).collect::<Vec<Uuid>>() }
    };
    let pages = ends(c, "pages").await;
    let notes = ends(c, "notes").await;
    assert_eq!((pages.len(), notes.len()), (1, 1));
    assert_eq!(ends(notes[0], "notePages").await, pages, "the same clone hangs at the clone of the note");
    assert_eq!(ends(pages[0], "note").await, notes);
    assert!(![d, n, p].contains(&pages[0]) && !notes.contains(&n));
    // the source keeps its own
    assert_eq!(ends(n, "notePages").await, vec![p]);
}

/// The same where the part's later whole is cloned before the part: a twig of the document and of
/// its note is queued after the note (its reference comes later), so the note's clone exists
/// when the twig's is made, and the twig's clone hangs at it directly.
#[tokio::test]
async fn a_part_reached_twice_hangs_at_a_whole_cloned_before_it() {
    let env = env().await;
    let mut o = Order::new();
    o.create("d", None, json!({"c:Doc": {"title": "d"}}));
    o.create("n", None, json!({"c:Note": {"title": "n"}}));
    o.link("c:Note.doc", "n", "d");
    o.create("t", None, json!({"c:Twig": {"title": "t"}}));
    o.link("c:Twig.doc", "t", "d");
    o.link("c:Twig.note", "t", "n");
    let r = env.admin.order(&o).await.unwrap();
    let (d, n, t) = (r.created["d"], r.created["n"], r.created["t"]);
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["parts"], json!(2), "{v}");
    assert_eq!(v["_written"]["created"].as_array().map(Vec::len), Some(3), "{v}");
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    let ends = |id: Uuid, end: &'static str| {
        let admin = &env.admin;
        async move { admin.ends(id, end, 10, 0).await.unwrap().into_iter().map(|s| s.id).collect::<Vec<Uuid>>() }
    };
    let twigs = ends(c, "twigs").await;
    let notes = ends(c, "notes").await;
    assert_eq!((twigs.len(), notes.len()), (1, 1));
    assert_eq!(ends(notes[0], "noteTwigs").await, twigs, "the same clone hangs at the clone of the note");
    assert_eq!(ends(twigs[0], "note").await, notes);
    assert!(![d, n, t].contains(&twigs[0]) && !notes.contains(&n));
    assert_eq!(ends(n, "noteTwigs").await, vec![t]);
}

/// A clone takes at most so many parts and so many links (bounds made small for the test): 409
/// `clone.too_many_parts`, `clone.too_many_links`, with `params.max`.
#[tokio::test]
async fn a_clone_is_bounded_in_parts_and_links() {
    let env = env().await;
    let (d, _, pages) = env.doc().await;
    let mut o = Order::new();
    o.link("c:Doc.first", d, pages[0]);
    env.admin.order(&o).await.unwrap();
    // the document holds two links taken over (topic, first page), the pages none
    env.store.set_test_clone_caps(Some((1, 10)));
    let e = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["max"].clone()), ("clone.too_many_parts".to_string(), json!(1)), "{e:?}");
    env.store.set_test_clone_caps(Some((10, 1)));
    let e = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap_err();
    assert_eq!((err_id(&e), params(&e)["max"].clone()), ("clone.too_many_links".to_string(), json!(1)), "{e:?}");
    env.store.set_test_clone_caps(Some((2, 2)));
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(d, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["parts"], json!(2), "{v}");
    env.store.set_test_clone_caps(None);
}

/// A type the caller cannot read that the model puts on every object of a type taken over
/// (`@imprintsOn`) comes along without its values and the links it holds, and counts in
/// `omitted.unreadable`.
#[tokio::test]
async fn an_imprinted_type_the_caller_cannot_read_comes_along_empty_and_counts() {
    let env = env().await;
    let account = env.make("c:Topic", "revenue").await;
    let mut o = Order::new();
    o.create("f", None, json!({"c:Fee": {"title": "fee"}, "c3:Posting": {"code": "4711"}}));
    o.link("c3:Posting.account", "f", account);
    let f = env.admin.order(&o).await.unwrap().created["f"];
    let fees = env.user(&["c:fees"]).await;
    let v = fees.post_value("/orders", &json!({"ops": [clone_op(f, "c", None)]})).await.unwrap();
    assert_eq!(
        v["cloned"]["c"],
        json!({"from": f, "parts": 0, "omitted": {"unreadable": 1, "deletedLinks": [], "noClone": [], "prerequisite": []}}),
        "{v}"
    );
    let c = Uuid::parse_str(v["created"]["c"].as_str().unwrap()).unwrap();
    let o = env.admin.get_object(c, None).await.unwrap();
    assert_eq!(types(&o), vec!["c3:Posting".to_string(), "c:Fee".to_string()], "the model puts the posting on every fee");
    assert_eq!(attr(&o, "c3:Posting", "code"), Value::Null, "its values stay with the source");
    assert!(env.admin.ends(c, "account", 10, 0).await.unwrap().is_empty(), "and the links it holds");
    // the admin reads everything: nothing is left out
    let v = env.admin.post_value("/orders", &json!({"ops": [clone_op(f, "c", None)]})).await.unwrap();
    assert_eq!(v["cloned"]["c"]["omitted"]["unreadable"], json!(0), "{v}");
}

/// The link of a clone to its source protects the source like any reference: deleting the
/// source is refused with `object.referenced`, naming `clonedFrom` at the clone, until the clone
/// unlinks it. Deleting a clone and its source together is fine.
#[tokio::test]
async fn a_clone_protects_its_source_until_it_unlinks() {
    let env = env().await;
    let x = env.make("c:Topic", "source").await;
    let mut o = Order::new();
    o.clone_object("c", x, None);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    let mut del = Order::new();
    del.delete(x);
    let e = env.admin.order(&del).await.unwrap_err();
    assert_eq!(err_id(&e), "object.referenced", "{e:?}");
    let p = params(&e);
    // the type of the clone, not `*`: `base:clonedFrom` is held by any object
    assert_eq!(p["blockers"], json!([{"object": c, "type": "c:Topic", "field": "clonedFrom", "target": x}]), "{e:?}");
    assert_eq!((p["total"].clone(), p["more_hidden"].clone()), (json!(1), json!(false)), "{e:?}");
    env.admin.post_value("/orders", &json!({"ops": [{"op": "unlink", "id": c, "end": "clonedFrom"}]})).await.unwrap();
    env.admin.order(&del).await.unwrap();
    assert_eq!(err_id(&env.admin.get_object(x, None).await.unwrap_err()), "object.not_found");
    // the source and its clone in one order
    let y = env.make("c:Topic", "source two").await;
    let mut o = Order::new();
    o.clone_object("c", y, None);
    let cy = env.admin.order(&o).await.unwrap().created["c"];
    let mut both = Order::new();
    both.delete(y);
    both.delete(cy);
    env.admin.order(&both).await.unwrap();
}

/// An order that deletes a target and in the same order unlinks the live holder's link to it is
/// accepted: the check runs on the end state.
#[tokio::test]
async fn deleting_a_target_and_unlinking_its_holder_in_one_order() {
    let env = env().await;
    let t = env.make("c:Topic", "target").await;
    let mut o = Order::new();
    o.create("d", None, json!({"c:Doc": {"title": "holder"}}));
    o.link("c:Doc.topic", "d", t);
    let d = env.admin.order(&o).await.unwrap().created["d"];
    let mut del = Order::new();
    del.delete(t);
    assert_eq!(err_id(&env.admin.order(&del).await.unwrap_err()), "object.referenced");
    env.admin
        .post_value("/orders", &json!({"ops": [{"op": "delete", "id": t}, {"op": "unlink", "id": d, "end": "topic", "target": t}]}))
        .await
        .unwrap();
    assert_eq!(err_id(&env.admin.get_object(t, None).await.unwrap_err()), "object.not_found");
    assert!(env.admin.ends(d, "topic", 10, 0).await.unwrap().is_empty());
    assert!(env.admin.get_object(d, None).await.is_ok(), "the holder stays");
}

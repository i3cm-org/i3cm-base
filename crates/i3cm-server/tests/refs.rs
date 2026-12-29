//! Directed references: each end is a datum of its object or a lookup. Linking needs write on
//! a datum end and read on a lookup end; only objects at datum ends get a version.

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
                    let url = db.database("refs_test").await.unwrap();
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

/// The kernel catalog plus a module `r`: documents filed under topics (a lookup at the topic),
/// and partners (`@mutual`: both ends are data).
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let ty = |name: &str| {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap()
    };
    c.types.push(ty("r:Doc"));
    c.types.push(ty("r:Topic"));
    c.references.push(
        serde_json::from_value(json!({"name": "r:Doc.topic", "holder": {"type": "r:Doc", "end": "topic", "min": 0, "max": 1},
            "target": {"type": "r:Topic", "end": "docs", "min": 0, "max": 2}, "partOf": false, "ordered": false}))
        .unwrap(),
    );
    c.references.push(
        serde_json::from_value(json!({"name": "r:Doc.partner", "holder": {"type": "r:Doc", "end": "partner", "min": 0, "max": 1},
            "target": {"type": "r:Topic", "end": "partners", "min": 0, "max": null}, "partOf": false, "ordered": false, "mutual": true}))
        .unwrap(),
    );
    c.references.push(
        serde_json::from_value(json!({"name": "r:Doc.watchers", "holder": {"type": "r:Doc", "end": "watchers", "min": 0, "max": null},
            "target": {"type": "base:Carrier", "end": "watchedDocs", "min": 0, "max": null}, "partOf": false, "ordered": false}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "r", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": [
            {"name": "r:doc-writer", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["r:Doc"], "room": "root"},
                {"sign": "+", "art": ["read"], "types": ["r:Topic"], "room": "root"}]},
            {"name": "r:topic-writer", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["r:Topic"], "room": "root"},
                {"sign": "+", "art": ["read"], "types": ["r:Doc"], "room": "root"}]},
            {"name": "r:blind-doc-writer", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["r:Doc"], "room": "root"}]},
            {"name": "r:both-writer", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["r:Doc", "r:Topic"], "room": "root"}]}
        ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-refs-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), base }
}

impl Env {
    /// A person with a login and one profile; returns its client.
    async fn user(&self, profile: &str) -> Client {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": profile}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        self.admin.assign(profile, id).await.unwrap();
        let tok = self.admin.create_token(id).await.unwrap();
        Client::new(&self.base, &tok)
    }

    async fn make(&self, t: &str, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("x", None, json!({t: {"title": title}}));
        self.admin.order(&o).await.unwrap().created["x"]
    }
}

fn err_id(e: i3cm_client::ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

/// 105: linking needs write at the datum end and read at the lookup end; unlinking needs no read
/// at the lookup end; `@mutual` needs write at both ends.
#[tokio::test]
async fn datum_and_lookup_ends() {
    let env = env().await;
    let doc = env.make("r:Doc", "d").await;
    let topic = env.make("r:Topic", "t").await;

    // write on the target alone does not link: the holder's end is the datum
    let tw = env.user("r:topic-writer").await;
    let mut o = Order::new();
    o.link("r:Doc.topic", doc, topic);
    assert_eq!(err_id(tw.order(&o).await.unwrap_err()), "rights.denied", "only the target written");

    // write on the doc without read on the topic: the lookup end needs read, and an object the
    // caller cannot read does not exist for it
    let blind = env.user("r:blind-doc-writer").await;
    assert_eq!(err_id(blind.order(&o).await.unwrap_err()), "object.not_found", "lookup end not readable");

    // write on the doc and read on the topic links
    let dw = env.user("r:doc-writer").await;
    let link = dw.order(&o).await.unwrap().links[0];

    // unlinking needs nothing at the lookup end: the blind writer ends it
    let mut u = Order::new();
    u.unlink("r:Doc.topic", link);
    blind.order(&u).await.unwrap();

    // `@mutual`: write at both ends
    let mut m = Order::new();
    m.link("r:Doc.partner", doc, topic);
    assert_eq!(err_id(dw.order(&m).await.unwrap_err()), "rights.denied", "mutual needs write on the topic too");
    assert_eq!(err_id(tw.order(&m).await.unwrap_err()), "rights.denied", "mutual needs write on the doc too");
    let bw = env.user("r:both-writer").await;
    let plink = bw.order(&m).await.unwrap().links[0];
    let mut mu = Order::new();
    mu.unlink("r:Doc.partner", plink);
    assert_eq!(err_id(dw.order(&mu).await.unwrap_err()), "rights.denied", "unlinking a mutual end needs write on it");
    bw.order(&mu).await.unwrap();
}

/// Ending the links at an empty end: someone who may not read the object learns nothing and
/// changes nothing (the same answer as for a missing object, no new version); for someone who may
/// end links there it is a no-op without a new version.
#[tokio::test]
async fn unlinking_an_empty_end_needs_the_rights_and_changes_nothing() {
    let env = env().await;
    let doc = env.make("r:Doc", "d").await;
    let topic = env.make("r:Topic", "t").await;
    let version = |id: Uuid| {
        let admin = env.admin.clone();
        async move { admin.get_object(id, None).await.unwrap().version }
    };
    let (doc_v, topic_v) = (version(doc).await, version(topic).await);
    let unlink_end = |id: Uuid, end: &str| Order { ops: vec![json!({"op": "unlink", "id": id, "end": end})], ..Default::default() };

    // an account without assignments
    let mut o = Order::new();
    o.create(
        "p",
        None,
        json!({"base:Person": {"lastName": "nobody"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
    );
    let p = env.admin.order(&o).await.unwrap().created["p"];
    let nobody = Client::new(&env.base, &env.admin.create_token(p).await.unwrap());
    for (id, end) in [(doc, "topic"), (topic, "docs"), (doc, "no-such-end"), (Uuid::new_v4(), "topic")] {
        let e = err_id(nobody.order(&unlink_end(id, end)).await.unwrap_err());
        assert_eq!(e, "object.not_found", "{id} {end}");
    }
    assert_eq!((version(doc).await, version(topic).await), (doc_v, topic_v), "no new version");

    // a reader without write: the datum end needs write, as for a populated end
    let tw = env.user("r:topic-writer").await;
    assert_eq!(err_id(tw.order(&unlink_end(doc, "topic")).await.unwrap_err()), "rights.denied");

    // who may end links there: a no-op, no new version
    let dw = env.user("r:doc-writer").await;
    dw.order(&unlink_end(doc, "topic")).await.unwrap();
    dw.order(&unlink_end(topic, "docs")).await.unwrap();
    assert_eq!((version(doc).await, version(topic).await), (doc_v, topic_v), "an empty end changes nothing");

    // a populated end still ends its links, with a new version of the datum end
    let mut l = Order::new();
    l.link("r:Doc.topic", doc, topic);
    dw.order(&l).await.unwrap();
    let linked = version(doc).await;
    dw.order(&unlink_end(doc, "topic")).await.unwrap();
    assert!(version(doc).await > linked, "ending a link gives the datum end a version");
    assert!(env.admin.ends(doc, "topic", 10, 0).await.unwrap().is_empty());

    // someone else's write lock on the doc does not show through to who cannot read it
    let lock: Value = dw.post_value("/locks", &json!({"objects": [doc], "ttl": 60})).await.unwrap();
    assert!(lock["lock"].is_string(), "lock taken: {lock}");
    assert_eq!(err_id(nobody.order(&unlink_end(doc, "topic")).await.unwrap_err()), "object.not_found", "a lock shows through");
    assert_eq!(err_id(tw.order(&unlink_end(doc, "topic")).await.unwrap_err()), "lock.held", "a reader sees the lock");
}

/// 106: an incoming link at a lookup end does not change the target's version, is not stopped by
/// a write lock of someone else on it, and does not show in its versions; the cardinality of the
/// lookup end is still checked on the end state.
#[tokio::test]
async fn no_version_at_the_lookup_end() {
    let env = env().await;
    let doc = env.make("r:Doc", "d").await;
    let topic = env.make("r:Topic", "t").await;
    let before = env.admin.get_object(topic, None).await.unwrap().version;
    let doc_before = env.admin.get_object(doc, None).await.unwrap().version;

    // someone else holds a write lock on the topic
    let tw = env.user("r:topic-writer").await;
    let lock: Value = tw.post_value("/locks", &json!({"objects": [topic], "ttl": 60})).await.unwrap();
    assert!(lock["lock"].is_string(), "lock taken: {lock}");

    let dw = env.user("r:doc-writer").await;
    let mut o = Order::new();
    o.link("r:Doc.topic", doc, topic);
    let link = dw.order(&o).await.unwrap().links[0];
    assert_eq!(env.admin.get_object(topic, None).await.unwrap().version, before, "the lookup end keeps its version");
    assert!(env.admin.get_object(doc, None).await.unwrap().version > doc_before, "the datum end gets a version");
    let versions = env.admin.versions(topic).await.unwrap();
    assert_eq!(versions.len(), 1, "the topic's versions show only its creation: {versions:?}");

    let mut u = Order::new();
    u.unlink("r:Doc.topic", link);
    dw.order(&u).await.unwrap();
    assert_eq!(env.admin.get_object(topic, None).await.unwrap().version, before, "ending the link gives no version either");

    // the lookup end's cardinality (at most two docs) holds on the end state
    let d2 = env.make("r:Doc", "d2").await;
    let d3 = env.make("r:Doc", "d3").await;
    let mut o = Order::new();
    o.link("r:Doc.topic", doc, topic).link("r:Doc.topic", d2, topic).link("r:Doc.topic", d3, topic);
    assert_eq!(err_id(env.admin.order(&o).await.unwrap_err()), "integrity.violated");

    // a mutual end is a datum: someone else's write lock stops the link, and it gets a version
    let mut m = Order::new();
    m.link("r:Doc.partner", doc, topic);
    let e = err_id(env.admin.order(&m).await.unwrap_err());
    assert!(e.starts_with("lock."), "the locked topic is a datum end of a mutual reference: {e}");
    let t2 = env.make("r:Topic", "t2").await;
    let tb = env.admin.get_object(t2, None).await.unwrap().version;
    let mut m = Order::new();
    m.link("r:Doc.partner", doc, t2);
    env.admin.order(&m).await.unwrap();
    assert!(env.admin.get_object(t2, None).await.unwrap().version > tb, "a mutual end gets a version");
}

/// 107: every end in the catalog and in the type description names its kind.
#[tokio::test]
async fn catalog_names_the_kind_of_each_end() {
    let env = env().await;
    let cat = env.admin.get_q_value("/catalog", &[]).await.unwrap();
    for r in cat["references"].as_array().unwrap() {
        for side in ["holder", "target"] {
            let k = r[side]["kind"].as_str().unwrap_or_default();
            assert!(k == "datum" || k == "lookup", "{} {side}: {k:?}", r["name"]);
        }
        assert_eq!(r["holder"]["kind"], "datum", "the declaring end is a datum: {}", r["name"]);
    }
    let find = |name: &str| cat["references"].as_array().unwrap().iter().find(|r| r["name"] == name).cloned().unwrap();
    assert_eq!(find("r:Doc.topic")["target"]["kind"], "lookup");
    assert_eq!(find("r:Doc.partner")["target"]["kind"], "datum");
    let t = env.admin.get_q_value("/types/r:Topic", &[]).await.unwrap();
    let kinds: Vec<(String, String)> = t["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].as_str().unwrap().to_string(), r["target"]["kind"].as_str().unwrap().to_string()))
        .collect();
    assert!(kinds.contains(&("r:Doc.topic".into(), "lookup".into())), "{kinds:?}");
    assert!(kinds.contains(&("r:Doc.partner".into(), "datum".into())), "{kinds:?}");
}

/// Orders linking to the same lookup end at once are counted one after the other: of eight
/// orders that each link a new document to a topic with room for two, exactly two commit.
#[tokio::test]
async fn concurrent_links_respect_the_lookup_end_cardinality() {
    let env = env().await;
    let topic = env.make("r:Topic", "full").await;
    let mut docs = vec![];
    for i in 0..8 {
        docs.push(env.make("r:Doc", &format!("d{i}")).await);
    }
    let orders = docs.iter().map(|d| {
        let admin = &env.admin;
        let mut o = Order::new();
        o.link("r:Doc.topic", *d, topic);
        async move { admin.order(&o).await }
    });
    let results = futures_util::future::join_all(orders).await;
    let ok = results.iter().filter(|r| r.is_ok()).count();
    for r in results.into_iter().filter_map(|r| r.err()) {
        let id = err_id(r);
        assert!(id == "integrity.violated" || id == "order.retry", "unexpected refusal: {id}");
    }
    assert_eq!(ok, 2, "the lookup end takes two links");
}

/// The caller's own groups (and account) need no read right as the target of an unlink by end,
/// as for a link: a writer of the document who cannot read its group takes it off.
#[tokio::test]
async fn unlink_by_end_takes_the_own_group_without_reading_it() {
    let env = env().await;
    let doc = env.make("r:Doc", "watched").await;
    let dw = env.user("r:blind-doc-writer").await;
    let me = dw.me().await.unwrap().id;
    let mut o = Order::new();
    o.create("g", None, json!({"base:Group": {"name": "watchers"}}));
    o.create("k", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "k", "g");
    o.link("base:GroupMembership.member", "k", me);
    let group = env.admin.order(&o).await.unwrap().created["g"];
    assert_eq!(err_id(dw.get_object(group, None).await.unwrap_err()), "object.not_found", "the own group is not readable");
    let mut o = Order::new();
    o.link("r:Doc.watchers", doc, group);
    dw.order(&o).await.unwrap();
    let unlink = Order { ops: vec![json!({"op": "unlink", "id": doc, "end": "watchers", "target": group})], ..Default::default() };
    dw.order(&unlink).await.unwrap();
    let e = env.admin.order(&unlink).await.unwrap_err();
    assert_eq!(err_id(e), "reference.not_found", "the link is gone");
}

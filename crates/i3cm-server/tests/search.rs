//! Full-text search: the index follows every committed write, the search shows only what the
//! caller may read, the index is rebuilt in batches, and `grep -w` narrows its files with it.

use i3cm_client::{Client, Order, SearchQuery};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::sync::OnceLock;
use uuid::Uuid;

static DB_URL: OnceLock<String> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>> =
    std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

/// Stop the embedded PostgreSQL when the test binary exits.
extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = std::process::Command::new(&pg_ctl)
            .args(["stop", "-m", "immediate", "-D"])
            .arg(&data)
            .output();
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
                    let url = db.database("search_test").await.unwrap();
                    let st = db.pg.settings();
                    *PG_STOP.lock().unwrap() =
                        Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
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

/// The kernel catalog plus a module `s`: wiki pages (display name from the title, a searchable
/// status, a code that is not searchable; a text, a derived text and a text left out of the
/// search), sub-pages extending pages (a searchable attribute of their own), notes as parts of a
/// page, and memos attached to pages.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog())
        .expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let at = |n: &str, searchable: Option<&str>| {
        let mut a = json!({"name": n, "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false});
        if let Some(w) = searchable {
            a["searchable"] = json!(w);
        }
        a
    };
    let ty = |name: &str, attrs: Value, requires: &[&str], texts: &[&str]| {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null, "attributes": attrs,
            "requires": {"mode": "any", "types": requires}, "imprintsOn": [], "brings": [], "content": null, "textTypes": texts}))
        .unwrap()
    };
    c.types.push(ty(
        "s:Page",
        json!([at("title", None), at("status", Some("B")), at("code", None)]),
        &[],
        &["s:body", "s:render", "s:secret"],
    ));
    let mut sub: i3cm_core::catalog::TypeDef =
        ty("s:SubPage", json!([at("sub", Some("B"))]), &[], &[]);
    sub.extends = Some("s:Page".into());
    c.types.push(sub);
    c.types
        .push(ty("s:Note", json!([at("title", Some("A"))]), &[], &[]));
    c.types.push(ty(
        "s:Memo",
        json!([at("memo", Some("B"))]),
        &["s:Page"],
        &["s:memotext"],
    ));
    for (name, owner, derived, search) in [
        ("s:body", "s:Page", false, true),
        ("s:render", "s:Page", true, true),
        ("s:secret", "s:Page", false, false),
        ("s:memotext", "s:Memo", false, true),
    ] {
        let mut t = json!({"name": name, "mediaType": "text/markdown", "owner": owner, "grep": true, "derived": derived});
        if !search {
            t["search"] = json!(false);
        }
        c.text_types.push(serde_json::from_value(t).unwrap());
    }
    c.references.push(
        serde_json::from_value(json!({"name": "s:Note.page", "holder": {"type": "s:Note", "end": "page", "min": 0, "max": 1},
            "target": {"type": "s:Page", "end": "notes", "min": 0, "max": null}, "partOf": true, "ordered": false}))
        .unwrap(),
    );
    let plus = |art: &[&str], types: &[&str], room: &str| json!({"sign": "+", "art": art, "types": types, "room": room});
    let block = |art: &[&str], types: &[&str]| json!({"sign": "block", "art": art, "types": types, "room": "root"});
    c.modules.push(
        serde_json::from_value(json!({"name": "s", "requires": ["base"], "rooms": ["sa", "sb"], "mandatory": true,
            "i18n": {"en": "s-Page-name = { $title }\ns-Note-name = { $title }\n"},
            "aspects": [{"name": "s:pages", "entry": {"type": "s:Page", "groupBy": []},
                "nodes": {"s:Page": {"attributes": [], "subNodes": [], "files": [{"name": "body.md", "path": "_texts.`s:body`"}], "tabs": [], "functions": [], "filesFirst": true}}}],
            "profiles": [
                {"name": "s:reader", "rights": [plus(&["read"], &["s:Page", "s:SubPage", "s:Note", "s:Memo"], "root")]},
                {"name": "s:subpage-reader", "rights": [plus(&["read"], &["s:SubPage"], "root")]},
                {"name": "s:page-reader", "rights": [plus(&["read"], &["s:Page"], "root")]},
                {"name": "s:sa-reader", "rights": [plus(&["read"], &["s:Page"], "sa")]},
                {"name": "s:notes-blocked", "rights": [plus(&["read"], &["s:Page", "s:Note"], "root"), block(&["read"], &["s:Note"])]}
            ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    store: Store,
    tenant: Uuid,
    name: String,
    rooms: std::collections::BTreeMap<String, Uuid>,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-search-{}", Uuid::new_v4())))
        .unwrap();
    let name = format!("t-{}", Uuid::new_v4());
    let init = store.init_tenant(&name, "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    let rooms = admin.rooms().await.unwrap();
    Env {
        admin,
        base,
        store,
        tenant: init.tenant,
        name,
        rooms,
    }
}

async fn sql() -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(conn);
    c
}

/// Run open rebuilds until those of the tenant are done (but `poisoned`): another test may run a
/// batch of them at the same moment.
async fn rebuilt(e: &Env) {
    let c = sql().await;
    for _ in 0..200 {
        e.store.reindex_all().await.unwrap();
        let open: bool = c
            .query_one("SELECT EXISTS (SELECT 1 FROM search_state WHERE tenant_id=$1 AND scope <> 'poisoned' AND finished_at IS NULL)", &[&e.tenant])
            .await
            .unwrap()
            .get(0);
        if !open {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the rebuilds of the tenant did not finish");
}

fn q(text: &str) -> SearchQuery {
    // every type counts here; the default views decide what counts without `all` (defaultview.rs)
    SearchQuery {
        q: text.into(),
        all: true,
        ..Default::default()
    }
}

/// The ids of the hits of a search (one page).
async fn ids(c: &Client, query: SearchQuery) -> Vec<Uuid> {
    let page = c.search(&query).await.unwrap();
    page.body["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

impl Env {
    async fn user(&self, profile: &str, room: Option<Uuid>) -> Client {
        let mut o = Order::new();
        o.create("p", None, json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}));
        let id = self.admin.order(&o).await.unwrap().created["p"];
        match room {
            Some(r) => self.admin.assign_in(profile, id, r).await.unwrap(),
            None => self.admin.assign(profile, id).await.unwrap(),
        };
        let tok = self.admin.create_token(id).await.unwrap();
        Client::new(&self.base, &tok)
    }

    async fn page(&self, room: Option<Uuid>, attrs: Value, body: Option<&str>) -> Uuid {
        let mut o = Order::new();
        o.create("p", room, json!({"s:Page": attrs}));
        if let Some(b) = body {
            o.text("p", "s:body", b);
        }
        self.admin.order(&o).await.unwrap().created["p"]
    }
}

/// A page is found by a word of its text together with the value of a searchable attribute,
/// not with another value; a write through the file of a view moves the hit along.
#[tokio::test]
async fn wiki_pages_are_found_by_text_and_attribute() {
    let e = env().await;
    let p = e
        .page(
            None,
            json!({"title": "Garden", "status": "draft", "code": "kxq"}),
            Some("The zucchini grows fast."),
        )
        .await;
    assert_eq!(ids(&e.admin, q("zucchini draft")).await, vec![p]);
    assert_eq!(ids(&e.admin, q("zucchini final")).await, Vec::<Uuid>::new());
    assert_eq!(
        ids(&e.admin, q("garden")).await,
        vec![p],
        "the display name is searched"
    );
    assert_eq!(
        ids(&e.admin, q("kxq")).await,
        Vec::<Uuid>::new(),
        "an attribute without @searchable is not"
    );
    let page = e.admin.search(&q("zucchini")).await.unwrap();
    assert!(
        page.body["hits"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("**zucchini**"),
        "{}",
        page.body
    );
    assert_eq!(page.body["total"], 1);
    assert_eq!(page.body["complete"], true);
    // the page through its file in the view
    let nodes = e.admin.aspect_children("s:pages", "").await.unwrap();
    let node = nodes
        .iter()
        .find(|n| n.display_name == "Garden")
        .unwrap()
        .node
        .clone();
    e.admin
        .put_aspect_file(
            "s:pages",
            &node,
            "body.md",
            b"Now the pumpkin grows.".to_vec(),
        )
        .await
        .unwrap();
    assert_eq!(ids(&e.admin, q("pumpkin")).await, vec![p]);
    assert_eq!(ids(&e.admin, q("zucchini")).await, Vec::<Uuid>::new());
    // derived texts are found, texts with @noSearch are not
    let mut o = Order::new();
    o.text(p, "s:render", "rendered quince")
        .text(p, "s:secret", "hidden walnut");
    e.admin.order(&o).await.unwrap();
    assert_eq!(ids(&e.admin, q("quince")).await, vec![p]);
    assert_eq!(ids(&e.admin, q("walnut")).await, Vec::<Uuid>::new());
}

/// Hits and counts hold only what the caller may read: a room it cannot see, a part through its
/// whole, a block, a type it cannot read, a placement taken away.
#[tokio::test]
async fn hits_and_counts_follow_the_rights() {
    let e = env().await;
    let (sa, sb) = (e.rooms["sa"], e.rooms["sb"]);
    let in_a = e
        .page(Some(sa), json!({"title": "alpha"}), Some("shared marmot"))
        .await;
    let in_b = e
        .page(Some(sb), json!({"title": "beta"}), Some("shared marmot"))
        .await;
    let sa_reader = e.user("s:sa-reader", None).await;
    let page = sa_reader.search(&q("marmot")).await.unwrap();
    assert_eq!(
        (
            page.body["total"].clone(),
            ids(&sa_reader, q("marmot")).await
        ),
        (json!(1), vec![in_a])
    );
    let only_b = sa_reader.search(&q("beta")).await.unwrap();
    assert_eq!(
        only_b.body["total"], 0,
        "a foreign room: nothing, not even a count"
    );
    let _ = in_b;
    // a note as part of a page: read through the whole; a block takes it away
    let mut o = Order::new();
    o.create("n", None, json!({"s:Note": {"title": "lynx note"}}))
        .link("s:Note.page", "n", in_a);
    let note = e.admin.order(&o).await.unwrap().created["n"];
    let reader = e.user("s:page-reader", None).await;
    assert_eq!(
        ids(&reader, q("lynx")).await,
        vec![note],
        "a part through its whole"
    );
    let blocked = e.user("s:notes-blocked", None).await;
    assert_eq!(
        ids(&blocked, q("lynx")).await,
        Vec::<Uuid>::new(),
        "blocked"
    );
    // a type the caller cannot read: no hit and no snippet through it
    let mut o = Order::new();
    o.attach(in_a, "s:Memo", json!({"memo": "osprey"}))
        .text(in_a, "s:memotext", "osprey osprey");
    e.admin.order(&o).await.unwrap();
    assert_eq!(ids(&reader, q("osprey")).await, Vec::<Uuid>::new());
    let page = reader.search(&q("marmot")).await.unwrap();
    assert!(!page.body.to_string().contains("osprey"), "{}", page.body);
    let full = e.user("s:reader", None).await;
    assert_eq!(ids(&full, q("osprey")).await, vec![in_a]);
    // the placement in room sa goes: no hit, the index untouched
    let c = sql().await;
    let before: i64 = c
        .query_one(
            "SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2",
            &[&e.tenant, &in_a],
        )
        .await
        .unwrap()
        .get(0);
    let mut o = Order::new();
    o.move_to(in_a, sb);
    e.admin.order(&o).await.unwrap();
    assert_eq!(ids(&sa_reader, q("marmot")).await, Vec::<Uuid>::new());
    let after: i64 = c
        .query_one(
            "SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2",
            &[&e.tenant, &in_a],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(before, after);
}

/// `room` returns the objects placed in that room or below.
#[tokio::test]
async fn the_room_filter_takes_the_rooms_below() {
    let e = env().await;
    let sa = e.rooms["sa"];
    let mut o = Order::new();
    o.create(
        "r",
        Some(sa),
        json!({"base:Room": {"name": format!("below-{}", Uuid::new_v4().simple())}}),
    );
    let below = e.admin.order(&o).await.unwrap().created["r"];
    let top = e.page(Some(sa), json!({"title": "top heron"}), None).await;
    let deep = e
        .page(Some(below), json!({"title": "deep heron"}), None)
        .await;
    let other = e
        .page(Some(e.rooms["sb"]), json!({"title": "other heron"}), None)
        .await;
    let mut got = ids(
        &e.admin,
        SearchQuery {
            room: Some(sa),
            ..q("heron")
        },
    )
    .await;
    got.sort();
    let mut want = vec![top, deep];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(
        ids(
            &e.admin,
            SearchQuery {
                room: Some(below),
                ..q("heron")
            }
        )
        .await,
        vec![deep]
    );
    assert_eq!(ids(&e.admin, q("heron")).await.len(), 3);
    let _ = other;
}

/// The index holds the current state of objects that are not deleted; detaching a type takes
/// its row, attaching brings one; a purge leaves no row.
#[tokio::test]
async fn deleted_detached_attached_and_purged() {
    let e = env().await;
    let p = e.page(None, json!({"title": "badger"}), None).await;
    let c = sql().await;
    let rows = |t: &'static str| {
        let c = &c;
        let (tenant, p) = (e.tenant, p);
        async move {
            c.query_one(
                "SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2 AND type=$3",
                &[&tenant, &p, &t],
            )
            .await
            .unwrap()
            .get::<_, i64>(0)
        }
    };
    let mut o = Order::new();
    o.attach(p, "s:Memo", json!({"memo": "ferret"}));
    e.admin.order(&o).await.unwrap();
    assert!(rows("s:Memo").await > 0, "attached: a row");
    assert_eq!(ids(&e.admin, q("ferret")).await, vec![p]);
    let mut o = Order::new();
    o.detach(p, "s:Memo");
    e.admin.order(&o).await.unwrap();
    assert_eq!(rows("s:Memo").await, 0, "detached: no row");
    assert_eq!(ids(&e.admin, q("ferret")).await, Vec::<Uuid>::new());
    // deleted: no hit; back (the state row restored): a hit, the index was not touched
    let mut o = Order::new();
    o.delete(p);
    e.admin.order(&o).await.unwrap();
    assert_eq!(ids(&e.admin, q("badger")).await, Vec::<Uuid>::new());
    assert!(rows("s:Page").await > 0);
    c.execute("UPDATE object_state SET deleted_at=NULL WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &p]).await.unwrap();
    assert_eq!(ids(&e.admin, q("badger")).await, vec![p]);
    // purged: no rows
    e.store
        .purge_object(&e.name, p, Some(&e.name), "test")
        .await
        .unwrap();
    let n: i64 = c
        .query_one(
            "SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2",
            &[&e.tenant, &p],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0);
}

/// An order that commits after a newer one (an older transaction) does not overwrite the newer
/// row: here the newer row is put in place by hand, then an ordinary order writes.
#[tokio::test]
async fn an_older_order_does_not_overwrite_a_newer_row() {
    let e = env().await;
    let p = e.page(None, json!({"title": "alpha"}), None).await;
    let c = sql().await;
    c.execute(
        "UPDATE search_doc SET updated_txn = 9000000000000000, tsv = to_tsvector('simple', 'sentinel') WHERE tenant_id=$1 AND object_id=$2 AND cfg='simple'",
        &[&e.tenant, &p],
    )
    .await
    .unwrap();
    let mut o = Order::new();
    o.update(p, json!({"s:Page": {"title": "beta"}}));
    e.admin.order(&o).await.unwrap();
    assert_eq!(
        ids(
            &e.admin,
            SearchQuery {
                cfg: Some("simple".into()),
                ..q("sentinel")
            }
        )
        .await,
        vec![p],
        "the newer row stays"
    );
    assert_eq!(
        ids(
            &e.admin,
            SearchQuery {
                cfg: Some("simple".into()),
                ..q("beta")
            }
        )
        .await,
        Vec::<Uuid>::new()
    );
}

/// Orders on the same object at the same time: the index ends with the last committed state.
#[tokio::test]
async fn concurrent_writes_leave_the_newest_state() {
    let e = env().await;
    let p = e
        .page(None, json!({"title": "race", "status": "s0"}), None)
        .await;
    for round in 0..5 {
        let mut tasks = vec![];
        for i in 0..8 {
            let c = e.admin.clone();
            tasks.push(tokio::spawn(async move {
                let mut o = Order::new();
                o.update(p, json!({"s:Page": {"status": format!("w{round}x{i}")}}));
                c.order(&o).await
            }));
        }
        for t in tasks {
            let _ = t.await.unwrap();
        }
        let now = e.admin.get_object(p, None).await.unwrap();
        let status = now
            .attr("status")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v[0].as_str().map(str::to_string))
            })
            .unwrap();
        assert_eq!(
            ids(&e.admin, q(&status)).await,
            vec![p],
            "round {round}: the current value {status}"
        );
        let c = sql().await;
        let stale: i64 = c
            .query_one(
                "SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2 AND type='s:Page' AND cfg='simple' AND NOT tsv @@ to_tsquery('simple', $3)",
                &[&e.tenant, &p, &status.to_lowercase()],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(stale, 0, "round {round}: no row with an older value");
    }
}

/// A text too long for one index row is cut, marked `truncated`, and still found.
#[tokio::test]
async fn very_long_texts_are_truncated() {
    let e = env().await;
    // many distinct words: more than 1 MiB of lexemes and positions
    let mut text = String::from("needle ");
    let mut i: u64 = 0;
    while text.len() < 4 << 20 {
        text.push_str(&format!(
            "w{:x}{} ",
            i.wrapping_mul(0x9e37_79b9_7f4a_7c15),
            i
        ));
        i += 1;
    }
    let p = e.page(None, json!({"title": "long"}), Some(&text)).await;
    let page = e.admin.search(&q("needle")).await.unwrap();
    assert_eq!(
        page.body["hits"][0]["id"],
        json!(p),
        "{}",
        page.body["hits"]
    );
    assert_eq!(page.body["hits"][0]["truncated"], true);
}

/// A rebuild goes on where it stopped, reports progress until it is done, and keeps what was
/// written meanwhile.
#[tokio::test]
async fn a_rebuild_resumes_and_keeps_concurrent_writes() {
    let e = env().await;
    let mut pages = vec![];
    for i in 0..4 {
        pages.push(
            e.page(
                None,
                json!({"title": format!("rebuilt{i} kestrel"), "status": "old"}),
                None,
            )
            .await,
        );
    }
    pages.sort();
    let c = sql().await;
    c.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant])
        .await
        .unwrap();
    e.store
        .queue_reindex(e.tenant, None, true, true)
        .await
        .unwrap();
    let page = e.admin.search(&q("kestrel")).await.unwrap();
    assert_eq!(page.body["complete"], false, "{}", page.body);
    assert!(page.body["progress"].is_number(), "{}", page.body);
    // as if the process stopped after a batch that ended with the first page; a rebuild run of
    // a concurrent test may already have taken batches of this tenant: the row lock waits for
    // it, and what it built is dropped again
    let mut c = c;
    let tx = c.transaction().await.unwrap();
    tx.execute(
        "SELECT 1 FROM search_state WHERE tenant_id=$1 AND scope='' FOR UPDATE",
        &[&e.tenant],
    )
    .await
    .unwrap();
    tx.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant])
        .await
        .unwrap();
    tx.execute("UPDATE search_state SET cursor=$2, done=1, total=4, finished_at=NULL WHERE tenant_id=$1 AND scope=''", &[&e.tenant, &pages[0]]).await.unwrap();
    tx.commit().await.unwrap();
    // written while the rebuild is open
    let mut o = Order::new();
    o.update(pages[3], json!({"s:Page": {"status": "fresh"}}));
    e.admin.order(&o).await.unwrap();
    rebuilt(&e).await;
    let page = e.admin.search(&q("kestrel")).await.unwrap();
    assert_eq!(page.body["complete"], true, "{}", page.body);
    let mut got = ids(&e.admin, q("kestrel")).await;
    got.sort();
    assert_eq!(
        got,
        pages[1..].to_vec(),
        "resumed after the first page, not started again"
    );
    assert_eq!(ids(&e.admin, q("fresh")).await, vec![pages[3]]);
    assert_eq!(ids(&e.admin, q("old kestrel")).await.len(), 2);
}

/// Paging: the marker of the next page continues the ranking; a marker of another query is
/// refused.
#[tokio::test]
async fn pages_follow_the_marker() {
    let e = env().await;
    for i in 0..5 {
        e.page(
            None,
            json!({"title": format!("otter {i}")}),
            Some(&"otter ".repeat(i + 1)),
        )
        .await;
    }
    let first = e
        .admin
        .search(&SearchQuery {
            limit: Some(2),
            ..q("otter")
        })
        .await
        .unwrap();
    let mut seen: Vec<Value> = first.body["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].clone())
        .collect();
    let mut next = first.next.clone();
    while let Some(n) = next {
        let p = e
            .admin
            .search(&SearchQuery {
                limit: Some(2),
                after: Some(n),
                ..q("otter")
            })
            .await
            .unwrap();
        seen.extend(
            p.body["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["id"].clone()),
        );
        next = p.next;
    }
    assert_eq!(seen.len(), 5);
    seen.dedup();
    assert_eq!(seen.len(), 5);
    let err = e
        .admin
        .search(&SearchQuery {
            after: first.next.clone(),
            ..q("beaver")
        })
        .await
        .unwrap_err();
    assert_eq!(err.error_id(), Some("search.bad_cursor"));
    assert_eq!(
        e.admin.search(&q("  ")).await.unwrap_err().error_id(),
        Some("search.missing_query")
    );
    assert_eq!(
        e.admin
            .search(&SearchQuery {
                where_: Some("status = 'x'".into()),
                ..q("otter")
            })
            .await
            .unwrap_err()
            .error_id(),
        Some("search.where_needs_type")
    );
    let w = e
        .admin
        .search(&SearchQuery {
            types: Some("s:Page".into()),
            where_: Some("title = 'otter 3'".into()),
            ..q("otter")
        })
        .await
        .unwrap();
    assert_eq!(w.body["total"], 1, "{}", w.body);
}

/// The language configuration: with the German dictionary a compound word is found by its
/// part; without it `german` stands in and the answer says so.
#[tokio::test]
async fn compound_words_or_a_visible_fallback() {
    let e = env().await;
    let p = e
        .page(
            None,
            json!({"title": "Eingangsrechnung März"}),
            Some("Die Eingangsrechnung liegt vor."),
        )
        .await;
    let page = e.admin.search(&q("Rechnung")).await.unwrap();
    let fallback = page.body["warnings"]
        .as_array()
        .map(|w| w.iter().any(|x| x["id"] == "config.fallback"))
        .unwrap_or(false);
    let has_dict: bool = sql()
        .await
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_ts_config WHERE cfgname='german_compound')",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    if has_dict {
        assert!(!fallback, "{}", page.body);
        assert_eq!(ids(&e.admin, q("Rechnung")).await, vec![p]);
    } else {
        assert!(
            fallback,
            "without the dictionary the answer names the stand-in: {}",
            page.body
        );
        assert_eq!(
            ids(&e.admin, q("Eingangsrechnungen")).await,
            vec![p],
            "german stems the word"
        );
    }
    // a tenant may search with other configurations; an unknown one is refused
    let v = e.admin.set_search_configs(&["simple"]).await.unwrap();
    assert_eq!(v["configs"], json!(["simple"]));
    let err = e.admin.set_search_configs(&["nope_cfg"]).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.unknown_config"));
}

/// `grep -w` with one word reads the files the word index names; the answer is the same as
/// without the index (a second pattern turns it off).
#[tokio::test]
async fn grep_word_uses_the_index_and_answers_the_same() {
    let e = env().await;
    let words = [
        "Lark",
        "lark",
        "larks",
        "skylark",
        "lark_song",
        "LARK",
        "Lärche",
        "lark-wing",
        "x1lark",
        "lark1",
    ];
    for (i, w) in words.iter().enumerate() {
        for (j, v) in words.iter().enumerate().skip(i) {
            if (i + j) % 3 == 0 {
                e.page(
                    None,
                    json!({"title": format!("p{i}x{j}")}),
                    Some(&format!("one {w} two\n{v}.")),
                )
                .await;
            }
        }
    }
    // `²` and `₂` are no word characters for grep: `m` and `CO` are words here
    e.page(
        None,
        json!({"title": "area"}),
        Some("100 m² area, CO₂-output"),
    )
    .await;
    for w in [
        "lark", "Lark", "LARK", "larks", "Lärche", "lark1", "song", "m", "CO",
    ] {
        for icase in [false, true] {
            let mut opts = json!({"recursive": true, "word": true, "filesWithMatches": true, "ignoreCase": icase, "patterns": [w]});
            let with = e
                .admin
                .tool("grep", &json!({"paths": ["/s:pages"], "options": opts}))
                .await
                .unwrap();
            assert_eq!(with["prefilter"], "search", "{w}: {with}");
            opts["patterns"] = json!([w, "zzzzqqqq"]);
            let without = e
                .admin
                .tool("grep", &json!({"paths": ["/s:pages"], "options": opts}))
                .await
                .unwrap();
            assert_ne!(without["prefilter"], "search");
            assert_eq!(with["records"], without["records"], "{w} icase={icase}");
            if w == "m" || (w == "CO" && !icase) {
                assert!(
                    with["records"].as_array().is_some_and(|r| !r.is_empty()),
                    "{w}: {with}"
                );
            }
        }
    }
}

/// `where` reads the attributes of the one type named only where the caller may read that type
/// part of the object: a reader of a sub-type part learns nothing about the attributes of its
/// supertype through it.
#[tokio::test]
async fn where_reads_only_a_readable_type_part() {
    let e = env().await;
    let mut o = Order::new();
    o.create(
        "p",
        None,
        json!({"s:SubPage": {"title": "t", "code": "k1", "sub": "pelican"}}),
    );
    let p = e.admin.order(&o).await.unwrap().created["p"];
    let by = |t: &str, w: &str| SearchQuery {
        types: Some(t.into()),
        where_: Some(w.into()),
        ..q("pelican")
    };
    let sub = e.user("s:subpage-reader", None).await;
    assert_eq!(
        ids(&sub, q("pelican")).await,
        vec![p],
        "the sub-type part is readable"
    );
    for code in ["k1", "k2"] {
        let w = format!("code = '{code}'");
        assert_eq!(
            ids(&sub, by("s:Page", &w)).await,
            Vec::<Uuid>::new(),
            "{w} on the supertype"
        );
        assert_eq!(
            ids(&sub, by("s:SubPage", &w)).await,
            Vec::<Uuid>::new(),
            "{w} through the sub-type"
        );
        let page = sub.search(&by("s:Page", &w)).await.unwrap();
        assert_eq!(page.body["total"], 0, "{}", page.body);
    }
    assert_eq!(
        ids(&sub, by("s:SubPage", "sub = 'pelican'")).await,
        vec![p],
        "its own attributes"
    );
    let full = e.user("s:reader", None).await;
    assert_eq!(ids(&full, by("s:Page", "code = 'k1'")).await, vec![p]);
    assert_eq!(
        ids(&full, by("s:Page", "code = 'k2'")).await,
        Vec::<Uuid>::new()
    );
}

/// A long query and one with too many terms, also when they are joined by punctuation, are
/// refused.
#[tokio::test]
async fn long_queries_are_refused() {
    let e = env().await;
    let err = e.admin.search(&q(&"a".repeat(2000))).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.query_too_long"));
    let err = e
        .admin
        .search(&q(&vec!["w"; 40].join("/")))
        .await
        .unwrap_err();
    assert_eq!(err.error_id(), Some("search.too_many_terms"));
    e.admin.search(&q(&vec!["w"; 30].join("/"))).await.unwrap();
}

/// A rebuild whose batches fail waits and does not hold up the others; it is recorded.
#[tokio::test]
async fn a_failing_rebuild_does_not_block_the_others() {
    let e = env().await;
    let p = e.page(None, json!({"title": "grebe"}), None).await;
    let c = sql().await;
    // a rebuild that cannot write (its configuration does not exist), taken before the others
    c.execute("INSERT INTO search_state (tenant_id, scope, types, configs, first) VALUES ($1, 'poisoned', ARRAY['s:Page'], ARRAY['no_such_config'], true)", &[&e.tenant])
        .await
        .unwrap();
    c.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant])
        .await
        .unwrap();
    e.store
        .queue_reindex(e.tenant, Some(vec!["s:Page".into()]), false, true)
        .await
        .unwrap();
    rebuilt(&e).await;
    let mut recorded = false;
    for _ in 0..100 {
        let r = c
            .query_one("SELECT failures, last_error IS NOT NULL, retry_at IS NOT NULL, finished_at IS NULL FROM search_state WHERE tenant_id=$1 AND scope='poisoned'", &[&e.tenant])
            .await
            .unwrap();
        assert!(r.get::<_, bool>(3), "the failing rebuild stays open");
        if r.get::<_, i32>(0) >= 1 {
            assert!(r.get::<_, bool>(1) && r.get::<_, bool>(2));
            recorded = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(recorded, "the failure is recorded");
    c.execute(
        "DELETE FROM search_state WHERE tenant_id=$1 AND scope='poisoned'",
        &[&e.tenant],
    )
    .await
    .unwrap();
    assert_eq!(ids(&e.admin, q("grebe")).await, vec![p]);
}

/// While a rebuild of some types is open, the search says so and `grep -w` still finds the
/// texts of their objects the rebuild has not reached.
#[tokio::test]
async fn an_open_rebuild_of_some_types_is_visible() {
    let e = env().await;
    e.page(None, json!({"title": "stale"}), Some("one bittern two"))
        .await;
    let c = sql().await;
    // the rows are missing until the rebuild reaches them
    c.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant])
        .await
        .unwrap();
    e.store
        .queue_reindex(e.tenant, Some(vec!["s:Page".into()]), false, true)
        .await
        .unwrap();
    let page = e.admin.search(&q("anything")).await.unwrap();
    let still_open: bool = c
        .query_one(
            "SELECT finished_at IS NULL FROM search_state WHERE tenant_id=$1 AND scope='s:Page'",
            &[&e.tenant],
        )
        .await
        .unwrap()
        .get(0);
    if still_open {
        assert_eq!(page.body["rebuilding"], true, "{}", page.body);
    }
    let opts =
        json!({"recursive": true, "word": true, "filesWithMatches": true, "patterns": ["bittern"]});
    let got = e
        .admin
        .tool("grep", &json!({"paths": ["/s:pages"], "options": opts}))
        .await
        .unwrap();
    assert_eq!(got["records"].as_array().map(|r| r.len()), Some(1), "{got}");
    rebuilt(&e).await;
    let page = e.admin.search(&q("bittern")).await.unwrap();
    assert!(page.body.get("rebuilding").is_none(), "{}", page.body);
    assert_eq!(page.body["hits"].as_array().unwrap().len(), 1);
}

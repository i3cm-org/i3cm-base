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
                    let url = db.database("search_test").await.unwrap();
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

/// The kernel catalog plus a module `s`: wiki pages (display name from the title, a searchable
/// status, a code that is not searchable; a text, a derived text and a text left out of the
/// search), sub-pages extending pages (a searchable attribute of their own), notes as parts of a
/// page, memos attached to pages and plain links between pages; a view of the pages with a tab
/// of their notes, one grouped by status, and one with 250 files before the notes of a page;
/// named filters.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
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
    // `code` is indexed: the prefix comparison of the filter language has an index for it
    let mut code = at("code", None);
    code["indexed"] = json!(true);
    c.types.push(ty("s:Page", json!([at("title", None), at("status", Some("B")), code]), &[], &["s:body", "s:render", "s:secret"]));
    let mut sub: i3cm_core::catalog::TypeDef = ty("s:SubPage", json!([at("sub", Some("B"))]), &[], &[]);
    sub.extends = Some("s:Page".into());
    c.types.push(sub);
    c.types.push(ty("s:Note", json!([at("title", Some("A"))]), &[], &[]));
    c.types.push(ty("s:Memo", json!([at("memo", Some("B"))]), &["s:Page"], &["s:memotext"]));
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
    // more files than a block of the search reads, all of one object
    let many_files: Vec<Value> = (0..250).map(|i| json!({"name": format!("f{i:03}.md"), "path": "_texts.`s:body`"})).collect();
    // a plain link between pages (not a part: the rights of each page decide)
    c.references.push(
        serde_json::from_value(json!({"name": "s:Page.related", "holder": {"type": "s:Page", "end": "related", "min": 0, "max": null},
            "target": {"type": "s:Page", "end": "relatedBy", "min": 0, "max": null}, "partOf": false, "ordered": false}))
        .unwrap(),
    );
    let plus = |art: &[&str], types: &[&str], room: &str| json!({"sign": "+", "art": art, "types": types, "room": room});
    let block = |art: &[&str], types: &[&str]| json!({"sign": "block", "art": art, "types": types, "room": "root"});
    c.modules.push(
        serde_json::from_value(json!({"name": "s", "requires": ["base"], "rooms": ["sa", "sb"], "mandatory": true,
            "i18n": {"en": "s-Page-name = { $title }\ns-Note-name = { $title }\n"},
            "filters": [{"name": "s:drafts", "type": "s:Page", "where": "status = 'draft'"},
                {"name": "s:latest", "type": "s:Page", "where": "status = 'open'", "first": {"n": 1, "per": ["code"], "order": ["title desc"]}}],
            "aspects": [{"name": "s:pages", "entry": {"type": "s:Page", "groupBy": []},
                "nodes": {"s:Page": {"attributes": [], "subNodes": [], "files": [{"name": "body.md", "path": "_texts.`s:body`"}],
                    "tabs": [{"label": "notes", "path": "notes", "columns": [{"label": "title", "path": "title"}]}], "functions": [], "filesFirst": true}}},
                {"name": "s:bystatus", "entry": {"type": "s:Page", "groupBy": ["status"],
                    "groupTabs": [[{"label": "pages", "columns": [{"label": "status", "path": "status"}, {"label": "code", "path": "code"}]}]]},
                "nodes": {"s:Page": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "s:many", "entry": {"type": "s:Page", "groupBy": []},
                "nodes": {"s:Page": {"attributes": [], "subNodes": [{"label": "notes", "path": "notes"}], "files": many_files,
                    "tabs": [], "functions": [], "filesFirst": true}}}],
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
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    let rooms = admin.rooms().await.unwrap();
    Env { admin, base, store, tenant: init.tenant, name, rooms }
}

async fn sql() -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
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
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM search_state WHERE tenant_id=$1 AND scope <> 'poisoned' AND finished_at IS NULL)",
                &[&e.tenant],
            )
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
    SearchQuery { q: text.into(), all: true, ..Default::default() }
}

/// The ids of the hits of a search (one page).
async fn ids(c: &Client, query: SearchQuery) -> Vec<Uuid> {
    let page = c.search(&query).await.unwrap();
    page.body["hits"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap().parse().unwrap()).collect()
}

impl Env {
    async fn user(&self, profile: &str, room: Option<Uuid>) -> Client {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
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
    let p = e.page(None, json!({"title": "Garden", "status": "draft", "code": "kxq"}), Some("The zucchini grows fast.")).await;
    assert_eq!(ids(&e.admin, q("zucchini draft")).await, vec![p]);
    assert_eq!(ids(&e.admin, q("zucchini final")).await, Vec::<Uuid>::new());
    assert_eq!(ids(&e.admin, q("garden")).await, vec![p], "the display name is searched");
    assert_eq!(ids(&e.admin, q("kxq")).await, Vec::<Uuid>::new(), "an attribute without @searchable is not");
    let page = e.admin.search(&q("zucchini")).await.unwrap();
    assert!(page.body["hits"][0]["snippet"].as_str().unwrap().contains("**zucchini**"), "{}", page.body);
    assert_eq!(page.body["total"], 1);
    assert_eq!(page.body["complete"], true);
    // the page through its file in the view
    let nodes = e.admin.aspect_children("s:pages", "").await.unwrap();
    let node = nodes.iter().find(|n| n.display_name == "Garden").unwrap().node.clone();
    e.admin.put_aspect_file("s:pages", &node, "body.md", b"Now the pumpkin grows.".to_vec()).await.unwrap();
    assert_eq!(ids(&e.admin, q("pumpkin")).await, vec![p]);
    assert_eq!(ids(&e.admin, q("zucchini")).await, Vec::<Uuid>::new());
    // derived texts are found, texts with @noSearch are not
    let mut o = Order::new();
    o.text(p, "s:render", "rendered quince").text(p, "s:secret", "hidden walnut");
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
    let in_a = e.page(Some(sa), json!({"title": "alpha"}), Some("shared marmot")).await;
    let in_b = e.page(Some(sb), json!({"title": "beta"}), Some("shared marmot")).await;
    let sa_reader = e.user("s:sa-reader", None).await;
    let page = sa_reader.search(&q("marmot")).await.unwrap();
    assert_eq!((page.body["total"].clone(), ids(&sa_reader, q("marmot")).await), (json!(1), vec![in_a]));
    let only_b = sa_reader.search(&q("beta")).await.unwrap();
    assert_eq!(only_b.body["total"], 0, "a foreign room: nothing, not even a count");
    let _ = in_b;
    // a note as part of a page: read through the whole; a block takes it away
    let mut o = Order::new();
    o.create("n", None, json!({"s:Note": {"title": "lynx note"}})).link("s:Note.page", "n", in_a);
    let note = e.admin.order(&o).await.unwrap().created["n"];
    let reader = e.user("s:page-reader", None).await;
    assert_eq!(ids(&reader, q("lynx")).await, vec![note], "a part through its whole");
    let blocked = e.user("s:notes-blocked", None).await;
    assert_eq!(ids(&blocked, q("lynx")).await, Vec::<Uuid>::new(), "blocked");
    // a type the caller cannot read: no hit and no snippet through it
    let mut o = Order::new();
    o.attach(in_a, "s:Memo", json!({"memo": "osprey"})).text(in_a, "s:memotext", "osprey osprey");
    e.admin.order(&o).await.unwrap();
    assert_eq!(ids(&reader, q("osprey")).await, Vec::<Uuid>::new());
    let page = reader.search(&q("marmot")).await.unwrap();
    assert!(!page.body.to_string().contains("osprey"), "{}", page.body);
    let full = e.user("s:reader", None).await;
    assert_eq!(ids(&full, q("osprey")).await, vec![in_a]);
    // the placement in room sa goes: no hit, the index untouched
    let c = sql().await;
    let before: i64 =
        c.query_one("SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2", &[&e.tenant, &in_a]).await.unwrap().get(0);
    let mut o = Order::new();
    o.move_to(in_a, sb);
    e.admin.order(&o).await.unwrap();
    assert_eq!(ids(&sa_reader, q("marmot")).await, Vec::<Uuid>::new());
    let after: i64 =
        c.query_one("SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2", &[&e.tenant, &in_a]).await.unwrap().get(0);
    assert_eq!(before, after);
}

/// `room` returns the objects placed in that room or below.
#[tokio::test]
async fn the_room_filter_takes_the_rooms_below() {
    let e = env().await;
    let sa = e.rooms["sa"];
    let mut o = Order::new();
    o.create("r", Some(sa), json!({"base:Room": {"name": format!("below-{}", Uuid::new_v4().simple())}}));
    let below = e.admin.order(&o).await.unwrap().created["r"];
    let top = e.page(Some(sa), json!({"title": "top heron"}), None).await;
    let deep = e.page(Some(below), json!({"title": "deep heron"}), None).await;
    let other = e.page(Some(e.rooms["sb"]), json!({"title": "other heron"}), None).await;
    let mut got = ids(&e.admin, SearchQuery { room: Some(sa), ..q("heron") }).await;
    got.sort();
    let mut want = vec![top, deep];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(ids(&e.admin, SearchQuery { room: Some(below), ..q("heron") }).await, vec![deep]);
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
            c.query_one("SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2 AND type=$3", &[&tenant, &p, &t])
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
    // the rows of its types carry the mark of the delete as well (not the detached memo's own)
    c.batch_execute(&format!(
        "DO $$ DECLARE r record; BEGIN FOR r IN SELECT tablename FROM pg_tables WHERE schemaname = current_schema() AND tablename LIKE 't\\_%' LOOP \
         EXECUTE format('UPDATE %I x SET deleted_at = NULL FROM object_state s WHERE s.tenant_id = x.tenant_id AND s.object_id = x.object_id \
         AND s.valid_to IS NULL AND x.valid_to IS NULL AND x.deleted_at = s.deleted_at AND x.object_id = %L', r.tablename, '{p}'); END LOOP; END $$"
    ))
    .await
    .unwrap();
    c.execute("UPDATE object_state SET deleted_at=NULL WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &p])
        .await
        .unwrap();
    assert_eq!(ids(&e.admin, q("badger")).await, vec![p]);
    // purged: no rows
    e.store.purge_object(&e.name, p, Some(&e.name), "test").await.unwrap();
    let n: i64 = c.query_one("SELECT count(*) FROM search_doc WHERE tenant_id=$1 AND object_id=$2", &[&e.tenant, &p]).await.unwrap().get(0);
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
    assert_eq!(ids(&e.admin, SearchQuery { cfg: Some("simple".into()), ..q("sentinel") }).await, vec![p], "the newer row stays");
    assert_eq!(ids(&e.admin, SearchQuery { cfg: Some("simple".into()), ..q("beta") }).await, Vec::<Uuid>::new());
}

/// Orders on the same object at the same time: the index ends with the last committed state.
#[tokio::test]
async fn concurrent_writes_leave_the_newest_state() {
    let e = env().await;
    let p = e.page(None, json!({"title": "race", "status": "s0"}), None).await;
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
        let status = now.attr("status").and_then(|v| v.as_str().map(str::to_string).or_else(|| v[0].as_str().map(str::to_string))).unwrap();
        assert_eq!(ids(&e.admin, q(&status)).await, vec![p], "round {round}: the current value {status}");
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
        text.push_str(&format!("w{:x}{} ", i.wrapping_mul(0x9e37_79b9_7f4a_7c15), i));
        i += 1;
    }
    let p = e.page(None, json!({"title": "long"}), Some(&text)).await;
    let page = e.admin.search(&q("needle")).await.unwrap();
    assert_eq!(page.body["hits"][0]["id"], json!(p), "{}", page.body["hits"]);
    assert_eq!(page.body["hits"][0]["truncated"], true);
}

/// A rebuild goes on where it stopped, reports progress until it is done, and keeps what was
/// written meanwhile.
#[tokio::test]
async fn a_rebuild_resumes_and_keeps_concurrent_writes() {
    let e = env().await;
    let mut pages = vec![];
    for i in 0..4 {
        pages.push(e.page(None, json!({"title": format!("rebuilt{i} kestrel"), "status": "old"}), None).await);
    }
    pages.sort();
    let c = sql().await;
    c.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant]).await.unwrap();
    e.store.queue_reindex(e.tenant, None, true, true).await.unwrap();
    // as if the process stopped after a batch that ended with the first page; a rebuild run of
    // a concurrent test may already have taken batches of this tenant: the row lock waits for
    // it, and what it built is dropped again; a batch that holds index rows of this tenant
    // can deadlock with the delete, and then the set-up runs again
    let mut c = c;
    for attempt in 1.. {
        let tx = c.transaction().await.unwrap();
        let r = async {
            tx.execute("SELECT 1 FROM search_state WHERE tenant_id=$1 AND scope='' FOR UPDATE", &[&e.tenant]).await?;
            tx.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant]).await?;
            tx.execute(
                // `retry_at` keeps rebuild runs of concurrent tests off it until the test lets go
                "UPDATE search_state SET cursor=$2, done=1, total=4, finished_at=NULL, retry_at=now() + interval '1 hour' \
                 WHERE tenant_id=$1 AND scope=''",
                &[&e.tenant, &pages[0]],
            )
            .await
        }
        .await;
        match r {
            Ok(_) => {
                tx.commit().await.unwrap();
                break;
            }
            Err(err) if attempt < 5 && err.code() == Some(&tokio_postgres::error::SqlState::T_R_DEADLOCK_DETECTED) => {}
            Err(err) => panic!("{err:?}"),
        }
    }
    let page = e.admin.search(&q("kestrel")).await.unwrap();
    assert_eq!(page.body["complete"], false, "{}", page.body);
    assert!(page.body["progress"].is_number(), "{}", page.body);
    // written while the rebuild is open
    let mut o = Order::new();
    o.update(pages[3], json!({"s:Page": {"status": "fresh"}}));
    e.admin.order(&o).await.unwrap();
    c.execute("UPDATE search_state SET retry_at=NULL WHERE tenant_id=$1 AND scope=''", &[&e.tenant]).await.unwrap();
    rebuilt(&e).await;
    let page = e.admin.search(&q("kestrel")).await.unwrap();
    assert_eq!(page.body["complete"], true, "{}", page.body);
    let mut got = ids(&e.admin, q("kestrel")).await;
    got.sort();
    assert_eq!(got, pages[1..].to_vec(), "resumed after the first page, not started again");
    assert_eq!(ids(&e.admin, q("fresh")).await, vec![pages[3]]);
    assert_eq!(ids(&e.admin, q("old kestrel")).await.len(), 2);
}

/// Paging: the marker of the next page continues the ranking; a marker of another query is
/// refused.
#[tokio::test]
async fn pages_follow_the_marker() {
    let e = env().await;
    for i in 0..5 {
        e.page(None, json!({"title": format!("otter {i}")}), Some(&"otter ".repeat(i + 1))).await;
    }
    let first = e.admin.search(&SearchQuery { limit: Some(2), ..q("otter") }).await.unwrap();
    let mut seen: Vec<Value> = first.body["hits"].as_array().unwrap().iter().map(|h| h["id"].clone()).collect();
    let mut next = first.next.clone();
    while let Some(n) = next {
        let p = e.admin.search(&SearchQuery { limit: Some(2), after: Some(n), ..q("otter") }).await.unwrap();
        seen.extend(p.body["hits"].as_array().unwrap().iter().map(|h| h["id"].clone()));
        next = p.next;
    }
    assert_eq!(seen.len(), 5);
    seen.dedup();
    assert_eq!(seen.len(), 5);
    let err = e.admin.search(&SearchQuery { after: first.next.clone(), ..q("beaver") }).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.bad_cursor"));
    assert_eq!(e.admin.search(&q("  ")).await.unwrap_err().error_id(), Some("search.missing_query"));
    assert_eq!(
        e.admin.search(&SearchQuery { where_: Some("status = 'x'".into()), ..q("otter") }).await.unwrap_err().error_id(),
        Some("search.where_needs_type")
    );
    let w = e
        .admin
        .search(&SearchQuery { types: Some("s:Page".into()), where_: Some("title = 'otter 3'".into()), ..q("otter") })
        .await
        .unwrap();
    assert_eq!(w.body["total"], 1, "{}", w.body);
}

/// The language configuration: with the German dictionary a compound word is found by its
/// part; without it `german` stands in and the answer says so.
#[tokio::test]
async fn compound_words_or_a_visible_fallback() {
    let e = env().await;
    let p = e.page(None, json!({"title": "Eingangsrechnung März"}), Some("Die Eingangsrechnung liegt vor.")).await;
    let page = e.admin.search(&q("Rechnung")).await.unwrap();
    let fallback = page.body["warnings"].as_array().map(|w| w.iter().any(|x| x["id"] == "config.fallback")).unwrap_or(false);
    let has_dict: bool =
        sql().await.query_one("SELECT EXISTS (SELECT 1 FROM pg_ts_config WHERE cfgname='german_compound')", &[]).await.unwrap().get(0);
    if has_dict {
        assert!(!fallback, "{}", page.body);
        assert_eq!(ids(&e.admin, q("Rechnung")).await, vec![p]);
    } else {
        assert!(fallback, "without the dictionary the answer names the stand-in: {}", page.body);
        assert_eq!(ids(&e.admin, q("Eingangsrechnungen")).await, vec![p], "german stems the word");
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
    let words = ["Lark", "lark", "larks", "skylark", "lark_song", "LARK", "Lärche", "lark-wing", "x1lark", "lark1"];
    for (i, w) in words.iter().enumerate() {
        for (j, v) in words.iter().enumerate().skip(i) {
            if (i + j) % 3 == 0 {
                e.page(None, json!({"title": format!("p{i}x{j}")}), Some(&format!("one {w} two\n{v}."))).await;
            }
        }
    }
    // `²` and `₂` are no word characters for grep: `m` and `CO` are words here
    e.page(None, json!({"title": "area"}), Some("100 m² area, CO₂-output")).await;
    for w in ["lark", "Lark", "LARK", "larks", "Lärche", "lark1", "song", "m", "CO"] {
        for icase in [false, true] {
            let mut opts = json!({"recursive": true, "word": true, "filesWithMatches": true, "ignoreCase": icase, "patterns": [w]});
            let with = e.admin.tool("grep", &json!({"paths": ["/s:pages"], "options": opts})).await.unwrap();
            assert_eq!(with["prefilter"], "search", "{w}: {with}");
            opts["patterns"] = json!([w, "zzzzqqqq"]);
            let without = e.admin.tool("grep", &json!({"paths": ["/s:pages"], "options": opts})).await.unwrap();
            assert_ne!(without["prefilter"], "search");
            assert_eq!(with["records"], without["records"], "{w} icase={icase}");
            if w == "m" || (w == "CO" && !icase) {
                assert!(with["records"].as_array().is_some_and(|r| !r.is_empty()), "{w}: {with}");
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
    o.create("p", None, json!({"s:SubPage": {"title": "t", "code": "k1", "sub": "pelican"}}));
    let p = e.admin.order(&o).await.unwrap().created["p"];
    let by = |t: &str, w: &str| SearchQuery { types: Some(t.into()), where_: Some(w.into()), ..q("pelican") };
    let sub = e.user("s:subpage-reader", None).await;
    assert_eq!(ids(&sub, q("pelican")).await, vec![p], "the sub-type part is readable");
    for code in ["k1", "k2"] {
        let w = format!("code = '{code}'");
        assert_eq!(ids(&sub, by("s:Page", &w)).await, Vec::<Uuid>::new(), "{w} on the supertype");
        assert_eq!(ids(&sub, by("s:SubPage", &w)).await, Vec::<Uuid>::new(), "{w} through the sub-type");
        let page = sub.search(&by("s:Page", &w)).await.unwrap();
        assert_eq!(page.body["total"], 0, "{}", page.body);
    }
    assert_eq!(ids(&sub, by("s:SubPage", "sub = 'pelican'")).await, vec![p], "its own attributes");
    let full = e.user("s:reader", None).await;
    assert_eq!(ids(&full, by("s:Page", "code = 'k1'")).await, vec![p]);
    assert_eq!(ids(&full, by("s:Page", "code = 'k2'")).await, Vec::<Uuid>::new());
}

/// `where` with a named filter with `first`: only the first page per code counts, formed over
/// all pages; a reader who cannot read that first one finds none of its group.
#[tokio::test]
async fn where_with_a_window() {
    let e = env().await;
    let sa = e.rooms["sa"];
    let p1 = e.page(Some(sa), json!({"title": "heron 1", "status": "open", "code": "k1"}), None).await;
    let p2 = e.page(None, json!({"title": "heron 2", "status": "open", "code": "k1"}), None).await;
    let p3 = e.page(None, json!({"title": "heron 3", "status": "open", "code": "k2"}), None).await;
    e.page(None, json!({"title": "heron 4", "status": "closed", "code": "k2"}), None).await;
    let by = |w: &str| SearchQuery { types: Some("s:Page".into()), where_: Some(w.into()), ..q("heron") };
    let mut got = ids(&e.admin, by("@s:latest")).await;
    got.sort();
    let mut want = vec![p2, p3];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(ids(&e.admin, by("@latest and code = 'k1'")).await, vec![p2], "combined with other terms");
    // p1 is readable for this reader, but p2 is first in its group
    let sa_reader = e.user("s:sa-reader", Some(sa)).await;
    assert_eq!(ids(&sa_reader, q("heron")).await, vec![p1]);
    assert_eq!(ids(&sa_reader, by("@s:latest")).await, Vec::<Uuid>::new());
}

/// A long query and one with too many terms, also when they are joined by punctuation, are
/// refused.
#[tokio::test]
async fn long_queries_are_refused() {
    let e = env().await;
    let err = e.admin.search(&q(&"a".repeat(2000))).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.query_too_long"));
    let err = e.admin.search(&q(&vec!["w"; 40].join("/"))).await.unwrap_err();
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
    c.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant]).await.unwrap();
    e.store.queue_reindex(e.tenant, Some(vec!["s:Page".into()]), false, true).await.unwrap();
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
    c.execute("DELETE FROM search_state WHERE tenant_id=$1 AND scope='poisoned'", &[&e.tenant]).await.unwrap();
    assert_eq!(ids(&e.admin, q("grebe")).await, vec![p]);
}

/// While a rebuild of some types is open, the search says so and `grep -w` still finds the
/// texts of their objects the rebuild has not reached.
#[tokio::test]
async fn an_open_rebuild_of_some_types_is_visible() {
    let e = env().await;
    e.page(None, json!({"title": "stale"}), Some("one bittern two")).await;
    let c = sql().await;
    // the rows are missing until the rebuild reaches them
    c.execute("DELETE FROM search_doc WHERE tenant_id=$1", &[&e.tenant]).await.unwrap();
    e.store.queue_reindex(e.tenant, Some(vec!["s:Page".into()]), false, true).await.unwrap();
    let page = e.admin.search(&q("anything")).await.unwrap();
    let still_open: bool = c
        .query_one("SELECT finished_at IS NULL FROM search_state WHERE tenant_id=$1 AND scope='s:Page'", &[&e.tenant])
        .await
        .unwrap()
        .get(0);
    if still_open {
        assert_eq!(page.body["rebuilding"], true, "{}", page.body);
    }
    let opts = json!({"recursive": true, "word": true, "filesWithMatches": true, "patterns": ["bittern"]});
    let got = e.admin.tool("grep", &json!({"paths": ["/s:pages"], "options": opts})).await.unwrap();
    assert_eq!(got["records"].as_array().map(|r| r.len()), Some(1), "{got}");
    rebuilt(&e).await;
    let page = e.admin.search(&q("bittern")).await.unwrap();
    assert!(page.body.get("rebuilding").is_none(), "{}", page.body);
    assert_eq!(page.body["hits"].as_array().unwrap().len(), 1);
}

/// The ids of a list of summaries.
fn sids(v: &[i3cm_client::Summary]) -> Vec<Uuid> {
    v.iter().map(|s| s.id).collect()
}

fn sorted(mut v: Vec<Uuid>) -> Vec<Uuid> {
    v.sort();
    v
}

/// The search slot of the lists: `q` (with `prefix`) narrows the list of a type, the objects of
/// a room and the objects at an end to what the full-text search finds, in the order and paging
/// of the list, with the rights of the caller; without words a list is as before; the limits of
/// the search hold.
#[tokio::test]
async fn lists_take_a_search_slot() {
    let e = env().await;
    let sa = e.rooms["sa"];
    let apple = e.page(Some(sa), json!({"title": "apple tree", "status": "draft"}), Some("The zucchini grows.")).await;
    let pear = e.page(Some(sa), json!({"title": "pear tree", "status": "final"}), Some("The zucchini grows too.")).await;
    let plum = e.page(None, json!({"title": "plum", "status": "draft"}), None).await;
    let list = |q: Option<&str>, prefix: bool| i3cm_client::ListQuery { q: q.map(str::to_string), prefix, ..Default::default() };
    // the list of a type
    let all = sids(&e.admin.list("s:Page", &list(None, false)).await.unwrap());
    assert_eq!(sorted(all.clone()), sorted(vec![apple, pear, plum]));
    assert_eq!(sids(&e.admin.list("s:Page", &list(Some("apple"), false)).await.unwrap()), vec![apple], "the display name");
    assert_eq!(
        sids(&e.admin.list("s:Page", &list(Some("draft"), false)).await.unwrap()),
        sorted(vec![apple, plum]),
        "a searchable attribute"
    );
    let both = sids(&e.admin.list("s:Page", &list(Some("zucchini"), false)).await.unwrap());
    assert_eq!(both, sorted(vec![apple, pear]), "a text, in the order of the list");
    assert_eq!(sids(&e.admin.list("s:Page", &list(Some("zucc"), false)).await.unwrap()), Vec::<Uuid>::new());
    assert_eq!(sids(&e.admin.list("s:Page", &list(Some("zucc"), true)).await.unwrap()), both, "prefix: the start of a word");
    assert_eq!(sids(&e.admin.list("s:Page", &list(Some("  "), false)).await.unwrap()), all, "blank is absent");
    // paging as without `q`: by key and by offset
    let first = sids(&e.admin.list("s:Page", &i3cm_client::ListQuery { limit: Some(1), ..list(Some("zucchini"), false) }).await.unwrap());
    assert_eq!(first, vec![both[0]]);
    let next = i3cm_client::ListQuery { limit: Some(1), after: Some(both[0]), ..list(Some("zucchini"), false) };
    assert_eq!(sids(&e.admin.list("s:Page", &next).await.unwrap()), vec![both[1]]);
    let off = i3cm_client::ListQuery { limit: Some(1), offset: Some(1), ..list(Some("zucchini"), false) };
    assert_eq!(sids(&e.admin.list("s:Page", &off).await.unwrap()), vec![both[1]]);
    // with `where`, and with an attribute
    let w = i3cm_client::ListQuery { where_: Some("status = 'draft'".into()), ..list(Some("tree"), false) };
    assert_eq!(sids(&e.admin.list("s:Page", &w).await.unwrap()), vec![apple]);
    let by_attr = i3cm_client::ListQuery { attr: Some("status".into()), eq: Some("final".into()), ..list(Some("tree"), false) };
    assert_eq!(sids(&e.admin.list("s:Page", &by_attr).await.unwrap()), vec![pear]);
    // the objects of a room
    assert_eq!(sids(&e.admin.room_objects_matching(sa, "pear", false, 100, 0).await.unwrap()), vec![pear]);
    assert_eq!(sids(&e.admin.room_objects_matching(sa, "plum", false, 100, 0).await.unwrap()), Vec::<Uuid>::new(), "another room");
    let in_room = sids(&e.admin.room_objects_matching(sa, "tre", true, 100, 0).await.unwrap());
    assert_eq!(sorted(in_room.clone()), sorted(vec![apple, pear]));
    assert_eq!(sids(&e.admin.room_objects_matching(sa, "tre", true, 1, 1).await.unwrap()), vec![in_room[1]], "paged by offset");
    // the objects at an end
    let mut o = Order::new();
    o.create("a", None, json!({"s:Note": {"title": "kiwi note"}}))
        .link("s:Note.page", "a", apple)
        .create("b", None, json!({"s:Note": {"title": "mango note"}}))
        .link("s:Note.page", "b", apple);
    let created = e.admin.order(&o).await.unwrap().created;
    let (kiwi, mango) = (created["a"], created["b"]);
    assert_eq!(sorted(sids(&e.admin.ends(apple, "notes", 100, 0).await.unwrap())), sorted(vec![kiwi, mango]));
    assert_eq!(sids(&e.admin.ends_matching(apple, "notes", "mango", false, 100, 0).await.unwrap()), vec![mango]);
    assert_eq!(sids(&e.admin.ends_matching(apple, "notes", "no", true, 100, 0).await.unwrap()).len(), 2, "note, as a word start");
    assert_eq!(sids(&e.admin.ends_matching(kiwi, "page", "apple", false, 100, 0).await.unwrap()), vec![apple]);
    // the limits of the search
    let err = e.admin.list("s:Page", &list(Some(&"a".repeat(2000)), false)).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.query_too_long"));
    let err = e.admin.room_objects_matching(sa, &vec!["w"; 40].join(" "), false, 100, 0).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.too_many_terms"));
    let err = e.admin.ends_matching(apple, "notes", &vec!["w"; 40].join("/"), false, 100, 0).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.too_many_terms"));
}

/// The search slot of a list finds an object only through a type part the caller may read: a
/// word in a part it cannot read does not let the object through, nor does a room it cannot see.
#[tokio::test]
async fn the_search_slot_follows_the_rights() {
    let e = env().await;
    let (sa, sb) = (e.rooms["sa"], e.rooms["sb"]);
    let p = e.page(Some(sa), json!({"title": "harbour"}), None).await;
    let other = e.page(Some(sb), json!({"title": "harbour two"}), None).await;
    let mut o = Order::new();
    o.attach(p, "s:Memo", json!({"memo": "osprey"}));
    e.admin.order(&o).await.unwrap();
    let list = |q: &str| i3cm_client::ListQuery { q: Some(q.into()), ..Default::default() };
    let reader = e.user("s:page-reader", None).await;
    assert_eq!(sids(&reader.list("s:Page", &list("harbour")).await.unwrap()), sorted(vec![p, other]));
    assert_eq!(sids(&reader.list("s:Page", &list("osprey")).await.unwrap()), Vec::<Uuid>::new(), "a memo it cannot read");
    assert_eq!(sids(&reader.room_objects_matching(sa, "osprey", false, 100, 0).await.unwrap()), Vec::<Uuid>::new());
    let full = e.user("s:reader", None).await;
    assert_eq!(sids(&full.list("s:Page", &list("osprey")).await.unwrap()), vec![p]);
    assert_eq!(sids(&full.room_objects_matching(sa, "osprey", false, 100, 0).await.unwrap()), vec![p]);
    let sa_reader = e.user("s:sa-reader", None).await;
    assert_eq!(sids(&sa_reader.list("s:Page", &list("harbour")).await.unwrap()), vec![p], "a room it cannot see");
    assert_eq!(sids(&sa_reader.room_objects_matching(sb, "harbour", false, 100, 0).await.unwrap()), Vec::<Uuid>::new());
}

/// The columns of a tab that are `@searchable` attributes are found by its search slot (a tab of
/// an object and a tab of a group); a column that is not searchable is not, and a group whose
/// rows the slot leaves out answers an empty page.
#[tokio::test]
async fn tab_columns_that_are_searchable_are_found() {
    let e = env().await;
    let p = e.page(None, json!({"title": "Orchard", "status": "draft", "code": "zx81"}), None).await;
    let meadow = e.page(None, json!({"title": "Meadow", "status": "draft", "code": "zx82"}), None).await;
    let mut o = Order::new();
    o.create("a", None, json!({"s:Note": {"title": "kiwi note"}}))
        .link("s:Note.page", "a", p)
        .create("b", None, json!({"s:Note": {"title": "mango note"}}))
        .link("s:Note.page", "b", p);
    e.admin.order(&o).await.unwrap();
    let nodes = e.admin.aspect_children("s:pages", "").await.unwrap();
    let node = nodes.iter().find(|n| n.display_name == "Orchard").unwrap().node.clone();
    let tab = e.admin.aspect_tab("s:pages", &node, "notes", &[]).await.unwrap();
    assert_eq!(tab["total"], 2, "{tab}");
    let tab = e.admin.aspect_tab("s:pages", &node, "notes", &[("q", "kiwi")]).await.unwrap();
    assert_eq!((tab["total"].clone(), tab["rows"][0]["cells"][0].clone()), (json!(1), json!(["kiwi note"])), "{tab}");
    let tab = e.admin.aspect_tab("s:pages", &node, "notes", &[("q", "man"), ("prefix", "true")]).await.unwrap();
    assert_eq!((tab["total"].clone(), tab["rows"][0]["cells"][0].clone()), (json!(1), json!(["mango note"])), "{tab}");
    let tab =
        e.admin.aspect_tab("s:pages", &node, "notes", &[("q", "note"), ("sort", "0"), ("desc", "true"), ("limit", "1")]).await.unwrap();
    assert_eq!((tab["total"].clone(), tab["rows"][0]["cells"][0].clone()), (json!(2), json!(["mango note"])), "sorted and paged");
    // a tab of a group: `status` is searchable, `code` is not
    let tab = e.admin.aspect_tab("s:bystatus", "g:draft", "pages", &[]).await.unwrap();
    assert_eq!(tab["total"], 2, "{tab}");
    let tab = e.admin.aspect_tab("s:bystatus", "g:draft", "pages", &[("q", "meadow")]).await.unwrap();
    assert_eq!((tab["total"].clone(), tab["rows"][0]["cells"][1].clone()), (json!(1), json!(["zx82"])), "{tab}");
    let tab = e.admin.aspect_tab("s:bystatus", "g:draft", "pages", &[("q", "draft")]).await.unwrap();
    assert_eq!(tab["total"], 2, "the searchable column: {tab}");
    let tab = e.admin.aspect_tab("s:bystatus", "g:draft", "pages", &[("q", "zx81")]).await.unwrap();
    assert_eq!((tab["total"].clone(), tab["rows"].clone()), (json!(0), json!([])), "a column without @searchable: {tab}");
    let err = e.admin.aspect_tab("s:bystatus", "g:none", "pages", &[("q", "draft")]).await.unwrap_err();
    assert_eq!(err.error_id(), Some("aspect.no_group"));
    let _ = meadow;
}

/// `startsWith` compares the start of a text attribute, ignoring case; `%` and `_` are plain
/// characters; an indexed text attribute has an index for it.
#[tokio::test]
async fn starts_with_compares_the_start_ignoring_case() {
    let e = env().await;
    let mut ids_by = std::collections::BTreeMap::new();
    for code in ["Kx1", "kY2", "a_b", "axb", "zk"] {
        ids_by.insert(code, e.page(None, json!({"title": format!("p {code}"), "code": code}), None).await);
    }
    let w = |f: &str| i3cm_client::ListQuery { where_: Some(f.into()), ..Default::default() };
    let got = sids(&e.admin.list("s:Page", &w("code.startsWith('k')")).await.unwrap());
    assert_eq!(got, sorted(vec![ids_by["Kx1"], ids_by["kY2"]]));
    let got = sids(&e.admin.list("s:Page", &w("code.startsWith('KY')")).await.unwrap());
    assert_eq!(got, vec![ids_by["kY2"]]);
    let got = sids(&e.admin.list("s:Page", &w("code.startsWith('a_')")).await.unwrap());
    assert_eq!(got, vec![ids_by["a_b"]], "`_` is no wildcard");
    let got = sids(&e.admin.list("s:Page", &w("not(code.startsWith('k')) and code.startsWith('z')")).await.unwrap());
    assert_eq!(got, vec![ids_by["zk"]]);
    let err = e.admin.list("s:Page", &w("code.startsWith(1)")).await.unwrap_err();
    assert_eq!(err.error_id(), Some("path.bad_filter"));
    // with the search slot and in the search
    let both = i3cm_client::ListQuery { q: Some("p".into()), ..w("code.startsWith('k')") };
    assert_eq!(sids(&e.admin.list("s:Page", &both).await.unwrap()), sorted(vec![ids_by["Kx1"], ids_by["kY2"]]));
    let s = SearchQuery { types: Some("s:Page".into()), where_: Some("code.startsWith('kx')".into()), ..q("p") };
    assert_eq!(ids(&e.admin, s).await, vec![ids_by["Kx1"]]);
    let c = sql().await;
    let n: i64 = c.query_one("SELECT count(*) FROM pg_indexes WHERE indexname = 't_s_page_code_p'", &[]).await.unwrap().get(0);
    assert_eq!(n, 1, "the index of the indexed attribute");
}

/// `where` with several types: it holds for the types it fits (a named filter for its type and
/// subtypes), the others are left out with a warning; fitting none is the error of the filter;
/// without types it is still refused.
#[tokio::test]
async fn where_over_several_types() {
    let e = env().await;
    let draft = e.page(None, json!({"title": "heron draft", "status": "draft"}), None).await;
    let fin = e.page(None, json!({"title": "heron final", "status": "final"}), None).await;
    let mut o = Order::new();
    o.create("s", None, json!({"s:SubPage": {"title": "heron sub", "status": "draft", "sub": "heron"}})).create(
        "n",
        None,
        json!({"s:Note": {"title": "heron note"}}),
    );
    let created = e.admin.order(&o).await.unwrap().created;
    let (sub, note) = (created["s"], created["n"]);
    let by = |types: &str, w: &str| SearchQuery { types: Some(types.into()), where_: Some(w.into()), ..q("heron") };
    let page = e.admin.search(&by("s:Page,s:Note", "@s:drafts")).await.unwrap();
    let got: Vec<Uuid> = page.body["hits"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap().parse().unwrap()).collect();
    assert_eq!(sorted(got), sorted(vec![draft, sub]), "{}", page.body);
    let w = page.body["warnings"].as_array().unwrap();
    assert!(w.iter().any(|x| x["id"] == "search.where_skipped" && x["types"] == json!(["s:Note"])), "{}", page.body);
    // (a hit through the sub-type part: the word is in its own searchable attribute)
    assert_eq!(ids(&e.admin, by("s:SubPage,s:Note", "@s:drafts")).await, vec![sub], "a subtype of the filter's type");
    let err = e.admin.search(&by("s:Note", "@s:drafts")).await.unwrap_err();
    assert_eq!(err.error_id(), Some("filter.wrong_type"));
    let err = e.admin.search(&SearchQuery { where_: Some("@s:drafts".into()), ..q("heron") }).await.unwrap_err();
    assert_eq!(err.error_id(), Some("search.where_needs_type"));
    // an attribute both types have: each type part by its own value
    let got = sorted(ids(&e.admin, by("s:Page,s:Note", "title.startsWith('heron n') or title.startsWith('heron f')")).await);
    assert_eq!(got, sorted(vec![fin, note]));
}

/// The search slot of a tree: the children of a node that it finds, paged with `after` (the last
/// node of a page) and `limit` as without it, and with `offset` counting what it finds.
#[tokio::test]
async fn tree_children_take_a_search_slot() {
    let e = env().await;
    let mut kites = vec![];
    for i in 0..9 {
        let word = if i % 3 == 0 { "kite" } else { "stone" };
        let p = e.page(None, json!({"title": format!("{word} {i}")}), None).await;
        if word == "kite" {
            kites.push(p);
        }
    }
    let all = e.admin.aspect_children("s:pages", "").await.unwrap();
    assert_eq!(all.len(), 9);
    let get_next = |query: Vec<(&'static str, String)>| {
        let c = &e.admin;
        async move {
            let q: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
            c.aspect_children_query("s:pages", "", &q).await.unwrap()
        }
    };
    let get = |query: Vec<(&'static str, String)>| {
        let f = get_next(query);
        async move { f.await.0 }
    };
    let ids_of = |v: &[i3cm_client::AspectNode]| v.iter().map(|n| n.id.unwrap()).collect::<Vec<Uuid>>();
    // in the order of the listing
    let order: Vec<Uuid> = all.iter().filter_map(|n| n.id).filter(|id| kites.contains(id)).collect();
    let found = get(vec![("q", "kite".into())]).await;
    assert_eq!(ids_of(&found), order);
    let found = get(vec![("q", "ki".into()), ("prefix", "true".into())]).await;
    assert_eq!(ids_of(&found), order, "prefix");
    // page by page with `after`
    let (first, next) = get_next(vec![("q", "kite".into()), ("limit", "2".into())]).await;
    assert_eq!(ids_of(&first), order[..2].to_vec());
    assert_eq!(next.as_deref(), Some(first[1].node.as_str()), "a full page names where to go on");
    let (second, next) = get_next(vec![("q", "kite".into()), ("limit", "2".into()), ("after", first[1].node.clone())]).await;
    assert_eq!(ids_of(&second), order[2..].to_vec());
    assert_eq!(next, None, "the end of the listing");
    let by_offset = get(vec![("q", "kite".into()), ("limit", "2".into()), ("offset", "1".into())]).await;
    assert_eq!(ids_of(&by_offset), order[1..3].to_vec());
    assert!(get(vec![("q", "nothing".into())]).await.is_empty());
}

/// The children of a node read with `q` (or without) page by page: every entry once, in order.
/// Follows `I3cm-Next` until it is absent; answers the entries and every `I3cm-Next` given.
async fn children_pages(
    c: &Client,
    aspect: &str,
    node: &str,
    words: Option<&str>,
    limit: usize,
) -> (Vec<i3cm_client::AspectNode>, Vec<String>) {
    let mut all = vec![];
    let mut after: Option<String> = None;
    let mut cursors = vec![];
    for _ in 1..100 {
        let mut q: Vec<(&str, String)> = vec![("limit", limit.to_string())];
        if let Some(w) = words {
            q.push(("q", w.to_string()));
        }
        if let Some(a) = &after {
            q.push(("after", a.clone()));
        }
        let q: Vec<(&str, &str)> = q.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (page, next) = c.aspect_children_query(aspect, node, &q).await.unwrap();
        assert!(page.len() <= limit);
        all.extend(page);
        match next {
            Some(n) => {
                assert_ne!(after.as_deref(), Some(n.as_str()), "the cursor moves on");
                cursors.push(n.clone());
                after = Some(n);
            }
            None => return (all, cursors),
        }
    }
    panic!("the listing of {node} does not end");
}

/// `count` notes titled `<word> <i>` in `room`, linked to `page` (in that order) when given.
async fn notes(e: &Env, room: Option<Uuid>, word: &str, count: usize, page: Option<Uuid>) -> Vec<Uuid> {
    let mut out = vec![];
    for start in (0..count).step_by(50) {
        let mut o = Order::new();
        let names: Vec<String> = (start..(start + 50).min(count)).map(|i| format!("n{i}")).collect();
        for (i, n) in names.iter().enumerate() {
            o.create(n, room, json!({"s:Note": {"title": format!("{word} {}", start + i)}}));
            if let Some(p) = page {
                o.link("s:Note.page", n.as_str(), p);
            }
        }
        let created = e.admin.order(&o).await.unwrap().created;
        out.extend(names.iter().map(|n| created[n.as_str()]));
    }
    out
}

/// In the built-in view by type, the objects of a type and the objects at a reference end page by
/// key: `after` goes on where the last page ended (no repeat, no gap), `I3cm-Next` names it until
/// the real end, and a search with `q` finds a hit beyond the first 200 nodes.
#[tokio::test]
async fn built_in_lists_page_by_key() {
    let e = env().await;
    let holder = e.page(None, json!({"title": "holder"}), None).await;
    let ns = notes(&e, None, "pebble", 250, Some(holder)).await;
    let by_id = sorted(ns.clone());
    let ids_of = |v: &[i3cm_client::AspectNode]| v.iter().map(|n| n.id.unwrap()).collect::<Vec<Uuid>>();
    // the objects of a type, by key in id order
    let (all, pages) = children_pages(&e.admin, "_type", "g:s:Note", None, 100).await;
    assert_eq!(ids_of(&all), by_id, "every note once, in id order");
    assert_eq!(pages.len(), 2, "three pages");
    // `after` as the last node of the previous page (the client's own cursor) goes on as well
    let q = [("limit", "100"), ("after", all[99].node.as_str())];
    let (second, _) = e.admin.aspect_children_query("_type", "g:s:Note", &q).await.unwrap();
    assert_eq!(ids_of(&second), by_id[100..200].to_vec());
    // the objects at an end, by key in the order of the end
    let at_end = sids(&e.admin.ends(holder, "notes", 1000, 0).await.unwrap());
    assert_eq!(sorted(at_end.clone()), by_id);
    let node = format!("f:{holder}:notes");
    let (all, pages) = children_pages(&e.admin, "_type", &node, None, 100).await;
    assert_eq!(ids_of(&all), at_end, "every note at the end once, in its order");
    assert_eq!(pages.len(), 2, "three pages");
    // a hit beyond the first 200 nodes, in both lists
    let far = by_id[230];
    let mut o = Order::new();
    o.update(far, json!({"s:Note": {"title": "falcon"}}));
    e.admin.order(&o).await.unwrap();
    let (found, _) = children_pages(&e.admin, "_type", "g:s:Note", Some("falcon"), 100).await;
    assert_eq!(ids_of(&found), vec![far]);
    let (found, _) = children_pages(&e.admin, "_type", &node, Some("falcon"), 100).await;
    assert_eq!(ids_of(&found), vec![far]);
    // full pages of hits go on after the last hit, not from the start
    let (found, pages) = children_pages(&e.admin, "_type", "g:s:Note", Some("pebble"), 100).await;
    assert_eq!(ids_of(&found), by_id.iter().copied().filter(|id| *id != far).collect::<Vec<_>>());
    assert!(pages.len() >= 2);
    let (found, _) = children_pages(&e.admin, "_type", &node, Some("pebble"), 100).await;
    assert_eq!(ids_of(&found), at_end.iter().copied().filter(|id| *id != far).collect::<Vec<_>>());
}

/// `count` pages titled `<word> <i>` in `room`, linked from `holder` (in that order).
async fn related(e: &Env, room: Uuid, word: &str, count: usize, holder: Uuid) -> Vec<Uuid> {
    let mut out = vec![];
    for start in (0..count).step_by(50) {
        let mut o = Order::new();
        let names: Vec<String> = (start..(start + 50).min(count)).map(|i| format!("p{i}")).collect();
        for (i, n) in names.iter().enumerate() {
            o.create(n, Some(room), json!({"s:Page": {"title": format!("{word} {}", start + i)}}));
            o.link("s:Page.related", holder, n.as_str());
        }
        let created = e.admin.order(&o).await.unwrap().created;
        out.extend(names.iter().map(|n| created[n.as_str()]));
    }
    out
}

/// Objects at an end the caller cannot read are left out after paging: a block of them does not
/// end the listing, with `q` or without.
#[tokio::test]
async fn unreadable_objects_at_an_end_do_not_end_the_listing() {
    let e = env().await;
    let (sa, sb) = (e.rooms["sa"], e.rooms["sb"]);
    let holder = e.page(Some(sa), json!({"title": "holder"}), None).await;
    let hidden = related(&e, sb, "pebble", 220, holder).await;
    let seen = related(&e, sa, "pebble", 30, holder).await;
    let reader = e.user("s:sa-reader", Some(sa)).await;
    let at_end = sids(&e.admin.ends(holder, "related", 1000, 0).await.unwrap());
    assert_eq!(at_end.len(), hidden.len() + seen.len());
    assert_eq!(sids(&reader.ends(holder, "related", 1000, 0).await.unwrap()).len(), seen.len(), "the reader sees only some");
    let readable: Vec<Uuid> = at_end.iter().copied().filter(|id| seen.contains(id)).collect();
    let ids_of = |v: &[i3cm_client::AspectNode]| v.iter().map(|n| n.id.unwrap()).collect::<Vec<Uuid>>();
    let node = format!("f:{holder}:related");
    let (all, pages) = children_pages(&reader, "_type", &node, None, 100).await;
    assert_eq!(ids_of(&all), readable, "empty pages first, then the readable notes");
    // a cursor is a place in the list, never an object the reader cannot read
    for c in &pages {
        assert!(hidden.iter().all(|h| !c.contains(&h.to_string())), "{c}");
    }
    assert_eq!(pages.len(), 2, "three pages");
    let (found, cursors) = children_pages(&reader, "_type", &node, Some("pebble"), 100).await;
    assert_eq!(ids_of(&found), readable, "the search reads on past a block of unreadable notes");
    for c in &cursors {
        assert!(hidden.iter().all(|h| !c.contains(&h.to_string())), "{c}");
    }
    let (found, _) = children_pages(&reader, "_type", &node, Some("pebble"), 10).await;
    assert_eq!(ids_of(&found), readable, "and pages on after its hits");
}

/// The 250 files of a page come before its notes, all with the node of the page: the search
/// reads on past them and finds the notes, and paging without `q` names each file once.
#[tokio::test]
async fn many_files_before_the_children() {
    let e = env().await;
    let holder = e.page(None, json!({"title": "holder"}), Some("body")).await;
    let ns = notes(&e, None, "pebble", 3, Some(holder)).await;
    let mut o = Order::new();
    o.update(ns[1], json!({"s:Note": {"title": "falcon"}}));
    e.admin.order(&o).await.unwrap();
    let node = format!("o:{holder}");
    let (all, _) = children_pages(&e.admin, "s:many", &node, None, 100).await;
    let files: Vec<&str> = all.iter().filter(|n| n.file).map(|n| n.display_name.as_str()).collect();
    assert_eq!(files, (0..250).map(|i| format!("f{i:03}.md")).collect::<Vec<_>>(), "every file once, in order");
    let kids: Vec<Uuid> = all.iter().filter(|n| !n.file).map(|n| n.id.unwrap()).collect();
    assert_eq!(sorted(kids.clone()), sorted(ns.clone()), "then the notes");
    let ids_of = |v: &[i3cm_client::AspectNode]| v.iter().map(|n| n.id.unwrap()).collect::<Vec<Uuid>>();
    let (found, _) = children_pages(&e.admin, "s:many", &node, Some("falcon"), 100).await;
    assert_eq!(ids_of(&found), vec![ns[1]]);
    let (found, pages) = children_pages(&e.admin, "s:many", &node, Some("pebble"), 1).await;
    assert_eq!(ids_of(&found), kids.iter().copied().filter(|id| *id != ns[1]).collect::<Vec<_>>());
    assert!(!pages.is_empty());
}

/// The cursor of a reference end is the position of a link: the next page starts after it also
/// when that link is gone in between (no page cut short, nothing repeated), a link made twice to
/// the same object is listed as often as it is made, and `offset` counts only without `after`.
#[tokio::test]
async fn the_cursor_of_an_end_is_a_position() {
    let e = env().await;
    let sa = e.rooms["sa"];
    let holder = e.page(Some(sa), json!({"title": "holder"}), None).await;
    let linked = related(&e, sa, "pebble", 30, holder).await;
    let node = format!("f:{holder}:related");
    let ids_of = |v: &[i3cm_client::AspectNode]| v.iter().map(|n| n.id.unwrap()).collect::<Vec<Uuid>>();
    let at_end = e.admin.ends(holder, "related", 1000, 0).await.unwrap();
    assert_eq!(sids(&at_end), linked);
    let (first, next) = e.admin.aspect_children_query("_type", &node, &[("limit", "10")]).await.unwrap();
    assert_eq!(ids_of(&first), linked[..10].to_vec());
    let next = next.expect("a cursor after a full page");
    // the link the cursor stands on ends, and the one after it
    let mut o = Order::new();
    o.unlink("s:Page.related", at_end[9].link.unwrap()).unlink("s:Page.related", at_end[10].link.unwrap());
    e.admin.order(&o).await.unwrap();
    let (second, _) = e.admin.aspect_children_query("_type", &node, &[("limit", "10"), ("after", next.as_str())]).await.unwrap();
    assert_eq!(ids_of(&second), linked[11..21].to_vec(), "on after the place of the gone link");
    // with `q` the same, and `offset` is not added to `after`
    let q = [("limit", "10"), ("after", next.as_str()), ("q", "pebble"), ("offset", "3")];
    let (second_q, _) = e.admin.aspect_children_query("_type", &node, &q).await.unwrap();
    assert_eq!(ids_of(&second_q), linked[11..21].to_vec());
    let q = [("limit", "10"), ("after", next.as_str()), ("offset", "3")];
    assert_eq!(ids_of(&e.admin.aspect_children_query("_type", &node, &q).await.unwrap().0), linked[11..21].to_vec());
    // a second link to an object already linked, if the reference allows it
    let mut o = Order::new();
    o.link("s:Page.related", holder, linked[0]);
    let twice = e.admin.order(&o).await.is_ok();
    let at_end = sids(&e.admin.ends(holder, "related", 1000, 0).await.unwrap());
    assert_eq!(at_end.len(), 28 + usize::from(twice));
    let (all, _) = children_pages(&e.admin, "_type", &node, None, 1).await;
    assert_eq!(ids_of(&all), at_end, "each link once, one per page");
    // a cursor that names no place of the list
    for bad in ["o:00000000-0000-0000-0000-000000000000", "l:x:1", "nonsense"] {
        let err = e.admin.aspect_children_query("_type", &node, &[("after", bad)]).await.unwrap_err();
        assert_eq!(err.error_id(), Some("after.unknown"), "{bad}");
    }
}

/// A complete level (the children of an object) answers `after.unknown` for a cursor it does not
/// hold instead of starting again; a group key with `#` is escaped in its node.
#[tokio::test]
async fn unknown_cursors_and_escaped_keys() {
    let e = env().await;
    let holder = e.page(None, json!({"title": "holder", "status": "a#1"}), Some("body")).await;
    notes(&e, None, "pebble", 3, Some(holder)).await;
    let node = format!("o:{holder}");
    let (all, _) = children_pages(&e.admin, "s:many", &node, None, 100).await;
    assert_eq!(all.len(), 253);
    for bad in [format!("o:{holder}#999"), format!("o:{}", Uuid::new_v4()), "f:x".into()] {
        for q in [None, Some("pebble")] {
            let mut query = vec![("after", bad.as_str())];
            if let Some(w) = q {
                query.push(("q", w));
            }
            let err = e.admin.aspect_children_query("s:many", &node, &query).await.unwrap_err();
            assert_eq!(err.error_id(), Some("after.unknown"), "{bad} {q:?}");
        }
    }
    let groups = e.admin.aspect_children("s:bystatus", "").await.unwrap();
    let g = groups.iter().find(|n| n.display_name == "a#1").expect("the group");
    assert_eq!(g.node, "g:a%231");
    let below = e.admin.aspect_children("s:bystatus", &g.node).await.unwrap();
    assert_eq!(below.iter().filter_map(|n| n.id).collect::<Vec<_>>(), vec![holder]);
}

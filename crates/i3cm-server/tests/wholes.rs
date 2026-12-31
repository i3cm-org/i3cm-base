//! An object is a part of at most one whole: a `@partOf` reference names one whole (a list is
//! refused when the catalog is loaded), and an order that leaves an object a part of two live
//! wholes, over one part reference or several, is refused at its end (`object.second_whole`).
//! The same whole over two part references is one whole. Moving a part from one whole to another
//! in one order passes, a deleted whole does not count, and objects that already had several
//! wholes stay as they are and are counted at the start. An explicit transaction is checked at its
//! end, with the links of all its requests.

use i3cm_client::{Client, ClientError, Order};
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
                    let url = db.database("wholes_test").await.unwrap();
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

fn ty(name: &str) -> Value {
    let (ns, local) = name.split_once(':').unwrap();
    json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
        "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
        "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
}

fn part_ref(name: &str, holder: &str, end: &str, max: Option<u32>, target: &str, back: &str) -> Value {
    json!({"name": name, "holder": {"type": holder, "end": end, "min": 0, "max": max},
        "target": {"type": target, "end": back, "min": 0, "max": null}, "partOf": true, "ordered": false})
}

/// The kernel catalog plus a module `wh`: notes that may be a part of a document or of a box,
/// over two part references, and of a document over a third one (`main`).
fn catalog() -> Catalog {
    let mut c = kernel_catalog();
    for t in ["wh:Doc", "wh:Box", "wh:Note"] {
        c.types.push(serde_json::from_value(ty(t)).unwrap());
    }
    c.references.push(serde_json::from_value(part_ref("wh:Note.doc", "wh:Note", "doc", Some(1), "wh:Doc", "notes")).unwrap());
    c.references.push(serde_json::from_value(part_ref("wh:Note.box", "wh:Note", "box", Some(1), "wh:Box", "notes")).unwrap());
    c.references.push(serde_json::from_value(part_ref("wh:Note.main", "wh:Note", "main", Some(1), "wh:Doc", "mainNotes")).unwrap());
    c.modules.push(
        serde_json::from_value(json!({"name": "wh", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "profiles": [{"name": "wh:notes", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["wh:Note", "wh:Box"], "room": "root"}]}]}))
        .unwrap(),
    );
    c
}

struct Env {
    admin: Client,
    base: String,
    root: Uuid,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), Model::new(catalog()).unwrap(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-wholes-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    let root = admin.rooms().await.unwrap()["root"];
    Env { admin, base, root }
}

async fn sql() -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c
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

impl Env {
    async fn make(&self, t: &str) -> Uuid {
        let mut o = Order::new();
        o.create("x", Some(self.root), json!({t: {"title": t}}));
        self.admin.order(&o).await.unwrap().created["x"]
    }

    /// A new note, a part of `whole` over `reference`; with the id of the link.
    async fn note_in(&self, reference: &str, whole: Uuid) -> (Uuid, Uuid) {
        let mut o = Order::new();
        o.create("n", Some(self.root), json!({"wh:Note": {"title": "note"}}));
        o.link(reference, "n", whole);
        let r = self.admin.order(&o).await.unwrap();
        (r.created["n"], r.links[0])
    }

    /// A person with a login and `profile` assigned at the root.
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

    async fn begin(&self) -> Uuid {
        let v = self.admin.post_value("/transactions", &json!({})).await.unwrap();
        v["id"].as_str().unwrap().parse().unwrap()
    }

    /// A request of transaction `t` with `ops`.
    async fn in_tx(&self, t: Uuid, ops: Value) -> Value {
        self.admin.post_value("/orders", &json!({"ops": ops, "transaction": t.to_string()})).await.unwrap()
    }

    /// The end of transaction `t`, a dry run or for real.
    async fn end(&self, t: Uuid, dry_run: bool) -> Result<Value, ClientError> {
        self.admin.post_value(&format!("/transactions/{t}/end"), &json!({"dry_run": dry_run})).await
    }

    /// The live wholes of `id`, over the part references to documents and boxes.
    async fn wholes(&self, id: Uuid) -> Vec<Uuid> {
        let c = sql().await;
        let rows = c
            .query(
                "SELECT x.b_id FROM (SELECT b_id, a_id FROM r_wh_note_doc WHERE valid_to IS NULL UNION ALL SELECT b_id, a_id FROM r_wh_note_box WHERE valid_to IS NULL \
                 UNION ALL SELECT b_id, a_id FROM r_wh_note_main WHERE valid_to IS NULL) x \
                 JOIN object_state s ON s.object_id=x.b_id AND s.valid_to IS NULL AND s.deleted_at IS NULL WHERE x.a_id=$1",
                &[&id],
            )
            .await
            .unwrap();
        rows.iter().map(|r| r.get(0)).collect()
    }
}

/// A `@partOf` reference that is a list is refused when the catalog is loaded; several single part
/// references on one type stay allowed.
#[test]
fn a_part_reference_names_one_whole() {
    assert!(Model::new(catalog()).is_ok(), "two single part references on one type");
    for max in [None, Some(2)] {
        let mut c = catalog();
        c.references.push(serde_json::from_value(part_ref("wh:Note.boxes", "wh:Note", "boxes", max, "wh:Box", "listed")).unwrap());
        let e = Model::new(c).unwrap_err();
        assert_eq!(e.error_id, "reference.part_of_list", "{max:?}");
        assert_eq!(e.params["reference"], "wh:Note.boxes");
    }
    // a list that is no part reference stays allowed
    let mut c = catalog();
    let mut r = part_ref("wh:Note.seen", "wh:Note", "seen", None, "wh:Box", "seenBy");
    r["partOf"] = json!(false);
    c.references.push(serde_json::from_value(r).unwrap());
    assert!(Model::new(c).is_ok());
}

/// A second live whole is refused at the end of the order, over another part reference or in one
/// order with both links; a dry run reports it the same way and leaves nothing behind.
#[tokio::test]
async fn a_second_whole_is_refused() {
    let env = env().await;
    let doc = env.make("wh:Doc").await;
    let bx = env.make("wh:Box").await;
    let (n, _) = env.note_in("wh:Note.doc", doc).await;

    let mut o = Order::new();
    o.link("wh:Note.box", n, bx);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_id(&e), "object.second_whole", "{e}");
    assert_eq!(e.status(), Some(409));
    let p = params(&e);
    assert_eq!(p["id"], n.to_string());
    assert_eq!(p["count"], 2);
    assert!(p["references"].as_str().unwrap().contains("wh:Note.doc") && p["references"].as_str().unwrap().contains("wh:Note.box"), "{p}");
    assert_eq!(env.wholes(n).await, vec![doc], "nothing changed");

    // the dry run of the same order refuses alike
    let mut o = Order::new().dry_run();
    o.link("wh:Note.box", n, bx);
    assert_eq!(err_id(&env.admin.order(&o).await.unwrap_err()), "object.second_whole");
    assert_eq!(env.wholes(n).await, vec![doc]);

    // a new object with two wholes in one order
    let mut o = Order::new();
    o.create("n", Some(env.root), json!({"wh:Note": {"title": "two"}}));
    o.link("wh:Note.doc", "n", doc);
    o.link("wh:Note.box", "n", bx);
    assert_eq!(err_id(&env.admin.order(&o).await.unwrap_err()), "object.second_whole");
    let mut o = Order::new().dry_run();
    o.create("n", Some(env.root), json!({"wh:Note": {"title": "two"}}));
    o.link("wh:Note.doc", "n", doc);
    o.link("wh:Note.box", "n", bx);
    assert_eq!(err_id(&env.admin.order(&o).await.unwrap_err()), "object.second_whole");
}

/// The refusal names neither a whole the caller cannot read nor counts it. A note from before
/// with two wholes, a box and a document; the caller reads notes and boxes but not documents:
/// moving the note to another box is refused with one whole counted, and neither the document
/// nor the reference to it is named.
#[tokio::test]
async fn a_second_whole_counts_only_wholes_the_caller_reads() {
    let env = env().await;
    let doc = env.make("wh:Doc").await;
    let bx = env.make("wh:Box").await;
    let bx2 = env.make("wh:Box").await;
    let (n, _) = env.note_in("wh:Note.box", bx).await;
    let c = sql().await;
    let row = c.query_one("SELECT tenant_id, valid_from FROM r_wh_note_box WHERE a_id=$1 AND valid_to IS NULL", &[&n]).await.unwrap();
    let (tenant, from): (Uuid, i64) = (row.get(0), row.get(1));
    // the second whole as an earlier version left it
    c.execute(
        "INSERT INTO r_wh_note_doc (tenant_id, id, a_id, b_id, valid_from) VALUES ($1,$2,$3,$4,$5)",
        &[&tenant, &Uuid::new_v4(), &n, &doc, &from],
    )
    .await
    .unwrap();
    let u = env.user("wh:notes").await;

    let mut o = Order::new();
    o.link_replace("wh:Note.box", n, bx2);
    let e = u.order(&o).await.unwrap_err();
    assert_eq!(err_id(&e), "object.second_whole", "{e}");
    let p = params(&e);
    assert_eq!(p["id"], n.to_string());
    assert_eq!(p["count"], 1, "{p}");
    assert_eq!(p["references"], "wh:Note.box", "the reference to the document is not named: {p}");
    // the admin reads both
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(params(&e)["count"], 2);
    assert_eq!(params(&e)["references"], "wh:Note.box, wh:Note.doc");
}

/// Only the end state counts: moving a part to another whole, over the same part reference or
/// another one, in one order passes. A clone of a whole takes its parts along, each with one whole.
#[tokio::test]
async fn moving_a_part_in_one_order_passes() {
    let env = env().await;
    let doc = env.make("wh:Doc").await;
    let doc2 = env.make("wh:Doc").await;
    let bx = env.make("wh:Box").await;
    let (n, l) = env.note_in("wh:Note.doc", doc).await;

    // to a box: the new link first, then the old one ended
    let mut o = Order::new();
    o.link("wh:Note.box", n, bx);
    o.unlink("wh:Note.doc", l);
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!(env.wholes(n).await, vec![bx]);
    // back to another document: the old link ended first
    let mut o = Order::new();
    o.unlink("wh:Note.box", r.links[0]);
    o.link("wh:Note.doc", n, doc2);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.wholes(n).await, vec![doc2]);
    // over the same reference with replace
    let mut o = Order::new();
    o.link_replace("wh:Note.doc", n, doc);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.wholes(n).await, vec![doc]);

    // a clone of the document: its note comes along, a part of the clone only
    let v = env.admin.post_value("/orders", &json!({"ops": [{"op": "clone", "id": doc, "ref": "c"}]})).await.unwrap();
    let c: Uuid = v["created"]["c"].as_str().unwrap().parse().unwrap();
    let rows = sql().await.query("SELECT a_id FROM r_wh_note_doc WHERE b_id=$1 AND valid_to IS NULL", &[&c]).await.unwrap();
    assert_eq!(rows.len(), 1, "the clone has its note");
    let copy: Uuid = rows[0].get(0);
    assert_ne!(copy, n);
    assert_eq!(env.wholes(copy).await, vec![c]);
}

/// The rule is about wholes, not links: the same whole over two part references is one whole.
#[tokio::test]
async fn the_same_whole_twice_is_one_whole() {
    let env = env().await;
    let doc = env.make("wh:Doc").await;
    let (n, _) = env.note_in("wh:Note.doc", doc).await;
    let mut o = Order::new();
    o.link("wh:Note.main", n, doc);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.wholes(n).await, vec![doc, doc]);
    // a second, other whole is still refused, with the count of wholes
    let doc2 = env.make("wh:Doc").await;
    let mut o = Order::new();
    o.link_replace("wh:Note.main", n, doc2);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_id(&e), "object.second_whole", "{e}");
    assert_eq!(params(&e)["count"], 2);
}

/// An explicit transaction is checked at its end with the links of all its requests: a second
/// whole linked in an earlier request, or the two links in two requests, are refused at the end
/// (its dry run alike); a move over two requests, in either sequence, passes.
#[tokio::test]
async fn a_transaction_is_checked_at_its_end() {
    let env = env().await;
    let doc = env.make("wh:Doc").await;
    let bx = env.make("wh:Box").await;

    // the second whole in an earlier request
    let (n, _) = env.note_in("wh:Note.doc", doc).await;
    let t = env.begin().await;
    env.in_tx(t, json!([{"op": "link", "reference": "wh:Note.box", "from": n.to_string(), "to": bx.to_string()}])).await;
    let e = env.end(t, true).await.unwrap_err();
    assert_eq!(err_id(&e), "object.second_whole", "dry run: {e}");
    let e = env.end(t, false).await.unwrap_err();
    assert_eq!(err_id(&e), "object.second_whole", "{e}");
    assert_eq!(e.status(), Some(409));
    assert_eq!(params(&e)["id"], n.to_string());
    assert_eq!(env.wholes(n).await, vec![doc], "nothing changed");

    // both links in two requests
    let m = env.make("wh:Note").await;
    let t = env.begin().await;
    env.in_tx(t, json!([{"op": "link", "reference": "wh:Note.doc", "from": m.to_string(), "to": doc.to_string()}])).await;
    env.in_tx(t, json!([{"op": "link", "reference": "wh:Note.box", "from": m.to_string(), "to": bx.to_string()}])).await;
    assert_eq!(err_id(&env.end(t, true).await.unwrap_err()), "object.second_whole");
    assert_eq!(err_id(&env.end(t, false).await.unwrap_err()), "object.second_whole");
    assert!(env.wholes(m).await.is_empty());

    // a move over two requests: the old link ended first, then the new one
    let (p, l) = env.note_in("wh:Note.doc", doc).await;
    let t = env.begin().await;
    env.in_tx(t, json!([{"op": "unlink", "reference": "wh:Note.doc", "id": l}])).await;
    let v = env.in_tx(t, json!([{"op": "link", "reference": "wh:Note.box", "from": p.to_string(), "to": bx.to_string()}])).await;
    let lb: Uuid = v["links"][0].as_str().unwrap().parse().unwrap();
    env.end(t, true).await.unwrap();
    env.end(t, false).await.unwrap();
    assert_eq!(env.wholes(p).await, vec![bx]);
    // and back: the new link first, then the old one ended
    let t = env.begin().await;
    env.in_tx(t, json!([{"op": "link", "reference": "wh:Note.doc", "from": p.to_string(), "to": doc.to_string()}])).await;
    env.in_tx(t, json!([{"op": "unlink", "reference": "wh:Note.box", "id": lb}])).await;
    env.end(t, false).await.unwrap();
    assert_eq!(env.wholes(p).await, vec![doc]);
}

/// A link to a deleted whole is not live: the part may get a new whole. The kernel deletes the
/// parts with their whole, so such a part stems from data the kernel did not write; it is made
/// here by marking the whole deleted in the database.
#[tokio::test]
async fn a_deleted_whole_does_not_count() {
    let env = env().await;
    let doc = env.make("wh:Doc").await;
    let bx = env.make("wh:Box").await;
    let (n, _) = env.note_in("wh:Note.doc", doc).await;
    sql().await.execute("UPDATE object_state SET deleted_at=now() WHERE object_id=$1 AND valid_to IS NULL", &[&doc]).await.unwrap();
    assert!(env.wholes(n).await.is_empty());
    let mut o = Order::new();
    o.link("wh:Note.box", n, bx);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.wholes(n).await, vec![bx]);
}

/// Objects that are already parts of two wholes stay so: they are counted per tenant at the start,
/// other writes to them pass, ending one of their wholes passes, and a further whole is refused.
#[tokio::test]
async fn several_wholes_from_before_stay_and_are_counted() {
    let env = env().await;
    let doc = env.make("wh:Doc").await;
    let bx = env.make("wh:Box").await;
    let bx2 = env.make("wh:Box").await;
    let (n, _) = env.note_in("wh:Note.doc", doc).await;
    let (single, _) = env.note_in("wh:Note.doc", doc).await;
    let c = sql().await;
    let row = c.query_one("SELECT tenant_id, valid_from FROM r_wh_note_doc WHERE a_id=$1 AND valid_to IS NULL", &[&n]).await.unwrap();
    let (tenant, from): (Uuid, i64) = (row.get(0), row.get(1));
    // the second whole as an earlier version left it
    c.execute(
        "INSERT INTO r_wh_note_box (tenant_id, id, a_id, b_id, valid_from) VALUES ($1,$2,$3,$4,$5)",
        &[&tenant, &Uuid::new_v4(), &n, &bx, &from],
    )
    .await
    .unwrap();
    let mut both = env.wholes(n).await;
    both.sort();
    let mut want = vec![doc, bx];
    want.sort();
    assert_eq!(both, want);

    // counted per tenant, with the object as an example; the note with one whole is not
    let model = Model::new(catalog()).unwrap();
    let found = i3cm_store::order::several_wholes(&c, &model, 5).await.unwrap();
    let mine: Vec<_> = found.iter().filter(|(t, _, _)| *t == tenant).collect();
    assert_eq!(mine.len(), 1, "{found:?}");
    assert_eq!(mine[0].1, 1);
    assert_eq!(mine[0].2, vec![n]);
    assert!(!mine[0].2.contains(&single));
    // the count of a serving start finds it too, unless another instance counts at the moment
    let store = Store::connect(&db_url(), Model::new(catalog()).unwrap(), 2).await.unwrap();
    let found = store.count_several_wholes().await.unwrap().expect("no other count runs");
    assert!(found.iter().any(|(t, _, ids)| *t == tenant && ids == &vec![n]), "{found:?}");
    let mut other = sql().await;
    let tx = other.transaction().await.unwrap();
    tx.execute("SELECT pg_advisory_xact_lock($1)", &[&i3cm_store::SEVERAL_WHOLES_LOCK]).await.unwrap();
    assert!(store.count_several_wholes().await.unwrap().is_none(), "another instance counts");
    tx.rollback().await.unwrap();

    // other writes to it pass
    let mut o = Order::new();
    o.update(n, json!({"wh:Note": {"title": "still two"}}));
    env.admin.order(&o).await.unwrap();
    // replacing one of its wholes by a new one is refused: the object gains a whole and still
    // ends the order with two
    let mut o = Order::new();
    o.link_replace("wh:Note.box", n, bx2);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_id(&e), "object.second_whole", "{e}");
    assert_eq!(params(&e)["count"], 2);
    // a new object like it (`sameWholeAs`) would be a part of both its wholes: refused, named by
    // the id it would have had, and nothing is created
    let e = env
        .admin
        .post_value(
            "/orders",
            &json!({"ops": [{"op": "create", "ref": "m", "room": env.root, "sameWholeAs": n, "types": {"wh:Note": {"title": "like"}}}]}),
        )
        .await
        .unwrap_err();
    assert_eq!(err_id(&e), "object.second_whole", "{e}");
    let p = params(&e);
    assert_eq!(p["count"], 2, "{p}");
    let m: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    assert_ne!(m, n);
    assert!(env.wholes(m).await.is_empty(), "nothing created");
    // ending one of its wholes passes, and leaves one
    let l: Uuid = c.query_one("SELECT id FROM r_wh_note_doc WHERE a_id=$1 AND valid_to IS NULL", &[&n]).await.unwrap().get(0);
    let mut o = Order::new();
    o.unlink("wh:Note.doc", l);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.wholes(n).await, vec![bx]);
    let found = i3cm_store::order::several_wholes(&c, &model, 5).await.unwrap();
    assert!(found.iter().all(|(t, _, _)| *t != tenant), "{found:?}");
}

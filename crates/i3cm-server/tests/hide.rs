//! Hidden objects: the right `hide`, hiding and showing again with an audit line, what a caller
//! without the right sees (nothing, on every read path), what a caller with it sees (by id
//! always, in lists only with `hidden=true`), parts hidden through their whole, frozen objects,
//! the order that creates the object, and `may`.

use i3cm_client::{Client, ClientError, ListQuery, Order};
use i3cm_core::Model;
use i3cm_core::catalog::{Art, Catalog};
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::sync::OnceLock;
use uuid::Uuid;

static DB_URL: OnceLock<String> = OnceLock::new();

/// The levels of the chain of part types in the model: one more than parts take the hidden
/// state of their whole.
const DEEP: usize = i3cm_core::catalog::HIDDEN_DEPTH + 1;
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
                    let url = db.database("hide_test").await.unwrap();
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

/// The kernel catalog plus a module `h`: mails with content, a searchable title and a text;
/// attachments as parts of a mail; tasks pointing to a mail; a view over the mails with the text
/// as a file; a named filter. Profiles: readers, reviewers who may hide mails (and through them
/// their attachments), and `*` on mails.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let ty = |name: &str, content: bool, texts: &[&str]| {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": false, "searchable": "A"},
                           {"name": "sent", "vt": {"kind": "date"}, "required": false, "list": false, "indexed": true, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": if content { json!({"mediaType": null}) } else { Value::Null },
            "textTypes": texts}))
        .unwrap()
    };
    c.types.push(ty("h:Mail", true, &["h:txt"]));
    c.types.push(ty("h:Att", false, &[]));
    c.types.push(ty("h:Task", false, &[]));
    c.text_types.push(
        serde_json::from_value(json!({"name": "h:txt", "mediaType": "text/plain", "owner": "h:Mail", "grep": true, "derived": false}))
            .unwrap(),
    );
    let r = |name: &str, holder: &str, hend: &str, target: &str, tend: &str, part_of: bool| {
        serde_json::from_value(json!({"name": name, "holder": {"type": holder, "end": hend, "min": 0, "max": 1},
            "target": {"type": target, "end": tend, "min": 0, "max": null}, "partOf": part_of, "ordered": false}))
        .unwrap()
    };
    c.references.push(r("h:Att.mail", "h:Att", "mail", "h:Mail", "atts", true));
    c.references.push(r("h:Task.mail", "h:Task", "mail", "h:Mail", "tasks", false));
    // a chain of part types one below the other, deeper than parts take the hidden state
    let chain: Vec<String> = (0..=DEEP).map(|i| format!("h:L{i}")).collect();
    for (i, t) in chain.iter().enumerate() {
        c.types.push(ty(t, false, &[]));
        if i > 0 {
            c.references.push(r(&format!("{t}.up"), t, "up", &chain[i - 1], "down", true));
        }
    }
    let plus = |art: &[&str], types: &[&str]| json!({"sign": "+", "art": art, "types": types, "room": "root"});
    c.modules.push(
        serde_json::from_value(json!({"name": "h", "requires": ["base"], "rooms": [], "mandatory": true,
            "i18n": {"en": "h-Mail-name = { $title }\nh-Att-name = { $title }\nh-Task-name = { $title }\n"},
            "filters": [{"name": "h:spam", "type": "h:Mail", "where": "title = 'spam'"}],
            "aspects": [{"name": "h:mails", "entry": {"type": "h:Mail", "groupBy": []},
                "nodes": {"h:Mail": {"attributes": [], "subNodes": [], "files": [{"name": "body.txt", "path": "_texts.`h:txt`"}], "tabs": [], "functions": [], "filesFirst": true}}}],
            "profiles": [
                {"name": "h:reader", "rights": [plus(&["read"], &["h:Mail", "h:Att", "h:Task"]), plus(&["read"], &chain.iter().map(String::as_str).collect::<Vec<_>>())]},
                {"name": "h:writer", "rights": [plus(&["read", "write", "create", "delete", "freeze"], &["h:Mail", "h:Att", "h:Task"])]},
                {"name": "h:atthider", "rights": [plus(&["read", "hide"], &["h:Att"])]},
                {"name": "h:reviewer", "rights": [plus(&["read", "history"], &["h:Mail", "h:Att", "h:Task"]), plus(&["hide"], &["h:Mail"])]},
                {"name": "h:star", "rights": [plus(&["*"], &["h:Mail"])]},
                {"name": "h:grouper", "rights": [plus(&["grant"], &["base:Group", "base:GroupMembership"])]}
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
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-hide-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env { admin: Client::new(&base, &init.token), base, store, tenant: init.tenant }
}

async fn sql() -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c
}

impl Env {
    async fn user(&self, profile: &str) -> (Uuid, Client) {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        self.admin.assign(profile, id).await.unwrap();
        let tok = self.admin.create_token(id).await.unwrap();
        (id, Client::new(&self.base, &tok))
    }

    /// A mail with content and a text.
    async fn mail(&self, title: &str, text: &str) -> Uuid {
        let mut o = Order::new();
        o.create("m", None, json!({"h:Mail": {"title": title, "sent": "2026-01-15"}}));
        o.content("m", b"bytes", "text/plain", Some("m.txt"));
        o.text("m", "h:txt", text);
        self.admin.order(&o).await.unwrap().created["m"]
    }

    async fn att(&self, mail: Uuid, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("a", None, json!({"h:Att": {"title": title}}));
        o.link("h:Att.mail", "a", mail);
        self.admin.order(&o).await.unwrap().created["a"]
    }

    async fn task(&self, mail: Uuid, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("t", None, json!({"h:Task": {"title": title}}));
        o.link("h:Task.mail", "t", mail);
        self.admin.order(&o).await.unwrap().created["t"]
    }

    async fn may(&self, account: Uuid, id: Uuid, art: Art) -> bool {
        let c = self.store.client().await.unwrap();
        let ctx = self.store.ctx(self.tenant, account).await.unwrap();
        self.store.may_on(&**c, &ctx, id, art, None).await.unwrap()
    }
}

fn one(f: impl FnOnce(&mut Order)) -> Order {
    let mut o = Order::new();
    f(&mut o);
    o
}

fn err_id(e: ClientError) -> String {
    e.error_id().unwrap_or_default().to_string()
}

/// The ids in a JSON list of summaries or hits (`id` per entry).
fn ids_in(v: &Value) -> Vec<Uuid> {
    let list = v.as_array().or_else(|| v["hits"].as_array()).or_else(|| v["objects"].as_array()).cloned().unwrap_or_default();
    list.iter().filter_map(|x| x["id"].as_str().and_then(|s| s.parse().ok())).collect()
}

async fn listed(c: &Client, path: &str, q: &[(&str, &str)]) -> Vec<Uuid> {
    ids_in(&c.get_q_value(path, q).await.unwrap())
}

/// The audit lines of the tenant with this action, as (identity, target).
async fn audit(e: &Env, action: &str) -> Vec<(Uuid, String)> {
    sql()
        .await
        .query("SELECT identity, target FROM txn_audit WHERE tenant_id=$1 AND action=$2 ORDER BY txn, seq", &[&e.tenant, &action])
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get::<_, Option<String>>(1).unwrap_or_default()))
        .collect()
}

/// A reviewer hides a mail with a reason: the object carries `hidden` with time, account and
/// reason, has no new version, and the audit trail has a line; hiding it again changes nothing;
/// showing it again ends `hidden` with a line of its own.
#[tokio::test]
async fn hide_and_unhide_with_audit() {
    let e = env().await;
    let m = e.mail("offer", "cheap").await;
    let before = e.admin.get_object(m, None).await.unwrap();
    let (rid, rv) = e.user("h:reviewer").await;
    rv.order(&one(|o| {
        o.hide(m, Some("spam"));
    }))
    .await
    .unwrap();
    let v = rv.get_object(m, None).await.unwrap();
    let h = v.hidden.clone().expect("hidden");
    assert_eq!((h["by"].as_str(), h["reason"].as_str()), (Some(rid.to_string().as_str()), Some("spam")), "{h}");
    assert!(h["at"].is_string() && h["onBehalfOf"].is_null() && h.get("inheritedFrom").is_none(), "{h}");
    assert_eq!(v.version, before.version, "hiding makes no version");
    assert_eq!(audit(&e, "hide").await, vec![(rid, m.to_string())]);
    // again: nothing changes, no second line
    rv.order(&one(|o| {
        o.hide(m, Some("other"));
    }))
    .await
    .unwrap();
    assert_eq!(rv.get_object(m, None).await.unwrap().hidden.unwrap()["reason"], "spam");
    assert_eq!(audit(&e, "hide").await.len(), 1);
    // the administrator (guardian) holds hide as well
    assert!(e.admin.get_object(m, None).await.unwrap().hidden.is_some());

    rv.order(&one(|o| {
        o.unhide(m);
    }))
    .await
    .unwrap();
    let v = rv.get_object(m, None).await.unwrap();
    assert!(v.hidden.is_none());
    assert_eq!(v.version, before.version);
    assert_eq!(audit(&e, "unhide").await, vec![(rid, m.to_string())]);
    // showing what is not hidden changes nothing
    rv.order(&one(|o| {
        o.unhide(m);
    }))
    .await
    .unwrap();
    assert_eq!(audit(&e, "unhide").await.len(), 1);

    // without the right: refused; reading alone does not hide
    let (_, r) = e.user("h:reader").await;
    assert_eq!(
        err_id(
            r.order(&one(|o| {
                o.hide(m, None);
            }))
            .await
            .unwrap_err()
        ),
        "rights.denied"
    );
    let (_, w) = e.user("h:writer").await;
    assert_eq!(
        err_id(
            w.order(&one(|o| {
                o.hide(m, None);
            }))
            .await
            .unwrap_err()
        ),
        "rights.denied",
        "write does not hide"
    );
    // `*` covers hide
    let (_, s) = e.user("h:star").await;
    s.order(&one(|o| {
        o.hide(m, Some("star"));
    }))
    .await
    .unwrap();
    assert_eq!(s.get_object(m, None).await.unwrap().hidden.unwrap()["reason"], "star");
    // what shapes rights and rooms never hides
    let any_room = e.admin.get_object(m, None).await.unwrap().room.unwrap();
    assert_eq!(
        err_id(
            e.admin
                .order(&one(|o| {
                    o.hide(any_room, None);
                }))
                .await
                .unwrap_err()
        ),
        "hide.structural"
    );
}

/// For a caller without `hide`, a hidden mail and its attachment behave as if not readable on
/// every read path: object, content, texts, versions, lists, named filters, counts, ends, room
/// listings, search and default views, the view and its files, grep, locks and orders.
#[tokio::test]
async fn without_hide_a_hidden_object_is_nowhere() {
    let e = env().await;
    let m = e.mail("spam", "zebrafish offer").await;
    let a = e.att(m, "spam attachment").await;
    let t = e.task(m, "follow up").await;
    let other = e.mail("ham", "zebrafish lunch").await;
    let (rid, r) = e.user("h:reader").await;
    // before: everything readable
    assert!(r.get_object(m, None).await.is_ok() && r.get_object(a, None).await.is_ok());
    assert!(listed(&r, "/types/h:Mail/objects", &[]).await.contains(&m));
    e.admin
        .order(&one(|o| {
            o.hide(m, Some("spam"));
        }))
        .await
        .unwrap();

    let nf = |x: Result<_, ClientError>| x.map(|_| ()).map_err(|e| (e.status(), err_id(e)));
    for id in [m, a] {
        assert_eq!(nf(r.get_object(id, None).await), Err((Some(404), "object.not_found".into())), "{id}");
        assert_eq!(r.versions(id).await.map(|_| ()).map_err(|e| e.status()), Err(Some(404)));
    }
    assert_eq!(r.get_content(m).await.map(|_| ()).map_err(|e| e.status()), Err(Some(404)));
    assert_eq!(r.get_text(m, "h:txt").await.map(|_| ()).map_err(|e| e.status()), Err(Some(404)));
    let batch = r.post_value("/objects/batch", &json!({"ids": [m, other]})).await.unwrap();
    assert_eq!(batch["missing"], json!([m]), "{batch}");
    // lists, filters, counts
    assert_eq!(listed(&r, "/types/h:Mail/objects", &[]).await, vec![other]);
    assert_eq!(listed(&r, "/types/h:Mail/objects", &[("where", "title = 'spam'")]).await, Vec::<Uuid>::new());
    assert_eq!(listed(&r, "/types/h:Mail/objects", &[("where", "@h:spam")]).await, Vec::<Uuid>::new());
    assert_eq!(listed(&r, "/types/h:Att/objects", &[]).await, Vec::<Uuid>::new(), "the part is hidden with its whole");
    assert_eq!(r.list("h:Mail", &ListQuery::default()).await.unwrap().len(), 1);
    let groups = r.group_counts("h:Mail", "sent", "year", None, None).await.unwrap();
    assert_eq!(groups.iter().map(|g| g.count).sum::<i64>(), 1, "counts leave it out");
    // ends of a readable task, rooms
    assert_eq!(r.ends(t, "mail", 50, 0).await.unwrap().len(), 0);
    let root = e.admin.get_object(other, None).await.unwrap().room.unwrap();
    let in_root: Vec<Uuid> = r.room_objects(root, 500, 0).await.unwrap().iter().map(|s| s.id).collect();
    assert!(in_root.contains(&other) && !in_root.contains(&m) && !in_root.contains(&a), "{in_root:?}");
    // search and default views
    let hits = listed(&r, "/search", &[("q", "zebrafish"), ("all", "true")]).await;
    assert_eq!(hits, vec![other], "search");
    let dv = r.default_views(&[m, other], true, None).await.unwrap();
    assert!(dv["missing"].as_array().unwrap().contains(&json!(m)), "{dv}");
    // the view, its files and grep
    let nodes: Vec<String> = r.aspect_children("h:mails", "").await.unwrap().iter().map(|n| n.display_name.clone()).collect();
    assert_eq!(nodes, vec!["ham".to_string()], "{nodes:?}");
    let ex = r.tool_exec("/", &["grep", "-r", "zebrafish", "/h:mails"]).await.unwrap();
    let out = ex["stdout"].as_str().unwrap_or_default();
    assert!(out.contains("ham") && !out.contains("spam"), "{ex}");
    let idx = r.aspect_index("h:mails", "", None).await.unwrap();
    assert!(!idx.contains("spam") && !idx.contains(&m.to_string()), "{idx}");
    // by id over the built-in view
    assert!(r.aspect_index("_id", &format!("o:{m}"), Some(&m.to_string())).await.is_err());
    // writes and locks as for an unknown id
    assert_eq!(
        err_id(
            r.order(&one(|o| {
                o.update(m, json!({"h:Mail": {"title": "x"}}));
            }))
            .await
            .unwrap_err()
        ),
        "object.not_found"
    );
    assert!(r.post_value("/locks", &json!({"objects": [m], "ttl": 60})).await.is_err());
    // may: false for every art; reading the task still works
    for art in [Art::Read, Art::Write, Art::Delete, Art::Hide] {
        assert!(!e.may(rid, m, art).await, "{art:?}");
        assert!(!e.may(rid, a, art).await, "{art:?} on the part");
    }
    assert!(e.may(rid, t, Art::Read).await);
    // hidden=true changes nothing without the right; `_hidden` is not for them
    assert_eq!(listed(&r, "/types/h:Mail/objects", &[("hidden", "true")]).await, vec![other]);
    let bad = r.get_q_value("/types/h:Mail/objects", &[("where", "_hidden = true")]).await.unwrap_err();
    assert_eq!(err_id(bad), "query.hidden_needs_right");
}

/// A caller with `hide` reads a hidden object by id always, sees it in lists, search and
/// counts only with `hidden=true`, and filters on `_hidden`; `may` answers as for any object.
#[tokio::test]
async fn with_hide_by_id_always_in_lists_with_hidden_true() {
    let e = env().await;
    let m = e.mail("spam", "zebrafish offer").await;
    let a = e.att(m, "spam attachment").await;
    let t = e.task(m, "follow up").await;
    let other = e.mail("ham", "zebrafish lunch").await;
    let (vid, v) = e.user("h:reviewer").await;
    v.order(&one(|o| {
        o.hide(m, None);
    }))
    .await
    .unwrap();

    assert!(v.get_object(m, None).await.unwrap().hidden.is_some());
    let part = v.get_object(a, None).await.unwrap();
    assert_eq!(part.hidden.expect("inherited")["inheritedFrom"], json!(m.to_string()), "hide on the mail reaches its attachment");
    assert_eq!(v.get_text(m, "h:txt").await.unwrap(), "zebrafish offer");
    assert!(v.versions(m).await.is_ok());

    let yes = [("hidden", "true")];
    assert_eq!(listed(&v, "/types/h:Mail/objects", &[]).await, vec![other]);
    let mut both = listed(&v, "/types/h:Mail/objects", &yes).await;
    both.sort();
    let mut want = vec![m, other];
    want.sort();
    assert_eq!(both, want);
    assert_eq!(listed(&v, "/types/h:Mail/objects", &[("where", "_hidden = true"), ("hidden", "true")]).await, vec![m]);
    assert_eq!(listed(&v, "/types/h:Mail/objects", &[("where", "_hidden = false"), ("hidden", "true")]).await, vec![other]);
    assert_eq!(
        listed(&v, "/types/h:Mail/objects", &[("where", "_hidden = true")]).await,
        Vec::<Uuid>::new(),
        "without hidden=true lists leave it out"
    );
    assert_eq!(listed(&v, "/types/h:Att/objects", &yes).await, vec![a]);
    assert_eq!(listed(&v, "/search", &[("q", "zebrafish"), ("all", "true")]).await, vec![other]);
    let mut hits = listed(&v, "/search", &[("q", "zebrafish"), ("all", "true"), ("hidden", "true")]).await;
    hits.sort();
    assert_eq!(hits, want);
    assert_eq!(ids_in(&v.get_q_value(&format!("/objects/{t}/ends/mail"), &[]).await.unwrap()), Vec::<Uuid>::new());
    assert_eq!(ids_in(&v.get_q_value(&format!("/objects/{t}/ends/mail"), &yes).await.unwrap()), vec![m]);
    let count = |g: Value| g.as_array().unwrap().iter().map(|x| x["count"].as_i64().unwrap()).sum::<i64>();
    assert_eq!(count(v.get_q_value("/types/h:Mail/groups", &[("attr", "sent"), ("unit", "year")]).await.unwrap()), 1);
    assert_eq!(count(v.get_q_value("/types/h:Mail/groups", &[("attr", "sent"), ("unit", "year"), ("hidden", "true")]).await.unwrap()), 2);
    // by id the default views show it
    let dv = v.default_views(&[m], true, None).await.unwrap();
    assert_eq!(dv["missing"], json!([]), "{dv}");
    for art in [Art::Read, Art::Hide] {
        assert!(e.may(vid, m, art).await, "{art:?}");
    }
    assert!(!e.may(vid, m, Art::Write).await, "hide gives no write");
    assert!(!e.may(vid, other, Art::Write).await);
}

/// Parts take the hidden state of their whole, also parts added later; showing such a part
/// alone is refused with `hide.inherited`; showing the whole shows the parts.
#[tokio::test]
async fn parts_take_the_hidden_state_of_their_whole() {
    let e = env().await;
    let m = e.mail("spam", "x").await;
    e.admin
        .order(&one(|o| {
            o.hide(m, None);
        }))
        .await
        .unwrap();
    let late = e.att(m, "late").await;
    let (_, r) = e.user("h:reader").await;
    assert_eq!(r.get_object(late, None).await.map(|_| ()).map_err(|e| e.status()), Err(Some(404)), "a part added later is hidden too");
    let v = e.admin.get_object(late, None).await.unwrap();
    assert_eq!(v.hidden.unwrap()["inheritedFrom"], json!(m.to_string()));
    let err = e
        .admin
        .order(&one(|o| {
            o.unhide(late);
        }))
        .await
        .unwrap_err();
    assert_eq!((err.status(), err_id(err)), (Some(409), "hide.inherited".to_string()));
    // hidden itself as well: still refused while the whole is hidden
    e.admin
        .order(&one(|o| {
            o.hide(late, Some("own"));
        }))
        .await
        .unwrap();
    assert_eq!(
        err_id(
            e.admin
                .order(&one(|o| {
                    o.unhide(late);
                }))
                .await
                .unwrap_err()
        ),
        "hide.inherited"
    );
    e.admin
        .order(&one(|o| {
            o.unhide(m);
        }))
        .await
        .unwrap();
    assert_eq!(e.admin.get_object(late, None).await.unwrap().hidden.unwrap()["reason"], "own", "its own state stays");
    e.admin
        .order(&one(|o| {
            o.unhide(late);
        }))
        .await
        .unwrap();
    assert!(r.get_object(late, None).await.is_ok() && r.get_object(m, None).await.is_ok());
}

/// A frozen object is hidden and shown again without a new version; an object is hidden in the
/// order that creates it.
#[tokio::test]
async fn frozen_objects_and_the_creating_order() {
    let e = env().await;
    let m = e.mail("frozen", "x").await;
    e.admin
        .order(&one(|o| {
            o.freeze(m);
        }))
        .await
        .unwrap();
    let before = e.admin.get_object(m, None).await.unwrap();
    e.admin
        .order(&one(|o| {
            o.hide(m, Some("late spam"));
        }))
        .await
        .unwrap();
    let v = e.admin.get_object(m, None).await.unwrap();
    assert!(v.frozen && v.hidden.is_some());
    assert_eq!((v.version, v.frozen_version), (before.version, before.frozen_version));
    e.admin
        .order(&one(|o| {
            o.unhide(m);
        }))
        .await
        .unwrap();
    assert_eq!(e.admin.get_object(m, None).await.unwrap().version, before.version);

    let mut o = Order::new();
    o.create("n", None, json!({"h:Mail": {"title": "born hidden"}}));
    o.hide("n", Some("at once"));
    let n = e.admin.order(&o).await.unwrap().created["n"];
    assert_eq!(e.admin.get_object(n, None).await.unwrap().hidden.unwrap()["reason"], "at once");
    let (_, r) = e.user("h:reader").await;
    assert!(r.get_object(n, None).await.is_err());
    // a writer without hide cannot create hidden objects
    let (_, w) = e.user("h:writer").await;
    let mut o = Order::new();
    o.create("n", None, json!({"h:Mail": {"title": "x"}}));
    o.hide("n", None);
    assert_eq!(err_id(w.order(&o).await.unwrap_err()), "rights.denied");
}

/// Reads in a tenant without hidden objects ask nothing more; a hidden object elsewhere costs a
/// read by id one lookup.
#[tokio::test]
async fn no_hidden_objects_no_extra_round_trips() {
    let e = env().await;
    let m = e.mail("plain", "x").await;
    let other = e.mail("other", "y").await;
    let admin = e.store.account_by_login(e.tenant, "admin").await.unwrap();
    let ctx = e.store.ctx(e.tenant, admin).await.unwrap();
    assert!(!ctx.hides);
    let q = i3cm_store::read::ListQuery::default();
    let (_, list0) = i3cm_store::read::count_trips(e.store.list(&ctx, "h:Mail", &q, "en")).await;
    let (_, get0) = i3cm_store::read::count_trips(e.store.get_object(&ctx, m, None, "en")).await;
    e.admin
        .order(&one(|o| {
            o.hide(other, None);
        }))
        .await
        .unwrap();
    let ctx = e.store.ctx(e.tenant, admin).await.unwrap();
    assert!(ctx.hides);
    let (_, list1) = i3cm_store::read::count_trips(e.store.list(&ctx, "h:Mail", &q, "en")).await;
    let (_, get1) = i3cm_store::read::count_trips(e.store.get_object(&ctx, m, None, "en")).await;
    println!("trips without hidden objects: list {list0}, get {get0}; with: list {list1}, get {get1}");
    assert_eq!(list1, list0, "a list asks in the same statements");
    assert_eq!(get1, get0 + 1, "a read by id asks once whether the object is hidden");
}

/// A writer without `hide` meets a hidden object as an unknown id whatever it does: update,
/// content, text, delete, freeze, lock, a link to it, a new part under it; nothing changes.
#[tokio::test]
async fn without_hide_a_hidden_object_cannot_be_written() {
    let e = env().await;
    let m = e.mail("spam", "x").await;
    e.admin
        .order(&one(|o| {
            o.hide(m, None);
        }))
        .await
        .unwrap();
    let (_, w) = e.user("h:writer").await;
    let refused = |r: Result<i3cm_client::OrderResult, ClientError>| r.map(|_| ()).map_err(err_id);
    let nf = Err("object.not_found".to_string());
    assert_eq!(
        refused(
            w.order(&one(|o| {
                o.update(m, json!({"h:Mail": {"title": "x"}}));
            }))
            .await
        ),
        nf,
        "update"
    );
    assert_eq!(
        refused(
            w.order(&one(|o| {
                o.content(m, b"new", "text/plain", None);
            }))
            .await
        ),
        nf,
        "content"
    );
    assert_eq!(
        refused(
            w.order(&one(|o| {
                o.text(m, "h:txt", "new");
            }))
            .await
        ),
        nf,
        "text"
    );
    assert_eq!(
        refused(
            w.order(&one(|o| {
                o.delete(m);
            }))
            .await
        ),
        nf,
        "delete"
    );
    assert_eq!(
        refused(
            w.order(&one(|o| {
                o.freeze(m);
            }))
            .await
        ),
        nf,
        "freeze"
    );
    let mut o = Order::new();
    o.create("t", None, json!({"h:Task": {"title": "t"}}));
    o.link("h:Task.mail", "t", m);
    assert_eq!(refused(w.order(&o).await), nf, "a link to it");
    let mut o = Order::new();
    o.create("a", None, json!({"h:Att": {"title": "a"}}));
    o.link("h:Att.mail", "a", m);
    assert_eq!(refused(w.order(&o).await), nf, "a part under it");
    let lock = w.post_value("/locks", &json!({"objects": [m], "ttl": 60})).await.unwrap_err();
    assert_eq!(lock.status(), Some(404), "lock");
    // an existing visible object linked as a part under the hidden whole: refused as well
    let free = {
        let mut o = Order::new();
        o.create("a", None, json!({"h:Att": {"title": "free"}}));
        w.order(&o).await.unwrap().created["a"]
    };
    assert_eq!(
        refused(
            w.order(&one(|o| {
                o.link("h:Att.mail", free, m);
            }))
            .await
        ),
        nf,
        "attach under it"
    );
    let v = e.admin.get_object(m, None).await.unwrap();
    assert_eq!(v.parts[0].attributes["title"], "spam");
    assert!(!v.frozen && !v.deleted);
    assert_eq!(e.admin.get_text(m, "h:txt").await.unwrap(), "x");
    // with hide the same writer would get through: the refusal is the hiding
    e.admin
        .order(&one(|o| {
            o.unhide(m);
        }))
        .await
        .unwrap();
    w.order(&one(|o| {
        o.update(m, json!({"h:Mail": {"title": "ham"}}));
    }))
    .await
    .unwrap();
}

/// A group is handled with `grant`: who may grant it writes it without reading it. Groups (like
/// memberships and assignments) are never hidden, so a granter never meets a hidden one; a hidden
/// object of another type stays unknown to a granter of groups.
#[tokio::test]
async fn a_granter_sees_groups_but_no_hidden_object() {
    let e = env().await;
    let mut o = Order::new();
    o.create("g", None, json!({"base:Group": {"name": "helpers"}}));
    let g = e.admin.order(&o).await.unwrap().created["g"];
    let (_, gr) = e.user("h:grouper").await;
    gr.order(&one(|o| {
        o.update(g, json!({"base:Group": {"name": "seen"}}));
    }))
    .await
    .expect("a granter writes a group it may grant");
    let hide = one(|o| {
        o.hide(g, None);
    });
    assert_eq!(err_id(e.admin.order(&hide).await.unwrap_err()), "hide.structural");
    let m = e.mail("hidden", "x").await;
    e.admin
        .order(&one(|o| {
            o.hide(m, None);
        }))
        .await
        .unwrap();
    let mut o = Order::new();
    o.create("ms", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.member", "ms", m);
    assert_eq!(err_id(gr.order(&o).await.unwrap_err()), "object.not_found", "a hidden member is unknown");
}

/// A part hidden through a whole the caller cannot read carries `hidden` without naming the
/// whole; a part sixteen levels below a hidden whole is hidden, one level more is not.
#[tokio::test]
async fn inherited_from_and_the_depth_limit() {
    let e = env().await;
    let m = e.mail("spam", "x").await;
    let a = e.att(m, "att").await;
    e.admin
        .order(&one(|o| {
            o.hide(m, None);
        }))
        .await
        .unwrap();
    let (_, h) = e.user("h:atthider").await;
    let v = h.get_object(a, None).await.unwrap();
    let hidden = v.hidden.expect("hidden");
    assert!(hidden.get("inheritedFrom").is_none(), "the whole stays unnamed: {hidden}");
    assert!(h.get_object(m, None).await.is_err());

    let mut ids = vec![];
    let mut o = Order::new();
    for i in 0..=DEEP {
        o.create(&format!("l{i}"), None, json!({format!("h:L{i}"): {"title": format!("l{i}")}}));
        if i > 0 {
            o.link(&format!("h:L{i}.up"), format!("l{i}").as_str(), format!("l{}", i - 1).as_str());
        }
    }
    let created = e.admin.order(&o).await.unwrap().created;
    for i in 0..=DEEP {
        ids.push(created[&format!("l{i}")]);
    }
    e.admin
        .order(&one(|o| {
            o.hide(ids[0], None);
        }))
        .await
        .unwrap();
    let (_, r) = e.user("h:reader").await;
    let depth = i3cm_core::catalog::HIDDEN_DEPTH;
    assert!(r.get_object(ids[depth], None).await.is_err(), "level {depth} is hidden");
    assert!(r.get_object(ids[depth + 1], None).await.is_ok(), "level {} is not", depth + 1);
    let v = e.admin.get_object(ids[depth], None).await.unwrap();
    assert_eq!(v.hidden.unwrap()["inheritedFrom"], json!(ids[0].to_string()));
}

/// The cost of hiding many objects: ten thousand hidden mails beside two thousand visible ones
/// (and a thousand parts of hidden mails), lists and counts timed through the store, and the
/// predicate forms compared on the type table directly.
#[tokio::test]
async fn many_hidden_objects_stay_cheap() {
    let e = env().await;
    let (hidden_n, visible_n, parts_n) = (10_000usize, 2_000usize, 1_000usize);
    let mut mails: Vec<Uuid> = vec![];
    for chunk in 0..(hidden_n + visible_n) / 1000 {
        let mut o = Order::new();
        for i in 0..1000 {
            o.create(&format!("m{i}"), None, json!({"h:Mail": {"title": format!("m{chunk}-{i}")}}));
        }
        let created = e.admin.order(&o).await.unwrap().created;
        mails.extend((0..1000).map(|i| created[&format!("m{i}")]));
    }
    for chunk in 0..parts_n / 500 {
        let mut o = Order::new();
        for i in 0..500 {
            o.create(&format!("a{i}"), None, json!({"h:Att": {"title": "part"}}));
            o.link("h:Att.mail", format!("a{i}").as_str(), mails[chunk * 500 + i]);
        }
        e.admin.order(&o).await.unwrap();
    }
    let db = sql().await;
    let admin = e.store.account_by_login(e.tenant, "admin").await.unwrap();
    // the same list before anything is hidden, for comparison
    let (_, r0) = e.user("h:reader").await;
    let _ = r0.list("h:Mail", &ListQuery { limit: Some(100), ..Default::default() }).await.unwrap();
    let t = std::time::Instant::now();
    let _ = r0.list("h:Mail", &ListQuery { limit: Some(100), ..Default::default() }).await.unwrap();
    let list0_ms = t.elapsed().as_millis();
    let hide: Vec<Uuid> = mails[..hidden_n].to_vec();
    db.execute(
        "INSERT INTO object_hidden (tenant_id, object_id, by_account) SELECT $1, unnest($2::uuid[]), $3",
        &[&e.tenant, &hide, &admin],
    )
    .await
    .unwrap();
    // current statistics of every table the lists read, as the store and autovacuum keep them: the
    // plans must not depend on whether they have been gathered yet (with statistics of the links
    // Postgres expects a far larger set of hidden objects than without)
    let tb = i3cm_store::schema::type_table(model().type_def("h:Mail").unwrap());
    let ta = i3cm_store::schema::type_table(model().type_def("h:Att").unwrap());
    db.batch_execute(&format!("ANALYZE object_hidden; ANALYZE r_h_att_mail; ANALYZE object_state; ANALYZE {tb}; ANALYZE {ta}"))
        .await
        .unwrap();
    let (_, r) = e.user("h:reader").await;
    let _ = r.list("h:Mail", &ListQuery { limit: Some(100), ..Default::default() }).await.unwrap();
    let t = std::time::Instant::now();
    let n = r.list("h:Mail", &ListQuery { limit: Some(100), ..Default::default() }).await.unwrap().len();
    let list_ms = t.elapsed().as_millis();
    assert_eq!(n, 100);
    let t = std::time::Instant::now();
    let atts = r.list("h:Att", &ListQuery { limit: Some(1000), ..Default::default() }).await.unwrap().len();
    let parts_ms = t.elapsed().as_millis();
    assert_eq!(atts, 0, "every part lies under a hidden mail");
    let t = std::time::Instant::now();
    let found = listed(&r, "/search", &[("q", "m1"), ("all", "true")]).await.len();
    let search_ms = t.elapsed().as_millis();
    let _ = found;
    // a caller who may hide mails, asking for the hidden ones as well (`NOT hidden OR may`)
    let (_, v) = e.user("h:reviewer").await;
    let shown = [("hidden", "true"), ("limit", "100")];
    let _ = listed(&v, "/types/h:Mail/objects", &shown).await;
    let t = std::time::Instant::now();
    let n_shown = listed(&v, "/types/h:Mail/objects", &shown).await.len();
    let shown_ms = t.elapsed().as_millis();
    assert_eq!(n_shown, 100, "the hidden mails count for who may hide them");
    // the predicate forms over the whole table: an array, a probe per row plus a hashed set of
    // the parts, the distinct set under `IN` (the form before 0.12.5, hashed only if Postgres
    // expects it to fit in `work_mem`), and `unnest` of the set as an array (the form in use, as
    // `Store::is_hidden_sql` writes it)
    let links = "SELECT a_id, b_id FROM r_h_att_mail WHERE tenant_id=$1 AND valid_to IS NULL";
    let all = format!(
        "WITH RECURSIVE hd(id, d) AS (SELECT h.object_id, 0 FROM object_hidden h WHERE h.tenant_id=$1 UNION SELECT l.a_id, hd.d + 1 FROM hd JOIN ({links}) l ON l.b_id = hd.id WHERE hd.d < 16) SELECT id FROM hd"
    );
    let parts = format!(
        "WITH RECURSIVE hd(id, d) AS (SELECT l.a_id, 1 FROM object_hidden h JOIN ({links}) l ON l.b_id = h.object_id WHERE h.tenant_id=$1 UNION SELECT l.a_id, hd.d + 1 FROM hd JOIN ({links}) l ON l.b_id = hd.id WHERE hd.d < 16) SELECT id FROM hd"
    );
    let set_in = format!("NOT (x.object_id IN ({}))", all.replace("SELECT id FROM hd", "SELECT DISTINCT id FROM hd"));
    let in_use = format!("NOT (x.object_id IN (SELECT unnest(ARRAY({all}))))");
    let forms = [
        ("array", format!("NOT (x.object_id = ANY(ARRAY({all})))")),
        (
            "probe+hashed parts",
            format!(
                "NOT (EXISTS (SELECT 1 FROM object_hidden h WHERE h.tenant_id=$1 AND h.object_id=x.object_id) OR x.object_id IN ({parts}))"
            ),
        ),
        ("set under in", set_in.clone()),
        ("hashed unnest", in_use.clone()),
    ];
    let mut report = format!(
        "{hidden_n} hidden, {visible_n} visible, {parts_n} parts: list of 100 {list_ms} ms (before hiding {list0_ms} ms), list of parts {parts_ms} ms, search {search_ms} ms, list of 100 with hidden {shown_ms} ms"
    );
    let count = |pred: &str| format!("SELECT count(*) FROM {tb} x WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND {pred}");
    for (name, pred) in &forms {
        let q = count(pred);
        let _ = db.query_one(&q, &[&e.tenant]).await.unwrap();
        let t = std::time::Instant::now();
        let c: i64 = db.query_one(&q, &[&e.tenant]).await.unwrap().get(0);
        report.push_str(&format!("; {name}: {} ms", t.elapsed().as_millis()));
        assert_eq!(c as usize, visible_n, "{name}");
    }
    // the plans with statistics and the smallest `work_mem`: the set is built once and probed as
    // a hash, never read again per row. For the count, the list of parts as the store asks it
    // (ordered, below a `LIMIT`, where a plan may repeat its inner side per row), and the positive
    // form of `_hidden = true` (under `NOT NOT`, so that it does not become a semi join)
    let parts_list = |pred: &str| {
        format!(
            "SELECT x.object_id FROM {ta} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL AND {pred} ORDER BY x.object_id LIMIT 1000"
        )
    };
    let positive = format!("NOT NOT (x.object_id IN (SELECT unnest(ARRAY({all}))))");
    db.batch_execute("SET work_mem = '64kB'").await.unwrap();
    let plan_of = |rows: Vec<tokio_postgres::Row>| rows.iter().map(|r| r.get::<_, String>(0)).collect::<Vec<String>>();
    let mut plans = vec![];
    for (name, q) in [
        ("count", count(&in_use)),
        ("list of parts", parts_list(&in_use)),
        ("count of hidden", count(&positive)),
        ("list of hidden parts", parts_list(&positive)),
    ] {
        plans.push((name, plan_of(db.query(&format!("EXPLAIN {q}"), &[&e.tenant]).await.unwrap())));
    }
    let t = std::time::Instant::now();
    let c: i64 = db.query_one(&count(&in_use), &[&e.tenant]).await.unwrap().get(0);
    report.push_str(&format!("; hashed unnest with 64 kB: {} ms", t.elapsed().as_millis()));
    assert_eq!(c as usize, visible_n, "hashed unnest with 64 kB");
    let t = std::time::Instant::now();
    let n = db.query(&parts_list(&in_use), &[&e.tenant]).await.unwrap().len();
    report.push_str(&format!("; list of parts with 64 kB: {} ms", t.elapsed().as_millis()));
    assert_eq!(n, 0, "every part lies under a hidden mail");
    let c: i64 = db.query_one(&count(&positive), &[&e.tenant]).await.unwrap().get(0);
    assert_eq!(c as usize, hidden_n, "count of hidden");
    let t = std::time::Instant::now();
    let n = db.query(&parts_list(&positive), &[&e.tenant]).await.unwrap().len();
    report.push_str(&format!("; list of hidden parts with 64 kB: {} ms", t.elapsed().as_millis()));
    assert_eq!(n, parts_n, "every part is hidden");
    db.batch_execute("RESET work_mem").await.unwrap();
    for (name, plan) in &plans {
        assert!(single_pass(plan), "{name}: the set is probed as a hash: {}", plan.join("\n"));
    }
    // `_hidden = true` through the store
    let t = std::time::Instant::now();
    let n = listed(&v, "/types/h:Mail/objects", &[("where", "_hidden = true"), ("hidden", "true"), ("limit", "100")]).await.len();
    report.push_str(&format!("; where _hidden = true: {} ms", t.elapsed().as_millis()));
    assert_eq!(n, 100, "where _hidden = true");
    // the cost of a copy of the set per branch (a search has one per branch and configuration):
    // three branches, time and the backend's peak memory growth
    let branches = |k: usize, pred: &str| {
        let arms: Vec<String> = (0..k)
            .map(|i| format!("SELECT x.object_id FROM {tb} x WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.object_id::text LIKE '{i:x}%' AND {pred}"))
            .collect();
        format!("SELECT count(*) FROM ({}) u", arms.join(" UNION "))
    };
    let peak = |kb: Option<i64>| kb.map(|k| format!("+{k} kB")).unwrap_or("unknown".into());
    let (ms, kb) = measured(&branches(1, &set_in), &e.tenant).await;
    report.push_str(&format!("; 1 branch before 0.12.5: {ms} ms, peak {}", peak(kb)));
    for k in [1, 3] {
        let (ms, kb) = measured(&branches(k, &in_use), &e.tenant).await;
        report.push_str(&format!("; {k} branches: {ms} ms, peak {}", peak(kb)));
    }
    // a hundred thousand hidden objects (ids of no object: the set costs the same)
    db.execute(
        "INSERT INTO object_hidden (tenant_id, object_id, by_account) SELECT $1, gen_random_uuid(), $2 FROM generate_series(1, 90000)",
        &[&e.tenant, &admin],
    )
    .await
    .unwrap();
    db.batch_execute("ANALYZE object_hidden").await.unwrap();
    let _ = r.list("h:Mail", &ListQuery { limit: Some(100), ..Default::default() }).await.unwrap();
    let t = std::time::Instant::now();
    let n = r.list("h:Mail", &ListQuery { limit: Some(100), ..Default::default() }).await.unwrap().len();
    let big_ms = t.elapsed().as_millis();
    assert_eq!(n, 100);
    report.push_str(&format!("; with 100000 hidden: list of 100 {big_ms} ms"));
    let (ms, kb) = measured(&branches(1, &set_in), &e.tenant).await;
    report.push_str(&format!(", 1 branch before 0.12.5 {ms} ms, peak {}", peak(kb)));
    for k in [1, 3] {
        let (ms, kb) = measured(&branches(k, &in_use), &e.tenant).await;
        report.push_str(&format!(", {k} branches {ms} ms, peak {}", peak(kb)));
    }
    println!("{report}");
    assert!(list_ms < 2000, "{report}");
    assert!(parts_ms < 2000, "{report}");
    assert!(shown_ms < 2000, "{report}");
    assert!(big_ms < 5000, "{report}");
}

/// Time of one run of `q` (after a first one) on a new connection, and how far the memory of its
/// backend grew at the peak (from `/proc`; none where the database is not a local process).
async fn measured(q: &str, tenant: &Uuid) -> (u128, Option<i64>) {
    let c = sql().await;
    let pid: i32 = c.query_one("SELECT pg_backend_pid()", &[]).await.unwrap().get(0);
    let _ = c.query(q, &[tenant]).await.unwrap();
    let kb = |key: &str| -> Option<i64> {
        std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()?
            .lines()
            .find(|l| l.starts_with(key))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    // writing 5 to clear_refs resets the peak (VmHWM) to the current size
    let reset = std::fs::write(format!("/proc/{pid}/clear_refs"), "5").is_ok();
    let before = kb("VmRSS:");
    let t = std::time::Instant::now();
    let _ = c.query(q, &[tenant]).await.unwrap();
    let ms = t.elapsed().as_millis();
    let peak = if reset { kb("VmHWM:").zip(before).map(|(p, b)| p - b) } else { None };
    (ms, peak)
}

/// Whether a plan probes the set of hidden objects as a hash (`hashed SubPlan`) and has no subplan
/// in a condition that is not hashed (the set read again per row; the headings `SubPlan 1`,
/// `SubPlan any_1` are not conditions).
fn single_pass(plan: &[String]) -> bool {
    let hashed = plan.iter().any(|l| l.contains("hashed SubPlan"));
    let per_row = plan.iter().any(|l| {
        let t = l.trim_start().trim_start_matches("->").trim_start();
        !t.starts_with("SubPlan") && l.replace("hashed SubPlan", "").contains("SubPlan")
    });
    hashed && !per_row
}

//! Object protection: freezing (what stays, what stays free), derived texts and the right
//! `derive`, parts that take every right of their whole, delete locks, and `place` needing read.

use i3cm_client::{Client, ClientError, ListQuery, Order};
use i3cm_core::Model;
use i3cm_core::catalog::{Art, Catalog};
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
                    let url = db.database("protect_test").await.unwrap();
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

/// The kernel catalog plus a module `p`: mails with content, a text that is content (`txt`) and a
/// derived one (`md`); attachments as parts of a mail (without `@inheritsRights`) with a derived
/// OCR text; tasks that point to mails (the task holds the link) or are their partners
/// (`@mutual`); topics a mail is about (the mail holds the link); archive copies pointing to a
/// mail; and a chain of parts five levels deep.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let ty = |name: &str, content: bool, texts: &[&str]| {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": if content { json!({"mediaType": null}) } else { Value::Null },
            "textTypes": texts}))
        .unwrap()
    };
    c.types.push(ty("p:Mail", true, &["p:txt", "p:md"]));
    c.types.push(ty("p:Att", false, &["p:ocr"]));
    c.types.push(ty("p:Task", false, &[]));
    c.types.push(ty("p:Topic", false, &[]));
    c.types.push(ty("p:Archive", false, &[]));
    for n in 0..=5 {
        c.types.push(ty(&format!("p:L{n}"), false, &[]));
    }
    // work still to do: facets marked @noFreeze, on a mail and on an attachment (a part)
    for (name, host) in [("p:Job", "p:Mail"), ("p:AttJob", "p:Att"), ("p:L2Job", "p:L2")] {
        let (ns, local) = name.split_once(':').unwrap();
        c.types.push(
            serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
                "attributes": [{"name": "step", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
                "requires": {"mode": "any", "types": [host]}, "imprintsOn": [], "brings": [], "content": null, "textTypes": [], "noFreeze": true}))
            .unwrap(),
        );
    }
    for (name, owner, derived) in [("p:txt", "p:Mail", None), ("p:md", "p:Mail", Some(true)), ("p:ocr", "p:Att", Some(true))] {
        let mut t = json!({"name": name, "mediaType": "text/plain", "owner": owner, "grep": true});
        if let Some(d) = derived {
            t["derived"] = json!(d);
        }
        c.text_types.push(serde_json::from_value(t).unwrap());
    }
    let r = |name: &str, holder: &str, hend: &str, target: &str, tend: &str, part_of: bool, mutual: bool| {
        serde_json::from_value(json!({"name": name, "holder": {"type": holder, "end": hend, "min": 0, "max": 1},
            "target": {"type": target, "end": tend, "min": 0, "max": null}, "partOf": part_of, "ordered": false, "mutual": mutual}))
        .unwrap()
    };
    c.references.push(r("p:Att.mail", "p:Att", "mail", "p:Mail", "atts", true, false));
    c.references.push(r("p:Att.topic", "p:Att", "topic", "p:Topic", "atts", true, false));
    c.references.push(r("p:Task.mail", "p:Task", "mail", "p:Mail", "tasks", false, false));
    c.references.push(r("p:Task.peer", "p:Task", "peer", "p:Mail", "peers", false, true));
    c.references.push(r("p:Mail.concerns", "p:Mail", "concerns", "p:Topic", "mails", false, false));
    c.references.push(r("p:Archive.of", "p:Archive", "of", "p:Mail", "archives", false, false));
    c.references.push(r("p:Topic.lead", "p:Topic", "lead", "p:Task", "leads", false, false));
    // weak: a task's topic it is about, and a mutual twin mail (neither protects)
    let weak = |mut x: i3cm_core::catalog::RefDef| {
        x.weak = true;
        x
    };
    c.references.push(weak(r("p:Task.about", "p:Task", "about", "p:Topic", "tasks", false, false)));
    c.references.push(weak(r("p:Task.twin", "p:Task", "twin", "p:Mail", "twins", false, true)));
    // weak: a task's team (a group, which ends with its room), an attachment's note on a mail
    c.references.push(weak(r("p:Task.team", "p:Task", "team", "base:Group", "tasks", false, false)));
    c.references.push(weak(r("p:Att.note", "p:Att", "note", "p:Mail", "notes", false, false)));
    for n in 1..=5 {
        c.references.push(r(&format!("p:L{n}.up"), &format!("p:L{n}"), "up", &format!("p:L{}", n - 1), "downs", true, false));
    }
    let plus = |art: &[&str], types: &[&str]| json!({"sign": "+", "art": art, "types": types, "room": "root"});
    let block = |art: &[&str], types: &[&str]| json!({"sign": "block", "art": art, "types": types, "room": "root"});
    c.modules.push(
        serde_json::from_value(json!({"name": "p", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true,
            "filters": [{"name": "p:lockme", "type": "p:Mail", "where": "title = 'lockme'"},
                        {"name": "p:lockmeOpen", "type": "p:Mail", "where": "title = 'lockme' and _frozen = false"},
                        {"name": "p:readyToFreeze", "type": "p:Mail", "where": "_freezable = true and _frozen = false"},
                        {"name": "p:readyNamed", "type": "p:Mail", "where": "@p:readyToFreeze and title = 'nested'"},
                        {"name": "p:busy", "type": "p:Mail", "where": "not(_freezable = true)"},
                        {"name": "p:chainReady", "type": "p:L0", "where": "_freezable = true"}],
            "profiles": [
            {"name": "p:reader", "rights": [plus(&["read"], &["p:Mail", "p:Task", "p:Topic"])]},
            {"name": "p:historian", "rights": [plus(&["read", "history"], &["p:Mail"]), plus(&["read"], &["p:Task", "p:Topic"])]},
            {"name": "p:task-historian", "rights": [plus(&["read", "history"], &["p:Task"]), plus(&["read"], &["p:Topic"])]},
            {"name": "p:task-only-historian", "rights": [plus(&["read", "history"], &["p:Task"])]},
            {"name": "p:archive-historian", "rights": [plus(&["read", "history"], &["p:Task"]), plus(&["read"], &["p:Archive"])]},
            {"name": "p:writer", "rights": [plus(&["read", "write"], &["p:Mail", "p:Task", "p:Topic"])]},
            {"name": "p:deriver", "rights": [plus(&["read", "derive"], &["p:Mail"]), plus(&["read"], &["p:Topic"])]},
            {"name": "p:blind", "rights": [plus(&["derive"], &["p:Mail"]), plus(&["read"], &["p:Topic"])]},
            {"name": "p:star", "rights": [plus(&["*"], &["p:Mail"])]},
            {"name": "p:whole", "rights": [plus(&["read", "write", "delete", "freeze", "derive"], &["p:Mail"])]},
            {"name": "p:whole-blocked", "rights": [plus(&["read", "write", "delete", "freeze", "derive"], &["p:Mail"]),
                block(&["read", "write", "delete", "freeze", "derive"], &["p:Att"])]},
            {"name": "p:mail-reader", "rights": [plus(&["read"], &["p:Mail"])]},
            {"name": "p:mail-reader-blocked", "rights": [plus(&["read"], &["p:Mail"]), block(&["read"], &["p:Att"])]},
            {"name": "p:att-reader", "rights": [plus(&["read"], &["p:Att"])]},
            {"name": "p:att-writer", "rights": [plus(&["read", "write"], &["p:Att"])]},
            {"name": "p:chain-reader", "rights": [plus(&["read"], &["p:L0"])]},
            {"name": "p:freezer-mail", "rights": [plus(&["read", "write", "freeze"], &["p:Mail"]), plus(&["read", "write"], &["p:Att"])]},
            {"name": "p:freezer-blind", "rights": [plus(&["read", "write", "freeze"], &["p:Mail"]), block(&["read"], &["p:Att"])]},
            {"name": "p:freezer-both", "rights": [plus(&["read", "write", "freeze"], &["p:Mail", "p:Att"])]},
            {"name": "p:placer", "rights": [plus(&["read", "write"], &["p:Mail"]), plus(&["place"], &["p:Att"])]},
            {"name": "p:topic-deleter", "rights": [plus(&["read", "delete"], &["p:Topic"]), plus(&["read"], &["p:Task"])]},
            {"name": "p:topic-only", "rights": [plus(&["read", "delete"], &["p:Topic"])]}
        ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    token: String,
    admin_id: Uuid,
    base: String,
    store: Store,
    tenant: Uuid,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-protect-{}", Uuid::new_v4())))
        .unwrap();
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    Env {
        admin: Client::new(&base, &init.token),
        token: init.token.clone(),
        admin_id: init.admin_account,
        base,
        store,
        tenant: init.tenant,
    }
}

impl Env {
    /// A person with a login and one profile (in `room`, else at the root): its id and client.
    async fn user_in(&self, profiles: &[(&str, Option<Uuid>)]) -> (Uuid, Client) {
        let mut o = Order::new();
        o.create(
            "p",
            None,
            json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}),
        );
        let id = self.admin.order(&o).await.unwrap().created["p"];
        for (profile, room) in profiles {
            match room {
                Some(r) => self.admin.assign_in(profile, id, *r).await.unwrap(),
                None => self.admin.assign(profile, id).await.unwrap(),
            };
        }
        let tok = self.admin.create_token(id).await.unwrap();
        (id, Client::new(&self.base, &tok))
    }

    async fn user(&self, profile: &str) -> (Uuid, Client) {
        self.user_in(&[(profile, None)]).await
    }

    async fn room(&self, name: &str) -> Uuid {
        let mut o = Order::new();
        o.create("r", None, json!({"base:Room": {"name": name}}));
        self.admin.order(&o).await.unwrap().created["r"]
    }

    async fn make(&self, t: &str, room: Option<Uuid>, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("x", room, json!({t: {"title": title}}));
        self.admin.order(&o).await.unwrap().created["x"]
    }

    /// A mail with content and the text `txt`.
    async fn mail(&self, room: Option<Uuid>, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("m", room, json!({"p:Mail": {"title": title}}));
        o.content("m", b"bytes", "text/plain", Some("m.txt"));
        o.text("m", "p:txt", "plain");
        self.admin.order(&o).await.unwrap().created["m"]
    }

    /// An attachment as a part of `mail` (it lies where the mail lies).
    async fn att(&self, mail: Uuid, title: &str) -> Uuid {
        let mut o = Order::new();
        o.create("a", None, json!({"p:Att": {"title": title}}));
        o.link("p:Att.mail", "a", mail);
        self.admin.order(&o).await.unwrap().created["a"]
    }

    async fn link(&self, reference: &str, from: Uuid, to: Uuid) -> Uuid {
        let mut o = Order::new();
        o.link(reference, from, to);
        self.admin.order(&o).await.unwrap().links[0]
    }

    async fn freeze(&self, c: &Client, id: Uuid) -> Result<(), ClientError> {
        let mut o = Order::new();
        o.freeze(id);
        c.order(&o).await.map(|_| ())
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

fn params(e: &ClientError) -> Value {
    match e {
        ClientError::Api { params, .. } => params.clone(),
        _ => Value::Null,
    }
}

async fn fails(c: &Client, o: &Order) -> String {
    err_id(c.order(o).await.expect_err("the order should be refused"))
}

/// With `derive` a derived text comes into being at a frozen mail, is replaced and ended;
/// each change is a version with its account; `frozen` and `frozenVersion` stay; attributes,
/// content and the content text are unchanged; read at the frozen version, attributes and content
/// come as frozen and the derived texts as they are now, at the attachment too.
#[tokio::test]
async fn derived_texts_on_a_frozen_mail() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let a = env.att(m, "a").await;
    env.freeze(&env.admin, m).await.unwrap();
    let v0 = env.admin.get_object(m, None).await.unwrap();
    assert!(v0.frozen, "frozen after the order");
    let fv = v0.frozen_version.expect("frozenVersion");
    let a0 = env.admin.get_object(a, None).await.unwrap();
    assert!(a0.frozen && a0.frozen_version == Some(fv), "the part froze with its whole");
    let vs = env.admin.versions(m).await.unwrap();
    assert!(vs.iter().any(|v| v.version == fv && v.kinds.contains(&"frozen".to_string())), "freezing is a version: {vs:?}");

    let (did, d) = env.user("p:deriver").await;
    d.order(&one(|o| {
        o.text(m, "p:md", "# one");
    }))
    .await
    .unwrap();
    d.order(&one(|o| {
        o.text(m, "p:md", "# two");
    }))
    .await
    .unwrap();
    assert_eq!(d.get_text(m, "p:md").await.unwrap(), "# two");
    let vs = env.admin.versions(m).await.unwrap();
    let last = vs.iter().max_by_key(|v| v.version).unwrap();
    assert_eq!((last.kinds.clone(), last.account), (vec!["text".to_string()], Some(did)), "a version with its account: {vs:?}");
    d.order(&one(|o| {
        o.end_text(m, "p:md");
    }))
    .await
    .unwrap();
    let v1 = env.admin.get_object(m, None).await.unwrap();
    assert!(!v1.texts.contains(&"p:md".to_string()), "ended");
    assert!(v1.frozen && v1.frozen_version == Some(fv), "frozen and frozenVersion stay");
    assert!(v1.version > v0.version, "_version rises");
    assert_eq!(v1.attr("title"), Some(&json!("m")));
    assert_eq!(v1.content, v0.content, "content unchanged");
    assert_eq!(env.admin.get_text(m, "p:txt").await.unwrap(), "plain");

    // read at the frozen version: derived texts as they are now, also at the part
    d.order(&one(|o| {
        o.text(m, "p:md", "# three");
    }))
    .await
    .unwrap();
    d.order(&one(|o| {
        o.text(a, "p:ocr", "ocr");
    }))
    .await
    .unwrap();
    let at = env.admin.get_object(m, Some(fv)).await.unwrap();
    assert!(at.texts.contains(&"p:md".to_string()) && at.texts.contains(&"p:txt".to_string()), "{:?}", at.texts);
    assert_eq!(at.attr("title"), Some(&json!("m")));
    assert_eq!(at.content, v0.content);
    let at_a = env.admin.get_object(a, Some(fv)).await.unwrap();
    assert!(at_a.texts.contains(&"p:ocr".to_string()), "at the attachment too: {:?}", at_a.texts);
}

/// The limits of `derive`; who cannot read learns nothing, who cannot write is refused
/// before learning that the object is frozen; `*` and the administrator write derived texts.
#[tokio::test]
async fn limits_of_derive() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let open = env.mail(None, "open").await;
    let topic = env.make("p:Topic", None, "t").await;
    env.freeze(&env.admin, m).await.unwrap();

    let (_, w) = env.user("p:writer").await;
    let e = w
        .order(&one(|o| {
            o.text(m, "p:txt", "x");
        }))
        .await
        .unwrap_err();
    assert_eq!(
        (e.status(), params(&e)["textType"].clone(), params(&e)["id"].clone()),
        (Some(409), json!("p:txt"), json!(m.to_string())),
        "{e}"
    );
    assert_eq!(err_id(e), "object.frozen");
    assert_eq!(
        fails(
            &w,
            &one(|o| {
                o.text(m, "p:md", "x");
            })
        )
        .await,
        "rights.denied",
        "write does not write derived texts at a frozen object"
    );
    assert_eq!(
        fails(
            &w,
            &one(|o| {
                o.update(m, json!({"p:Mail": {"title": "x"}}));
            })
        )
        .await,
        "object.frozen"
    );
    // at an object not frozen, write still writes them
    w.order(&one(|o| {
        o.text(open, "p:md", "w");
    }))
    .await
    .unwrap();

    let (_, d) = env.user("p:deriver").await;
    for x in [m, open] {
        assert_eq!(
            fails(
                &d,
                &one(|o| {
                    o.update(x, json!({"p:Mail": {"title": "x"}}));
                })
            )
            .await,
            "rights.denied",
            "no attribute"
        );
        assert_eq!(
            fails(
                &d,
                &one(|o| {
                    o.content(x, b"x", "text/plain", None);
                })
            )
            .await,
            "rights.denied",
            "no content"
        );
        assert_eq!(
            fails(
                &d,
                &one(|o| {
                    o.link("p:Mail.concerns", x, topic);
                })
            )
            .await,
            "rights.denied",
            "no link"
        );
        assert_eq!(
            fails(
                &d,
                &one(|o| {
                    o.delete(x);
                })
            )
            .await,
            "rights.denied",
            "no delete"
        );
        assert_eq!(
            fails(
                &d,
                &one(|o| {
                    o.text(x, "p:txt", "x");
                })
            )
            .await,
            "rights.denied",
            "no content text"
        );
    }
    d.order(&one(|o| {
        o.text(open, "p:md", "d");
    }))
    .await
    .unwrap();

    // without read: as for an unknown id, never `object.frozen`
    let (bid, b) = env.user("p:blind").await;
    for o in [
        one(|o| {
            o.update(m, json!({"p:Mail": {"title": "x"}}));
        }),
        one(|o| {
            o.content(m, b"x", "text/plain", None);
        }),
        one(|o| {
            o.link("p:Mail.concerns", m, topic);
        }),
        one(|o| {
            o.delete(m);
        }),
        one(|o| {
            o.text(m, "p:txt", "x");
        }),
        one(|o| {
            o.text(m, "p:md", "x");
        }),
        one(|o| {
            o.freeze(m);
        }),
    ] {
        assert_eq!(fails(&b, &o).await, "object.not_found", "{:?}", o);
    }
    // `derive` without read neither locks nor answers `may` with yes
    assert!(b.post_value("/locks", &json!({"objects": [m], "ttl": 60})).await.is_err(), "no lock without read");
    let c = env.store.client().await.unwrap();
    let ctx = env.store.ctx(env.tenant, bid).await.unwrap();
    for art in [Art::Derive, Art::History] {
        assert!(!env.store.may_on(&**c, &ctx, m, art, None).await.unwrap(), "{art:?} without read");
    }
    // read without write: refused for want of the right
    let (_, r) = env.user("p:reader").await;
    assert_eq!(
        fails(
            &r,
            &one(|o| {
                o.update(m, json!({"p:Mail": {"title": "x"}}));
            })
        )
        .await,
        "rights.denied"
    );
    assert_eq!(
        fails(
            &r,
            &one(|o| {
                o.text(m, "p:txt", "x");
            })
        )
        .await,
        "rights.denied"
    );

    // `*` as the art, and the administrator
    let (_, s) = env.user("p:star").await;
    s.order(&one(|o| {
        o.text(m, "p:md", "star");
    }))
    .await
    .unwrap();
    env.admin
        .order(&one(|o| {
            o.text(m, "p:md", "admin");
        }))
        .await
        .unwrap();
    // the mark is a state, not content: a frozen object as a whole may be deleted
    env.admin
        .order(&one(|o| {
            o.delete(m);
        }))
        .await
        .expect("a frozen object as a whole is deleted");
    assert_eq!(err_id(env.admin.get_object(m, None).await.unwrap_err()), "object.not_found");
}

/// Every text type names `derived`, `false` without a declaration.
#[tokio::test]
async fn text_types_name_derived() {
    let env = env().await;
    let cat = env.admin.get_q_value("/catalog", &[]).await.unwrap();
    let tts = cat["textTypes"].as_array().expect("textTypes");
    assert!(tts.iter().all(|t| t["derived"].is_boolean()), "every text type names derived");
    let get = |n: &str| tts.iter().find(|t| t["name"] == n).cloned().unwrap_or_default();
    assert_eq!((get("p:txt")["derived"].clone(), get("p:md")["derived"].clone()), (json!(false), json!(true)));
}

/// Links whose datum end is at the other object stay free (no version of the frozen mail);
/// a link the mail holds and an `@mutual` link are refused; what the mail points to may be
/// deleted all the same.
#[tokio::test]
async fn direction_of_links_at_a_frozen_mail() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let topic = env.make("p:Topic", None, "t").await;
    let pointed = env.make("p:Topic", None, "pointed").await;
    env.link("p:Mail.concerns", m, pointed).await;
    env.freeze(&env.admin, m).await.unwrap();
    let before = env.admin.get_object(m, None).await.unwrap().version;
    let task = env.make("p:Task", None, "task").await;

    let (_, w) = env.user("p:writer").await;
    let r = w
        .order(&one(|o| {
            o.link("p:Task.mail", task, m);
        }))
        .await
        .unwrap();
    w.order(&one(|o| {
        o.unlink("p:Task.mail", r.links[0]);
    }))
    .await
    .unwrap();
    assert_eq!(env.admin.get_object(m, None).await.unwrap().version, before, "the mail got no version");
    assert_eq!(
        fails(
            &w,
            &one(|o| {
                o.link("p:Mail.concerns", m, topic);
            })
        )
        .await,
        "object.frozen",
        "the mail holds the link"
    );
    assert_eq!(
        fails(
            &w,
            &one(|o| {
                o.link("p:Task.peer", task, m);
            })
        )
        .await,
        "object.frozen",
        "both ends of @mutual are data"
    );
    env.admin
        .order(&one(|o| {
            o.delete(pointed);
        }))
        .await
        .expect("a reference from a frozen object does not stop deleting its target");
    assert!(env.admin.get_object(m, None).await.unwrap().frozen, "the mail stays frozen");
}

/// Through a part without `@inheritsRights`, whoever may read, write, delete, freeze or
/// derive at the whole may do so at the part, without a right of its own on the part's type;
/// freezing the whole freezes the parts; a block on the part's type stops each of these.
#[tokio::test]
async fn parts_take_every_right_of_their_whole() {
    let env = env().await;
    let (_, u) = env.user("p:whole").await;
    let m = env.mail(None, "m").await;
    let a = env.att(m, "a").await;
    assert_eq!(u.get_object(a, None).await.unwrap().attr("title"), Some(&json!("a")), "read");
    u.order(&one(|o| {
        o.update(a, json!({"p:Att": {"title": "b"}}));
    }))
    .await
    .unwrap();
    u.order(&one(|o| {
        o.text(a, "p:ocr", "ocr");
    }))
    .await
    .unwrap();
    let gone = env.att(m, "gone").await;
    u.order(&one(|o| {
        o.delete(gone);
    }))
    .await
    .unwrap();
    env.freeze(&u, m).await.unwrap();
    assert!(u.get_object(a, None).await.unwrap().frozen, "the part froze with freeze only on the whole's type");
    // derive at the whole writes the part's derived text, also when frozen
    u.order(&one(|o| {
        o.text(a, "p:ocr", "ocr 2");
    }))
    .await
    .unwrap();

    let (_, bl) = env.user("p:whole-blocked").await;
    let m2 = env.mail(None, "m2").await;
    let a2 = env.att(m2, "a2").await;
    assert_eq!(err_id(bl.get_object(a2, None).await.unwrap_err()), "object.not_found", "read blocked");
    assert_eq!(
        fails(
            &bl,
            &one(|o| {
                o.update(a2, json!({"p:Att": {"title": "x"}}));
            })
        )
        .await,
        "object.not_found"
    );
    assert_eq!(
        fails(
            &bl,
            &one(|o| {
                o.text(a2, "p:ocr", "x");
            })
        )
        .await,
        "object.not_found"
    );
    assert_eq!(
        fails(
            &bl,
            &one(|o| {
                o.delete(a2);
            })
        )
        .await,
        "object.not_found"
    );
    assert_eq!(
        fails(
            &bl,
            &one(|o| {
                o.freeze(m2);
            })
        )
        .await,
        "rights.denied",
        "a block on a part stops freezing the whole"
    );
    assert_eq!(
        fails(
            &bl,
            &one(|o| {
                o.delete(m2);
            })
        )
        .await,
        "rights.denied",
        "and deleting it"
    );

    // the module interface answers alike
    let c = env.store.client().await.unwrap();
    let (uid, _) = env.user("p:whole").await;
    let ctx = env.store.ctx(env.tenant, uid).await.unwrap();
    for (art, want) in [(Art::Freeze, true), (Art::Derive, true), (Art::Delete, true), (Art::History, false)] {
        assert_eq!(env.store.may_on(&**c, &ctx, m2, art, None).await.unwrap(), want, "{art:?}");
    }
    assert!(env.store.may_on(&**c, &ctx, a2, Art::Derive, Some("p:Att")).await.unwrap(), "derive at the part through the whole");
}

/// A reader of the whole finds the part on every list; a part under a whole it cannot read
/// is missing everywhere; an own placement of a part counts only with rights there; the fifth
/// level of a chain does not inherit; the lists equal the single reads; new parts need create,
/// existing ones place; parts of a frozen whole neither come nor go.
#[tokio::test]
async fn parts_in_lists_and_their_limits() {
    let env = env().await;
    let (ra, rb, rd) = (env.room("Ra").await, env.room("Rb").await, env.room("Rd").await);
    let ma = env.mail(Some(ra), "A").await;
    let mb = env.mail(Some(rb), "B").await;
    let aa = env.att(ma, "aA").await;
    let ab = env.att(mb, "aB").await;
    env.admin
        .order(&one(|o| {
            o.place(ab, rd);
        }))
        .await
        .unwrap();

    let (_, u) = env.user_in(&[("p:mail-reader", Some(ra))]).await;
    let listed = |v: Vec<i3cm_client::Summary>| v.into_iter().map(|s| s.id).collect::<Vec<_>>();
    let all = listed(u.list("p:Att", &ListQuery::default()).await.unwrap());
    assert!(all.contains(&aa) && !all.contains(&ab), "list: {all:?}");
    // the list query equals the single read per object
    for x in [aa, ab] {
        assert_eq!(u.get_object(x, None).await.is_ok(), all.contains(&x), "list and single read agree for {x}");
    }
    let batch = u.post_value("/objects/batch", &json!({"ids": [aa, ab]})).await.unwrap();
    let ids: Vec<String> = batch["objects"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids, vec![aa.to_string()], "batch");
    assert!(listed(u.room_objects(ra, 100, 0).await.unwrap()).contains(&aa), "room objects");
    assert!(!listed(u.room_objects(rd, 100, 0).await.unwrap()).contains(&ab), "an own placement elsewhere counts only with rights there");
    assert_eq!(listed(u.ends(ma, "atts", 100, 0).await.unwrap()), vec![aa], "ends");
    // with rights at the own placement the part shows there
    let (_, u3) = env.user_in(&[("p:mail-reader", Some(ra)), ("p:att-reader", Some(rd))]).await;
    assert!(listed(u3.room_objects(rd, 100, 0).await.unwrap()).contains(&ab));
    // a block on the part's type stops the list and the single read alike
    let (_, ub) = env.user_in(&[("p:mail-reader-blocked", Some(ra))]).await;
    assert!(listed(ub.list("p:Att", &ListQuery::default()).await.unwrap()).is_empty());
    assert!(ub.get_object(aa, None).await.is_err());
    assert!(ub.get_object(ma, None).await.is_ok());

    // a chain of parts: four levels inherit, the fifth does not
    let mut chain = vec![env.make("p:L0", Some(ra), "l0").await];
    for n in 1..=5 {
        let mut o = Order::new();
        o.create("x", None, json!({format!("p:L{n}"): {"title": format!("l{n}")}}));
        o.link(&format!("p:L{n}.up"), "x", chain[n - 1]);
        chain.push(env.admin.order(&o).await.unwrap().created["x"]);
    }
    let (_, cr) = env.user_in(&[("p:chain-reader", Some(ra))]).await;
    for (n, x) in chain.iter().enumerate() {
        let single = cr.get_object(*x, None).await.is_ok();
        let in_list = listed(cr.list(&format!("p:L{n}"), &ListQuery::default()).await.unwrap()).contains(x);
        assert_eq!((single, in_list), (n <= 4, n <= 4), "level {n}");
    }

    // a new part needs create on the part's type; an existing object needs place
    let (_, w) = env.user_in(&[("p:whole", None), ("p:att-writer", Some(rd))]).await;
    let mut o = Order::new();
    o.create("a", None, json!({"p:Att": {"title": "new"}}));
    o.link("p:Att.mail", "a", ma);
    assert_eq!(fails(&w, &o).await, "rights.denied", "no create on the part's type");
    let x = env.make("p:Att", Some(rd), "x").await;
    let e = w
        .order(&one(|o| {
            o.link("p:Att.mail", x, ma);
        }))
        .await
        .unwrap_err();
    assert_eq!((err_id(e),), ("rights.denied".to_string(),), "no place in the rooms of the whole");
    // parts of a frozen whole neither come nor go
    let link = env.link("p:Att.mail", x, mb).await;
    env.freeze(&env.admin, mb).await.unwrap();
    let y = env.make("p:Att", Some(rb), "y").await;
    assert_eq!(
        fails(
            &env.admin,
            &one(|o| {
                o.link("p:Att.mail", y, mb);
            })
        )
        .await,
        "object.frozen",
        "no new part"
    );
    assert_eq!(
        fails(
            &env.admin,
            &one(|o| {
                o.unlink("p:Att.mail", link);
            })
        )
        .await,
        "object.frozen",
        "no part taken away"
    );
}

/// An archive copy pointing to a frozen mail is an object of its own: created, placed and
/// frozen by itself; a reader of the mail alone does not read it.
#[tokio::test]
async fn archive_copy_of_a_frozen_mail() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    env.freeze(&env.admin, m).await.unwrap();
    let before = env.admin.get_object(m, None).await.unwrap().version;
    let rb = env.room("Rb").await;
    let mut o = Order::new();
    o.create("c", None, json!({"p:Archive": {"title": "pdf"}}));
    o.link("p:Archive.of", "c", m);
    o.place("c", rb);
    let c = env.admin.order(&o).await.unwrap().created["c"];
    env.freeze(&env.admin, c).await.unwrap();
    assert!(env.admin.get_object(c, None).await.unwrap().frozen);
    assert_eq!(env.admin.get_object(m, None).await.unwrap().version, before, "the mail is at a lookup end");
    let (_, r) = env.user("p:mail-reader").await;
    assert!(r.get_object(m, None).await.is_ok());
    assert_eq!(err_id(r.get_object(c, None).await.unwrap_err()), "object.not_found");
}

/// With read and `derive` (no write) an account takes a write lock at a frozen object; a lock by filter in mode write takes
/// frozen objects and leaves them out with `_frozen = false`.
#[tokio::test]
async fn locks_and_frozen_objects() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    env.freeze(&env.admin, m).await.unwrap();
    let (_, d) = env.user("p:deriver").await;
    let l = d.post_value("/locks", &json!({"objects": [m], "ttl": 60})).await.unwrap();
    assert!(l["lock"].is_string(), "{l}");

    let f1 = env.mail(None, "lockme").await;
    let f2 = env.mail(None, "lockme").await;
    env.freeze(&env.admin, f1).await.unwrap();
    let (_, w1) = env.user("p:writer").await;
    let (_, w2) = env.user("p:writer").await;
    let open = w2.post_value("/locks", &json!({"filter": "@p:lockmeOpen", "limit": 10, "ttl": 60})).await.unwrap();
    assert_eq!(open["objects"], json!([f2.to_string()]), "_frozen = false leaves frozen ones out");
    let any = w1.post_value("/locks", &json!({"filter": "@p:lockme", "limit": 10, "ttl": 60})).await.unwrap();
    assert_eq!(any["objects"], json!([f1.to_string()]), "frozen ones are taken (the open one is held)");
}

/// Delete locks: whoever reads takes one, beside write locks of others; a delete of someone else
/// is refused with the holders; the holder's own delete releases it.
#[tokio::test]
async fn delete_locks() {
    let env = env().await;
    let x = env.mail(None, "x").await;
    let part = env.att(x, "p").await;
    let z = env.mail(None, "z").await;
    let (rid, r) = env.user("p:reader").await;
    let dl = r.post_value("/locks", &json!({"objects": [part, z], "mode": "delete", "ttl": 60})).await.unwrap();
    assert_eq!(dl["mode"], "delete", "{dl}");
    // a write lock of someone else beside it, and writing goes on
    let (_, w) = env.user("p:writer").await;
    let wl = w.post_value("/locks", &json!({"objects": [z], "ttl": 60})).await.expect("a write lock beside a delete lock");
    let body = json!({"ops": [{"op": "update", "id": z, "types": {"p:Mail": {"title": "still writable"}}}], "locks": [wl["lock"]]});
    w.post_value("/orders", &body).await.expect("a delete lock does not stop writing");
    let e = env
        .admin
        .order(&one(|o| {
            o.delete(x);
        }))
        .await
        .unwrap_err();
    assert_eq!(params(&e)["holders"], json!([rid.to_string()]), "{e}");
    assert_eq!(err_id(e), "lock.held", "a delete lock on a part stops deleting the whole");

    let (_, u) = env.user("p:whole").await;
    let y = env.mail(None, "y").await;
    u.post_value("/locks", &json!({"objects": [y], "mode": "delete", "ttl": 60})).await.unwrap();
    u.order(&one(|o| {
        o.delete(y);
    }))
    .await
    .expect("the holder's own delete lock does not stop it");
    let left: i64 =
        env.store.client().await.unwrap().query_one("SELECT count(*) FROM lease WHERE object_id=$1", &[&y]).await.unwrap().get(0);
    assert_eq!(left, 0, "released with the delete");
}

/// Freezing: the right `freeze`, `@noFreeze` types, and a frozen object keeps its placements free.
#[tokio::test]
async fn freezing_rights_and_free_placements() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let (_, w) = env.user("p:writer").await;
    assert_eq!(err_id(env.freeze(&w, m).await.unwrap_err()), "rights.denied", "write does not freeze");
    let (pid, _) = env.user("p:reader").await;
    let e = env.freeze(&env.admin, pid).await.unwrap_err();
    assert_eq!((e.status(), err_id(e)), (Some(409), "object.no_freeze".to_string()), "an account cannot be frozen");
    env.freeze(&env.admin, m).await.unwrap();
    let rb = env.room("Rb").await;
    env.admin
        .order(&one(|o| {
            o.place(m, rb);
        }))
        .await
        .expect("place stays free");
    env.freeze(&env.admin, m).await.expect("freezing again changes nothing");
    let f = env.admin.get_q_value("/types/p:Mail/objects", &[("where", "_frozen = true")]).await.unwrap();
    let n = f.as_array().map(|a| a.len()).unwrap_or_else(|| f["objects"].as_array().map(|a| a.len()).unwrap_or(0));
    assert_eq!(n, 1, "_frozen in a filter: {f}");
}

/// What a freeze takes along is checked on the end state of the order: a type that cannot be
/// frozen attached after the `freeze`, and an existing object attached as a part before or after
/// it, which needs `freeze` on its own types.
#[tokio::test]
async fn freezing_checks_the_end_state() {
    let env = env().await;
    // a person without an account freezes; one that gets an account in the same order does not
    let mut o = Order::new();
    o.create("p", None, json!({"base:Person": {"lastName": "f"}}));
    let person = env.admin.order(&o).await.unwrap().created["p"];
    for o in [
        one(|o| {
            o.freeze(person);
            o.attach(person, "base:PersonAccount", json!({"login": format!("f-{}", Uuid::new_v4().simple())}));
        }),
        one(|o| {
            o.attach(person, "base:PersonAccount", json!({"login": format!("g-{}", Uuid::new_v4().simple())}));
            o.freeze(person);
        }),
    ] {
        assert_eq!(fails(&env.admin, &o).await, "object.no_freeze", "{:?}", o);
    }

    // an existing attachment linked to a mail frozen in the same order, link first or freeze first
    let (_, fm) = env.user("p:freezer-mail").await;
    let (_, fb) = env.user("p:freezer-both").await;
    for link_first in [true, false] {
        let m = env.mail(None, "m").await;
        let a = env.make("p:Att", None, "a").await;
        let order = one(|o| {
            if link_first {
                o.link("p:Att.mail", a, m);
                o.freeze(m);
            } else {
                o.freeze(m);
                o.link("p:Att.mail", a, m);
            }
        });
        assert_eq!(fails(&fm, &order).await, "rights.denied", "link first: {link_first}");
        fb.order(&order).await.unwrap_or_else(|e| panic!("link first: {link_first}: {e:?}"));
        assert!(env.admin.get_object(a, None).await.unwrap().frozen, "the part froze with the mail");
    }
}

/// A facet marked `@noFreeze` is work still to do: while it hangs at the object or at a part, the
/// freeze is refused with a message naming the type and where it hangs; `_freezable` in a named
/// filter finds the objects that may be frozen; nothing is attached to a frozen object.
#[tokio::test]
async fn freezing_waits_until_the_work_is_done() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let a = env.att(m, "a").await;
    let ready = || async {
        let v = env.admin.get_q_value("/types/p:Mail/objects", &[("where", "@p:readyToFreeze")]).await.unwrap();
        let list = v.as_array().cloned().unwrap_or_else(|| v["objects"].as_array().cloned().unwrap_or_default());
        list.iter().filter_map(|o| o["id"].as_str().and_then(|s| s.parse::<Uuid>().ok())).collect::<Vec<_>>()
    };
    assert!(ready().await.contains(&m), "nothing hangs yet");
    // a job at the mail itself
    env.admin
        .order(&one(|o| {
            o.attach(m, "p:Job", json!({"step": "archive"}));
        }))
        .await
        .unwrap();
    assert!(!ready().await.contains(&m), "a job hangs at the mail");
    let e = env.freeze(&env.admin, m).await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(409), Some("object.no_freeze")));
    let p = params(&e);
    assert_eq!((p["id"].as_str(), p["type"].as_str(), p.get("whole")), (Some(m.to_string().as_str()), Some("p:Job"), None), "{p}");
    assert!(e.to_string().contains("p:Job is attached to object"), "the message names the type: {e}");
    // a job at a part of the mail
    env.admin
        .order(&one(|o| {
            o.detach(m, "p:Job");
            o.attach(a, "p:AttJob", json!({}));
        }))
        .await
        .unwrap();
    assert!(!ready().await.contains(&m), "a job hangs at a part");
    let e = env.freeze(&env.admin, m).await.unwrap_err();
    let p = params(&e);
    assert_eq!(e.error_id(), Some("object.no_freeze"));
    assert_eq!(
        (p["id"].as_str(), p["type"].as_str(), p["whole"].as_str()),
        (Some(a.to_string().as_str()), Some("p:AttJob"), Some(m.to_string().as_str())),
        "{p}"
    );
    assert!(e.to_string().contains(&format!("part {a} of object {m}")), "{e}");
    env.admin
        .order(&one(|o| {
            o.detach(a, "p:AttJob");
        }))
        .await
        .unwrap();
    assert!(ready().await.contains(&m), "the work is done");
    // a job attached after the `freeze` in the same order counts at the end
    let o = one(|o| {
        o.freeze(m);
        o.attach(m, "p:Job", json!({}));
    });
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!((e.error_id(), params(&e)["type"].as_str()), (Some("object.no_freeze"), Some("p:Job")));
    // done: freeze; then nothing is attached any more, not to the mail and not to its part
    env.freeze(&env.admin, m).await.unwrap();
    assert!(!ready().await.contains(&m), "frozen");
    for o in [
        one(|o| {
            o.attach(m, "p:Job", json!({}));
        }),
        one(|o| {
            o.attach(a, "p:AttJob", json!({}));
        }),
    ] {
        assert_eq!(fails(&env.admin, &o).await, "object.frozen", "{o:?}");
    }
    // a free query cannot ask: it would count types the caller cannot read
    let e = env.admin.get_q_value("/types/p:Mail/objects", &[("where", "_freezable = true")]).await.unwrap_err();
    assert_eq!(err_id(e), "path.freezable_in_query");
}

/// `object.no_freeze` does not name a part the caller cannot read: only the whole.
#[tokio::test]
async fn no_freeze_hides_a_part_the_caller_cannot_read() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let a = env.att(m, "a").await;
    env.admin
        .order(&one(|o| {
            o.attach(a, "p:AttJob", json!({}));
        }))
        .await
        .unwrap();
    let (_, blind) = env.user("p:freezer-blind").await;
    assert!(blind.get_object(a, None).await.is_err(), "the part is not readable for this caller");
    let e = env.freeze(&blind, m).await.unwrap_err();
    assert_eq!(e.error_id(), Some("object.no_freeze"), "{e}");
    let p = params(&e);
    assert_eq!((p["whole"].as_str(), p.get("id"), p.get("type")), (Some(m.to_string().as_str()), None, None), "only the whole: {p}");
    let text = e.to_string();
    assert!(!text.contains(&a.to_string()) && !text.contains("p:AttJob"), "{text}");
    // the admin reads the part and is told
    let e = env.freeze(&env.admin, m).await.unwrap_err();
    assert_eq!(params(&e)["id"].as_str(), Some(a.to_string().as_str()));
}

/// `_freezable` in a named filter used by another, under `not`, and through two levels of parts;
/// a named filter with further terms is a free query and cannot ask.
#[tokio::test]
async fn freezable_in_nested_negated_and_deep_filters() {
    let env = env().await;
    let ids = |v: Value| {
        let list = v.as_array().cloned().unwrap_or_else(|| v["objects"].as_array().cloned().unwrap_or_default());
        list.iter().filter_map(|o| o["id"].as_str().and_then(|s| s.parse::<Uuid>().ok())).collect::<Vec<_>>()
    };
    let q = |t: &'static str, w: &'static str| {
        let c = &env.admin;
        async move { ids(c.get_q_value(&format!("/types/{t}/objects"), &[("where", w)]).await.unwrap()) }
    };
    let m = env.mail(None, "nested").await;
    assert!(q("p:Mail", "@p:readyNamed").await.contains(&m), "through a named filter");
    assert!(!q("p:Mail", "@p:busy").await.contains(&m));
    env.admin
        .order(&one(|o| {
            o.attach(m, "p:Job", json!({}));
        }))
        .await
        .unwrap();
    assert!(!q("p:Mail", "@p:readyNamed").await.contains(&m), "a job hangs");
    assert!(q("p:Mail", "@p:busy").await.contains(&m), "under not");
    // a chain L0 <- L1 <- L2: a job at L2 holds L0 open
    let l0 = env.make("p:L0", None, "l0").await;
    let l1 = env.make("p:L1", None, "l1").await;
    let l2 = env.make("p:L2", None, "l2").await;
    env.link("p:L1.up", l1, l0).await;
    env.link("p:L2.up", l2, l1).await;
    assert!(q("p:L0", "@p:chainReady").await.contains(&l0));
    env.admin
        .order(&one(|o| {
            o.attach(l2, "p:L2Job", json!({}));
        }))
        .await
        .unwrap();
    assert!(!q("p:L0", "@p:chainReady").await.contains(&l0), "two levels down");
    let e = env.freeze(&env.admin, l0).await.unwrap_err();
    assert_eq!((params(&e)["id"].as_str(), params(&e)["whole"].as_str()), (Some(l2.to_string().as_str()), Some(l0.to_string().as_str())));
    // more than the named filter alone: a free query
    let e = env.admin.get_q_value("/types/p:Mail/objects", &[("where", "@p:readyToFreeze and title = 'x'")]).await.unwrap_err();
    assert_eq!(err_id(e), "path.freezable_in_query");
}

/// A frozen object still moves: `place`, `remove` and `move` stay free.
#[tokio::test]
async fn frozen_objects_are_placed_removed_and_moved() {
    let env = env().await;
    let (ra, rb, rc) = (env.room("Fa").await, env.room("Fb").await, env.room("Fc").await);
    let m = env.mail(Some(ra), "m").await;
    env.freeze(&env.admin, m).await.unwrap();
    let rooms = || async { env.admin.get_object(m, None).await.unwrap().rooms };
    env.admin
        .order(&one(|o| {
            o.place(m, rb);
        }))
        .await
        .expect("place");
    let mut got = rooms().await;
    got.sort();
    let mut want = vec![ra, rb];
    want.sort();
    assert_eq!(got, want);
    let mut o = Order::new();
    o.ops.push(json!({"op": "remove", "id": m, "room": ra}));
    env.admin.order(&o).await.expect("remove");
    assert_eq!(rooms().await, vec![rb]);
    env.admin
        .order(&one(|o| {
            o.move_to(m, rc);
        }))
        .await
        .expect("move");
    assert_eq!(rooms().await, vec![rc]);
    assert!(env.admin.get_object(m, None).await.unwrap().frozen, "still frozen");
}

/// Placements through a whole in the form of an earlier version (origin `whole`) take reference
/// and level at the next start, however often that happens.
#[tokio::test]
async fn legacy_whole_placements_are_converted_at_start() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let a = env.make("p:Att", None, "a").await;
    env.admin
        .order(&one(|o| {
            o.link("p:Att.mail", a, m);
        }))
        .await
        .unwrap();
    let c = env.store.client().await.unwrap();
    let origins = |rows: Vec<tokio_postgres::Row>| rows.iter().map(|r| r.get::<_, String>(0)).collect::<Vec<_>>();
    let q = "SELECT origin FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND origin <> '' ORDER BY origin";
    assert_eq!(origins(c.query(q, &[&env.tenant, &a]).await.unwrap()), vec!["whole:p:Att.mail:1".to_string()]);
    for _ in 0..2 {
        c.execute(
            "UPDATE object_room SET origin='whole' WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND origin <> ''",
            &[&env.tenant, &a],
        )
        .await
        .unwrap();
        let _again = Store::connect(&db_url(), model(), 2).await.unwrap();
        assert_eq!(origins(c.query(q, &[&env.tenant, &a]).await.unwrap()), vec!["whole:p:Att.mail:1".to_string()]);
    }
}

/// `place`, `move` and attaching as a part answer for an object the caller cannot read as for
/// an unknown id.
#[tokio::test]
async fn place_needs_read() {
    let env = env().await;
    let (ra, rd) = (env.room("Ra").await, env.room("Rd").await);
    let mail = env.mail(Some(ra), "m").await;
    let x = env.make("p:Att", Some(rd), "x").await;
    let (_, p) = env.user("p:placer").await;
    assert_eq!(
        fails(
            &p,
            &one(|o| {
                o.place(x, ra);
            })
        )
        .await,
        "object.not_found",
        "place"
    );
    assert_eq!(
        fails(
            &p,
            &one(|o| {
                o.move_to(x, ra);
            })
        )
        .await,
        "object.not_found",
        "move"
    );
    assert_eq!(
        fails(
            &p,
            &one(|o| {
                o.link("p:Att.mail", x, mail);
            })
        )
        .await,
        "object.not_found",
        "attach as a part"
    );
    assert_eq!(
        fails(
            &p,
            &one(|o| {
                o.place(Uuid::new_v4(), ra);
            })
        )
        .await,
        "object.not_found",
        "as an unknown id"
    );
}

/// Earlier versions need the right `history` on the part read, besides reading it now: the list
/// of versions, `?at=` on the object, its content and its texts. The current state stays
/// readable; the version the object was frozen in needs no `history`; `*` includes it.
#[tokio::test]
async fn history_is_needed_for_earlier_versions() {
    let env = env().await;
    let m = env.mail(None, "first").await;
    let v1 = env.admin.get_object(m, None).await.unwrap().version;
    env.admin
        .order(&one(|o| {
            o.update(m, json!({"p:Mail": {"title": "second"}}));
            o.content(m, b"other", "text/plain", Some("m.txt"));
            o.text(m, "p:txt", "changed");
        }))
        .await
        .unwrap();
    let (_, r) = env.user("p:reader").await;
    assert_eq!(r.get_object(m, None).await.unwrap().attr("title"), Some(&json!("second")), "the current state stays readable");
    for e in [
        r.versions(m).await.map(|_| ()).unwrap_err(),
        r.get_object(m, Some(v1)).await.map(|_| ()).unwrap_err(),
        r.get_content_at(m, v1).await.map(|_| ()).unwrap_err(),
        r.get_text_at(m, "p:txt", v1).await.map(|_| ()).unwrap_err(),
    ] {
        assert_eq!(params(&e)["art"], json!("history"), "{e:?}");
        assert_eq!(err_id(e), "rights.denied");
    }
    // with `history`, and with `*`
    for profile in ["p:historian", "p:star"] {
        let (_, h) = env.user(profile).await;
        assert!(!h.versions(m).await.unwrap().is_empty(), "{profile}");
        assert_eq!(h.get_object(m, Some(v1)).await.unwrap().attr("title"), Some(&json!("first")), "{profile}");
        assert_eq!(h.get_content_at(m, v1).await.unwrap(), b"bytes".to_vec(), "{profile}");
        assert_eq!(h.get_text_at(m, "p:txt", v1).await.unwrap(), "plain", "{profile}");
    }
    // who cannot read the object learns nothing about its versions
    let (_, t) = env.user("p:att-reader").await;
    assert_eq!(err_id(t.versions(m).await.map(|_| ()).unwrap_err()), "object.not_found");
    // the version it was frozen in is its state now: no `history` needed
    env.freeze(&env.admin, m).await.unwrap();
    let fv = env.admin.get_object(m, None).await.unwrap().frozen_version.unwrap();
    assert_eq!(r.get_object(m, Some(fv)).await.unwrap().attr("title"), Some(&json!("second")));
    assert_eq!(r.get_content_at(m, fv).await.unwrap(), b"other".to_vec());
}

/// From a frozen object, `ends` shows the objects at its datum ends as they were when it was
/// frozen, also when one was changed afterwards by an order that began before the freeze and
/// committed after it; `via` reads that state without `history`, for one step only, only with
/// read on the object now, only for the version of the frozen object and only for what hung at
/// it. Views pin those objects; lookup ends stay as they are now.
#[tokio::test]
async fn traversal_through_a_frozen_object() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let t = env.make("p:Topic", None, "before").await;
    let k = env.make("p:Task", None, "lead").await;
    let t2 = env.make("p:Topic", None, "other").await;
    env.link("p:Mail.concerns", m, t).await;
    env.link("p:Topic.lead", t, k).await;
    let task = env.make("p:Task", None, "task").await;
    env.link("p:Task.mail", task, m).await;
    let created = env.admin.get_object(m, None).await.unwrap().version;

    // an order changing the topic begins before the freeze and commits after it
    let mut ctx = env.store.ctx(env.tenant, env.admin_id).await.unwrap();
    let mut sess = env.store.begin(&ctx, &i3cm_store::session::Audit { module: None, function: None, tool: None }).await.unwrap();
    let mut types = std::collections::BTreeMap::new();
    types.insert("p:Topic".to_string(), json!({"title": "after"}).as_object().unwrap().clone());
    sess.apply(&env.store, &mut ctx, &i3cm_store::Op::Update { id: t.to_string(), types }).await.unwrap();
    env.freeze(&env.admin, m).await.unwrap();
    sess.finish(&env.store, &mut ctx, true).await.unwrap();
    let fv = env.admin.get_object(m, None).await.unwrap().frozen_version.unwrap();
    assert_eq!(env.admin.get_object(t, None).await.unwrap().attr("title"), Some(&json!("after")));

    // `ends` names the version; `via` reads the topic as it was then, without `history`
    let (_, r) = env.user("p:reader").await;
    let e = r.ends(m, "concerns", 10, 0).await.unwrap();
    assert_eq!((e.len(), e[0].id, e[0].at), (1, t, Some(fv)), "{e:?}");
    let then = r.get_object_via(t, fv, m, "concerns").await.unwrap();
    assert_eq!(then.attr("title"), Some(&json!("before")), "the state committed before the freeze");
    assert_eq!(r.ends_at(m, "concerns", fv).await.unwrap()[0].at, Some(fv));
    // a lookup end has no earlier states, and lists its objects without `at`
    let e = env.admin.get_q_value(&format!("/objects/{t}/ends/mails"), &[("at", &fv.to_string())]).await.unwrap_err();
    assert_eq!((e.status(), err_id(e)), (Some(400), "ends.at_unsupported".to_string()));
    assert_eq!(r.ends(m, "tasks", 10, 0).await.unwrap()[0].at, None, "the frozen mail's lookup end is read as it is now");

    // not a second step, not for another version of the mail
    for (who, id, at, via, end) in [(&r, k, fv, t, "lead"), (&r, t, created, m, "concerns")] {
        assert_eq!(err_id(who.get_object_via(id, at, via, end).await.unwrap_err()), "rights.denied", "{id} via {via}");
    }
    // not for what did not hang at it, nor without reading the object now: the same answer, so
    // it does not tell whether an object the caller cannot read hung there
    let (_, mr) = env.user("p:mail-reader").await;
    for (who, id) in [(&r, t2), (&mr, t), (&mr, t2), (&mr, Uuid::new_v4())] {
        let e = who.get_object_via(id, fv, m, "concerns").await.unwrap_err();
        assert_eq!((e.status(), err_id(e)), (Some(404), "object.not_found".to_string()), "{id}");
    }
    // another version of the mail pins nothing: with `history` on the mail only, the topic's
    // earlier state stays closed (and its entry is left out); with `history` on both it opens
    let (_, h) = env.user("p:historian").await;
    assert_eq!(err_id(h.get_object_via(t, created, m, "concerns").await.unwrap_err()), "rights.denied");
    assert!(h.ends_at(m, "concerns", created).await.unwrap().is_empty());
    assert_eq!(env.admin.get_object_via(t, created, m, "concerns").await.unwrap().attr("title"), Some(&json!("before")));
    assert_eq!(err_id(h.get_object_via(t, created - 1, m, "concerns").await.unwrap_err()), "version.unknown");

    // a view pins the topic under the frozen mail: in its state then, without children
    let kids = |node: String| {
        let r = &r;
        async move { r.get_q_value("/aspects/_id/children", &[("node", node.as_str())]).await.unwrap().as_array().cloned().unwrap_or_default() }
    };
    let pinned = kids(format!("f:{m}:concerns")).await;
    assert_eq!(pinned.len(), 1, "{pinned:?}");
    assert_eq!(
        (pinned[0]["node"].as_str(), pinned[0]["pinned"].as_bool(), pinned[0]["at"].as_i64()),
        (Some(format!("p:{m}:{t}").as_str()), Some(true), Some(fv)),
        "{pinned:?}"
    );
    assert!(kids(format!("p:{m}:{t}")).await.is_empty(), "a pinned node has no children");
    let node = r.get_q_value("/aspects/_id/node", &[("node", &format!("p:{m}:{t}"))]).await.unwrap();
    let title = node["attributes"].as_array().unwrap().iter().find(|a| a["key"] == "title").map(|a| a["values"].clone());
    assert_eq!(title, Some(json!(["before"])), "{node}");
    let free = kids(format!("f:{m}:tasks")).await;
    assert!(
        free.len() == 1 && free[0]["pinned"].is_null() && free[0]["node"] == json!(format!("o:{task}")),
        "a lookup end shows as it is now: {free:?}"
    );
}

/// A target deleted after its frozen object was frozen still shows below it in views, as `ends`
/// and `via` show it: pinned in its state then, its node and path readable.
#[tokio::test]
async fn a_deleted_target_shows_below_its_frozen_object() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let t = env.make("p:Topic", None, "gone").await;
    env.link("p:Mail.concerns", m, t).await;
    env.freeze(&env.admin, m).await.unwrap();
    let fv = env.admin.get_object(m, None).await.unwrap().frozen_version.unwrap();
    env.admin
        .order(&one(|o| {
            o.delete(t);
        }))
        .await
        .unwrap();
    let (_, r) = env.user("p:reader").await;
    assert_eq!(r.ends(m, "concerns", 10, 0).await.unwrap().len(), 1);
    assert_eq!(r.get_object_via(t, fv, m, "concerns").await.unwrap().attr("title"), Some(&json!("gone")));
    let node = format!("p:{m}:{t}");
    for aspect in ["_type", "_id"] {
        let kids = r.get_q_value(&format!("/aspects/{aspect}/children"), &[("node", format!("f:{m}:concerns").as_str())]).await.unwrap();
        let k = kids.as_array().unwrap();
        assert!(k.len() == 1 && k[0]["node"] == json!(node) && k[0]["at"] == json!(fv), "{aspect}: {kids}");
        let n = r.get_q_value(&format!("/aspects/{aspect}/node"), &[("node", node.as_str())]).await.unwrap();
        let title = n["attributes"].as_array().unwrap().iter().find(|a| a["key"] == "title").map(|a| a["values"].clone());
        assert_eq!(title, Some(json!(["gone"])), "{aspect}: {n}");
        r.get_q_value(&format!("/aspects/{aspect}/path"), &[("node", node.as_str())]).await.unwrap();
    }
}

/// `purge-object` refuses a frozen object, and a frozen part.
#[tokio::test]
async fn purge_refuses_frozen_objects() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let a = env.att(m, "a").await;
    env.freeze(&env.admin, m).await.unwrap();
    let c = env.store.client().await.unwrap();
    let name: String = c.query_one("SELECT name FROM tenant WHERE id=$1", &[&env.tenant]).await.unwrap().get(0);
    for id in [m, a] {
        let e = env.store.purge_object(&name, id, Some(&name), "test").await.unwrap_err();
        assert_eq!(e.error_id, "object.frozen", "{e:?}");
        assert!(env.admin.get_object(id, None).await.is_ok(), "still there");
    }
    // an object that is not frozen goes
    let x = env.make("p:Topic", None, "x").await;
    env.store.purge_object(&name, x, Some(&name), "test").await.unwrap();
}

/// A caller with `history` on one part of an object and not on another: an earlier state shows
/// only the part with `history`, the version list details only its changes (link changes not
/// at all), and an object whose only readable part lacks `history` answers `rights.denied`.
#[tokio::test]
async fn history_on_some_parts_only() {
    let env = env().await;
    let mut o = Order::new();
    o.create("x", None, json!({"p:Mail": {"title": "m1"}, "p:Task": {"title": "t1"}}));
    let x = env.admin.order(&o).await.unwrap().created["x"];
    let v1 = env.admin.get_object(x, None).await.unwrap().version;
    env.admin
        .order(&one(|o| {
            o.update(x, json!({"p:Task": {"title": "t2"}}));
        }))
        .await
        .unwrap();
    let task_only = env.admin.get_object(x, None).await.unwrap().version;
    let topic = env.make("p:Topic", None, "topic").await;
    env.link("p:Mail.concerns", x, topic).await;
    let linked = env.admin.get_object(x, None).await.unwrap().version;
    let (_, h) = env.user("p:historian").await;
    // now: both parts; then: the mail part only
    assert_eq!(h.get_object(x, None).await.unwrap().parts.len(), 2);
    let then = h.get_object(x, Some(v1)).await.unwrap();
    assert_eq!(then.parts.iter().map(|p| p.type_name.as_str()).collect::<Vec<_>>(), vec!["p:Mail"]);
    let vs = h.versions(x).await.unwrap();
    let kinds = |v: i64| vs.iter().find(|x| x.version == v).map(|x| x.kinds.clone()).unwrap_or_default();
    assert_eq!(kinds(task_only), vec!["hidden".to_string()], "a change of the part without history");
    assert_eq!(kinds(linked), vec!["hidden".to_string()], "link changes while a readable part lacks history");
    let all = env.admin.versions(x).await.unwrap();
    assert!(all.iter().any(|v| v.version == linked && v.kinds.contains(&"reference".to_string())));
    // the topic: read now, no `history` on it
    let tv = env.admin.get_object(topic, None).await.unwrap().version;
    let e = h.get_object(topic, Some(tv)).await.unwrap_err();
    let (status, art) = (e.status(), params(&e)["art"].clone());
    assert_eq!((status, err_id(e), art), (Some(404), "rights.denied".to_string(), json!("history")));
}

/// Through a frozen object (and at its frozen version) an object shows where it lies now: where
/// it lay then is history.
#[tokio::test]
async fn pinned_states_show_the_placements_of_now() {
    let env = env().await;
    let (r1, r2) = (env.room("complaints").await, env.room("archive").await);
    let m = env.mail(Some(r1), "m").await;
    let t = env.make("p:Topic", Some(r1), "topic").await;
    env.link("p:Mail.concerns", m, t).await;
    env.freeze(&env.admin, m).await.unwrap();
    let fv = env.admin.get_object(m, None).await.unwrap().frozen_version.unwrap();
    // both move on after the freeze (placements stay free on a frozen object)
    env.admin
        .order(&one(|o| {
            o.move_to(m, r2);
            o.move_to(t, r2);
        }))
        .await
        .unwrap();
    // (the administrator, who sees the rooms; the pinned reads are the same for everyone)
    let r = &env.admin;
    let via = r.get_object_via(t, fv, m, "concerns").await.unwrap();
    assert_eq!(via.rooms, vec![r2], "{via:?}");
    // the end of the frozen mail (its placements read for the whole page at once): the entry in
    // the frozen state, as read through the mail
    let ctx = env.store.ctx(env.tenant, env.admin_id).await.unwrap();
    let (ends, _) = env.store.ends_page(&ctx, m, "concerns", 100, 0, "en").await.unwrap();
    assert_eq!(ends.iter().map(|s| (s.id, s.at)).collect::<Vec<_>>(), vec![(t, Some(fv))], "{ends:?}");
    assert_eq!(ends[0].types, via.types.iter().map(|x| x.type_name.clone()).collect::<Vec<_>>(), "{ends:?}");
    let at = r.get_object(m, Some(fv)).await.unwrap();
    assert_eq!(at.rooms, vec![r2], "{at:?}");
    // with `history` the earlier state shows where it lay then
    let v1 = env.admin.versions(t).await.unwrap()[0].version;
    assert_eq!(env.admin.get_object(t, Some(v1)).await.unwrap().rooms, vec![r1]);
}

/// A reader of a frozen mail without `history`: its attachment through the mail and at the
/// frozen version, the content text as frozen, the derived text as it is now.
#[tokio::test]
async fn reading_a_frozen_mail_with_its_attachment() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let a = env.att(m, "a").await;
    env.admin
        .order(&one(|o| {
            o.text(m, "p:md", "md before");
        }))
        .await
        .unwrap();
    env.freeze(&env.admin, m).await.unwrap();
    let fv = env.admin.get_object(m, None).await.unwrap().frozen_version.unwrap();
    env.admin
        .order(&one(|o| {
            o.text(m, "p:md", "md after");
        }))
        .await
        .unwrap();
    let (_, r) = env.user("p:mail-reader").await;
    let e = r.ends(m, "atts", 10, 0).await.unwrap();
    assert_eq!((e.len(), e[0].id, e[0].at), (1, a, Some(fv)), "{e:?}");
    assert_eq!(r.get_object_via(a, fv, m, "atts").await.unwrap().attr("title"), Some(&json!("a")));
    assert_eq!(r.get_object(a, Some(fv)).await.unwrap().attr("title"), Some(&json!("a")));
    assert_eq!(r.get_text_at(m, "p:txt", fv).await.unwrap(), "plain");
    assert_eq!(r.get_text_at(m, "p:md", fv).await.unwrap(), "md after", "a derived text as it is now");
    assert_eq!(r.get_content_at(m, fv).await.unwrap(), b"bytes".to_vec());
}

/// Measurement (run on demand): a page of 1000 entries at a datum end of a frozen object, each
/// in its state when the object was frozen.
#[tokio::test]
#[ignore]
async fn pinned_end_page_of_1000() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    for chunk in 0..10 {
        let mut o = Order::new();
        for i in 0..100 {
            let r = format!("t{i}");
            o.create(&r, None, json!({"p:Att": {"title": format!("att {chunk}-{i}")}}));
            o.link("p:Att.mail", r.as_str(), m);
        }
        env.admin.order(&o).await.unwrap();
    }
    let (_, r) = env.user("p:mail-reader").await;
    let time = |r: &Client| {
        let r = r.clone();
        async move {
            let mut best = std::time::Duration::MAX;
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                let e = r.ends(m, "atts", 1000, 0).await.unwrap();
                best = best.min(t0.elapsed());
                assert_eq!(e.len(), 1000);
            }
            best
        }
    };
    let now = time(&r).await;
    env.freeze(&env.admin, m).await.unwrap();
    let pinned = time(&r).await;
    println!("page of 1000 at a datum end: as it is now {now:?}, pinned at the freeze {pinned:?}");
}

/// A derived text written at a part (OCR of an attachment) versions the part, not its whole: it is
/// no change a person made, and an archive of many parts would get a version per text. A text that
/// is content does version the whole.
#[tokio::test]
async fn a_derived_text_of_a_part_does_not_version_the_whole() {
    let env = env().await;
    let mail = env.mail(None, "with attachment").await;
    let att = env.att(mail, "scan").await;
    let ver = |id: Uuid| {
        let a = &env.admin;
        async move { a.get_object(id, None).await.unwrap().version }
    };
    let (vm, va) = (ver(mail).await, ver(att).await);
    let mut o = Order::new();
    o.text(att, "p:ocr", "recognised words");
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!(ver(att).await, r.txn, "the part itself gets a version");
    assert!(ver(att).await > va);
    assert_eq!(ver(mail).await, vm, "the whole keeps its version");
    // a change of the part's data versions the whole
    let mut o = Order::new();
    o.update(att, json!({"p:Att": {"title": "renamed"}}));
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!(ver(mail).await, r.txn);
}

/// A frozen object as a whole may be deleted, its parts with it; a part of a frozen whole (at
/// any level below it) is not deleted on its own (`object.frozen`, naming the whole to a reader).
#[tokio::test]
async fn deleting_frozen_wholes_and_their_parts() {
    let env = env().await;
    let m = env.mail(None, "m").await;
    let a = env.att(m, "a").await;
    env.freeze(&env.admin, m).await.unwrap();
    let e = env
        .admin
        .order(&one(|o| {
            o.delete(a);
        }))
        .await
        .unwrap_err();
    assert_eq!((e.status(), params(&e)["id"].clone()), (Some(409), json!(m.to_string())), "{e}");
    assert_eq!(err_id(e), "object.frozen");
    assert!(env.admin.get_object(a, None).await.is_ok(), "the part stays");

    // a chain of parts: the frozen whole at the top stops a part two levels down
    let mut o = Order::new();
    o.create("l0", None, json!({"p:L0": {"title": "0"}}));
    o.create("l1", None, json!({"p:L1": {"title": "1"}}));
    o.create("l2", None, json!({"p:L2": {"title": "2"}}));
    o.link("p:L1.up", "l1", "l0");
    o.link("p:L2.up", "l2", "l1");
    let r = env.admin.order(&o).await.unwrap();
    let (l0, l2) = (r.created["l0"], r.created["l2"]);
    env.freeze(&env.admin, l0).await.unwrap();
    assert_eq!(
        fails(
            &env.admin,
            &one(|o| {
                o.delete(l2);
            })
        )
        .await,
        "object.frozen"
    );

    // a part shared with a frozen whole stays: deleting its other whole (not frozen) is refused,
    // naming the frozen one. An order no longer makes a part of two wholes (`object.second_whole`):
    // the second link is written as an earlier version left it
    let open = env.mail(None, "open").await;
    let topic = env.make("p:Topic", None, "t").await;
    let mut o = Order::new();
    o.create("s", None, json!({"p:Att": {"title": "shared"}}));
    o.link("p:Att.mail", "s", open);
    o.link("p:Att.topic", "s", topic);
    assert_eq!(fails(&env.admin, &o).await, "object.second_whole");
    let mut o = Order::new();
    o.create("s", None, json!({"p:Att": {"title": "shared"}}));
    o.link("p:Att.mail", "s", open);
    let r = env.admin.order(&o).await.unwrap();
    let shared = r.created["s"];
    env.store
        .client()
        .await
        .unwrap()
        .execute(
            "INSERT INTO r_p_att_topic (tenant_id, id, a_id, b_id, valid_from) VALUES ($1,$2,$3,$4,$5)",
            &[&env.tenant, &Uuid::new_v4(), &shared, &topic, &r.txn],
        )
        .await
        .unwrap();
    env.freeze(&env.admin, topic).await.unwrap();
    let e = env
        .admin
        .order(&one(|o| {
            o.delete(open);
        }))
        .await
        .unwrap_err();
    assert_eq!((params(&e)["id"].clone(), err_id(e)), (json!(topic.to_string()), "object.frozen".to_string()));
    assert!(env.admin.get_object(shared, None).await.is_ok() && env.admin.get_object(open, None).await.is_ok());

    // the whole goes, frozen, with its parts
    let (_, u) = env.user("p:whole").await;
    u.order(&one(|o| {
        o.delete(m);
    }))
    .await
    .expect("delete on the whole's type suffices for a frozen whole");
    for id in [m, a] {
        assert_eq!(err_id(env.admin.get_object(id, None).await.unwrap_err()), "object.not_found", "{id}");
    }
    env.admin
        .order(&one(|o| {
            o.delete(l0);
        }))
        .await
        .unwrap();
    assert_eq!(err_id(env.admin.get_object(l2, None).await.unwrap_err()), "object.not_found");
}

/// A target deleted after the freeze still shows through the frozen object, in its state when
/// the object was frozen, to whoever reads the frozen object and would read the target without
/// its mark (where it lies now); nobody reads it directly any more. Deleting the frozen object
/// itself ends that too.
#[tokio::test]
async fn reading_a_deleted_target_through_a_frozen_object() {
    let env = env().await;
    let r1 = env.room("R1").await;
    let m = env.mail(Some(r1), "m").await;
    let t = env.make("p:Topic", Some(r1), "before").await;
    env.link("p:Mail.concerns", m, t).await;
    env.freeze(&env.admin, m).await.unwrap();
    let fv = env.admin.get_object(m, None).await.unwrap().frozen_version.unwrap();
    env.admin
        .order(&one(|o| {
            o.update(t, json!({"p:Topic": {"title": "after"}}));
        }))
        .await
        .unwrap();
    env.admin
        .order(&one(|o| {
            o.delete(t);
        }))
        .await
        .expect("the frozen mail's reference does not stop the delete");
    assert!(env.admin.get_object(m, None).await.unwrap().frozen);

    // a reader in R1 (no `history`): the entry and the state then
    let (_, r) = env.user_in(&[("p:reader", Some(r1))]).await;
    assert_eq!(err_id(r.get_object(t, None).await.unwrap_err()), "object.not_found", "deleted now");
    let e = r.ends(m, "concerns", 10, 0).await.unwrap();
    assert_eq!(e.iter().map(|s| (s.id, s.at)).collect::<Vec<_>>(), vec![(t, Some(fv))], "{e:?}");
    let then = r.get_object_via(t, fv, m, "concerns").await.unwrap();
    assert_eq!(then.attr("title"), Some(&json!("before")), "the state when the mail was frozen");
    assert_eq!(r.ends_at(m, "concerns", fv).await.unwrap().iter().map(|s| s.id).collect::<Vec<_>>(), vec![t]);

    // a reader of mails only does not read the topic through the mail
    let (_, mr) = env.user_in(&[("p:mail-reader", Some(r1))]).await;
    assert_eq!(err_id(mr.get_object_via(t, fv, m, "concerns").await.unwrap_err()), "object.not_found");

    // the frozen mail deleted as well: nothing reads through it any more
    env.admin
        .order(&one(|o| {
            o.delete(m);
        }))
        .await
        .unwrap();
    assert_eq!(err_id(r.get_object_via(t, fv, m, "concerns").await.unwrap_err()), "object.not_found");
}

/// A `@weak` reference protects no target: the blockers do not list it, a caller who may delete
/// the target but not write the holder deletes it, and the link ends in the same order with a
/// version of the holder in its history; with `@mutual` it ends at either end. `@weak` on an end
/// that needs a link is refused when the catalog is loaded.
#[tokio::test]
async fn weak_references_end_with_their_target() {
    let env = env().await;
    let topic = env.make("p:Topic", None, "t").await;
    let task = env.make("p:Task", None, "k").await;
    env.link("p:Task.about", task, topic).await;
    let before = env.admin.versions(task).await.unwrap().iter().map(|v| v.version).max().unwrap();
    let r = reqwest::Client::new().get(format!("{}/v1/objects/{topic}/blockers", env.base)).bearer_auth(&env.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let b: Value = r.json().await.unwrap();
    assert_eq!((b["blockers"].clone(), b["total"].clone()), (json!([]), json!(0)), "{b}");

    let (did, d) = env.user("p:topic-deleter").await;
    d.order(&one(|o| {
        o.delete(topic);
    }))
    .await
    .unwrap();
    assert!(env.admin.ends(task, "about", 10, 0).await.unwrap().is_empty(), "the link ended");
    let vs = env.admin.versions(task).await.unwrap();
    let last = vs.iter().max_by_key(|v| v.version).unwrap();
    let linked = vs.iter().find(|v| v.version == before).unwrap();
    assert!(last.version > before, "{vs:?}");
    // a version of the holder like the one of linking (kind `reference`, or `hidden` where the
    // caller may not see the change in detail)
    assert_eq!(last.kinds, linked.kinds, "{vs:?}");
    let txn_account: Option<Uuid> = env
        .store
        .client()
        .await
        .unwrap()
        .query_one("SELECT account FROM txn WHERE tenant_id=$1 AND id=$2", &[&env.tenant, &last.version])
        .await
        .unwrap()
        .get(0);
    assert_eq!(txn_account, Some(did), "the deleter's order wrote it");
    // the end shows as a change of the reference with the deleter's account, as the link
    // itself: a target deleted since counts as it could be read before; who could not read it
    // sees both versions as `hidden`, as any link to an object it cannot read
    let reference = (vec!["reference".to_string()], Some(did));
    assert_eq!((last.kinds.clone(), last.account), reference, "{vs:?}");
    assert_eq!(linked.kinds, vec!["reference".to_string()], "{vs:?}");
    for (profile, seen) in [("p:task-historian", true), ("p:task-only-historian", false)] {
        let (_, h) = env.user(profile).await;
        let vs = h.versions(task).await.unwrap();
        let last = vs.iter().max_by_key(|v| v.version).unwrap();
        let linked = vs.iter().find(|v| v.version == before).unwrap();
        let want = if seen { reference.clone() } else { (vec!["hidden".to_string()], None) };
        assert_eq!((last.kinds.clone(), last.account), want, "{profile}: {vs:?}");
        assert_eq!(last.kinds, linked.kinds, "{profile}: {vs:?}");
    }
    // the same for an unlink by hand of a target deleted later
    let topic3 = env.make("p:Topic", None, "t3").await;
    let task3 = env.make("p:Task", None, "k3").await;
    let l3 = env.link("p:Task.about", task3, topic3).await;
    env.admin
        .order(&one(|o| {
            o.unlink("p:Task.about", l3);
        }))
        .await
        .unwrap();
    let unlinked = env.admin.versions(task3).await.unwrap().into_iter().max_by_key(|v| v.version).unwrap();
    env.admin
        .order(&one(|o| {
            o.delete(topic3);
        }))
        .await
        .unwrap();
    let vs = env.admin.versions(task3).await.unwrap();
    let after = vs.iter().find(|v| v.version == unlinked.version).unwrap();
    assert_eq!(after.kinds, vec!["reference".to_string()], "{vs:?}");
    // only the types carried at the delete count: a type detached before it does not, so a
    // reader of that type alone, who lost the target with the detach, does not get it back
    let topic4 = env.make("p:Topic", None, "t4").await;
    env.admin
        .order(&one(|o| {
            o.attach(topic4, "p:Archive", json!({"title": "a4"}));
        }))
        .await
        .unwrap();
    let task4 = env.make("p:Task", None, "k4").await;
    env.link("p:Task.about", task4, topic4).await;
    env.admin
        .order(&one(|o| {
            o.detach(topic4, "p:Archive");
        }))
        .await
        .unwrap();
    env.admin
        .order(&one(|o| {
            o.delete(topic4);
        }))
        .await
        .unwrap();
    let (_, ar) = env.user("p:archive-historian").await;
    let (_, tr) = env.user("p:task-historian").await;
    let changes = |vs: &[i3cm_client::Version]| -> Vec<(Vec<String>, Option<Uuid>)> {
        let first = vs.iter().map(|v| v.version).min().unwrap();
        vs.iter().filter(|v| v.version != first).map(|v| (v.kinds.clone(), v.account)).collect()
    };
    let vs = ar.versions(task4).await.unwrap();
    assert_eq!(changes(&vs), vec![(vec!["hidden".to_string()], None); 2], "link and its end: {vs:?}");
    let vs = tr.versions(task4).await.unwrap();
    let kinds: Vec<Vec<String>> = changes(&vs).into_iter().map(|(k, _)| k).collect();
    assert_eq!(kinds, vec![vec!["reference".to_string()]; 2], "link and its end: {vs:?}");
    assert!(changes(&vs).iter().all(|(_, a)| a.is_some()), "{vs:?}");

    // mutual: deleting the task, the holder, ends the twin link, and the mail gets a version
    let mail = env.mail(None, "m").await;
    let twin = env.make("p:Task", None, "twin").await;
    env.link("p:Task.twin", twin, mail).await;
    let mv = env.admin.versions(mail).await.unwrap().iter().map(|v| v.version).max().unwrap();
    env.admin
        .order(&one(|o| {
            o.delete(twin);
        }))
        .await
        .unwrap();
    assert!(env.admin.ends(mail, "twins", 10, 0).await.unwrap().is_empty());
    let last = env.admin.versions(mail).await.unwrap().into_iter().max_by_key(|v| v.version).unwrap();
    assert!(last.version > mv, "{last:?}");

    // a frozen holder keeps its link; the target goes all the same
    let topic2 = env.make("p:Topic", None, "t2").await;
    let held = env.make("p:Task", None, "held").await;
    env.link("p:Task.about", held, topic2).await;
    let c = env.store.client().await.unwrap();
    c.execute("UPDATE object_state SET frozen=true WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&env.tenant, &held])
        .await
        .unwrap();
    env.admin
        .order(&one(|o| {
            o.delete(topic2);
        }))
        .await
        .unwrap();
    let n: i64 = c
        .query_one("SELECT count(*) FROM r_p_task_about WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", &[&env.tenant, &held])
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 1, "a frozen holder keeps its link");

    // refused on an end that needs a link
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).unwrap();
    let mut cat: Catalog = serde_json::from_str(&json).unwrap();
    cat.references.push(
        serde_json::from_value(
            json!({"name": "base:Room.weakOwner", "holder": {"type": "base:Room", "end": "weakOwner", "min": 1, "max": 1},
            "target": {"type": "base:Room", "end": "weakOwned", "min": 0, "max": null}, "partOf": false, "ordered": false, "weak": true}),
        )
        .unwrap(),
    );
    let Err(e) = Model::new(cat) else { panic!("refused") };
    assert_eq!((e.error_id.as_str(), e.params.get("reason")), ("reference.weak_not_allowed", Some(&json!("required"))), "{e:?}");
}

/// Whether the link `id` of table `tb` is current.
async fn link_live(env: &Env, tb: &str, id: Uuid) -> bool {
    let c = env.store.client().await.unwrap();
    c.query_one(&format!("SELECT count(*) FROM {tb} WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL"), &[&env.tenant, &id])
        .await
        .unwrap()
        .get::<_, i64>(0)
        == 1
}

/// Weak links end with everything a delete removes, once all of it is marked: a group that ends
/// with its room ends the link a task elsewhere holds to it; a part deleted with its whole keeps
/// its weak link to the whole (links between deleted objects stay). Across operations of one
/// order the earlier delete decides: the target first ends the link, the holder first keeps it.
#[tokio::test]
async fn weak_links_end_with_all_a_delete_removes() {
    let env = env().await;
    let room = env.room("teams").await;
    let mut o = Order::new();
    o.create("g", Some(room), json!({"base:Group": {"name": "g"}}));
    let group = env.admin.order(&o).await.unwrap().created["g"];
    let task = env.make("p:Task", None, "k").await;
    let team = env.link("p:Task.team", task, group).await;
    let before = env.admin.versions(task).await.unwrap().iter().map(|v| v.version).max().unwrap();
    env.admin
        .order(&one(|o| {
            o.delete(room);
        }))
        .await
        .unwrap();
    assert!(env.admin.get_object(group, None).await.is_err(), "the group ended with its room");
    assert!(!link_live(&env, "r_p_task_team", team).await, "the link to the group ended");
    let after = env.admin.versions(task).await.unwrap().iter().map(|v| v.version).max().unwrap();
    assert!(after > before);

    // a part's weak link to its own whole: both go, the link stays between them
    let mail = env.mail(None, "m").await;
    let att = env.att(mail, "a").await;
    let note = env.link("p:Att.note", att, mail).await;
    env.admin
        .order(&one(|o| {
            o.delete(mail);
        }))
        .await
        .unwrap();
    assert!(env.admin.get_object(att, None).await.is_err());
    assert!(link_live(&env, "r_p_att_note", note).await, "a part deleted along keeps its link");

    // [target, holder]: the link ends with the target, then the holder goes
    let (x, h) = (env.make("p:Topic", None, "x").await, env.make("p:Task", None, "h").await);
    let l = env.link("p:Task.about", h, x).await;
    env.admin
        .order(&one(|o| {
            o.delete(x);
            o.delete(h);
        }))
        .await
        .unwrap();
    assert!(!link_live(&env, "r_p_task_about", l).await);
    // [holder, target]: the holder is deleted first and keeps its link
    let (x, h) = (env.make("p:Topic", None, "x2").await, env.make("p:Task", None, "h2").await);
    let l = env.link("p:Task.about", h, x).await;
    env.admin
        .order(&one(|o| {
            o.delete(h);
            o.delete(x);
        }))
        .await
        .unwrap();
    assert!(link_live(&env, "r_p_task_about", l).await);
    for id in [x, h] {
        assert!(env.admin.get_object(id, None).await.is_err());
    }
}

/// A caller who deletes the target but may not read the holder of its weak link learns nothing
/// of the holder: `_written` counts the ended link in `hidden` only, and a write lock someone
/// else holds on the holder refuses the delete with `lock.held` without id, mode or holder.
#[tokio::test]
async fn weak_ends_name_no_unreadable_holder() {
    let env = env().await;
    let topic = env.make("p:Topic", None, "t").await;
    let task = env.make("p:Task", None, "k").await;
    let link = env.link("p:Task.about", task, topic).await;
    let (_, d) = env.user("p:topic-only").await;
    assert!(d.get_object(task, None).await.is_err(), "the task is not readable for the deleter");

    // a write lock of the administrator's on the holder: refused, naming nothing of it
    env.admin.post_value("/locks", &json!({"objects": [task], "mode": "write", "ttl": 60})).await.unwrap();
    let body = json!({"ops": [{"op": "delete", "id": topic.to_string()}]});
    let e = d.post_value("/orders", &body).await.expect_err("the holder is locked");
    let p = params(&e);
    assert_eq!(err_id(e), "lock.held");
    for k in ["id", "mode", "holder", "expires"] {
        assert!(p.get(k).is_none(), "{k} in {p}");
    }
    assert!(!p.to_string().contains(&task.to_string()), "{p}");
    let c = env.store.client().await.unwrap();
    c.execute("DELETE FROM lease WHERE tenant_id=$1 AND object_id=$2", &[&env.tenant, &task]).await.unwrap();

    let v = d.post_value("/orders", &body).await.unwrap();
    let w = &v["_written"];
    assert_eq!(w["unlinked"], json!([]), "{v}");
    assert!(w["linkEnds"].as_array().is_none_or(|a| a.is_empty()), "{v}");
    assert_eq!(w["deleted"], json!([topic]), "{v}");
    assert!(w["hidden"].as_u64().unwrap() >= 2, "the link and the task count hidden: {v}");
    assert!(!v.to_string().contains(&task.to_string()) && !v.to_string().contains(&link.to_string()), "{v}");
    assert!(!link_live(&env, "r_p_task_about", link).await);

    // who may read the holder sees the link
    let topic = env.make("p:Topic", None, "t2").await;
    let link = env.link("p:Task.about", task, topic).await;
    let (_, r) = env.user("p:topic-deleter").await;
    let v = r.post_value("/orders", &json!({"ops": [{"op": "delete", "id": topic.to_string()}]})).await.unwrap();
    assert_eq!(v["_written"]["unlinked"], json!([link]), "{v}");
}

/// A weak link another open transaction makes to the target holds the target: the delete is
/// refused with `lock.held` until that transaction ends, and the link is not ended under it.
#[tokio::test]
async fn weak_links_pending_in_another_transaction() {
    let env = env().await;
    let topic = env.make("p:Topic", None, "t").await;
    let task = env.make("p:Task", None, "k").await;
    let v = env.admin.post_value("/transactions", &json!({})).await.unwrap();
    let t = v["id"].as_str().unwrap().to_string();
    env.admin
        .post_value(
            "/orders",
            &json!({"transaction": t, "ops": [{"op": "link", "reference": "p:Task.about", "from": task.to_string(), "to": topic.to_string()}]}),
        )
        .await
        .unwrap();
    let (_, d) = env.user("p:topic-deleter").await;
    let e = d.post_value("/orders", &json!({"ops": [{"op": "delete", "id": topic.to_string()}]})).await.expect_err("held");
    assert_eq!(err_id(e), "lock.held");
    env.admin.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert_eq!(env.admin.ends(task, "about", 10, 0).await.unwrap().len(), 1, "the link of the transaction holds");
    // after the end the delete goes and ends the link
    d.post_value("/orders", &json!({"ops": [{"op": "delete", "id": topic.to_string()}]})).await.unwrap();
    assert!(env.admin.ends(task, "about", 10, 0).await.unwrap().is_empty());
}

//! Default views: one entry per readable type with a default view (the others with `all=true` in
//! the general view), icons by rule and by aspect, descriptions in Markdown with masked values,
//! views only where they would show the object, the same in the search, and a fixed number of
//! queries per request.

use i3cm_client::{Client, Order, SearchQuery};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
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
                    let url = db.database("defaultview_test").await.unwrap();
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

const SVG: &str =
    "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"M1 1h2\"/></svg>";

/// The kernel catalog (base and the test module `sample`) plus a module `d`: cards (an enumeration
/// `state` picks the icon; views all, open (only open cards), titled, and one of the module `x`),
/// sub-cards that inherit the card's default view, tags (a higher weight), tickets that bring a
/// stamp, secrets and plain objects without a default view (a searchable code), a text on cards;
/// and a module `x`, not active until activated, with flags and a view over cards.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog())
        .expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let s = |n: &str| json!({"name": n, "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false});
    let ty = |name: &str, attrs: Value, extra: Value| {
        let (ns, local) = name.split_once(':').unwrap();
        let mut t = json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null, "attributes": attrs,
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []});
        for (k, v) in extra.as_object().unwrap() {
            t[k] = v.clone();
        }
        serde_json::from_value(t).unwrap()
    };
    let state = json!({"name": "state", "vt": {"kind": "enum", "values": ["open", "closed", "archived"]}, "required": false, "list": false, "indexed": false, "unique": false});
    let mut code = s("code");
    code["searchable"] = json!("B");
    c.types.push(ty("d:Card", json!([s("title"), state]), json!({"textTypes": ["d:body"], "iconWeight": 300,
        "defaultView": {"icon": "card.svg", "iconRule": {"attr": "state", "map": {"open": "card-open.svg", "closed": "card-closed.svg"}}, "views": ["d:all", "d:open", "d:titled", "x:cards"]}})));
    c.types.push(ty(
        "d:SubCard",
        json!([s("sub")]),
        json!({"extends": "d:Card"}),
    ));
    c.types.push(ty(
        "d:Tag",
        json!([s("label")]),
        json!({"iconWeight": 700, "defaultView": {"icon": "tag.svg", "views": []}}),
    ));
    c.types.push(ty(
        "d:Ticket",
        json!([s("title"), s("due")]),
        json!({"brings": ["d:Stamp"], "defaultView": {"icon": "ticket.svg"}}),
    ));
    c.types.push(ty(
        "d:Stamp",
        json!([]),
        json!({"iconWeight": 10, "defaultView": {"icon": "stamp.svg"}}),
    ));
    c.types
        .push(ty("d:Secret", json!([code.clone()]), json!({})));
    c.types.push(ty("d:Plain", json!([code]), json!({})));
    c.types.push(ty(
        "x:Flag",
        json!([s("note")]),
        json!({"defaultView": {"icon": "flag.svg", "views": ["x:cards"]}}),
    ));
    c.text_types.push(serde_json::from_value(json!({"name": "d:body", "mediaType": "text/markdown", "owner": "d:Card", "grep": true, "derived": false})).unwrap());
    let plus = |art: &[&str], types: &[&str]| json!({"sign": "+", "art": art, "types": types, "room": "root"});
    let aspect = |name: &str, entry: &str, filter: Option<&str>| {
        let mut a = json!({"name": name, "entry": {"type": entry, "groupBy": []}, "nodes": {}});
        if let Some(w) = filter {
            a["entry"]["where"] = json!(w);
        }
        a
    };
    let mut all = aspect("d:all", "d:Card", None);
    all["icons"] = json!({"d:Card": "card-all.svg"});
    let mut icons: serde_json::Map<String, Value> = [
        "card.svg",
        "card-open.svg",
        "card-closed.svg",
        "card-all.svg",
        "tag.svg",
        "ticket.svg",
        "stamp.svg",
    ]
    .iter()
    .map(|f| (f.to_string(), json!(SVG)))
    .collect();
    // an icon the server refuses to serve, whatever the catalog says
    icons.insert(
        "bad.svg".into(),
        json!("<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>"),
    );
    let en = "d-Card-name = { $title }\n\
              d-Card--view-description =\n    Card **{ $title }**\n\n    - state: { $state }\n\
              d-all--d-Card--view-description = In all cards: *{ $title }*\n\
              d-all--label-_name = All cards\n\
              d-open--label-_name = Open cards\n\
              d-titled--label-_name = Cards by title\n\
              d-Tag-name = Tag { $label }\n\
              d-Tag--view-description = Tag `{ $label }`\n\
              d-Ticket-name = Ticket { $title }\n\
              d-Ticket--view-description = { $title ->\n        [on_hold] Paused\n       *[other] Ticket { $title }\n    } at { TIME($due) }\n\
              d-Stamp-name = Stamp\n\
              d-Stamp--view-description = A stamp\n\
              d-Secret-name = Secret { $code }\n";
    let de = "d-Card-name = { $title }\n\
              d-Card--view-description = Karte **{ $title }**\n\
              d-all--label-_name = Alle Karten\n\
              d-Tag-name = Marke { $label }\n";
    c.modules.push(
        serde_json::from_value(json!({"name": "d", "requires": ["base"], "rooms": [], "mandatory": true, "i18n": {"en": en, "de": de}, "icons": icons,
            "aspects": [all, aspect("d:open", "d:Card", Some("state = 'open'")), aspect("d:titled", "d:Card", None)],
            "profiles": [
                {"name": "d:reader", "rights": [plus(&["read"], &["d:Card", "d:SubCard", "d:Tag", "d:Ticket", "d:Stamp", "d:Plain"])]},
                {"name": "d:subcard-reader", "rights": [plus(&["read"], &["d:SubCard"])]},
                {"name": "d:card-reader", "rights": [plus(&["read"], &["d:Card", "d:Ticket"])]}
            ]}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "x", "requires": ["base", "d"], "rooms": [], "i18n": {"en": "x-Flag-name = Flag\nx-Flag--view-description = A flag\nx-cards--label-_name = Flagged cards\n"},
            "icons": {"flag.svg": SVG}, "aspects": [aspect("x:cards", "d:Card", None)], "profiles": []}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    admin: Client,
    base: String,
    token: String,
    store: Store,
    tenant: Uuid,
    admin_account: Uuid,
}

async fn env() -> Env {
    let store = Store::connect(&db_url(), model(), 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-dv-{}", Uuid::new_v4())))
        .unwrap();
    let init = store
        .init_tenant(&format!("t-{}", Uuid::new_v4()), "admin")
        .await
        .unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let base = format!("http://{addr}");
    let admin = Client::new(&base, &init.token);
    Env {
        admin,
        base,
        token: init.token.clone(),
        store,
        tenant: init.tenant,
        admin_account: init.admin_account,
    }
}

impl Env {
    async fn user(&self, profile: &str) -> (Uuid, Client) {
        let mut o = Order::new();
        o.create("p", None, json!({"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": format!("u-{}", Uuid::new_v4().simple())}}));
        let id = self.admin.order(&o).await.unwrap().created["p"];
        self.admin.assign(profile, id).await.unwrap();
        let tok = self.admin.create_token(id).await.unwrap();
        (id, Client::new(&self.base, &tok))
    }

    async fn create(&self, types: Value) -> Uuid {
        let mut o = Order::new();
        o.create("o", None, types);
        self.admin.order(&o).await.unwrap().created["o"]
    }

    /// `GET /v1/objects/{id}/default-views` raw: status, Content-Language and body.
    async fn get(
        &self,
        token: &str,
        id: Uuid,
        query: &str,
        lang: Option<&str>,
    ) -> (u16, Option<String>, Value) {
        let mut r = reqwest::Client::new()
            .get(format!(
                "{}/v1/objects/{id}/default-views{query}",
                self.base
            ))
            .bearer_auth(token);
        if let Some(l) = lang {
            r = r.header("accept-language", l);
        }
        let r = r.send().await.unwrap();
        let cl = r
            .headers()
            .get("content-language")
            .map(|v| v.to_str().unwrap().to_string());
        (
            r.status().as_u16(),
            cl,
            r.json().await.unwrap_or(Value::Null),
        )
    }
}

fn entries(v: &Value) -> Vec<Value> {
    v["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("no entries: {v}"))
        .clone()
}

fn types(v: &Value) -> Vec<String> {
    entries(v)
        .iter()
        .map(|e| e["type"].as_str().unwrap().to_string())
        .collect()
}

fn views(e: &Value) -> Vec<String> {
    e["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["aspect"].as_str().unwrap().to_string())
        .collect()
}

/// Two types with a default view: two entries, the higher weight first, each with icon, name,
/// description (Markdown kept, values masked) and the views that show the object.
#[tokio::test]
async fn one_entry_per_type_in_order_of_weight() {
    let e = env().await;
    let id = e
        .create(json!({"d:Card": {"title": "Alpha", "state": "open"}, "d:Tag": {"label": "red"}}))
        .await;
    let v = e.admin.default_views(&[id], false, None).await.unwrap();
    assert_eq!(v["missing"], json!([]));
    let o = &v["objects"][0];
    assert_eq!(o["id"], json!(id));
    assert_eq!(types(o), ["d:Tag", "d:Card"], "weight 700 before 300: {o}");
    let tag = &entries(o)[0];
    assert_eq!(tag["iconWeight"], 700);
    assert_eq!(tag["icon"], "/v1/ui/modules/d/icons/tag.svg");
    assert_eq!(tag["displayName"], "Tag red");
    assert_eq!(tag["description"], "Tag `red`");
    assert_eq!(tag["views"], json!([]));
    assert_eq!(tag["implied"], false);
    assert_eq!(tag["general"], false);
    let card = &entries(o)[1];
    assert_eq!(
        card["icon"], "/v1/ui/modules/d/icons/card-open.svg",
        "iconRule by the state"
    );
    assert_eq!(card["displayName"], "Alpha");
    assert_eq!(
        card["description"], "Card **Alpha**\n\n- state: open",
        "the lines of the message stay"
    );
    assert_eq!(
        views(card),
        ["d:all", "d:open", "d:titled"],
        "x is not active: its view is left out"
    );
    let all = &card["views"][0];
    assert_eq!(all["label"], "All cards");
    assert_eq!(all["node"], format!("o:{id}"));
    assert_eq!(all["href"], format!("#a=d:all&n=o:{id}"));
    // the same for one object
    let (status, _, one) = e.get(&e.token, id, "", None).await;
    assert_eq!(status, 200, "{one}");
    assert_eq!(one["id"], json!(id));
    assert_eq!(one["entries"], o["entries"]);
}

/// The icon follows the attribute; a value without its own icon shows the default; the view's
/// entry filter decides whether the view is offered.
#[tokio::test]
async fn icon_rule_and_view_filter() {
    let e = env().await;
    let closed = e
        .create(json!({"d:Card": {"title": "B", "state": "closed"}}))
        .await;
    let archived = e
        .create(json!({"d:Card": {"title": "C", "state": "archived"}}))
        .await;
    let none = e.create(json!({"d:Card": {"title": "D"}})).await;
    let v = e
        .admin
        .default_views(&[closed, archived, none], false, None)
        .await
        .unwrap();
    let icon = |i: usize| {
        v["objects"][i]["entries"][0]["icon"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(icon(0), "/v1/ui/modules/d/icons/card-closed.svg");
    assert_eq!(
        icon(1),
        "/v1/ui/modules/d/icons/card.svg",
        "a value without an entry in map"
    );
    assert_eq!(icon(2), "/v1/ui/modules/d/icons/card.svg", "no value");
    assert_eq!(
        views(&v["objects"][0]["entries"][0]),
        ["d:all", "d:titled"],
        "where state = 'open' does not hold"
    );
    // the order of the request is kept
    let ids: Vec<Value> = v["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].clone())
        .collect();
    assert_eq!(ids, vec![json!(closed), json!(archived), json!(none)]);
    // with the change of the state the icon and the view change along
    let mut o = Order::new();
    o.update(closed, json!({"d:Card": {"state": "open"}}));
    e.admin.order(&o).await.unwrap();
    let v = e.admin.default_views(&[closed], false, None).await.unwrap();
    assert_eq!(
        v["objects"][0]["entries"][0]["icon"],
        "/v1/ui/modules/d/icons/card-open.svg"
    );
    assert_eq!(
        views(&v["objects"][0]["entries"][0]),
        ["d:all", "d:open", "d:titled"]
    );
}

/// Types without a default view are left out; with `all` they show in the general view (no icon,
/// no description, no views, the name or the type with a short id). A readable object without
/// such a type has no entries but is not missing.
#[tokio::test]
async fn types_without_a_default_view_and_the_general_view() {
    let e = env().await;
    let both = e
        .create(json!({"d:Card": {"title": "E", "state": "open"}, "d:Secret": {"code": "s1"}}))
        .await;
    let plain = e.create(json!({"d:Plain": {"code": "p1"}})).await;
    let v = e
        .admin
        .default_views(&[both, plain], false, None)
        .await
        .unwrap();
    assert_eq!(types(&v["objects"][0]), ["d:Card"]);
    assert_eq!(
        v["objects"][1]["entries"],
        json!([]),
        "readable, but nothing to show: {v}"
    );
    assert_eq!(v["missing"], json!([]));
    let v = e
        .admin
        .default_views(&[both, plain], true, None)
        .await
        .unwrap();
    assert_eq!(
        types(&v["objects"][0]),
        ["d:Card", "d:Secret"],
        "weight 300 before 0"
    );
    let secret = &entries(&v["objects"][0])[1];
    assert_eq!(secret["general"], true);
    assert_eq!(secret["icon"], Value::Null);
    assert_eq!(secret["displayName"], "Secret s1");
    assert_eq!(secret["description"], "");
    assert_eq!(secret["views"], json!([]));
    assert!(
        secret.get("attributes").is_none(),
        "no attributes in the general view"
    );
    let p = &entries(&v["objects"][1])[0];
    assert_eq!(
        p["displayName"],
        format!("d:Plain {}", &plain.simple().to_string()[..8]),
        "no name message: type and short id"
    );
}

/// Rights: a type the caller may not read has no entry, also with `all`; objects of another
/// tenant's kind (not readable), deleted and unknown ones are missing alike; a view whose entry type
/// the caller may not read is left out.
#[tokio::test]
async fn rights_decide_entries_views_and_missing() {
    let e = env().await;
    let (_, reader) = e.user("d:reader").await;
    let both = e
        .create(json!({"d:Card": {"title": "F", "state": "open"}, "d:Secret": {"code": "s2"}}))
        .await;
    let secret = e.create(json!({"d:Secret": {"code": "s3"}})).await;
    let gone = e.create(json!({"d:Card": {"title": "G"}})).await;
    let mut o = Order::new();
    o.delete(gone);
    e.admin.order(&o).await.unwrap();
    let unknown = Uuid::new_v4();
    let v = reader
        .default_views(&[both, secret, gone, unknown], true, None)
        .await
        .unwrap();
    assert_eq!(v["objects"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(
        types(&v["objects"][0]),
        ["d:Card"],
        "the secret part is not named, not even with all"
    );
    assert_eq!(
        v["missing"],
        json!([secret, gone, unknown]),
        "unreadable, deleted and unknown look alike"
    );
    for id in [secret, gone, unknown] {
        let (status, _, body) = e.get(reader.token(), id, "?all=true", None).await;
        assert_eq!(
            (status, body["error_id"].as_str()),
            (404, Some("object.not_found")),
            "{body}"
        );
    }
    // a reader of sub-cards only: the sub-card shows, but no view over cards (their part is not readable)
    let (_, sub) = e.user("d:subcard-reader").await;
    let sc = e
        .create(json!({"d:SubCard": {"title": "H", "state": "open", "sub": "x"}}))
        .await;
    let v = sub.default_views(&[sc], false, None).await.unwrap();
    let entry = &entries(&v["objects"][0])[0];
    assert_eq!(entry["type"], "d:SubCard");
    assert_eq!(entry["views"], json!([]), "{v}");
    // the admin sees the sub-card in the views over cards
    let v = e.admin.default_views(&[sc], false, None).await.unwrap();
    assert_eq!(
        views(&entries(&v["objects"][0])[0]),
        ["d:all", "d:open", "d:titled"]
    );
    // too many ids
    let many: Vec<Uuid> = (0..201).map(|_| Uuid::new_v4()).collect();
    assert_eq!(
        e.admin
            .default_views(&many, false, None)
            .await
            .unwrap_err()
            .error_id(),
        Some("objects.too_many")
    );
}

/// A right on a supertype shows the supertype's entry, not the subtype the object carries; a
/// brought type whose part is not readable is not told.
#[tokio::test]
async fn a_readable_supertype_does_not_reveal_the_subtype() {
    let e = env().await;
    let (_, reader) = e.user("d:card-reader").await;
    let sc = e
        .create(json!({"d:SubCard": {"title": "S", "state": "open", "sub": "hidden"}}))
        .await;
    let v = reader.default_views(&[sc], true, None).await.unwrap();
    let es = entries(&v["objects"][0]);
    assert_eq!(types(&v["objects"][0]), ["d:Card"], "{v}");
    assert_eq!(es[0]["implied"], false);
    assert_eq!(es[0]["description"], "Card **S**\n\n- state: open");
    assert!(
        !v.to_string().contains("SubCard") && !v.to_string().contains("hidden"),
        "{v}"
    );
    let t = e
        .create(json!({"d:Ticket": {"title": "T", "due": "2026-12-01T10:00:00Z"}}))
        .await;
    let v = reader.default_views(&[t], true, None).await.unwrap();
    assert_eq!(
        types(&v["objects"][0]),
        ["d:Ticket"],
        "the stamp it brought is not named: {v}"
    );
    assert!(!v.to_string().contains("Stamp"));
}

/// A subtype without its own default view shows its supertype's (icon, description, views); a
/// brought type has an entry of its own.
#[tokio::test]
async fn inherited_and_brought_types() {
    let e = env().await;
    let sc = e
        .create(json!({"d:SubCard": {"title": "I", "state": "closed", "sub": "y"}}))
        .await;
    let v = e.admin.default_views(&[sc], false, None).await.unwrap();
    let entry = &entries(&v["objects"][0])[0];
    assert_eq!(
        types(&v["objects"][0]),
        ["d:SubCard"],
        "one entry per carried type, not per supertype"
    );
    assert_eq!(entry["icon"], "/v1/ui/modules/d/icons/card-closed.svg");
    assert_eq!(entry["iconWeight"], 300);
    assert_eq!(entry["description"], "Card **I**\n\n- state: closed");
    let t = e
        .create(json!({"d:Ticket": {"title": "J", "due": "2026-12-01T10:00:00Z"}}))
        .await;
    let v = e.admin.default_views(&[t], false, None).await.unwrap();
    assert_eq!(
        entries(&v["objects"][0])[1]["description"],
        "Ticket J at 10\\:00",
        "TIME gets the value unmasked, its output is masked"
    );
    let held = e
        .create(json!({"d:Ticket": {"title": "on_hold", "due": "2026-12-01T11:30:00Z"}}))
        .await;
    let w = e.admin.default_views(&[held], false, None).await.unwrap();
    assert_eq!(
        entries(&w["objects"][0])[1]["description"],
        "Paused at 11\\:30",
        "the selector sees the raw value"
    );
    assert_eq!(
        types(&v["objects"][0]),
        ["d:Stamp", "d:Ticket"],
        "weight 10 before 0"
    );
    let stamp = &entries(&v["objects"][0])[0];
    assert_eq!(stamp["implied"], true);
    assert_eq!(stamp["icon"], "/v1/ui/modules/d/icons/stamp.svg");
}

/// Types and views of a module that is not active do not exist: no entry, no view into it.
#[tokio::test]
async fn inactive_modules_have_no_entries_and_no_views() {
    let e = env().await;
    let r = reqwest::Client::new()
        .post(format!("{}/v1/modules/x/activate", e.base))
        .bearer_auth(&e.token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
    let id = e
        .create(json!({"d:Card": {"title": "K", "state": "open"}, "x:Flag": {"note": "n"}}))
        .await;
    let v = e.admin.default_views(&[id], false, None).await.unwrap();
    assert_eq!(types(&v["objects"][0]), ["d:Card", "x:Flag"]);
    assert_eq!(
        views(&entries(&v["objects"][0])[0]),
        ["d:all", "d:open", "d:titled", "x:cards"]
    );
    assert_eq!(views(&entries(&v["objects"][0])[1]), ["x:cards"]);
    let (c, conn) = tokio_postgres::connect(&db_url(), tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(conn);
    c.execute(
        "DELETE FROM module_active WHERE tenant_id=$1 AND name='x'",
        &[&e.tenant],
    )
    .await
    .unwrap();
    let v = e.admin.default_views(&[id], true, None).await.unwrap();
    assert_eq!(
        types(&v["objects"][0]),
        ["d:Card"],
        "not even in the general view: {v}"
    );
    assert_eq!(
        views(&entries(&v["objects"][0])[0]),
        ["d:all", "d:open", "d:titled"]
    );
    assert_eq!(
        e.admin
            .default_views(&[id], false, Some("x:cards"))
            .await
            .unwrap_err()
            .error_id(),
        Some("aspect.unknown")
    );
}

/// Values are text in the description: emphasis, links, node targets, code and HTML in a value
/// stay literal; the emphasis of the module's message stays mark-up. `displayDescription` of the
/// object stays plain text.
#[tokio::test]
async fn values_are_masked_in_the_description() {
    let e = env().await;
    let title = "**fett** [[x]] [x](/_id/1) `code` <script>alert(1)</script>\n# head";
    let id = e
        .create(json!({"d:Card": {"title": title, "state": "open"}}))
        .await;
    let v = e.admin.default_views(&[id], false, None).await.unwrap();
    let d = entries(&v["objects"][0])[0]["description"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        d,
        "Card **\\*\\*fett\\*\\* \\[\\[x\\]\\] \\[x\\]\\(\\/\\_id\\/1\\) \\`code\\` \\<script\\>alert\\(1\\)\\<\\/script\\> \\# head**\n\n- state: open"
    );
    let obj = e.admin.get_object(id, None).await.unwrap();
    assert_eq!(
        obj.types[0].display_description, "",
        "the plain description is untouched (none declared)"
    );
}

/// The language comes from Accept-Language with English as the fallback per message;
/// Content-Language names the language of the answer.
#[tokio::test]
async fn language_and_fallback() {
    let e = env().await;
    let id = e
        .create(json!({"d:Card": {"title": "L", "state": "open"}, "d:Tag": {"label": "blau"}}))
        .await;
    let (status, cl, v) = e.get(&e.token, id, "", Some("de-DE,de;q=0.9")).await;
    assert_eq!(status, 200);
    assert_eq!(cl.as_deref(), Some("de"));
    let es = entries(&v);
    assert_eq!(es[0]["displayName"], "Marke blau");
    assert_eq!(
        es[0]["description"], "Tag `blau`",
        "no German description: the English one"
    );
    assert_eq!(es[1]["description"], "Karte **L**");
    assert_eq!(es[1]["views"][0]["label"], "Alle Karten");
    assert_eq!(
        es[1]["views"][1]["label"], "d:open",
        "no German label: the aspect's name, as in the list of aspects"
    );
    let (_, cl, _) = e.get(&e.token, id, "", Some("fr")).await;
    assert_eq!(cl.as_deref(), Some("en"));
    // the batch route and the search name the language too
    let r = reqwest::Client::new()
        .post(format!("{}/v1/objects/default-views", e.base))
        .bearer_auth(&e.token)
        .header("accept-language", "de")
        .json(&json!({"ids": [id]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers().get("content-language").unwrap(), "de");
}

/// With a view as context its texts and its icon for a type apply, for that type only; the
/// view's description replaces the type's only with `aspect`.
#[tokio::test]
async fn a_view_as_context() {
    let e = env().await;
    let id = e
        .create(json!({"d:Card": {"title": "M", "state": "open"}, "d:Tag": {"label": "green"}}))
        .await;
    let v = e
        .admin
        .default_views(&[id], false, Some("d:all"))
        .await
        .unwrap();
    let es = entries(&v["objects"][0]);
    assert_eq!(
        es[1]["icon"], "/v1/ui/modules/d/icons/card-all.svg",
        "the view's icon replaces the rule's"
    );
    assert_eq!(es[1]["description"], "In all cards: *M*");
    assert_eq!(
        es[0]["icon"], "/v1/ui/modules/d/icons/tag.svg",
        "the other type keeps its own"
    );
    let v = e
        .admin
        .default_views(&[id], false, Some("d:open"))
        .await
        .unwrap();
    let es = entries(&v["objects"][0]);
    assert_eq!(
        es[1]["icon"], "/v1/ui/modules/d/icons/card-open.svg",
        "a view without an icon for the type"
    );
    assert_eq!(es[1]["description"], "Card **M**\n\n- state: open");
    // the test module's mailbox: a mail shows the mailbox icon there, its default elsewhere
    let mail = e.create(json!({"sample:Mail": {"receivedAt": "2026-12-01T10:00:00Z", "sender": "a@example.org", "subject": "Hi"}, "d:Tag": {"label": "m"}})).await;
    let v = e.admin.default_views(&[mail], false, None).await.unwrap();
    let es = entries(&v["objects"][0]);
    assert_eq!(types(&v["objects"][0]), ["d:Tag", "sample:Mail"]);
    assert_eq!(es[1]["icon"], "/v1/ui/modules/sample/icons/mail.svg");
    assert_eq!(
        es[1]["description"],
        "From **a\\@example\\.org**, received 2026\\-12\\-01T10\\:00\\:00\\+00\\:00"
    );
    assert_eq!(views(&es[1]), ["sample:mailbox", "sample:recipients"]);
    let (_, _, v) = e.get(&e.token, mail, "?aspect=sample:mailbox", None).await;
    let es = entries(&v);
    assert_eq!(es[1]["icon"], "/v1/ui/modules/sample/icons/mailbox.svg");
    assert_eq!(
        es[1]["description"], "In the mailbox since 10\\:00",
        "TIME() works in a description"
    );
    assert_eq!(es[0]["icon"], "/v1/ui/modules/d/icons/tag.svg");
    let (status, _, body) = e.get(&e.token, mail, "?aspect=d:nope", None).await;
    assert_eq!(
        (status, body["error_id"].as_str()),
        (404, Some("aspect.unknown"))
    );
}

/// The icons are served without a token from the catalog: the base's and the modules', as
/// images that run nothing; unknown files are 404.
#[tokio::test]
async fn icons_are_served() {
    let e = env().await;
    let http = reqwest::Client::new();
    for (path, want) in [
        ("base/icons/person.svg", None),
        ("sample/icons/mail.svg", None),
        ("d/icons/tag.svg", Some(SVG)),
    ] {
        let r = http
            .get(format!("{}/v1/ui/modules/{path}", e.base))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200, "{path}");
        assert_eq!(r.headers().get("content-type").unwrap(), "image/svg+xml");
        assert!(
            r.headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("default-src 'none'")
        );
        let body = r.text().await.unwrap();
        assert!(body.starts_with("<svg"), "{body}");
        if let Some(w) = want {
            assert_eq!(body, w);
        }
    }
    // a strong ETag: unchanged icons are not sent again
    let r = http
        .get(format!("{}/v1/ui/modules/d/icons/tag.svg", e.base))
        .send()
        .await
        .unwrap();
    let etag = r
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let r = http
        .get(format!("{}/v1/ui/modules/d/icons/tag.svg", e.base))
        .header("if-none-match", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 304);
    for path in [
        "d/icons/nope.svg",
        "d/icons/bad.svg",
        "base/icons/../d.html",
        "nope/icons/tag.svg",
    ] {
        let r = http
            .get(format!("{}/v1/ui/modules/{path}", e.base))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 404, "{path}");
    }
    // the base's own types show their icons
    let v = e
        .admin
        .default_views(&[e.admin_account], false, None)
        .await
        .unwrap();
    assert_eq!(
        types(&v["objects"][0]),
        ["base:Person", "base:PersonAccount"],
        "{v}"
    );
    assert_eq!(
        entries(&v["objects"][0])[0]["icon"],
        "/v1/ui/modules/base/icons/person.svg"
    );
    // a person without a first name: the emphasis stays mark-up
    let p = e
        .create(json!({"base:Person": {"lastName": "Müller"}}))
        .await;
    let v = e.admin.default_views(&[p], false, None).await.unwrap();
    assert_eq!(
        entries(&v["objects"][0])[0]["description"],
        "Person  **Müller**"
    );
    // an empty switch is off (?all=)
    let (status, _, _) = e.get(&e.token, p, "?all=&aspect=", None).await;
    assert_eq!(status, 200);
}

/// The search: hits carry their default views; rows of types without one count only with
/// `all=true`, also when the object has another type with a default view.
#[tokio::test]
async fn search_hits_carry_default_views() {
    let e = env().await;
    let card = e.create(json!({"d:Card": {"title": "Nightjar", "state": "open"}, "d:Secret": {"code": "quokka"}})).await;
    let plain = e.create(json!({"d:Plain": {"code": "quokka"}})).await;
    let q = |text: &str, all: bool| SearchQuery {
        q: text.into(),
        all,
        ..Default::default()
    };
    let page = e.admin.search(&q("nightjar", false)).await.unwrap();
    let hits = page.body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{}", page.body);
    assert_eq!(hits[0]["id"], json!(card));
    assert_eq!(
        hits[0]["defaultViews"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["d:Card"]
    );
    assert_eq!(
        hits[0]["defaultViews"][0]["views"][0]["href"],
        format!("#a=d:all&n=o:{card}")
    );
    // the word is only in types without a default view: found with all=true only
    let none = e.admin.search(&q("quokka", false)).await.unwrap();
    assert_eq!(none.body["hits"], json!([]), "{}", none.body);
    // naming only types without a default view: no hits, and a warning says why
    let named = e
        .admin
        .search(&SearchQuery {
            types: Some("d:Plain,d:Secret".into()),
            ..q("quokka", false)
        })
        .await
        .unwrap();
    assert_eq!(named.body["hits"], json!([]));
    assert!(
        named.body["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == "search.no_default_view"),
        "{}",
        named.body
    );
    let named = e
        .admin
        .search(&SearchQuery {
            types: Some("d:Card".into()),
            ..q("nightjar", false)
        })
        .await
        .unwrap();
    assert!(
        !named
            .body
            .get("warnings")
            .and_then(Value::as_array)
            .is_some_and(|w| w.iter().any(|w| w["id"] == "search.no_default_view")),
        "{}",
        named.body
    );
    let found = e.admin.search(&q("quokka", true)).await.unwrap();
    let mut got: Vec<Value> = found.body["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].clone())
        .collect();
    got.sort_by_key(|v| v.to_string());
    let mut want = vec![json!(card), json!(plain)];
    want.sort_by_key(|v| v.to_string());
    assert_eq!(got, want);
    let hit = found.body["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == json!(card))
        .unwrap();
    assert_eq!(
        hit["defaultViews"].as_array().unwrap().len(),
        2,
        "with all the general view too: {hit}"
    );
}

/// The number of queries does not grow with the number of objects; times are measured (targets:
/// 25 objects 20 ms, 200 objects 50 ms, one object 10 ms at p95; the default views of a search
/// page of 20 hits at most 20 ms more).
#[tokio::test]
async fn queries_do_not_grow_with_the_objects_and_times_are_measured() {
    let e = env().await;
    let mut ids = vec![];
    for chunk in 0..4 {
        let mut o = Order::new();
        for i in 0..50 {
            let state = ["open", "closed", "archived"][i % 3];
            o.create(&format!("c{i}"), None, json!({"d:Card": {"title": format!("card {chunk}-{i}"), "state": state}, "d:Tag": {"label": format!("t{i}")}}));
        }
        ids.extend(e.admin.order(&o).await.unwrap().created.into_values());
    }
    let ctx = e.store.ctx(e.tenant, e.admin_account).await.unwrap();
    let (r25, t25) =
        i3cm_store::read::count_trips(e.store.default_views(&ctx, &ids[..25], false, None, "en"))
            .await;
    let (r200, t200) =
        i3cm_store::read::count_trips(e.store.default_views(&ctx, &ids, false, None, "en")).await;
    let (r25, r200) = (r25.unwrap(), r200.unwrap());
    assert_eq!(r25.objects.len(), 25);
    assert_eq!(r200.objects.len(), 200);
    assert!(
        r200.objects
            .iter()
            .all(|o| o.entries.len() == 2 && o.entries[1].views.len() >= 2)
    );
    assert_eq!(t25, t200, "queries: {t25} for 25 objects, {t200} for 200");
    assert!(t200 <= 8, "{t200} queries");
    let (_, t1) =
        i3cm_store::read::count_trips(e.store.default_views(&ctx, &ids[..1], false, None, "en"))
            .await;
    println!("measure default_views queries: one {t1}, 25 {t25}, 200 {t200}");
    // times over HTTP (client to answer), p95 of 40 runs after 5 to warm up
    let p95 = |mut v: Vec<Duration>| {
        v.sort();
        v[((v.len() as f64 - 1.0) * 0.95).round() as usize].as_secs_f64() * 1e3
    };
    async fn runs<F: std::future::Future<Output = ()>>(f: impl Fn() -> F) -> Vec<Duration> {
        for _ in 0..5 {
            f().await;
        }
        let mut out = vec![];
        for _ in 0..40 {
            let t = Instant::now();
            f().await;
            out.push(t.elapsed());
        }
        out
    }
    let (a, all): (&Client, &[Uuid]) = (&e.admin, &ids);
    let m25 = p95(runs(move || async move {
        a.default_views(&all[..25], false, None).await.unwrap();
    })
    .await);
    let m200 = p95(runs(move || async move {
        a.default_views(all, false, None).await.unwrap();
    })
    .await);
    let one = ids[0];
    let m1 = p95(runs(move || async move {
        a.get_q_value(&format!("/objects/{one}/default-views"), &[])
            .await
            .unwrap();
    })
    .await);
    // the extra cost of the default views of a search page of 20 hits
    let (store, ctx) = (&e.store, &ctx);
    let page = &ids[..20];
    let m20 = p95(runs(move || async move {
        store
            .default_views(ctx, page, false, None, "en")
            .await
            .unwrap();
    })
    .await);
    println!(
        "measure default_views_25 p95 {m25:.1} ms (target 20), default_views_200 p95 {m200:.1} ms (target 50), default_view_one p95 {m1:.1} ms (target 10), search page of 20 hits +{m20:.1} ms (target 20)"
    );
}

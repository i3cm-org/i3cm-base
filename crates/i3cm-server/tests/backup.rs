//! Backup and restore: the right `backup` and its scope, the routes of a backup reader, the
//! rows of `changes`, and restores of what a reader fetched into another database.

use i3cm_client::{Client, Order};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use i3cm_store::restore::{Phase, RestoreOptions};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use uuid::Uuid;

static DB_URLS: OnceLock<(String, String)> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(PathBuf, PathBuf)>> = std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = std::process::Command::new(&pg_ctl).args(["stop", "-m", "immediate", "-D"]).arg(&data).output();
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// The database written to and the one restored into.
fn urls() -> (String, String) {
    DB_URLS
        .get_or_init(|| {
            std::thread::spawn(|| {
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(async {
                    let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                    let src = db.database("backup_src").await.unwrap();
                    let dst = db.database("backup_dst").await.unwrap();
                    let st = db.pg.settings();
                    *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                    unsafe { atexit(stop_pg) };
                    Box::leak(Box::new(db));
                    (src, dst)
                })
            })
            .join()
            .unwrap()
        })
        .clone()
}

const LONG: &str = "f:AnExtraordinarilyLongTypeNameThatGoesBeyondWhatTheDatabaseKeepsForNames";

/// The kernel catalog plus a module `f` with a file type.
fn model() -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    c.types.push(
        serde_json::from_value(json!({"name": "f:File", "ns": "f", "local": "File", "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false},
                           {"name": "amount", "vt": {"kind": "decimal", "precision": 28, "scale": 9}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": {"mediaType": null}, "textTypes": []}))
        .unwrap(),
    );
    // a type whose table name is longer than the database keeps: found as it was cut
    c.types.push(
        serde_json::from_value(json!({"name": LONG, "ns": "f", "local": &LONG[2..], "abstract": false, "extends": null,
            "attributes": [{"name": "note", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": {"mediaType": null}, "textTypes": []}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "f", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": [
            {"name": "f:writer", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["f:File", LONG], "room": "root"}]}
        ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

fn tmp(what: &str) -> PathBuf {
    std::env::temp_dir().join(format!("i3cm-backup-{what}-{}", Uuid::new_v4()))
}

/// A store with a file store on a database, served.
async fn served(url: &str) -> (Store, String) {
    let store = Store::connect(url, model(), 8).await.unwrap().with_files(&tmp("data")).unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    (store, format!("http://{addr}"))
}

struct Tenant {
    id: Uuid,
    name: String,
    admin: Client,
    admin_account: Uuid,
}

async fn tenant(store: &Store, base: &str) -> Tenant {
    let name = format!("t-{}", Uuid::new_v4());
    let init = store.init_tenant(&name, "admin").await.unwrap();
    Tenant { id: init.tenant, name, admin: Client::new(base, &init.token), admin_account: init.admin_account }
}

/// A drone with the profile `base:backupReader` and a scope over `tenants`: its id and token.
async fn reader(store: &Store, t: &Tenant, tenants: &[Uuid]) -> (Uuid, String) {
    let d = t.admin.post_value("/drones", &json!({"name": format!("shipper-{}", &Uuid::new_v4().simple().to_string()[..8]), "profiles": ["base:backupReader"]})).await.unwrap();
    let id: Uuid = serde_json::from_value(d["id"].clone()).unwrap();
    store.set_backup_scope(&t.name, id, Some((tenants.to_vec(), false)), "test").await.unwrap();
    (id, d["token"]["token"].as_str().unwrap().to_string())
}

/// Some history in a tenant: objects, versions, a deletion, links made and ended, contents in
/// two versions, a room and a move. Returns the file with contents.
async fn history(t: &Tenant) -> Uuid {
    let mut o = Order::new();
    o.create("r", None, json!({"base:Room": {"name": "archive"}}));
    o.create("f", None, json!({"f:File": {"title": "first", "amount": "1234567890.123456789"}}));
    o.create("g", None, json!({"base:Group": {"name": "team"}}));
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", "g");
    o.link("base:GroupMembership.member", "m", t.admin_account);
    o.create("x", None, json!({"f:File": {"title": "gone"}}));
    let mut long = serde_json::Map::new();
    long.insert(LONG.to_string(), json!({"note": "long"}));
    o.create("l", None, Value::Object(long));
    let r = t.admin.order(&o).await.unwrap();
    let (f, x, room) = (r.created["f"], r.created["x"], r.created["r"]);
    let mut o = Order::new();
    o.content(f, b"version one", "text/plain", Some("a.txt"));
    o.update(f, json!({"f:File": {"title": "second"}}));
    t.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.content(f, b"version two, longer", "text/plain", Some("a.txt"));
    o.delete(x);
    o.delete(r.created["m"]);
    t.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.move_to(f, room);
    t.admin.order(&o).await.unwrap();
    f
}

fn get(http: &reqwest::Client, url: &str, token: &str) -> reqwest::RequestBuilder {
    http.get(url).bearer_auth(token)
}

/// What a shipper does: `tenants.json`, the rows of every tenant in pages, the contents; a
/// second run goes on after the last transaction already in the directory.
async fn fetch(base: &str, token: &str, dir: &Path, page: i64) {
    let http = reqwest::Client::new();
    std::fs::create_dir_all(dir).unwrap();
    let tenants: Value = get(&http, &format!("{base}/v1/backup/tenants"), token).send().await.unwrap().json().await.unwrap();
    std::fs::write(dir.join("tenants.json"), serde_json::to_vec_pretty(&tenants).unwrap()).unwrap();
    if !dir.join("export.json").exists() {
        std::fs::write(dir.join("export.json"), json!({"exportId": Uuid::new_v4(), "createdAt": chrono::Utc::now().to_rfc3339()}).to_string()).unwrap();
    }
    for t in tenants["tenants"].as_array().unwrap() {
        let id = t["id"].as_str().unwrap();
        let cdir = dir.join("changes").join(id);
        std::fs::create_dir_all(&cdir).unwrap();
        let mut after = walk(&cdir)
            .iter()
            .flat_map(|f| std::fs::read_to_string(f).unwrap().lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["seq"].as_i64().unwrap()).collect::<Vec<_>>())
            .max()
            .unwrap_or(0);
        loop {
            let text = get(&http, &format!("{base}/v1/backup/tenants/{id}/changes?after={after}&maxRows={page}"), token).send().await.unwrap().text().await.unwrap();
            let lines: Vec<&str> = text.lines().collect();
            let end: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
            assert_eq!(end["end"], true, "{text}");
            let rows = &lines[..lines.len() - 1];
            if !rows.is_empty() {
                std::fs::write(cdir.join(format!("{:020}.ndjson", after + 1)), rows.join("\n") + "\n").unwrap();
            }
            for l in rows {
                let v: Value = serde_json::from_str(l).unwrap();
                if let Some(d) = v["download"].as_str() {
                    let sha = v["row"]["sha256"].as_str().unwrap();
                    let bytes = get(&http, &format!("{base}{d}"), token).send().await.unwrap().bytes().await.unwrap();
                    assert_eq!(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes)), sha);
                    let p = dir.join("blobs").join(&sha[0..2]).join(&sha[2..4]);
                    std::fs::create_dir_all(&p).unwrap();
                    std::fs::write(p.join(sha), &bytes).unwrap();
                }
            }
            after = end["seq"].as_i64().unwrap();
            if end["more"] != true {
                break;
            }
        }
    }
}

/// The rows of a tenant in every table of the backup and the derived ones, without the tenant
/// id: transactions up to `last` only (the module sync after a restore adds one).
async fn dump(store: &Store, tenant: Uuid, last: i64) -> BTreeMap<String, Vec<String>> {
    let c = store.client().await.unwrap();
    let tables: Vec<String> = c
        .query("SELECT table_name::text FROM information_schema.columns WHERE table_schema=current_schema() AND column_name='tenant_id' ORDER BY 1", &[])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .filter(|t: &String| i3cm_store::backup::spec_of(t).is_some() || ["room_anc", "txn_audit"].contains(&t.as_str()))
        .collect();
    let max_txn: i64 = c.query_one("SELECT coalesce(max(id), 0) FROM txn WHERE tenant_id=$1 AND seq <= $2", &[&tenant, &last]).await.unwrap().get(0);
    let mut out = BTreeMap::new();
    for t in tables {
        let (drop, cond) = match t.as_str() {
            "txn" => ("", format!("AND seq <= {last}")),
            "txn_audit" => ("", format!("AND txn <= {max_txn}")),
            "purge_log" => (" - 'id'", String::new()),
            // credentials as restored: a restore may revoke them (checked on their own)
            "token" | "invitation" => (" - 'last_used' - 'revoked_at' - 'txn'", format!("AND (txn <= {max_txn} OR txn IN (SELECT id FROM txn WHERE tenant_id=$1 AND function='restore'))")),
            // a restore ends the scopes: compared as they stood at `last`
            "backup_scope" => (" - 'valid_to'", format!("AND valid_from <= {max_txn}")),
            _ => ("", String::new()),
        };
        let mut rows: Vec<String> =
            c.query(&format!("SELECT ((to_jsonb(x) - 'tenant_id'){drop})::text FROM {t} x WHERE tenant_id=$1 {cond}"), &[&tenant]).await.unwrap().iter().map(|r| r.get(0)).collect();
        rows.sort();
        out.insert(t, rows);
    }
    out
}

fn assert_same(a: &BTreeMap<String, Vec<String>>, b: &BTreeMap<String, Vec<String>>) {
    for (t, rows) in a {
        assert_eq!(Some(rows), b.get(t), "table {t} differs");
    }
}

/// As `assert_same`, without tokens and invitations (a copy under a new name has its own).
fn assert_same_but_credentials(a: &BTreeMap<String, Vec<String>>, b: &BTreeMap<String, Vec<String>>) {
    for (t, rows) in a.iter().filter(|(t, _)| !["token", "invitation"].contains(&t.as_str())) {
        assert_eq!(Some(rows), b.get(t), "table {t} differs");
    }
}

/// The audit lines of a tenant with an action.
async fn audits(store: &Store, tenant: Uuid, action: &str) -> Vec<String> {
    let c = store.client().await.unwrap();
    c.query("SELECT target FROM txn_audit WHERE tenant_id=$1 AND action=$2", &[&tenant, &action]).await.unwrap().iter().map(|r| r.get(0)).collect()
}

async fn seq_of(store: &Store, tenant: Uuid) -> i64 {
    store.client().await.unwrap().query_one("SELECT seq FROM tenant_clock WHERE tenant_id=$1", &[&tenant]).await.unwrap().get(0)
}

fn opts(dir: &Path, tenants: &[&str], renames: &[(&str, &str)], until: Option<i64>, phase: Phase) -> RestoreOptions {
    RestoreOptions {
        from: dir.to_path_buf(),
        tenants: tenants.iter().map(|s| s.to_string()).collect(),
        renames: renames.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        until,
        phase,
        complete: false,
        export_id: None,
    }
}

/// The sha256 of bytes, as the rows name it.
fn sha(b: &[u8]) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b))
}

#[tokio::test]
async fn every_table_of_the_schema_is_listed() {
    let store = Store::connect(&urls().0, model(), 2).await.unwrap();
    let c = store.client().await.unwrap();
    let tables: Vec<String> =
        c.query("SELECT table_name::text FROM information_schema.tables WHERE table_schema=current_schema() AND table_type='BASE TABLE'", &[]).await.unwrap().iter().map(|r| r.get(0)).collect();
    let missing = i3cm_store::restore::unlisted(tables.iter().map(String::as_str));
    assert!(missing.is_empty(), "tables neither in the backup nor named as left out (crates/i3cm-store/src/backup.rs): {missing:?}");
}

#[tokio::test]
async fn the_routes_of_a_backup_reader() {
    let (store, base) = served(&urls().0).await;
    let t = tenant(&store, &base).await;
    let other = tenant(&store, &base).await;
    let f = history(&t).await;
    let (_drone, token) = reader(&store, &t, &[t.id]).await;
    let http = reqwest::Client::new();
    let highest = seq_of(&store, t.id).await;

    // the scope: only its tenants
    let list: Value = get(&http, &format!("{base}/v1/backup/tenants"), &token).send().await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = list["tenants"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec![t.id.to_string()]);
    assert_eq!(list["tenants"][0]["seq"], highest);
    let r = get(&http, &format!("{base}/v1/backup/tenants/{}/changes", other.id), &token).send().await.unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "backup.tenant_unknown");

    // the whole history at once, and in pages of one row: the same rows
    let all = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after=0&maxRows=100000", t.id), &token).send().await.unwrap();
    assert_eq!(all.headers()["content-type"], "application/x-ndjson");
    let all = all.text().await.unwrap();
    let lines: Vec<&str> = all.lines().collect();
    let end: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
    assert_eq!(end, json!({"end": true, "seq": highest, "more": false}));
    let mut paged = vec![];
    let mut after = 0;
    loop {
        let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={after}&maxRows=1", t.id), &token).send().await.unwrap().text().await.unwrap();
        let ls: Vec<String> = text.lines().map(String::from).collect();
        let end: Value = serde_json::from_str(ls.last().unwrap()).unwrap();
        // whole transactions: a page starts with a head
        assert!(ls.len() == 1 || ls[0].contains("\"txn\":{"), "{}", ls[0]);
        paged.extend(ls[..ls.len() - 1].iter().cloned());
        after = end["seq"].as_i64().unwrap();
        if end["more"] != true {
            break;
        }
    }
    assert_eq!(paged, lines[..lines.len() - 1].iter().map(|s| s.to_string()).collect::<Vec<_>>());

    // the rows: heads with seq 1.., camel case columns, content rows with a link without a hash
    let rows: Vec<Value> = lines[..lines.len() - 1].iter().map(|l| serde_json::from_str(l).unwrap()).collect();
    let heads: Vec<i64> = rows.iter().filter(|r| r.get("txn").is_some()).map(|r| r["seq"].as_i64().unwrap()).collect();
    assert_eq!(heads, (1..=highest).collect::<Vec<_>>());
    let file = rows.iter().find(|r| r["table"] == "t_f_file" && r["op"] == "opened" && r["row"]["objectId"] == f.to_string()).unwrap();
    assert!(file["row"]["validTo"].is_null());
    // numbers keep every digit in the line
    assert!(lines.iter().any(|l| l.contains("\"amount\": 1234567890.123456789")), "{all}");
    assert!(rows.iter().any(|r| r["table"] == "t_f_file" && r["op"] == "closed" && r["row"]["objectId"] == f.to_string()));
    assert!(rows.iter().any(|r| r["table"] == "object" && r["op"] == "object"));
    let contents: Vec<&Value> = rows.iter().filter(|r| r["table"] == "content" && r["op"] == "opened").collect();
    assert_eq!(contents.len(), 2);
    for c in &contents {
        let d = c["download"].as_str().unwrap();
        assert!(d.starts_with(&format!("/v1/objects/{f}/content?at=")) && d.ends_with(&format!("&tenant={}", t.id)), "{d}");
        assert!(!d.contains(c["row"]["sha256"].as_str().unwrap()));
    }
    // the first version of the content, through the ordinary route
    let first = get(&http, &format!("{base}{}", contents[0]["download"].as_str().unwrap()), &token).send().await.unwrap();
    assert_eq!(first.status(), 200);
    assert_eq!(&first.bytes().await.unwrap()[..], b"version one");

    // after = the highest seq: only the end line; beyond or no number: refused
    let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={highest}", t.id), &token).send().await.unwrap().text().await.unwrap();
    assert_eq!(text.trim(), json!({"end": true, "seq": highest, "more": false}).to_string());
    for (q, id) in [
        (format!("after={}", highest + 1), "backup.after_invalid"),
        ("after=x".into(), "backup.after_invalid"),
        ("maxRows=0".into(), "backup.max_rows_invalid"),
        ("maxRows=100001".into(), "backup.max_rows_invalid"),
    ] {
        let r = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?{q}", t.id), &token).send().await.unwrap();
        assert_eq!(r.status(), 400, "{q}");
        assert_eq!(r.json::<Value>().await.unwrap()["error_id"], id, "{q}");
    }
    // reading wrote nothing
    assert_eq!(seq_of(&store, t.id).await, highest);

    // others: refused with 403; the content of another tenant is not found for them
    let r = get(&http, &format!("{base}/v1/backup/tenants"), t.admin.token()).send().await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "backup.right_required");
    let r = get(&http, &format!("{base}/v1/objects/{f}/content?tenant={}", t.id), other.admin.token()).send().await.unwrap();
    assert_eq!(r.status(), 404);
    // the right gives nothing elsewhere
    let r = get(&http, &format!("{base}/v1/objects/{f}"), &token).send().await.unwrap();
    assert_eq!(r.status(), 404);

    // the profile only for drones, and only with tokens that expire within 90 days
    let r = t.admin.assign("base:backupReader", t.admin_account).await.unwrap_err();
    assert_eq!(r.error_id(), Some("grant.reserved"));
    let d = t.admin.post_value("/drones", &json!({"name": "other-drone", "profiles": [], "ttl": 365})).await.unwrap();
    let id: Uuid = serde_json::from_value(d["id"].clone()).unwrap();
    assert_eq!(t.admin.assign("base:backupReader", id).await.unwrap_err().error_id(), Some("token.ttl_required"));

    // a scope over a tenant the instance does not have: refused
    let e = store.set_backup_scope(&t.name, _drone, Some((vec![Uuid::new_v4()], false)), "test").await.unwrap_err();
    assert_eq!(e.error_id, "backup.tenant_unknown");
    // ended scope: the tenant is unknown at the next request
    store.set_backup_scope(&t.name, _drone, None, "test").await.unwrap();
    let r = get(&http, &format!("{base}/v1/backup/tenants/{}/changes", t.id), &token).send().await.unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn too_many_downloads_are_refused() {
    // the limit is per account and process; the test holds bodies open and asks for one more
    let (store, base) = served(&urls().0).await;
    let t = tenant(&store, &base).await;
    let f = history(&t).await;
    // larger than the buffers of the connection: the server holds each body until it is read
    let ticket = t.admin.upload(&vec![7u8; 32 << 20]).await.unwrap();
    let mut o = Order::new();
    o.content_ticket(f, &ticket, "application/octet-stream", None);
    t.admin.order(&o).await.unwrap();
    let (_d, token) = reader(&store, &t, &[t.id]).await;
    let http = reqwest::Client::new();
    let limit = i3cm_api::backup::downloads_limit().unwrap() as usize;
    let mut held = vec![];
    for _ in 0..limit {
        let r = get(&http, &format!("{base}/v1/objects/{f}/content?tenant={}", t.id), &token).send().await.unwrap();
        assert_eq!(r.status(), 200);
        held.push(r);
    }
    let r = get(&http, &format!("{base}/v1/objects/{f}/content?tenant={}", t.id), &token).send().await.unwrap();
    assert_eq!(r.status(), 429);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "backup.too_many");
    for r in held {
        r.bytes().await.unwrap();
    }
    // given back with the bodies
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let r = get(&http, &format!("{base}/v1/objects/{f}/content?tenant={}", t.id), &token).send().await.unwrap();
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn restore_round_trip() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let u = tenant(&src, &base).await;
    let v = tenant(&src, &base).await;
    let w = tenant(&src, &base).await;
    let f = history(&t).await;
    history(&u).await;
    let (_d, token) = reader(&src, &t, &[t.id, u.id, v.id, w.id]).await;
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 7).await;
    let last = seq_of(&src, t.id).await;
    let want = dump(&src, t.id, last).await;

    let (dst, dbase) = served(&urls().1).await;
    // --until names one tenant
    let e = dst.restore(&opts(&dir, &[], &[], Some(3), Phase::Rows)).await.unwrap_err();
    assert_eq!(e.error_id, "restore.until_invalid");
    // two of three tenants, by name and by id, both phases at once
    let r = dst.restore(&opts(&dir, &[&t.name, &u.id.to_string()], &[], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(r["tenants"].as_array().unwrap().len(), 2);
    assert!(dst.tenant_by_name(&v.name).await.is_err());
    assert_same(&want, &dump(&dst, t.id, last).await);
    assert_same(&dump(&src, u.id, seq_of(&src, u.id).await).await, &dump(&dst, u.id, seq_of(&src, u.id).await).await);
    // a new life, the same last transaction
    let life = |list: Vec<Value>, id: Uuid| list.into_iter().find(|x| x["id"] == id.to_string()).unwrap();
    let (a, b) = (life(src.backup_tenants().await.unwrap(), t.id), life(dst.backup_tenants().await.unwrap(), t.id));
    assert_ne!(a["lifeId"], b["lifeId"]);
    assert!(a["lastSeqAt"].is_string());
    // tokens come back: the administrator's token of the source works here; the backup
    // reader's token is revoked and its scope ended
    let rt = r["tenants"].as_array().unwrap().iter().find(|x| x["id"] == t.id.to_string()).unwrap().clone();
    assert!(rt["tokens"]["restored"].as_i64().unwrap() >= 2, "{rt:#}");
    assert_eq!(rt["tokens"]["revoked"], 1, "{rt:#}");
    assert_eq!(rt["tokens"]["invitationsRevoked"], 0);
    assert_eq!(rt["scopesEnded"], 1);
    assert_eq!(audits(&dst, t.id, "restore.tokens_revoked").await.len(), 1);
    assert_eq!(audits(&dst, t.id, "restore.scopes_ended").await.len(), 1);
    assert_eq!(Client::new(&dbase, t.admin.token()).get_content(f).await.unwrap(), b"version two, longer");
    let http = reqwest::Client::new();
    assert_eq!(get(&http, &format!("{dbase}/v1/backup/tenants"), &token).send().await.unwrap().status(), 401);
    let open: i64 = dst.client().await.unwrap().query_one("SELECT count(*) FROM backup_scope WHERE tenant_id=$1 AND valid_to IS NULL", &[&t.id]).await.unwrap().get(0);
    assert_eq!(open, 0);
    // usable: a new token, the content, a new order
    let tok = dst.create_token_unchecked(t.id, t.admin_account, None).await.unwrap().token;
    let c = Client::new(&dbase, &tok);
    assert_eq!(c.get_content(f).await.unwrap(), b"version two, longer");
    let mut o = Order::new();
    o.update(f, json!({"f:File": {"title": "after the restore"}}));
    c.order(&o).await.unwrap();

    // the same tenant again: refused, nothing written; the same id without --as as well
    let again = dst.restore(&opts(&dir, &[&t.name], &[], None, Phase::All)).await.unwrap();
    assert_eq!(again["failed"], 1);
    assert_eq!(again["tenants"][0]["error"]["error_id"], "restore.tenant_exists");
    // a new name for an existing id: restored as a new tenant with the same rows
    let new_name = format!("copy-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[&t.id.to_string()], &[(&t.name, &new_name)], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let copy: Uuid = serde_json::from_value(r["tenants"][0]["as"]["id"].clone()).unwrap();
    assert_ne!(copy, t.id);
    assert_same_but_credentials(&want, &dump(&dst, copy, last).await);
    assert!(r["tenants"][0]["tokens"]["revoked"].as_i64().unwrap() >= 1, "{r:#}");
    assert_eq!(audits(&dst, copy, "restore.tokens_revoked").await.len(), 1);
    // the original's token still works
    assert_eq!(Client::new(&dbase, t.admin.token()).get_content(f).await.unwrap(), b"version two, longer");
    // --as onto a name that exists: refused
    let r = dst.restore(&opts(&dir, &[&v.name], &[(&v.name, &new_name)], None, Phase::All)).await.unwrap();
    assert_eq!(r["tenants"][0]["error"]["error_id"], "restore.tenant_exists");

    // a directory that ends before the backup did (its `seq` in tenants.json is higher than its
    // last transaction, or missing): every token and open invitation is revoked
    let mut list: Value = serde_json::from_slice(&std::fs::read(dir.join("tenants.json")).unwrap()).unwrap();
    for x in list["tenants"].as_array_mut().unwrap() {
        if x["id"] == v.id.to_string() {
            x.as_object_mut().unwrap().remove("seq");
        } else if x["id"] == w.id.to_string() {
            x["seq"] = json!(x["seq"].as_i64().unwrap() + 5);
        }
    }
    std::fs::write(dir.join("tenants.json"), serde_json::to_vec(&list).unwrap()).unwrap();
    let r = dst.restore(&opts(&dir, &[&v.name, &w.name], &[], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    for x in r["tenants"].as_array().unwrap() {
        assert!(x["tokens"]["revoked"].as_i64().unwrap() >= 1, "{x:#}");
        assert_eq!(x["tokens"]["reason"], "the directory ends before the backup");
    }
    for admin in [&v, &w] {
        assert_eq!(get(&http, &format!("{dbase}/v1/modules"), admin.admin.token()).send().await.unwrap().status(), 401);
    }

    // purged and restored under the same id: listed once, as a living tenant, its entries of
    // `purge_log` not doubled
    dst.purge_tenant(&t.name, Some(&t.name), "test").await.unwrap();
    assert!(dst.backup_tenants().await.unwrap().iter().any(|x| x["id"] == t.id.to_string() && x["purged"] == true));
    let r = dst.restore(&opts(&dir, &[&t.name], &[], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let list: Vec<Value> = dst.backup_tenants().await.unwrap().into_iter().filter(|x| x["id"] == t.id.to_string()).collect();
    assert_eq!(list.len(), 1, "{list:?}");
    assert!(list[0].get("purged").is_none());
    let tid = t.id;
    let entries = move |s: Store| async move {
        let n: i64 = s.client().await.unwrap().query_one("SELECT count(*) FROM purge_log WHERE tenant_id=$1 AND kind <> 'tenant'", &[&tid]).await.unwrap().get(0);
        n
    };
    assert_eq!(entries(dst.clone()).await, entries(src.clone()).await);
}

#[tokio::test]
async fn restore_until_purges_and_phases() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let f = history(&t).await;
    let middle = seq_of(&src, t.id).await;
    let mut o = Order::new();
    o.create("p", None, json!({"f:File": {"title": "purged later"}}));
    let p = t.admin.order(&o).await.unwrap().created["p"];
    let mut o = Order::new();
    o.update(f, json!({"f:File": {"title": "third"}}));
    t.admin.order(&o).await.unwrap();
    let (_d, token) = reader(&src, &t, &[t.id]).await;
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 1000).await;
    let before_purge = seq_of(&src, t.id).await;
    // the purge removes the rows at the source; the directory keeps them, and learns of the purge
    src.purge_object(&t.name, p, Some(&t.name), "test").await.unwrap();
    fetch(&base, &token, &dir, 1000).await;
    let (dst, dbase) = served(&urls().1).await;

    // up to before the purge: the object is there, the purge is listed
    let name = format!("until-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, &name)], Some(before_purge), Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(r["tenants"][0]["purges"]["later"].as_array().unwrap().len(), 1);
    let id: Uuid = serde_json::from_value(r["tenants"][0]["as"]["id"].clone()).unwrap();
    let c = dst.client().await.unwrap();
    assert!(c.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&id, &p]).await.unwrap().is_some());
    // up to the middle: the later version and object are not there
    let name2 = format!("middle-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, &name2)], Some(middle), Phase::All)).await.unwrap();
    let id2: Uuid = serde_json::from_value(r["tenants"][0]["as"]["id"].clone()).unwrap();
    assert!(c.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&id2, &p]).await.unwrap().is_none());
    let title: String = c.query_one("SELECT title FROM t_f_file WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&id2, &f]).await.unwrap().get(0);
    assert_eq!(title, "second");
    let txns: i64 = c.query_one("SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq <= $2", &[&id2, &middle]).await.unwrap().get(0);
    assert_eq!(txns, middle);
    // the module sync after the restore writes on (the profiles, which are not in the backup)
    assert!(seq_of(&dst, id2).await > middle);

    // everything: the purge applied; rows first, then contents
    let r = dst.restore(&opts(&dir, &[&t.name], &[], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(r["tenants"][0]["purges"]["applied"].as_array().unwrap().len(), 1);
    assert!(c.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&t.id, &p]).await.unwrap().is_none());
    let tok = dst.create_token_unchecked(t.id, t.admin_account, None).await.unwrap().token;
    let http = reqwest::Client::new();
    let r = get(&http, &format!("{dbase}/v1/objects/{f}/content"), &tok).send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert!(r.headers().contains_key("retry-after"));
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "content.not_restored");
    let pending = dst.backup_tenants().await.unwrap();
    assert!(pending.iter().any(|x| x["id"] == t.id.to_string() && x["contentsPending"] == true));
    // the tenant works meanwhile
    let mut o = Order::new();
    o.update(f, json!({"f:File": {"title": "while contents load"}}));
    Client::new(&dbase, &tok).order(&o).await.unwrap();
    // contents without naming the tenant: found by the export; the tenant still waits after a
    // plain run, which can be repeated while the directory fills
    let r = dst.restore(&opts(&dir, &[], &[], None, Phase::Contents)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(r["tenants"].as_array().unwrap().len(), 1, "{r:#}");
    assert_eq!(r["tenants"][0]["contents"]["loaded"], 2);
    assert!(dst.backup_tenants().await.unwrap().iter().any(|x| x["id"] == t.id.to_string() && x["contentsPending"] == true));
    let r = dst.restore(&opts(&dir, &[], &[], None, Phase::Contents)).await.unwrap();
    assert_eq!(r["tenants"][0]["contents"]["present"], 2);
    assert_eq!(Client::new(&dbase, &tok).get_content(f).await.unwrap(), b"version two, longer");
    // the complete run ends the wait
    let r = dst.restore(&RestoreOptions { complete: true, ..opts(&dir, &[], &[], None, Phase::Contents) }).await.unwrap();
    assert_eq!(r["tenants"][0]["contents"]["complete"], true, "{r:#}");
    assert!(!dst.backup_tenants().await.unwrap().iter().any(|x| x["id"] == t.id.to_string() && x.get("contentsPending").is_some()));
    // nothing waits any more: refused, also without --tenant
    let e = dst.restore(&opts(&dir, &[], &[], None, Phase::Contents)).await.unwrap_err();
    assert_eq!(e.error_id, "restore.not_pending");
    // options of another phase: refused
    for o in [
        RestoreOptions { complete: true, ..opts(&dir, &[], &[], None, Phase::Rows) },
        RestoreOptions { export_id: Some(Uuid::new_v4()), ..opts(&dir, &[], &[], None, Phase::All) },
        opts(&dir, &[], &[], Some(2), Phase::Contents),
        opts(&dir, &[&t.name], &[(&t.name, "a"), (&t.id.to_string(), "b")], None, Phase::Rows),
    ] {
        assert_eq!(dst.restore(&o).await.unwrap_err().error_id, "restore.option_invalid");
    }

    // blobs that do not match their hash: reported, the tenant restored, the contents lost
    let bad = tmp("bad");
    fetch(&base, &token, &bad, 1000).await;
    for e in walk(&bad.join("blobs")) {
        std::fs::write(&e, b"tampered").unwrap();
    }
    let name3 = format!("bad-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&bad, &[&t.name], &[(&t.name, &name3)], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(r["tenants"][0]["contents"]["missing"], 2);
    assert_eq!(r["tenants"][0]["lost"], 2);
    assert_eq!(r["lost"], 2);
    assert_eq!(r["tenants"][0]["contents"]["problems"][0]["problem"], "size");
    let id3 = dst.tenant_by_name(&name3).await.unwrap();
    let audit: i64 = c.query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action='restore.contents_missing'", &[&id3]).await.unwrap().get(0);
    assert_eq!(audit, 1);
    for a in audits(&dst, id3, "restore.contents_missing").await {
        assert!(!a.contains(&sha(b"version one")) && a.contains(&f.to_string()), "no hashes in the audit: {a}");
    }
    let tok3 = dst.create_token_unchecked(id3, t.admin_account, None).await.unwrap().token;
    let r = get(&http, &format!("{dbase}/v1/objects/{f}/content"), &tok3).send().await.unwrap();
    assert_eq!(r.status(), 404);
    let body = r.json::<Value>().await.unwrap();
    assert_eq!(body["error_id"], "content.lost");
    assert!(body["params"]["sha256"].is_null(), "no hash in the answer");
    // without export.json: refused
    std::fs::remove_file(bad.join("export.json")).unwrap();
    let e = dst.restore(&opts(&bad, &[&t.name], &[(&t.name, "other")], None, Phase::All)).await.unwrap_err();
    assert_eq!(e.error_id, "restore.export_missing");
}

#[tokio::test]
async fn contents_follow_the_export() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let f = history(&t).await;
    let (_d, token) = reader(&src, &t, &[t.id]).await;
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 1000).await;
    let (dst, dbase) = served(&urls().1).await;
    // the original is there, complete; then a copy, rows only
    let r = dst.restore(&opts(&dir, &[], &[], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let new = format!("new-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[], &[(&t.name, &new)], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let copy = dst.tenant_by_name(&new).await.unwrap();
    // the first version's content is not in the directory
    let first = sha(b"version one");
    std::fs::remove_file(dir.join("blobs").join(&first[0..2]).join(&first[2..4]).join(&first)).unwrap();
    // contents without arguments: only the copy
    let r = dst.restore(&opts(&dir, &[], &[], None, Phase::Contents)).await.unwrap();
    let list = r["tenants"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{r:#}");
    assert_eq!(list[0]["tenant"], new);
    assert_eq!(list[0]["contents"]["loaded"], 1);
    assert_eq!(list[0]["contents"]["missing"], 1);
    assert!(dst.backup_tenants().await.unwrap().iter().any(|x| x["id"] == copy.to_string() && x["contentsPending"] == true));
    let tok = dst.create_token_unchecked(copy, t.admin_account, None).await.unwrap().token;
    assert_eq!(Client::new(&dbase, &tok).get_content(f).await.unwrap(), b"version two, longer");
    let c = dst.client().await.unwrap();
    let at: i64 = c.query_one("SELECT valid_from FROM content WHERE tenant_id=$1 AND object_id=$2 AND sha256=$3", &[&copy, &f, &first]).await.unwrap().get(0);
    let http = reqwest::Client::new();
    let r = get(&http, &format!("{dbase}/v1/objects/{f}/content?at={at}"), &tok).send().await.unwrap();
    assert_eq!(r.status(), 503, "still waiting");
    // naming a tenant that does not wait: refused
    let e = dst.restore(&opts(&dir, &[], &[(&t.name, "somebody-else")], None, Phase::Contents)).await.unwrap_err();
    assert_eq!(e.error_id, "restore.not_pending");
    // the directory lost and fetched again: another export id, accepted with --export-id
    let export: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("export.json")).unwrap()).unwrap();
    let export_id: Uuid = serde_json::from_value(export["exportId"].clone()).unwrap();
    let again = tmp("again");
    fetch(&base, &token, &again, 1000).await;
    std::fs::remove_file(again.join("blobs").join(&first[0..2]).join(&first[2..4]).join(&first)).unwrap();
    let e = dst.restore(&opts(&again, &[], &[], None, Phase::Contents)).await.unwrap_err();
    assert_eq!(e.error_id, "restore.not_pending", "another export");
    // complete: the missing content is lost, written to the audit
    let r = dst.restore(&RestoreOptions { complete: true, export_id: Some(export_id), ..opts(&again, &[], &[], None, Phase::Contents) }).await.unwrap();
    assert_eq!(r["tenants"][0]["contents"]["missing"], 1, "{r:#}");
    assert_eq!(r["tenants"][0]["lost"], 1);
    assert_eq!(r["lost"], 1);
    let audit: i64 = c.query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action='restore.contents_missing'", &[&copy]).await.unwrap().get(0);
    assert_eq!(audit, 1);
    let r = get(&http, &format!("{dbase}/v1/objects/{f}/content?at={at}"), &tok).send().await.unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "content.lost");

    // a copy whose contents were all removed for good between the phases waits for nothing
    let gone = format!("gone-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[], &[(&t.name, &gone)], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let gid = dst.tenant_by_name(&gone).await.unwrap();
    dst.purge_object(&gone, f, Some(&gone), "test").await.unwrap();
    let r = dst.restore(&opts(&dir, &[], &[], None, Phase::Contents)).await.unwrap();
    assert_eq!(r["tenants"][0]["contents"]["complete"], true, "{r:#}");
    assert!(!dst.backup_tenants().await.unwrap().iter().any(|x| x["id"] == gid.to_string() && x.get("contentsPending").is_some()));
}

#[tokio::test]
async fn redactions_are_applied() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let f = history(&t).await;
    let (_d, token) = reader(&src, &t, &[t.id]).await;
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 1000).await;
    // a redaction as the next transaction: the title of every earlier version, and the content
    // replaced by the second one
    let last = seq_of(&src, t.id).await + 1;
    let second = sha(b"version two, longer");
    let lines = [
        json!({"seq": last, "txn": {"id": 1_000_000, "seq": last, "at": "2026-12-07T12:00:00Z", "account": null, "module": "base", "function": "redact", "tool": null, "audit": []}}),
        json!({"seq": last, "table": "purge_log", "op": "redacted", "row": {"at": "2026-12-07T12:00:00Z", "kind": "redact", "target": f, "who": "test", "txn": 1_000_000,
            "summary": {"values": {"t_f_file": {"title": "xxx"}, "content": {"sha256": second, "size": 19}}}}}),
    ];
    let text = lines.iter().map(|l| l.to_string() + "\n").collect::<String>();
    std::fs::write(dir.join("changes").join(t.id.to_string()).join(format!("{last:020}.ndjson")), text).unwrap();
    let first = sha(b"version one");
    std::fs::remove_file(dir.join("blobs").join(&first[0..2]).join(&first[2..4]).join(&first)).unwrap();
    let (dst, _) = served(&urls().1).await;
    let new = format!("red-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[], &[(&t.name, &new)], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(r["tenants"][0]["contents"]["missing"], 0, "only the replacement is needed: {r:#}");
    let id = dst.tenant_by_name(&new).await.unwrap();
    let c = dst.client().await.unwrap();
    let titles: Vec<Option<String>> = c.query("SELECT title FROM t_f_file WHERE tenant_id=$1 AND object_id=$2", &[&id, &f]).await.unwrap().iter().map(|r| r.get(0)).collect();
    assert!(titles.len() >= 2 && titles.iter().all(|t| t.as_deref() == Some("xxx")), "{titles:?}");
    let shas: Vec<String> = c.query("SELECT sha256 FROM content WHERE tenant_id=$1 AND object_id=$2", &[&id, &f]).await.unwrap().iter().map(|r| r.get(0)).collect();
    assert_eq!(shas, vec![second.clone(), second]);
    let logged: i64 = c.query_one("SELECT count(*) FROM purge_log WHERE tenant_id=$1 AND kind='redact'", &[&id]).await.unwrap().get(0);
    assert_eq!(logged, 1);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[tokio::test]
async fn a_large_transaction_streams_whole() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let (_d, token) = reader(&src, &t, &[t.id]).await;
    let before = seq_of(&src, t.id).await;
    // one transaction with several thousand rows
    let mut o = Order::new();
    for i in 0..1200 {
        o.create(&format!("f{i}"), None, json!({"f:File": {"title": format!("file {i}")}}));
    }
    t.admin.order(&o).await.unwrap();
    let big = seq_of(&src, t.id).await;
    let mut o = Order::new();
    o.create("after", None, json!({"f:File": {"title": "after"}}));
    t.admin.order(&o).await.unwrap();
    let http = reqwest::Client::new();
    // maxRows far below the size of the transaction: the transaction comes whole, then the end
    let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={before}&maxRows=5", t.id), &token).send().await.unwrap().text().await.unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let end = lines.last().unwrap();
    assert_eq!(end["seq"], big, "{end}");
    assert_eq!(end["more"], true);
    let rows = &lines[..lines.len() - 1];
    assert!(rows.len() > 5000, "{}", rows.len());
    assert!(rows.iter().all(|r| r["seq"] == big));
    assert_eq!(rows.iter().filter(|r| r["table"] == "object").count(), 1200);
    // the same rows as from an answer without a small limit, in the same order
    let all = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={before}&maxRows=100000", t.id), &token).send().await.unwrap().text().await.unwrap();
    let all: Vec<Value> = all.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(&all[..rows.len()], rows);
    assert_eq!(all.last().unwrap()["seq"], big + 1);
    // and they restore
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 3).await;
    let (dst, _dbase) = served(&urls().1).await;
    let r = dst.restore(&opts(&dir, &[&t.name], &[], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let last = seq_of(&src, t.id).await;
    assert_same(&dump(&src, t.id, last).await, &dump(&dst, t.id, last).await);
}

#[tokio::test]
async fn rows_without_their_transaction_are_stamped() {
    let (store, base) = served(&urls().0).await;
    let t = tenant(&store, &base).await;
    let before = seq_of(&store, t.id).await;
    let c = store.client().await.unwrap();
    // as written before rows named their transaction, or by an older process
    c.execute("UPDATE token SET txn=NULL WHERE tenant_id=$1", &[&t.id]).await.unwrap();
    c.execute("UPDATE module_version SET txn=NULL WHERE tenant_id=$1", &[&t.id]).await.unwrap();
    // (another test's start may stamp them first: the count is not checked)
    store.stamp_unnumbered().await.unwrap();
    let after = seq_of(&store, t.id).await;
    assert!(after > before);
    let open: i64 = c
        .query_one("SELECT (SELECT count(*) FROM token WHERE tenant_id=$1 AND txn IS NULL) + (SELECT count(*) FROM module_version WHERE tenant_id=$1 AND txn IS NULL)", &[&t.id])
        .await
        .unwrap()
        .get(0);
    assert_eq!(open, 0);
    // the stamped rows come with the next transaction of the tenant
    let (_d, token) = reader(&store, &t, &[t.id]).await;
    let http = reqwest::Client::new();
    let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={before}", t.id), &token).send().await.unwrap().text().await.unwrap();
    assert!(text.lines().any(|l| l.contains("\"table\":\"module_version\"") && l.contains(&format!("\"seq\":{after}"))), "{text}");
}

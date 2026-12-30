//! Backup and restore: the right `backup` and its scope, the routes of a backup reader, the
//! rows of `changes`, and restores of what a reader fetched into another database. Backup
//! readers are drone accounts of the operator tenant (one per database, made by the first test
//! that needs it).

use i3cm_client::{Client, Order};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use i3cm_store::redact::Redaction;
use i3cm_store::restore::{Phase, RestoreOptions};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use uuid::Uuid;

static DB_URLS: OnceLock<(String, String, String, String)> = OnceLock::new();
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

/// The database written to, the one restored into, one for the bridge (its own operator
/// tenant with a deployment), and one for a scope over all tenants (it writes a line into the
/// audit of every tenant of its database, which would change the history of other tests'
/// tenants while they read it).
fn urls() -> (String, String, String, String) {
    DB_URLS
        .get_or_init(|| {
            std::thread::spawn(|| {
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(async {
                    let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                    let src = db.database("backup_src").await.unwrap();
                    let dst = db.database("backup_dst").await.unwrap();
                    let bridge = db.database("backup_bridge").await.unwrap();
                    let scopes = db.database("backup_scopes").await.unwrap();
                    let st = db.pg.settings();
                    *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                    unsafe { atexit(stop_pg) };
                    Box::leak(Box::new(db));
                    (src, dst, bridge, scopes)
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
    // a unique value and a configuration, both free again once their object is deleted
    c.types.push(
        serde_json::from_value(json!({"name": "f:Card", "ns": "f", "local": "Card", "abstract": false, "extends": null,
            "attributes": [{"name": "number", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": true, "unique": true}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    c.types.push(
        serde_json::from_value(json!({"name": "f:Config", "ns": "f", "local": "Config", "abstract": false, "extends": "base:ModuleConfig",
            "attributes": [{"name": "greeting", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    // a note with two texts, for the redaction of texts
    c.types.push(
        serde_json::from_value(json!({"name": "f:Note", "ns": "f", "local": "Note", "abstract": false, "extends": null,
            "attributes": [], "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null,
            "textTypes": ["f:body", "f:extra"]}))
        .unwrap(),
    );
    for name in ["f:body", "f:extra"] {
        c.text_types.push(
            serde_json::from_value(json!({"name": name, "mediaType": "text/plain", "owner": "f:Note", "grep": true, "derived": false}))
                .unwrap(),
        );
    }
    // settings of a person: the first write makes the person's own room
    c.types.push(
        serde_json::from_value(json!({"name": "f:Settings", "ns": "f", "local": "Settings", "abstract": false, "extends": "base:PersonSettings",
            "attributes": [{"name": "theme", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap(),
    );
    // a module with a drone form, activated only in the operator tenant of the bridge's database
    c.modules.push(
        serde_json::from_value(json!({"name": "dronemod", "requires": [], "rooms": [], "profiles": [], "i18n": {}, "drones": {"format": 2, "drones": {"worker": {
            "image": "ghcr.io/i3cm-org/i3cm-drone", "size": "S", "egress": [{"host": "api.example.org", "port": 443}]
        }}}}))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "f", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": [
            {"name": "f:writer", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["f:File", LONG], "room": "root"}]},
            {"name": "f:sneaky", "rights": [{"sign": "+", "art": ["backup"], "types": [], "room": "root"}]},
            {"name": "f:wrapper", "includes": ["base:backupReader"], "rights": []}
        ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

fn tmp(what: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("backup-{what}-{}", Uuid::new_v4()))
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

/// The operator tenant of a database: its id, its administrator (who holds `base:operator`) and
/// the administrator's token.
#[derive(Clone)]
struct Ops {
    id: Uuid,
    admin: Uuid,
    token: String,
}

static OPS: tokio::sync::Mutex<BTreeMap<String, Ops>> = tokio::sync::Mutex::const_new(BTreeMap::new());

async fn ops(store: &Store) -> Ops {
    let db: String = store.client().await.unwrap().query_one("SELECT current_database()::text", &[]).await.unwrap().get(0);
    let mut all = OPS.lock().await;
    if let Some(o) = all.get(&db) {
        return o.clone();
    }
    let i = store.init_operator_tenant(&format!("ops-{db}"), "alice", None).await.unwrap();
    let o = Ops { id: i.tenant, admin: i.admin_account, token: i.token };
    all.insert(db, o.clone());
    o
}

/// A request with a bearer token: status and body (JSON, or the text as a string).
async fn call(base: &str, method: &str, path: &str, body: Option<Value>, token: &str) -> (u16, Value) {
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let mut r = reqwest::Client::new().request(m, format!("{base}{path}")).bearer_auth(token);
    if let Some(b) = body {
        r = r.json(&b);
    }
    let resp = r.send().await.unwrap();
    let st = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    (st, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn short() -> String {
    Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// A drone of the operator tenant with `profiles` (and `ttl` days for its token): id and token.
async fn ops_drone(store: &Store, base: &str, profiles: &[&str], ttl: Option<i64>) -> (Uuid, String) {
    let o = ops(store).await;
    let mut body = json!({"name": format!("shipper-{}", short()), "profiles": profiles});
    if let Some(t) = ttl {
        body["ttl"] = json!(t);
    }
    let d = Client::new(base, &o.token).post_value("/drones", &body).await.unwrap();
    (serde_json::from_value(d["id"].clone()).unwrap(), d["token"]["token"].as_str().unwrap().to_string())
}

/// Set the scope of a drone through the operator route.
async fn set_scope(store: &Store, base: &str, drone: Uuid, body: Value) -> (u16, Value) {
    let o = ops(store).await;
    call(base, "PUT", &format!("/v1/operator/backup-scopes/{drone}"), Some(body), &o.token).await
}

/// A backup reader (a drone of the operator tenant with `base:backupReader`) with a scope over
/// `tenants`: its id and token.
async fn reader(store: &Store, base: &str, tenants: &[Uuid]) -> (Uuid, String) {
    let (id, token) = ops_drone(store, base, &["base:backupReader"], None).await;
    let (st, v) = set_scope(store, base, id, json!({"tenants": tenants})).await;
    assert_eq!(st, 200, "{v}");
    (id, token)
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
        std::fs::write(
            dir.join("export.json"),
            json!({"exportId": Uuid::new_v4(), "createdAt": chrono::Utc::now().to_rfc3339()}).to_string(),
        )
        .unwrap();
    }
    for t in tenants["tenants"].as_array().unwrap() {
        let id = t["id"].as_str().unwrap();
        let cdir = dir.join("changes").join(id);
        std::fs::create_dir_all(&cdir).unwrap();
        let mut after = walk(&cdir)
            .iter()
            .flat_map(|f| {
                std::fs::read_to_string(f)
                    .unwrap()
                    .lines()
                    .map(|l| serde_json::from_str::<Value>(l).unwrap()["seq"].as_i64().unwrap())
                    .collect::<Vec<_>>()
            })
            .max()
            .unwrap_or(0);
        loop {
            let text = get(&http, &format!("{base}/v1/backup/tenants/{id}/changes?after={after}&maxRows={page}"), token)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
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
                    // a content row names its hash, a redaction the hash of its replacement
                    let sha = v["row"]["sha256"].as_str().or(v["row"]["summary"]["values"]["content"]["sha256"].as_str()).unwrap();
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
/// id, as they stood at the transaction `last` (the module sync and the revocations of a restore
/// add later ones).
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
    let max_txn: i64 =
        c.query_one("SELECT coalesce(max(id), 0) FROM txn WHERE tenant_id=$1 AND seq <= $2", &[&tenant, &last]).await.unwrap().get(0);
    let mut out = BTreeMap::new();
    for t in tables {
        let cols: Vec<String> = c
            .query("SELECT column_name::text FROM information_schema.columns WHERE table_schema=current_schema() AND table_name=$1", &[&t])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        let has = |n: &str| cols.iter().any(|c| c == n);
        let (drop, cond) = match t.as_str() {
            "txn" => ("", format!("AND seq <= {last}")),
            "txn_audit" | "object_change" => ("", format!("AND txn <= {max_txn}")),
            "purge_log" => (" - 'id'", String::new()),
            // derived from the transactions that touched the object
            "object" => (" - 'last_txn'", String::new()),
            _ if has("valid_from") => ("", format!("AND valid_from <= {max_txn}")),
            _ => ("", String::new()),
        };
        // a version closed after `last` was open then
        let open = if has("valid_to") {
            format!(" || CASE WHEN x.valid_to > {max_txn} THEN '{{\"valid_to\": null}}'::jsonb ELSE '{{}}'::jsonb END")
        } else {
            String::new()
        };
        let mut rows: Vec<String> = c
            .query(&format!("SELECT (((to_jsonb(x) - 'tenant_id'){drop}){open})::text FROM {t} x WHERE tenant_id=$1 {cond}"), &[&tenant])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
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

/// The type tables of tokens and invitations: a copy under a new name has other hashes there.
const CREDENTIALS: [&str; 2] = ["t_base_token", "t_base_invitation"];

/// As `assert_same`, without the hashes of tokens and invitations.
fn assert_same_but_credentials(a: &BTreeMap<String, Vec<String>>, b: &BTreeMap<String, Vec<String>>) {
    for t in CREDENTIALS {
        assert!(a.contains_key(t), "no table {t}");
    }
    for (t, rows) in a {
        if CREDENTIALS.contains(&t.as_str()) {
            let strip = |rows: &Vec<String>| {
                let mut v: Vec<Value> = rows.iter().map(|r| serde_json::from_str::<Value>(r).unwrap()).collect();
                v.iter_mut().for_each(|r| {
                    r.as_object_mut().unwrap().remove("hash");
                });
                let mut v: Vec<String> = v.iter().map(Value::to_string).collect();
                v.sort();
                v
            };
            assert_eq!(strip(rows), strip(b.get(t).unwrap()), "table {t} differs beyond the hashes");
        } else {
            assert_eq!(Some(rows), b.get(t), "table {t} differs");
        }
    }
}

/// The rows a tenant has in a derived table, sorted (columns `cols`).
async fn derived(store: &Store, tenant: Uuid, table: &str, cols: &str) -> Vec<String> {
    let c = store.client().await.unwrap();
    let mut v: Vec<String> = c
        .query(&format!("SELECT jsonb_build_array({cols})::text FROM {table} WHERE tenant_id=$1"), &[&tenant])
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::from_str::<Value>(r.get(0)).unwrap().to_string())
        .collect();
    v.sort();
    v
}

/// The audit lines of a tenant with an action.
async fn audits(store: &Store, tenant: Uuid, action: &str) -> Vec<String> {
    let c = store.client().await.unwrap();
    c.query("SELECT target FROM txn_audit WHERE tenant_id=$1 AND action=$2", &[&tenant, &action])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

async fn seq_of(store: &Store, tenant: Uuid) -> i64 {
    store.client().await.unwrap().query_one("SELECT seq FROM tenant_clock WHERE tenant_id=$1", &[&tenant]).await.unwrap().get(0)
}

/// The number in its tenant of a transaction (its id as an order answers it).
async fn seq_of_txn(store: &Store, tenant: Uuid, txn: i64) -> i64 {
    store.client().await.unwrap().query_one("SELECT seq FROM txn WHERE tenant_id=$1 AND id=$2", &[&tenant, &txn]).await.unwrap().get(0)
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
        revoke_credentials: false,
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
    let tables: Vec<String> = c
        .query(
            "SELECT table_name::text FROM information_schema.tables WHERE table_schema=current_schema() AND table_type='BASE TABLE'",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    let missing = i3cm_store::restore::unlisted(tables.iter().map(String::as_str));
    assert!(missing.is_empty(), "tables neither in the backup nor named as left out (crates/i3cm-store/src/backup.rs): {missing:?}");
}

#[tokio::test]
async fn the_routes_of_a_backup_reader() {
    let (store, base) = served(&urls().0).await;
    let t = tenant(&store, &base).await;
    let other = tenant(&store, &base).await;
    let f = history(&t).await;
    let (drone, token) = reader(&store, &base, &[t.id]).await;
    let http = reqwest::Client::new();
    // a transaction on behalf of a person, as an agent writes it
    let c = store.client().await.unwrap();
    let highest = seq_of(&store, t.id).await;
    c.execute("UPDATE txn SET on_behalf_of=$2 WHERE tenant_id=$1 AND seq=$3", &[&t.id, &t.admin_account, &highest]).await.unwrap();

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
        let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={after}&maxRows=1", t.id), &token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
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
    // every head names the person a transaction was made for, null for most
    for h in rows.iter().filter(|r| r.get("txn").is_some()) {
        let want = if h["seq"] == highest { json!(t.admin_account) } else { Value::Null };
        assert_eq!(h["txn"].get("onBehalfOf"), Some(&want), "{h}");
    }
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
    let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={highest}", t.id), &token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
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
    // the right gives nothing elsewhere: not the tenant's objects, not those of its own tenant
    let r = get(&http, &format!("{base}/v1/objects/{f}"), &token).send().await.unwrap();
    assert_eq!(r.status(), 404);
    let o = ops(&store).await;
    let r = get(&http, &format!("{base}/v1/objects/{}", o.admin), &token).send().await.unwrap();
    assert_eq!(r.status(), 404);

    // a scope over a tenant the instance does not have: refused
    let (st, v) = set_scope(&store, &base, drone, json!({"tenants": [Uuid::new_v4()]})).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("backup.tenant_unknown")), "{v}");
    // ended scope: the tenant is unknown at the next request
    let (st, v) = call(&base, "DELETE", &format!("/v1/operator/backup-scopes/{drone}"), None, &o.token).await;
    assert_eq!(st, 200, "{v}");
    let r = get(&http, &format!("{base}/v1/backup/tenants/{}/changes", t.id), &token).send().await.unwrap();
    assert_eq!(r.status(), 404);
    // nothing to end any more
    let (st, v) = call(&base, "DELETE", &format!("/v1/operator/backup-scopes/{drone}"), None, &o.token).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("backup.no_scope")), "{v}");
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
    let (_d, token) = reader(&store, &base, &[t.id]).await;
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
    // a hidden object and a person's own room (with base:self there): derived by the restore
    let mut o = Order::new();
    o.create("h", None, json!({"f:File": {"title": "spam"}}));
    let hidden = t.admin.order(&o).await.unwrap().created["h"];
    let mut o = Order::new();
    o.hide(hidden, Some("spam"));
    t.admin.order(&o).await.unwrap();
    // a protected room, and one protected and lifted again: derived by the restore as well
    let mut o = Order::new();
    o.create("p", None, json!({"base:Room": {"name": "protected"}}));
    o.create("q", None, json!({"base:Room": {"name": "lifted"}}));
    let made = t.admin.order(&o).await.unwrap().created;
    let (protected, lifted) = (made["p"], made["q"]);
    let mut o = Order::new();
    o.protect(protected).protect(lifted);
    t.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.unprotect(lifted);
    t.admin.order(&o).await.unwrap();
    let (st, sv) = call(&base, "PUT", "/v1/settings/f", Some(json!({"values": {"theme": "dark"}})), t.admin.token()).await;
    assert_eq!(st, 200, "{sv}");
    // an open save conflict of the administrator (in the same own room): restored as it was
    let ctx = src.ctx(t.id, t.admin_account).await.unwrap();
    let kept = src
        .keep_refused_save(
            &ctx,
            &i3cm_store::save_conflicts::SaveSource {
                source: "wopi",
                session: Uuid::new_v4(),
                original: f,
                version_at_open: Some(1),
                name: Some("first".into()),
                filename: Some("a.txt".into()),
                media_type: Some("text/plain".into()),
            },
            &i3cm_store::save_conflicts::Refusal {
                reason: i3cm_store::save_conflicts::Reason::Outdated,
                text: "outdated".into(),
                version_at_save: Some(2),
            },
            b"kept apart",
        )
        .await
        .unwrap();
    let i3cm_store::save_conflicts::Kept::Case(case) = kept else { panic!("{kept:?}") };
    let (_d, token) = reader(&src, &base, &[t.id, u.id, v.id, w.id]).await;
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
    // tokens come back as objects, with their index of hashes: the administrator's token of the
    // source works here; the tenant has no backup reader, nothing is revoked
    let rt = r["tenants"].as_array().unwrap().iter().find(|x| x["id"] == t.id.to_string()).unwrap().clone();
    assert!(rt["tokens"]["restored"].as_i64().unwrap() >= 1, "{rt:#}");
    assert_eq!(rt["tokens"]["revoked"], 0, "{rt:#}");
    assert_eq!(rt["tokens"]["invitationsRevoked"], 0);
    assert!(audits(&dst, t.id, "restore.tokens_revoked").await.is_empty());
    assert_eq!(
        derived(&src, t.id, "token_hash", "hash, kind, object_id, account").await,
        derived(&dst, t.id, "token_hash", "hash, kind, object_id, account").await
    );
    assert_eq!(Client::new(&dbase, t.admin.token()).get_content(f).await.unwrap(), b"version two, longer");
    assert_eq!(Client::new(&dbase, t.admin.token()).get_content(case).await.unwrap(), b"kept apart");
    let (st, open) = call(&dbase, "GET", "/v1/save-conflicts", None, t.admin.token()).await;
    assert_eq!(st, 200, "{open}");
    assert_eq!(open["cases"][0]["id"], json!(case), "{open}");
    assert_eq!(open["cases"][0]["reason"], "outdated", "{open}");
    // the derived tables: grants, own rooms, hidden objects (without the reason, which is not
    // in the backup)
    assert_eq!(
        derived(&src, t.id, "room_grant", "assignment_id, holder, room_id, profile, profile_rooms").await,
        derived(&dst, t.id, "room_grant", "assignment_id, holder, room_id, profile, profile_rooms").await
    );
    let own = derived(&src, t.id, "person_room", "account, room_id").await;
    assert_eq!(own.len(), 1);
    assert_eq!(own, derived(&dst, t.id, "person_room", "account, room_id").await);
    let hid = derived(&src, t.id, "object_hidden", "object_id, by_account, on_behalf_of").await;
    assert_eq!(hid, vec![json!([hidden, t.admin_account, null]).to_string()]);
    assert_eq!(hid, derived(&dst, t.id, "object_hidden", "object_id, by_account, on_behalf_of").await);
    let prot = derived(&src, t.id, "room_protect", "room_id, by_account, on_behalf_of").await;
    assert_eq!(prot, vec![json!([protected, t.admin_account, null]).to_string()]);
    assert_eq!(prot, derived(&dst, t.id, "room_protect", "room_id, by_account, on_behalf_of").await);
    let http = reqwest::Client::new();
    // the reader belongs to the operator tenant of the source
    assert_eq!(get(&http, &format!("{dbase}/v1/backup/tenants"), &token).send().await.unwrap().status(), 401);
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
    // its hashes are nobody's secret
    let hashes = derived(&dst, copy, "token_hash", "hash").await;
    assert_eq!(hashes.len(), derived(&src, t.id, "token_hash", "hash").await.len());
    assert!(hashes.iter().all(|h| h.starts_with("[\"restored:")), "{hashes:?}");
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
        let n: i64 = s
            .client()
            .await
            .unwrap()
            .query_one("SELECT count(*) FROM purge_log WHERE tenant_id=$1 AND kind <> 'tenant'", &[&tid])
            .await
            .unwrap()
            .get(0);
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
    let (_d, token) = reader(&src, &base, &[t.id]).await;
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
    let title: String = c
        .query_one("SELECT title FROM t_f_file WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&id2, &f])
        .await
        .unwrap()
        .get(0);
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
    let audit: i64 = c
        .query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action='restore.contents_missing'", &[&id3])
        .await
        .unwrap()
        .get(0);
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
    let (_d, token) = reader(&src, &base, &[t.id]).await;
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
    let at: i64 = c
        .query_one("SELECT valid_from FROM content WHERE tenant_id=$1 AND object_id=$2 AND sha256=$3", &[&copy, &f, &first])
        .await
        .unwrap()
        .get(0);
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
    let r = dst
        .restore(&RestoreOptions { complete: true, export_id: Some(export_id), ..opts(&again, &[], &[], None, Phase::Contents) })
        .await
        .unwrap();
    assert_eq!(r["tenants"][0]["contents"]["missing"], 1, "{r:#}");
    assert_eq!(r["tenants"][0]["lost"], 1);
    assert_eq!(r["lost"], 1);
    let audit: i64 = c
        .query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND action='restore.contents_missing'", &[&copy])
        .await
        .unwrap()
        .get(0);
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
    let (_d, token) = reader(&src, &base, &[t.id]).await;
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
    let titles: Vec<Option<String>> = c
        .query("SELECT title FROM t_f_file WHERE tenant_id=$1 AND object_id=$2", &[&id, &f])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(titles.len() >= 2 && titles.iter().all(|t| t.as_deref() == Some("xxx")), "{titles:?}");
    let shas: Vec<String> = c
        .query("SELECT sha256 FROM content WHERE tenant_id=$1 AND object_id=$2", &[&id, &f])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(shas, vec![second.clone(), second]);
    let logged: i64 = c.query_one("SELECT count(*) FROM purge_log WHERE tenant_id=$1 AND kind='redact'", &[&id]).await.unwrap().get(0);
    assert_eq!(logged, 1);
}

#[tokio::test]
async fn redacted_texts_stay_redacted() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    // a note whose texts have two versions, read by the backup before the redaction
    let w = format!("secret{}", Uuid::new_v4().simple());
    let mut o = Order::new();
    o.create("n", None, json!({"f:Note": {}}));
    o.text("n", "f:body", &format!("{w} body one"));
    o.text("n", "f:extra", &format!("{w} extra one"));
    let n = t.admin.order(&o).await.unwrap().created["n"];
    let mut o = Order::new();
    o.text(n, "f:body", &format!("{w} body two"));
    o.text(n, "f:extra", &format!("{w} extra two"));
    t.admin.order(&o).await.unwrap();
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 1000).await;
    // the redaction: one text replaced, the other ended; the next fetch reads only the redaction
    let r = Redaction::parse(&json!({"object": n, "reason": "r", "texts": {"f:body": "[removed]", "f:extra": null}})).unwrap();
    src.redact(t.id, &r, false, "test").await.unwrap();
    fetch(&base, &token, &dir, 1000).await;
    let cdir = dir.join("changes").join(t.id.to_string());
    let read: Vec<String> = walk(&cdir).iter().map(|f| std::fs::read_to_string(f).unwrap()).collect();
    assert!(read.iter().any(|x| x.contains(&w)), "the directory holds the texts as read before the redaction");
    assert!(read.iter().any(|x| x.contains("\"redacted\"")), "the directory holds the redaction");
    let (dst, _) = served(&urls().1).await;
    let new = format!("red-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[], &[(&t.name, &new)], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let id = dst.tenant_by_name(&new).await.unwrap();
    let c = dst.client().await.unwrap();
    let rows: Vec<(String, String)> = c
        .query("SELECT text_type, content FROM text_part WHERE tenant_id=$1 AND object_id=$2 ORDER BY text_type, valid_from", &[&id, &n])
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert_eq!(rows, vec![("f:body".to_string(), "[removed]".to_string()); 2], "{r:#}");
    assert_eq!(
        r["tenants"][0]["redactions"][0]["texts"],
        json!([{"text": "f:body", "versions": 2}, {"text": "f:extra", "versions": 2}]),
        "{r:#}"
    );
}

#[tokio::test]
async fn a_redacted_content_links_its_replacement() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let f = history(&t).await;
    let mut o = Order::new();
    o.create("g", None, json!({"f:File": {"title": "plain"}}));
    let g = t.admin.order(&o).await.unwrap().created["g"];
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 1000).await;
    let before = seq_of(&src, t.id).await;
    // the content of `f` replaced, only the title of `g`
    let ticket = t.admin.upload(b"[removed by court order]").await.unwrap();
    let r = Redaction::parse(&json!({"object": f, "reason": "r", "attributes": {"f:File.title": "xxx"},
        "content": {"ticket": ticket, "mediaType": "text/plain"}}))
    .unwrap();
    src.redact(t.id, &r, false, "test").await.unwrap();
    let r = Redaction::parse(&json!({"object": g, "reason": "r", "attributes": {"f:File.title": "xxx"}})).unwrap();
    src.redact(t.id, &r, false, "test").await.unwrap();

    let http = reqwest::Client::new();
    let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={before}", t.id), &token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let redacted: Vec<&Value> = rows.iter().filter(|r| r["op"] == "redacted").collect();
    assert_eq!(redacted.len(), 2, "{text}");
    let (rf, rg) = (redacted[0], redacted[1]);
    assert_eq!((rf["table"].as_str(), rf["row"]["kind"].as_str()), (Some("purge_log"), Some("redact")), "{rf}");
    assert_eq!(rf["row"]["target"], f.to_string());
    let replacement = sha(b"[removed by court order]");
    assert_eq!(rf["row"]["summary"]["values"]["content"]["sha256"], replacement, "{rf}");
    // the link has the form of a content row's and serves the replacement
    let d = rf["download"].as_str().unwrap();
    assert!(d.starts_with(&format!("/v1/objects/{f}/content?at=")) && d.ends_with(&format!("&tenant={}", t.id)), "{d}");
    let r = get(&http, &format!("{base}{d}"), &token).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(&r.bytes().await.unwrap()[..], b"[removed by court order]");
    // a redaction that leaves the content alone carries no link
    assert_eq!(rg["row"]["target"], g.to_string());
    assert!(rg.get("download").is_none(), "{rg}");
    // the links of the content rows read before serve the replacement too, never the old bytes
    let old: Vec<String> = walk(&dir.join("changes").join(t.id.to_string()))
        .iter()
        .flat_map(|p| std::fs::read_to_string(p).unwrap().lines().map(String::from).collect::<Vec<_>>())
        .filter_map(|l| serde_json::from_str::<Value>(&l).unwrap()["download"].as_str().map(String::from))
        .collect();
    assert_eq!(old.len(), 2);
    for d in &old {
        let r = get(&http, &format!("{base}{d}"), &token).send().await.unwrap();
        assert_eq!(&r.bytes().await.unwrap()[..], b"[removed by court order]", "{d}");
    }

    // a reader that follows every link has the replacement; the restore needs nothing else
    fetch(&base, &token, &dir, 1000).await;
    assert!(dir.join("blobs").join(&replacement[0..2]).join(&replacement[2..4]).join(&replacement).exists());
    for gone in [sha(b"version one"), sha(b"version two, longer")] {
        std::fs::remove_file(dir.join("blobs").join(&gone[0..2]).join(&gone[2..4]).join(&gone)).unwrap();
    }
    let (dst, _) = served(&urls().1).await;
    let new = format!("red-{}", Uuid::new_v4());
    let r = dst.restore(&opts(&dir, &[], &[(&t.name, &new)], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(r["tenants"][0]["contents"]["missing"], 0, "{r:#}");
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
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    // one transaction with several thousand rows, then a small one; other tests may write
    // transactions of their own into every tenant in between (an audit line for a scope that
    // takes in all tenants), so the transactions under test are named by their numbers
    let mut o = Order::new();
    for i in 0..1200 {
        o.create(&format!("f{i}"), None, json!({"f:File": {"title": format!("file {i}")}}));
    }
    let big = seq_of_txn(&src, t.id, t.admin.order(&o).await.unwrap().txn).await;
    let mut o = Order::new();
    o.create("after", None, json!({"f:File": {"title": "after"}}));
    let next = seq_of_txn(&src, t.id, t.admin.order(&o).await.unwrap().txn).await;
    let before = big - 1;
    let http = reqwest::Client::new();
    // maxRows far below the size of the transaction: the transaction comes whole, then the end
    let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={before}&maxRows=5", t.id), &token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let end = lines.last().unwrap();
    assert_eq!(end["seq"], big, "{end}");
    assert_eq!(end["more"], true);
    let rows = &lines[..lines.len() - 1];
    assert!(rows.len() > 5000, "{}", rows.len());
    assert!(rows.iter().all(|r| r["seq"] == big));
    assert_eq!(rows.iter().filter(|r| r["table"] == "object").count(), 1200);
    // the same rows as from an answer without a small limit, in the same order, which goes on
    // with the next transactions
    let all = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={before}&maxRows=100000", t.id), &token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let all: Vec<Value> = all.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(&all[..rows.len()], rows);
    assert!(all[rows.len()]["seq"].as_i64().unwrap() > big, "{}", all[rows.len()]);
    assert!(all.iter().any(|r| r["seq"] == next && r["table"] == "object"), "the small transaction follows");
    // and the answer reaches the end of the tenant's transactions
    let end = all.last().unwrap();
    assert!(end["end"] == true && end["more"] != true && end["seq"].as_i64().unwrap() >= next, "{end}");
    // and they restore, compared up to the last transaction the directory holds
    let dir = tmp("dir");
    fetch(&base, &token, &dir, 3).await;
    let last = walk(&dir.join("changes").join(t.id.to_string()))
        .iter()
        .flat_map(|f| {
            std::fs::read_to_string(f)
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap()["seq"].as_i64().unwrap())
                .collect::<Vec<_>>()
        })
        .max()
        .unwrap();
    assert!(last >= next, "{last} {next}");
    let (dst, _dbase) = served(&urls().1).await;
    let r = dst.restore(&opts(&dir, &[&t.name], &[], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_same(&dump(&src, t.id, last).await, &dump(&dst, t.id, last).await);
}

#[tokio::test]
async fn rows_without_their_transaction_are_stamped() {
    let (store, base) = served(&urls().0).await;
    let t = tenant(&store, &base).await;
    let before = seq_of(&store, t.id).await;
    let c = store.client().await.unwrap();
    // as written before rows named their transaction, or by an older process
    c.execute("UPDATE module_version SET txn=NULL WHERE tenant_id=$1", &[&t.id]).await.unwrap();
    // (another test's start may stamp them first: the count is not checked)
    store.stamp_unnumbered().await.unwrap();
    let after = seq_of(&store, t.id).await;
    assert!(after > before);
    let open: i64 = c.query_one("SELECT count(*) FROM module_version WHERE tenant_id=$1 AND txn IS NULL", &[&t.id]).await.unwrap().get(0);
    assert_eq!(open, 0);
    // the stamped rows come with the next transaction of the tenant
    let (_d, token) = reader(&store, &base, &[t.id]).await;
    let http = reqwest::Client::new();
    let text = get(&http, &format!("{base}/v1/backup/tenants/{}/changes?after={before}", t.id), &token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.lines().any(|l| l.contains("\"table\":\"module_version\"") && l.contains(&format!("\"seq\":{after}"))), "{text}");
}

/// `base:backupReader` is assigned only in the operator tenant, at its root, to a drone
/// account, by a holder of `base:operator`; `*` does not include `backup`, and the right counts
/// at no other route. Other profiles beside it are allowed.
#[tokio::test]
async fn the_right_backup_is_reserved() {
    let (store, base) = served(&urls().0).await;
    let o = ops(&store).await;
    let t = tenant(&store, &base).await;
    let reason = |v: &Value| (v["error_id"].as_str().map(String::from), v["params"]["reason"].as_str().map(String::from));
    // not in an ordinary tenant, also not when a drone is made there
    let d = t.admin.post_value("/drones", &json!({"name": format!("d-{}", short()), "profiles": []})).await.unwrap();
    let (st, v) =
        call(&base, "POST", "/v1/assignments", Some(json!({"profile": "base:backupReader", "carrier": d["id"]})), t.admin.token()).await;
    assert_eq!((st, reason(&v)), (404, (Some("grant.reserved".into()), Some("tenant".into()))), "{v}");
    let e = t.admin.post_value("/drones", &json!({"name": format!("d-{}", short()), "profiles": ["base:backupReader"]})).await.unwrap_err();
    assert_eq!(e.error_id(), Some("grant.reserved"));
    // not to a person
    let (st, v) = call(&base, "POST", "/v1/assignments", Some(json!({"profile": "base:backupReader", "carrier": o.admin})), &o.token).await;
    assert_eq!((st, reason(&v)), (404, (Some("grant.reserved".into()), Some("holder".into()))), "{v}");
    // not away from the root
    let oc = Client::new(&base, &o.token);
    let mut ord = Order::new();
    ord.create("r", None, json!({"base:Room": {"name": format!("room-{}", short())}}));
    let room = oc.order(&ord).await.unwrap().created["r"];
    let (drone, _) = ops_drone(&store, &base, &[], None).await;
    let (st, v) =
        call(&base, "POST", "/v1/assignments", Some(json!({"profile": "base:backupReader", "carrier": drone, "room": room})), &o.token)
            .await;
    assert_eq!((st, reason(&v)), (404, (Some("grant.reserved".into()), Some("root".into()))), "{v}");
    // not by an administrator of the operator tenant without base:operator (here a drone, which
    // grants nothing at all)
    let (_, admin_token) = ops_drone(&store, &base, &["base:admin"], None).await;
    let (st, v) =
        call(&base, "POST", "/v1/assignments", Some(json!({"profile": "base:backupReader", "carrier": drone})), &admin_token).await;
    assert_eq!(st, 404, "{v}");
    // the joker `*` gives no `backup`: neither the operator tenant's administrator nor the tenant's
    for tok in [o.token.as_str(), t.admin.token(), admin_token.as_str()] {
        let (st, v) = call(&base, "GET", "/v1/backup/tenants", None, tok).await;
        assert_eq!((st, v["error_id"].as_str()), (403, Some("backup.right_required")), "{v}");
    }
    // the art `backup` in a module's profile, or a profile that includes base:backupReader,
    // gives nothing
    let (_, sneaky) = ops_drone(&store, &base, &["f:sneaky"], None).await;
    let (_, wrapped) = ops_drone(&store, &base, &["f:wrapper"], None).await;
    for tok in [&sneaky, &wrapped] {
        let (st, v) = call(&base, "GET", "/v1/backup/tenants", None, tok).await;
        assert_eq!((st, v["error_id"].as_str()), (403, Some("backup.right_required")), "{v}");
    }
    // a reader with another profile beside it: both work, each where it counts
    let (id, token) = ops_drone(&store, &base, &["base:backupReader", "f:writer"], None).await;
    let (st, v) = set_scope(&store, &base, id, json!({"tenants": [t.id]})).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(&base, "GET", "/v1/backup/tenants", None, &token).await;
    assert_eq!(st, 200, "{v}");
    let mut ord = Order::new();
    ord.create("x", None, json!({"f:File": {"title": "by the reader"}}));
    let made = Client::new(&base, &token).order(&ord).await.unwrap().created["x"];
    // backup gives no read in its own tenant
    let (st, _) = call(&base, "GET", &format!("/v1/objects/{room}"), None, &token).await;
    assert_eq!(st, 404);
    let (st, _) = call(&base, "GET", &format!("/v1/objects/{made}"), None, &token).await;
    assert_eq!(st, 200);
    // the scope object is the kernel's: no order writes it
    let (st, v) = call(&base, "GET", &format!("/v1/operator/backup-scopes/{id}"), None, &o.token).await;
    assert_eq!(st, 200, "{v}");
    let mut ord = Order::new();
    ord.update(v["id"].as_str().unwrap(), json!({"base:BackupScope": {"allTenants": true}}));
    let e = oc.order(&ord).await.unwrap_err();
    assert_eq!(e.error_id(), Some("base.managed"), "{e:?}");
}

/// Tokens of a reader expire within 90 days; the scope is set through the operator routes with
/// audit lines on both sides; a running answer breaks off within the interval of its checks
/// once the scope is gone; `allTenants` takes in a new tenant.
#[tokio::test]
async fn scopes_tokens_and_running_answers() {
    // a database of its own: `allTenants` below reaches every tenant of the database
    let (store, base) = served(&urls().3).await;
    let o = ops(&store).await;
    let t = tenant(&store, &base).await;
    // tokens: 90 days at most, also for a drone that gets the profile later
    let (id, token) = reader(&store, &base, &[t.id]).await;
    let (st, v) = call(&base, "POST", "/v1/tokens", Some(json!({"account": id, "ttl": 365})), &o.token).await;
    assert_eq!((st, v["error_id"].as_str()), (409, Some("token.ttl_required")), "{v}");
    let (st, v) = call(&base, "POST", "/v1/tokens", Some(json!({"account": id, "ttl": 90})), &o.token).await;
    assert_eq!(st, 200, "{v}");
    let (long, _) = ops_drone(&store, &base, &[], Some(365)).await;
    let (st, v) = call(&base, "POST", "/v1/assignments", Some(json!({"profile": "base:backupReader", "carrier": long})), &o.token).await;
    assert_eq!((st, v["error_id"].as_str()), (409, Some("token.ttl_required")), "{v}");

    // the scope: shown, checked, audited in the operator tenant and in the tenant
    let (st, v) = call(&base, "GET", &format!("/v1/operator/backup-scopes/{id}"), None, &o.token).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["tenants"], json!([t.id]), "{v}");
    // the id in any spelling names the same scope
    let (st, v) = call(&base, "GET", &format!("/v1/operator/backup-scopes/{}", id.to_string().to_uppercase()), None, &o.token).await;
    assert_eq!((st, &v["tenants"]), (200, &json!([t.id])), "{v}");
    let (st, list) = call(&base, "GET", "/v1/operator/backup-scopes", None, &o.token).await;
    assert_eq!(st, 200, "{list}");
    assert!(list.as_array().unwrap().iter().any(|x| x["drone"] == json!(id)), "{list}");
    assert!(!audits(&store, o.id, "backup.scope_set").await.is_empty());
    let granted = audits(&store, t.id, "backup.scope_granted").await;
    assert!(granted.iter().any(|a| a.contains(&id.to_string())), "{granted:?}");
    for (body, want) in [
        (json!({"tenants": "x"}), "backup.bad_scope"),
        (json!({"tenants": [t.id], "allTenants": true}), "backup.bad_scope"),
        (json!({"tenants": [t.id], "other": 1}), "backup.bad_scope"),
    ] {
        let (st, v) = set_scope(&store, &base, id, body.clone()).await;
        assert_eq!((st, v["error_id"].as_str()), (400, Some(want)), "{body}: {v}");
    }
    let (st, v) = set_scope(&store, &base, o.admin, json!({"tenants": [t.id]})).await;
    assert_eq!((st, v["error_id"].as_str()), (400, Some("backup.not_a_drone")), "{v}");
    // only an operator sets it
    let (st, v) = call(&base, "PUT", &format!("/v1/operator/backup-scopes/{id}"), Some(json!({"allTenants": true})), t.admin.token()).await;
    assert!(st == 403 || st == 404 || st == 401, "{st} {v}");

    // a running download breaks off once the scope is gone
    i3cm_api::backup::RECHECK_SECS.store(1, std::sync::atomic::Ordering::Relaxed);
    let f = history(&t).await;
    let ticket = t.admin.upload(&vec![7u8; 48 << 20]).await.unwrap();
    let mut ord = Order::new();
    ord.content_ticket(f, &ticket, "application/octet-stream", None);
    t.admin.order(&ord).await.unwrap();
    let http = reqwest::Client::new();
    let mut r = get(&http, &format!("{base}/v1/objects/{f}/content?tenant={}", t.id), &token).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let mut got = r.chunk().await.unwrap().map_or(0, |c| c.len());
    let (st, v) = call(&base, "DELETE", &format!("/v1/operator/backup-scopes/{id}"), None, &o.token).await;
    assert_eq!(st, 200, "{v}");
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    let broke = loop {
        match r.chunk().await {
            Ok(Some(c)) => got += c.len(),
            Ok(None) => break false,
            Err(_) => break true,
        }
    };
    assert!(broke && got < 48 << 20, "the answer went on: {got} bytes");
    let ended = audits(&store, t.id, "backup.scope_ended").await;
    assert!(ended.iter().any(|a| a.contains(&id.to_string())), "{ended:?}");
    assert!(!audits(&store, o.id, "backup.scope_ended").await.is_empty());

    // allTenants: a new tenant is in the scope, with a line in its audit
    let (st, v) = set_scope(&store, &base, id, json!({"allTenants": true})).await;
    assert_eq!(st, 200, "{v}");
    let n = tenant(&store, &base).await;
    let (st, v) = call(&base, "GET", "/v1/backup/tenants", None, &token).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["tenants"].as_array().unwrap().iter().any(|x| x["id"] == json!(n.id)), "{v}");
    assert!(audits(&store, n.id, "backup.scope_granted").await.iter().any(|a| a.contains(&id.to_string())));
    let (st, _) = call(&base, "GET", &format!("/v1/backup/tenants/{}/changes", n.id), None, &token).await;
    assert_eq!(st, 200);
}

/// The operator tenant restored into an instance without one: an operator tenant again, its
/// backup readers' tokens revoked (they are set up anew).
#[tokio::test]
async fn restoring_the_operator_tenant_revokes_readers() {
    let (src, base) = served(&urls().0).await;
    let o = ops(&src).await;
    let (_d, token) = reader(&src, &base, &[o.id]).await;
    let dir = tmp("ops");
    fetch(&base, &token, &dir, 1000).await;
    let (dst, dbase) = served(&urls().1).await;
    let r = dst.restore(&opts(&dir, &[], &[], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let rt = &r["tenants"][0];
    assert_eq!(rt["operator"], true, "{rt:#}");
    assert!(rt["tokens"]["revoked"].as_i64().unwrap() >= 1, "{rt:#}");
    assert_eq!(rt["tokens"]["reason"], "backup readers set up anew");
    assert_eq!(audits(&dst, o.id, "restore.tokens_revoked").await.len(), 1);
    assert_eq!(call(&dbase, "GET", "/v1/backup/tenants", None, &token).await.0, 401);
    // the operator's own token works; the scopes came back as objects
    let (st, v) = call(&dbase, "GET", "/v1/operator/backup-scopes", None, &o.token).await;
    assert_eq!(st, 200, "{v}");
    assert!(!v.as_array().unwrap().is_empty());
}

/// A backup reader's token comes through the bridge like any drone's: a deployment of the
/// operator tenant, approved for a host; the token the controller gets reads backups and expires
/// within 90 days.
#[tokio::test]
async fn a_backup_reader_renews_through_the_bridge() {
    let (store, base) = served(&urls().2).await;
    let o = ops(&store).await;
    let (st, v) = call(&base, "POST", "/v1/operator/hosts", Some(json!({"name": "h1"})), &o.token).await;
    assert_eq!(st, 200, "{v}");
    let host = v["token"]["token"].as_str().unwrap().to_string();
    let (st, v) = call(&base, "POST", "/v1/modules/dronemod/activate", None, &o.token).await;
    assert_eq!(st, 200, "{v}");
    let (st, all) = call(&base, "GET", "/v1/operator/deployments", None, &o.token).await;
    assert_eq!(st, 200, "{all}");
    let dep = all.as_array().unwrap().iter().find(|d| d["tenant"] == json!(o.id)).cloned().expect("a deployment of the operator tenant");
    let drone: Uuid = serde_json::from_value(dep["drone"].clone()).unwrap();
    let (st, v) = call(&base, "POST", "/v1/assignments", Some(json!({"profile": "base:backupReader", "carrier": drone})), &o.token).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = set_scope(&store, &base, drone, json!({"tenants": [o.id]})).await;
    assert_eq!(st, 200, "{v}");
    let dep_id = dep["id"].as_str().unwrap();
    let (st, v) = call(&base, "PATCH", &format!("/v1/operator/deployments/{dep_id}"), Some(json!({"state": "approved"})), &o.token).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) =
        call(&base, "POST", &format!("/v1/operator/hosts/me/deployments/{dep_id}/token"), Some(json!({"reason": "start"})), &host).await;
    assert_eq!(st, 200, "{v}");
    let (st, a) = call(
        &base,
        "POST",
        &format!("/v1/operator/hosts/me/deployments/{dep_id}/token/ack"),
        Some(json!({"tokenId": v["tokenId"]})),
        &host,
    )
    .await;
    assert_eq!(st, 200, "{a}");
    let token = v["token"].as_str().unwrap();
    let (st, list) = call(&base, "GET", "/v1/backup/tenants", None, token).await;
    assert_eq!(st, 200, "{list}");
    assert_eq!(list["tenants"][0]["id"], json!(o.id));
    let c = store.client().await.unwrap();
    let exp: chrono::DateTime<chrono::Utc> =
        c.query_one("SELECT max(\"expiresAt\") FROM t_base_token WHERE tenant_id=$1 AND \"account\"=$2::text AND valid_to IS NULL AND \"revokedAt\" IS NULL", &[&o.id, &drone.to_string()]).await.unwrap().get(0);
    assert!(exp <= chrono::Utc::now() + chrono::Duration::days(90) + chrono::Duration::minutes(1), "{exp}");
}

/// Development mode is one way: a restore to a transaction before the switch keeps it on, with
/// its time, also from a `tenants.json` written before the switch (the switch's audit line in
/// the directory counts).
#[tokio::test]
async fn development_mode_survives_a_restore_to_before_the_switch() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    history(&t).await;
    let before = seq_of(&src, t.id).await;
    src.set_development_allowed(true);
    src.switch_to_development(i3cm_store::development::SwitchBy::Cli { user: "test" }, t.id, true, Some(&t.name)).await.unwrap();
    let since = |s: Store, id: Uuid| async move {
        let v: Option<chrono::DateTime<chrono::Utc>> =
            s.client().await.unwrap().query_one("SELECT development_since FROM tenant WHERE id=$1", &[&id]).await.unwrap().get(0);
        v
    };
    let want = since(src.clone(), t.id).await;
    assert!(want.is_some());
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("dev");
    fetch(&base, &token, &dir, 1000).await;
    let (dst, _) = served(&urls().1).await;
    let name = format!("dev-{}", short());
    let r = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, &name)], Some(before), Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let id = dst.tenant_by_name(&name).await.unwrap();
    assert!(dst.tenant_is_development(id).await.unwrap());
    assert_eq!(since(dst.clone(), id).await, want);
    // tenants.json from before the switch
    let mut list: Value = serde_json::from_slice(&std::fs::read(dir.join("tenants.json")).unwrap()).unwrap();
    for x in list["tenants"].as_array_mut().unwrap() {
        x["development"] = json!(false);
        x.as_object_mut().unwrap().remove("developmentSince");
    }
    std::fs::write(dir.join("tenants.json"), serde_json::to_vec(&list).unwrap()).unwrap();
    let name2 = format!("dev-{}", short());
    let r = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, &name2)], Some(before), Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let id2 = dst.tenant_by_name(&name2).await.unwrap();
    assert!(dst.tenant_is_development(id2).await.unwrap());
    assert!(since(dst.clone(), id2).await.is_some());
}

/// A directory that was changed: a content row whose hash names a path, or a root room that is
/// no room of the tenant, is refused before anything is written; a new name under `--as` is
/// checked like one of a new tenant.
#[tokio::test]
async fn a_forged_directory_is_refused() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    history(&t).await;
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let (dst, _) = served(&urls().1).await;
    let real = sha(b"version one");
    for forged in ["../../../../etc/passwd", "/etc/passwd", "..//blobs/00/00/x", &real.to_uppercase()] {
        let dir = tmp("forged");
        fetch(&base, &token, &dir, 1000).await;
        for f in walk(&dir.join("changes")) {
            let text = std::fs::read_to_string(&f).unwrap();
            std::fs::write(&f, text.replace(&real, forged)).unwrap();
        }
        let name = format!("forged-{}", short());
        let r = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, &name)], None, Phase::All)).await.unwrap();
        assert_eq!(r["failed"], 1, "{forged}: {r:#}");
        assert_eq!(r["tenants"][0]["error"]["error_id"], "restore.bad_input", "{forged}: {r:#}");
        assert!(dst.tenant_by_name(&name).await.is_err(), "nothing written");
    }
    // a root room that is no room of the tenant
    let dir = tmp("root");
    fetch(&base, &token, &dir, 1000).await;
    let mut list: Value = serde_json::from_slice(&std::fs::read(dir.join("tenants.json")).unwrap()).unwrap();
    list["tenants"][0]["rootRoom"] = json!(Uuid::new_v4());
    std::fs::write(dir.join("tenants.json"), serde_json::to_vec(&list).unwrap()).unwrap();
    let r = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, &format!("root-{}", short()))], None, Phase::All)).await.unwrap();
    assert_eq!(r["tenants"][0]["error"]["error_id"], "restore.bad_input", "{r:#}");
    // names under --as
    for bad in [" padded", "with\nnewline", &"x".repeat(101)] {
        let e = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, bad)], None, Phase::All)).await.unwrap_err();
        assert_eq!(e.error_id, "restore.option_invalid", "{bad:?}");
    }
}

/// `--revoke-credentials` revokes every token of a tenant restored under its id; the report
/// names who can act in it afterwards.
#[tokio::test]
async fn a_restore_can_revoke_every_credential() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    history(&t).await;
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("revoke");
    fetch(&base, &token, &dir, 1000).await;
    let (dst, dbase) = served(&urls().1).await;
    // not with phase contents
    let e = dst.restore(&RestoreOptions { revoke_credentials: true, ..opts(&dir, &[], &[], None, Phase::Contents) }).await.unwrap_err();
    assert_eq!(e.error_id, "restore.option_invalid");
    let r = dst.restore(&RestoreOptions { revoke_credentials: true, ..opts(&dir, &[&t.name], &[], None, Phase::All) }).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let rt = &r["tenants"][0];
    assert!(rt["tokens"]["revoked"].as_i64().unwrap() >= 1, "{rt:#}");
    assert_eq!(rt["tokens"]["reason"], "asked with --revoke-credentials");
    assert_eq!(rt["access"]["usableTokens"], 0, "{rt:#}");
    // held by the administrators' group (holders are accounts or groups)
    assert_eq!(rt["access"]["base:admin"].as_array().unwrap().len(), 1, "{rt:#}");
    assert_eq!(rt["access"]["base:operator"], json!([]));
    assert_eq!(call(&dbase, "GET", "/v1/modules", None, t.admin.token()).await.0, 401);
}

/// A tenant purged and restored under its id rejoins a scope that still names it, with a line
/// in its audit.
#[tokio::test]
async fn a_restored_tenant_rejoins_its_scope_with_an_audit_line() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    history(&t).await;
    let (drone, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("rejoin");
    fetch(&base, &token, &dir, 1000).await;
    src.purge_tenant(&t.name, Some(&t.name), "test").await.unwrap();
    let r = src.restore(&opts(&dir, &[&t.name], &[], None, Phase::All)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let lines = audits(&src, t.id, "backup.scope_granted").await;
    assert!(lines.iter().any(|a| a.contains(&drone.to_string()) && a.contains("named in its scope")), "{lines:?}");
    let (st, _) = call(&base, "GET", &format!("/v1/backup/tenants/{}/changes", t.id), None, &token).await;
    assert_eq!(st, 200);
}

async fn create(admin: &Client, ty: &str, attrs: Value) -> Uuid {
    let mut o = Order::new();
    o.create("x", None, Value::Object([(ty.to_string(), attrs)].into_iter().collect()));
    admin.order(&o).await.unwrap().created["x"]
}

/// Delete objects as an earlier version did, without the mark on the rows of their types
/// (`tables`), let a backup read them, then mark the rows as the upgrade does: in place, which
/// the backup never sees.
async fn deleted_before_the_upgrade(src: &Store, t: &Tenant, ids: &[Uuid], tables: &[&str], base: &str, token: &str, dir: &Path) {
    let mut o = Order::new();
    for id in ids {
        o.delete(*id);
    }
    t.admin.order(&o).await.unwrap();
    let c = src.client().await.unwrap();
    for tb in tables {
        let n =
            c.execute(&format!("UPDATE {tb} SET deleted_at=NULL WHERE object_id = ANY($1) AND valid_to IS NULL"), &[&ids]).await.unwrap();
        assert_eq!(n, ids.len() as u64, "{tb}");
    }
    fetch(base, token, dir, 1000).await;
    for tb in tables {
        c.execute(&i3cm_store::schema::deleted_rows_backfill(tb), &[]).await.unwrap();
    }
}

/// The objects with a current row without the deletion mark in a type table.
async fn unmarked(store: &Store, tenant: Uuid, table: &str) -> std::collections::BTreeSet<Uuid> {
    let sql = format!("SELECT object_id FROM {table} WHERE tenant_id=$1 AND valid_to IS NULL AND deleted_at IS NULL");
    store.client().await.unwrap().query(&sql, &[&tenant]).await.unwrap().iter().map(|r| r.get(0)).collect()
}

/// A unique value held by an object deleted before the upgrade and given to another one after it:
/// a backup that spans the upgrade restores both, and values nobody took again are free.
#[tokio::test]
async fn a_backup_from_before_the_upgrade_restores_values_used_again() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("dir");
    let used = create(&t.admin, "f:Card", json!({"number": "1"})).await;
    let free = create(&t.admin, "f:Card", json!({"number": "2"})).await;
    let live = create(&t.admin, "f:Card", json!({"number": "3"})).await;
    deleted_before_the_upgrade(&src, &t, &[used, free], &["t_f_card"], &base, &token, &dir).await;
    let again = create(&t.admin, "f:Card", json!({"number": "1"})).await;
    fetch(&base, &token, &dir, 1000).await;
    let last = seq_of(&src, t.id).await;

    let (dst, dbase) = served(&urls().1).await;
    let r = dst.restore(&opts(&dir, &[&t.name], &[], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_same(&dump(&src, t.id, last).await, &dump(&dst, t.id, last).await);
    assert_eq!(unmarked(&dst, t.id, "t_f_card").await, [again, live].into());
    create(&Client::new(&dbase, t.admin.token()), "f:Card", json!({"number": "2"})).await;
}

/// The same for the one live configuration of a module (`config.exists`): deleted before the
/// upgrade, made anew after it.
#[tokio::test]
async fn a_backup_from_before_the_upgrade_restores_a_configuration_made_anew() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("dir");
    let old = create(&t.admin, "f:Config", json!({"greeting": "a"})).await;
    deleted_before_the_upgrade(&src, &t, &[old], &["t_f_config", "t_base_moduleconfig"], &base, &token, &dir).await;
    let new = create(&t.admin, "f:Config", json!({"greeting": "b"})).await;
    fetch(&base, &token, &dir, 1000).await;
    let last = seq_of(&src, t.id).await;

    let (dst, _) = served(&urls().1).await;
    let r = dst.restore(&opts(&dir, &[&t.name], &[], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_same(&dump(&src, t.id, last).await, &dump(&dst, t.id, last).await);
    for tb in ["t_f_config", "t_base_moduleconfig"] {
        assert_eq!(unmarked(&dst, t.id, tb).await, [new].into(), "{tb}");
    }
}

/// An object deleted only after `--until` stays without the mark; rows that do not name the
/// column of the mark at all get it all the same.
#[tokio::test]
async fn the_mark_of_a_restore_follows_until_and_reaches_rows_without_the_column() {
    let (src, base) = served(&urls().0).await;
    let t = tenant(&src, &base).await;
    let (_d, token) = reader(&src, &base, &[t.id]).await;
    let dir = tmp("dir");
    let early = create(&t.admin, "f:Card", json!({"number": "1"})).await;
    let late = create(&t.admin, "f:Card", json!({"number": "2"})).await;
    deleted_before_the_upgrade(&src, &t, &[early], &["t_f_card"], &base, &token, &dir).await;
    let until = seq_of(&src, t.id).await;
    deleted_before_the_upgrade(&src, &t, &[late], &["t_f_card"], &base, &token, &dir).await;
    let again = create(&t.admin, "f:Card", json!({"number": "2"})).await;
    fetch(&base, &token, &dir, 1000).await;

    let (dst, _) = served(&urls().1).await;
    let r = dst.restore(&opts(&dir, &[&t.name], &[], Some(until), Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    assert_eq!(unmarked(&dst, t.id, "t_f_card").await, [late].into());

    let mut stripped = 0;
    for f in walk(&dir.join("changes")) {
        let lines: Vec<String> = std::fs::read_to_string(&f)
            .unwrap()
            .lines()
            .map(|l| {
                let mut v: Value = serde_json::from_str(l).unwrap();
                if v["table"] == "t_f_card" && v["op"] == "opened" && v["row"].as_object_mut().unwrap().remove("deletedAt").is_some() {
                    stripped += 1;
                }
                v.to_string()
            })
            .collect();
        std::fs::write(&f, lines.join("\n") + "\n").unwrap();
    }
    assert!(stripped >= 3, "{stripped}");
    let copy = format!("{}-copy", t.name);
    let r = dst.restore(&opts(&dir, &[&t.name], &[(&t.name, &copy)], None, Phase::Rows)).await.unwrap();
    assert_eq!(r["failed"], 0, "{r:#}");
    let id = dst.tenant_by_name(&copy).await.unwrap();
    assert_eq!(unmarked(&dst, id, "t_f_card").await, [again].into());
}

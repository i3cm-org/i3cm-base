//! `i3cm-server upgrade-012` on the stock of a 0.11.3 instance (`tests/fixtures/stock-0.11.3`,
//! made with the 0.11.3 server by `make.py` there): the check writes nothing, `--apply` refuses
//! while an active module is not loaded, completes what the start leaves out and can be cut off
//! and run again, `--accept-dropped` and `--finish`; and the rate per million objects.

use i3cm_server::EmbeddedDb;
use i3cm_store::Store;
use serde_json::{Value, json};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use uuid::Uuid;

static DB: OnceLock<&'static EmbeddedDb> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(PathBuf, PathBuf)>> = std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = Command::new(&pg_ctl).args(["stop", "-m", "immediate", "-D"]).arg(&data).output();
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// A database of its own on the shared embedded server.
fn db_named(name: &str) -> String {
    let name = name.to_string();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = *DB.get_or_init(|| {
                std::thread::spawn(|| {
                    let rt = tokio::runtime::Runtime::new().unwrap();
                    rt.block_on(async {
                        let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                        let st = db.pg.settings();
                        *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                        unsafe { atexit(stop_pg) };
                        &*Box::leak(Box::new(db))
                    })
                })
                .join()
                .unwrap()
            });
            db.database(&name).await.unwrap()
        })
    })
    .join()
    .unwrap()
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stock-0.11.3")
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn temp(what: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("i3cm-upgrade-{what}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn client(url: &str) -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c
}

/// The 0.11.3 stock in a database of its own and a data directory with its content files.
async fn stock(name: &str) -> (String, PathBuf) {
    let url = db_named(name);
    let sql = std::fs::read_to_string(fixture().join("dump.sql")).expect("dump.sql of the fixture");
    let c = client(&url).await;
    c.batch_execute(&sql).await.expect("the dump loads");
    let data = temp("data");
    copy_dir(&fixture().join("blobs"), &data.join("blobs"));
    (url, data)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

/// A modules directory with the fixture's module `legacy` as rebuilt for 0.12 (1.1.0), or with
/// the condition of its 0.11 version put back (`conditions`, version 1.0.0).
fn modules_dir(conditions: bool) -> PathBuf {
    static PART: OnceLock<Value> = OnceLock::new();
    let part = PART.get_or_init(|| {
        let out = temp("legacy-catalog").join("catalog.json");
        let st = Command::new("node")
            .arg(root().join("tools/typecat/typecat.mjs"))
            .arg(root().join("types"))
            .arg("--module")
            .arg(fixture().join("legacy-1.1.0"))
            .arg("--out")
            .arg(&out)
            .stdout(Stdio::null())
            .status()
            .expect("node (typecat)");
        assert!(st.success(), "typecat failed for the module legacy");
        let cat: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        let mine = |v: &Value, key: &str| -> Vec<Value> { v[key].as_array().unwrap().iter().filter(|x| x["name"].as_str().unwrap().starts_with("legacy")).cloned().collect() };
        json!({"format": cat["format"], "modules": mine(&cat, "modules"), "types": mine(&cat, "types"), "references": mine(&cat, "references"), "textTypes": []})
    });
    let mut part = part.clone();
    if conditions {
        part["modules"][0]["version"] = json!("1.0.0");
        let limited = part["modules"][0]["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "legacy:limited").unwrap();
        limited["rights"][0]["when"] = json!("title = 'open'");
    }
    let dir = temp("modules");
    std::fs::write(dir.join("legacy.json"), serde_json::to_vec(&part).unwrap()).unwrap();
    dir
}

fn cmd(url: &str, modules: &Path, data: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_i3cm-server"));
    c.arg("upgrade-012")
        .args(args)
        .env("I3CM_DATABASE_URL", url)
        .env("I3CM_CATALOG", i3cm_server::test_catalog())
        .env("I3CM_MODULES_DIR", modules)
        .env("I3CM_DATA_DIR", data)
        .env("I3CM_PUBLIC_URL", "https://example.org")
        .env("I3CM_ALLOW_DEVELOPMENT", "true")
        .env("I3CM_ALLOW_UNSIGNED_PACKAGES", "true")
        .env_remove("I3CM_BUNDLED_MODULES")
        .env_remove("I3CM_DATABASE_URL_FILE");
    c
}

/// Run `upgrade-012`; the exit code and the JSON it printed (the error object with `--json`).
fn upgrade(url: &str, modules: &Path, data: &Path, args: &[&str]) -> (i32, Value) {
    let out = cmd(url, modules, data, args).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"stdout": text, "stderr": String::from_utf8_lossy(&out.stderr)}));
    (out.status.code().unwrap_or(-1), v)
}

fn tenant<'a>(r: &'a Value, name: &str) -> &'a Value {
    r["tenants"].as_array().unwrap().iter().find(|t| t["tenant"] == json!(name)).unwrap_or_else(|| panic!("no tenant {name} in {r}"))
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

/// Wait until no connection holds the upgrade lock (a killed run's connection is closed by the
/// server a moment later).
async fn unlocked(c: &tokio_postgres::Client) {
    for _ in 0..300 {
        let held: i64 = c.query_one("SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND granted", &[]).await.unwrap().get(0);
        if held == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the upgrade lock stayed held");
}

/// A 0.11.3 stock brought to `ready` by `--apply` and `--accept-dropped` (modules without the
/// condition): what `--finish` needs.
async fn ready_stock(name: &str) -> (String, PathBuf, PathBuf) {
    let (url, data) = stock(name).await;
    let modules = modules_dir(false);
    let (code, r) = upgrade(&url, &modules, &data, &["--apply"]);
    assert_eq!(code, 0, "{r}");
    let (code, r) = upgrade(&url, &modules, &data, &["--accept-dropped", "acme", "--accept-dropped", "beta"]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["ready"], json!(true), "{r}");
    (url, data, modules)
}

fn shared_files(data: &Path) -> usize {
    let mut n = 0;
    for a in std::fs::read_dir(data.join("blobs")).unwrap().flatten() {
        let an = a.file_name().to_string_lossy().to_string();
        if an.len() != 2 || !a.path().is_dir() {
            continue;
        }
        for b in std::fs::read_dir(a.path()).into_iter().flatten().flatten() {
            n += std::fs::read_dir(b.path()).into_iter().flatten().flatten().filter(|f| f.path().is_file()).count();
        }
    }
    n
}

/// Whether the kept table `token_moved` is still there.
async fn kept(c: &tokio_postgres::Client) -> bool {
    c.query_one("SELECT to_regclass('token_moved') IS NOT NULL", &[]).await.unwrap().get(0)
}

/// Every table with its columns and its number of rows, and the files below the data directory:
/// equal before and after a run means the run wrote nothing.
async fn snapshot(url: &str, data: &Path) -> String {
    let c = client(url).await;
    let mut out = vec![];
    for r in c
        .query(
            "SELECT table_name::text, string_agg(column_name || ':' || data_type, ',' ORDER BY ordinal_position) FROM information_schema.columns \
             WHERE table_schema = current_schema() GROUP BY table_name ORDER BY table_name",
            &[],
        )
        .await
        .unwrap()
    {
        let t: String = r.get(0);
        let kind: Option<String> = c.query_opt("SELECT relkind::text FROM pg_class WHERE relname=$1", &[&t]).await.unwrap().map(|r| r.get(0));
        let n: i64 = if kind.as_deref() == Some("r") { c.query_one(&format!("SELECT count(*) FROM \"{t}\""), &[]).await.unwrap().get(0) } else { -1 };
        out.push(format!("{t}({}) {n}", r.get::<_, String>(1)));
    }
    let tx: i64 = c.query_one("SELECT coalesce(sum(coalesce(seq, 0) + id), 0)::bigint FROM txn", &[]).await.unwrap().get(0);
    out.push(format!("txn {tx}"));
    let mut files = vec![];
    fn walk(p: &Path, files: &mut Vec<String>) {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                walk(&e.path(), files);
            } else {
                files.push(e.path().display().to_string());
            }
        }
    }
    walk(data, &mut files);
    files.sort();
    out.extend(files);
    out.join("\n")
}

/// The check of a 0.11.3 stock reads only: no table, column, row or file changes. It names
/// what the start still has to do, the module whose package still has a condition (active in
/// both tenants), and per tenant what is left; `--apply` is refused then, before anything is
/// written.
#[tokio::test]
async fn the_check_of_a_0_11_3_stock_writes_nothing() {
    let (url, data) = stock("upgrade_check").await;
    let modules = modules_dir(true);
    let before = snapshot(&url, &data).await;
    let (code, r) = upgrade(&url, &modules, &data, &[]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["mode"], json!("check"), "{r}");
    assert_eq!(r["schema"]["current"], json!(false), "{r}");
    assert_eq!((r["heartbeats"].clone(), r["servingInstances"].clone()), (json!(true), json!(0)), "{r}");
    for m in ["schema", "rooms-0.12", "blob-count-0.12", "assignment-objects"] {
        assert!(strs(&r["startPending"]).contains(&m.to_string()), "{m}: {r}");
    }
    // the generator tables are renamed only once every tenant is moved
    assert!(!strs(&r["startPending"]).contains(&"generator-tables".to_string()), "{r}");
    let legacy =
        r["modules"]["notLoaded"].as_array().unwrap().iter().find(|m| m["module"] == json!("legacy")).unwrap_or_else(|| panic!("{r}"));
    assert_eq!(legacy["errorId"], json!("module.conditions_unsupported"));
    assert_eq!(strs(&legacy["activeIn"]), vec!["acme", "beta"]);
    assert_eq!(r["ready"], json!(false));
    for name in ["acme", "beta"] {
        let t = tenant(&r, name);
        assert_eq!(t["state"], json!("pending"), "{t}");
        let out = strs(&t["outstanding"]);
        for want in ["start", "sync", "object_change", "token.waiting", "invitation.waiting", "generator.waiting"] {
            assert!(out.contains(&want.to_string()), "{name} {want}: {t}");
        }
        // one generator with its template per tenant, waiting for the start's move
        assert_eq!((t["waitingMove"]["generator"].clone(), t["waitingMove"]["generator_template"].clone()), (json!(1), json!(1)), "{t}");
        assert!(strs(&t["attention"]).contains(&"module.not_loaded:legacy".to_string()), "{t}");
        assert!(t["objects"].as_i64().unwrap() > 10, "{t}");
        // the profile with the condition blocks too: its assignment gives nothing, and what it
        // blocked is open to others
        let d = t["dropped"].as_array().unwrap().iter().find(|d| d["profile"] == json!("legacy:limited")).unwrap_or_else(|| panic!("{t}"));
        assert_eq!(
            (d["reason"].clone(), d["blocks"].clone(), d["needsAcceptance"].clone()),
            (json!("module_not_loaded"), json!(true), json!(true)),
            "{d}"
        );
    }
    // content files of the shared layout, none of a tenant yet
    assert!(r["blobs"]["sharedFiles"].as_u64().unwrap() > 0, "{r}");
    assert_eq!(r["blobs"]["withoutTenantFile"], r["blobs"]["linkable"], "{r}");
    assert_eq!(snapshot(&url, &data).await, before, "the check wrote nothing");
    // --apply stops before writing: a module active in a tenant still has a condition
    let (code, e) = upgrade(&url, &modules, &data, &["--apply", "--json"]);
    assert_eq!(code, 6, "{e}");
    assert_eq!(e["error"]["errorId"], json!("upgrade.modules_not_ready"), "{e}");
    assert_eq!(snapshot(&url, &data).await, before, "the refused run wrote nothing");
}

/// `--apply` on a 0.11.3 stock (with transactions from before `seq` was counted): cut off while
/// it waits in the second tenant, it leaves the first done and the second untouched; run again it
/// finishes both. Transactions are numbered 1..n per tenant, the uncounted first in id order; the
/// history index names every version; the parts whose whole's rights now reach them are listed;
/// the assignments of the profile that had a condition need the operator's consent, and
/// `--finish` waits for it. Then `--finish` links every content file into its tenant's place,
/// removes the shared files and the tables kept for one release.
#[tokio::test]
async fn a_0_11_3_stock_is_upgraded_with_an_abort_and_a_rerun() {
    let (url, data) = stock("upgrade_apply").await;
    let modules = modules_dir(false);
    let c = client(&url).await;
    let ids: Vec<(String, Uuid)> =
        c.query("SELECT name, id FROM tenant ORDER BY name", &[]).await.unwrap().iter().map(|r| (r.get(0), r.get(1))).collect();
    assert_eq!(ids.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), vec!["acme", "beta"]);
    // the first transactions of each tenant as an earlier version wrote them: without a number
    let mut uncounted: Vec<(Uuid, Vec<i64>)> = vec![];
    for (_, t) in &ids {
        let first: Vec<i64> =
            c.query("SELECT id FROM txn WHERE tenant_id=$1 ORDER BY seq LIMIT 4", &[t]).await.unwrap().iter().map(|r| r.get(0)).collect();
        c.execute("UPDATE txn SET seq=NULL WHERE tenant_id=$1 AND id = ANY($2)", &[t, &first]).await.unwrap();
        uncounted.push((*t, first));
    }
    let (code, r) = upgrade(&url, &modules, &data, &[]);
    assert_eq!(code, 0, "{r}");
    assert!(r["modules"]["notLoaded"].as_array().unwrap().is_empty(), "{r}");
    let acme = tenant(&r, "acme");
    assert!(strs(&acme["outstanding"]).contains(&"seq".to_string()), "{acme}");
    assert_eq!(acme["withoutSeq"], json!(4));
    // the module comes in a new version: its part reference is widened
    let widened = json!({"part": "legacy:Sheet", "end": "folder", "whole": "legacy:Folder", "reference": "legacy:Sheet.folder"});
    assert!(acme["partsWidened"].as_array().unwrap().contains(&widened), "{acme}");
    assert!(r["partsWidened"].as_array().unwrap().contains(&widened), "{r}");
    let d =
        acme["dropped"].as_array().unwrap().iter().find(|d| d["profile"] == json!("legacy:limited")).unwrap_or_else(|| panic!("{acme}"));
    assert_eq!(
        (d["reason"].clone(), d["afterSync"].clone(), d["needsAcceptance"].clone()),
        (json!("condition"), json!("acts_without_condition"), json!(true)),
        "{d}"
    );

    // the server started first (the start migration, with the same modules), as on an instance
    // that runs 0.12 already; its schema changes would wait for the lock held below
    let trust = i3cm_server::install::Trust { keys: vec![], bound: vec![], allow_unsigned: true };
    let model = i3cm_server::serving_model(&url, &i3cm_server::test_catalog(), &modules, None, &trust).await.unwrap();
    drop(i3cm_server::connect_model(&url, model, 2).await.unwrap());
    // cut off: the run waits for the second tenant's transactions (held here) and is killed
    let beta = ids[1].1;
    let mut hold = client(&url).await;
    let h = hold.transaction().await.unwrap();
    h.query("SELECT id FROM txn WHERE tenant_id=$1 FOR UPDATE", &[&beta]).await.unwrap();
    let mut child = cmd(&url, &modules, &data, &["--apply"]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let err = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(err).lines().map_while(std::result::Result::ok) {
            let _ = tx.send(line);
        }
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(240);
    loop {
        let line = rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).expect("the run names the first tenant");
        if line.starts_with("tenant acme:") {
            break;
        }
    }
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    child.kill().unwrap();
    let _ = child.wait();
    h.rollback().await.unwrap();
    unlocked(&c).await;
    let nulls = |t: Uuid| {
        let c = &c;
        async move { c.query_one("SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[&t]).await.unwrap().get::<_, i64>(0) }
    };
    assert_eq!(nulls(ids[0].1).await, 0, "the first tenant was done");
    assert_eq!(nulls(beta).await, 4, "the second was cut off before its numbering");

    // again: both done
    let (code, r) = upgrade(&url, &modules, &data, &["--apply"]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["mode"], json!("apply"));
    assert!(r["startPending"].as_array().unwrap().is_empty(), "{r}");
    assert!(r["secondsPerMillionObjects"].as_f64().is_some(), "{r}");
    for (t, first) in &uncounted {
        let seqs: Vec<(i64, Option<i64>)> = c
            .query("SELECT id, seq FROM txn WHERE tenant_id=$1 ORDER BY seq", &[t])
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        assert!(seqs.iter().enumerate().all(|(i, (_, s))| *s == Some(i as i64 + 1)), "1..n without gaps: {seqs:?}");
        let mut want = first.clone();
        want.sort();
        assert_eq!(seqs.iter().take(4).map(|(id, _)| *id).collect::<Vec<_>>(), want, "the uncounted first, by id");
        let clock: i64 = c.query_one("SELECT seq FROM tenant_clock WHERE tenant_id=$1", &[t]).await.unwrap().get(0);
        assert_eq!(clock, seqs.len() as i64);
    }
    for name in ["acme", "beta"] {
        let t = tenant(&r, name);
        assert!(t["outstanding"].as_array().unwrap().is_empty(), "{t}");
        assert_eq!(t["objectChangeMissing"], json!(0), "{t}");
        assert_eq!(t["state"], json!("attention"), "{t}");
        assert_eq!(strs(&t["attention"]), vec!["dropped:legacy:limited"], "{t}");
        // reported by the sync and kept
        assert!(t["partsWidened"].as_array().unwrap().contains(&widened), "{t}");
        assert!(t["unmoved"]["credentials_unmoved"].as_i64().is_some(), "{t}");
        assert_eq!(t["unmoved"]["generators_unmoved"], json!(0), "{t}");
    }
    // the generators became objects with the tenants' syncs, and the former tables were renamed
    let renamed: bool = c
        .query_one("SELECT to_regclass('generator') IS NULL AND to_regclass('generator_template') IS NULL AND to_regclass('generator_moved') IS NOT NULL AND to_regclass('generator_notice_moved') IS NOT NULL", &[])
        .await
        .unwrap()
        .get(0);
    assert!(renamed, "{r}");
    assert_eq!((r["generatorMove"]["ran"].clone(), r["generatorMove"].get("error")), (json!(true), None), "{r}");
    // a third run finds nothing to do
    let (code, again) = upgrade(&url, &modules, &data, &["--apply"]);
    assert_eq!(code, 0, "{again}");
    for name in ["acme", "beta"] {
        let a = &tenant(&again, name)["applied"];
        assert_eq!(
            (a["seqNumbered"].clone(), a["objectChangeAdded"].clone(), a["sync"]["ran"].clone()),
            (json!(0), json!(0), json!(false)),
            "{a}"
        );
    }
    // --finish waits for the consent
    let (code, e) = upgrade(&url, &modules, &data, &["--finish", "--json"]);
    assert_eq!((code, e["error"]["errorId"].clone()), (6, json!("upgrade.not_finished")), "{e}");
    let (code, r) = upgrade(&url, &modules, &data, &["--accept-dropped", "acme", "--accept-dropped", "beta"]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["ready"], json!(true), "{r}");
    assert!(r["oldTables"].as_array().unwrap().iter().any(|t| t["table"] == json!("token_moved")), "{r}");
    // a generator table the start renamed with a time stamp (its plain name was taken) goes too;
    // a table whose name only looks like one stays
    c.batch_execute("CREATE TABLE generator_run_moved_20261209120000 (x int); CREATE TABLE generator_run_moved_2026 (x int)")
        .await
        .unwrap();
    let (code, r) = upgrade(&url, &modules, &data, &[]);
    assert_eq!(code, 0, "{r}");
    let old: Vec<&str> = r["oldTables"].as_array().unwrap().iter().filter_map(|t| t["table"].as_str()).collect();
    for t in [
        "generator_moved",
        "generator_template_moved",
        "generator_run_moved",
        "generator_notice_moved",
        "generator_run_moved_20261209120000",
    ] {
        assert!(old.contains(&t), "{t}: {r}");
    }
    assert!(!old.contains(&"generator_run_moved_2026"), "{r}");
    let (code, r) = upgrade(&url, &modules, &data, &["--finish"]);
    assert_eq!(code, 0, "{r}");
    assert!(r["oldTables"].as_array().unwrap().is_empty(), "{r}");
    assert_eq!(r["blobs"]["sharedFiles"], json!(0), "{r}");
    assert_eq!((r["finished"]["blobs"]["missing"].clone(), r["finished"]["blobs"]["damaged"].clone()), (json!([]), json!([])), "{r}");
    // a type whose table ends like a kept table is no kept table
    let live: bool = c.query_one("SELECT to_regclass('t_legacy_moved') IS NOT NULL", &[]).await.unwrap().get(0);
    assert!(live, "the table of the type legacy:Moved stays");
    let gone: bool = c
        .query_one(
            "SELECT to_regclass('token_moved') IS NULL AND to_regclass('invitation_moved') IS NULL AND to_regclass('assignment') IS NULL",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(gone, "{r}");
    let gone: bool = c
        .query_one(
            "SELECT to_regclass('generator_moved') IS NULL AND to_regclass('generator_template_moved') IS NULL AND to_regclass('generator_run_moved') IS NULL \
             AND to_regclass('generator_notice_moved') IS NULL AND to_regclass('generator_run_moved_20261209120000') IS NULL AND to_regclass('generator_run_moved_2026') IS NOT NULL",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(gone, "the generator tables kept for one release are dropped, the look-alike stays: {r}");
    // every content row has its tenant's file, with its bytes
    let fs = i3cm_store::files::FileStore::at(&data);
    for row in c.query("SELECT tenant_id, sha256, size FROM content", &[]).await.unwrap() {
        let (t, sha, size): (Uuid, String, i64) = (row.get(0), row.get(1), row.get(2));
        let bytes = std::fs::read(fs.tenant_blob_path(t, &sha, size)).unwrap();
        assert_eq!(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes)), sha);
    }
    // the store opens and serves on the finished stock
    let s = Store::connect(&url, i3cm_server::load_catalog(&i3cm_server::test_catalog()).unwrap(), 4).await.unwrap();
    assert!(s.tenant_ids().await.unwrap().len() >= 2);
}

/// Transactions without a number between numbered ones (a database that ran a version counting
/// them for a while): the check says how many numbers move; `--apply` puts the uncounted first, by
/// id, and keeps the order of the others, whose numbers move by that many.
#[tokio::test]
async fn numbers_move_when_numbered_and_uncounted_transactions_mix() {
    let (url, data) = stock("upgrade_mixed").await;
    let modules = modules_dir(false);
    let c = client(&url).await;
    let acme: Uuid = c.query_one("SELECT id FROM tenant WHERE name='acme'", &[]).await.unwrap().get(0);
    let before: Vec<i64> =
        c.query("SELECT id FROM txn WHERE tenant_id=$1 ORDER BY seq", &[&acme]).await.unwrap().iter().map(|r| r.get(0)).collect();
    assert!(before.len() > 12, "{before:?}");
    // numbered before and after: the 5th to 8th lose their number
    let mut middle: Vec<i64> = before[4..8].to_vec();
    c.execute("UPDATE txn SET seq=NULL WHERE tenant_id=$1 AND id = ANY($2)", &[&acme, &middle]).await.unwrap();
    let numbered: Vec<i64> = before.iter().filter(|i| !middle.contains(i)).copied().collect();
    let (code, r) = upgrade(&url, &modules, &data, &[]);
    assert_eq!(code, 0, "{r}");
    let t = tenant(&r, "acme");
    assert_eq!((t["withoutSeq"].clone(), t["seqShifted"].clone()), (json!(4), json!(numbered.len())), "{t}");
    assert_eq!(tenant(&r, "beta")["seqShifted"], json!(0));
    let (code, r) = upgrade(&url, &modules, &data, &["--apply"]);
    assert_eq!(code, 0, "{r}");
    let a = &tenant(&r, "acme")["applied"];
    assert_eq!((a["seqNumbered"].clone(), a["seqOrder"].clone()), (json!(4), json!("id")), "{a}");
    // the start wrote transactions of its own (with numbers) before the numbering: they move too
    assert!(a["seqShifted"].as_i64().unwrap() >= numbered.len() as i64, "{a}");
    let after: Vec<(i64, i64)> = c
        .query("SELECT id, seq FROM txn WHERE tenant_id=$1 ORDER BY seq", &[&acme])
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert!(after.iter().enumerate().all(|(i, (_, s))| *s == i as i64 + 1), "1..n without gaps: {after:?}");
    middle.sort();
    let ids: Vec<i64> = after.iter().map(|(i, _)| *i).collect();
    assert_eq!(ids[..4], middle[..], "the uncounted first, by id");
    assert_eq!(ids[4..4 + numbered.len()], numbered[..], "the others in their order");
    assert_eq!(tenant(&r, "acme")["seqShifted"], json!(0), "nothing moves any more");
}

/// `--finish` cut off while it drops the kept tables (after the shared files went): run again,
/// it completes. Before that: a blob whose file is missing, or whose shared file has another size,
/// keeps the instance from being ready (refused, nothing removed); a shared file of the right size
/// with other bytes stops `--finish` after checking (exit code 7, nothing removed, no table
/// dropped).
#[tokio::test]
async fn finish_stops_at_missing_or_damaged_blobs_and_completes_after_an_abort() {
    let (url, data, modules) = ready_stock("upgrade_finish").await;
    let c = client(&url).await;
    let fs = i3cm_store::files::FileStore::at(&data);
    // a blob of one tenant only, still only in the shared layout
    let (sha, size): (String, i64) = c
        .query_one("SELECT sha256, size FROM tenant_blob GROUP BY sha256, size HAVING count(*) = 1 ORDER BY sha256 LIMIT 1", &[])
        .await
        .map(|r| (r.get(0), r.get(1)))
        .unwrap();
    let shared = fs.blob_path(&sha);
    let bytes = std::fs::read(&shared).unwrap();
    assert_eq!(bytes.len() as i64, size);
    let files_before = shared_files(&data);
    // missing
    std::fs::remove_file(&shared).unwrap();
    let (code, e) = upgrade(&url, &modules, &data, &["--finish", "--json"]);
    assert_eq!((code, e["error"]["errorId"].clone()), (6, json!("upgrade.not_finished")), "{e}");
    let (_, r) = upgrade(&url, &modules, &data, &[]);
    assert_eq!((r["ready"].clone(), r["blobs"]["missing"].clone()), (json!(false), json!(1)), "{r}");
    assert!(strs(&r["notReady"]).contains(&"blobs without a file".to_string()), "{r}");
    assert_eq!(shared_files(&data), files_before - 1);
    assert!(kept(&c).await);
    // another size
    std::fs::write(&shared, [&bytes[..], b"x"].concat()).unwrap();
    let (code, e) = upgrade(&url, &modules, &data, &["--finish", "--json"]);
    assert_eq!((code, e["error"]["errorId"].clone()), (6, json!("upgrade.not_finished")), "{e}");
    assert_eq!(shared_files(&data), files_before);
    // the right size, other bytes: found by the check of every file
    let mut other = bytes.clone();
    other[0] ^= 0xff;
    std::fs::write(&shared, &other).unwrap();
    let (code, r) = upgrade(&url, &modules, &data, &["--finish"]);
    assert_eq!(code, 7, "{r}");
    let damaged = r["finished"]["blobs"]["damaged"].as_array().unwrap();
    assert_eq!(damaged.len(), 1, "{r}");
    assert_eq!(damaged[0]["sha256"], json!(sha));
    assert_eq!(r["finished"]["droppedTables"], json!([]), "{r}");
    assert!(r["incomplete"].as_array().is_some_and(|i| !i.is_empty()), "{r}");
    assert_eq!(shared_files(&data), files_before, "no shared file removed");
    assert!(kept(&c).await, "no table dropped");
    // the right bytes again; cut off while it waits to drop a kept table
    std::fs::write(&shared, &bytes).unwrap();
    let mut hold = client(&url).await;
    let h = hold.transaction().await.unwrap();
    h.batch_execute("LOCK TABLE token_moved IN ACCESS SHARE MODE").await.unwrap();
    let mut child = cmd(&url, &modules, &data, &["--finish"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let mut waited = false;
    for _ in 0..2400 {
        let n: i64 = c
            .query_one("SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE 'DROP TABLE%'", &[])
            .await
            .unwrap()
            .get(0);
        if n > 0 {
            waited = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(waited, "the run reaches the kept tables");
    child.kill().unwrap();
    let _ = child.wait();
    h.rollback().await.unwrap();
    unlocked(&c).await;
    assert_eq!(shared_files(&data), 0, "the shared files went before the tables");
    // run again: done
    let (code, r) = upgrade(&url, &modules, &data, &["--finish"]);
    assert_eq!(code, 0, "{r}");
    assert!(!kept(&c).await, "{r}");
    assert!(r["oldTables"].as_array().unwrap().is_empty(), "{r}");
    assert_eq!(r["ready"], json!(true), "{r}");
    let file =
        fs.tenant_blob_path(c.query_one("SELECT tenant_id FROM tenant_blob WHERE sha256=$1", &[&sha]).await.unwrap().get(0), &sha, size);
    assert_eq!(std::fs::read(file).unwrap(), bytes);
}

/// While a writing run holds the upgrade lock, a server does not start (before it opens the store,
/// and again once it recorded its heartbeat); a second writing run is refused.
#[tokio::test]
async fn a_server_does_not_start_while_upgrade_012_writes() {
    let url = db_named("upgrade_lock");
    let s = Store::connect(&url, i3cm_server::load_catalog(&i3cm_server::test_catalog()).unwrap(), 4).await.unwrap();
    let lock = i3cm_store::upgrade::lock(&url).await.unwrap();
    assert_eq!(i3cm_store::upgrade::refuse_while_running(&url).await.unwrap_err().error_id, "upgrade.running");
    assert_eq!(i3cm_store::upgrade::lock(&url).await.err().unwrap().error_id, "upgrade.running");
    assert_eq!(s.register_instance().await.unwrap_err().error_id, "upgrade.running");
    let c = client(&url).await;
    let rows: i64 = c.query_one("SELECT count(*) FROM server_instance", &[]).await.unwrap().get(0);
    assert_eq!(rows, 0, "the refused instance took its heartbeat back");
    drop(lock);
    unlocked(&c).await;
    i3cm_store::upgrade::refuse_while_running(&url).await.unwrap();
    s.register_instance().await.unwrap();
    s.retire_instance().await.unwrap();
}

/// The rate of `--apply` on a stock of many objects whose versions are not in the history index
/// and whose transactions have no number (case of an instance upgraded from an early version):
/// printed per million objects. `I3CM_UPGRADE_RATE_OBJECTS` sets the size (default 20 000).
#[tokio::test]
async fn the_rate_per_million_objects_is_measured() {
    let n: i64 = std::env::var("I3CM_UPGRADE_RATE_OBJECTS").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000);
    let url = db_named("upgrade_rate");
    let model = i3cm_server::load_catalog(&i3cm_server::test_catalog()).unwrap();
    let s = Store::connect(&url, model, 8).await.unwrap();
    let init = s.init_tenant("rate", "admin").await.unwrap();
    let c = client(&url).await;
    // one object per transaction of an earlier version (written before this database first ran
    // 0.12), each with its state, type, attributes and placement
    c.execute(
        "WITH x AS (SELECT gen_random_uuid() AS id, nextval('txn_seq') AS txn FROM generate_series(1, $2::bigint)),
              t AS (INSERT INTO txn (tenant_id, id, at) SELECT $1, txn, now() - interval '30 days' FROM x),
              o AS (INSERT INTO object (tenant_id, id, created_txn) SELECT $1, id, txn FROM x),
              st AS (INSERT INTO object_state (tenant_id, object_id, valid_from) SELECT $1, id, txn FROM x),
              ty AS (INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) SELECT $1, id, 'sample:Document', false, txn FROM x),
              a AS (INSERT INTO t_sample_document (tenant_id, object_id, valid_from, \"title\") SELECT $1, id, txn, 'doc ' || txn FROM x)
         INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from) SELECT $1, id, $3, '', txn FROM x",
        &[&init.tenant, &n, &init.root_room],
    )
    .await
    .unwrap();
    let objects: i64 = c.query_one("SELECT count(*) FROM object WHERE tenant_id=$1", &[&init.tenant]).await.unwrap().get(0);
    let started = std::time::Instant::now();
    let r = s.upgrade_apply(&i3cm_store::upgrade::Scope::default(), &|line| eprintln!("{line}")).await.unwrap();
    let secs = started.elapsed().as_secs_f64();
    let a = &r["tenants"]["rate"];
    assert_eq!(a["seqNumbered"], json!(n), "{a}");
    assert!(a["objectChangeAdded"].as_u64().unwrap() >= 2 * n as u64, "{a}");
    let rep = i3cm_store::upgrade::check(&url, &s.model, None, &i3cm_store::upgrade::Scope::default()).await.unwrap();
    let t = tenant(&rep, "rate");
    assert_eq!((t["withoutSeq"].clone(), t["objectChangeMissing"].clone()), (json!(0), json!(0)), "{t}");
    let per_million = secs / objects as f64 * 1_000_000.0;
    eprintln!(
        "upgrade-012 --apply: {objects} objects in {secs:.2} s ({per_million:.0} s per million objects; numbering {:.2} s, history index {:.2} s); check {:.2} s",
        a["seqSeconds"].as_f64().unwrap_or(0.0),
        a["objectChangeSeconds"].as_f64().unwrap_or(0.0),
        rep["seconds"].as_f64().unwrap_or(0.0)
    );
}

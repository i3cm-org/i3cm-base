//! The schema setup at every open runs only statements not applied yet: a command line or a
//! second server opening a current database runs no DDL, so it neither waits for nor deadlocks
//! with a running server. A due schema change fails fast against a busy server and runs when it is
//! idle; a database an earlier version set up is taken over without DDL.

use i3cm_server::EmbeddedDb;
use i3cm_server::install::{Trust, install_with};
use i3cm_store::schema_ensure::{self as ensure, Mode};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio_postgres::Client;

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

/// A database of the shared embedded server (one per test).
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

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// A plain connection beside the store's pool.
async fn raw_client(url: &str) -> Client {
    let (c, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c
}

/// A scratch directory with an empty modules directory and the test module packed as `version`.
fn workdir(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = root();
    let work = std::env::temp_dir().join(format!("i3cm-schema-ensure-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(work.join("modules")).unwrap();
    let repo = work.join("test-module");
    assert!(Command::new("cp").arg("-R").arg(root.join("tools/typecat/test/fixtures/test-module")).arg(&repo).status().unwrap().success());
    let st = Command::new("node")
        .arg(root.join("tools/typecat/pack.mjs"))
        .arg(root.join("types"))
        .arg(&repo)
        .args(["--version", "0.1.0", "--out"])
        .arg(work.join("dist"))
        .status()
        .unwrap();
    assert!(st.success());
    let pkg = work.join("dist/test-0.1.0.tar.gz");
    (work.clone(), work.join("modules"), pkg)
}

fn dev() -> Trust {
    Trust::build("", &[], "", None, true)
}

/// Lock requests of other sessions of this database that wait.
async fn waiting(c: &Client) -> i64 {
    c.query_one(
        "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid WHERE NOT l.granted AND a.datname = current_database() AND l.pid <> pg_backend_pid()",
        &[],
    )
    .await
    .unwrap()
    .get(0)
}

/// A search index build: holds `search_state` (as its batch update does) in an open transaction.
async fn start_build(url: &str) -> Client {
    let build = raw_client(url).await;
    build.batch_execute("BEGIN; UPDATE search_state SET done=done").await.unwrap();
    build
}

/// Run `work` beside a search index build that holds `search_state` and reads `object` for the
/// first time only after `work` has started, as the build's next batch does. Returns the result
/// and the most lock requests seen waiting meanwhile.
///
/// With the schema setup of 0.12.4 this is a deadlock: the installer's single transaction took
/// exclusive locks on `tenant` and `object` (`ALTER TABLE … ADD COLUMN IF NOT EXISTS` and the like)
/// and then asked for `search_state`, which the build holds; the build's read of `object` then
/// waits for the installer, and PostgreSQL aborts one of them (`deadlock detected`). A store open
/// of that version waited for `search_state` as long as the build ran. Here, on a current schema,
/// nothing waits at all.
async fn beside_build<F>(url: &str, work: F) -> (F::Output, i64)
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let build = start_build(url).await;
    let watch = raw_client(url).await;
    let task = tokio::spawn(work);
    let t = Instant::now();
    let mut most = 0;
    let mut read = false;
    while !task.is_finished() || !read {
        most = most.max(waiting(&watch).await);
        if !read && (task.is_finished() || t.elapsed() > Duration::from_millis(200)) {
            // the build's next batch reads `object` while the opener may still be at work
            tokio::time::timeout(Duration::from_secs(20), build.query("SELECT id FROM object ORDER BY id LIMIT 1", &[]))
                .await
                .expect("the build's read of object does not wait")
                .expect("the build's read of object is no deadlock victim");
            read = true;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "the work beside the index build did not end in 20 s");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    build.batch_execute("COMMIT").await.unwrap();
    (task.await.unwrap(), most)
}

async fn count_records(c: &Client) -> i64 {
    c.query_one("SELECT count(*) FROM schema_state", &[]).await.unwrap().get(0)
}

#[test]
fn opening_and_installing_on_a_current_schema_take_no_lock_beside_the_index_build() {
    rt().block_on(async {
        let db = db_named("se_current");
        let cat = i3cm_server::default_catalog();
        let (work, mods, pkg) = workdir("current");
        // the running server: the schema is current
        let _server = i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.unwrap();
        // a command line opens the store
        let (url, c2, m2) = (db.clone(), cat.clone(), mods.clone());
        let (open, waits) = beside_build(&db, async move { i3cm_server::connect_with(&url, &c2, Some(&m2), 2).await.map(|_| ()) }).await;
        open.unwrap();
        assert_eq!(waits, 0, "opening a current schema waits for no lock");
        // and installs a module: only its new tables are made
        let (url, c2, m2, p2) = (db.clone(), cat.clone(), mods.clone(), pkg.clone());
        let (r, waits) =
            beside_build(&db, async move { install_with(&url, &c2, &m2, &p2, &dev()).await.map_err(|e| format!("{e:#}")) }).await;
        assert!(!r.unwrap().unchanged);
        assert_eq!(waits, 0, "installing a module waits for no lock");
        // the install recorded its statements: opening with the module runs nothing
        let c = raw_client(&db).await;
        let before = count_records(&c).await;
        let (url, c2, m2) = (db.clone(), cat.clone(), mods.clone());
        let (open, waits) = beside_build(&db, async move { i3cm_server::connect_with(&url, &c2, Some(&m2), 2).await.map(|_| ()) }).await;
        open.unwrap();
        assert_eq!(waits, 0);
        assert_eq!(count_records(&c).await, before, "nothing left to apply after the install");
        let _ = std::fs::remove_dir_all(&work);
    });
}

#[test]
fn a_database_set_up_by_an_earlier_version_is_taken_over_without_ddl() {
    rt().block_on(async {
        let db = db_named("se_adopt");
        let cat = i3cm_server::default_catalog();
        let (work, mods, pkg) = workdir("adopt");
        i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.unwrap();
        let c = raw_client(&db).await;
        // the records as 0.12.4 left them: one fingerprint of the whole schema
        let as_earlier = |model: &i3cm_core::Model| ensure::whole_hash(i3cm_store::schema::SYSTEM, &i3cm_store::schema::catalog_ddl(model));
        let model = i3cm_server::install::load_model(&cat, Some(&mods)).unwrap();
        c.execute("DELETE FROM schema_state", &[]).await.unwrap();
        c.execute("INSERT INTO schema_state (hash) VALUES ($1)", &[&as_earlier(&model)]).await.unwrap();
        // a store open beside a build that holds `search_state` throughout: any DDL on it would
        // fail with database.schema_busy
        let build = start_build(&db).await;
        i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.expect("taken over without DDL");
        build.batch_execute("ROLLBACK").await.unwrap();
        let mut stmts = i3cm_store::schema::statements(i3cm_store::schema::SYSTEM);
        stmts.extend(i3cm_store::schema::catalog_ddl(&model));
        assert!(!ensure::due(&c, &stmts).await.unwrap(), "every statement is recorded");
        // the installer takes it over as well, and runs only the new module's statements
        c.execute("DELETE FROM schema_state", &[]).await.unwrap();
        c.execute("INSERT INTO schema_state (hash) VALUES ($1)", &[&as_earlier(&model)]).await.unwrap();
        let build = start_build(&db).await;
        let r = install_with(&db, &cat, &mods, &pkg, &dev()).await.expect("installed without touching the kernel's tables");
        assert!(!r.unchanged);
        build.batch_execute("ROLLBACK").await.unwrap();
        let after = i3cm_server::install::load_model(&cat, Some(&mods)).unwrap();
        let mut stmts = i3cm_store::schema::statements(i3cm_store::schema::SYSTEM);
        stmts.extend(i3cm_store::schema::catalog_ddl(&after));
        assert!(!ensure::due(&c, &stmts).await.unwrap(), "every statement is recorded after the install");
        // a whole fingerprint of another schema is not taken over
        c.execute("DELETE FROM schema_state", &[]).await.unwrap();
        c.execute("INSERT INTO schema_state (hash) VALUES ('not this schema')", &[]).await.unwrap();
        assert!(!ensure::adopt(&c, &as_earlier(&after), &stmts).await.unwrap());
        assert_eq!(count_records(&c).await, 1);
        let _ = std::fs::remove_dir_all(&work);
    });
}

#[test]
fn two_openers_at_once_both_succeed_and_record_each_statement_once() {
    rt().block_on(async {
        let db = db_named("se_two");
        let cat = i3cm_server::default_catalog();
        let (a, b) = tokio::join!(i3cm_server::connect(&db, &cat, 2), i3cm_server::connect(&db, &cat, 2));
        a.unwrap();
        b.unwrap();
        let c = raw_client(&db).await;
        let model = i3cm_server::install::load_model(&cat, None).unwrap();
        let mut stmts = i3cm_store::schema::statements(i3cm_store::schema::SYSTEM);
        stmts.extend(i3cm_store::schema::catalog_ddl(&model));
        assert!(!ensure::due(&c, &stmts).await.unwrap());
        let distinct: std::collections::BTreeSet<String> = stmts.iter().map(|s| ensure::hash(s)).collect();
        // the configuration indexes are recorded once made; none is left out here
        assert_eq!(count_records(&c).await, distinct.len() as i64);
    });
}

#[test]
fn failed_superseded_and_left_out_statements() {
    rt().block_on(async {
        let db = db_named("se_units");
        let c = raw_client(&db).await;
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let cr = &c;
        let recorded = move |stmt: &'static str| async move {
            cr.query_one("SELECT EXISTS (SELECT 1 FROM schema_state WHERE hash=$1)", &[&ensure::hash(stmt)])
                .await
                .unwrap()
                .get::<_, bool>(0)
        };
        let index = move |name: &'static str| async move {
            cr.query_one("SELECT to_regclass($1) IS NOT NULL", &[&name]).await.unwrap().get::<_, bool>(0)
        };
        // a statement that fails is not recorded; the ones before it are
        let e = ensure::ensure(&c, &s(&["CREATE TABLE t_ok (x int);", "SELECT 1/0;"]), Mode::Locked).await.unwrap_err();
        assert!(e.description.contains("division by zero"), "{e:?}");
        assert!(recorded("CREATE TABLE t_ok (x int);").await);
        assert!(!recorded("SELECT 1/0;").await);
        // a comment edit is no schema change
        assert_eq!(ensure::ensure(&c, &s(&["-- the table\nCREATE  TABLE t_ok\n (x int);"]), Mode::Locked).await.unwrap(), 0);
        // an index made and dropped later stays dropped when its statement changes
        let first = s(&["CREATE INDEX IF NOT EXISTS ix_a ON t_ok (x);", "DROP INDEX IF EXISTS ix_a;"]);
        assert_eq!(ensure::ensure(&c, &first, Mode::Locked).await.unwrap(), 2);
        assert!(!index("ix_a").await);
        let changed = s(&["CREATE INDEX IF NOT EXISTS ix_a ON t_ok (x) WHERE x > 0;", "DROP INDEX IF EXISTS ix_a;"]);
        assert_eq!(ensure::ensure(&c, &changed, Mode::Locked).await.unwrap(), 0, "superseded by the recorded drop");
        assert!(!index("ix_a").await);
        assert!(recorded("CREATE INDEX IF NOT EXISTS ix_a ON t_ok (x) WHERE x > 0;").await);
        // an index left out by an exception handler is not recorded, and made once it can be
        c.batch_execute("CREATE TABLE t_dup (x int); INSERT INTO t_dup VALUES (1), (1);").await.unwrap();
        const GUARDED: &str =
            "DO $$ BEGIN CREATE UNIQUE INDEX IF NOT EXISTS config_one_t ON t_dup (x); EXCEPTION WHEN unique_violation THEN NULL; END $$";
        assert_eq!(ensure::ensure(&c, &s(&[GUARDED]), Mode::Locked).await.unwrap(), 1);
        assert!(!index("config_one_t").await && !recorded(GUARDED).await);
        c.batch_execute("DELETE FROM t_dup; INSERT INTO t_dup VALUES (1);").await.unwrap();
        assert_eq!(ensure::ensure(&c, &s(&[GUARDED]), Mode::Locked).await.unwrap(), 1);
        assert!(index("config_one_t").await && recorded(GUARDED).await);
        // the session keeps no lock timeout
        let lt: String = c.query_one("SHOW lock_timeout", &[]).await.unwrap().get(0);
        assert_eq!(lt, "0");
    });
}

#[test]
fn a_due_change_fails_fast_against_the_index_build_and_runs_when_it_is_idle() {
    rt().block_on(async {
        let db = db_named("se_due");
        let cat = i3cm_server::default_catalog();
        let (work, mods, pkg) = workdir("due");
        let _server = i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.unwrap();
        let c = raw_client(&db).await;
        // a schema change is due: one statement of the kernel's schema is not recorded
        let stmt = i3cm_store::schema::statements(i3cm_store::schema::SYSTEM)
            .into_iter()
            .find(|s| s.contains("search_state ADD COLUMN IF NOT EXISTS last_error"))
            .expect("the statement adding search_state.last_error");
        let (cr, h) = (&c, ensure::hash(&stmt));
        let hr = &h;
        let forget = move || async move {
            cr.batch_execute("ALTER TABLE search_state DROP COLUMN IF EXISTS last_error").await.unwrap();
            cr.execute("DELETE FROM schema_state WHERE hash=$1", &[hr]).await.unwrap();
        };
        let column = move || async move {
            cr.query_one(
                "SELECT count(*) FROM information_schema.columns WHERE table_name='search_state' AND column_name='last_error'",
                &[],
            )
            .await
            .unwrap()
            .get::<_, i64>(0)
                == 1
        };
        let busy = |e: &anyhow::Error| e.downcast_ref::<i3cm_core::BaseError>().map(|b| b.error_id.clone());
        forget().await;

        // the store, against a build that holds `search_state` throughout: three tries, then
        // database.schema_busy instead of hanging
        let build = start_build(&db).await;
        let t = Instant::now();
        let e = tokio::time::timeout(Duration::from_secs(90), i3cm_server::connect_with(&db, &cat, Some(&mods), 2))
            .await
            .expect("a due schema change against a busy server does not hang")
            .err()
            .expect("a due schema change against a busy server fails");
        assert_eq!(busy(&e).as_deref(), Some("database.schema_busy"), "{e:#}");
        assert!(t.elapsed() < Duration::from_secs(60), "the busy schema change took {:?}", t.elapsed());
        // the installer as well, and it installs nothing
        let t = Instant::now();
        let e = tokio::time::timeout(Duration::from_secs(90), install_with(&db, &cat, &mods, &pkg, &dev()))
            .await
            .expect("the install does not hang")
            .expect_err("the install fails against a busy server");
        assert_eq!(busy(&e).as_deref(), Some("database.schema_busy"), "{e:#}");
        assert!(t.elapsed() < Duration::from_secs(60), "the busy install took {:?}", t.elapsed());
        let n: i64 = c.query_one("SELECT count(*) FROM module_install WHERE name='test'", &[]).await.unwrap().get(0);
        assert_eq!(n, 0);
        assert!(!mods.join("test.json").exists());
        build.batch_execute("ROLLBACK").await.unwrap();
        assert!(!column().await);

        // the installer tries the whole install again: the build ends during its second try
        let build = start_build(&db).await;
        let (url, c2, m2, p2) = (db.clone(), cat.clone(), mods.clone(), pkg.clone());
        let t = Instant::now();
        let task = tokio::spawn(async move { install_with(&url, &c2, &m2, &p2, &dev()).await.map_err(|e| format!("{e:#}")) });
        tokio::time::sleep(Duration::from_secs(7)).await;
        build.batch_execute("COMMIT").await.unwrap();
        let r = tokio::time::timeout(Duration::from_secs(60), task).await.expect("the install ends").unwrap();
        assert!(!r.unwrap().unchanged, "installed on a later try");
        assert!(t.elapsed() > Duration::from_secs(5), "it waited for the build");
        assert!(column().await, "the due statement ran with the install");
        let lt: String = c.query_one("SHOW lock_timeout", &[]).await.unwrap().get(0);
        assert_eq!(lt, "0");

        // on an idle database a store open applies a due change and records it
        forget().await;
        i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.unwrap();
        assert!(column().await, "the due statement ran");
        assert!(!ensure::due(&c, std::slice::from_ref(&stmt)).await.unwrap(), "and was recorded");
        let _ = std::fs::remove_dir_all(&work);
    });
}

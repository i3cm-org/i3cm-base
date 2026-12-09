//! The schema setup at every open runs only statements not applied yet: a command line or a
//! second server opening a current database takes no table locks, so it neither waits for nor
//! deadlocks with a running server.

use i3cm_server::EmbeddedDb;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

/// A database of an embedded server, stopped when the test ends.
async fn db_named(name: &str) -> (EmbeddedDb, String) {
    let db = EmbeddedDb::start(None).await.expect("embedded postgres");
    let url = db.database(name).await.unwrap();
    (db, url)
}

/// A server's search index build holds `search_state` and then reads `object`, in one transaction.
/// Opening the store a second time (as every command line does) and installing a module beside it
/// take no table locks on a current schema: neither waits nor deadlocks. A schema change still runs
/// once it is due; against the busy build it fails fast with `database.schema_busy`, and on an idle
/// database it is applied.
#[test]
fn opening_and_installing_next_to_a_running_index_build_neither_waits_nor_deadlocks() {
    use i3cm_server::install::{install_with, Trust};
    use std::time::{Duration, Instant};
    rt().block_on(async {
        let (_pg, db) = db_named("schema_ensure_test").await;
        let cat = i3cm_server::default_catalog();
        let root = root();
        let work = std::env::temp_dir().join(format!("i3cm-schema-ensure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).unwrap();
        let mods = work.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        // the running server: the schema is current
        let _server = i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.unwrap();
        // the index build: holds `search_state`, then reads `object`
        let mut build = raw_client(&db).await;
        let tx = build.transaction().await.unwrap();
        tx.execute("UPDATE search_state SET done=done", &[]).await.unwrap();
        tx.query("SELECT id FROM object ORDER BY id LIMIT 1", &[]).await.unwrap();
        // a command line opens the store
        let t = Instant::now();
        let open = tokio::time::timeout(Duration::from_secs(20), i3cm_server::connect_with(&db, &cat, Some(&mods), 2)).await;
        assert!(matches!(open, Ok(Ok(_))), "the second open neither waits nor fails: {:?}", open.map(|r| r.err()));
        assert!(t.elapsed() < Duration::from_secs(4), "the second open took {:?}", t.elapsed());
        // and installs a module: its own tables are new, nothing else is touched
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
        let dev = Trust::build("", &[], "", None, true);
        let t = Instant::now();
        let r = tokio::time::timeout(Duration::from_secs(20), install_with(&db, &cat, &mods, &work.join("dist/test-0.1.0.tar.gz"), &dev)).await;
        let r = r.expect("the install does not wait for the index build").unwrap();
        assert!(!r.unchanged);
        assert!(t.elapsed() < Duration::from_secs(4), "the install took {:?}", t.elapsed());
        // the index build goes on reading and commits
        tx.query("SELECT id FROM object ORDER BY id LIMIT 1", &[]).await.unwrap();
        tx.execute("UPDATE search_state SET done=done", &[]).await.unwrap();
        tx.commit().await.unwrap();
        // opening with the installed module: its statements were recorded by the install
        let c = raw_client(&db).await;
        let before: i64 = c.query_one("SELECT count(*) FROM schema_state", &[]).await.unwrap().get(0);
        i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.unwrap();
        let after: i64 = c.query_one("SELECT count(*) FROM schema_state", &[]).await.unwrap().get(0);
        assert_eq!(before, after, "nothing left to apply after the install");

        // a schema change is due: one statement of the kernel's schema is not recorded
        let stmt = i3cm_store::schema::statements(i3cm_store::schema::SYSTEM)
            .into_iter()
            .find(|s| s.contains("search_state ADD COLUMN IF NOT EXISTS last_error"))
            .expect("the statement adding search_state.last_error");
        c.batch_execute("ALTER TABLE search_state DROP COLUMN last_error").await.unwrap();
        c.execute("DELETE FROM schema_state WHERE hash=$1", &[&i3cm_store::schema_ensure::hash(&stmt)]).await.unwrap();
        // against the busy index build it fails fast instead of hanging
        let tx = build.transaction().await.unwrap();
        tx.execute("UPDATE search_state SET done=done", &[]).await.unwrap();
        tx.query("SELECT id FROM object ORDER BY id LIMIT 1", &[]).await.unwrap();
        let t = Instant::now();
        let e = tokio::time::timeout(Duration::from_secs(60), i3cm_server::connect_with(&db, &cat, Some(&mods), 2))
            .await
            .expect("a due schema change against a busy server does not hang")
            .err()
            .expect("a due schema change against a busy server fails");
        let id = e.downcast_ref::<i3cm_core::BaseError>().map(|b| b.error_id.clone());
        assert_eq!(id.as_deref(), Some("database.schema_busy"), "{e:#}");
        assert!(t.elapsed() < Duration::from_secs(40), "the busy schema change took {:?}", t.elapsed());
        tx.query("SELECT id FROM object ORDER BY id LIMIT 1", &[]).await.unwrap();
        tx.rollback().await.unwrap();
        // on an idle database it is applied and recorded
        i3cm_server::connect_with(&db, &cat, Some(&mods), 2).await.unwrap();
        let col: i64 = c
            .query_one("SELECT count(*) FROM information_schema.columns WHERE table_name='search_state' AND column_name='last_error'", &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(col, 1, "the due statement ran");
        let rec: bool = c.query_one("SELECT EXISTS (SELECT 1 FROM schema_state WHERE hash=$1)", &[&i3cm_store::schema_ensure::hash(&stmt)]).await.unwrap().get(0);
        assert!(rec, "and was recorded");
        let _ = std::fs::remove_dir_all(&work);
    });
}

/// A plain connection beside the store's pool.
async fn raw_client(url: &str) -> tokio_postgres::Client {
    let (c, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    c
}

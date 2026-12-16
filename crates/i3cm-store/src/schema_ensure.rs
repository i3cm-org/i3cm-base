//! Bringing the database schema to a list of statements without touching a current one.
//!
//! A DDL statement takes a table lock even when it changes nothing: `ALTER TABLE … ADD COLUMN IF
//! NOT EXISTS`, `ALTER … SET`, `DROP INDEX IF EXISTS` and `CREATE INDEX IF NOT EXISTS` all lock
//! their table, most of them exclusively. Run at every open, they queue behind the transactions of
//! a running server and can deadlock with them (an index build that holds `search_state` and reads
//! `object`). So every statement that ran is recorded by its fingerprint in `schema_state`, and
//! only the statements not recorded run: opening a current database runs no DDL, so it takes no
//! exclusive table lock.
//!
//! The fingerprint is taken of the statement without its comment lines and with its whitespace
//! normalised: a comment edit is no schema change. Any other edit of a recorded statement makes it
//! a new statement, which runs once more. A statement that an earlier version undid by a later
//! `DROP INDEX` does not come back that way: a pending `CREATE INDEX x` or `DROP INDEX x` is
//! skipped (and recorded) when a later statement of the list on the same index is recorded
//! already (see [`index_key`]).
//!
//! Statements that do run hold the advisory lock of migrations, so two openers (several
//! containers starting at once, a command line next to a server) apply them one after the other;
//! the lock is waited for at most [`ADVISORY_TIMEOUT_SECS`]. Each statement waits at most
//! [`LOCK_TIMEOUT_SECS`] for its table lock; one that does not get it in time, or loses a deadlock,
//! fails with `database.schema_busy`. Where statements run one by one ([`Mode::Locked`]) each runs
//! with its record in a transaction of its own and is tried [`ATTEMPTS`] times, pausing between
//! tries without holding a table lock; inside a caller's transaction ([`Mode::Transaction`]) the
//! first failure ends it, and the caller repeats the whole transaction.

use crate::context::db;
use i3cm_core::{BaseError, Result};
use std::collections::HashSet;
use tokio_postgres::GenericClient;

/// The advisory lock every schema change and one-time migration holds.
pub const MIGRATION_LOCK: i64 = 4711;
/// Seconds a schema statement waits for the lock on its table.
pub const LOCK_TIMEOUT_SECS: u64 = 5;
/// Seconds an opener waits for the advisory lock of migrations held by another one.
pub const ADVISORY_TIMEOUT_SECS: u64 = 60;
/// Tries of a schema statement (or of a whole install) that did not get its table lock in time.
pub const ATTEMPTS: u32 = 3;

/// The table of the records, in the schema unqualified names resolve to.
const STATE_TABLE: &str = "to_regclass(current_schema() || '.schema_state')";

/// How the statements run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// One by one, each with its record in a transaction of its own; the connection holds the
    /// advisory lock already (a session lock) and is in no transaction.
    Locked,
    /// Inside the caller's transaction: the transaction takes the advisory lock when something is
    /// to run. A statement that does not get its table lock in time aborts the transaction; the
    /// caller repeats it from the start ([`is_retryable`]).
    Transaction,
}

/// The statement as its fingerprint sees it: without comment lines, whitespace collapsed.
pub fn normalize(stmt: &str) -> String {
    stmt.lines().filter(|l| !l.trim_start().starts_with("--")).flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
}

/// The fingerprint a statement is recorded under.
pub fn hash(stmt: &str) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(normalize(stmt).as_bytes()))
}

/// The fingerprint earlier versions recorded for a whole schema: the kernel's script and the
/// catalog's statements, as they are written.
pub fn whole_hash(system: &str, ddl: &[String]) -> String {
    let mut h = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut h, system.as_bytes());
    for stmt in ddl {
        sha2::Digest::update(&mut h, stmt.as_bytes());
    }
    hex::encode(sha2::Digest::finalize(h))
}

/// The index a plain `CREATE [UNIQUE] INDEX` or `DROP INDEX` statement creates or drops.
pub fn index_key(stmt: &str) -> Option<String> {
    let n = normalize(stmt);
    let rest = [
        "CREATE UNIQUE INDEX IF NOT EXISTS ",
        "CREATE INDEX IF NOT EXISTS ",
        "CREATE UNIQUE INDEX ",
        "CREATE INDEX ",
        "DROP INDEX IF EXISTS ",
        "DROP INDEX ",
    ]
    .iter()
    .find_map(|p| n.strip_prefix(p))?;
    let name = rest.split([' ', ';', ',']).next()?.trim_matches('"');
    (!name.is_empty() && !name.eq_ignore_ascii_case("CONCURRENTLY")).then(|| name.to_string())
}

/// An index a statement creates inside an exception handler (it may leave it out): such a
/// statement is recorded only when the index exists afterwards.
fn guarded_index(stmt: &str) -> Option<String> {
    let n = normalize(stmt);
    if !n.contains("EXCEPTION WHEN") {
        return None;
    }
    let at = n.find("CREATE UNIQUE INDEX IF NOT EXISTS ")? + "CREATE UNIQUE INDEX IF NOT EXISTS ".len();
    n[at..].split([' ', ';']).next().map(|s| s.trim_matches('"').to_string()).filter(|s| !s.is_empty())
}

/// Whether any of the statements is not recorded yet (to run, or to record as superseded).
pub async fn due<C: GenericClient>(c: &C, stmts: &[String]) -> Result<bool> {
    let (run, superseded) = plan(c, stmts).await?;
    Ok(!run.is_empty() || !superseded.is_empty())
}

/// The statements to run, in their order, with their fingerprints (those not recorded, less those
/// a later recorded statement on the same index supersedes), and the fingerprints of the
/// superseded ones (to be recorded without running).
type Plan = (Vec<(String, String)>, Vec<String>);

async fn plan<C: GenericClient>(c: &C, stmts: &[String]) -> Result<Plan> {
    let all: Vec<(String, String)> = stmts.iter().map(|s| (s.clone(), hash(s))).collect();
    let have: bool = c.query_one(&format!("SELECT {STATE_TABLE} IS NOT NULL"), &[]).await.map_err(db)?.get(0);
    let applied: HashSet<String> = if have {
        let hashes: Vec<&str> = all.iter().map(|(_, h)| h.as_str()).collect();
        c.query("SELECT hash FROM schema_state WHERE hash = ANY($1)", &[&hashes]).await.map_err(db)?.iter().map(|r| r.get(0)).collect()
    } else {
        HashSet::new()
    };
    let mut run = vec![];
    let mut superseded = vec![];
    for (i, (stmt, h)) in all.iter().enumerate() {
        if applied.contains(h) {
            continue;
        }
        let later = index_key(stmt)
            .is_some_and(|k| all[i + 1..].iter().any(|(s, lh)| applied.contains(lh) && index_key(s).as_deref() == Some(k.as_str())));
        if later {
            superseded.push(h.clone());
        } else {
            run.push((stmt.clone(), h.clone()));
        }
    }
    Ok((run, superseded))
}

/// Record the statements as applied when `schema_state` holds the fingerprint an earlier version
/// recorded for this whole schema (`whole`, see [`whole_hash`]); returns whether it did. The caller
/// holds the advisory lock and found statements pending.
pub async fn adopt<C: GenericClient>(c: &C, whole: &str, stmts: &[String]) -> Result<bool> {
    let have: bool = c.query_one(&format!("SELECT {STATE_TABLE} IS NOT NULL"), &[]).await.map_err(db)?.get(0);
    if !have || !c.query_one("SELECT EXISTS (SELECT 1 FROM schema_state WHERE hash=$1)", &[&whole]).await.map_err(db)?.get::<_, bool>(0) {
        return Ok(false);
    }
    let hashes: Vec<String> = stmts.iter().map(|s| hash(s)).collect();
    c.execute("INSERT INTO schema_state (hash) SELECT unnest($1::text[]) ON CONFLICT DO NOTHING", &[&hashes]).await.map_err(db)?;
    Ok(true)
}

/// Take the advisory lock of migrations for the rest of the caller's transaction, waiting at most
/// [`ADVISORY_TIMEOUT_SECS`].
pub async fn lock_xact<C: GenericClient>(c: &C) -> Result<()> {
    c.batch_execute(&format!("SET LOCAL lock_timeout = '{ADVISORY_TIMEOUT_SECS}s'")).await.map_err(db)?;
    let r = c.execute("SELECT pg_advisory_xact_lock($1)", &[&MIGRATION_LOCK]).await;
    r.map_err(advisory_error)?;
    c.batch_execute("SET LOCAL lock_timeout = DEFAULT").await.map_err(db)?;
    Ok(())
}

/// Take the advisory lock of migrations for the session, waiting at most
/// [`ADVISORY_TIMEOUT_SECS`]. The caller releases it, or closes the connection on any other exit.
pub async fn lock_session<C: GenericClient>(c: &C) -> Result<()> {
    c.batch_execute(&format!("SET lock_timeout = '{ADVISORY_TIMEOUT_SECS}s'")).await.map_err(db)?;
    let r = c.execute("SELECT pg_advisory_lock($1)", &[&MIGRATION_LOCK]).await;
    c.batch_execute("RESET lock_timeout").await.map_err(db)?;
    r.map_err(advisory_error)?;
    Ok(())
}

fn advisory_error(e: tokio_postgres::Error) -> BaseError {
    if busy(&e) {
        return BaseError::conflict(
            "database.schema_busy",
            format!("another server or command has been changing the schema for over {ADVISORY_TIMEOUT_SECS} seconds"),
        )
        .with("waitedFor", "migration lock")
        .hint(HINT);
    }
    db(e)
}

const HINT: &str = "try again when the servers of the database are idle, or stop them for the upgrade";

/// Whether an error is a schema change that waited too long for its table lock: the whole
/// transaction may be tried again.
pub fn is_retryable(e: &BaseError) -> bool {
    e.error_id == "database.schema_busy" && e.params.get("waitedFor").and_then(|v| v.as_str()) == Some("table")
}

/// Run the statements not applied yet and record them; returns how many ran.
pub async fn ensure<C: GenericClient>(c: &C, stmts: &[String], mode: Mode) -> Result<usize> {
    let (mut todo, mut superseded) = plan(c, stmts).await?;
    if todo.is_empty() && superseded.is_empty() {
        return Ok(0);
    }
    if mode == Mode::Transaction {
        lock_xact(c).await?;
        // another opener may have applied them while this one waited for the lock
        (todo, superseded) = plan(c, stmts).await?;
        if todo.is_empty() && superseded.is_empty() {
            return Ok(0);
        }
    }
    c.batch_execute("CREATE TABLE IF NOT EXISTS schema_state (hash text PRIMARY KEY, applied_at timestamptz NOT NULL DEFAULT now())")
        .await
        .map_err(db)?;
    if !superseded.is_empty() {
        c.execute("INSERT INTO schema_state (hash) SELECT unnest($1::text[]) ON CONFLICT DO NOTHING", &[&superseded]).await.map_err(db)?;
    }
    match mode {
        Mode::Locked => {
            for (stmt, h) in &todo {
                run_alone(c, stmt, h).await?;
            }
        }
        Mode::Transaction => {
            c.batch_execute(&format!("SET LOCAL lock_timeout = '{LOCK_TIMEOUT_SECS}s'")).await.map_err(db)?;
            for (stmt, h) in &todo {
                match c.batch_execute(stmt).await {
                    Ok(()) => record(c, stmt, h).await?,
                    Err(e) if busy(&e) => return Err(busy_error(stmt, &e)),
                    Err(e) => return Err(db(e).with("statement", short(stmt))),
                }
            }
            c.batch_execute("SET LOCAL lock_timeout = DEFAULT").await.map_err(db)?;
        }
    }
    Ok(todo.len())
}

/// One statement and its record in a transaction of their own, tried [`ATTEMPTS`] times; between
/// tries no table lock is held.
async fn run_alone<C: GenericClient>(c: &C, stmt: &str, h: &str) -> Result<()> {
    let mut attempt = 1;
    loop {
        c.batch_execute(&format!("BEGIN; SET LOCAL lock_timeout = '{LOCK_TIMEOUT_SECS}s'")).await.map_err(db)?;
        let e = match c.batch_execute(stmt).await {
            Ok(()) => {
                if let Err(err) = record(c, stmt, h).await {
                    let _ = c.batch_execute("ROLLBACK").await;
                    return Err(err);
                }
                c.batch_execute("COMMIT").await.map_err(db)?;
                return Ok(());
            }
            Err(e) => e,
        };
        let _ = c.batch_execute("ROLLBACK").await;
        if !busy(&e) {
            return Err(db(e).with("statement", short(stmt)));
        }
        if attempt >= ATTEMPTS {
            tracing::warn!(tries = ATTEMPTS, statement = %short(stmt), "a schema change did not get its table lock: giving up");
            return Err(busy_error(stmt, &e));
        }
        tracing::warn!(attempt, of = ATTEMPTS, statement = %short(stmt), "a schema change waited too long for its table lock; trying again");
        tokio::time::sleep(std::time::Duration::from_secs(u64::from(attempt))).await;
        attempt += 1;
    }
}

/// Record a statement that ran; one that creates an index inside an exception handler only when
/// the index exists (it may have left it out; the next open tries again).
async fn record<C: GenericClient>(c: &C, stmt: &str, h: &str) -> Result<()> {
    if let Some(ix) = guarded_index(stmt) {
        let made: bool =
            c.query_one("SELECT to_regclass(current_schema() || '.' || quote_ident($1)) IS NOT NULL", &[&ix]).await.map_err(db)?.get(0);
        if !made {
            return Ok(());
        }
    }
    c.execute("INSERT INTO schema_state (hash) VALUES ($1) ON CONFLICT DO NOTHING", &[&h]).await.map_err(db)?;
    Ok(())
}

/// The lock timeout ran out, or the statement lost a deadlock.
fn busy(e: &tokio_postgres::Error) -> bool {
    e.as_db_error().is_some_and(|d| d.code().code() == "55P03" || d.code().code() == "40P01")
}

fn short(stmt: &str) -> String {
    let s = normalize(stmt);
    match s.char_indices().nth(160) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s,
    }
}

fn busy_error(stmt: &str, e: &tokio_postgres::Error) -> BaseError {
    BaseError::conflict(
        "database.schema_busy",
        format!("a schema change did not get the lock on its table within {LOCK_TIMEOUT_SECS} seconds: a running server holds it"),
    )
    .with("statement", short(stmt))
    .with("detail", e.as_db_error().map(|d| d.message().to_string()).unwrap_or_else(|| e.to_string()))
    .with("waitedFor", "table")
    .hint(HINT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_ignore_comments_and_spacing_but_tell_statements_apart() {
        assert_eq!(hash("CREATE TABLE a (x int);\n"), hash("  CREATE TABLE a\n   (x int);"));
        assert_eq!(hash("-- why\nCREATE TABLE a (x int);"), hash("-- why, better said\n  -- and more\nCREATE TABLE a (x int);"));
        assert_ne!(hash("CREATE TABLE a (x int);"), hash("CREATE TABLE a (y int);"));
        assert_eq!(hash("x").len(), 64);
        // the earlier whole fingerprint is of the text as written
        assert_ne!(whole_hash("-- a\nX;", &[]), whole_hash("-- b\nX;", &[]));
    }

    #[test]
    fn index_statements_name_their_index() {
        assert_eq!(
            index_key("CREATE INDEX IF NOT EXISTS object_state_room ON object_state (tenant_id);").as_deref(),
            Some("object_state_room")
        );
        assert_eq!(index_key("-- c\nCREATE UNIQUE INDEX x_cur ON x (a)").as_deref(), Some("x_cur"));
        assert_eq!(index_key("DROP INDEX IF EXISTS object_state_room;").as_deref(), Some("object_state_room"));
        assert_eq!(index_key("CREATE TABLE t (x int)"), None);
        assert_eq!(index_key("DO $$ BEGIN CREATE UNIQUE INDEX IF NOT EXISTS c ON t (a); END $$"), None);
        assert_eq!(
            guarded_index("DO $$ BEGIN CREATE UNIQUE INDEX IF NOT EXISTS config_one_ab ON t (tenant_id) WHERE valid_to IS NULL; EXCEPTION WHEN unique_violation THEN NULL; END $$").as_deref(),
            Some("config_one_ab")
        );
        assert_eq!(guarded_index("CREATE UNIQUE INDEX IF NOT EXISTS a ON t (x)"), None);
    }

    #[test]
    fn long_statements_are_cut_for_the_error() {
        let s = "x".repeat(500);
        assert_eq!(short(&s).chars().count(), 161);
        assert_eq!(short(" ALTER TABLE t\n  ADD COLUMN c int; "), "ALTER TABLE t ADD COLUMN c int;");
    }
}

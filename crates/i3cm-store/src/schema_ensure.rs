//! Bringing the database schema to a list of statements without touching a current one.
//!
//! A DDL statement takes a table lock even when it changes nothing: `ALTER TABLE … ADD COLUMN IF
//! NOT EXISTS`, `ALTER … SET`, `DROP INDEX IF EXISTS` and `CREATE INDEX IF NOT EXISTS` all lock
//! their table, most of them exclusively. Run at every open, they queue behind the transactions of
//! a running server and can deadlock with them (an index build that holds `search_state` and reads
//! `object`). So every statement that ran is recorded by its hash in `schema_state`, and only the
//! statements not recorded run: opening a current database reads `schema_state` and takes no other
//! table lock.
//!
//! Statements that do run hold the advisory lock of migrations, so two openers (several
//! containers starting at once, a command line next to a server) do not race, and each waits at
//! most [`LOCK_TIMEOUT_SECS`] for its table lock. A statement that does not get it in time, or
//! loses a deadlock, is tried again [`ATTEMPTS`] times in all; then the open fails with
//! `database.schema_busy` instead of hanging.

use crate::context::db;
use i3cm_core::{BaseError, Result};
use std::collections::HashSet;
use tokio_postgres::GenericClient;

/// The advisory lock every schema change and one-time migration holds.
pub const MIGRATION_LOCK: i64 = 4711;
/// Seconds a schema statement waits for the lock on its table.
pub const LOCK_TIMEOUT_SECS: u64 = 5;
/// Tries of a schema statement that did not get its table lock in time.
pub const ATTEMPTS: u32 = 3;

/// How the statements run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Each on its own (autocommit); the connection holds the advisory lock already.
    Locked,
    /// Inside the caller's transaction: the transaction takes the advisory lock when something is
    /// to run, and each statement runs under a savepoint (so a statement that waited too long can
    /// be tried again).
    Transaction,
}

/// The fingerprint a statement is recorded under.
pub fn hash(stmt: &str) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(stmt.trim().as_bytes()))
}

/// The statements not applied yet, in their order, with their fingerprints.
pub async fn pending<C: GenericClient>(c: &C, stmts: &[String]) -> Result<Vec<(String, String)>> {
    let all: Vec<(String, String)> = stmts.iter().map(|s| (s.clone(), hash(s))).collect();
    let have: bool = c.query_one("SELECT to_regclass('schema_state') IS NOT NULL", &[]).await.map_err(db)?.get(0);
    if !have {
        return Ok(all);
    }
    let hashes: Vec<&str> = all.iter().map(|(_, h)| h.as_str()).collect();
    let applied: HashSet<String> = c.query("SELECT hash FROM schema_state WHERE hash = ANY($1)", &[&hashes]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
    Ok(all.into_iter().filter(|(_, h)| !applied.contains(h)).collect())
}

/// Record the statements as applied when `schema_state` holds the fingerprint of the whole schema
/// an earlier version recorded (`whole`) for exactly these statements; returns whether it did. The
/// caller holds the advisory lock.
pub async fn adopt<C: GenericClient>(c: &C, whole: &str, stmts: &[String]) -> Result<bool> {
    if pending(c, stmts).await?.is_empty() {
        return Ok(false);
    }
    // a database without `schema_state` has nothing to adopt
    let have: bool = c.query_one("SELECT to_regclass('schema_state') IS NOT NULL", &[]).await.map_err(db)?.get(0);
    if !have || !c.query_one("SELECT EXISTS (SELECT 1 FROM schema_state WHERE hash=$1)", &[&whole]).await.map_err(db)?.get::<_, bool>(0) {
        return Ok(false);
    }
    let hashes: Vec<String> = stmts.iter().map(|s| hash(s)).collect();
    c.execute("INSERT INTO schema_state (hash) SELECT unnest($1::text[]) ON CONFLICT DO NOTHING", &[&hashes]).await.map_err(db)?;
    Ok(true)
}

/// Take the advisory lock of migrations for the rest of the caller's transaction.
pub async fn lock_xact<C: GenericClient>(c: &C) -> Result<()> {
    c.execute("SELECT pg_advisory_xact_lock($1)", &[&MIGRATION_LOCK]).await.map_err(db)?;
    Ok(())
}

/// Run the statements not applied yet and record them; returns how many ran.
pub async fn ensure<C: GenericClient>(c: &C, stmts: &[String], mode: Mode) -> Result<usize> {
    if pending(c, stmts).await?.is_empty() {
        return Ok(0);
    }
    if mode == Mode::Transaction {
        lock_xact(c).await?;
    }
    // another opener may have applied them while this one waited for the lock
    let todo = pending(c, stmts).await?;
    if todo.is_empty() {
        return Ok(0);
    }
    let local = if mode == Mode::Transaction { "LOCAL " } else { "" };
    c.batch_execute(&format!("SET {local}lock_timeout = '{LOCK_TIMEOUT_SECS}s'")).await.map_err(db)?;
    let res = run(c, &todo, mode).await;
    let reset = c.batch_execute(&format!("SET {local}lock_timeout = DEFAULT")).await;
    let n = res?;
    reset.map_err(db)?;
    Ok(n)
}

async fn run<C: GenericClient>(c: &C, todo: &[(String, String)], mode: Mode) -> Result<usize> {
    let tx = mode == Mode::Transaction;
    c.batch_execute("CREATE TABLE IF NOT EXISTS schema_state (hash text PRIMARY KEY, applied_at timestamptz NOT NULL DEFAULT now())").await.map_err(db)?;
    for (stmt, h) in todo {
        let mut attempt = 1;
        loop {
            if tx {
                c.batch_execute("SAVEPOINT schema_ensure").await.map_err(db)?;
            }
            match c.batch_execute(stmt).await {
                Ok(()) => {
                    if tx {
                        c.batch_execute("RELEASE SAVEPOINT schema_ensure").await.map_err(db)?;
                    }
                    break;
                }
                Err(e) if busy(&e) => {
                    if tx {
                        c.batch_execute("ROLLBACK TO SAVEPOINT schema_ensure; RELEASE SAVEPOINT schema_ensure").await.map_err(db)?;
                    }
                    if attempt >= ATTEMPTS {
                        return Err(busy_error(stmt, &e));
                    }
                    tracing::warn!(attempt, statement = %short(stmt), "a schema change waited too long for its table lock; trying again");
                    tokio::time::sleep(std::time::Duration::from_secs(u64::from(attempt))).await;
                    attempt += 1;
                }
                Err(e) => return Err(db(e).with("statement", short(stmt))),
            }
        }
        c.execute("INSERT INTO schema_state (hash) VALUES ($1) ON CONFLICT DO NOTHING", &[h]).await.map_err(db)?;
    }
    Ok(todo.len())
}

/// The lock timeout ran out, or the statement lost a deadlock.
fn busy(e: &tokio_postgres::Error) -> bool {
    e.as_db_error().is_some_and(|d| d.code().code() == "55P03" || d.code().code() == "40P01")
}

fn short(stmt: &str) -> String {
    let s = stmt.trim();
    match s.char_indices().nth(160) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

fn busy_error(stmt: &str, e: &tokio_postgres::Error) -> BaseError {
    BaseError::conflict(
        "database.schema_busy",
        format!("a schema change did not get the lock on its table within {LOCK_TIMEOUT_SECS} seconds ({ATTEMPTS} tries): a running server holds it"),
    )
    .with("statement", short(stmt))
    .with("detail", e.as_db_error().map(|d| d.message().to_string()).unwrap_or_else(|| e.to_string()))
    .hint("try again when the servers of the database are idle, or stop them for the upgrade")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_ignore_surrounding_space_and_tell_statements_apart() {
        assert_eq!(hash("CREATE TABLE a (x int);\n"), hash("  CREATE TABLE a (x int);"));
        assert_ne!(hash("CREATE TABLE a (x int);"), hash("CREATE TABLE a (y int);"));
        assert_eq!(hash("x").len(), 64);
    }

    #[test]
    fn long_statements_are_cut_for_the_error() {
        let s = "x".repeat(500);
        assert_eq!(short(&s).chars().count(), 161);
        assert_eq!(short(" ALTER TABLE t ADD COLUMN c int; "), "ALTER TABLE t ADD COLUMN c int;");
    }
}

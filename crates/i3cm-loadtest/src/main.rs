//! Load test: ledger accounts, accountants with their own logins, journal entries created
//! concurrently by the accountants, then navigation over the date fields.
//!
//! `i3cm-loadtest --embedded` starts PostgreSQL and the server in-process;
//! `i3cm-loadtest --server URL --token TOKEN` uses a running server (admin token).
//!
//! `--wiki N` measures the full-text search instead: N mails with a searchable subject and a
//! text from a generated corpus (Zipf-distributed words, log-normal lengths) and N documents
//! without either are written, then the search is read (`--read-requests`), and with
//! `--mixed-seconds` searches and writes run together (`--write-ratio`). Embedded, it uses the
//! catalog with the kernel's test module `sample`.
//!
//! `--rooms catalog|build|measure|run` is the gauge of reading and writing in rooms (profile
//! `rooms`, see `rooms.rs`): three tenant sizes, three readers, ten queries, parts, the pages of
//! the user interface and the write cases; `run` does all three steps on an embedded database.

mod rooms;

use anyhow::{Context, Result};
use chrono::{Duration as CDur, NaiveDate};
use clap::Parser;
use i3cm_client::{Client, ListQuery, Order, SearchQuery};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Parser, Clone)]
#[command(name = "i3cm-loadtest", about = "Load test for the i3cm REST API (accounting example)")]
struct Args {
    /// Start embedded PostgreSQL and the server in this process
    #[arg(long)]
    embedded: bool,
    #[arg(long)]
    server: Option<String>,
    /// Admin token (with --server)
    #[arg(long, env = "I3CM_TOKEN", hide_env_values = true)]
    token: Option<String>,
    #[arg(long, default_value_t = 1000)]
    accounts: usize,
    #[arg(long, default_value_t = 100_000)]
    entries: usize,
    #[arg(long, default_value_t = 45)]
    accountants: usize,
    /// Parallel requests
    #[arg(long, default_value_t = 45)]
    concurrency: usize,
    /// Journal entries per order
    #[arg(long, default_value_t = 1)]
    batch: usize,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Repeated-read benchmark: requests per query (0 = off), after a tenth of that as warm-up
    #[arg(long, default_value_t = 0)]
    read_requests: usize,
    /// Parallel clients in the read benchmark
    #[arg(long, default_value_t = 8)]
    read_concurrency: usize,
    /// Full-text search instead of accounting: objects of each kind to write (0 = off)
    #[arg(long, default_value_t = 0)]
    wiki: usize,
    /// Words in the corpus of the search test
    #[arg(long, default_value_t = 50_000)]
    vocabulary: usize,
    /// Mean words per text (log-normal)
    #[arg(long, default_value_t = 300)]
    words: usize,
    /// With --wiki: seconds of mixed searching and writing (0 = off)
    #[arg(long, default_value_t = 0)]
    mixed_seconds: u64,
    /// Share of writes in the mixed run
    #[arg(long, default_value_t = 0.2)]
    write_ratio: f64,
    /// Parallel sessions in the mixed run
    #[arg(long, default_value_t = 50)]
    mixed_sessions: usize,
    /// Profile `rooms`: `catalog`, `build`, `measure`, or `run` (all three, embedded database)
    #[arg(long)]
    rooms: Option<String>,
    /// Profile `rooms`: tenant size (small, medium, large)
    #[arg(long, default_value = "small")]
    size: String,
    /// Profile `rooms`: database of the state (built or copied from its dump)
    #[arg(long, env = "I3CM_LOADTEST_DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    /// Profile `rooms`: the gauge catalog (written by `catalog`, read by the others)
    #[arg(long, default_value = "rooms-catalog.json")]
    catalog: std::path::PathBuf,
    /// Profile `rooms`: the state file (written by `build`, read by `measure`)
    #[arg(long, default_value = "rooms-state.json")]
    state: std::path::PathBuf,
    /// Profile `rooms`: results, one JSON line appended per measurement
    #[arg(long, default_value = "rooms.jsonl")]
    out: std::path::PathBuf,
    /// Profile `rooms`: requests per case, after `--warmup`
    #[arg(long, default_value_t = 2000)]
    requests: usize,
    #[arg(long, default_value_t = 200)]
    warmup: usize,
    /// Profile `rooms`: only cases whose key (`size.reader.case`) contains one of these
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// Profile `rooms`: `case=ms`, a `pg_sleep` of that length before each request of the case
    #[arg(long, value_delimiter = ',')]
    probe: Vec<String>,
    /// Profile `rooms`: the parts cases in every size, not only the medium one
    #[arg(long)]
    parts_everywhere: bool,
    /// Profile `rooms`: seconds after which a slow case stops early (at least --min-requests)
    #[arg(long, default_value_t = 90)]
    case_budget: u64,
    #[arg(long, default_value_t = 30)]
    min_requests: usize,
    /// Profile `rooms`: a label stored with the result (the state, the session, the pass)
    #[arg(long, default_value = "")]
    label: String,
}

struct Stats {
    lat: Mutex<Vec<Duration>>,
}

fn pct(v: &mut [Duration], p: f64) -> Duration {
    if v.is_empty() {
        return Duration::ZERO;
    }
    v.sort();
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

async fn timed<T, F: std::future::Future<Output = std::result::Result<T, i3cm_client::ClientError>>>(label: &str, f: F) -> Result<T> {
    let t = Instant::now();
    let r = f.await.with_context(|| label.to_string())?;
    println!("  {:<58} {:>8.1} ms", label, t.elapsed().as_secs_f64() * 1000.0);
    Ok(r)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(step) = args.rooms.clone() {
        return rooms_main(&args, &step).await;
    }
    let mut _keep = None;
    let mut _store: Option<i3cm_server::i3cm_store::Store> = None;
    let (base, token) = if args.embedded {
        println!("starting embedded PostgreSQL and server ...");
        let db = i3cm_server::EmbeddedDb::start(None).await?;
        let url = db.database("loadtest").await?;
        let catalog = if args.wiki > 0 { i3cm_server::test_catalog() } else { i3cm_server::default_catalog() };
        let store = i3cm_server::connect(&url, &catalog, (args.concurrency + args.mixed_sessions + 8).max(16)).await?;
        let init = store.init_tenant("loadtest", "admin").await.map_err(|e| anyhow::anyhow!("{e}"))?;
        let (addr, task) = i3cm_server::serve(store.clone(), "127.0.0.1:0".parse()?).await?;
        _store = Some(store);
        _keep = Some((db, task));
        (format!("http://{addr}"), init.token)
    } else {
        (args.server.clone().context("--server or --embedded")?, args.token.clone().context("--token")?)
    };
    let admin = Client::new(&base, &token);
    if args.wiki > 0 {
        let r = wiki(&args, &admin, _store.as_ref()).await;
        if let Some((db, task)) = _keep {
            task.abort();
            db.stop().await?;
        }
        return r;
    }
    // fibu is not mandatory: activate it (an already active module answers without change)
    admin.post_value("/modules/fibu/activate", &json!({})).await.context("activate fibu")?;
    let rooms = admin.rooms().await?;
    let fibu = *rooms.get("fibu").context("module room fibu missing")?;
    let mut rng = StdRng::seed_from_u64(args.seed);

    // accountants
    let t0 = Instant::now();
    let mut o = Order::new();
    o.create("g", None, json!({"base:Group": {"name": format!("accountants-{}", Uuid::new_v4().simple())}}));
    let group = admin.order(&o).await?.created["g"];
    admin.assign("fibu:accountant", group).await?;
    let mut accountants: Vec<(Uuid, Client)> = vec![];
    for chunk in (0..args.accountants).collect::<Vec<_>>().chunks(15) {
        let mut o = Order::new();
        for i in chunk {
            let p = format!("p{i}");
            let m = format!("m{i}");
            let login = format!("acc{i:02}-{}", &Uuid::new_v4().simple().to_string()[..6]);
            o.create(
                &p,
                None,
                json!({"base:Person": {"firstName": "Accountant", "lastName": format!("No. {i}")}, "base:PersonAccount": {"login": login}}),
            );
            o.create(&m, None, json!({"base:GroupMembership": {}}));
            o.link("base:GroupMembership.group", m.as_str(), group).link("base:GroupMembership.member", m.as_str(), p.as_str());
        }
        let r = admin.order(&o).await?;
        for i in chunk {
            let id = r.created[&format!("p{i}")];
            let tok = admin.create_token(id).await?;
            accountants.push((id, admin.with_token(&tok)));
        }
    }
    println!("{} accountants with logins in {:.1} s", accountants.len(), t0.elapsed().as_secs_f64());

    // ledger accounts
    let t0 = Instant::now();
    let kinds = ["asset", "liability", "equity", "expense", "revenue"];
    let mut ledger: Vec<Uuid> = vec![];
    for chunk in (0..args.accounts).collect::<Vec<_>>().chunks(100) {
        let mut o = Order::new();
        for i in chunk {
            o.create(&format!("a{i}"), Some(fibu), json!({"fibu:LedgerAccount": {"number": format!("{}", 10000 + i), "name": format!("Account {}", 10000 + i), "kind": kinds[i % kinds.len()]}}));
        }
        let r = admin.order(&o).await?;
        ledger.extend(chunk.iter().map(|i| r.created[&format!("a{i}")]));
    }
    println!("{} ledger accounts in {:.1} s", ledger.len(), t0.elapsed().as_secs_f64());

    // journal entries
    let start = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    let plan: Vec<(NaiveDate, usize, usize, i64)> = (0..args.entries)
        .map(|_| {
            (
                start + CDur::days(rng.random_range(0..730)),
                rng.random_range(0..ledger.len()),
                rng.random_range(0..ledger.len()),
                rng.random_range(100..1_000_000),
            )
        })
        .collect();
    let plan = Arc::new(plan);
    let ledger = Arc::new(ledger);
    let accountants = Arc::new(accountants);
    let next = Arc::new(AtomicUsize::new(0));
    let errors = Arc::new(AtomicUsize::new(0));
    let stats = Arc::new(Stats { lat: Mutex::new(Vec::with_capacity(args.entries / args.batch + 1)) });
    let t0 = Instant::now();
    let mut tasks = vec![];
    for w in 0..args.concurrency {
        let (plan, ledger, accountants, next, errors, stats) =
            (plan.clone(), ledger.clone(), accountants.clone(), next.clone(), errors.clone(), stats.clone());
        let batch = args.batch;
        tasks.push(tokio::spawn(async move {
            let client = &accountants[w % accountants.len()].1;
            loop {
                let first = next.fetch_add(batch, Ordering::Relaxed);
                if first >= plan.len() {
                    break;
                }
                let mut o = Order::new();
                for n in first..(first + batch).min(plan.len()) {
                    let (date, a, b, cents) = plan[n];
                    let amount = format!("{}.{:02}", cents / 100, cents % 100);
                    let e = format!("e{n}");
                    o.create(&e, Some(fibu), json!({"fibu:JournalEntry": {"documentDate": date.to_string(), "postingDate": date.to_string(), "documentNumber": format!("B-{n:06}"), "fiscalYear": 2025 + (date.format("%Y").to_string() == "2026") as i32}}));
                    for (side, acc) in [("debit", a), ("credit", b)] {
                        let l = format!("{e}{side}");
                        o.create(&l, Some(fibu), json!({"fibu:JournalLine": {"side": side, "amount": {"amount": amount, "currency": "EUR"}}}));
                        o.link("fibu:JournalLine.entry", l.as_str(), e.as_str()).link("fibu:JournalLine.account", l.as_str(), ledger[acc]);
                    }
                }
                let t = Instant::now();
                match client.order(&o).await {
                    Ok(_) => stats.lat.lock().unwrap().push(t.elapsed()),
                    Err(e) => {
                        if errors.fetch_add(1, Ordering::Relaxed) < 5 {
                            eprintln!("order failed: {e}");
                        }
                    }
                }
                if first % 10_000 < batch && first > 0 {
                    println!("  ... {first} entries");
                }
            }
        }));
    }
    for t in tasks {
        t.await?;
    }
    let secs = t0.elapsed().as_secs_f64();
    let mut lat = stats.lat.lock().unwrap().clone();
    let write_summary = json!({
        "entries_per_s": args.entries as f64 / secs,
        "p50_ms": pct(&mut lat, 0.5).as_secs_f64() * 1000.0,
        "p95_ms": pct(&mut lat, 0.95).as_secs_f64() * 1000.0,
        "p99_ms": pct(&mut lat, 0.99).as_secs_f64() * 1000.0,
        "errors": errors.load(Ordering::Relaxed),
    });
    println!(
        "{} journal entries ({} lines) by {} accountants in {:.1} s: {:.0} entries/s; order latency p50 {:.1} ms, p95 {:.1} ms, p99 {:.1} ms; errors {}",
        args.entries,
        args.entries * 2,
        accountants.len(),
        secs,
        args.entries as f64 / secs,
        pct(&mut lat, 0.5).as_secs_f64() * 1000.0,
        pct(&mut lat, 0.95).as_secs_f64() * 1000.0,
        pct(&mut lat, 0.99).as_secs_f64() * 1000.0,
        errors.load(Ordering::Relaxed)
    );

    if let (Some(store), true) = (&_store, std::env::var("I3CM_LOADTEST_NO_ANALYZE").is_err()) {
        let t = Instant::now();
        store.client().await.map_err(|e| anyhow::anyhow!("{e}"))?.batch_execute("ANALYZE").await?;
        println!("ANALYZE in {:.1} s", t.elapsed().as_secs_f64());
    }
    // navigation over the date fields, as one of the accountants
    let nav = &accountants[0].1;
    println!("navigation as accountant No. 0:");
    let years = timed("years (postingDate)", nav.group_counts("fibu:JournalEntry", "postingDate", "year", None, None)).await?;
    for y in &years {
        println!("    {} {:>7}", y.key, y.count);
    }
    let y = years.iter().max_by_key(|g| g.count).context("no entries")?;
    let months = timed(
        &format!("months of {}", y.key),
        nav.group_counts("fibu:JournalEntry", "postingDate", "month", Some(&format!("{}-01-01", y.key)), Some(&format!("{}-12-31", y.key))),
    )
    .await?;
    let m = months.iter().max_by_key(|g| g.count).unwrap();
    println!("    {} months, busiest {} with {}", months.len(), m.key, m.count);
    let last = NaiveDate::parse_from_str(&format!("{}-01", m.key), "%Y-%m-%d")?.checked_add_months(chrono::Months::new(1)).unwrap()
        - CDur::days(1);
    let days = timed(
        &format!("days of {}", m.key),
        nav.group_counts("fibu:JournalEntry", "postingDate", "day", Some(&format!("{}-01", m.key)), Some(&last.to_string())),
    )
    .await?;
    let d = days.iter().max_by_key(|g| g.count).unwrap();
    println!("    {} days, busiest {} with {}", days.len(), d.key, d.count);
    let q = ListQuery { attr: Some("postingDate".into()), eq: Some(d.key.clone()), limit: Some(100), ..Default::default() };
    let day = timed(&format!("entries of {}", d.key), nav.list("fibu:JournalEntry", &q)).await?;
    println!("    first: {}", day.first().map(|s| s.display_name.as_str()).unwrap_or("-"));
    let q = ListQuery {
        attr: Some("postingDate".into()),
        from: Some(format!("{}-01", m.key)),
        to: Some(last.to_string()),
        limit: Some(100),
        offset: Some(100),
        ..Default::default()
    };
    timed(&format!("entries of {}, page 2 (100..199)", m.key), nav.list("fibu:JournalEntry", &q)).await?;
    let e = day.first().context("empty day")?.id;
    let entry = timed("open entry", nav.get_object(e, None)).await?;
    let lines = timed("its lines (end `lines`)", nav.ends(e, "lines", 10, 0)).await?;
    let acc = timed("account of first line (end `account`)", nav.ends(lines[0].id, "account", 10, 0)).await?;
    println!("    {} -> {} -> {}", entry.display_name("fibu:JournalEntry").unwrap_or(""), lines[0].display_name, acc[0].display_name);
    let acc_lines = timed("lines of that account, first 50 (end `lines`)", nav.ends(acc[0].id, "lines", 50, 0)).await?;
    println!("    {} lines shown", acc_lines.len());
    let q = ListQuery { attr: Some("documentNumber".into()), eq: Some("B-000042".into()), ..Default::default() };
    timed("find by document number", nav.list("fibu:JournalEntry", &q)).await?;
    // the version list needs the right `history` from 0.12.4 on, which the accountants lack
    if let Err(err) = timed("versions of entry", nav.versions(e)).await {
        println!("  versions of entry: {err:#}");
    }
    let mut creators = BTreeSet::new();
    for s in day.iter().take(50) {
        if let Some(c) = nav.get_object(s.id, None).await?.created_by {
            creators.insert(c);
        }
    }
    println!("    the {} entries of {} were created by {} different accountants", day.len().min(50), d.key, creators.len());
    if args.read_requests > 0 {
        let reads = read_bench(&admin, nav, fibu, e, acc[0].id, &d.key, args.read_requests, args.read_concurrency).await?;
        println!("BENCH {}", json!({"write": write_summary, "read": reads}));
    }
    if let Some((db, task)) = _keep {
        task.abort();
        db.stop().await?;
    }
    Ok(())
}

/// The steps of the profile `rooms`.
async fn rooms_main(args: &Args, step: &str) -> Result<()> {
    let size = rooms::Size::by_name(&args.size)?;
    let modules_dir = std::env::temp_dir().join(format!("i3cm-loadtest-rooms-{}", std::process::id()));
    if step == "catalog" || step == "run" {
        rooms::catalog(&args.catalog, &modules_dir)?;
        let _ = std::fs::remove_dir_all(&modules_dir);
        if step == "catalog" {
            return Ok(());
        }
    }
    let mut embedded = None;
    let url = match (&args.database_url, step) {
        (Some(u), _) => u.clone(),
        (None, "run") => {
            let db = i3cm_server::EmbeddedDb::start(None).await?;
            let u = db.database("rooms").await?;
            embedded = Some(db);
            u
        }
        _ => anyhow::bail!("--database-url (or I3CM_LOADTEST_DATABASE_URL) is needed for {step}"),
    };
    let store = i3cm_server::connect(&url, &args.catalog, 48).await?;
    if let Ok(db) = store.client().await {
        // the database time of the write cases; needs `shared_preload_libraries = pg_stat_statements`
        if let Err(e) = db.batch_execute("CREATE EXTENSION IF NOT EXISTS pg_stat_statements").await {
            eprintln!("pg_stat_statements not available, database times are left at 0: {e}");
        }
    }
    let state = if step == "build" || step == "run" {
        let tenant = format!("bench-{}", size.name);
        let init = store.init_tenant(&tenant, "admin").await.map_err(|e| anyhow::anyhow!("{e}"))?;
        let (addr, _task) = i3cm_server::serve(store.clone(), "127.0.0.1:0".parse()?).await?;
        let admin = Client::new(&format!("http://{addr}"), &init.token);
        ready(&admin).await?;
        let st = rooms::build(&admin, &store, size, &tenant, args.seed).await?;
        std::fs::write(&args.state, serde_json::to_vec_pretty(&st)?)?;
        println!("state written to {} after {:.0} s", args.state.display(), st.build_seconds);
        if step == "build" {
            return Ok(());
        }
        st
    } else if step == "measure" {
        serde_json::from_slice(&std::fs::read(&args.state).with_context(|| args.state.display().to_string())?)?
    } else {
        anyhow::bail!("--rooms {step}: catalog, build, measure or run");
    };
    let (addr, _task) = i3cm_server::serve(store.clone(), "127.0.0.1:0".parse()?).await?;
    let base = format!("http://{addr}");
    ready(&Client::new(&base, &state.readers["admin"].token)).await?;
    let probe = args
        .probe
        .iter()
        .map(|p| {
            let (k, v) = p.split_once('=').context("--probe case=ms")?;
            Ok((k.to_string(), v.parse::<f64>()?))
        })
        .collect::<Result<Vec<_>>>()?;
    let opts = rooms::Opts {
        requests: args.requests,
        warmup: args.warmup,
        conc: args.read_concurrency,
        only: args.only.clone(),
        probe,
        parts_everywhere: args.parts_everywhere,
        budget: Duration::from_secs(args.case_budget),
        min_requests: args.min_requests,
    };
    let load_before = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let t0 = Instant::now();
    let mut r = rooms::measure(&base, &store, &state, &opts).await?;
    r["meta"] = json!({"kernel": env!("CARGO_PKG_VERSION"), "rev": std::env::var("I3CM_REV").unwrap_or_default(), "size": state.size, "label": args.label,
        "at": chrono::Utc::now().to_rfc3339(), "seconds": t0.elapsed().as_secs_f64(), "requests": args.requests, "warmup": args.warmup, "clients": args.read_concurrency,
        "load_before": load_before.trim(), "load_after": std::fs::read_to_string("/proc/loadavg").unwrap_or_default().trim(), "probe": args.probe});
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&args.out)?;
    writeln!(f, "{}", serde_json::to_string(&r)?)?;
    println!("result appended to {}", args.out.display());
    if let Some(db) = embedded {
        db.stop().await?;
    }
    Ok(())
}

/// Waits until the server answers (a tenant still syncing its modules answers 503).
async fn ready(c: &Client) -> Result<()> {
    let t = Instant::now();
    loop {
        match c.rooms().await {
            Ok(_) => return Ok(()),
            Err(e) if t.elapsed() < Duration::from_secs(300) => {
                if t.elapsed().as_secs().is_multiple_of(30) {
                    eprintln!("waiting for the server: {e}");
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(e) => return Err(anyhow::anyhow!("server not ready: {e}")),
        }
    }
}

/// One read query of the benchmark, run against a client.
type Query = Arc<dyn Fn(Client) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>> + Send + Sync>;

fn query<F, Fut>(f: F) -> Query
where
    F: Fn(Client) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    Arc::new(move |c| Box::pin(f(c)))
}

/// Runs each read query `n` times (after `n / 10` warm-up requests) with `conc` parallel clients and
/// reports p50, p95 and p99 of the latency per query and reader.
#[allow(clippy::too_many_arguments)]
async fn read_bench(
    admin: &Client,
    acct: &Client,
    fibu: Uuid,
    entry: Uuid,
    account: Uuid,
    day: &str,
    n: usize,
    conc: usize,
) -> Result<serde_json::Value> {
    let day = day.to_string();
    let queries: Vec<(&str, Query)> = vec![
        (
            "get_object",
            query(move |c: Client| async move {
                c.get_object(entry, None).await?;
                Ok(())
            }),
        ),
        (
            "list_page1",
            query(|c: Client| async move {
                c.list("fibu:JournalEntry", &ListQuery { limit: Some(100), ..Default::default() }).await?;
                Ok(())
            }),
        ),
        (
            "list_page10",
            query(|c: Client| async move {
                c.list("fibu:JournalEntry", &ListQuery { limit: Some(100), offset: Some(900), ..Default::default() }).await?;
                Ok(())
            }),
        ),
        (
            "list_where",
            query(move |c: Client| {
                let day = day.clone();
                async move {
                    c.list(
                        "fibu:JournalEntry",
                        &ListQuery { attr: Some("postingDate".into()), eq: Some(day), limit: Some(100), ..Default::default() },
                    )
                    .await?;
                    Ok(())
                }
            }),
        ),
        (
            "ends_entry_lines",
            query(move |c: Client| async move {
                c.ends(entry, "lines", 10, 0).await?;
                Ok(())
            }),
        ),
        (
            "ends_account_lines",
            query(move |c: Client| async move {
                c.ends(account, "lines", 50, 0).await?;
                Ok(())
            }),
        ),
        (
            "room_objects",
            query(move |c: Client| async move {
                c.room_objects(fibu, 100, 0).await?;
                Ok(())
            }),
        ),
        (
            "group_years",
            query(|c: Client| async move {
                c.group_counts("fibu:JournalEntry", "postingDate", "year", None, None).await?;
                Ok(())
            }),
        ),
    ];
    let mut out = serde_json::Map::new();
    for (reader, client) in [("admin", admin), ("accountant", acct)] {
        for (name, q) in &queries {
            for (phase, count) in [("warm", n / 10), ("measure", n)] {
                let next = Arc::new(AtomicUsize::new(0));
                let lat = Arc::new(Mutex::new(Vec::with_capacity(count)));
                let mut tasks = vec![];
                for _ in 0..conc {
                    let (next, lat, q, c) = (next.clone(), lat.clone(), q.clone(), client.clone());
                    tasks.push(tokio::spawn(async move {
                        while next.fetch_add(1, Ordering::Relaxed) < count {
                            let t = Instant::now();
                            q(c.clone()).await?;
                            lat.lock().unwrap().push(t.elapsed());
                        }
                        Ok::<_, anyhow::Error>(())
                    }));
                }
                for t in tasks {
                    t.await??;
                }
                if phase == "measure" {
                    let mut v = lat.lock().unwrap().clone();
                    let (p50, p95, p99) = (pct(&mut v, 0.5), pct(&mut v, 0.95), pct(&mut v, 0.99));
                    println!(
                        "  read {reader:<10} {name:<20} p50 {:>7.2} ms  p95 {:>7.2} ms  p99 {:>7.2} ms",
                        p50.as_secs_f64() * 1e3,
                        p95.as_secs_f64() * 1e3,
                        p99.as_secs_f64() * 1e3
                    );
                    out.insert(
                        format!("{reader}.{name}"),
                        json!({"p50_ms": p50.as_secs_f64() * 1e3, "p95_ms": p95.as_secs_f64() * 1e3, "p99_ms": p99.as_secs_f64() * 1e3}),
                    );
                }
            }
        }
    }
    Ok(serde_json::Value::Object(out))
}

/// A corpus: `vocabulary` made-up words, drawn with a Zipf distribution (exponent 1), so a few
/// words are very common and most are rare.
struct Corpus {
    words: Vec<String>,
    /// cumulative weights
    cum: Vec<f64>,
}

impl Corpus {
    fn new(n: usize, rng: &mut StdRng) -> Corpus {
        const SYL: [&str; 24] = [
            "ka", "lo", "mi", "ne", "ru", "sa", "te", "vo", "ber", "dan", "fel", "gor", "hin", "jun", "kel", "lar", "mon", "nor", "pel",
            "quin", "ros", "sel", "tor", "wen",
        ];
        let mut seen = BTreeSet::new();
        let mut words = vec![];
        while words.len() < n {
            let k = rng.random_range(2..5);
            let w: String = (0..k).map(|_| SYL[rng.random_range(0..SYL.len())]).collect();
            if seen.insert(w.clone()) {
                words.push(w);
            }
        }
        let mut cum = Vec::with_capacity(n);
        let mut t = 0.0;
        for i in 0..n {
            t += 1.0 / (i as f64 + 1.0);
            cum.push(t);
        }
        Corpus { words, cum }
    }

    fn word(&self, rng: &mut StdRng) -> &str {
        let x = rng.random_range(0.0..*self.cum.last().unwrap());
        let i = self.cum.partition_point(|c| *c < x);
        &self.words[i.min(self.words.len() - 1)]
    }

    /// A text of log-normally distributed length around `mean` words.
    fn text(&self, rng: &mut StdRng, mean: usize) -> String {
        // Box-Muller: a standard normal value, sigma 0.8
        let (u1, u2): (f64, f64) = (rng.random_range(1e-9..1.0), rng.random_range(0.0..1.0));
        let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
        let n = ((mean as f64).ln() - 0.32 + 0.8 * z).exp().clamp(5.0, 20_000.0) as usize;
        let mut out = String::with_capacity(n * 8);
        for i in 0..n {
            if i > 0 {
                out.push(if i % 12 == 0 { '\n' } else { ' ' });
            }
            out.push_str(self.word(rng));
        }
        out
    }
}

/// Writes `n` orders with `conc` workers; `make(i)` builds order `i`. Returns the summary.
async fn write_phase(
    label: &str,
    client: &Client,
    n: usize,
    conc: usize,
    make: Arc<dyn Fn(usize) -> Order + Send + Sync>,
) -> Result<serde_json::Value> {
    let next = Arc::new(AtomicUsize::new(0));
    let errors = Arc::new(AtomicUsize::new(0));
    let lat = Arc::new(Mutex::new(Vec::with_capacity(n)));
    let t0 = Instant::now();
    let mut tasks = vec![];
    for _ in 0..conc {
        let (next, errors, lat, make, c) = (next.clone(), errors.clone(), lat.clone(), make.clone(), client.clone());
        tasks.push(tokio::spawn(async move {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    break;
                }
                let o = make(i);
                let t = Instant::now();
                match c.order(&o).await {
                    Ok(_) => lat.lock().unwrap().push(t.elapsed()),
                    Err(e) => {
                        if errors.fetch_add(1, Ordering::Relaxed) < 5 {
                            eprintln!("order failed: {e}");
                        }
                    }
                }
            }
        }));
    }
    for t in tasks {
        t.await?;
    }
    let secs = t0.elapsed().as_secs_f64();
    let mut v = lat.lock().unwrap().clone();
    let (p50, p95, p99) = (pct(&mut v, 0.5), pct(&mut v, 0.95), pct(&mut v, 0.99));
    println!(
        "write {label:<8} {n} orders in {secs:.1} s: {:.0}/s; p50 {:.1} ms, p95 {:.1} ms, p99 {:.1} ms; errors {}",
        n as f64 / secs,
        p50.as_secs_f64() * 1e3,
        p95.as_secs_f64() * 1e3,
        p99.as_secs_f64() * 1e3,
        errors.load(Ordering::Relaxed)
    );
    Ok(
        json!({"per_s": n as f64 / secs, "p50_ms": p50.as_secs_f64() * 1e3, "p95_ms": p95.as_secs_f64() * 1e3, "p99_ms": p99.as_secs_f64() * 1e3, "errors": errors.load(Ordering::Relaxed)}),
    )
}

/// The full-text search test: writes with and without searchable data, search timings, a mixed run.
async fn wiki(args: &Args, admin: &Client, store: Option<&i3cm_server::i3cm_store::Store>) -> Result<()> {
    let mut rng = StdRng::seed_from_u64(args.seed);
    let corpus = Arc::new(Corpus::new(args.vocabulary, &mut rng));
    let n = args.wiki;
    // the texts are made up front, so making them does not count
    let t0 = Instant::now();
    let texts: Arc<Vec<(String, String)>> = Arc::new(
        (0..n)
            .map(|_| {
                let subject = (0..4).map(|_| corpus.word(&mut rng).to_string()).collect::<Vec<_>>().join(" ");
                (subject, corpus.text(&mut rng, args.words))
            })
            .collect(),
    );
    let bytes: usize = texts.iter().map(|(_, t)| t.len()).sum();
    println!("corpus: {} words, {n} texts, {:.1} MiB in {:.1} s", args.vocabulary, bytes as f64 / 1048576.0, t0.elapsed().as_secs_f64());
    // a reader who sees only documents: the search filters by rights
    let mut o = Order::new();
    o.create(
        "p",
        None,
        json!({"base:Person": {"lastName": "reader"}, "base:PersonAccount": {"login": format!("reader-{}", Uuid::new_v4().simple())}}),
    );
    let reader_id = admin.order(&o).await?.created["p"];
    let reader = admin.with_token(&admin.create_token(reader_id).await?);
    let plain = write_phase(
        "plain",
        admin,
        n,
        args.concurrency,
        Arc::new(|i: usize| {
            let mut o = Order::new();
            o.create("d", None, json!({"sample:Document": {"title": format!("document {i}")}}));
            o
        }),
    )
    .await?;
    let t = texts.clone();
    let text = write_phase("text", admin, n, args.concurrency, Arc::new(move |i: usize| {
        let (subject, body) = &t[i];
        let mut o = Order::new();
        let day = 1 + i % 28;
        o.create("m", None, json!({"sample:Mail": {"receivedAt": format!("2026-11-{day:02}T10:00:00Z"), "sender": "a@example.org", "subject": subject}}));
        o.text("m", "mail.md", body);
        o
    }))
    .await?;
    if let Some(store) = store {
        store.client().await.map_err(|e| anyhow::anyhow!("{e}"))?.batch_execute("ANALYZE").await?;
        let size = store.index_size().await.map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("index: {size}");
    }
    // queries: a rare word, the most common word, a phrase, a prefix, filtered by type, as a
    // reader without the mails, `grep -w` over one day of mails
    let rare = corpus.words[corpus.words.len() / 2].clone();
    let common = corpus.words[0].clone();
    let phrase = {
        let first = texts[0].1.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        format!("\"{first}\"")
    };
    let prefix = corpus.words[10][..3].to_string();
    let grep_word = corpus.words[200].clone();
    // `all`: the rows of every type count, as before default views (comparable with older runs);
    // `search_default_views` is the default (rows of types with a default view, hits with them)
    let sq = |q: String| SearchQuery { q, all: true, ..Default::default() };
    let cases: Vec<(&str, Client, SearchQuery)> = vec![
        ("search_rare", admin.clone(), sq(rare.clone())),
        ("search_common", admin.clone(), sq(common.clone())),
        ("search_phrase", admin.clone(), sq(phrase)),
        ("search_prefix", admin.clone(), SearchQuery { prefix: true, ..sq(prefix) }),
        ("search_filtered", admin.clone(), SearchQuery { types: Some("sample:Mail".into()), ..sq(rare.clone()) }),
        ("search_restricted", reader.clone(), sq(common.clone())),
        ("search_default_views", admin.clone(), SearchQuery { all: false, ..sq(common.clone()) }),
    ];
    let mut reads = serde_json::Map::new();
    let reqs = args.read_requests.max(1);
    for (name, c, q) in cases {
        let first = c.search(&q).await?;
        let total = first.body.get("total").or(first.body.get("totalAtLeast")).cloned().unwrap_or_default();
        let q = Arc::new(q);
        let r = bench(
            name,
            reqs,
            args.read_concurrency,
            query(move |_c: Client| {
                let (c, q) = (c.clone(), q.clone());
                async move {
                    c.search(&q).await?;
                    Ok(())
                }
            }),
            admin.clone(),
        )
        .await?;
        println!("    {name}: hits {total}");
        reads.insert(name.into(), r);
    }
    let gw = grep_word.clone();
    let r = bench("grep_word", (reqs / 10).max(1), args.read_concurrency, query(move |c: Client| {
        let w = gw.clone();
        async move {
            let v = c.tool("grep", &json!({"paths": ["/sample:mailbox/2026-11-01"], "options": {"recursive": true, "word": true, "filesWithMatches": true, "patterns": [w]}})).await?;
            anyhow::ensure!(v["prefilter"] == "search", "grep did not use the index: {}", v["prefilter"]);
            Ok(())
        }
    }), admin.clone())
    .await?;
    reads.insert("grep_word".into(), r);
    let gw = grep_word.clone();
    let r = bench("grep_trigram", (reqs / 10).max(1), args.read_concurrency, query(move |c: Client| {
        let w = gw.clone();
        async move {
            c.tool("grep", &json!({"paths": ["/sample:mailbox/2026-11-01"], "options": {"recursive": true, "word": true, "filesWithMatches": true, "patterns": [w, "zzzzqqqq"]}})).await?;
            Ok(())
        }
    }), admin.clone())
    .await?;
    reads.insert("grep_trigram".into(), r);
    // default views of mails: 25 and 200 at once, one object, a search page that carries them
    let mut ids: Vec<Uuid> =
        admin.list("sample:Mail", &ListQuery { limit: Some(100), ..Default::default() }).await?.into_iter().map(|s| s.id).collect();
    if let Some(&last) = ids.last() {
        ids.extend(
            admin
                .list("sample:Mail", &ListQuery { limit: Some(100), after: Some(last), ..Default::default() })
                .await?
                .into_iter()
                .map(|s| s.id),
        );
    }
    let ids = Arc::new(ids);
    for (name, k) in [("default_views_25", 25usize), ("default_views_200", 200)] {
        let ids = ids.clone();
        let r = bench(
            name,
            reqs,
            args.read_concurrency,
            query(move |c: Client| {
                let ids = ids.clone();
                async move {
                    c.default_views(&ids[..k.min(ids.len())], false, None).await?;
                    Ok(())
                }
            }),
            admin.clone(),
        )
        .await?;
        reads.insert(name.into(), r);
    }
    let one = ids.first().copied().context("no mails written")?;
    let r = bench(
        "default_view_one",
        reqs,
        args.read_concurrency,
        query(move |c: Client| async move {
            c.get_q_value(&format!("/objects/{one}/default-views"), &[]).await?;
            Ok(())
        }),
        admin.clone(),
    )
    .await?;
    reads.insert("default_view_one".into(), r);
    let mut mixed = serde_json::Value::Null;
    if args.mixed_seconds > 0 {
        mixed = mixed_run(args, admin, corpus.clone(), texts.clone()).await?;
    }
    println!("BENCH {}", json!({"write": {"plain": plain, "text": text}, "read": reads, "mixed": mixed}));
    Ok(())
}

/// Runs `q` `n` times (after `n / 10` warm-up) with `conc` clients; p50, p95, p99.
async fn bench(name: &str, n: usize, conc: usize, q: Query, client: Client) -> Result<serde_json::Value> {
    for (phase, count) in [("warm", n / 10), ("measure", n)] {
        let next = Arc::new(AtomicUsize::new(0));
        let lat = Arc::new(Mutex::new(Vec::with_capacity(count)));
        let mut tasks = vec![];
        for _ in 0..conc {
            let (next, lat, q, c) = (next.clone(), lat.clone(), q.clone(), client.clone());
            tasks.push(tokio::spawn(async move {
                while next.fetch_add(1, Ordering::Relaxed) < count {
                    let t = Instant::now();
                    q(c.clone()).await?;
                    lat.lock().unwrap().push(t.elapsed());
                }
                Ok::<_, anyhow::Error>(())
            }));
        }
        for t in tasks {
            t.await??;
        }
        if phase == "measure" {
            let mut v = lat.lock().unwrap().clone();
            let (p50, p95, p99) = (pct(&mut v, 0.5), pct(&mut v, 0.95), pct(&mut v, 0.99));
            println!(
                "  read {name:<20} p50 {:>7.2} ms  p95 {:>7.2} ms  p99 {:>7.2} ms",
                p50.as_secs_f64() * 1e3,
                p95.as_secs_f64() * 1e3,
                p99.as_secs_f64() * 1e3
            );
            return Ok(json!({"p50_ms": p50.as_secs_f64() * 1e3, "p95_ms": p95.as_secs_f64() * 1e3, "p99_ms": p99.as_secs_f64() * 1e3}));
        }
    }
    unreachable!()
}

/// Searches and writes together for `--mixed-seconds`, `--mixed-sessions` sessions, a share
/// `--write-ratio` of writes (a mail with text, or a changed subject).
async fn mixed_run(args: &Args, admin: &Client, corpus: Arc<Corpus>, texts: Arc<Vec<(String, String)>>) -> Result<serde_json::Value> {
    let until = Instant::now() + Duration::from_secs(args.mixed_seconds);
    let reads = Arc::new(Mutex::new(Vec::new()));
    let writes = Arc::new(Mutex::new(Vec::new()));
    let errors = Arc::new(AtomicUsize::new(0));
    let mut tasks = vec![];
    for s in 0..args.mixed_sessions {
        let (c, corpus, texts, reads, writes, errors) =
            (admin.clone(), corpus.clone(), texts.clone(), reads.clone(), writes.clone(), errors.clone());
        let (ratio, seed) = (args.write_ratio, args.seed + 1000 + s as u64);
        tasks.push(tokio::spawn(async move {
            let mut rng = StdRng::seed_from_u64(seed);
            while Instant::now() < until {
                let write = rng.random_range(0.0..1.0) < ratio;
                let t = Instant::now();
                let r = if write {
                    let (subject, body) = &texts[rng.random_range(0..texts.len())];
                    let mut o = Order::new();
                    o.create(
                        "m",
                        None,
                        json!({"sample:Mail": {"receivedAt": "2026-12-01T10:00:00Z", "sender": "b@example.org", "subject": subject}}),
                    );
                    o.text("m", "mail.md", body);
                    c.order(&o).await.map(|_| ())
                } else {
                    let q = (0..rng.random_range(1..3)).map(|_| corpus.word(&mut rng).to_string()).collect::<Vec<_>>().join(" ");
                    c.search(&SearchQuery { q, ..Default::default() }).await.map(|_| ())
                };
                match r {
                    Ok(()) => (if write { &writes } else { &reads }).lock().unwrap().push(t.elapsed()),
                    Err(e) => {
                        if errors.fetch_add(1, Ordering::Relaxed) < 5 {
                            eprintln!("mixed: {e}");
                        }
                    }
                }
            }
        }));
    }
    for t in tasks {
        t.await?;
    }
    let secs = args.mixed_seconds as f64;
    let sum = |v: &Arc<Mutex<Vec<Duration>>>| {
        let mut v = v.lock().unwrap().clone();
        let n = v.len();
        json!({"per_s": n as f64 / secs, "p50_ms": pct(&mut v, 0.5).as_secs_f64() * 1e3, "p95_ms": pct(&mut v, 0.95).as_secs_f64() * 1e3, "p99_ms": pct(&mut v, 0.99).as_secs_f64() * 1e3})
    };
    let out = json!({"search": sum(&reads), "write": sum(&writes), "errors": errors.load(Ordering::Relaxed), "sessions": args.mixed_sessions, "writeRatio": args.write_ratio});
    println!("mixed {}", out);
    Ok(out)
}

//! What orders cost in database statements when module code reads in its hooks: a module with
//! plans, steps and dependencies (all `@partOf`), many further part types of plans, and hooks that
//! read with `get`, `ends` and `query` (the example component built against 0.13.0, bound by a
//! test catalog). Three shapes of a planning module:
//!
//! 1. removing a step that 60 dependencies need: the operation asks `blockers` twice, then deletes
//!    the dependencies and the step in one order; an after-delete hook on each dependency reads it
//!    and what it names;
//! 2. cloning a step with 20 dependencies: an after-create hook on the step and on each
//!    dependency reads the object and what it names (21 runs);
//! 3. adding the n-th dependency to a plan: a link hook reads the whole plan (`ends` and `get`
//!    over every step and dependency, then all dependencies through `query` with references);
//! 4. detaching a working type (`example:Pending`: no references, no placement rule, a named
//!    filter, an after-detach hook and a transaction hook that each read a little) from a plan
//!    with 2,000 steps, as a plain order.
//!
//! The statements are counted by the server (`pg_stat_statements`), as a field measurement counts
//! them. Each case prints its count and time; the bounds below hold the measured counts with
//! headroom, and the n-th dependency may cost only a small constant more per dependency there is.

use i3cm_server::EmbeddedDb;
use i3cm_store::Store;
use i3cm_store::context::Ctx;
use i3cm_store::order::Order;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use uuid::Uuid;

static DB: OnceLock<String> = OnceLock::new();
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

/// A database of a server with `pg_stat_statements`.
fn db() -> String {
    DB.get_or_init(|| {
        std::thread::spawn(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                let db = EmbeddedDb::start_with(
                    None,
                    &[
                        ("shared_preload_libraries", "pg_stat_statements"),
                        ("pg_stat_statements.max", "20000"),
                        ("pg_stat_statements.track_planning", "on"),
                    ],
                )
                .await
                .expect("embedded postgres");
                let url = db.database("hook_cost").await.unwrap();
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

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn tmp() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("hook-cost-{}", std::process::id()))
}

/// The example component built against 0.13.0 in a directory of its own, and the catalog with
/// the example module plus the planning types and hooks of this test.
fn example() -> &'static (PathBuf, PathBuf) {
    static EX: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    EX.get_or_init(|| {
        let root = root();
        let ex = root.join("examples/example-module");
        // the target directory of the other 0.13.0 builds (cargo locks it while one builds)
        let target = ex.join("ops/target/v13");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v13", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component against 0.13.0 failed");
        let out = tmp();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::copy(target.join("wasm32-wasip2/release/i3cm_example_module.wasm"), out.join("example.wasm")).unwrap();
        let cat = out.join("catalog.json");
        let st = Command::new("node")
            .arg(root.join("tools/typecat/typecat.mjs"))
            .arg(root.join("types"))
            .arg("--module")
            .arg(&ex)
            .arg("--out")
            .arg(&cat)
            .status()
            .expect("node");
        assert!(st.success(), "typecat failed");
        let mut c: Value = serde_json::from_str(&std::fs::read_to_string(&cat).unwrap()).unwrap();
        plan_catalog(&mut c, 14);
        std::fs::write(&cat, c.to_string()).unwrap();
        (cat, out)
    })
}

/// Plans with steps (parts), steps with dependencies (parts) that each need another step, and
/// `extra` further part types of plans no order here writes; the hooks of the three shapes.
fn plan_catalog(c: &mut Value, extra: usize) {
    let ty = |name: &str| {
        let (ns, local) = name.split_once(':').unwrap();
        json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []})
    };
    let reference = |name: &str, holder: &str, end: &str, target: &str, back: &str, part: bool| {
        json!({"name": name, "holder": {"type": holder, "end": end, "min": 0, "max": 1},
            "target": {"type": target, "end": back, "min": 0, "max": null}, "partOf": part, "ordered": false})
    };
    let mut types = vec!["example:Plan".to_string(), "example:Step".into(), "example:Dep".into(), "example:Pending".into()];
    for i in 0..extra {
        types.push(format!("example:PlanExtra{i}"));
    }
    for t in &types {
        c["types"].as_array_mut().unwrap().push(ty(t));
    }
    let refs = c["references"].as_array_mut().unwrap();
    refs.push(reference("example:Step.plan", "example:Step", "plan", "example:Plan", "steps", true));
    refs.push(reference("example:Dep.step", "example:Dep", "step", "example:Step", "deps", true));
    refs.push(reference("example:Dep.needs", "example:Dep", "needs", "example:Step", "neededBy", false));
    for i in 0..extra {
        let t = format!("example:PlanExtra{i}");
        refs.push(reference(&format!("{t}.plan"), &t, "plan", "example:Plan", &format!("extras{i}"), true));
    }
    let ex = c["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
    let writer = ex["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "example:writer").unwrap();
    for t in &types {
        writer["rights"][0]["types"].as_array_mut().unwrap().push(json!(t));
    }
    ex["filters"].as_array_mut().unwrap().push(json!({"name": "example:unpack", "type": "example:Pending", "where": "title != ''"}));
    for op in ["costRead", "costPlan", "costRemove", "costGet"] {
        ex["operations"].as_array_mut().unwrap().push(json!({"name": op, "impersonates": []}));
    }
    let hooks = ex["hooks"].as_array_mut().unwrap();
    hooks.push(json!({"type": "example:Step", "on": "create", "phase": "after", "op": "costRead"}));
    hooks.push(json!({"type": "example:Dep", "on": "create", "phase": "after", "op": "costRead"}));
    hooks.push(json!({"type": "example:Dep", "on": "delete", "phase": "after", "op": "costRead"}));
    hooks.push(json!({"type": "example:Dep", "on": "link", "end": "needs", "phase": "after", "op": "costPlan"}));
    hooks.push(json!({"type": "example:Pending", "on": "detach", "phase": "after", "op": "costGet"}));
    hooks.push(json!({"type": "example:Pending", "phase": "transaction", "op": "costGet"}));
}

struct Env {
    store: Store,
    rt: i3cm_wasm::Runtime,
    tenant: Uuid,
    root: Uuid,
    admin: Uuid,
    /// A person with `example:writer` at the root: the caller of the orders measured.
    user: Uuid,
    /// The connection that reads the counters.
    pg: tokio_postgres::Client,
}

fn order(ops: Vec<Value>) -> Order {
    serde_json::from_value(json!({ "ops": ops })).unwrap()
}

/// What one measured order cost.
#[derive(Clone, Copy, Debug)]
struct Cost {
    statements: i64,
    took: Duration,
}

impl Env {
    async fn new() -> Env {
        let (cat, dir) = example();
        let url = db();
        let data = tmp().join(format!("data-{}", Uuid::new_v4()));
        let store = Store::connect(&url, i3cm_server::load_catalog(cat).unwrap(), 8).await.unwrap().with_files(&data).unwrap();
        let rt = i3cm_server::runtime_with(&store, dir, &i3cm_server::install::Trust { keys: vec![], allow_unsigned: true, bound: vec![] })
            .unwrap();
        let init = store.init_tenant(&format!("h-{}", Uuid::new_v4()), "admin").await.unwrap();
        let (pg, conn) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        pg.batch_execute("CREATE EXTENSION IF NOT EXISTS pg_stat_statements").await.unwrap();
        let admin = store.ctx(init.tenant, init.admin_account).await.unwrap();
        store.activate_module_with(&admin, "example", false).await.unwrap();
        let mut e = Env { store, rt, tenant: init.tenant, root: init.root_room, admin: init.admin_account, user: init.admin_account, pg };
        let r = e
            .run_as(
                init.admin_account,
                vec![
                    json!({"op": "create", "ref": "u", "types": {"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": "u"}}}),
                    json!({"op": "create", "ref": "a", "room": init.root_room.to_string(), "types": {"base:Assignment": {"profile": "example:writer"}}}),
                    json!({"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": "u"}),
                ],
            )
            .await;
        e.user = r["u"];
        // the module's lifecycle hooks run with the first order of the tenant: not measured
        let mut ctx = e.ctx(e.user).await;
        e.rt.execute(&mut ctx, &order(vec![json!({"op": "create", "types": {"example:Plan": {"title": "warm"}}})])).await.unwrap();
        e
    }

    async fn ctx(&self, who: Uuid) -> Ctx {
        self.store.ctx(self.tenant, who).await.unwrap()
    }

    /// Set up with an order without module code (its hooks are what is measured).
    async fn run_as(&self, who: Uuid, ops: Vec<Value>) -> BTreeMap<String, Uuid> {
        let mut ctx = self.ctx(who).await;
        self.store.execute_plain(&mut ctx, &order(ops)).await.unwrap_or_else(|e| panic!("{e:?}")).created
    }

    /// The statements of this database so far, per statement.
    async fn statements(&self) -> BTreeMap<i64, (i64, String, f64)> {
        self.pg
            .query(
                "SELECT queryid, calls, regexp_replace(query, '\\s+', ' ', 'g'), total_exec_time + total_plan_time FROM pg_stat_statements \
                 WHERE dbid = (SELECT oid FROM pg_database WHERE datname = current_database()) AND queryid IS NOT NULL",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), (r.get(1), r.get(2), r.get(3))))
            .collect()
    }

    /// Run `f`: the statements it asked (in all, and the most frequent ones) and its time.
    async fn measure<T>(&self, what: &str, quiet: bool, f: impl std::future::Future<Output = T>) -> (Cost, T) {
        let before = self.statements().await;
        let t = Instant::now();
        let out = f.await;
        let took = t.elapsed();
        let after = self.statements().await;
        let mut diff: Vec<(i64, String, f64)> = after
            .iter()
            .map(|(q, (n, s, ms))| (n - before.get(q).map(|b| b.0).unwrap_or(0), s.clone(), ms - before.get(q).map(|b| b.2).unwrap_or(0.0)))
            .filter(|(n, _, _)| *n > 0)
            .collect();
        diff.sort_by_key(|a| std::cmp::Reverse(a.0));
        // the counter's own read of the statements
        let total: i64 = diff.iter().map(|d| d.0).sum::<i64>() - 1;
        println!("{what}: {total} statements, {} ms", took.as_millis());
        if !quiet {
            for (n, s, ms) in diff.iter().take(15) {
                // the start and the end of the statement: a union over many tables is told apart
                // by its end
                let s = if s.chars().count() > 240 {
                    format!(
                        "{} … {}",
                        s.chars().take(120).collect::<String>(),
                        s.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect::<String>()
                    )
                } else {
                    s.clone()
                };
                println!("  {n:6} {ms:7.1} ms  {s}");
            }
        }
        (Cost { statements: total, took }, out)
    }

    /// A plan in a room of its own with `steps` steps: (plan, room, steps).
    async fn plan(&self, steps: usize) -> (Uuid, Uuid, Vec<Uuid>) {
        let room = self
            .run_as(
                self.admin,
                vec![json!({"op": "create", "ref": "r", "room": self.root.to_string(), "types": {"base:Room": {"name": format!("plan {}", Uuid::new_v4())}}})],
            )
            .await["r"];
        let mut ops = vec![json!({"op": "create", "ref": "p", "room": room.to_string(), "types": {"example:Plan": {"title": "plan"}}})];
        for i in 0..steps {
            ops.push(json!({"op": "create", "ref": format!("s{i}"), "types": {"example:Step": {"title": format!("s{i}")}}}));
            ops.push(json!({"op": "link", "reference": "example:Step.plan", "from": format!("s{i}"), "to": "p"}));
        }
        let r = self.run_as(self.user, ops).await;
        (r["p"], room, (0..steps).map(|i| r[&format!("s{i}")]).collect())
    }

    /// The operations that add `n` dependencies to `step`, each needing `needs`.
    fn deps_ops(&self, step: Uuid, needs: Uuid, n: usize, tag: &str) -> Vec<Value> {
        let mut ops = vec![];
        for i in 0..n {
            let d = format!("{tag}{i}");
            ops.push(json!({"op": "create", "ref": d, "types": {"example:Dep": {"title": d}}}));
            ops.push(json!({"op": "link", "reference": "example:Dep.step", "from": d, "to": step.to_string()}));
            ops.push(json!({"op": "link", "reference": "example:Dep.needs", "from": d, "to": needs.to_string()}));
        }
        ops
    }

    /// `n` dependencies of `step` on `needs`, in orders of up to 10.
    async fn deps(&self, step: Uuid, needs: Uuid, n: usize) {
        let mut done = 0;
        while done < n {
            let k = (n - done).min(10);
            self.run_as(self.user, self.deps_ops(step, needs, k, "d")).await;
            done += k;
        }
    }
}

/// Removing a step that 60 dependencies need (two `blockers`, then the delete of the dependencies
/// and the step, an after-delete hook per dependency), cloning a step with 20 dependencies (an after-create hook per object, 21
/// runs) and adding dependencies one by one to a plan whose link hook reads the whole plan.
#[test]
fn hooks_that_read_cost_a_bounded_number_of_statements() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // every case runs; the failures are reported at the end
        let mut failed: Vec<String> = vec![];
        let mut check = |what: &str, r: Result<(), String>| {
            if let Err(e) = r {
                println!("{what} FAILED: {e}");
                failed.push(format!("{what}: {e}"));
            }
        };
        // 1. remove a step that 60 dependencies (of another step) need
        let e = Env::new().await;
        let (_, _, steps) = e.plan(3).await;
        e.deps(steps[1], steps[0], 60).await;
        let ctx = e.ctx(e.user).await;
        let (remove, r) = e
            .measure(
                "remove a step 60 dependencies need (2 blockers, delete of the 60 and the step, 60 delete hooks)",
                false,
                e.rt.run_op(&ctx, "example", "costRemove", &json!({"id": steps[0].to_string()}), None),
            )
            .await;
        check("remove", r.map(|_| ()).map_err(|e| format!("{e:?}")));

        // 2. clone a step with 20 dependencies, an after-create hook on each new object; the clone links
        // fire the link hooks too, so the after-link hook on `needs` reads the plan once per dependency
        let e = Env::new().await;
        let (_, _, steps) = e.plan(3).await;
        e.deps(steps[0], steps[1], 20).await;
        let mut ctx = e.ctx(e.user).await;
        let o = order(vec![json!({"op": "clone", "id": steps[0].to_string(), "ref": "c"})]);
        let (clone, r) = e.measure("clone a step with 20 dependencies (21 create hooks, 20 link hooks reading the plan)", false, e.rt.execute(&mut ctx, &o)).await;
        check("clone", r.map(|_| ()).map_err(|e| format!("{e:?}")));

        // 3. the n-th dependency of a plan of 10 steps, its link hook reads the whole plan
        let e = Env::new().await;
        let (_, _, steps) = e.plan(10).await;
        let mut add = vec![];
        for n in 1..=40usize {
            let mut ctx = e.ctx(e.user).await;
            let o = order(e.deps_ops(steps[n % 10], steps[(n + 1) % 10], 1, &format!("n{n}_")));
            let loud = n == 1 || n == 40;
            let (c, r) = e.measure(&format!("dependency #{n} (link hook reads the plan)"), !loud, e.rt.execute(&mut ctx, &o)).await;
            check(&format!("dependency #{n}"), r.map(|_| ()).map_err(|e| format!("{e:?}")));
            add.push(c);
        }
        let (first, last) = (add[0], add[39]);

        // 4. detach a working type from a plan with 2,000 steps (in orders of 500)
        let e = Env::new().await;
        let (plan, _, _) = e.plan(0).await;
        e.run_as(e.user, vec![json!({"op": "attach", "id": plan.to_string(), "type": "example:Pending", "values": {"title": "unpack"}})]).await;
        for k in 0..4 {
            let mut ops = vec![];
            for i in 0..500 {
                let s = format!("s{k}_{i}");
                ops.push(json!({"op": "create", "ref": s, "types": {"example:Step": {"title": s}}}));
                ops.push(json!({"op": "link", "reference": "example:Step.plan", "from": s, "to": plan.to_string()}));
            }
            e.run_as(e.user, ops).await;
        }
        // statistics as a database in use has them: without, the plan of a page of an end over
        // the fresh rows may scan them (seconds, the same number of statements)
        e.pg.batch_execute("ANALYZE").await.unwrap();
        let mut ctx = e.ctx(e.user).await;
        let o = order(vec![json!({"op": "detach", "id": plan.to_string(), "type": "example:Pending"})]);
        let (detach, r) = e.measure("detach a working type from a plan with 2,000 steps (2 hooks)", false, e.rt.execute(&mut ctx, &o)).await;
        check("detach", r.map(|_| ()).map_err(|e| format!("{e:?}")));
        let per_dep = (last.statements - first.statements) as f64 / 39.0;
        println!(
            "summary: remove {} statements {} ms; clone {} statements {} ms; dependency #1 {} statements {} ms, #40 {} statements {} ms, {per_dep:.1} more per existing dependency; detach {} statements {} ms",
            remove.statements,
            remove.took.as_millis(),
            clone.statements,
            clone.took.as_millis(),
            first.statements,
            first.took.as_millis(),
            last.statements,
            last.took.as_millis(),
            detach.statements,
            detach.took.as_millis()
        );
        assert!(failed.is_empty(), "{failed:?}");
        // measured (debug build, 2026-12): before host reads were read per page and kept per
        // frame, and before a detach stopped walking the neighbours of the object, remove 16,878
        // statements and module.timeout after 10.1 s; clone 7,659 (4.2 s); dependency #1 413,
        // #40 2,628 (56.8 more per existing dependency); detach 8,230 (4.3 s). After: remove
        // 6,921 (8.9 s), clone 2,242 (1.8 s), dependency #1 171, #40 286 (2.9 more per
        // existing dependency), detach 167 (0.15 s). Since clone links fire link hooks (0.13), clone
        // 4,266 (5.6 s): the 20 link hooks read the plan, about 99 statements each, as dependency #1.
        // A bound is the count after, plus 5 % and 10.
        let within = |what: &str, n: i64, measured: i64| {
            assert!(n <= measured + measured / 20 + 10, "{what}: {n} statements, measured {measured}");
        };
        within("remove", remove.statements, BOUNDS.remove);
        within("clone", clone.statements, BOUNDS.clone);
        within("dependency #1", first.statements, BOUNDS.first);
        within("dependency #40", last.statements, BOUNDS.last);
        within("detach", detach.statements, BOUNDS.detach);
        assert!(per_dep <= BOUNDS.per_dep, "the n-th dependency costs {per_dep:.1} statements more per existing one");
    });
}

/// Statement counts measured, and the growth allowed per existing dependency.
struct Bounds {
    remove: i64,
    clone: i64,
    first: i64,
    last: i64,
    per_dep: f64,
    detach: i64,
}

const BOUNDS: Bounds = Bounds { remove: 6921, clone: 4266, first: 171, last: 286, per_dep: 5.0, detach: 167 };

//! What an order costs in database statements: a project-like order (a room, groups, assignments,
//! memberships, a whole with parts), a clone of a whole with its parts and the delete of a whole
//! with many parts ask a number of statements that grows with the objects they write, not with
//! the number of part references in the catalog nor with the objects already in the tenant.
//!
//! The statements are counted by the server (`pg_stat_statements`, preloaded in this binary's
//! embedded PostgreSQL), as a field measurement would count them.

use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::EmbeddedDb;
use i3cm_store::Store;
use i3cm_store::context::Ctx;
use i3cm_store::order::Order;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Instant;
use uuid::Uuid;

static DB: OnceLock<(String, String)> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>> = std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = std::process::Command::new(&pg_ctl).args(["stop", "-m", "immediate", "-D"]).arg(&data).output();
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// The URLs of two databases of one server with `pg_stat_statements`: one per catalog.
fn dbs() -> (String, String) {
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
                let few = db.database("cost_few").await.unwrap();
                let many = db.database("cost_many").await.unwrap();
                let st = db.pg.settings();
                *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                unsafe { atexit(stop_pg) };
                Box::leak(Box::new(db));
                (few, many)
            })
        })
        .join()
        .unwrap()
    })
    .clone()
}

/// The kernel catalog plus module `pc`: projects with steps and tasks as parts, notes as parts of
/// steps, and `extra` further part types of projects no order here writes (they only make the
/// catalog larger, as the part references of other modules do).
fn model(extra: usize) -> Model {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    let ty = |name: &str| {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null,
            "attributes": [{"name": "title", "vt": {"kind": "string"}, "required": false, "list": false, "indexed": false, "unique": false}],
            "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap()
    };
    let part = |name: &str, holder: &str, end: &str, target: &str, back: &str| {
        serde_json::from_value(json!({"name": name, "holder": {"type": holder, "end": end, "min": 0, "max": 1},
            "target": {"type": target, "end": back, "min": 0, "max": null}, "partOf": true, "ordered": false}))
        .unwrap()
    };
    let mut types = vec!["pc:Project".to_string(), "pc:Step".into(), "pc:Task".into(), "pc:Note".into()];
    for t in &types {
        c.types.push(ty(t));
    }
    c.references.push(part("pc:Step.project", "pc:Step", "project", "pc:Project", "steps"));
    c.references.push(part("pc:Task.project", "pc:Task", "project", "pc:Project", "tasks"));
    c.references.push(part("pc:Note.step", "pc:Note", "step", "pc:Step", "notes"));
    for i in 0..extra {
        let t = format!("pc:Extra{i}");
        c.types.push(ty(&t));
        c.references.push(part(&format!("{t}.project"), &t, "project", "pc:Project", &format!("extras{i}")));
        types.push(t);
    }
    let mut all: Vec<String> = types.clone();
    all.extend(["base:Room", "base:Group", "base:GroupMembership", "base:Assignment"].map(String::from));
    c.modules.push(
        serde_json::from_value(json!({"name": "pc", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "profiles": [
            {"name": "pc:all", "rights": [{"sign": "+", "art": ["*"], "types": all, "room": "root"},
                {"sign": "+", "art": ["read"], "types": ["base:Person", "base:PersonAccount"], "room": "root"}]},
            {"name": "pc:reader", "rights": [{"sign": "+", "art": ["read"], "types": types, "room": "root"}]},
            {"name": "pc:writer", "rights": [{"sign": "+", "art": ["read", "write"], "types": types, "room": "root"}]}
        ]}))
        .unwrap(),
    );
    Model::new(c).unwrap()
}

struct Env {
    store: Store,
    tenant: Uuid,
    root: Uuid,
    /// A person with `pc:all` at the root: the caller of the orders measured.
    user: Uuid,
    /// The tenant's administrator: assigns profiles (no right of a caller's does).
    admin: Uuid,
    /// Persons that become members.
    persons: Vec<Uuid>,
    /// The connection that reads the counters.
    pg: tokio_postgres::Client,
}

fn order(ops: Vec<Value>) -> Order {
    serde_json::from_value(json!({ "ops": ops })).unwrap()
}

impl Env {
    async fn new(url: &str, extra: usize) -> Env {
        let store = Store::connect(url, model(extra), 8)
            .await
            .unwrap()
            .with_files(&std::env::temp_dir().join(format!("i3cm-cost-{}", Uuid::new_v4())))
            .unwrap();
        let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
        let (pg, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        pg.batch_execute("CREATE EXTENSION IF NOT EXISTS pg_stat_statements").await.unwrap();
        let mut e = Env {
            store,
            tenant: init.tenant,
            root: init.root_room,
            user: init.admin_account,
            admin: init.admin_account,
            persons: vec![],
            pg,
        };
        let admin = init.admin_account;
        let mut ops = vec![
            json!({"op": "create", "ref": "u", "types": {"base:Person": {"lastName": "u"}, "base:PersonAccount": {"login": "u"}}}),
            json!({"op": "create", "ref": "a", "room": init.root_room.to_string(), "types": {"base:Assignment": {"profile": "pc:all"}}}),
            json!({"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": "u"}),
        ];
        for i in 0..10 {
            ops.push(json!({"op": "create", "ref": format!("m{i}"), "types": {"base:Person": {"lastName": format!("m{i}")}, "base:PersonAccount": {"login": format!("m{i}")}}}));
        }
        let r = e.run_as(admin, ops).await;
        e.user = r["u"];
        e.admin = admin;
        e.persons = (0..10).map(|i| r[&format!("m{i}")]).collect();
        e
    }

    async fn ctx(&self, who: Uuid) -> Ctx {
        self.store.ctx(self.tenant, who).await.unwrap()
    }

    async fn run_as(&self, who: Uuid, ops: Vec<Value>) -> BTreeMap<String, Uuid> {
        let mut ctx = self.ctx(who).await;
        self.store.execute(&mut ctx, &order(ops)).await.unwrap_or_else(|e| panic!("{e:?}")).created
    }

    /// The statements of this database so far, per statement.
    async fn statements(&self) -> BTreeMap<i64, (i64, String, f64)> {
        self.pg
            .query(
                "SELECT queryid, calls, left(regexp_replace(query, '\\s+', ' ', 'g'), 140), total_exec_time + total_plan_time FROM pg_stat_statements \
                 WHERE dbid = (SELECT oid FROM pg_database WHERE datname = current_database()) AND queryid IS NOT NULL",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), (r.get(1), r.get(2), r.get(3))))
            .collect()
    }

    /// Run `ops` as the user: the statements it asked (in all, and the most frequent ones) and
    /// its time.
    async fn measure(&self, who: Uuid, what: &str, ops: Vec<Value>) -> (i64, std::time::Duration, BTreeMap<String, Uuid>) {
        let mut ctx = self.ctx(who).await;
        let o = order(ops);
        let before = self.statements().await;
        let t = Instant::now();
        let r = self.store.execute(&mut ctx, &o).await.unwrap_or_else(|e| panic!("{what}: {e:?}"));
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
        let exec: f64 = diff.iter().map(|d| d.2).sum();
        println!("{what}: {total} statements, {} ms ({exec:.0} ms planning and executing)", took.as_millis());
        for (n, s, ms) in diff.iter().take(20) {
            println!("  {n:6} {ms:7.1} ms  {s}");
        }
        diff.sort_by(|a, b| b.2.total_cmp(&a.2));
        for (n, s, ms) in diff.iter().take(5) {
            println!("  slowest: {n:6} {ms:7.1} ms  {s}");
        }
        (total, took, r.created)
    }

    /// The operations of one project: a room, the project in it with 10 steps, 6 tasks and 4
    /// notes on steps (20 parts), 3 groups with 10 memberships and, with `assign`, 3 assignments
    /// of them at the room (only an administrator assigns them).
    fn project_ops(&self, k: &str, assign: bool) -> Vec<Value> {
        let room = format!("{k}r");
        let p = format!("{k}p");
        let mut ops = vec![
            json!({"op": "create", "ref": room, "room": self.root.to_string(), "types": {"base:Room": {"name": format!("room {k}")}}}),
            json!({"op": "create", "ref": p, "room": room, "types": {"pc:Project": {"title": k}}}),
        ];
        for i in 0..10 {
            ops.push(json!({"op": "create", "ref": format!("{k}s{i}"), "types": {"pc:Step": {"title": format!("s{i}")}}}));
            ops.push(json!({"op": "link", "reference": "pc:Step.project", "from": format!("{k}s{i}"), "to": p}));
        }
        for i in 0..6 {
            ops.push(json!({"op": "create", "ref": format!("{k}t{i}"), "types": {"pc:Task": {"title": format!("t{i}")}}}));
            ops.push(json!({"op": "link", "reference": "pc:Task.project", "from": format!("{k}t{i}"), "to": p}));
        }
        for i in 0..4 {
            ops.push(json!({"op": "create", "ref": format!("{k}n{i}"), "types": {"pc:Note": {"title": format!("n{i}")}}}));
            ops.push(json!({"op": "link", "reference": "pc:Note.step", "from": format!("{k}n{i}"), "to": format!("{k}s{i}")}));
        }
        for (g, profile) in ["pc:all", "pc:writer", "pc:reader"].iter().enumerate() {
            ops.push(json!({"op": "create", "ref": format!("{k}g{g}"), "room": room, "types": {"base:Group": {"name": format!("{k} group {g}")}}}));
            if assign {
                ops.push(
                    json!({"op": "create", "ref": format!("{k}a{g}"), "room": room, "types": {"base:Assignment": {"profile": profile}}}),
                );
                ops.push(
                    json!({"op": "link", "reference": "base:Assignment.holder", "from": format!("{k}a{g}"), "to": format!("{k}g{g}")}),
                );
            }
        }
        for (i, m) in self.persons.iter().enumerate() {
            ops.push(json!({"op": "create", "ref": format!("{k}m{i}"), "room": room, "types": {"base:GroupMembership": {}}}));
            ops.push(json!({"op": "link", "reference": "base:GroupMembership.group", "from": format!("{k}m{i}"), "to": format!("{k}g{}", i % 3)}));
            ops.push(json!({"op": "link", "reference": "base:GroupMembership.member", "from": format!("{k}m{i}"), "to": m.to_string()}));
        }
        ops
    }

    /// `n` projects as they are, in orders of up to 10.
    async fn seed(&self, n: usize, tag: &str) {
        let mut done = 0;
        while done < n {
            let mut ops = vec![];
            for i in done..(done + 10).min(n) {
                ops.extend(self.project_ops(&format!("{tag}{i}_"), true));
            }
            done = (done + 10).min(n);
            self.run_as(self.admin, ops).await;
        }
    }

    /// A project with `steps` steps (parts) in a room of its own: (project, room).
    async fn whole(&self, k: &str, steps: usize) -> (Uuid, Uuid) {
        let mut ops = vec![
            json!({"op": "create", "ref": "r", "room": self.root.to_string(), "types": {"base:Room": {"name": format!("whole {k}")}}}),
            json!({"op": "create", "ref": "p", "room": "r", "types": {"pc:Project": {"title": k}}}),
        ];
        for i in 0..steps {
            let (t, r) = if i % 3 == 2 { ("pc:Task", "pc:Task.project") } else { ("pc:Step", "pc:Step.project") };
            ops.push(json!({"op": "create", "ref": format!("s{i}"), "types": {t: {"title": format!("s{i}")}}}));
            ops.push(json!({"op": "link", "reference": r, "from": format!("s{i}"), "to": "p"}));
        }
        let r = self.run_as(self.user, ops).await;
        (r["p"], r["r"])
    }
}

/// One project order, one clone of a whole with 7 parts and one delete of a whole with 70 parts:
/// their statements and times.
struct Costs {
    /// As the administrator, with the assignments.
    admin: (i64, std::time::Duration),
    project: (i64, std::time::Duration),
    clone: (i64, std::time::Duration),
    delete: (i64, std::time::Duration),
}

async fn costs(e: &Env, label: &str) -> Costs {
    let k = format!("a{}_", Uuid::new_v4().simple());
    let (n, t, _) = e.measure(e.admin, &format!("{label}: project order of the administrator (45 objects)"), e.project_ops(&k, true)).await;
    let admin = (n, t);
    let k = format!("m{}_", Uuid::new_v4().simple());
    let (n, t, _) = e.measure(e.user, &format!("{label}: project order (42 objects)"), e.project_ops(&k, false)).await;
    let project = (n, t);
    let (src, room) = e.whole(&format!("c{label}"), 7).await;
    let (n, t, _) = e
        .measure(
            e.user,
            &format!("{label}: clone with 7 parts"),
            vec![json!({"op": "clone", "id": src.to_string(), "ref": "c", "room": room.to_string()})],
        )
        .await;
    let clone = (n, t);
    let (big, _) = e.whole(&format!("d{label}"), 70).await;
    let (n, t, _) =
        e.measure(e.user, &format!("{label}: delete of a whole with 70 parts"), vec![json!({"op": "delete", "id": big.to_string()})]).await;
    let delete = (n, t);
    Costs { admin, project, clone, delete }
}

/// The statements of an order grow with what it writes only: a catalog with more part
/// references and a tenant with more objects ask none more (a little noise allowed), and each
/// order stays within a fixed number of statements per object it writes.
#[tokio::test]
async fn order_statements_do_not_grow_with_part_tables_or_tenant() {
    let (few_url, many_url) = dbs();
    let sets: usize = std::env::var("I3CM_COST_SETS").ok().and_then(|v| v.parse().ok()).unwrap_or(40);
    let few = Env::new(&few_url, 0).await;
    let many = Env::new(&many_url, 14).await;
    // part references of the whole catalog (the base types have some of their own)
    let parts = |m: Model| m.catalog.references.iter().filter(|r| r.part_of).count();
    let (pf, pm) = (parts(model(0)), parts(model(14)));
    let small = costs(&few, &format!("{pf} part tables, empty tenant")).await;
    let wide = costs(&many, &format!("{pm} part tables, empty tenant")).await;
    let t = Instant::now();
    many.seed(sets, "seed").await;
    println!("seeded {sets} projects in {} ms", t.elapsed().as_millis());
    let full = costs(&many, &format!("{pm} part tables, {sets} projects")).await;
    let near = |a: i64, b: i64| b <= a + a / 20 + 10;
    for (what, a, b) in [
        ("admin", small.admin.0, wide.admin.0),
        ("project", small.project.0, wide.project.0),
        ("clone", small.clone.0, wide.clone.0),
        ("delete", small.delete.0, wide.delete.0),
    ] {
        assert!(near(a, b), "{what}: {a} statements with {pf} part tables, {b} with {pm}");
    }
    for (what, a, b) in [
        ("admin", wide.admin.0, full.admin.0),
        ("project", wide.project.0, full.project.0),
        ("clone", wide.clone.0, full.clone.0),
        ("delete", wide.delete.0, full.delete.0),
    ] {
        assert!(near(a, b), "{what}: {a} statements in an empty tenant, {b} with {sets} projects");
    }
    // per object written: the project orders write 45 and 42 objects (and about as many links),
    // the clone 8 objects, the delete removes 71. Measured: about 35 per object for the project
    // orders, 22 for the delete, a fixed 300 or so for the clone (it reads and checks the
    // source); before part links were read in one statement, the delete took 18,000
    for (what, n, objects) in
        [("admin", full.admin.0, 45), ("project", full.project.0, 42), ("clone", full.clone.0, 8), ("delete", full.delete.0, 71)]
    {
        assert!(n <= 40 * objects + 300, "{what}: {n} statements for {objects} objects");
    }
}

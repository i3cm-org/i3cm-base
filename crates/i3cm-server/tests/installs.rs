//! The catalog and installs through objects: the controller of a host writes the lists of its
//! sources, an operator offers entries, every tenant reads what is offered, and installs are
//! objects the kernel checks and carries out (a package on the instance at once, a new one by the
//! controller within the operator's window). Every test has a database of its own.

use i3cm_client::Order;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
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

fn sha(c: char) -> String {
    std::iter::repeat_n(c, 64).collect()
}

fn pkg(name: &str, version: &str) -> Value {
    json!({"kind": "package", "name": name, "version": version, "sha256": sha('a'), "length": 1000, "roles": ["module"]})
}

/// The test catalog with `extra` (loaded, version 1.0.0, not mandatory), `sample` in 0.1.0 and
/// `noversion` (loaded without a version).
fn model() -> i3cm_core::Model {
    let text = std::fs::read_to_string(i3cm_server::test_catalog()).unwrap();
    let mut cat: Value = serde_json::from_str(&text).unwrap();
    let mods = cat["modules"].as_array_mut().unwrap();
    for m in mods.iter_mut().filter(|m| m["name"] == "sample") {
        m["version"] = json!("0.1.0");
    }
    mods.push(json!({"name": "extra", "version": "1.0.0", "requires": [], "rooms": [], "profiles": [], "i18n": {}}));
    // loaded, but names no version: no offered version counts as on the instance
    mods.push(json!({"name": "noversion", "requires": [], "rooms": [], "profiles": [], "i18n": {}}));
    i3cm_core::Model::from_json(&cat.to_string()).unwrap()
}

struct Env {
    store: Store,
    base: String,
    ops: i3cm_store::tenant::TenantInit,
}

async fn env(db: &str, operator: bool) -> (Env, Option<i3cm_store::tenant::TenantInit>) {
    let url = db_named(db);
    let dir = std::env::temp_dir().join(format!("i3cm-installs-data-{}", Uuid::new_v4()));
    let store = Store::connect(&url, model(), 8).await.unwrap().with_files(&dir).unwrap();
    let ops = if operator { Some(store.init_operator_tenant("ops", "alice", None).await.unwrap()) } else { None };
    let (addr, _t) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let plain = store.init_tenant("plainx", "px-admin").await.unwrap();
    let e = Env { store, base: format!("http://{addr}"), ops: ops.clone().unwrap_or_else(|| plain.clone()) };
    (e, ops)
}

fn err(v: &Value) -> &str {
    v["error_id"].as_str().unwrap_or("")
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>, bearer: &str) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut r = reqwest::Client::new().request(m, format!("{}{}", self.base, path)).bearer_auth(bearer);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let resp = r.send().await.unwrap();
        let st = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (st, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn ok(&self, method: &str, path: &str, body: Option<Value>, bearer: &str) -> Value {
        let (st, v) = self.req(method, path, body, bearer).await;
        assert_eq!(st, 200, "{method} {path}: {v}");
        v
    }

    async fn host(&self, name: &str, window: Option<&str>) -> (Uuid, String) {
        let (h, t, _) = self.host_acc(name, window).await;
        (h, t)
    }

    async fn host_acc(&self, name: &str, window: Option<&str>) -> (Uuid, String, Uuid) {
        let mut b = json!({"name": name});
        if let Some(w) = window {
            b["restartWindow"] = json!(w);
        }
        let v = self.ok("POST", "/v1/operator/hosts", Some(b), &self.ops.token).await;
        let id = |x: &Value| Uuid::parse_str(x.as_str().unwrap()).unwrap();
        (id(&v["host"]["id"]), v["token"]["token"].as_str().unwrap().to_string(), id(&v["host"]["account"]))
    }

    /// Send `method path body` with `token` while the host's lock is held, revoke the host
    /// account's tokens meanwhile (as a replacement commits), then let the lock go: the answer.
    async fn held_and_revoked(&self, host: Uuid, account: Uuid, method: &str, path: &str, body: Value, token: &str) -> (u16, Value) {
        let mut lc = self.store.client().await.unwrap();
        let hold = lc.transaction().await.unwrap();
        hold.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-host:' || ($1::uuid)::text, 0))", &[&host]).await.unwrap();
        let (base, tok, m, p) =
            (self.base.clone(), token.to_string(), reqwest::Method::from_bytes(method.as_bytes()).unwrap(), path.to_string());
        let waiting = tokio::spawn(async move {
            let r = reqwest::Client::new().request(m, format!("{base}{p}")).bearer_auth(&tok).json(&body).send().await.unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap_or(Value::Null))
        });
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!waiting.is_finished(), "the request waits for the host's lock");
        let c = self.store.client().await.unwrap();
        c.execute(
            "UPDATE t_base_token SET \"revokedAt\"=now() WHERE \"account\"::uuid=$1 AND valid_to IS NULL AND \"revokedAt\" IS NULL",
            &[&account],
        )
        .await
        .unwrap();
        hold.commit().await.unwrap();
        waiting.await.unwrap()
    }

    async fn offer(&self, source: &str, name: &str, version: &str) {
        self.ok("PATCH", &format!("/v1/operator/registry/{source}/{name}/{version}"), Some(json!({"offered": true})), &self.ops.token)
            .await;
    }

    async fn install(&self, token: &str, name: &str, version: Option<&str>) -> (u16, Value) {
        let mut b = json!({"name": name});
        if let Some(v) = version {
            b["version"] = json!(v);
        }
        self.req("POST", "/v1/installs", Some(b), token).await
    }

    async fn audit(&self, tenant: Uuid) -> Vec<String> {
        let c = self.store.client().await.unwrap();
        c.query("SELECT action FROM txn_audit WHERE tenant_id=$1 AND function='operator' ORDER BY txn, seq", &[&tenant])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect()
    }
}

/// The catalog. The controller writes a source's list with `listVersion` 7; missing entries
/// become withdrawn; 6 is `registry.stale_list`, 7 with the same content changes nothing; a package
/// entry with `digest` is refused; every tenant reads only what is offered (`nothing_offered`
/// before); no other account writes the catalog; without an operator tenant `operator.no_tenant`.
#[tokio::test]
async fn catalog() {
    let (e, _) = env("installs_catalog", true).await;
    let (_h, t1) = e.host("h1", None).await;
    let list = json!({"listVersion": 7, "entries": [pkg("extra", "1.0.0"), pkg("newmod", "2.0.0"), pkg("gone", "1.0.0"),
        {"kind": "image", "name": "kern", "version": "0.12.3", "digest": format!("sha256:{}", sha('b')), "roles": ["kernel"]}]});
    let v = e.ok("PUT", "/v1/operator/registry/main", Some(list.clone()), &t1).await;
    assert_eq!((v["created"].as_i64(), v["unchanged"].as_bool()), (Some(4), Some(false)), "{v}");
    let v = e.ok("PUT", "/v1/operator/registry/main", Some(list.clone()), &t1).await;
    assert_eq!(v["unchanged"], true, "{v}");
    let mut older = list.clone();
    older["listVersion"] = json!(6);
    let (st, v) = e.req("PUT", "/v1/operator/registry/main", Some(older), &t1).await;
    assert_eq!((st, err(&v)), (409, "registry.stale_list"), "{v}");
    let mut changed = list.clone();
    changed["entries"].as_array_mut().unwrap().pop();
    let (st, v) = e.req("PUT", "/v1/operator/registry/main", Some(changed), &t1).await;
    assert_eq!((st, err(&v)), (409, "registry.stale_list"), "same version, other content: {v}");
    let bad =
        json!({"listVersion": 9, "entries": [{"kind": "package", "name": "x", "version": "1", "digest": format!("sha256:{}", sha('c'))}]});
    let (st, v) = e.req("PUT", "/v1/operator/registry/main", Some(bad), &t1).await;
    assert_eq!((st, err(&v)), (400, "registry.bad_entry"), "{v}");
    // names and versions start with a letter or digit and hold no `..`
    for (n, ver) in [("..", "1.0.0"), ("-rf", "1.0.0"), (".hidden", "1.0.0"), ("a..b", "1.0.0"), ("ok", ".."), ("ok", "-1")] {
        let (st, v) = e.req("PUT", "/v1/operator/registry/main", Some(json!({"listVersion": 9, "entries": [pkg(n, ver)]})), &t1).await;
        assert_eq!((st, err(&v)), (400, "registry.bad_entry"), "{n} {ver}: {v}");
    }
    let (st, v) = e.req("PUT", "/v1/operator/registry/..", Some(json!({"listVersion": 1, "entries": []})), &t1).await;
    assert!(st >= 400, "{st} {v}");
    // the same kind, name and version with another artefact: refused, a new version is needed
    let mut other_bytes = list.clone();
    other_bytes["listVersion"] = json!(9);
    other_bytes["entries"][0]["sha256"] = json!(sha('e'));
    let (st, v) = e.req("PUT", "/v1/operator/registry/main", Some(other_bytes), &t1).await;
    assert_eq!((st, err(&v), v["params"]["field"].as_str()), (400, "registry.bad_entry", Some("sha256")), "{v}");
    // the order of roles makes no difference
    let mut reordered = list.clone();
    reordered["entries"][3]["roles"] = json!(["kernel"]);
    e.ok("PUT", "/v1/operator/registry/main", Some(reordered), &t1).await;
    // no other account writes the catalog: not the operator, not a tenant's administrator
    let plain = e.store.init_tenant("plain", "plain-admin").await.unwrap();
    for t in [e.ops.token.as_str(), plain.token.as_str()] {
        let (st, v) = e.req("PUT", "/v1/operator/registry/main", Some(list.clone()), t).await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
        let (st, v) = e
            .req("PATCH", "/v1/operator/registry/main/extra/1.0.0", Some(json!({"offered": true})), if t == e.ops.token { &t1 } else { t })
            .await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    }
    // nothing offered yet
    let v = e.ok("GET", "/v1/registry", None, &plain.token).await;
    assert_eq!(v, json!({"entries": [], "note": "nothing_offered"}));
    e.offer("main", "extra", "1.0.0").await;
    e.offer("main", "gone", "1.0.0").await;
    let v = e.ok("GET", "/v1/registry", None, &plain.token).await;
    let names: Vec<&str> = v["entries"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["extra", "gone"], "{v}");
    // nothing else of the operator tenant: no ids, no offer flags
    assert!(v["entries"][0].get("id").is_none() && v["entries"][0].get("offered").is_none(), "{v}");
    let (st, _) = e
        .req(
            "GET",
            &format!(
                "/v1/objects/{}",
                e.store
                    .client()
                    .await
                    .unwrap()
                    .query_one("SELECT root_room FROM tenant WHERE operator", &[])
                    .await
                    .unwrap()
                    .get::<_, Uuid>(0)
            ),
            None,
            &plain.token,
        )
        .await;
    assert_eq!(st, 404);
    // a newer list without `gone`: withdrawn, not deleted, no longer offered
    let mut newer = list.clone();
    newer["listVersion"] = json!(8);
    newer["entries"].as_array_mut().unwrap().remove(2);
    let v = e.ok("PUT", "/v1/operator/registry/main", Some(newer), &t1).await;
    assert_eq!(v["withdrawn"], 1, "{v}");
    let v = e.ok("GET", "/v1/registry", None, &plain.token).await;
    assert_eq!(v["entries"].as_array().unwrap().len(), 1, "{v}");
    assert!(e.audit(e.ops.tenant).await.iter().any(|a| a == "registry.written"));
    assert!(e.audit(e.ops.tenant).await.iter().any(|a| a == "registry.offered"));

    // an operator resets a source: its list version is forgotten, its entries withdrawn
    let v = e.ok("DELETE", "/v1/operator/registry/main", None, &e.ops.token).await;
    assert_eq!((v["listVersion"].as_i64(), v["withdrawn"].as_i64()), (Some(8), Some(3)), "{v}");
    let v = e.ok("GET", "/v1/registry", None, &plain.token).await;
    assert_eq!(v["note"], "nothing_offered", "{v}");
    let v = e.ok("PUT", "/v1/operator/registry/main", Some(json!({"listVersion": 1, "entries": [pkg("extra", "1.0.0")]})), &t1).await;
    assert_eq!(v["changed"], 1, "the withdrawn entry comes back: {v}");
    let v = e.ok("GET", "/v1/registry", None, &plain.token).await;
    assert_eq!(v["entries"].as_array().unwrap().len(), 1, "it keeps its offer: {v}");
    let (st, v) = e.req("DELETE", "/v1/operator/registry/main", None, &t1).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "only an operator resets: {v}");
    assert!(e.audit(e.ops.tenant).await.iter().any(|a| a == "registry.reset"));

    // a controller whose token is revoked (its account replaced) while its list waits for the
    // host's lock writes nothing
    let (h2, t2, acc2) = e.host_acc("h2", None).await;
    let (st, v) = e.held_and_revoked(h2, acc2, "PUT", "/v1/operator/registry/main", json!({"listVersion": 1000, "entries": []}), &t2).await;
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    let v = e.ok("PUT", "/v1/operator/registry/main", Some(json!({"listVersion": 2, "entries": [pkg("extra", "1.0.0")]})), &t1).await;
    assert_eq!(v["listVersion"], 2, "the list version did not move: {v}");

    // without an operator tenant
    let (e2, _) = env("installs_none", false).await;
    let (st, v) = e2.req("GET", "/v1/registry", None, &e2.ops.token).await;
    assert_eq!((st, err(&v)), (409, "operator.no_tenant"), "{v}");
}

/// The dry run of an install (`?dry_run=true`, also bare `?dry_run`): the same checks and the
/// same refusals, the install as it would be (without an id) and the tenant's report; nothing is
/// kept (no install, no request counted, the module not active), and the real install after it
/// does what the dry run said.
#[tokio::test]
async fn install_dry_run() {
    let (e, _) = env("installs_dry", true).await;
    let (_h, t1) = e.host("h1", None).await;
    let entries = vec![pkg("extra", "1.0.0"), pkg("newmod", "1.0.0")];
    e.ok("PUT", "/v1/operator/registry/main", Some(json!({"listVersion": 1, "entries": entries})), &t1).await;
    e.offer("main", "extra", "1.0.0").await;
    e.offer("main", "newmod", "1.0.0").await;
    let plain = e.store.init_tenant("dry", "dry-admin").await.unwrap();
    let dry = |q: &'static str, name: &'static str| {
        let tok = plain.token.clone();
        let e = &e;
        async move { e.req("POST", &format!("/v1/installs{q}"), Some(json!({"name": name})), &tok).await }
    };
    let audit_before = e.audit(plain.tenant).await;
    // a package on the instance: it would be active at once; the report names the activation
    for q in ["?dry_run=true", "?dry_run"] {
        let (st, v) = dry(q, "extra").await;
        assert_eq!(st, 200, "{q}: {v}");
        assert_eq!(
            (v["dry_run"].as_bool(), v["state"].as_str(), v["version"].as_str()),
            (Some(true), Some("active"), Some("1.0.0")),
            "{v}"
        );
        assert!(v.get("id").is_none(), "{v}");
        let t = &v["tenants"];
        assert_eq!((t.as_array().map(Vec::len), t[0]["tenant"].as_str()), (Some(1), Some(plain.tenant.to_string().as_str())), "{v}");
        assert_eq!(t[0]["name"], "dry", "{v}");
        let r = &t[0]["report"];
        assert_eq!(r["changes"], json!(["extra: version 1.0.0 recorded"]), "{v}");
        assert_eq!((r["withdraws"].clone(), r["warnings"].clone()), (json!([]), json!([])), "{v}");
    }
    // a new package waits for the operator: nothing changes in the tenant now
    let (st, v) = dry("?dry_run=true", "newmod").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["state"].as_str(), v["newPackage"].as_bool()), (Some("requested"), Some(true)), "{v}");
    let r = &v["tenants"][0]["report"];
    assert_eq!(r["changes"], json!([]), "{v}");
    assert!(r["warnings"][0].as_str().is_some_and(|w| w.contains("not on the instance")), "{v}");
    // a value other than true or false is refused, so that a typo never installs
    let (st, v) = dry("?dry_run=yes", "extra").await;
    assert_eq!((st, err(&v)), (400, "install.bad_dry_run"), "{v}");
    // the refusals are the same as without dry run
    for name in ["nothing", "kern"] {
        let (st_dry, v_dry) = dry("?dry_run=true", name).await;
        let (st, v) = e.install(&plain.token, name, None).await;
        assert_eq!((st_dry, err(&v_dry)), (st, err(&v)), "{name}: {v_dry} / {v}");
        assert_ne!(st, 200, "{v}");
    }
    // nothing was kept: no install, the module not active, no audit line, no request counted
    assert_eq!(e.ok("GET", "/v1/installs", None, &plain.token).await, json!([]));
    assert!(!e.store.module_active(plain.tenant, "extra").await.unwrap());
    assert_eq!(e.audit(plain.tenant).await, audit_before);
    let c = e.store.client().await.unwrap();
    let n: i64 = c.query_one("SELECT count(*) FROM install_request WHERE tenant_id=$1", &[&plain.tenant]).await.unwrap().get(0);
    assert_eq!(n, 0);
    let n: i64 =
        c.query_one("SELECT count(*) FROM module_version WHERE tenant_id=$1 AND name='extra'", &[&plain.tenant]).await.unwrap().get(0);
    assert_eq!(n, 0);
    // the real install does what the dry run said
    let (st, v) = e.install(&plain.token, "extra", None).await;
    assert_eq!((st, v["state"].as_str()), (200, Some("active")), "{v}");
    assert!(v.get("dry_run").is_none() && v.get("tenants").is_none(), "{v}");
    assert!(e.store.module_active(plain.tenant, "extra").await.unwrap());
    let ver: String =
        c.query_one("SELECT version FROM module_version WHERE tenant_id=$1 AND name='extra'", &[&plain.tenant]).await.unwrap().get(0);
    assert_eq!(ver, "1.0.0");
    // and now the dry run gives the refusal the install gives
    let (st, v) = dry("?dry_run=true", "extra").await;
    assert_eq!((st, err(&v)), (409, "install.exists"), "{v}");
}

/// Installs. The tenant's administrator and an agent holding `base:installer` install,
/// a person without the right does not; a package on the instance becomes active at once, without
/// a host; a new package waits for the window or the operator's confirmation, and the controller
/// cannot report `waiting_restart` before; one restart for two tenants; at most 3 new packages a
/// day per tenant; every refusal of the list; the state changes only by the controller and the
/// kernel, each in the audit.
#[tokio::test]
async fn installs() {
    let (e, _) = env("installs_flow", true).await;
    let (h1, t1) = e.host("h1", None).await;
    let (h2, t2, acc2) = e.host_acc("h2", None).await;
    let mut entries = vec![
        pkg("extra", "1.0.0"),
        pkg("extra", "2.0.0"),
        pkg("sample", "0.1.0"),
        pkg("gone", "1.0.0"),
        pkg("unoffered", "1.0.0"),
        pkg("newmod", "2.0.0"),
        pkg("pre", "2.0.0-rc.1"),
        pkg("noversion", "1.0.0"),
    ];
    for n in ["newmod", "new2", "new3", "new4"] {
        entries.push(pkg(n, "1.0.0"));
    }
    entries
        .push(json!({"kind": "image", "name": "kern", "version": "0.12.3", "digest": format!("sha256:{}", sha('b')), "roles": ["kernel"]}));
    entries.push(json!({"kind": "package", "name": "start", "version": "1.0.0", "sha256": sha('d'), "length": 5, "roles": ["start"]}));
    e.ok("PUT", "/v1/operator/registry/main", Some(json!({"listVersion": 1, "entries": entries.clone()})), &t1).await;
    for (n, v) in [
        ("extra", "1.0.0"),
        ("extra", "2.0.0"),
        ("sample", "0.1.0"),
        ("gone", "1.0.0"),
        ("newmod", "1.0.0"),
        ("new2", "1.0.0"),
        ("new3", "1.0.0"),
        ("new4", "1.0.0"),
        ("kern", "0.12.3"),
        ("start", "1.0.0"),
        ("newmod", "2.0.0"),
        ("pre", "2.0.0-rc.1"),
        ("noversion", "1.0.0"),
    ] {
        e.offer("main", n, v).await;
    }
    entries.retain(|x| x["name"] != "gone");
    e.ok("PUT", "/v1/operator/registry/main", Some(json!({"listVersion": 2, "entries": entries})), &t1).await;

    let plain = e.store.init_tenant("plain", "plain-admin").await.unwrap();
    let pc = i3cm_client::Client::new(&e.base, &plain.token);
    // a package on the instance: active at once, without a host's help
    let (st, v) = e.install(&plain.token, "extra", Some("1.0.0")).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["state"], "active", "{v}");
    let mods = e.ok("GET", "/v1/modules", None, &plain.token).await;
    assert!(mods.to_string().contains("\"extra\""), "{mods}");
    let extra_id = v["id"].as_str().unwrap().to_string();
    let (st, v) = e.install(&plain.token, "extra", None).await;
    assert_eq!((st, err(&v)), (409, "install.exists"), "{v}");

    // an agent holding base:installer itself installs; a person without it does not
    let mut o = Order::new();
    o.create("a", None, json!({"base:AgentAccount": {"login": "bot", "purpose": "installs"}}));
    o.create("p", None, json!({"base:Person": {"lastName": "eve"}, "base:PersonAccount": {"login": "eve"}}));
    let r = pc.order(&o).await.unwrap();
    let (bot, eve) = (r.created["a"], r.created["p"]);
    e.ok("POST", "/v1/assignments", Some(json!({"profile": "base:installer", "carrier": bot})), &plain.token).await;
    let bot_t = e.ok("POST", "/v1/tokens", Some(json!({"account": bot})), &plain.token).await["token"].as_str().unwrap().to_string();
    let eve_t = e.ok("POST", "/v1/tokens", Some(json!({"account": eve})), &plain.token).await["token"].as_str().unwrap().to_string();
    // base:installer counts at the root only, and only an administrator assigns it there
    let room = pc.order(Order::new().create("r", None, json!({"base:Room": {"name": "sub"}}))).await.unwrap().created["r"];
    let er = pc.assign_in("base:installer", eve, room).await.unwrap_err();
    assert_eq!(er.error_id(), Some("grant.reserved"), "{er:?}");
    let (st, v) = e.install(&eve_t, "newmod", None).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, v) = e.req("GET", "/v1/installs", None, &eve_t).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, newmod) = e.install(&bot_t, "newmod", Some("1.0.0")).await;
    assert_eq!(st, 200, "{newmod}");
    assert_eq!((newmod["state"].as_str(), newmod["newPackage"].as_bool()), (Some("requested"), Some(true)), "{newmod}");
    assert_eq!(newmod["next"], "waits for the operator's restart window", "{newmod}");
    let nid = newmod["id"].as_str().unwrap().to_string();

    // the refusals
    for (name, version, want) in [
        ("nothing", None, "install.not_offered"),
        ("unoffered", None, "install.not_offered"),
        ("gone", None, "install.withdrawn"),
        ("extra", Some("2.0.0"), "install.exists"),
        ("kern", None, "install.not_installable"),
        ("start", None, "install.not_installable"),
        // a pre-release is installed only when named
        ("pre", None, "install.not_offered"),
    ] {
        let (st, v) = e.install(&plain.token, name, version).await;
        assert_eq!((st, err(&v)), (409, want), "{name}: {v}");
    }
    // an entry of the source `dev` is unsigned: without both switches it is not offered, and the
    // refusal names them (the test process sets neither)
    e.ok("PUT", "/v1/operator/registry/dev", Some(json!({"listVersion": 1, "entries": [pkg("devmod", "0.1.0")]})), &t1).await;
    e.offer("dev", "devmod", "0.1.0").await;
    let (st, v) = e.install(&plain.token, "devmod", None).await;
    assert_eq!((st, err(&v), v["params"]["source"].as_str()), (409, "install.not_offered", Some("dev")), "{v}");
    assert!(v["hint"].as_str().unwrap_or_default().contains("I3CM_ALLOW_UNSIGNED_PACKAGES=true"), "{v}");
    let other = e.store.init_tenant("other", "other-admin").await.unwrap();
    let (st, v) = e.install(&other.token, "extra", Some("2.0.0")).await;
    assert_eq!((st, err(&v), v["params"]["present"].as_str()), (409, "install.version_conflict", Some("1.0.0")), "{v}");
    // without a version: the one on the instance, active at once
    let (st, v) = e.install(&other.token, "extra", None).await;
    assert_eq!((st, v["version"].as_str(), v["state"].as_str()), (200, Some("1.0.0"), Some("active")), "{v}");
    // another tenant's install in work is not named: newmod 1.0.0 of `plain`
    let (st, v) = e.install(&other.token, "newmod", None).await;
    assert_eq!((st, err(&v)), (409, "install.version_conflict"), "{v}");
    assert!(v["params"].get("present").is_none(), "{v}");
    // a mandatory module stays; an active install is not taken back
    let (st, sample) = e.install(&plain.token, "sample", None).await;
    assert_eq!((st, sample["state"].as_str()), (200, Some("active")), "{sample}");
    let (st, v) = e.req("DELETE", &format!("/v1/installs/{}", sample["id"].as_str().unwrap()), None, &plain.token).await;
    assert_eq!((st, err(&v)), (409, "install.mandatory"), "{v}");
    let (st, v) = e.req("DELETE", &format!("/v1/installs/{extra_id}"), None, &plain.token).await;
    assert_eq!((st, err(&v)), (409, "install.active"), "{v}");

    // the state changes only by the controller and the kernel
    let mut o = Order::new();
    o.update(Uuid::parse_str(&nid).unwrap(), json!({"base:Install": {"state": "active"}}));
    let er = pc.order(&o).await.unwrap_err();
    assert!(format!("{er:?}").contains("base.managed"), "{er:?}");
    for t in [plain.token.as_str(), bot_t.as_str()] {
        let (st, v) = e.req("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"state": "fetching"})), t).await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    }
    let (st, v) = e.req("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"state": "active"})), &t1).await;
    assert_eq!((st, err(&v)), (409, "install.bad_state"), "{v}");

    // no window, not confirmed: fetching yes, waiting_restart no
    let v = e.ok("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"state": "fetching"})), &t1).await;
    assert_eq!(v["state"], "fetching");
    // the host that moved it first serves it
    let (st, v) = e.req("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"state": "fetching"})), &t2).await;
    assert_eq!((st, err(&v)), (409, "install.other_host"), "{v}");
    let (st, v) = e.req("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"state": "waiting_restart"})), &t1).await;
    assert_eq!((st, err(&v)), (409, "install.window_closed"), "{v}");
    // a second tenant asks for the same new package: one entry, one restart
    let (st, v) = e.install(&other.token, "newmod", Some("1.0.0")).await;
    assert_eq!(st, 200, "{v}");
    let other_nid = v["id"].as_str().unwrap().to_string();
    // the other host sees only what no host serves yet
    let d2 = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t2).await;
    let ids: Vec<&str> = d2["installs"][0]["installs"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [other_nid.as_str()], "{d2}");
    // the operator finds the installs to confirm
    let list = e.ok("GET", "/v1/operator/installs?state=fetching", None, &e.ops.token).await;
    assert_eq!(list.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect::<Vec<_>>(), [nid.as_str()], "{list}");
    assert_eq!((list[0]["tenantName"].as_str(), list[0]["host"].as_str()), (Some("plain"), Some(h1.to_string().as_str())), "{list}");
    let all = e.ok("GET", "/v1/operator/installs", None, &e.ops.token).await;
    assert!(all.as_array().unwrap().len() >= 4, "{all}");
    let (st, _) = e.req("GET", "/v1/operator/installs", None, &plain.token).await;
    assert!(st == 401 || st == 404, "{st}");
    // a controller whose token is revoked while its step waits for the host's lock moves nothing
    let (st, v) =
        e.held_and_revoked(h2, acc2, "PATCH", &format!("/v1/operator/installs/{other_nid}"), json!({"state": "fetching"}), &t2).await;
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    let v = e.ok("GET", &format!("/v1/installs/{other_nid}"), None, &other.token).await;
    assert_eq!(v["state"], "requested", "{v}");
    let d = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1).await;
    let inst = d["installs"].as_array().unwrap();
    assert_eq!(inst.len(), 1, "{d}");
    assert_eq!(inst[0]["name"], "newmod");
    assert_eq!(inst[0]["installs"].as_array().unwrap().len(), 2, "{d}");
    assert_eq!(inst[0]["restartAllowed"], false, "{d}");
    assert_eq!(inst[0]["sha256"], sha('a'), "{d}");
    // the operator confirms this one
    let v = e.ok("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"confirmRestart": true})), &e.ops.token).await;
    assert_eq!(v["confirmed"], true);
    // allowed per install: the confirmed one, not the other tenant's
    let d = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1).await;
    let per: std::collections::HashMap<String, bool> = d["installs"][0]["installs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["id"].as_str().unwrap().to_string(), x["restartAllowed"].as_bool().unwrap()))
        .collect();
    assert_eq!((per[&nid], per[&other_nid]), (true, false), "{d}");
    // a confirmation holds a day
    let c = e.store.client().await.unwrap();
    let table: String = c
        .query_one(
            "SELECT table_name FROM information_schema.columns WHERE table_schema = current_schema() AND column_name = 'confirmedAt'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    c.execute(
        &format!("UPDATE \"{table}\" SET \"confirmedAt\" = now() - interval '25 hours' WHERE object_id=$1"),
        &[&Uuid::parse_str(&nid).unwrap()],
    )
    .await
    .unwrap();
    let v = e.ok("GET", &format!("/v1/installs/{nid}"), None, &plain.token).await;
    assert_eq!(v["confirmed"], false, "{v}");
    let (st, v) = e.req("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"state": "waiting_restart"})), &t1).await;
    assert_eq!((st, err(&v)), (409, "install.window_closed"), "{v}");
    e.ok("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"confirmRestart": true})), &e.ops.token).await;
    let v = e.ok("PATCH", &format!("/v1/operator/installs/{nid}"), Some(json!({"state": "waiting_restart"})), &t1).await;
    assert_eq!(v["state"], "waiting_restart");
    let d = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1).await;
    assert_eq!(d["installs"][0]["restartAllowed"], true, "{d}");
    // within the window the other tenant's install goes on without confirmation
    e.ok("PATCH", &format!("/v1/operator/hosts/{h1}"), Some(json!({"restartWindow": "always"})), &e.ops.token).await;
    e.ok("PATCH", &format!("/v1/operator/installs/{other_nid}"), Some(json!({"state": "fetching"})), &t1).await;
    e.ok("PATCH", &format!("/v1/operator/installs/{other_nid}"), Some(json!({"state": "waiting_restart"})), &t1).await;
    let v = e.ok("PATCH", &format!("/v1/operator/installs/{other_nid}"), Some(json!({"state": "syncing"})), &t1).await;
    assert_eq!(v["state"], "syncing", "the package is not here yet: {v}");
    let v = e
        .ok(
            "PATCH",
            &format!("/v1/operator/installs/{other_nid}"),
            Some(json!({"state": "failed", "error": "fetch.digest", "next": "the operator checks the source"})),
            &t1,
        )
        .await;
    assert_eq!((v["state"].as_str(), v["error"].as_str()), (Some("failed"), Some("fetch.digest")), "{v}");
    // the tenant asks again: the failed install stays failed
    let (st, v) = e.install(&other.token, "newmod", Some("1.0.0")).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = e.req("PATCH", &format!("/v1/operator/installs/{other_nid}"), Some(json!({"state": "fetching"})), &t1).await;
    assert_eq!((st, err(&v)), (409, "install.bad_state"), "{v}");
    // a module loaded without a version is no version of the catalog: a new package
    let (st, v) = e.install(&other.token, "noversion", None).await;
    assert_eq!((st, v["state"].as_str(), v["newPackage"].as_bool()), (200, Some("requested"), Some(true)), "{v}");

    // at most 3 new packages a day per tenant (newmod was the first of `plain`)
    for n in ["new2", "new3"] {
        let (st, v) = e.install(&plain.token, n, None).await;
        assert_eq!(st, 200, "{n}: {v}");
    }
    let (st, v) = e.install(&plain.token, "new4", None).await;
    assert_eq!((st, err(&v)), (429, "install.rate"), "{v}");
    // a requested install is taken back
    let id3 = e.ok("GET", "/v1/installs", None, &plain.token).await.as_array().unwrap().iter().find(|x| x["name"] == "new3").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    e.ok("DELETE", &format!("/v1/installs/{id3}"), None, &plain.token).await;
    let (st, v) = e.install(&plain.token, "new4", None).await;
    assert_eq!((st, err(&v)), (429, "install.rate"), "a taken back install still counts: {v}");

    // every change in the audit of the tenant; the controller's and the operator's also in the
    // operator tenant
    let lines = e.audit(plain.tenant).await;
    for a in ["install.requested", "install.active", "install.fetching", "install.waiting_restart", "install.confirmed", "install.removed"]
    {
        assert!(lines.iter().any(|l| l == a), "{a}: {lines:?}");
    }
    let lines = e.audit(e.ops.tenant).await;
    assert!(lines.iter().any(|l| l == "install.fetching") && lines.iter().any(|l| l == "install.confirmed"), "{lines:?}");
}

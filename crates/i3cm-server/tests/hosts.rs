//! Hosts, deployments and the bridge for drone tokens in the operator tenant: a module with a drone
//! form requests a deployment when it is activated, only a person with `base:operator` approves
//! it, the controller's account of a host reads only its own desired state, and the bridge issues
//! provisional tokens whose reason must fit the state the kernel keeps. Every test has a database
//! of its own: an instance has one operator tenant at most.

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

/// The drones section of the test module `dronemod`: one form `worker`.
fn drones_section() -> Value {
    json!({"format": 2, "drones": {"worker": {
        "image": "ghcr.io/i3cm-org/i3cm-drone",
        "size": "S",
        "egress": [{"host": "api.example.org", "port": 443}, {"host": "mail.example.org", "port": 465}],
        "egressDynamic": [{"port": 993, "max": 2}]
    }}})
}

/// The test catalog with one more module, `dronemod`, that brings the drone form `worker`.
fn model() -> i3cm_core::Model {
    let text = std::fs::read_to_string(i3cm_server::test_catalog()).unwrap();
    let mut cat: Value = serde_json::from_str(&text).unwrap();
    cat["modules"].as_array_mut().unwrap().push(json!({
        "name": "dronemod", "requires": [], "rooms": [], "profiles": [], "i18n": {}, "drones": drones_section()
    }));
    i3cm_core::Model::from_json(&cat.to_string()).unwrap()
}

struct Env {
    store: Store,
    base: String,
    ops: i3cm_store::tenant::TenantInit,
}

async fn env(db: &str) -> Env {
    let url = db_named(db);
    let dir = std::env::temp_dir().join(format!("i3cm-hosts-data-{}", Uuid::new_v4()));
    let store = Store::connect(&url, model(), 8).await.unwrap().with_files(&dir).unwrap();
    let ops = store.init_operator_tenant("ops", "alice", None).await.unwrap();
    let (addr, _t) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    Env { store, base: format!("http://{addr}"), ops }
}

fn err(v: &Value) -> &str {
    v["error_id"].as_str().unwrap_or("")
}

fn id_of(v: &Value) -> Uuid {
    Uuid::parse_str(v.as_str().unwrap()).unwrap()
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

    /// A host with its controller's token.
    async fn host(&self, name: &str) -> (Uuid, String, Uuid) {
        let v = self.ok("POST", "/v1/operator/hosts", Some(json!({"name": name})), &self.ops.token).await;
        (id_of(&v["host"]["id"]), v["token"]["token"].as_str().unwrap().to_string(), id_of(&v["host"]["account"]))
    }

    /// A plain tenant with `dronemod` active: its deployment, requested.
    async fn tenant_with_drone(&self, name: &str) -> (i3cm_store::tenant::TenantInit, Value) {
        let t = self.store.init_tenant(name, &format!("{name}-admin")).await.unwrap();
        let a = self.ok("POST", "/v1/modules/dronemod/activate", None, &t.token).await;
        assert!(a.get("warnings").is_none(), "{a}");
        let dep = self.deployment_of(t.tenant).await;
        (t, dep)
    }

    async fn deployment_of(&self, tenant: Uuid) -> Value {
        let all = self.ok("GET", "/v1/operator/deployments", None, &self.ops.token).await;
        all.as_array().unwrap().iter().find(|d| d["tenant"] == json!(tenant)).cloned().expect("a deployment of the tenant")
    }

    async fn approve(&self, dep: &Value) -> Value {
        self.ok(
            "PATCH",
            &format!("/v1/operator/deployments/{}", dep["id"].as_str().unwrap()),
            Some(json!({"state": "approved"})),
            &self.ops.token,
        )
        .await
    }

    async fn bridge(&self, host_token: &str, dep: &Value, reason: &str) -> (u16, Value) {
        self.req(
            "POST",
            &format!("/v1/operator/hosts/me/deployments/{}/token", dep["id"].as_str().unwrap()),
            Some(json!({"reason": reason})),
            host_token,
        )
        .await
    }

    async fn ack(&self, host_token: &str, dep: &Value, token_id: &Value) -> Value {
        self.ok(
            "POST",
            &format!("/v1/operator/hosts/me/deployments/{}/token/ack", dep["id"].as_str().unwrap()),
            Some(json!({"tokenId": token_id})),
            host_token,
        )
        .await
    }

    async fn generation(&self, host_token: &str) -> i64 {
        self.ok("GET", "/v1/operator/hosts/me/desired", None, host_token).await["generation"].as_i64().unwrap()
    }

    /// Audit lines of the operator routes and the bridge in a tenant: (identity, action, target,
    /// tool of the transaction).
    async fn audit(&self, tenant: Uuid) -> Vec<(Uuid, String, Option<String>, Option<String>)> {
        let c = self.store.client().await.unwrap();
        c.query(
            "SELECT a.identity, a.action, a.target, t.tool FROM txn_audit a JOIN txn t ON t.tenant_id=a.tenant_id AND t.id=a.txn WHERE a.tenant_id=$1 AND a.function='operator' ORDER BY a.txn, a.seq",
            &[&tenant],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
        .collect()
    }

    /// A token for the drone account, issued by the tenant's administrator.
    async fn drone_token(&self, admin_token: &str, drone: &Value) -> (String, Uuid) {
        let v = self.ok("POST", "/v1/tokens", Some(json!({"account": drone})), admin_token).await;
        (v["token"].as_str().unwrap().to_string(), id_of(&v["id"]))
    }

    async fn me(&self, token: &str) -> (u16, Value) {
        self.req("GET", "/v1/me", None, token).await
    }
}

/// 244: activating a module with a drone form requests a deployment; only a person with
/// `base:operator` approves it; the controller's account reads only its own host's desired state;
/// the generation never falls; a second controller gets `host.locked`; no profile and no group can
/// be given to the controller's account.
#[tokio::test]
async fn hosts_and_deployments() {
    let e = env("hosts_244").await;
    let (h1, t1, acc1) = e.host("h1").await;
    let g0 = e.generation(&t1).await;

    // activating dronemod requests a deployment on the only host, with a drone account
    let (plain, dep) = e.tenant_with_drone("plain").await;
    assert_eq!(dep["state"], "requested");
    assert_eq!(dep["host"], json!(h1));
    assert_eq!(dep["module"], "dronemod");
    assert_eq!(dep["form"], "worker");
    assert_eq!(dep["egress"], json!(["api.example.org:443", "mail.example.org:465"]));
    let drone = dep["drone"].clone();
    assert_eq!(e.store.account_by_login(plain.tenant, "drone:dronemod:worker").await.unwrap(), id_of(&drone));
    // activating again changes nothing; a second sync requests nothing more
    assert!(e.store.ensure_deployments(plain.tenant).await.unwrap().is_empty());
    assert_eq!(e.ok("GET", "/v1/operator/deployments", None, &e.ops.token).await.as_array().unwrap().len(), 1);
    let g1 = e.generation(&t1).await;
    assert!(g1 > g0, "{g0} {g1}");

    // desired lists it, requested; a second host sees none of it
    let d = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1).await;
    assert_eq!(d["format"], 1);
    assert_eq!(d["host"]["id"], json!(h1));
    assert_eq!(d["host"]["restartWindow"], Value::Null);
    assert_eq!(d["deployments"][0]["id"], dep["id"]);
    assert_eq!(d["deployments"][0]["tenant"], "plain");
    assert_eq!(d["deployments"][0]["state"], "requested");
    assert_eq!(d["deployments"][0]["form"], "dronemod:worker");
    assert!(d["deployments"][0].get("tokenId").is_none(), "{d}");
    assert_eq!(d["installs"], json!([]));
    let (_h2, t2, _) = e.host("h2").await;
    let d2 = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t2).await;
    assert_eq!(d2["deployments"], json!([]), "{d2}");

    // only an operator approves: not the tenant's administrator, not an administrator of the
    // operator tenant without base:operator, not the controller
    let path = format!("/v1/operator/deployments/{}", dep["id"].as_str().unwrap());
    let alice = i3cm_client::Client::new(&e.base, &e.ops.token);
    let mut o = Order::new();
    o.create("p", None, json!({"base:Person": {"lastName": "dave"}, "base:PersonAccount": {"login": "dave"}}));
    let dave = alice.order(&o).await.unwrap().created["p"];
    let mut o = Order::new();
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", e.ops.admin_group);
    o.link("base:GroupMembership.member", "m", dave);
    alice.order(&o).await.unwrap();
    let dave_token = alice.create_token(dave).await.unwrap();
    for t in [plain.token.as_str(), dave_token.as_str(), t1.as_str()] {
        let (st, v) = e.req("PATCH", &path, Some(json!({"state": "approved"})), t).await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    }
    // running is the kernel's, not the operator's
    let (st, v) = e.req("PATCH", &path, Some(json!({"state": "running"})), &e.ops.token).await;
    assert_eq!((st, err(&v)), (409, "deployment.bad_state"), "{v}");
    // more egress than the form asks for is refused; less is fine; dynamic names within the frame
    let (st, v) = e.req("PATCH", &path, Some(json!({"egress": ["other.example.org:443"]})), &e.ops.token).await;
    assert_eq!((st, err(&v)), (409, "deployment.egress_not_requested"), "{v}");
    let (st, v) = e
        .req(
            "PATCH",
            &path,
            Some(json!({"egress": ["imap.one.example:993", "imap.two.example:993", "imap.three.example:993"]})),
            &e.ops.token,
        )
        .await;
    assert_eq!((st, err(&v)), (409, "deployment.egress_not_requested"), "{v}");
    let v = e.ok("PATCH", &path, Some(json!({"egress": ["api.example.org:443", "imap.one.example:993"]})), &e.ops.token).await;
    assert_eq!(v["egress"], json!(["api.example.org:443", "imap.one.example:993"]));
    let v = e.approve(&dep).await;
    assert_eq!(v["state"], "approved");
    let g2 = e.generation(&t1).await;
    assert!(g2 > g1, "{g1} {g2}");
    // the approval stands in the audit of both tenants
    assert!(e.audit(e.ops.tenant).await.iter().any(|(who, a, _, _)| a == "deployment.approved" && *who == e.ops.admin_account));
    assert!(
        e.audit(plain.tenant).await.iter().any(|(_, a, _, tool)| a == "deployment.approved" && tool.as_deref() == Some("operator:alice"))
    );
    // a host change books hostChange and raises the generation; the generation never falls
    let mut seen = g2;
    for body in [json!({"restartWindow": "22:00-04:00"}), json!({"restartWindow": "always"}), json!({"confirmGeneration": 7})] {
        let v = e.ok("PATCH", &format!("/v1/operator/hosts/{h1}"), Some(body), &e.ops.token).await;
        assert!(v["id"].is_string());
        let g = e.generation(&t1).await;
        assert!(g > seen, "{seen} {g}");
        seen = g;
    }
    let d = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1).await;
    assert_eq!(d["host"]["restartWindow"], "always");
    assert_eq!(d["host"]["confirmGeneration"], 7);
    let (st, v) = e.req("PATCH", &format!("/v1/operator/hosts/{h1}"), Some(json!({"restartWindow": "every night"})), &e.ops.token).await;
    assert_eq!((st, err(&v)), (400, "host.bad_window"), "{v}");

    // the lock: one holder at a time
    let v = e.ok("PUT", "/v1/operator/hosts/me/lock", Some(json!({"holder": "ctl-a"})), &t1).await;
    assert_eq!(v["holder"], "ctl-a");
    let (st, v) = e.req("PUT", "/v1/operator/hosts/me/lock", Some(json!({"holder": "ctl-b"})), &t1).await;
    assert_eq!((st, err(&v)), (409, "host.locked"), "{v}");
    assert_eq!(v["params"]["holder"], "ctl-a", "{v}");
    e.ok("PUT", "/v1/operator/hosts/me/lock", Some(json!({"holder": "ctl-a"})), &t1).await;
    // the other host's lock is its own
    e.ok("PUT", "/v1/operator/hosts/me/lock", Some(json!({"holder": "ctl-b"})), &t2).await;

    // the report: kept, never a secret
    e.ok("POST", "/v1/operator/hosts/me/report", Some(json!({"format": 1, "generation": seen, "deployments": []})), &t1).await;
    let (st, v) = e.req("POST", "/v1/operator/hosts/me/report", Some(json!({"format": 1, "leak": t1})), &t1).await;
    assert_eq!((st, err(&v)), (400, "report.secret"), "{v}");
    let host = e.ok("GET", &format!("/v1/operator/hosts/{h1}"), None, &e.ops.token).await;
    assert_eq!(host["report"]["generation"], seen);
    assert_eq!(host["lock"]["holder"], "ctl-a");

    // the controller reaches no person route, a person no controller route
    let (st, v) = e.req("GET", "/v1/operator/hosts", None, &t1).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, v) = e.req("GET", "/v1/operator/hosts/me/desired", None, &e.ops.token).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, v) = e.req("GET", "/v1/operator/hosts/me/desired", None, &plain.token).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");

    // no profile and no group for the controller's account, also not from the administrator
    let (st, v) = e.req("POST", "/v1/assignments", Some(json!({"profile": "base:reader", "carrier": acc1})), &e.ops.token).await;
    assert_eq!((st, err(&v)), (404, "grant.reserved"), "{v}");
    let mut o = Order::new();
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", e.ops.admin_group);
    o.link("base:GroupMembership.member", "m", acc1);
    let er = alice.order(&o).await.unwrap_err();
    assert!(format!("{er:?}").contains("grant.reserved"), "{er:?}");

    // nor a token: those come from the operator routes for hosts
    let (st, v) = e.req("POST", "/v1/tokens", Some(json!({"account": acc1})), &e.ops.token).await;
    assert_eq!((st, err(&v)), (404, "grant.reserved"), "{v}");

    // hosts and deployments are written only through the operator routes
    let mut o = Order::new();
    o.update(id_of(&dep["id"]), json!({"base:Deployment": {"state": "running"}}));
    let er = alice.order(&o).await.unwrap_err();
    assert!(format!("{er:?}").contains("base.managed"), "{er:?}");

    // the drone account of an approved deployment is not deleted
    let pc = i3cm_client::Client::new(&e.base, &plain.token);
    let mut o = Order::new();
    o.delete(drone.as_str().unwrap());
    let er = pc.order(&o).await.unwrap_err();
    assert!(format!("{er:?}").contains("deployment.active"), "{er:?}");
    // nor its tenant
    let er = e.store.purge_tenant("plain", Some("plain"), "test").await.unwrap_err();
    assert_eq!(er.error_id, "deployment.active");
    // stopping ends an open provisional token; once stopped, both may go
    let (st, v) = e.bridge(&t1, &dep, "start").await;
    assert_eq!(st, 200, "{v}");
    e.ok("PATCH", &path, Some(json!({"state": "stopped"})), &e.ops.token).await;
    let (st, x) = e.me(v["token"].as_str().unwrap()).await;
    assert_eq!((st, err(&x)), (401, "auth.revoked_token"), "{x}");
    pc.order(&o).await.unwrap();
}

/// 245: the bridge for an approved deployment answers `start` once with a provisional token; the
/// drone's first sign-in with it acknowledges it, and only then its previous token ends; both
/// tenants hold an audit line with the reason, none holds the token. The shipper of the operator
/// tenant gets its token the same way.
#[tokio::test]
async fn bridge_start_acknowledged_by_sign_in() {
    let e = env("hosts_245").await;
    let (_h1, t1, acc1) = e.host("h1").await;
    let (plain, dep) = e.tenant_with_drone("plain").await;
    let drone = dep["drone"].clone();
    let (old, _) = e.drone_token(&plain.token, &drone).await;
    assert_eq!(e.me(&old).await.0, 200);
    // not approved yet
    let (st, v) = e.bridge(&t1, &dep, "start").await;
    assert_eq!((st, err(&v)), (409, "deployment.not_approved"), "{v}");
    e.approve(&dep).await;

    let (st, v) = e.bridge(&t1, &dep, "start").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["provisional"], true);
    let token = v["token"].as_str().unwrap().to_string();
    let token_id = v["tokenId"].clone();
    assert!(v["expires"].is_string() && v["provisionalUntil"].is_string(), "{v}");
    // provisional: the previous token still works until the new one is used
    assert_eq!(e.me(&old).await.0, 200);
    let (st, me) = e.me(&token).await;
    assert_eq!(st, 200, "{me}");
    // the first sign-in acknowledged it: the previous token ends, the new one stays
    let (st, v) = e.me(&old).await;
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    assert_eq!(e.me(&token).await.0, 200);
    let d = e.deployment_of(plain.tenant).await;
    assert_eq!(d["state"], "running");
    assert_eq!(d["tokenId"], token_id);
    // the controller's acknowledgement after the sign-in's is no error
    e.ack(&t1, &dep, &token_id).await;
    let desired = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1).await;
    assert_eq!(desired["deployments"][0]["tokenId"], token_id);
    assert_eq!(desired["deployments"][0]["state"], "running");

    // audit on both sides, with the reason; the token in neither, nor in the idempotency store
    let ops_lines = e.audit(e.ops.tenant).await;
    assert!(
        ops_lines.iter().any(|(who, a, t, _)| a == "bridge.issued"
            && *who == acc1
            && t.as_deref().is_some_and(|t| t.contains("start") && t.contains(dep["id"].as_str().unwrap()))),
        "{ops_lines:?}"
    );
    assert!(ops_lines.iter().any(|(_, a, _, _)| a == "bridge.acknowledged"), "{ops_lines:?}");
    let plain_lines = e.audit(plain.tenant).await;
    assert!(
        plain_lines.iter().any(|(_, a, t, tool)| a == "bridge.issued"
            && tool.as_deref() == Some("bridge:h1")
            && t.as_deref().is_some_and(|t| t.contains("start") && t.contains(token_id.as_str().unwrap()))),
        "{plain_lines:?}"
    );
    assert!(
        plain_lines.iter().any(|(_, a, _, tool)| a == "bridge.acknowledged" && tool.as_deref() == Some("bridge:h1")),
        "{plain_lines:?}"
    );
    let c = e.store.client().await.unwrap();
    let in_audit: i64 = c
        .query_one(
            "SELECT count(*) FROM txn_audit WHERE coalesce(target,'') LIKE '%' || $1 || '%' OR action LIKE '%' || $1 || '%'",
            &[&token],
        )
        .await
        .unwrap()
        .get(0);
    let in_txn: i64 =
        c.query_one("SELECT count(*) FROM txn WHERE coalesce(tool,'') LIKE '%' || $1 || '%'", &[&token]).await.unwrap().get(0);
    let in_idem: i64 =
        c.query_one("SELECT count(*) FROM idempotency WHERE response::text LIKE '%' || $1 || '%'", &[&token]).await.unwrap().get(0);
    assert_eq!((in_audit, in_txn, in_idem), (0, 0, 0));
    // an Idempotency-Key does not make the kernel answer from a store: a repeat is judged anew
    let r = reqwest::Client::new()
        .post(format!("{}/v1/operator/hosts/me/deployments/{}/token", e.base, dep["id"].as_str().unwrap()))
        .bearer_auth(&t1)
        .header("idempotency-key", "k1")
        .json(&json!({"reason": "start"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);

    // the shipper: a deployment of the operator tenant itself, the same bridge
    let a = e.ok("POST", "/v1/modules/dronemod/activate", None, &e.ops.token).await;
    assert!(a.get("warnings").is_none(), "{a}");
    let ship = e.deployment_of(e.ops.tenant).await;
    e.approve(&ship).await;
    let (old_ship, _) = e.drone_token(&e.ops.token, &ship["drone"]).await;
    let (st, v) = e.bridge(&t1, &ship, "start").await;
    assert_eq!(st, 200, "{v}");
    // acknowledged by the controller before the drone starts
    e.ack(&t1, &ship, &v["tokenId"]).await;
    assert_eq!(e.me(&old_ship).await.0, 401);
    assert_eq!(e.me(v["token"].as_str().unwrap()).await.0, 200);
    let lines = e.audit(e.ops.tenant).await;
    assert!(lines.iter().filter(|(_, a, _, _)| a == "bridge.issued").count() >= 2, "{lines:?}");
}

/// 246: reasons that do not fit the state are refused; a repeat after a lost answer replaces the
/// provisional token without touching the cap, at most 5 times; a provisional token lapses after
/// 10 minutes; the seventh acknowledged token in 24 hours is `bridge.cap`; another host's
/// deployment is not found, an unapproved one is refused; a person gets no token over the route;
/// the controller revokes no token of a drone, but its own.
#[tokio::test]
async fn bridge_reasons_repeats_and_cap() {
    let e = env("hosts_246").await;
    let (h1, t1, _) = e.host("h1").await;
    let (h2, t2, _) = e.host("h2").await;
    // two hosts: the deployment waits for its host
    let (plain, dep) = e.tenant_with_drone("plain").await;
    assert_eq!(dep["host"], Value::Null);
    let path = format!("/v1/operator/deployments/{}", dep["id"].as_str().unwrap());
    let (st, v) = e.req("PATCH", &path, Some(json!({"state": "approved"})), &e.ops.token).await;
    assert_eq!((st, err(&v)), (409, "deployment.no_host"), "{v}");
    e.ok("PATCH", &path, Some(json!({"state": "approved", "host": h1})), &e.ops.token).await;
    let drone = dep["drone"].clone();
    let (old, _) = e.drone_token(&plain.token, &drone).await;

    // another host's deployment does not exist for it; a person gets nothing over the route
    let (st, v) = e.bridge(&t2, &dep, "start").await;
    assert_eq!((st, err(&v)), (404, "object.not_found"), "{v}");
    let (st, v) = e.bridge(&e.ops.token, &dep, "start").await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");

    // a lost answer: repeats replace the provisional token; the old token of the running drone
    // keeps working; the sixth repeat is refused
    let (st, first) = e.bridge(&t1, &dep, "start").await;
    assert_eq!(st, 200, "{first}");
    let mut last = first.clone();
    for i in 1..=5 {
        let (st, v) = e.bridge(&t1, &dep, "start").await;
        assert_eq!(st, 200, "repeat {i}: {v}");
        let (st, x) = e.me(last["token"].as_str().unwrap()).await;
        assert_eq!((st, err(&x)), (401, "auth.revoked_token"), "replaced token, repeat {i}: {x}");
        assert_eq!(e.me(&old).await.0, 200, "the running drone's token, repeat {i}");
        last = v;
    }
    let (st, v) = e.bridge(&t1, &dep, "start").await;
    assert_eq!((st, err(&v)), (429, "bridge.retry_limit"), "{v}");
    // a repeat names the reason of the open provisional token, even when another one fits
    e.ok("PATCH", &path, Some(json!({"recoverAllowed": true})), &e.ops.token).await;
    let (st, v) = e.bridge(&t1, &dep, "recover").await;
    assert_eq!((st, err(&v)), (409, "bridge.reason_mismatch"), "{v}");
    assert_eq!(v["params"]["open"], "start", "{v}");
    // the replacements did not count against the cap
    let c = e.store.client().await.unwrap();
    let acked = |dep: Uuid| {
        let c = &c;
        async move {
            c.query_one("SELECT count(*) FROM bridge_token WHERE deployment=$1 AND acked_at IS NOT NULL", &[&dep])
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    let dep_id = id_of(&dep["id"]);
    assert_eq!(acked(dep_id).await, 0);
    e.ack(&t1, &dep, &last["tokenId"]).await; // 1
    assert_eq!(e.me(&old).await.0, 401);

    // reasons that do not fit
    for reason in ["start", "due", "replace", "recover"] {
        let (st, v) = e.bridge(&t1, &dep, reason).await;
        assert_eq!((st, err(&v)), (409, "bridge.reason_mismatch"), "{reason}: {v}");
    }
    let (st, v) = e.bridge(&t1, &dep, "later").await;
    assert_eq!((st, err(&v)), (400, "bridge.bad_reason"), "{v}");

    // recover with the operator's mark: once
    e.ok("PATCH", &path, Some(json!({"recoverAllowed": true})), &e.ops.token).await;
    let desired = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1).await;
    assert_eq!(desired["deployments"][0]["recoverAllowed"], true);
    let (st, v) = e.bridge(&t1, &dep, "recover").await;
    assert_eq!(st, 200, "{v}");
    e.ack(&t1, &dep, &v["tokenId"]).await; // 2
    assert_eq!(e.deployment_of(plain.tenant).await["recoverAllowed"], false);
    let (st, v) = e.bridge(&t1, &dep, "recover").await;
    assert_eq!((st, err(&v)), (409, "bridge.reason_mismatch"), "{v}");

    // replace after a booked host change: the new host asks
    e.ok("PATCH", &path, Some(json!({"host": h2})), &e.ops.token).await;
    let (st, v) = e.bridge(&t1, &dep, "replace").await;
    assert_eq!((st, err(&v)), (404, "object.not_found"), "{v}");
    let (st, v) = e.bridge(&t2, &dep, "replace").await;
    assert_eq!(st, 200, "{v}");
    let (st, _) = e.me(v["token"].as_str().unwrap()).await; // 3, by sign-in
    assert_eq!(st, 200);
    let (st, v) = e.bridge(&t2, &dep, "replace").await;
    assert_eq!((st, err(&v)), (409, "bridge.reason_mismatch"), "{v}");

    // due: the running token expires within 14 days
    c.execute("UPDATE t_base_token SET \"expiresAt\" = now() + interval '3 days' WHERE tenant_id=$1 AND \"account\"::uuid=$2 AND valid_to IS NULL AND \"revokedAt\" IS NULL", &[&plain.tenant, &id_of(&drone)]).await.unwrap();
    let desired = e.ok("GET", "/v1/operator/hosts/me/desired", None, &t2).await;
    assert!(desired["deployments"][0]["tokenDue"].is_string(), "{desired}");
    let (st, v) = e.bridge(&t2, &dep, "due").await;
    assert_eq!(st, 200, "{v}");
    e.ack(&t2, &dep, &v["tokenId"]).await; // 4

    // a provisional token lapses unacknowledged after 10 minutes; the next call is a new issue
    e.ok("PATCH", &path, Some(json!({"recoverAllowed": true})), &e.ops.token).await;
    let (st, lapsing) = e.bridge(&t2, &dep, "recover").await;
    assert_eq!(st, 200, "{lapsing}");
    c.execute(
        "UPDATE t_base_token SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=$1 AND valid_to IS NULL",
        &[&id_of(&lapsing["tokenId"])],
    )
    .await
    .unwrap();
    let (st, v) = e.me(lapsing["token"].as_str().unwrap()).await;
    assert_eq!((st, err(&v)), (401, "auth.expired_token"), "{v}");
    let (st, v) = e.bridge(&t2, &dep, "recover").await;
    assert_eq!(st, 200, "{v}");
    let replaces: i32 = c.query_one("SELECT replaces FROM bridge_token WHERE token=$1", &[&id_of(&v["tokenId"])]).await.unwrap().get(0);
    assert_eq!(replaces, 0);
    e.ack(&t2, &dep, &v["tokenId"]).await; // 5
    e.ok("PATCH", &path, Some(json!({"recoverAllowed": true})), &e.ops.token).await;
    let (st, v) = e.bridge(&t2, &dep, "recover").await;
    assert_eq!(st, 200, "{v}");
    e.ack(&t2, &dep, &v["tokenId"]).await; // 6
    assert_eq!(acked(dep_id).await, 6);
    // the seventh acknowledged token in 24 hours
    e.ok("PATCH", &path, Some(json!({"recoverAllowed": true})), &e.ops.token).await;
    let (st, v) = e.bridge(&t2, &dep, "recover").await;
    assert_eq!((st, err(&v)), (429, "bridge.cap"), "{v}");

    // stopped: not approved
    e.ok("PATCH", &path, Some(json!({"state": "stopped"})), &e.ops.token).await;
    let (st, v) = e.bridge(&t2, &dep, "recover").await;
    assert_eq!((st, err(&v)), (409, "deployment.not_approved"), "{v}");

    // the controller revokes no drone token, but its own
    let (_, drone_tid) = e.drone_token(&plain.token, &drone).await;
    let (st, v) = e.req("DELETE", &format!("/v1/tokens/{drone_tid}"), None, &t2).await;
    assert_eq!((st, err(&v)), (404, "token.not_found"), "{v}");
    let mine = e.ok("POST", "/v1/tokens", Some(json!({})), &t2).await;
    let mine_tok = mine["token"].as_str().unwrap();
    e.ok("DELETE", &format!("/v1/tokens/{}", mine["id"].as_str().unwrap()), None, mine_tok).await;
    let (st, _) = e.me(mine_tok).await;
    assert_eq!(st, 401);

    // replacing a host: its account is locked and its tokens end, as do the drones' of its
    // deployments; the deployments get a booked host change
    e.ok("PATCH", &path, Some(json!({"state": "approved"})), &e.ops.token).await;
    let (drone_tok, _) = e.drone_token(&plain.token, &drone).await;
    let v = e.ok("POST", &format!("/v1/operator/hosts/{h2}/account"), None, &e.ops.token).await;
    let t2b = v["token"]["token"].as_str().unwrap().to_string();
    assert_eq!(e.me(&t2).await.0, 401);
    assert_eq!(e.me(&drone_tok).await.0, 401);
    let (st, v) = e.bridge(&t2b, &dep, "replace").await;
    assert_eq!((st, err(&v)), (429, "bridge.cap"), "the cap still holds after the replacement: {v}");
    let _ = h1;
}

/// The drones section of a package: `module.json` and `drones.json` must agree and fit the schema.
#[tokio::test]
async fn packages_with_drone_forms() {
    use sha2::Digest;
    let base = std::env::temp_dir().join(format!("i3cm-hosts-pkg-{}", Uuid::new_v4()));
    let dir = base.join("modules");
    std::fs::create_dir_all(&dir).unwrap();
    let url = db_named("hosts_pkg");
    // the server's catalog, as the installer reads it
    let cat = base.join("catalog.json");
    std::fs::copy(i3cm_server::test_catalog(), &cat).unwrap();
    let pack = |section: Option<Value>, file: Option<Value>, name: &str| {
        let mut part = json!({"format": 1, "modules": [{"name": name, "version": "1.0.0", "requires": [], "rooms": [], "profiles": [], "i18n": {}}], "types": [], "references": [], "textTypes": []});
        if let Some(s) = section {
            part["modules"][0]["drones"] = s;
        }
        let mut files: Vec<(String, Vec<u8>)> = vec![("module.json".into(), serde_json::to_vec(&part).unwrap())];
        if let Some(f) = file {
            files.push(("drones.json".into(), serde_json::to_vec(&f).unwrap()));
        }
        let sums: String = files.iter().map(|(n, d)| format!("{}  {n}\n", hex::encode(sha2::Sha256::digest(d)))).collect();
        files.push(("SHA256SUMS".into(), sums.into_bytes()));
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
        for (n, d) in &files {
            let mut h = tar::Header::new_gnu();
            h.set_size(d.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, n, d.as_slice()).unwrap();
        }
        let p = base.join(format!("{name}-1.0.0.tar.gz"));
        std::fs::write(&p, b.into_inner().unwrap().finish().unwrap()).unwrap();
        p
    };
    let trust = i3cm_server::install::Trust { allow_unsigned: true, ..Default::default() };
    let good = drones_section();
    let mut bad = drones_section();
    bad["drones"]["worker"]["size"] = json!("XL");
    let mut other = drones_section();
    other["drones"]["worker"]["size"] = json!("M");
    for (section, file, name, want) in [
        (Some(bad.clone()), Some(bad.clone()), "dbad", Some("module.drones_invalid")),
        (Some(good.clone()), None, "dnofile", Some("module.drones_invalid")),
        (None, Some(good.clone()), "dnosection", Some("module.drones_invalid")),
        (Some(good.clone()), Some(other.clone()), "ddiffer", Some("module.drones_invalid")),
        (Some(good.clone()), Some(good.clone()), "dgood", None),
    ] {
        let p = pack(section, file, name);
        let r = i3cm_server::install::install_with(&url, &cat, &dir, &p, &trust).await;
        match want {
            Some(id) => assert!(r.as_ref().is_err_and(|e| e.to_string().contains(id)), "{name}: {:?}", r.map(|i| i.module)),
            None => assert!(r.is_ok(), "{name}: {r:?}"),
        }
    }
    // a module part whose drones section does not fit is left out at load, not the start
    std::fs::write(dir.join("dloaded.json"), serde_json::to_vec(&json!({"format": 1, "modules": [{"name": "dloaded", "requires": [], "rooms": [], "profiles": [], "i18n": {}, "drones": bad}], "types": [], "references": [], "textTypes": []})).unwrap()).unwrap();
    let merged = i3cm_server::install::merged_catalog_checked(&cat, Some(&dir), &|_, _, _| i3cm_server::install::Verdict::Load).unwrap();
    assert!(
        merged.not_loaded.iter().any(|n| n.name == "dloaded" && n.error_id == "module.drones_invalid"),
        "{:?}",
        merged.not_loaded.iter().map(|n| (&n.name, &n.error_id)).collect::<Vec<_>>()
    );
    assert!(merged.catalog.modules.iter().any(|m| m.name == "dgood" && m.drones.is_some()));
}

/// The controller's own token, and what the operator and the tenant can repair or must not break:
/// a renewal ends the old token at its first use; a request of a controller whose token ended while
/// it waited for the host is refused; a deployment whose drone account the tenant deleted gets a new
/// one; a host's account and a deployed drone's token are not the tenant's or an administrator's to
/// remove or replace.
#[tokio::test]
async fn renewal_replacement_in_flight_and_repairs() {
    let e = env("hosts_repair").await;
    let (h1, t1, acc1) = e.host("h1").await;
    let (plain, dep) = e.tenant_with_drone("plain").await;

    // the tenant's administrator deletes the drone account of a requested deployment: approving
    // gives the deployment a new one
    let pc = i3cm_client::Client::new(&e.base, &plain.token);
    let mut o = Order::new();
    o.delete(dep["drone"].as_str().unwrap());
    pc.order(&o).await.unwrap();
    let v = e.approve(&dep).await;
    assert_eq!(v["state"], "approved", "{v}");
    assert_ne!(v["drone"], dep["drone"], "{v}");
    assert!(e.audit(plain.tenant).await.iter().any(|(_, a, _, _)| a == "deployment.drone_renewed"));
    let dep = e.deployment_of(plain.tenant).await;
    let drone = dep["drone"].clone();

    // "New token" on the drone of an approved deployment would strand it
    let (st, v) = e.req("POST", &format!("/v1/drones/{}/rotate-token", drone.as_str().unwrap()), None, &plain.token).await;
    assert_eq!((st, err(&v)), (409, "deployment.active"), "{v}");

    // the host's account is not deleted, also not by the operator tenant's administrator
    let alice = i3cm_client::Client::new(&e.base, &e.ops.token);
    let mut o = Order::new();
    o.delete(acc1);
    let er = alice.order(&o).await.unwrap_err();
    assert!(format!("{er:?}").contains("host.active"), "{er:?}");

    // the controller renews its own token once a day; the old one ends at the first use of the new
    let v = e.ok("POST", "/v1/operator/hosts/me/token/renew", None, &t1).await;
    let t1b = v["token"].as_str().unwrap().to_string();
    assert_eq!(e.me(&t1).await.0, 200, "the old token works until the new one is used");
    let (st, v) = e.req("POST", "/v1/operator/hosts/me/token/renew", None, &t1).await;
    assert_eq!((st, err(&v)), (429, "host.renew_limit"), "{v}");
    e.ok("GET", "/v1/operator/hosts/me/desired", None, &t1b).await;
    let (st, v) = e.me(&t1).await;
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    let c = e.store.client().await.unwrap();
    let days: f64 = c
        .query_one("SELECT extract(epoch FROM t.\"expiresAt\" - now())::float8 / 86400 FROM t_base_token t JOIN host_renewal r ON r.token=t.object_id WHERE t.valid_to IS NULL", &[])
        .await
        .unwrap()
        .get(0);
    assert!(days > 89.0, "{days}");

    // a request of the controller that waits for the host's lock while its token ends (a
    // replacement committing meanwhile) is refused once it gets the lock
    let mut lc = e.store.client().await.unwrap();
    let hold = lc.transaction().await.unwrap();
    hold.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-host:' || ($1::uuid)::text, 0))", &[&h1]).await.unwrap();
    let base = e.base.clone();
    let tok = t1b.clone();
    let dep_id = dep["id"].as_str().unwrap().to_string();
    let waiting = tokio::spawn(async move {
        let r = reqwest::Client::new()
            .post(format!("{base}/v1/operator/hosts/me/deployments/{dep_id}/token"))
            .bearer_auth(&tok)
            .json(&json!({"reason": "start"}))
            .send()
            .await
            .unwrap();
        let st = r.status().as_u16();
        (st, r.json::<Value>().await.unwrap_or(Value::Null))
    });
    let lock_wait = {
        let base = e.base.clone();
        let tok = t1b.clone();
        tokio::spawn(async move {
            let r = reqwest::Client::new()
                .put(format!("{base}/v1/operator/hosts/me/lock"))
                .bearer_auth(&tok)
                .json(&json!({"holder": "late"}))
                .send()
                .await
                .unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap_or(Value::Null))
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!waiting.is_finished() && !lock_wait.is_finished(), "the requests wait for the host's lock");
    c.execute("UPDATE t_base_token SET \"revokedAt\"=now() WHERE tenant_id=$1 AND \"account\"::uuid=$2 AND valid_to IS NULL AND \"revokedAt\" IS NULL", &[&e.ops.tenant, &acc1]).await.unwrap();
    hold.commit().await.unwrap();
    let (st, v) = waiting.await.unwrap();
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    let (st, v) = lock_wait.await.unwrap();
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    let issued: i64 = c.query_one("SELECT count(*) FROM bridge_token WHERE deployment=$1", &[&id_of(&dep["id"])]).await.unwrap().get(0);
    assert_eq!(issued, 0);
    // the real replacement: the new controller is not held up by the old one's lock
    let v = e.ok("POST", &format!("/v1/operator/hosts/{h1}/account"), None, &e.ops.token).await;
    let t1c = v["token"]["token"].as_str().unwrap().to_string();
    e.ok("PUT", "/v1/operator/hosts/me/lock", Some(json!({"holder": "new"})), &t1c).await;
}

/// The controller's long poll answers at once for an older generation, wakes at a change while it
/// waits, and otherwise ends after `wait` with `changed: false`. A report that changes the
/// trusted lists or the kind of runtime leaves an audit line; a new version of the same list does
/// not. The transactions of the operator routes, of the controller and of ordinary requests name
/// the token they came with and its label.
#[tokio::test]
async fn long_poll_report_changes_and_tokens_in_transactions() {
    use std::time::{Duration, Instant};
    let e = env("hosts_events").await;
    let (h1, t1, acc1) = e.host("h1").await;
    let g = e.generation(&t1).await;
    // nothing changes: the wait ends with `changed: false`
    let started = Instant::now();
    let v = e.ok("GET", &format!("/v1/operator/hosts/me/events?after={g}&wait=1"), None, &t1).await;
    assert_eq!((v["changed"].clone(), v["generation"].as_i64()), (json!(false), Some(g)), "{v}");
    assert!(started.elapsed() >= Duration::from_millis(900), "{:?}", started.elapsed());
    // an older generation answers at once
    let started = Instant::now();
    let v = e.ok("GET", &format!("/v1/operator/hosts/me/events?after={}&wait=60", g - 1), None, &t1).await;
    assert_eq!(v["changed"], true, "{v}");
    assert_eq!(v["host"], json!(h1));
    assert!(started.elapsed() < Duration::from_secs(5));
    // a change while it waits wakes it long before the end of the wait
    let (base, tc) = (e.base.clone(), t1.clone());
    let waiting = tokio::spawn(async move {
        let started = Instant::now();
        let v: Value = reqwest::Client::new()
            .get(format!("{base}/v1/operator/hosts/me/events?after={g}&wait=30"))
            .bearer_auth(&tc)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        (v, started.elapsed())
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    e.ok("PATCH", &format!("/v1/operator/hosts/{h1}"), Some(json!({"restartWindow": "always"})), &e.ops.token).await;
    let (v, took) = waiting.await.unwrap();
    assert_eq!(v["changed"], true, "{v}");
    assert!(v["generation"].as_i64().unwrap() > g, "{v}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    // only the controller of a host; a bad query is refused
    let (st, v) = e.req("GET", "/v1/operator/hosts/me/events?after=0&wait=1", None, &e.ops.token).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, v) = e.req("GET", "/v1/operator/hosts/me/events?after=x", None, &t1).await;
    assert_eq!((st, err(&v)), (400, "operator.bad_request"), "{v}");

    // reports: the first one and a new version of a list leave nothing; an own list and another
    // runtime leave one line each, with the controller as actor
    let report = |lists: Value, kind: &str| json!({"format": 1, "host": {"mode": "backend", "runtime": {"kind": kind, "version": "5.4"}, "lists": lists}, "deployments": []});
    let org = json!({"name": "org", "url": "https://lists.example/org", "registries": ["ghcr.io/i3cm-org/"], "rootSha256": "aa", "moduleKeys": ["k1"], "version": 1});
    let changes = || async {
        e.audit(e.ops.tenant)
            .await
            .into_iter()
            .filter(|(_, a, _, _)| a == "host.trust_changed" || a == "host.runtime_changed")
            .collect::<Vec<_>>()
    };
    e.ok("POST", "/v1/operator/hosts/me/report", Some(report(json!([org.clone()]), "podman")), &t1).await;
    let mut org2 = org.clone();
    org2["version"] = json!(2);
    e.ok("POST", "/v1/operator/hosts/me/report", Some(report(json!([org2.clone()]), "podman")), &t1).await;
    assert!(changes().await.is_empty(), "{:?}", changes().await);
    let own =
        json!({"name": "acme", "url": "https://lists.example/acme", "registries": ["acme-"], "rootSha256": "bb", "moduleKeys": ["k2"]});
    e.ok("POST", "/v1/operator/hosts/me/report", Some(report(json!([org2, own]), "docker")), &t1).await;
    let lines = changes().await;
    assert_eq!(lines.len(), 2, "{lines:?}");
    let trust = lines.iter().find(|l| l.1 == "host.trust_changed").unwrap();
    assert_eq!(trust.0, acc1);
    assert_eq!(trust.2.as_deref(), Some(format!("{h1} added=acme").as_str()));
    assert_eq!(trust.3.as_deref(), Some("host:h1"));
    let runtime = lines.iter().find(|l| l.1 == "host.runtime_changed").unwrap();
    assert_eq!(runtime.2.as_deref(), Some(format!("{h1} runtime=podman->docker").as_str()));

    // the token in the transactions: the controller's (report), the operator's (host changed),
    // a labelled token of an ordinary request
    let c = e.store.client().await.unwrap();
    let token_of = |action: &'static str| {
        let c = &c;
        let tenant = e.ops.tenant;
        async move {
            let r = c
                .query_one(
                    "SELECT t.token_id, t.token_label FROM txn t JOIN txn_audit a ON a.tenant_id=t.tenant_id AND a.txn=t.id WHERE a.tenant_id=$1 AND a.action=$2 ORDER BY t.id DESC LIMIT 1",
                    &[&tenant, &action],
                )
                .await
                .unwrap();
            (r.get::<_, Option<Uuid>>(0), r.get::<_, Option<String>>(1))
        }
    };
    let host_token = e.store.authenticate(&t1).await.unwrap().token;
    assert_eq!(token_of("host.trust_changed").await.0, Some(host_token));
    let alice_token = e.store.authenticate(&e.ops.token).await.unwrap().token;
    assert_eq!(token_of("host.changed").await, (Some(alice_token), Some("command line".to_string())));
    let robot = e.ok("POST", "/v1/tokens", Some(json!({"label": "robot"})), &e.ops.token).await;
    let robot_id = id_of(&robot["id"]);
    let client = i3cm_client::Client::new(&e.base, robot["token"].as_str().unwrap());
    let mut o = Order::new();
    o.create("p", None, json!({"base:Person": {"lastName": "erin"}}));
    client.order(&o).await.unwrap();
    let r = c
        .query_one("SELECT count(*), max(token_label) FROM txn WHERE tenant_id=$1 AND token_id=$2", &[&e.ops.tenant, &robot_id])
        .await
        .unwrap();
    assert_eq!((r.get::<_, i64>(0), r.get::<_, Option<String>>(1)), (1, Some("robot".to_string())));
    // the kernel's own transactions name none
    let none: i64 = c.query_one("SELECT count(*) FROM txn WHERE tenant_id=$1 AND token_id IS NULL", &[&e.ops.tenant]).await.unwrap().get(0);
    assert!(none > 0);
}

/// The key of `base:Registered` on `id`, and the module record it links to.
async fn registered(e: &Env, tenant: Uuid, id: Uuid) -> (Option<String>, Option<Uuid>) {
    let c = e.store.client().await.unwrap();
    let key = c
        .query_opt(
            "SELECT \"key\" FROM t_base_registered WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
            &[&tenant, &id],
        )
        .await
        .unwrap()
        .map(|r| r.get(0));
    let module = c
        .query_opt("SELECT b_id FROM r_base_registered_module WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", &[&tenant, &id])
        .await
        .unwrap()
        .map(|r| r.get(0));
    (key, module)
}

/// The drone account the kernel makes for a module's drone form acts for the module: it carries
/// `base:Registered` (`<module>:drone:<form>`, linked to the module's record) as soon as it exists,
/// a module sync registers one that lacks it and changes nothing on a second run, a renewed
/// account is registered again, and a drone the tenant made itself is not registered.
#[tokio::test]
async fn form_drones_are_registered() {
    let e = env("hosts_registered").await;
    let _ = e.host("h1").await;
    let (plain, dep) = e.tenant_with_drone("plain").await;
    let drone = id_of(&dep["drone"]);
    let module: Uuid = {
        let c = e.store.client().await.unwrap();
        c.query_one("SELECT object_id FROM t_base_module WHERE tenant_id=$1 AND name='dronemod' AND valid_to IS NULL", &[&plain.tenant])
            .await
            .unwrap()
            .get(0)
    };
    assert_eq!(registered(&e, plain.tenant, drone).await, (Some("dronemod:drone:worker".into()), Some(module)));

    // an account from before the kernel registered drones: the module sync registers it, once
    {
        let c = e.store.client().await.unwrap();
        c.execute("DELETE FROM r_base_registered_module WHERE tenant_id=$1 AND a_id=$2", &[&plain.tenant, &drone]).await.unwrap();
        c.execute("DELETE FROM t_base_registered WHERE tenant_id=$1 AND object_id=$2", &[&plain.tenant, &drone]).await.unwrap();
        c.execute("DELETE FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND type_name='base:Registered'", &[&plain.tenant, &drone])
            .await
            .unwrap();
    }
    assert_eq!(registered(&e, plain.tenant, drone).await, (None, None));
    let s = e.store.sync_modules(plain.tenant).await.unwrap();
    assert!(s.failed.is_empty(), "{:?}", s.failed);
    assert_eq!(registered(&e, plain.tenant, drone).await, (Some("dronemod:drone:worker".into()), Some(module)));
    let s = e.store.sync_modules(plain.tenant).await.unwrap();
    assert!(!s.changes.iter().any(|c| c.starts_with("dronemod:")), "{:?}", s.changes);
    assert!(e.store.ensure_deployments(plain.tenant).await.unwrap().is_empty());

    // a drone the tenant made itself is none of the module's
    let (st, free) = e.req("POST", "/v1/drones", Some(json!({"name": "free", "profiles": []})), &plain.token).await;
    assert_eq!(st, 200, "{free}");
    let free = id_of(&free["id"]);
    e.store.sync_modules(plain.tenant).await.unwrap();
    assert_eq!(registered(&e, plain.tenant, free).await, (None, None));

    // the tenant's administrator still deletes the registered drone account of a requested
    // deployment; its new account is registered under the same key
    let pc = i3cm_client::Client::new(&e.base, &plain.token);
    let mut o = Order::new();
    o.delete(drone);
    pc.order(&o).await.unwrap();
    let v = e.approve(&dep).await;
    let renewed = id_of(&v["drone"]);
    assert_ne!(renewed, drone);
    assert_eq!(registered(&e, plain.tenant, renewed).await, (Some("dronemod:drone:worker".into()), Some(module)));
}

/// The registered drone account of a drone form is placed, moved and removed from a room by the
/// tenant's administrator like any other account.
#[tokio::test]
async fn form_drones_are_placed_and_moved() {
    let e = env("hosts_placed").await;
    let _ = e.host("h1").await;
    let (plain, dep) = e.tenant_with_drone("plain").await;
    let drone = id_of(&dep["drone"]);
    assert!(registered(&e, plain.tenant, drone).await.0.is_some());
    let pc = i3cm_client::Client::new(&e.base, &plain.token);
    let room = |name: &str| {
        let mut o = Order::new();
        o.create("r", None, json!({"base:Room": {"name": name}}));
        o
    };
    let a = pc.order(&room("a")).await.unwrap().created["r"];
    let b = pc.order(&room("b")).await.unwrap().created["r"];
    let rooms = || async {
        let c = e.store.client().await.unwrap();
        let mut v: Vec<Uuid> = c
            .query("SELECT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&plain.tenant, &drone])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        v.sort();
        v
    };
    let before = rooms().await;
    assert!(!before.contains(&a) && !before.contains(&b), "{before:?}");

    pc.order(Order::new().place(drone, a)).await.unwrap();
    assert!(rooms().await.contains(&a));
    let mut o = Order::new();
    o.ops.push(json!({"op": "move", "id": drone, "room": b, "from": a}));
    pc.order(&o).await.unwrap();
    let now = rooms().await;
    assert!(now.contains(&b) && !now.contains(&a), "{now:?}");
    let mut o = Order::new();
    o.ops.push(json!({"op": "remove", "id": drone, "room": b}));
    pc.order(&o).await.unwrap();
    assert_eq!(rooms().await, before);
    assert_eq!(registered(&e, plain.tenant, drone).await.0.as_deref(), Some("dronemod:drone:worker"));
}

/// Give the drone account `id` the login `login` in every version, as a tenant could before drone
/// names with a colon were refused.
async fn forge_login(e: &Env, tenant: Uuid, id: Uuid, login: &str) {
    let c = e.store.client().await.unwrap();
    let n = c.execute("UPDATE t_base_account SET \"login\"=$3 WHERE tenant_id=$1 AND object_id=$2", &[&tenant, &id, &login]).await.unwrap();
    assert!(n > 0);
}

/// Only a drone account the kernel made for a drone form is taken for the form's and registered:
/// a tenant cannot name a drone like a form's login, an account a tenant made with such a login
/// (before names with a colon were refused) is not taken for the deployment of the form, and a
/// deployment that holds one does not get it registered.
#[tokio::test]
async fn forged_form_drones_are_not_registered() {
    let e = env("hosts_forged").await;
    let _ = e.host("h1").await;
    let t = e.store.init_tenant("forge", "forge-admin").await.unwrap();
    for name in ["dronemod:worker", "dronemod:worker:abcd1234", "a:b"] {
        let (st, v) = e.req("POST", "/v1/drones", Some(json!({"name": name, "profiles": []})), &t.token).await;
        assert_ne!(st, 200, "{v}");
        assert_eq!(err(&v), "drone.bad_name", "{v}");
    }

    // an account of the tenant's with the form's login: the activation takes it not and asks for
    // no deployment
    let (st, v) = e.req("POST", "/v1/drones", Some(json!({"name": "x", "profiles": []})), &t.token).await;
    assert_eq!(st, 200, "{v}");
    let forged = id_of(&v["id"]);
    forge_login(&e, t.tenant, forged, "drone:dronemod:worker").await;
    let a = e.ok("POST", "/v1/modules/dronemod/activate", None, &t.token).await;
    assert!(a["warnings"].to_string().contains("deployment.bad_drone"), "{a}");
    let all = e.ok("GET", "/v1/operator/deployments", None, &e.ops.token).await;
    assert!(!all.as_array().unwrap().iter().any(|d| d["tenant"] == json!(t.tenant)), "{all}");
    e.store.sync_modules(t.tenant).await.unwrap();
    assert_eq!(registered(&e, t.tenant, forged).await, (None, None));

    // a deployment that holds an account the tenant made with a form's login (as the kernel took
    // one before): the module sync leaves it unregistered; the kernel's own stays registered
    let (plain, dep) = e.tenant_with_drone("plain").await;
    let own = id_of(&dep["drone"]);
    assert!(registered(&e, plain.tenant, own).await.0.is_some());
    let (st, v) = e.req("POST", "/v1/drones", Some(json!({"name": "y", "profiles": []})), &plain.token).await;
    assert_eq!(st, 200, "{v}");
    let forged = id_of(&v["id"]);
    forge_login(&e, plain.tenant, forged, "drone:dronemod:worker:abcd1234").await;
    {
        let c = e.store.client().await.unwrap();
        let n = c
            .execute(
                "UPDATE t_base_deployment SET \"drone\"=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&e.ops.tenant, &id_of(&dep["id"]), &forged.to_string()],
            )
            .await
            .unwrap();
        assert_eq!(n, 1);
    }
    let s = e.store.sync_modules(plain.tenant).await.unwrap();
    assert!(s.failed.is_empty(), "{:?}", s.failed);
    assert_eq!(registered(&e, plain.tenant, forged).await, (None, None));
    assert_eq!(registered(&e, plain.tenant, own).await.0.as_deref(), Some("dronemod:drone:worker"));
}

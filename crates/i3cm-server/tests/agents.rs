//! Agents a person invites with a copy of their own rights (`/v1/agent-invitations`): the copy,
//! its exclusions, the read mode, the routes a delegated account never reaches, and the life of an
//! invitation. The module `agents` (`tests/modules/agents`) runs the example module's component
//! under its own name.

use i3cm_server::{EmbeddedDb, serve_with};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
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

/// The database of these tests on the shared embedded server.
fn db_url() -> String {
    db_named("agents_test")
}

/// A database of the shared embedded server, created once.
fn db_named(name: &'static str) -> String {
    static URLS: std::sync::Mutex<Vec<(&'static str, String)>> = std::sync::Mutex::new(Vec::new());
    let mut urls = URLS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, u)) = urls.iter().find(|(n, _)| *n == name) {
        return u.clone();
    }
    let url = create_db(name);
    urls.push((name, url.clone()));
    url
}

fn create_db(name: &'static str) -> String {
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
            db.database(name).await.unwrap()
        })
    })
    .join()
    .unwrap()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn typecat(out: &Path, modules: &[PathBuf]) {
    let root = root();
    let mut cmd = Command::new("node");
    cmd.arg(root.join("tools/typecat/typecat.mjs")).arg(root.join("types"));
    for m in modules {
        cmd.arg("--module").arg(m);
    }
    let st = cmd.arg("--out").arg(out).stdout(std::process::Stdio::null()).status().expect("node");
    assert!(st.success(), "typecat failed");
}

/// The example component, built once, in a modules directory as `agents.wasm`, and a catalog with
/// the module; returns (catalog, modules directory).
fn setup() -> &'static (PathBuf, PathBuf) {
    static S: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    S.get_or_init(|| {
        // redeeming many invitations: each request names its own address behind a trusted proxy
        unsafe { std::env::set_var("I3CM_TRUSTED_PROXIES", "127.0.0.1") };
        let root = root();
        let ex = root.join("examples/example-module");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component failed (rustup target add wasm32-wasip2)");
        let out = std::env::temp_dir().join(format!("i3cm-agents-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        typecat(&cat, &[root.join("tests/modules/agents")]);
        let wasm = ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm");
        std::fs::copy(&wasm, out.join("agents.wasm")).unwrap();
        (cat, out)
    })
}

/// The example component built against `i3cm:module@0.13.0` as `agents.wasm` (with `tx`), and a
/// catalog with the module; returns (catalog, modules directory).
fn v13_setup() -> &'static (PathBuf, PathBuf) {
    static S: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    S.get_or_init(|| {
        unsafe { std::env::set_var("I3CM_TRUSTED_PROXIES", "127.0.0.1") };
        let root = root();
        let ex = root.join("examples/example-module");
        // the same target directory as the 0.13.0 build of tests/modules.rs: one build serves
        // both test binaries (cargo locks the directory while one of them builds)
        let target = ex.join("ops/target/v13");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v13", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component against 0.13.0 failed");
        let out = std::env::temp_dir().join(format!("i3cm-agents-v13-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        typecat(&cat, &[root.join("tests/modules/agents")]);
        std::fs::copy(target.join("wasm32-wasip2/release/i3cm_example_module.wasm"), out.join("agents.wasm")).unwrap();
        (cat, out)
    })
}

/// The example component built against `i3cm:module@0.11.0` as `crew.wasm` and `crew2.wasm`, and
/// a catalog with the modules `crew` and `crew2`; returns (catalog, modules directory).
fn crew_setup() -> &'static (PathBuf, PathBuf) {
    static S: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    S.get_or_init(|| {
        unsafe { std::env::set_var("I3CM_TRUSTED_PROXIES", "127.0.0.1") };
        let root = root();
        let ex = root.join("examples/example-module");
        let target = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("example-v11");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--features", "v11", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component against 0.11.0 failed");
        let wasm = target.join("wasm32-wasip2/release/i3cm_example_module.wasm");
        let bytes = std::fs::read(&wasm).unwrap();
        assert!(bytes.windows(b"i3cm:module/host@0.11.0".len()).any(|w| w == b"i3cm:module/host@0.11.0"), "built against 0.11.0");
        let out = std::env::temp_dir().join(format!("i3cm-crew-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        typecat(&cat, &[root.join("tests/modules/crew"), root.join("tests/modules/crew2")]);
        for m in ["crew", "crew2"] {
            std::fs::copy(&wasm, out.join(format!("{m}.wasm"))).unwrap();
        }
        let _ = std::fs::remove_dir_all(&target);
        (cat, out)
    })
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap())
}

fn rand_byte() -> u8 {
    (Uuid::new_v4().as_u128() % 250) as u8 + 1
}

struct Env {
    base: String,
    token: String,
    store: Store,
    tenant: Uuid,
    root: Uuid,
    http: reqwest::Client,
}

impl Env {
    async fn new() -> Env {
        let (cat, dir) = setup();
        Env::with(cat, dir, &db_url(), &["agents"]).await
    }

    /// The module `agents` with the example component built against 0.13.0, on a database of its
    /// own.
    async fn v13() -> Env {
        let (cat, dir) = v13_setup();
        Env::with(cat, dir, &db_named("agents_v13_test"), &["agents"]).await
    }

    /// The modules `crew` and `crew2` (the example component built against 0.11.0), on a database of
    /// their own.
    async fn crew() -> Env {
        let (cat, dir) = crew_setup();
        Env::with(cat, dir, &db_named("crew_test"), &["crew", "crew2"]).await
    }

    async fn with(cat: &Path, dir: &Path, url: &str, modules: &[&str]) -> Env {
        let data = std::env::temp_dir().join(format!("i3cm-agents-data-{}", Uuid::new_v4()));
        let store = Store::connect(url, i3cm_server::load_catalog(cat).unwrap(), 16).await.unwrap().with_files(&data).unwrap();
        let rt =
            i3cm_server::runtime_with(&store, dir, &i3cm_server::install::Trust { allow_unsigned: true, ..Default::default() }).unwrap();
        let init = store.init_tenant(&format!("p-{}", Uuid::new_v4()), "admin").await.unwrap();
        let (addr, _t) = serve_with(store.clone(), Some(rt), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let e = Env {
            base: format!("http://{addr}"),
            token: init.token,
            store,
            tenant: init.tenant,
            root: init.root_room,
            http: reqwest::Client::new(),
        };
        for m in modules {
            let (code, v) = e.call("POST", &e.token.clone(), &format!("/v1/modules/{m}/activate"), Some(json!({}))).await;
            assert_eq!(code, 200, "{v}");
        }
        e
    }

    /// A request with a bearer token. A collision with a parallel writer (`order.retry`) is
    /// repeated, as any client does.
    async fn call(&self, method: &str, token: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        for attempt in 0.. {
            let mut r = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base)).bearer_auth(token);
            if let Some(b) = &body {
                r = r.json(b);
            }
            let r = r.send().await.unwrap();
            let code = r.status().as_u16();
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if code == 409 && v["error_id"] == "order.retry" && attempt < 5 {
                tokio::time::sleep(std::time::Duration::from_millis(50 << attempt)).await;
                continue;
            }
            return (code, v);
        }
        unreachable!()
    }

    async fn admin(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(method, &self.token, path, body).await
    }

    /// A person with the given profiles (at the root) and a token.
    async fn person(&self, login: &str, profiles: &[&str]) -> (Uuid, String) {
        let (code, v) = self
            .admin(
                "POST",
                "/v1/orders",
                Some(json!({"ops": [
                    {"op": "create", "ref": "p", "types": {"base:Person": {"lastName": login}, "base:PersonAccount": {"login": login}}}
                ]})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = Uuid::parse_str(v["created"]["p"].as_str().unwrap()).unwrap();
        for p in profiles {
            self.assign(p, id, None, false).await;
        }
        (id, self.store.create_token_unchecked(self.tenant, id, Some(1)).await.unwrap().token)
    }

    /// An agent account with a token.
    async fn agent(&self, login: &str) -> (Uuid, String) {
        let (code, v) = self
            .admin(
                "POST",
                "/v1/orders",
                Some(json!({"ops": [{"op": "create", "ref": "a", "types": {"base:AgentAccount": {"login": login}}}]})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let id = Uuid::parse_str(v["created"]["a"].as_str().unwrap()).unwrap();
        (id, self.store.create_token_unchecked(self.tenant, id, Some(1)).await.unwrap().token)
    }

    /// The audit lines of the tenant with this action: (identity, target).
    async fn audit(&self, action: &str) -> Vec<(Uuid, Option<String>)> {
        let c = self.store.client().await.unwrap();
        c.query("SELECT identity, target FROM txn_audit WHERE tenant_id=$1 AND action=$2 ORDER BY txn, seq", &[&self.tenant, &action])
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect()
    }

    /// A device cookie for the holder of `token` (a self-invitation, redeemed).
    async fn cookie(&self, token: &str) -> String {
        let (st, inv) = self.call("POST", token, "/v1/invitations", Some(json!({}))).await;
        assert_eq!(st, 200, "{inv}");
        let r = self
            .http
            .post(format!("{}/v1/invitations/redeem", self.base))
            .header("x-i3cm-request", "1")
            .header("x-real-ip", format!("10.9.{}.{}", rand_byte(), rand_byte()))
            .json(&json!({"secret": inv["secret"], "deviceName": "laptop"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let c = r.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
        c.split(';').next().unwrap().trim().strip_prefix("i3cm_device=").unwrap().to_string()
    }

    async fn with_cookie(&self, method: &str, cookie: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.base))
            .header("cookie", format!("i3cm_device={cookie}"))
            .header("x-i3cm-request", "1");
        if let Some(b) = body {
            r = r.json(&b);
        }
        let r = r.send().await.unwrap();
        let code = r.status().as_u16();
        (code, r.json().await.unwrap_or(Value::Null))
    }

    /// The id the answer names under `created.<local>`.
    fn created(v: &Value, local: &str) -> Uuid {
        Uuid::parse_str(v["created"][local].as_str().unwrap_or_else(|| panic!("{local} not created: {v}"))).unwrap()
    }

    /// An order of the holder of `token`.
    async fn order(&self, token: &str, ops: Value) -> (u16, Value) {
        self.call("POST", token, "/v1/orders", Some(json!({"ops": ops}))).await
    }

    /// The module's own room `agents`.
    async fn module_room(&self) -> Uuid {
        self.sql_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='agents'", &[&self.tenant]).await
    }

    /// A room under the root.
    async fn room(&self, name: &str) -> Uuid {
        let (code, v) = self
            .order(
                &self.token,
                json!([
                    {"op": "create", "ref": "r", "types": {"base:Room": {"name": name}}},
                    {"op": "link", "reference": "base:Room.parent", "from": "r", "to": self.root}
                ]),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        Self::created(&v, "r")
    }

    /// A document in `room` (the root: none), made by the holder of `token`.
    async fn doc(&self, token: &str, room: Option<Uuid>, title: &str) -> (u16, Value) {
        let op = json!({"op": "create", "ref": "d", "room": room.unwrap_or(self.root), "types": {"agents:Doc": {"title": title}}});
        self.order(token, json!([op])).await
    }

    /// Assign a profile (as the tenant administrator): its id.
    async fn assign(&self, profile: &str, carrier: Uuid, room: Option<Uuid>, profile_rooms: bool) -> Uuid {
        let mut t = json!({"profile": profile});
        if profile_rooms {
            t["profileRooms"] = json!(true);
        }
        let mut op = json!({"op": "create", "ref": "a", "types": {"base:Assignment": t}});
        if let Some(r) = room {
            op["room"] = json!(r);
        }
        let (code, v) =
            self.order(&self.token, json!([op, {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": carrier}])).await;
        assert_eq!(code, 200, "{profile}: {v}");
        Self::created(&v, "a")
    }

    /// A group (with `members`); its id.
    async fn group(&self, name: &str, members: &[Uuid]) -> Uuid {
        let (code, v) = self.order(&self.token, json!([{"op": "create", "ref": "g", "types": {"base:Group": {"name": name}}}])).await;
        assert_eq!(code, 200, "{v}");
        let g = Self::created(&v, "g");
        for m in members {
            let (code, v) = self.add_member(&self.token, g, *m).await;
            assert_eq!(code, 200, "{v}");
        }
        g
    }

    async fn add_member(&self, token: &str, group: Uuid, member: Uuid) -> (u16, Value) {
        self.order(
            token,
            json!([
                {"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}},
                {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": group},
                {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": member}
            ]),
        )
        .await
    }

    /// Invite an agent (the answer as it came).
    async fn invite(&self, token: &str, body: Value) -> (u16, Value) {
        self.call("POST", token, "/v1/agent-invitations", Some(body)).await
    }

    /// Redeem an agent invitation: (status, answer).
    async fn redeem(&self, secret: &str) -> (u16, Value) {
        let r = self
            .http
            .post(format!("{}/v1/invitations/redeem", self.base))
            .header("x-i3cm-request", "1")
            .header("x-real-ip", format!("10.8.{}.{}", rand_byte(), rand_byte()))
            .json(&json!({"secret": secret}))
            .send()
            .await
            .unwrap();
        let code = r.status().as_u16();
        assert!(r.headers().get("set-cookie").is_none(), "an agent gets no cookie");
        (code, r.json().await.unwrap_or(Value::Null))
    }

    /// Invite and redeem: (invitation id, agent account, agent token).
    async fn invited(&self, token: &str, mode: &str) -> (Uuid, Uuid, String) {
        let (code, v) = self.invite(token, json!({"label": format!("{mode} agent"), "mode": mode})).await;
        assert_eq!(code, 200, "{v}");
        let (code, r) = self.redeem(v["secret"].as_str().unwrap()).await;
        assert_eq!(code, 200, "{r}");
        assert_eq!(r["account"], v["account"]);
        (
            Uuid::parse_str(v["id"].as_str().unwrap()).unwrap(),
            Uuid::parse_str(v["account"].as_str().unwrap()).unwrap(),
            r["token"].as_str().unwrap().to_string(),
        )
    }

    /// The agent's assignments as its sponsor sees them: (profile, room, profileRooms, mask, id).
    async fn copy(&self, token: &str, inv: Uuid) -> Vec<(String, Uuid, bool, Option<String>, Uuid)> {
        let (code, v) = self.call("GET", token, &format!("/v1/agent-invitations/{inv}/assignments"), None).await;
        assert_eq!(code, 200, "{v}");
        v["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["profile"].as_str().unwrap().to_string(),
                    Uuid::parse_str(a["room"].as_str().unwrap()).unwrap(),
                    a["profileRooms"].as_bool().unwrap(),
                    a["mask"].as_str().map(str::to_string),
                    Uuid::parse_str(a["id"].as_str().unwrap()).unwrap(),
                )
            })
            .collect()
    }

    /// The sponsor's entry of invitation `inv` in `GET /v1/agent-invitations`.
    async fn entry(&self, token: &str, inv: Uuid) -> Value {
        let (code, v) = self.call("GET", token, "/v1/agent-invitations", None).await;
        assert_eq!(code, 200, "{v}");
        v.as_array().unwrap().iter().find(|i| i["id"] == json!(inv)).cloned().unwrap_or_else(|| panic!("{inv} not listed: {v}"))
    }

    async fn deactivate(&self, account: Uuid, off: bool) {
        let (code, v) =
            self.admin("PATCH", &format!("/v1/objects/{account}"), Some(json!({"types": {"base:Account": {"deactivated": off}}}))).await;
        assert_eq!(code, 200, "{v}");
    }

    async fn sql_one<T: for<'a> tokio_postgres::types::FromSql<'a>>(&self, q: &str, p: &[&(dyn tokio_postgres::types::ToSql + Sync)]) -> T {
        self.store.client().await.unwrap().query_one(q, p).await.unwrap().get(0)
    }
}

fn id_of(v: &Value) -> Uuid {
    Env::created(v, "d")
}

/// a person invites an agent in mode `own`; its token lives 90 days (365 when
/// asked, 366 is refused); it deletes, freezes, places and removes where the person could and
/// takes write locks; it has no grant, no administration and no guardian role. Profiles meant for
/// people, assignments a carrier made and administration are not copied. Its orders record the
/// person (`onBehalfOf`).
#[test]
fn an_own_agent_acts_with_a_copy_of_the_persons_rights() {
    rt().block_on(async {
        let e = Env::new().await;
        let room = e.room("work").await;
        let other = e.room("other").await;
        let extra = e.room("extra").await;
        let (person, pt) = e.person("ada", &["base:agentInviter", "agents:personal", "agents:granter"]).await;
        e.assign("agents:writer", person, Some(room), false).await;
        e.assign("agents:writer", person, Some(extra), false).await;
        e.assign("agents:reader", person, Some(other), false).await;
        // an assignment the module's carrier makes for the person: the module's state, not copied
        let mroom = e.module_room().await;
        let (code, v) = e.admin("POST", "/v1/modules/agents/ops/orderAsSystem", Some(json!({"order": [
            {"op": "create", "ref": "a", "room": mroom, "types": {"base:Assignment": {"profile": "agents:reader"}}},
            {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": person}
        ]}))).await;
        assert_eq!(code, 200, "{v}");

        // lifetimes: 366 days is refused, 365 is taken; the default is 90
        let (code, v) = e.invite(&pt, json!({"label": "too long", "mode": "own", "tokenDays": 366})).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("invitation.ttl")), "{v}");
        let (code, v) = e.invite(&pt, json!({"label": "a year", "mode": "own", "tokenDays": 365})).await;
        assert_eq!(code, 200, "{v}");
        let (code, r) = e.redeem(v["secret"].as_str().unwrap()).await;
        assert_eq!(code, 200, "{r}");
        let days = (chrono::DateTime::parse_from_rfc3339(r["expires"].as_str().unwrap()).unwrap().timestamp() - chrono::Utc::now().timestamp()) / 86400;
        assert!((364..=365).contains(&days), "{r}");
        let (inv, agent, at) = e.invited(&pt, "own").await;
        let tok: chrono::DateTime<chrono::Utc> = e.sql_one("SELECT max(\"expiresAt\") FROM t_base_token WHERE \"account\"=$1::text AND valid_to IS NULL", &[&agent.to_string()]).await;
        assert!(((tok - chrono::Utc::now()).num_days() - 90).abs() <= 1, "{tok}");

        // the copy: writer in two rooms, reader in the other room; nothing else
        let mut copy: Vec<(String, Uuid)> = e.copy(&pt, inv).await.into_iter().map(|(p, r, _, m, _)| {
            assert_eq!(m, None, "mode own copies without a mask");
            (p, r)
        }).collect();
        copy.sort();
        let mut want = vec![("agents:reader".to_string(), other), ("agents:writer".to_string(), room), ("agents:writer".to_string(), extra)];
        want.sort();
        assert_eq!(copy, want);
        let origins: Vec<String> = e.store.client().await.unwrap()
            .query("SELECT DISTINCT coalesce(a.\"origin\", '') FROM room_grant g JOIN t_base_assignment a ON a.object_id=g.assignment_id AND a.valid_to IS NULL WHERE g.holder=$1", &[&agent]).await
            .unwrap().iter().map(|r| r.get(0)).collect();
        assert_eq!(origins, vec!["agentCopy".to_string()]);

        // it works where the person could: create, write, freeze, place, remove, delete, lock
        let (code, v) = e.doc(&at, Some(room), "by the agent").await;
        assert_eq!(code, 200, "{v}");
        let d = id_of(&v);
        let (code, v) = e.call("PATCH", &at, &format!("/v1/objects/{d}"), Some(json!({"types": {"agents:Doc": {"title": "changed"}}}))).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(&at, json!([{"op": "place", "id": d, "room": extra}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(&at, json!([{"op": "remove", "id": d, "room": extra}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("POST", &at, "/v1/locks", Some(json!({"objects": [d], "mode": "write"}))).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.doc(&at, Some(room), "to freeze").await;
        assert_eq!(code, 200, "{v}");
        let f = id_of(&v);
        let (code, v) = e.order(&at, json!([{"op": "freeze", "id": f}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.doc(&at, Some(room), "to delete").await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("DELETE", &at, &format!("/v1/objects/{}", id_of(&v)), None).await;
        assert_eq!(code, 200, "{v}");
        // only read in the other room
        let (code, v) = e.doc(&at, Some(other), "not here").await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");

        // no grant, though the person has it: no assignment, no membership
        let (code, v) = e.order(&at, json!([
            {"op": "create", "ref": "a", "types": {"base:Assignment": {"profile": "agents:reader"}}},
            {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": person}
        ])).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        // ... and no lock of another holder broken
        let (code, v) = e.call("POST", &pt, "/v1/locks", Some(json!({"objects": [f], "mode": "read"}))).await;
        assert!(code == 200 || code == 409, "{v}");

        // its orders name the person
        let n: i64 = e.sql_one("SELECT count(*) FROM txn WHERE tenant_id=$1 AND account=$2 AND on_behalf_of=$3", &[&e.tenant, &agent, &person]).await;
        assert!(n >= 5, "{n}");
        let lines: i64 = e.sql_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND identity=$2 AND on_behalf_of IS DISTINCT FROM $3", &[&e.tenant, &agent, &person]).await;
        assert_eq!(lines, 0, "every audit line of the agent names the person");
        let (code, v) = e.admin("POST", "/v1/modules/agents/ops/echo", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        let none: i64 = e.sql_one("SELECT count(*) FROM txn WHERE tenant_id=$1 AND account<>$2 AND on_behalf_of IS NOT NULL", &[&e.tenant, &agent]).await;
        assert_eq!(none, 0);
    });
}

/// a delegated account is refused at the routes of tokens, devices, invitations,
/// agent invitations, assignments, drones, workers, module activation, installations, generators,
/// settings, the operator and backup; its copy shows no administration or grant; a `humanOnly`
/// operation refuses it; module code acting as a carrier for it creates no assignment or
/// membership (it does for the person), and nobody adds it to a group.
#[test]
fn a_delegated_account_never_reaches_administration() {
    rt().block_on(async {
        let e = Env::new().await;
        let (person, pt) = e.person("bea", &["base:agentInviter", "agents:writer", "agents:granter", "base:reader"]).await;
        // the person's own room, with a setting in it
        let (code, v) = e.call("PUT", &pt, "/v1/settings/agents", Some(json!({"values": {"signature": "only-bea-reads-this"}}))).await;
        assert_eq!(code, 200, "{v}");
        let (inv, agent, at) = e.invited(&pt, "own").await;
        for (m, p) in [
            ("GET", "/v1/tokens"), ("POST", "/v1/tokens"), ("GET", "/v1/devices"), ("GET", "/v1/invitations"), ("POST", "/v1/invitations"),
            ("GET", "/v1/agent-invitations"), ("POST", "/v1/agent-invitations"), ("GET", "/v1/assignments"), ("POST", "/v1/assignments"),
            ("GET", "/v1/drones"), ("POST", "/v1/drones"), ("GET", "/v1/workers"), ("POST", "/v1/modules/agents/activate"),
            ("GET", "/v1/installs"), ("GET", "/v1/generators"), ("POST", "/v1/generators"), ("GET", "/v1/settings"),
            ("GET", "/v1/operator/tenants"), ("GET", "/v1/backup/tenants"), ("POST", "/v1/installs"),
            ("DELETE", "/v1/devices/00000000-0000-0000-0000-000000000001"), ("POST", "/v1/drones/00000000-0000-0000-0000-000000000001/rotate-token"),
        ] {
            let body = (m == "POST").then(|| json!({}));
            let (code, v) = e.call(m, &at, p, body).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{m} {p}: {v}");
        }
        // the person reaches them
        let (code, v) = e.call("GET", &pt, "/v1/tokens", None).await;
        assert_eq!(code, 200, "{v}");

        // the copy has neither the inviter's profile nor one that grants
        let profiles: Vec<String> = e.copy(&pt, inv).await.into_iter().map(|c| c.0).collect();
        assert!(profiles.contains(&"agents:writer".to_string()) && profiles.contains(&"base:reader".to_string()), "{profiles:?}");
        assert!(!profiles.iter().any(|p| p == "agents:granter" || p == "base:agentInviter" || p == "base:admin"), "{profiles:?}");

        // the frame lists the page to invite agents for the person, not for the agent
        let names = |v: &Value| v.to_string();
        let (code, v) = e.call("GET", &pt, "/v1/ui/pages", None).await;
        assert!(code == 200 && names(&v).contains("\"invite-agent\""), "{v}");
        let (code, v) = e.call("GET", &at, "/v1/ui/pages", None).await;
        assert!(code == 200 && !names(&v).contains("\"invite-agent\"") && !names(&v).contains("\"devices\""), "{v}");

        // a tenant administrator's agent: no administration, no guardian role, no grant
        let (_, adm_t) = e.person("adm", &["base:admin", "base:agentInviter", "agents:writer"]).await;
        let (adm_inv, _, adm_agent_t) = e.invited(&adm_t, "own").await;
        let profiles: Vec<String> = e.copy(&adm_t, adm_inv).await.into_iter().map(|c| c.0).collect();
        assert_eq!(profiles, vec!["agents:writer".to_string()], "{profiles:?}");
        let (code, v) = e.order(&adm_agent_t, json!([{"op": "create", "ref": "g", "types": {"base:Group": {"name": "by an agent"}}}])).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (code, v) = e.order(&adm_agent_t, json!([{"op": "create", "ref": "r", "types": {"base:Room": {"name": "by an agent"}}}, {"op": "link", "reference": "base:Room.parent", "from": "r", "to": e.root}])).await;
        assert_eq!(code, 404, "the guardian role is not copied: {v}");

        // humanOnly
        let (code, v) = e.call("POST", &at, "/v1/modules/agents/ops/greet", Some(json!({}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("operation.human_only")), "{v}");
        let (code, v) = e.call("POST", &pt, "/v1/modules/agents/ops/greet", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");

        // module code as a carrier, for the agent: no assignment, no membership; for the person it works
        let (other, _) = e.person("other", &[]).await;
        let g = e.group("helpers", &[]).await;
        let mroom = e.module_room().await;
        let grant_order = |what: &str| match what {
            "assignment" => json!({"order": [
                {"op": "create", "ref": "a", "room": mroom, "types": {"base:Assignment": {"profile": "agents:reader"}}},
                {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": other}]}),
            _ => json!({"order": [
                {"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}},
                {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": g},
                {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": other}]}),
        };
        for what in ["assignment", "membership"] {
            let (code, v) = e.call("POST", &at, "/v1/modules/agents/ops/orderAsSystem", Some(grant_order(what))).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "{what}: {v}");
            let (code, v) = e.call("POST", &pt, "/v1/modules/agents/ops/orderAsSystem", Some(grant_order(what))).await;
            assert_eq!(code, 200, "{what}: {v}");
        }
        // nor seats or unseats anyone, before anything of the room or the holder is asked:
        // through module code `grant.reserved`, directly `rights.denied`
        let seat = json!({"order": [{"op": "seat", "room": mroom, "seat": "keeper", "holder": other}]});
        let (code, v) = e.call("POST", &at, "/v1/modules/agents/ops/orderAsSystem", Some(seat)).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["reason"].as_str()), (404, Some("grant.reserved"), Some("delegated")), "{v}");
        let (code, v) = e.order(&at, json!([{"op": "unseat", "room": e.root, "seat": "keeper", "holder": agent}])).await;
        assert_eq!((code, v["error_id"].as_str(), v["params"]["reason"].as_str()), (404, Some("rights.denied"), Some("delegated")), "{v}");

        // nobody adds it to a group, not even the tenant administrator, who cannot read the agent's
        // account: to the administrator it does not exist
        let (code, v) = e.add_member(&e.token, g, agent).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");

        // the person's own room stays closed to it
        let c = e.store.client().await.unwrap();
        let own = e.store.personal_room_on(&**c, e.tenant, person).await.unwrap().expect("the person's own room");
        assert!(e.copy(&pt, inv).await.iter().all(|a| a.1 != own), "the personal room is not copied");
        let (code, v) = e.call("GET", &pt, &format!("/v1/rooms/{own}/objects"), None).await;
        assert!(code == 200 && v.to_string().contains("agents:Prefs"), "the person reads it: {v}");
        let prefs = v[0]["id"].as_str().unwrap().to_string();
        let (_, v) = e.call("GET", &at, &format!("/v1/rooms/{own}/objects"), None).await;
        assert!(!v.to_string().contains(&prefs), "{v}");
        let (code, v) = e.call("GET", &at, &format!("/v1/objects/{prefs}"), None).await;
        assert_eq!(code, 404, "{v}");
    });
}

/// On a room the carrier can read, module code acting for an invited agent still neither deletes
/// the room with a block in it (the cascade would end the block) nor moves it: `grant.reserved`
/// after the read check, for the cascade and for the room; the room, its block and its parent
/// stay.
#[test]
fn a_delegated_order_neither_deletes_nor_moves_a_readable_room() {
    rt().block_on(async {
        let e = Env::new().await;
        let (_, pt) = e.person("eve", &["base:agentInviter", "agents:writer"]).await;
        let (_, _agent, at) = e.invited(&pt, "own").await;
        let (other, _) = e.person("blocked", &[]).await;
        let mroom = e.module_room().await;
        let open = e.room("open").await;
        // the module's carrier reads the room
        let carrier_account: Uuid =
            e.sql_one("SELECT account FROM module_carrier WHERE tenant_id=$1 AND module='agents' LIMIT 1", &[&e.tenant]).await;
        e.assign("base:reader", carrier_account, Some(open), false).await;
        let block = e.assign("agents:keeper", other, Some(open), false).await;
        let carrier = |ops: Value| {
            let e = &e;
            let at = at.clone();
            async move { e.call("POST", &at, "/v1/modules/agents/ops/orderAsSystem", Some(json!({"order": ops}))).await }
        };
        let live = |id: Uuid| {
            let e = &e;
            async move { e.admin("GET", &format!("/v1/objects/{id}"), None).await.0 == 200 }
        };
        let parent = || {
            let e = &e;
            async move {
                let q = "SELECT b_id FROM r_base_room_parent WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL";
                e.sql_one::<Uuid>(q, &[&e.tenant, &open]).await
            }
        };
        let before = parent().await;
        for (ops, want) in
            [(json!([{"op": "delete", "id": open}]), "base:Assignment"), (json!([{"op": "move", "id": open, "room": mroom}]), "base:Room")]
        {
            let (code, v) = carrier(ops.clone()).await;
            assert_eq!(
                (code, v["error_id"].as_str(), v["params"]["type"].as_str()),
                (404, Some("grant.reserved"), Some(want)),
                "{ops}: {v}"
            );
            assert_eq!(v["params"]["reason"].as_str(), Some("delegated"), "{ops}: {v}");
        }
        assert!(live(open).await && live(block).await, "the room and its block stay");
        assert_eq!(parent().await, before, "the room was not moved");
    });
}

/// an order of a delegated account ends no assignment, block or membership either: not by its own
/// request, not through module code acting for it as a carrier, and not through a hook its write
/// fires (the whole order is refused); the same writes by the person go through.
#[test]
fn a_delegated_account_ends_no_rights() {
    rt().block_on(async {
        let e = Env::new().await;
        let (_, pt) = e.person("eve", &["base:agentInviter", "agents:writer"]).await;
        let (_, _agent, at) = e.invited(&pt, "own").await;
        let (other, _) = e.person("blocked", &[]).await;
        let mroom = e.module_room().await;
        let live = |id: Uuid| {
            let e = &e;
            async move { e.admin("GET", &format!("/v1/objects/{id}"), None).await.0 == 200 }
        };

        // (a) a block at the module's room: the agent neither deletes it itself nor through the carrier
        let block = e.assign("agents:keeper", other, Some(mroom), false).await;
        let (code, v) = e.order(&at, json!([{"op": "delete", "id": block}])).await;
        assert_eq!(code, 404, "{v}");
        let end = |id: Uuid| json!({"order": [{"op": "delete", "id": id}]});
        let (_, v) = e.call("POST", &at, "/v1/modules/agents/ops/orderAsSystem", Some(end(block))).await;
        assert_eq!(v["error_id"].as_str(), Some("grant.reserved"), "{v}");
        assert_eq!(v["params"]["reason"].as_str(), Some("delegated"), "{v}");
        assert!(live(block).await, "the block stays");
        // nor a membership or a group
        let g = e.group("crew", &[]).await;
        let (code, v) = e.add_member(&e.token, g, other).await;
        assert_eq!(code, 200, "{v}");
        let m = Env::created(&v, "m");
        for id in [m, g] {
            let (_, v) = e.call("POST", &at, "/v1/modules/agents/ops/orderAsSystem", Some(end(id))).await;
            assert_eq!(v["error_id"].as_str(), Some("grant.reserved"), "{v}");
            assert!(live(id).await, "{id} stays");
        }

        // nor by detaching the membership type, unlinking the holder (by the link's id or by the
        // end) or in a request of an explicit transaction
        let carrier = |ops: Value| {
            let e = &e;
            let at = at.clone();
            async move { e.call("POST", &at, "/v1/modules/agents/ops/orderAsSystem", Some(json!({"order": ops}))).await }
        };
        let holder_link: Uuid = e
            .sql_one(
                "SELECT id FROM r_base_assignment_holder WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL",
                &[&e.tenant, &block],
            )
            .await;
        for (what, ops) in [
            ("detach", json!([{"op": "detach", "id": m, "type": "base:GroupMembership"}])),
            ("unlink", json!([{"op": "unlink", "reference": "base:Assignment.holder", "id": holder_link}])),
            ("unlink by end", json!([{"op": "unlink", "id": block, "end": "holder"}])),
        ] {
            let (_, v) = carrier(ops).await;
            assert_eq!(v["error_id"].as_str(), Some("grant.reserved"), "{what}: {v}");
        }
        let (code, t) = e.call("POST", &at, "/v1/transactions", Some(json!({}))).await;
        assert_eq!(code, 200, "{t}");
        let (_, v) = e
            .call("POST", &at, &format!("/v1/modules/agents/ops/orderAsSystem?transaction={}", t["id"].as_str().unwrap()), Some(end(block)))
            .await;
        assert_eq!(v["error_id"].as_str(), Some("grant.reserved"), "in a transaction: {v}");
        assert!(live(block).await && live(m).await, "the block and the membership stay");

        // nor through the cascade of a delete: a room with a block in it, an account with a token
        let shelf = e.room("shelf").await;
        let shelf_block = e.assign("agents:keeper", other, Some(shelf), false).await;
        // the carrier cannot read `shelf`: it does not exist for it, before the cascade is looked at
        let (_, v) = carrier(json!([{"op": "delete", "id": shelf}])).await;
        let shelf_s = shelf.to_string();
        assert_eq!((v["error_id"].as_str(), v["params"]["id"].as_str()), (Some("object.not_found"), Some(shelf_s.as_str())), "{v}");
        assert!(live(shelf).await && live(shelf_block).await, "the room and its block stay");
        let (bot, _) = e.agent("bot").await;
        let (_, v) = carrier(json!([{"op": "delete", "id": bot}])).await;
        assert_eq!((v["error_id"].as_str(), v["params"]["type"].as_str()), (Some("grant.reserved"), Some("token")), "{v}");
        assert!(live(bot).await, "the account and its token stay");

        // no room moves (it would leave the blocks of its old ancestors); a document moves. The
        // carrier cannot read `shelf`: a move or an unlink by end of an unreadable object answers
        // `object.not_found` before any other check
        let parent = |room: Uuid| {
            let e = &e;
            async move {
                let q = "SELECT b_id FROM r_base_room_parent WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL";
                e.sql_one::<Uuid>(q, &[&e.tenant, &room]).await
            }
        };
        let before = parent(shelf).await;
        for (ops, want) in [
            (json!([{"op": "move", "id": shelf, "room": mroom}]), ("object.not_found", None, Some(0))),
            (
                json!([{"op": "unlink", "id": shelf, "end": "parent"}, {"op": "link", "reference": "base:Room.parent", "from": shelf, "to": mroom}]),
                ("object.not_found", None, Some(0)),
            ),
        ] {
            let (code, v) = carrier(ops.clone()).await;
            assert_eq!((code, v["error_id"].as_str(), v["params"]["type"].as_str()), (404, Some(want.0), want.1), "{ops}: {v}");
            if let Some(i) = want.2 {
                assert_eq!(v["params"]["op_index"].as_u64(), Some(i), "{ops}: {v}");
            }
            let (code, v) = e.order(&at, ops).await;
            assert_eq!(code, 404, "the agent's own request: {v}");
            assert_eq!(parent(shelf).await, before, "the room was not moved");
        }
        let (code, v) = e.doc(&at, None, "moving").await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(&at, json!([{"op": "move", "id": id_of(&v), "room": shelf}])).await;
        assert_eq!(code, 200, "a document moves: {v}");

        // (b) detaching `agents:Archived` fires a hook whose carrier lifts the block: refused, and
        // the detach is undone with it
        let (code, v) = e
            .order(
                &at,
                json!([{"op": "create", "ref": "d", "types": {"agents:Doc": {"title": format!("lift:{block}")}, "agents:Archived": {"reason": "old"}}}]),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let doc = id_of(&v);
        let (code, v) = e.order(&at, json!([{"op": "detach", "id": doc, "type": "agents:Archived"}])).await;
        assert_ne!(code, 200, "{v}");
        assert_eq!(v["error_id"].as_str(), Some("grant.reserved"), "{v}");
        assert!(live(block).await, "the block stays");
        let (code, v) = e.admin("GET", &format!("/v1/objects/{doc}"), None).await;
        assert!(code == 200 && v.to_string().contains("agents:Archived"), "the detach rolled back: {v}");

        // (c) the person: the hook lifts the block, and the carrier ends a membership
        let (code, v) = e.order(&pt, json!([{"op": "detach", "id": doc, "type": "agents:Archived"}])).await;
        assert_eq!(code, 200, "{v}");
        assert!(!live(block).await, "the block is lifted");
        let (code, v) = e.call("POST", &pt, "/v1/modules/agents/ops/orderAsSystem", Some(end(m))).await;
        assert_eq!(code, 200, "{v}");
        assert!(!live(m).await, "the membership ended");
    });
}

/// Module code acting for an invited agent gets `grant.reserved` (`reason: delegated`) for what
/// would end rights, on the caller's handle as well as as a carrier, and so does `blockers`
/// asked before such a delete (without `op_index`, as it runs no operation of an order); only the
/// agent's own request gets `rights.denied`.
#[test]
fn module_code_for_an_agent_gets_grant_reserved_also_from_blockers() {
    rt().block_on(async {
        let e = Env::v13().await;
        let (_, pt) = e.person("vera", &["base:agentInviter", "agents:groupKeeper"]).await;
        let (_, _agent, at) = e.invited(&pt, "own").await;
        let (other, _) = e.person("member", &[]).await;
        let g = e.group("crew", &[other]).await;
        let tx = |args: Value| {
            let e = &e;
            let at = at.clone();
            async move { e.call("POST", &at, "/v1/modules/agents/ops/tx", Some(args)).await }
        };
        for carrier in [false, true] {
            let (code, v) = tx(json!({"action": "blockers", "ids": [g], "carrier": carrier})).await;
            assert_eq!(code, 200, "{v}");
            let err = &v["answer"]["error"];
            assert_eq!(err["error_id"].as_str(), Some("grant.reserved"), "carrier {carrier}: {v}");
            assert_eq!(err["params"]["reason"].as_str(), Some("delegated"), "carrier {carrier}: {v}");
            assert_eq!(err["params"]["type"].as_str(), Some("base:Group"), "carrier {carrier}: {v}");
            assert!(err["params"].get("op_index").is_none(), "carrier {carrier}: {v}");
            // the order of module code itself, on the same handle
            let del = json!([{"op": "delete", "id": g}]);
            let (code, v) = tx(json!({"action": "ownError", "order": del, "same": true, "carrier": carrier})).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "carrier {carrier}: {v}");
            assert_eq!(v["params"]["reason"].as_str(), Some("delegated"), "carrier {carrier}: {v}");
            assert_eq!(v["params"]["op_index"].as_u64(), Some(0), "carrier {carrier}: {v}");
        }
        // the agent's own request
        let (code, v) = e.order(&at, json!([{"op": "delete", "id": g}])).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        assert_eq!(v["params"]["reason"].as_str(), Some("delegated"), "{v}");
        let (code, v) = e.admin("GET", &format!("/v1/objects/{g}"), None).await;
        assert_eq!(code, 200, "the group stays: {v}");
    });
}

/// an agent invited read only reads what the person reads; writes and operations
/// that are no data source are refused, data sources run; an assignment for it needs the mask
/// `read` (`agent.read_only`, also for the tenant administrator); two agents of one person, each in
/// its own mode.
#[test]
fn a_read_agent_reads_and_runs_only_data_sources() {
    rt().block_on(async {
        let e = Env::new().await;
        let (_, pt) = e.person("cid", &["base:agentInviter", "agents:writer"]).await;
        let (code, v) = e.doc(&pt, None, "existing").await;
        assert_eq!(code, 200, "{v}");
        let d = id_of(&v);
        let (inv, reader, rt_) = e.invited(&pt, "read").await;
        let (_, _, ot) = e.invited(&pt, "own").await;
        assert!(e.copy(&pt, inv).await.iter().all(|c| c.3.as_deref() == Some("read")), "read mode copies with the mask");

        let (code, v) = e.call("GET", &rt_, &format!("/v1/objects/{d}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("PATCH", &rt_, &format!("/v1/objects/{d}"), Some(json!({"types": {"agents:Doc": {"title": "no"}}}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (code, v) = e.doc(&rt_, None, "no").await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (code, v) = e.call("POST", &rt_, "/v1/modules/agents/ops/echo", Some(json!({}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (code, v) = e.call("POST", &rt_, "/v1/modules/agents/ops/noteData", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");

        // the other agent writes
        let (code, v) = e.call("PATCH", &ot, &format!("/v1/objects/{d}"), Some(json!({"types": {"agents:Doc": {"title": "yes"}}}))).await;
        assert_eq!(code, 200, "{v}");

        // the tenant administrator adds to the read agent only with the mask
        let (code, v) = e.admin("POST", "/v1/assignments", Some(json!({"profile": "agents:writer", "carrier": reader}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("agent.read_only")), "{v}");
        let (code, v) =
            e.admin("POST", "/v1/assignments", Some(json!({"profile": "agents:writer", "carrier": reader, "mask": "write"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("assignment.bad_mask")), "{v}");
        let (code, v) =
            e.admin("POST", "/v1/assignments", Some(json!({"profile": "agents:writer", "carrier": reader, "mask": "read"}))).await;
        assert_eq!(code, 200, "{v}");
        // ... and so does the person
        let (code, v) =
            e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:writer"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("agent.read_only")), "{v}");
        let (code, v) = e
            .call(
                "POST",
                &pt,
                &format!("/v1/agent-invitations/{inv}/assignments"),
                Some(json!({"profile": "agents:writer", "mask": "read"})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) =
            e.call("PATCH", &rt_, &format!("/v1/objects/{d}"), Some(json!({"types": {"agents:Doc": {"title": "still no"}}}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    });
}

/// the copy takes what acts for the person through groups and nested groups, with
/// `profileRooms`, each pair once, and no membership; `room_grant` matches a recomputation; when the
/// person loses a right the agent keeps it and the list says `copyWider`; a new right of the person
/// does not reach the agent; the person shortens the copy (also what the administrator added) and
/// adds pairs they hold (not one they lack, not one that grants); the administrator ends one; a
/// third person who may grant cannot; a block on the person's group hits the agent; a profile that
/// gains grant gives the agent nothing and the module sync names it.
#[test]
fn the_copy_follows_the_persons_rights_at_the_moment_of_invitation() {
    rt().block_on(async {
        let e = Env::new().await;
        let room = e.room("shared").await;
        let (person, pt) = e.person("dan", &["base:agentInviter", "agents:granter"]).await;
        let inner = e.group("inner", &[person]).await;
        let outer = e.group("outer", &[inner]).await;
        let via_outer = e.assign("agents:reader", outer, None, false).await;
        e.assign("agents:writer", inner, Some(room), false).await;
        e.assign("agents:writer", person, Some(room), false).await;
        e.assign("agents:noteReader", person, None, true).await;
        let (code, v) = e.doc(&e.token, Some(room), "shared doc").await;
        assert_eq!(code, 200, "{v}");
        let d = id_of(&v);

        let (inv, agent, at) = e.invited(&pt, "own").await;
        let mut copy: Vec<(String, Uuid, bool)> = e.copy(&pt, inv).await.into_iter().map(|c| (c.0, c.1, c.2)).collect();
        copy.sort();
        let mut want = vec![
            ("agents:noteReader".to_string(), e.root, true),
            ("agents:reader".to_string(), e.root, false),
            ("agents:writer".to_string(), room, false),
        ];
        want.sort();
        assert_eq!(copy, want, "groups, nested groups, profileRooms, each pair once");
        let members: i64 =
            e.sql_one("SELECT count(*) FROM r_base_groupmembership_member WHERE tenant_id=$1 AND b_id=$2", &[&e.tenant, &agent]).await;
        assert_eq!(members, 0, "no membership is copied");
        assert!(e.store.room_grant_mismatches(e.tenant).await.unwrap().is_empty());

        // the person loses the reader of the outer group: the agent keeps it, the list says so
        let (code, v) = e.admin("DELETE", &format!("/v1/objects/{via_outer}"), None).await;
        assert_eq!(code, 200, "{v}");
        let entry = e.entry(&pt, inv).await;
        assert_eq!(entry["copyWider"], json!(true), "{entry}");
        let reader_copy = e.copy(&pt, inv).await.into_iter().find(|c| c.0 == "agents:reader").unwrap().4;
        assert!(entry["wider"].as_array().unwrap().contains(&json!(reader_copy)), "{entry}");
        // a new right of the person does not reach the agent
        e.assign("agents:writer", person, None, false).await;
        assert_eq!(e.copy(&pt, inv).await.len(), 3);
        let (code, v) = e.doc(&at, None, "at the root").await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");

        // the person shortens the copy, also by what the administrator added
        let by_admin = {
            let (code, v) =
                e.admin("POST", "/v1/assignments", Some(json!({"profile": "agents:reader", "carrier": agent, "room": room}))).await;
            assert_eq!(code, 200, "{v}");
            Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
        };
        for a in [reader_copy, by_admin] {
            let (code, v) = e.call("DELETE", &pt, &format!("/v1/agent-invitations/{inv}/assignments/{a}"), None).await;
            assert_eq!(code, 200, "{v}");
        }
        assert_eq!(entry_wider(&e, &pt, inv).await, json!(false));
        // adds a pair the person holds; not one they lack, not one that grants
        let (code, v) =
            e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:writer"}))).await;
        assert_eq!(code, 200, "{v}");
        let added = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
        let (code, v) =
            e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:outsider"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (code, v) =
            e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:deputy"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "a profile that grants through what it includes: {v}");
        let (code, v) =
            e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:granter"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "{v}");
        // the administrator ends one through the assignment route
        let (code, v) = e.admin("DELETE", &format!("/v1/assignments/{added}"), None).await;
        assert_eq!(code, 200, "{v}");
        // a third person who may grant cannot touch the agent's assignments
        let (_, tt) = e.person("third", &["agents:granter", "agents:reader"]).await;
        let (code, v) = e
            .order(
                &tt,
                json!([
                    {"op": "create", "ref": "a", "types": {"base:Assignment": {"profile": "agents:reader"}}},
                    {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": agent}
                ]),
            )
            .await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let copy_id = e.copy(&pt, inv).await[0].4;
        let (code, v) = e.call("DELETE", &tt, &format!("/v1/objects/{copy_id}"), None).await;
        assert_eq!(code, 404, "{v}");
        assert!(e.copy(&pt, inv).await.iter().any(|c| c.4 == copy_id));

        // a block on the person's group hits the agent, and ends with it
        let block = e.assign("agents:keeper", inner, None, false).await;
        let (code, v) = e.doc(&at, Some(room), "to delete").await;
        assert_eq!(code, 200, "{v}");
        let x = id_of(&v);
        let (code, v) = e.call("DELETE", &at, &format!("/v1/objects/{x}"), None).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "blocked: {v}");
        let (code, v) = e.admin("DELETE", &format!("/v1/objects/{block}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("DELETE", &at, &format!("/v1/objects/{x}"), None).await;
        assert_eq!(code, 200, "{v}");

        // the writer profile gains grant in a module update: it gives the agent nothing, and the
        // module sync names the agent
        let (cat, dir) = setup();
        let mut c: Value = serde_json::from_str(&std::fs::read_to_string(cat).unwrap()).unwrap();
        let m = c["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "agents").unwrap();
        let w = m["profiles"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "agents:writer").unwrap();
        let mut g = w["rights"][0].clone();
        g["art"] = json!(["grant"]);
        g["types"] = json!(["base:Assignment"]);
        w["rights"].as_array_mut().unwrap().push(g);
        let p = std::env::temp_dir().join(format!("i3cm-agents-cat-{}.json", Uuid::new_v4()));
        std::fs::write(&p, c.to_string()).unwrap();
        let updated = Store::connect(&db_url(), i3cm_server::load_catalog(&p).unwrap(), 4).await.unwrap();
        let report = updated.sync_modules_forced(e.tenant).await.unwrap();
        assert!(report.changes.iter().any(|c| c.contains("agents:writer")), "{:?}", report.changes);
        assert!(
            report.warnings.iter().any(|w| w.contains(&agent.to_string()) && w.contains("agents:writer") && w.contains("grant")),
            "{:?}",
            report.warnings
        );
        // ask a server with the new catalog: the server of this test keeps the old one and, once
        // asked, would sync the tenant back to it (on a slow machine before the requests below)
        let rt2 =
            i3cm_server::runtime_with(&updated, dir, &i3cm_server::install::Trust { allow_unsigned: true, ..Default::default() }).unwrap();
        let (addr, _t2) = serve_with(updated.clone(), Some(rt2), "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let f = Env {
            base: format!("http://{addr}"),
            token: e.token.clone(),
            store: updated,
            tenant: e.tenant,
            root: e.root,
            http: e.http.clone(),
        };
        let (code, v) =
            call_synced(&f, "PATCH", &at, &format!("/v1/objects/{d}"), json!({"types": {"agents:Doc": {"title": "no longer"}}})).await;
        assert_eq!(code, 404, "the profile gives the agent nothing, not even read: {v}");
        let (code, v) =
            call_synced(&f, "PATCH", &pt, &format!("/v1/objects/{d}"), json!({"types": {"agents:Doc": {"title": "the person still may"}}}))
                .await;
        assert_eq!(code, 200, "{v}");
    });
}

/// `e.call`, repeated while the tenant answers `tenant.syncing` (at most 60 s).
async fn call_synced(e: &Env, method: &str, token: &str, path: &str, body: Value) -> (u16, Value) {
    for _ in 0..60 {
        let (code, v) = e.call(method, token, path, Some(body.clone())).await;
        if code != 503 || v["error_id"] != "tenant.syncing" {
            return (code, v);
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    panic!("{path}: the tenant stayed syncing");
}

async fn entry_wider(e: &Env, token: &str, inv: Uuid) -> Value {
    e.entry(token, inv).await["copyWider"].clone()
}

/// lifetimes, single use, the list, renew, revoke, and what happens to the agents
/// when their person is deactivated, deleted or loses `base:agentInviter`; who may invite; the
/// secret goes nowhere but into the answer.
#[test]
fn the_life_of_an_agent_invitation() {
    rt().block_on(async {
        let e = Env::new().await;
        let (person, pt) = e.person("eve", &["base:agentInviter", "agents:writer"]).await;
        for ttl in [0, 61] {
            let (code, v) = e.invite(&pt, json!({"label": "x", "mode": "own", "ttlMinutes": ttl})).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some("invitation.ttl")), "{ttl}: {v}");
        }
        for (b, id) in [(json!({"label": "", "mode": "own"}), "agent.bad_label"), (json!({"label": "x", "mode": "admin"}), "agent.bad_mode")] {
            let (code, v) = e.invite(&pt, b).await;
            assert_eq!((code, v["error_id"].as_str()), (400, Some(id)), "{v}");
        }
        let r = e.http.post(format!("{}/v1/agent-invitations", e.base)).bearer_auth(&pt).header("idempotency-key", "k-251")
            .json(&json!({"label": "hygiene", "mode": "own", "ttlMinutes": 60})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(r.headers().get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
        let v: Value = r.json().await.unwrap();
        let secret = v["secret"].as_str().unwrap().to_string();
        let inv = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
        let url = v["url"].as_str().unwrap();
        assert!(url.starts_with("http") && !url.contains(&secret), "{v}");
        let exp = chrono::DateTime::parse_from_rfc3339(v["expires"].as_str().unwrap()).unwrap().timestamp() - chrono::Utc::now().timestamp();
        assert!((3500..=3600).contains(&exp), "{v}");

        // single use; the attempts after use are counted
        let (code, r1) = e.redeem(&secret).await;
        assert_eq!(code, 200, "{r1}");
        let at = r1["token"].as_str().unwrap().to_string();
        let (code, v) = e.redeem(&secret).await;
        assert_eq!((code, v["error_id"].as_str()), (401, Some("invitation.used")), "{v}");
        let entry = e.entry(&pt, inv).await;
        for k in ["id", "account", "label", "mode", "state", "createdAt", "expires", "redeemedAt", "attemptsAfterUse", "lastUsed", "tokenExpires", "active", "copyWider"] {
            assert!(entry.get(k).is_some(), "{k}: {entry}");
        }
        assert_eq!((entry["state"].as_str(), entry["attemptsAfterUse"].as_i64(), entry["label"].as_str()), (Some("redeemed"), Some(1), Some("hygiene")), "{entry}");

        // an expired invitation
        let (code, v) = e.invite(&pt, json!({"label": "late", "mode": "read", "ttlMinutes": 1})).await;
        assert_eq!(code, 200, "{v}");
        e.store.client().await.unwrap().execute("UPDATE t_base_invitation SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=$1 AND valid_to IS NULL", &[&Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()]).await.unwrap();
        let (code, v) = e.redeem(v["secret"].as_str().unwrap()).await;
        assert_eq!((code, v["error_id"].as_str()), (401, Some("invitation.expired")), "{v}");

        // the secret is in no table but as its hash, in no audit line, in no stored answer
        let c = e.store.client().await.unwrap();
        for q in [
            "SELECT count(*) FROM txn_audit WHERE coalesce(target, '') LIKE '%' || $1 || '%'",
            "SELECT count(*) FROM idempotency WHERE coalesce(response::text, '') LIKE '%' || $1 || '%'",
            "SELECT count(*) FROM token_hash WHERE hash LIKE '%' || $1 || '%'",
            "SELECT count(*) FROM t_base_invitation x WHERE to_jsonb(x)::text LIKE '%' || $1 || '%'",
        ] {
            let n: i64 = c.query_one(q, &[&secret]).await.unwrap().get(0);
            assert_eq!(n, 0, "{q}");
        }
        let n: i64 = c.query_one("SELECT count(*) FROM idempotency WHERE key='k-251'", &[]).await.unwrap().get(0);
        assert_eq!(n, 0, "the invitation is not kept for a repeat");

        // renew: the token's end moves by 90 days, at most 365 from now
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/renew"), Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        let days = (chrono::DateTime::parse_from_rfc3339(v["tokenExpires"].as_str().unwrap()).unwrap().timestamp() - chrono::Utc::now().timestamp()) / 86400;
        assert!((179..=180).contains(&days), "{v}");
        for _ in 0..3 {
            let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/renew"), None).await;
            assert_eq!(code, 200, "{v}");
        }
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/renew"), Some(json!({"tokenDays": 366}))).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("invitation.ttl")), "{v}");
        let tok: chrono::DateTime<chrono::Utc> = e.sql_one("SELECT max(\"expiresAt\") FROM t_base_token WHERE tenant_id=$1 AND \"account\"=$2 AND valid_to IS NULL", &[&e.tenant, &r1["account"].as_str().unwrap().to_string()]).await;
        assert!((tok - chrono::Utc::now()).num_days() <= 365, "{tok}");

        // revoke in one order: the account, its tokens, its assignments, the record
        let agent = Uuid::parse_str(r1["account"].as_str().unwrap()).unwrap();
        let (code, v) = e.call("DELETE", &pt, &format!("/v1/agent-invitations/{inv}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, _) = e.call("GET", &at, "/v1/me", None).await;
        assert_eq!(code, 401);
        let held: i64 = e.sql_one("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder=$2", &[&e.tenant, &agent]).await;
        assert_eq!(held, 0);
        assert_eq!(e.entry(&pt, inv).await["delegation"], json!("revoked"));

        // the person deactivated: the agents go on, an open invitation fails
        let (inv2, agent2, at2) = e.invited(&pt, "own").await;
        let (code, open) = e.invite(&pt, json!({"label": "open", "mode": "own"})).await;
        assert_eq!(code, 200, "{open}");
        e.deactivate(person, true).await;
        let (code, v) = e.call("GET", &at2, "/v1/me", None).await;
        assert_eq!(code, 200, "the agent goes on without its person: {v}");
        let (code, v) = e.redeem(open["secret"].as_str().unwrap()).await;
        assert_eq!((code, v["error_id"].as_str()), (401, Some("invitation.inactive")), "{v}");
        e.deactivate(person, false).await;
        // confirmed (the header of the shortcut, as `confirm` of an order): the agents are
        // deactivated with the person, their assignments stay
        let r = reqwest::Client::new()
            .patch(format!("{}/v1/objects/{person}", e.base))
            .bearer_auth(&e.token)
            .header("I3cm-Confirm", "agents")
            .json(&json!({"types": {"base:Account": {"deactivated": true}}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let (code, _) = e.call("GET", &at2, "/v1/me", None).await;
        assert_eq!(code, 401, "the agent is deactivated with its person");
        let held: i64 = e.sql_one("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder=$2", &[&e.tenant, &agent2]).await;
        assert!(held > 0, "its assignments stay");
        e.deactivate(person, false).await;
        let (code, _) = e.call("GET", &at2, "/v1/me", None).await;
        assert_eq!(code, 401, "reactivating the person does not reactivate the agent");
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv2}/reactivate"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("GET", &at2, "/v1/me", None).await;
        assert_eq!(code, 200, "{v}");

        // losing agentInviter: the agent goes on; renew and new invitations are refused
        let inviter: Uuid = e.sql_one("SELECT assignment_id FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile='base:agentInviter'", &[&e.tenant, &person]).await;
        let (code, v) = e.admin("DELETE", &format!("/v1/assignments/{inviter}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("GET", &at2, "/v1/me", None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv2}/renew"), None).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (code, v) = e.invite(&pt, json!({"label": "x", "mode": "own"})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");

        // the person deleted (the agent active): the agent is deactivated without a confirmation,
        // copied assignments go, the record says so
        let (code, v) = e.admin("DELETE", &format!("/v1/objects/{person}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, _) = e.call("GET", &at2, "/v1/me", None).await;
        assert_eq!(code, 401, "deleting the person stops the agent");
        let copied: i64 = e.sql_one("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder=$2", &[&e.tenant, &agent2]).await;
        assert_eq!(copied, 0);
        let state: String = e.sql_one("SELECT d.\"state\" FROM t_base_delegation d JOIN r_base_delegation_agent a ON a.a_id=d.object_id AND a.tenant_id=d.tenant_id WHERE d.tenant_id=$1 AND a.b_id=$2 AND d.valid_to IS NULL LIMIT 1", &[&e.tenant, &agent2]).await;
        assert_eq!(state, "personDeleted");

        // who may invite: not without the profile, not an agent account
        let (_, nt) = e.person("nobody", &["agents:writer"]).await;
        let (code, v) = e.invite(&nt, json!({"label": "x", "mode": "own"})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (plain, plain_t) = e.agent("plain-agent").await;
        let (code, v) = e.admin("POST", "/v1/assignments", Some(json!({"profile": "base:agentInviter", "carrier": plain}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "{v}");
        let (code, v) = e.invite(&plain_t, json!({"label": "x", "mode": "own"})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    });
}

/// What an agent may stage and lock, and the limits of the person's management: a pair held only
/// with `profileRooms` is not given plainly; an agent's uploads need a right to write or create
/// (none for a read agent, nor for an own agent that may only read); a lock needs the right it
/// protects (none for a read agent); typing into a pane and
/// every route under the operator, hosts, deployments, backup and registry writes are refused; a
/// tenant administrator lists a person's agents with `copyWider`; `GET /v1/assignments` names
/// `mask` and `origin`; at most 20 agents per person.
#[test]
fn the_edges_of_what_an_agent_and_its_person_may_do() {
    rt().block_on(async {
        let e = Env::new().await;
        let (person, pt) = e.person("eve", &["base:agentInviter", "agents:writer"]).await;
        // agents:noteReader only with profileRooms (its rights act at the module's room)
        e.assign("agents:noteReader", person, None, true).await;
        let (inv, agent, at) = e.invited(&pt, "own").await;
        let (rinv, ragent, rt_) = e.invited(&pt, "read").await;
        assert!(e.copy(&pt, inv).await.iter().any(|c| c.0 == "agents:noteReader" && c.2), "copied with profileRooms");
        let path = format!("/v1/agent-invitations/{inv}/assignments");
        let add = |p: Value| e.call("POST", &pt, &path, Some(p));
        let (code, v) = add(json!({"profile": "agents:noteReader"})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "plainly at the root: {v}");
        let mroom = e.module_room().await;
        let (code, v) = add(json!({"profile": "agents:noteReader", "room": mroom})).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "plainly at the fixed room: {v}");
        let (code, v) = add(json!({"profile": "agents:noteReader", "profileRooms": true})).await;
        assert_eq!(code, 200, "with profileRooms, as held: {v}");

        // uploads
        let (code, v) = e.call("POST", &at, "/v1/upload-tokens", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("POST", &rt_, "/v1/upload-tokens", Some(json!({}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (_, readonly_t) = e.person("ron", &["agents:reader"]).await;
        let (code, v) = e.call("POST", &readonly_t, "/v1/upload-tokens", Some(json!({}))).await;
        assert_eq!(code, 200, "a person needs no right to stage bytes: {v}");
        let (rp0, rp0t) = e.person("rex", &["base:agentInviter", "agents:reader"]).await;
        let _ = rp0;
        let (_, _, reader_own) = e.invited(&rp0t, "own").await;
        let (code, v) = e.call("POST", &reader_own, "/v1/upload-tokens", Some(json!({}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "an own agent that may only read: {v}");

        // locks
        let (code, v) = e.doc(&pt, None, "lockable").await;
        assert_eq!(code, 200, "{v}");
        let d = id_of(&v);
        let ee = &e;
        let lock = |t: String, mode: &'static str| async move {
            ee.call("POST", &t, "/v1/locks", Some(json!({"objects": [d], "mode": mode, "ttl": 60}))).await
        };
        for mode in ["write", "read", "delete"] {
            let (code, v) = lock(rt_.clone(), mode).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "a read agent, {mode}: {v}");
        }
        let (code, v) = lock(at.clone(), "delete").await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("DELETE", &at, &format!("/v1/locks/{}", v["lock"].as_str().unwrap()), None).await;
        assert!(code < 300, "{v}");
        let (_, rp) = e.person("rea", &["base:agentInviter", "agents:reader"]).await;
        let (_, _, rat) = e.invited(&rp, "own").await;
        for mode in ["write", "delete"] {
            let (code, v) = lock(rat.clone(), mode).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "an own agent that only reads, {mode}: {v}");
        }

        // routes by prefix, and the pane
        for (m, p) in [
            ("POST", format!("/v1/agents/{agent}/pane/keys")),
            ("GET", "/v1/operator".into()),
            ("POST", "/v1/operator/anything/new".into()),
            ("GET", "/v1/hosts".into()),
            ("POST", "/v1/hosts".into()),
            ("GET", "/v1/deployments".into()),
            ("GET", "/v1/backup".into()),
            ("POST", "/v1/registry/packages".into()),
            ("POST", "/v1/installs".into()),
            ("GET", "/v1/installs/x".into()),
        ] {
            let body = (m == "POST").then(|| json!({}));
            let (code, v) = e.call(m, &at, &p, body).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{m} {p}: {v}");
        }

        // the tenant administrator lists the person's agents; copyWider once the person lost a right
        let writer = e
            .sql_one::<Uuid>(
                "SELECT assignment_id FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile='agents:writer'",
                &[&e.tenant, &person],
            )
            .await;
        let (code, v) = e.admin("DELETE", &format!("/v1/assignments/{writer}"), None).await;
        assert!(code < 300, "{v}");
        let (code, v) = e.admin("GET", &format!("/v1/agent-invitations?person={person}"), None).await;
        assert_eq!(code, 200, "{v}");
        let mine = v.as_array().unwrap();
        assert_eq!(mine.len(), 2, "{v}");
        let own = mine.iter().find(|i| i["id"] == json!(inv)).unwrap();
        assert_eq!(
            (own["person"].clone(), own["account"].clone(), own["copyWider"].clone()),
            (json!(person), json!(agent), json!(true)),
            "{own}"
        );
        let (code, v) = e.call("GET", &readonly_t, &format!("/v1/agent-invitations?person={person}"), None).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");

        // GET /v1/assignments names mask and origin
        let (code, v) = e.admin("GET", &format!("/v1/assignments?carrier={ragent}"), None).await;
        assert_eq!(code, 200, "{v}");
        let list = v.as_array().unwrap();
        assert!(!list.is_empty() && list.iter().all(|a| a["mask"] == "read" && a["origin"] == "agentCopy"), "{v}");
        let _ = rinv;

        // at most 20 agents per person (open invitations count, revoked ones do not)
        for i in 0..18 {
            let (code, v) = e.invite(&pt, json!({"label": format!("n{i}"), "mode": "read"})).await;
            assert_eq!(code, 200, "{i}: {v}");
        }
        let (code, v) = e.invite(&pt, json!({"label": "one too many", "mode": "read"})).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("agent.limit")), "{v}");
        let (code, v) = e.call("DELETE", &pt, &format!("/v1/agent-invitations/{inv}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.invite(&pt, json!({"label": "after revoking", "mode": "read"})).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// An operation of the module `crew` by the holder of `token`.
async fn crew(e: &Env, token: &str, op: &str, body: Value) -> (u16, Value) {
    e.call("POST", token, &format!("/v1/modules/crew/ops/{op}"), Some(body)).await
}

/// An operation of the module `crew2` by the holder of `token`.
async fn crew2(e: &Env, token: &str, op: &str, body: Value) -> (u16, Value) {
    e.call("POST", token, &format!("/v1/modules/crew2/ops/{op}"), Some(body)).await
}

fn uuid_at(v: &Value, key: &str) -> Uuid {
    Uuid::parse_str(v[key].as_str().unwrap_or_else(|| panic!("no {key}: {v}"))).unwrap()
}

fn refused_with(code: u16, v: &Value, status: u16, error: &str) {
    assert_eq!((code, v["error_id"].as_str()), (status, Some(error)), "{v}");
}

/// A module makes an agent account for the person who asks, as its carrier: in a room of its own
/// tree, `origin` `module:crew`, that person its sponsor, no assignment. Redemption codes go to
/// the sponsor only, from an operation marked `secretResult` (a repeat with the same key gets
/// `idempotency.secret_result`, the store keeps only a marker); a new code ends the open one;
/// the codes do not show in the invitation dialog. The module reads the account's state,
/// switches it off and on, revokes its tokens and, in an operation of the guardian role, passes
/// it to another sponsor. The kernel alone sets `origin`.
#[test]
fn a_module_makes_agent_accounts_for_the_person_who_asks() {
    rt().block_on(async {
        let e = Env::crew().await;
        let n = Uuid::new_v4().simple().to_string();
        let (p, pt) = e.person(&format!("p-{n}"), &[]).await;
        let (q, qt) = e.person(&format!("q-{n}"), &[]).await;
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "create", "name": "helper", "room": "crew/agents"})).await;
        assert_eq!(code, 200, "{v}");
        let a = uuid_at(&v, "account");
        let origin: Option<String> = e
            .sql_one(
                "SELECT \"origin\" FROM t_base_agentaccount WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&e.tenant, &a],
            )
            .await;
        assert_eq!(origin.as_deref(), Some("module:crew"));
        let room: Uuid = e.sql_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='crew/agents'", &[&e.tenant]).await;
        let lies: Uuid =
            e.sql_one("SELECT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &a]).await;
        assert_eq!(lies, room);
        let held: i64 = e.sql_one("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder=$2", &[&e.tenant, &a]).await;
        assert_eq!(held, 0);
        assert!(e.audit("agent.create").await.iter().any(|(_, t)| t.as_deref() == Some(a.to_string().as_str())));
        // a room outside the module's tree; not as the carrier; a failure the module catches
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "create", "name": "x", "room": e.root.to_string()})).await;
        refused_with(code, &v, 400, "agent.bad_room");
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "create", "name": "x", "room": "crew/agents", "carrier": false})).await;
        refused_with(code, &v, 400, "module.not_carrier");
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "createCaught", "room": "crew/agents"})).await;
        refused_with(code, &v, 400, "agent.bad_name");
        let made: i64 = e
            .sql_one(
                "SELECT count(*) FROM t_base_agentaccount WHERE tenant_id=$1 AND \"origin\"='module:crew' AND valid_to IS NULL",
                &[&e.tenant],
            )
            .await;
        assert_eq!(made, 1);

        // redemption codes: once, for the sponsor, from a secretResult operation
        let code_req = |key: &'static str| {
            e.http
                .post(format!("{}/v1/modules/crew/ops/agentCode", e.base))
                .bearer_auth(&pt)
                .header("Idempotency-Key", key)
                .json(&json!({"action": "code", "account": a, "ttl": 30}))
                .send()
        };
        let r = code_req("code-1").await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let c1: Value = r.json().await.unwrap();
        assert!(c1["secret"].as_str().is_some_and(|s| !s.is_empty()) && c1["invitation"].is_string() && c1["expires"].is_string(), "{c1}");
        let r = code_req("code-1").await.unwrap();
        let again: Value = r.json().await.unwrap();
        assert_eq!(again["error_id"].as_str(), Some("idempotency.secret_result"), "{again}");
        let kept: Value = e.sql_one("SELECT response FROM idempotency WHERE tenant_id=$1 AND key='code-1'", &[&e.tenant]).await;
        assert_eq!(kept, json!({"secretResult": true}));
        assert!(
            e.audit("agent.code").await.iter().all(|(_, t)| t.as_deref() == Some(a.to_string().as_str())),
            "the audit names the account, never the secret"
        );
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "code", "account": a})).await;
        refused_with(code, &v, 400, "module.secret_result_needed");
        let (code, v) = crew(&e, &qt, "agentCode", json!({"action": "code", "account": a})).await;
        refused_with(code, &v, 404, "agent.not_sponsor");
        let (code, v) = crew(&e, &pt, "agentCode", json!({"action": "code", "account": a, "ttl": 61})).await;
        refused_with(code, &v, 400, "invitation.ttl");
        let (code, c2) = crew(&e, &pt, "agentCode", json!({"action": "code", "account": a, "ttl": 5})).await;
        assert_eq!(code, 200, "{c2}");
        let (code, v) = e.redeem(c1["secret"].as_str().unwrap()).await;
        refused_with(code, &v, 401, "invitation.revoked");
        let (code, r) = e.redeem(c2["secret"].as_str().unwrap()).await;
        assert_eq!(code, 200, "{r}");
        assert_eq!(uuid_at(&r, "account"), a);
        let ta = r["token"].as_str().unwrap().to_string();
        let (code, v) = e.call("GET", &pt, "/v1/agent-invitations", None).await;
        assert_eq!((code, v.as_array().map(Vec::len)), (200, Some(0)), "not in the invitation dialog: {v}");

        // the state of the account: for the sponsor (on the caller's handle), the guardian role and the carrier
        let info = |token: String| {
            let e = &e;
            async move { crew(e, &token, "agentData", json!({"action": "info", "account": a, "carrier": false})).await }
        };
        let (code, v) = info(pt.clone()).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((v["active"].as_bool(), v["tokens"].as_i64(), v["attemptsAfterUse"].as_i64()), (Some(true), Some(1), Some(0)), "{v}");
        assert!(v["redeemedAt"].is_string() && v["tokenExpires"].is_string(), "{v}");
        assert_eq!(uuid_at(&v, "sponsor"), p);
        let (code, v) = info(qt.clone()).await;
        refused_with(code, &v, 404, "agent.not_found");
        let (code, v) = info(e.token.clone()).await;
        assert_eq!(code, 200, "{v}");
        let (code, _) = e.redeem(c2["secret"].as_str().unwrap()).await;
        assert_eq!(code, 401);
        let (code, v) = crew(&e, &pt, "agentData", json!({"action": "info", "account": a})).await;
        assert_eq!((code, v["attemptsAfterUse"].as_i64()), (200, Some(1)), "{v}");

        // the agent acts with its token, but makes no agent account (no person's request)
        let (code, v) = crew(&e, &ta, "echo", json!({})).await;
        assert_eq!((code, v["me"].as_str()), (200, Some(a.to_string().as_str())), "{v}");
        let (code, v) = crew(&e, &ta, "agent", json!({"action": "create", "name": "x", "room": "crew/agents"})).await;
        refused_with(code, &v, 409, "agent.not_requested");

        // off and on, then its tokens revoked
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "switch", "account": a, "active": false})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(crew(&e, &ta, "echo", json!({})).await.0, 401);
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "switch", "account": a, "active": true})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(crew(&e, &ta, "echo", json!({})).await.0, 200);
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "revoke", "account": a})).await;
        assert_eq!((code, v["revoked"].as_i64()), (200, Some(1)), "{v}");
        assert_eq!(crew(&e, &ta, "echo", json!({})).await.0, 401);

        // another sponsor: only in an operation of the guardian role, only an active person
        let (code, v) = crew(&e, &pt, "agentData", json!({"action": "sponsor", "account": a, "carrier": false})).await;
        assert_eq!((code, v["sponsor"].as_str()), (200, Some(p.to_string().as_str())), "{v}");
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "setSponsor", "account": a, "sponsor": q})).await;
        refused_with(code, &v, 404, "rights.denied");
        let (code, v) = crew(&e, &e.token, "agent", json!({"action": "setSponsor", "account": a, "sponsor": a})).await;
        refused_with(code, &v, 400, "agent.bad_sponsor");
        let (code, v) = crew(&e, &e.token, "agent", json!({"action": "setSponsor", "account": a, "sponsor": q})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = crew(&e, &e.token, "agentData", json!({"action": "sponsor", "account": a})).await;
        assert_eq!((code, v["sponsor"].as_str()), (200, Some(q.to_string().as_str())), "{v}");
        let (code, v) = info(pt.clone()).await;
        refused_with(code, &v, 404, "agent.not_found");
        let (code, v) = crew(&e, &pt, "agentCode", json!({"action": "code", "account": a})).await;
        refused_with(code, &v, 404, "agent.not_sponsor");
        let (code, v) = crew(&e, &qt, "agentCode", json!({"action": "code", "account": a})).await;
        assert_eq!(code, 200, "{v}");

        // only the kernel sets `origin`
        let (code, v) =
            e.admin("PATCH", &format!("/v1/objects/{a}"), Some(json!({"types": {"base:AgentAccount": {"origin": "module:other"}}}))).await;
        refused_with(code, &v, 409, "base.managed");
        let (code, v) = e
            .order(
                &e.token,
                json!([{"op": "create", "types": {"base:AgentAccount": {"login": format!("fake-{n}"), "origin": "module:crew"}}}]),
            )
            .await;
        refused_with(code, &v, 409, "base.managed");
        // the guard that compares with the stored account comes after the read check: who cannot
        // read the account learns nothing of it; the guard that needs only the order stays first
        let (_, nt) = e.person(&format!("nobody-{n}"), &[]).await;
        let (code, v) = e
            .call("PATCH", &nt, &format!("/v1/objects/{a}"), Some(json!({"types": {"base:AgentAccount": {"origin": "module:other"}}})))
            .await;
        refused_with(code, &v, 404, "object.not_found");
        let (code, v) = e
            .order(&nt, json!([{"op": "create", "types": {"base:AgentAccount": {"login": format!("fake2-{n}"), "origin": "module:crew"}}}]))
            .await;
        refused_with(code, &v, 409, "base.managed");
    });
}

/// An agent account of a module never grants: only the module's carrier and its sponsor make its
/// assignments and memberships (not the administrator, not another person who may grant), never
/// of a profile that moves, blocks, grants or administers (also with `profileRooms`); a granting
/// or blocking profile through a group gives it nothing, and it issues no token for others. The
/// administrator ends its assignments. The kernel records who switched it off: module code
/// switches on only what it switched off, in a request of the sponsor; the administrator switches
/// on the rest, never while the sponsor is inactive. When its sponsor is deactivated or deleted,
/// so is it.
#[test]
fn an_agent_account_of_a_module_never_grants() {
    rt().block_on(async {
        let e = Env::crew().await;
        let n = Uuid::new_v4().simple().to_string();
        // the sponsor holds the guardian role too: so the kernel's own limits let it reach the
        // limits of a module agent
        let (p, pt) = e.person(&format!("p-{n}"), &["crew:granter", "crew:worker", "base:admin"]).await;
        let (q, qt) = e.person(&format!("q-{n}"), &["crew:granter", "crew:worker"]).await;
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "create", "name": "worker", "room": "crew/agents"})).await;
        assert_eq!(code, 200, "{v}");
        let a = uuid_at(&v, "account");
        let (code, c) = crew(&e, &pt, "agentCode", json!({"action": "code", "account": a})).await;
        assert_eq!(code, 200, "{c}");
        let (code, r) = e.redeem(c["secret"].as_str().unwrap()).await;
        assert_eq!(code, 200, "{r}");
        let ta = r["token"].as_str().unwrap().to_string();
        let room: Uuid = e.sql_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='crew'", &[&e.tenant]).await;
        let assign = |profile: &str, holder: Uuid| json!([{"op": "create", "ref": "x", "room": room, "types": {"base:Assignment": {"profile": profile}}}, {"op": "link", "reference": "base:Assignment.holder", "from": "x", "to": holder}]);
        let carrier = |ops: Value| {
            let (e, pt) = (&e, pt.clone());
            async move { crew(e, &pt, "orderAsSystem", json!({"order": ops})).await }
        };
        // who: not another person who holds the profile and may grant
        let (code, v) = e.order(&qt, assign("crew:worker", a)).await;
        refused_with(code, &v, 404, "grant.agent_reserved");
        assert_eq!(v["params"]["reason"].as_str(), Some("notSponsor"), "{v}");
        let (code, v) = carrier(assign("crew:worker", a)).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(&pt, assign("crew:reader", a)).await;
        assert_eq!(code, 200, "{v}");
        let ra = Env::created(&v, "x");
        // `profileRooms` from the sponsor in the guardian role, at the root: a permitted profile
        // goes, a moving one does not
        let at_root = |profile: &str| json!([{"op": "create", "ref": "x", "types": {"base:Assignment": {"profile": profile, "profileRooms": true}}}, {"op": "link", "reference": "base:Assignment.holder", "from": "x", "to": a}]);
        let (code, v) = e.order(&pt, at_root("crew:reader")).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(&pt, at_root("crew:mover")).await;
        refused_with(code, &v, 404, "grant.agent_reserved");
        // what: no moving, blocking or granting profile, also not from the carrier; no
        // administration, also not from a sponsor in the guardian role
        for profile in ["crew:mover", "crew:keeper", "crew:deputy", "crew:granter"] {
            let (code, v) = carrier(assign(profile, a)).await;
            refused_with(code, &v, 404, "grant.agent_reserved");
            assert_eq!(v["params"]["reason"].as_str(), Some("reserved"), "{profile}: {v}");
        }
        let (code, v) = e.order(&pt, json!([{"op": "create", "ref": "x", "types": {"base:Assignment": {"profile": "base:admin"}}}, {"op": "link", "reference": "base:Assignment.holder", "from": "x", "to": a}])).await;
        refused_with(code, &v, 404, "grant.agent_reserved");
        assert_eq!(v["params"]["reason"].as_str(), Some("admin"), "{v}");
        // memberships: the carrier, not the administrator; a granting profile of the group gives nothing
        let g = e.group(&format!("g-{n}"), &[]).await;
        let (code, v) = e.add_member(&e.token, g, a).await;
        refused_with(code, &v, 404, "grant.agent_reserved");
        let (code, v) = carrier(json!([
            {"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}},
            {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": g},
            {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": a}
        ]))
        .await;
        assert_eq!(code, 200, "{v}");
        e.assign("crew:granter", g, None, false).await;
        // a block through the group gives nothing either: the agent deletes what it may delete
        e.assign("crew:keeper", g, Some(room), false).await;
        let (code, v) = e.order(&ta, json!([{"op": "create", "ref": "t", "room": room, "types": {"crew:Task": {"title": "kept?"}}}])).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.order(&ta, json!([{"op": "delete", "id": Env::created(&v, "t")}])).await;
        assert_eq!(code, 200, "a block through a group does not act for a module agent: {v}");
        let (code, v) = e.order(&ta, assign("crew:reader", q)).await;
        assert_eq!(code, 404, "the agent grants nothing: {v}");
        let (code, v) = e.call("POST", &ta, "/v1/tokens", Some(json!({"account": q}))).await;
        assert_eq!(code, 404, "no token for others: {v}");
        // it works where it is assigned
        let (code, v) = e.order(&ta, json!([{"op": "create", "room": room, "types": {"crew:Task": {"title": "done by the agent"}}}])).await;
        assert_eq!(code, 200, "{v}");
        // the administrator ends one of its assignments
        let (code, v) = e.order(&e.token, json!([{"op": "delete", "id": ra}])).await;
        assert_eq!(code, 200, "{v}");

        // switched off by the administrator: module code does not switch it on again, the
        // administrator does
        let active = || {
            let e = &e;
            async move {
                let (code, v) = crew(e, &e.token, "agentData", json!({"action": "info", "account": a})).await;
                assert_eq!(code, 200, "{v}");
                v["active"].as_bool().unwrap()
            }
        };
        let off_by = || {
            let e = &e;
            async move { e.sql_one::<Option<String>>("SELECT \"deactivatedBy\" FROM t_base_agentaccount WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &a]).await }
        };
        e.deactivate(a, true).await;
        assert_eq!(off_by().await.as_deref(), Some("admin"));
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "switch", "account": a, "active": true})).await;
        refused_with(code, &v, 409, "agent.deactivated_outside");
        e.deactivate(a, false).await;
        assert!(active().await);
        // only the sponsor's request switches it on, and only what the module switched off
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "switch", "account": a, "active": false})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(off_by().await.as_deref(), Some("module"));
        let (code, v) = crew(&e, &qt, "agent", json!({"action": "switch", "account": a, "active": true})).await;
        refused_with(code, &v, 404, "agent.not_sponsor");
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "switch", "account": a, "active": true})).await;
        assert_eq!(code, 200, "{v}");

        // its sponsor deactivated: so is it; neither the module nor the administrator switches
        // it on while the sponsor is off, and afterwards only the administrator
        e.deactivate(p, true).await;
        assert!(!active().await);
        assert_eq!(off_by().await.as_deref(), Some("sponsor"));
        let (code, v) = e.admin("PATCH", &format!("/v1/objects/{a}"), Some(json!({"types": {"base:Account": {"deactivated": false}}}))).await;
        refused_with(code, &v, 409, "agent.sponsor_inactive");
        let (code, v) = e.admin("PATCH", &format!("/v1/objects/{a}"), Some(json!({"types": {"base:AgentAccount": {"deactivatedBy": "module"}}}))).await;
        refused_with(code, &v, 409, "base.managed");
        e.deactivate(p, false).await;
        assert!(!active().await, "stays off when the sponsor comes back");
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "switch", "account": a, "active": true})).await;
        refused_with(code, &v, 409, "agent.deactivated_outside");
        e.deactivate(a, false).await;
        assert!(active().await);
        assert_eq!(crew(&e, &ta, "echo", json!({})).await.0, 200);

        // its sponsor deleted: so is it switched off
        let (code, v) = crew(&e, &qt, "agent", json!({"action": "create", "name": "of q", "room": "crew/agents"})).await;
        assert_eq!(code, 200, "{v}");
        let b = uuid_at(&v, "account");
        let (code, v) = e.admin("DELETE", &format!("/v1/objects/{q}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = crew(&e, &e.token, "agentData", json!({"action": "info", "account": b})).await;
        assert_eq!((code, v["active"].as_bool()), (200, Some(false)), "{v}");
    });
}

/// Only a person's own request, with a token not made in a browser session, makes an agent
/// account or gets its code: not the device cookie, not a hook, not a schedule, not a call from
/// another module (either way), not a data source. A second module's carrier reads, switches,
/// revokes and hands out nothing of the first module's accounts, and assigns them nothing outside
/// its own rooms (the case it may make is covered by
/// `a_module_gives_another_modules_agent_a_profile_of_its_own`). A person sponsors at most 20
/// agent accounts of one module: switched-off ones count, deleted ones not.
#[test]
fn only_the_persons_own_request_makes_agent_accounts() {
    rt().block_on(async {
        let e = Env::crew().await;
        let n = Uuid::new_v4().simple().to_string();
        let (_p, pt) = e.person(&format!("p-{n}"), &["crew:worker"]).await;
        let create = json!({"action": "create", "name": "x", "room": "crew/agents"});
        // the device cookie, or a token made through it
        let cookie = e.cookie(&pt).await;
        let (code, v) = e.with_cookie("POST", &cookie, "/v1/modules/crew/ops/agent", Some(create.clone())).await;
        refused_with(code, &v, 403, "agent.token_required");
        let (code, v) = e.with_cookie("POST", &cookie, "/v1/tokens", Some(json!({"label": "from the browser"}))).await;
        assert_eq!(code, 200, "{v}");
        let tainted = v["token"].as_str().unwrap_or_else(|| panic!("no token: {v}")).to_string();
        let (code, v) = crew(&e, &tainted, "agent", create.clone()).await;
        refused_with(code, &v, 403, "agent.token_required");
        // a hook of the person's own order
        let (code, v) = e.order(&pt, json!([{"op": "create", "types": {"crew:Trigger": {"title": "hook"}}}])).await;
        refused_with(code, &v, 409, "agent.not_requested");
        // a call from another module, either way
        let (code, v) = crew2(&e, &pt, "callAny", json!({"op": "crew:agent", "params": create})).await;
        refused_with(code, &v, 409, "agent.not_requested");
        let (code, v) = crew(&e, &pt, "callAny", json!({"op": "crew2:agent", "params": create})).await;
        assert_eq!(code, 409, "{v}");
        // a data source (and so a view provider) has a handle that only reads
        let (code, v) = crew(&e, &pt, "agentData", create.clone()).await;
        refused_with(code, &v, 400, "module.read_only");
        let made: i64 = e.sql_one("SELECT count(*) FROM t_base_agentaccount WHERE tenant_id=$1 AND \"origin\" LIKE 'module:%' AND valid_to IS NULL", &[&e.tenant]).await;
        assert_eq!(made, 0, "nothing was made");

        // the person's own request makes it; the second module touches none of it
        let (code, v) = crew(&e, &pt, "agent", create.clone()).await;
        assert_eq!(code, 200, "{v}");
        let a = uuid_at(&v, "account");
        for (op, body) in [
            ("agent", json!({"action": "info", "account": a})),
            ("agent", json!({"action": "sponsor", "account": a})),
            ("agent", json!({"action": "switch", "account": a, "active": false})),
            ("agent", json!({"action": "revoke", "account": a})),
            ("agentCode", json!({"action": "code", "account": a})),
            ("agent", json!({"action": "setSponsor", "account": a, "sponsor": a})),
        ] {
            let (code, v) = crew2(&e, &pt, op, body.clone()).await;
            assert_eq!(code, 404, "{body}: {v}");
            assert!(matches!(v["error_id"].as_str(), Some("agent.not_found") | Some("rights.denied")), "{body}: {v}");
        }
        let room: Uuid = e.sql_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='crew'", &[&e.tenant]).await;
        let (code, v) = crew2(&e, &pt, "orderAsSystem", json!({"order": [{"op": "create", "ref": "x", "room": room, "types": {"base:Assignment": {"profile": "crew2:helper"}}}, {"op": "link", "reference": "base:Assignment.holder", "from": "x", "to": a}]})).await;
        refused_with(code, &v, 404, "grant.agent_reserved");
        assert_eq!(v["params"]["reason"].as_str(), Some("foreignRoom"), "{v}");

        // at most 20 per person and module
        for i in 1..20 {
            let (code, v) = crew(&e, &pt, "agent", json!({"action": "create", "name": format!("x{i}"), "room": "crew/agents"})).await;
            assert_eq!(code, 200, "{i}: {v}");
        }
        let (code, v) = crew(&e, &pt, "agent", create.clone()).await;
        refused_with(code, &v, 409, "agent.module_limit");
        // a switched-off account still counts: it can come back
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "switch", "account": a, "active": false})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = crew(&e, &pt, "agent", create.clone()).await;
        refused_with(code, &v, 409, "agent.module_limit");
        // a deleted one does not: the module deletes it through its carrier, which holds delete on
        // agent accounts in its room
        let (code, v) = crew(&e, &pt, "orderAsSystem", json!({"order": [{"op": "delete", "id": a}]})).await;
        assert_eq!(code, 200, "{v}");
        let gone: bool = e
            .sql_one("SELECT deleted_at IS NOT NULL FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&e.tenant, &a])
            .await;
        assert!(gone, "the account is deleted");
        // and is no account of the module any more
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "info", "account": a})).await;
        refused_with(code, &v, 404, "agent.not_found");
        let (code, v) = crew(&e, &pt, "agent", create.clone()).await;
        assert_eq!(code, 200, "{v}");
        let b = uuid_at(&v, "account");
        let (code, v) = crew(&e, &pt, "agent", create.clone()).await;
        refused_with(code, &v, 409, "agent.module_limit");
        // an administrator deletes one too
        let (code, v) = e.admin("DELETE", &format!("/v1/objects/{b}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = crew(&e, &pt, "agent", create.clone()).await;
        assert_eq!(code, 200, "{v}");
    });
}

/// A schedule runs as the module's carrier, never for a person: it makes no agent account.
#[test]
fn a_schedule_makes_no_agent_account() {
    rt().block_on(async {
        let e = Env::crew().await;
        let dev = e.store.init_tenant_with(&format!("dev-{}", Uuid::new_v4()), "admin", true).await.unwrap();
        let (code, v) = e.call("POST", &dev.token, "/v1/modules/crew/activate", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("POST", &dev.token, "/v1/modules/crew/schedules/agentTick/run", Some(json!({}))).await;
        refused_with(code, &v, 409, "agent.not_requested");
    });
}

/// A module assigns one of its own profiles to another module's agent account (here `crew2` to
/// an account `crew` made) only when the profile passes on no rights, the assignment lies in a
/// room of its own tree, and the person who started its operation with a request of their own is
/// the account's sponsor. Each failed condition has its own `reason`; every other case stays
/// `notSponsor`. The module ends such an assignment in any request; the other module's carrier
/// gains nothing; assignments to other accounts are not affected; after a change of sponsor the
/// assignment stays until someone with the right ends it, and only the new sponsor's request
/// makes another.
#[test]
fn a_module_gives_another_modules_agent_a_profile_of_its_own() {
    rt().block_on(async {
        let e = Env::crew().await;
        let n = Uuid::new_v4().simple().to_string();
        let (p, pt) = e.person(&format!("p-{n}"), &["base:agentInviter"]).await;
        let (q, qt) = e.person(&format!("q-{n}"), &[]).await;
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "create", "name": "fleet member", "room": "crew/agents"})).await;
        assert_eq!(code, 200, "{v}");
        let a = uuid_at(&v, "account");
        let own: Uuid = e.sql_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='crew2'", &[&e.tenant]).await;
        let other: Uuid = e.sql_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='crew'", &[&e.tenant]).await;
        let assign = |profile: &str, room: Uuid, holder: Uuid| json!([{"op": "create", "ref": "x", "room": room, "types": {"base:Assignment": {"profile": profile}}}, {"op": "link", "reference": "base:Assignment.holder", "from": "x", "to": holder}]);
        let held = |holder: Uuid| {
            let e = &e;
            async move {
                e.sql_one::<i64>("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile='crew2:helper'", &[&e.tenant, &holder])
                    .await
            }
        };
        let reason = |code: u16, v: &Value, why: &str| {
            refused_with(code, v, 404, "grant.agent_reserved");
            assert_eq!(v["params"]["reason"].as_str(), Some(why), "{v}");
        };

        // allowed: crew2's own profile without grant, in crew2's room, in the sponsor's request
        let (code, v) = crew2(&e, &pt, "orderAsSystem", json!({"order": assign("crew2:helper", own, a)})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(held(a).await, 1);
        let x: Uuid = e
            .sql_one(
                "SELECT assignment_id FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile='crew2:helper'",
                &[&e.tenant, &a],
            )
            .await;

        // 1. a profile that passes on rights, itself or through what it includes
        for profile in ["crew2:granter", "crew2:deputy"] {
            let (code, v) = crew2(&e, &pt, "orderAsSystem", json!({"order": assign(profile, own, a)})).await;
            reason(code, &v, "profileGrants");
        }
        // 2. a room outside crew2's tree: the root, the other module's room
        for room in [e.root, other] {
            let (code, v) = crew2(&e, &pt, "orderAsSystem", json!({"order": assign("crew2:helper", room, a)})).await;
            reason(code, &v, "foreignRoom");
        }
        // 3. not started by the sponsor's own request: another person, the administrator, the
        // sponsor's browser session, a call from the other module in the sponsor's request
        for token in [&qt, &e.token] {
            let (code, v) = crew2(&e, token, "orderAsSystem", json!({"order": assign("crew2:helper", own, a)})).await;
            reason(code, &v, "notSponsorRequest");
        }
        let cookie = e.cookie(&pt).await;
        let (code, v) = e
            .with_cookie("POST", &cookie, "/v1/modules/crew2/ops/orderAsSystem", Some(json!({"order": assign("crew2:helper", own, a)})))
            .await;
        reason(code, &v, "notSponsorRequest");
        let (code, v) = crew(
            &e,
            &pt,
            "callAny",
            json!({"op": "crew2:orderAsSystem", "params": {"order": assign("crew2:helper", own, a)}}),
        )
        .await;
        reason(code, &v, "notSponsorRequest");
        // an agent the sponsor invited, asking for the sponsor: refused (it creates no assignment)
        let (_, _, dt) = e.invited(&pt, "own").await;
        let (code, v) = crew2(&e, &dt, "orderAsSystem", json!({"order": assign("crew2:helper", own, a)})).await;
        assert_eq!(code, 404, "{v}");
        assert!(matches!(v["error_id"].as_str(), Some("grant.reserved") | Some("rights.denied")), "{v}");
        // everything else stays `notSponsor`: a membership, and the sponsor's own handle is the
        // sponsor's case (no carrier); crew2's code on the caller's handle is no carrier
        let g = e.group(&format!("g-{n}"), &[]).await;
        let (code, v) = crew2(
            &e,
            &pt,
            "orderAsSystem",
            json!({"order": [
                {"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}},
                {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": g},
                {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": a}
            ]}),
        )
        .await;
        reason(code, &v, "notSponsor");
        assert_eq!(held(a).await, 1, "nothing more was assigned");

        // the module that made the account gains nothing: its carrier cannot end the assignment
        // in crew2's room (it does not hold the profile's rights)
        let (code, v) = crew(&e, &pt, "orderAsSystem", json!({"order": [{"op": "delete", "id": x}]})).await;
        refused_with(code, &v, 404, "grant.beyond_own");
        assert_eq!(held(a).await, 1);

        // crew2's carrier ends it, in anyone's request: ending takes rights away
        let (code, v) = crew2(&e, &qt, "orderAsSystem", json!({"order": [{"op": "delete", "id": x}]})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(held(a).await, 0);

        // other accounts are not affected: a person, by crew2's carrier in anyone's request
        let (code, v) = crew2(&e, &pt, "orderAsSystem", json!({"order": assign("crew2:helper", own, q)})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(held(q).await, 1);

        // a new sponsor: the assignment stays until someone with the right ends it; only the new
        // sponsor's request makes another
        let (code, v) = crew2(&e, &pt, "orderAsSystem", json!({"order": assign("crew2:helper", own, a)})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = crew(&e, &e.token, "agent", json!({"action": "setSponsor", "account": a, "sponsor": q})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(held(a).await, 1);
        let (code, v) = crew2(&e, &pt, "orderAsSystem", json!({"order": assign("crew2:helper", own, a)})).await;
        reason(code, &v, "notSponsorRequest");
        let (code, v) = crew2(&e, &qt, "orderAsSystem", json!({"order": assign("crew2:helper", own, a)})).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(held(a).await, 2);
        let ends: Vec<Uuid> = {
            let c = e.store.client().await.unwrap();
            c.query("SELECT assignment_id FROM room_grant WHERE tenant_id=$1 AND holder=$2", &[&e.tenant, &a])
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect()
        };
        let ops: Vec<Value> = ends.iter().map(|x| json!({"op": "delete", "id": x})).collect();
        let (code, v) = e.order(&e.token, json!(ops)).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(held(a).await, 0);
        let _ = p;
    });
}

/// A person's token for a tool of their own (`purpose` `personal-tool`): issued for oneself by a
/// person only, at most 90 days, labelled `personal tool` unless a label is given; the token list
/// marks the token of the request (`current`), the audit trail names it `personal tool`. It acts as
/// the person (`humanOnly` operations run), stages uploads, releases tickets, lists the tokens and
/// revokes itself; it issues no token, device or invitation, opens no operator session, revokes no
/// other credential, and module code hands out no redemption code for it.
#[test]
fn a_personal_tool_token_acts_as_the_person_and_issues_nothing() {
    rt().block_on(async {
        let e = Env::new().await;
        let n = Uuid::new_v4().simple().to_string();
        let (p, pt) = e.person(&format!("tool-{n}"), &["base:agentInviter", "agents:writer"]).await;
        let (code, t) = e.call("POST", &pt, "/v1/tokens", Some(json!({"purpose": "personal-tool", "label": "editor plugin"}))).await;
        assert_eq!(code, 200, "{t}");
        let tool = t["token"].as_str().unwrap().to_string();
        let tool_id = uuid_at(&t, "id");
        let (code, d) = e.call("POST", &pt, "/v1/tokens", Some(json!({"purpose": "personal-tool", "ttl": 90}))).await;
        assert_eq!(code, 200, "{d}");
        let plain = d["token"].as_str().unwrap().to_string();
        let plain_id = uuid_at(&d, "id");
        // the limits: a known purpose, at most 90 days, for oneself, a person
        let (code, v) = e.call("POST", &pt, "/v1/tokens", Some(json!({"purpose": "personal-tool", "ttl": 91}))).await;
        refused_with(code, &v, 400, "token.bad_ttl");
        let (code, v) = e.call("POST", &pt, "/v1/tokens", Some(json!({"purpose": "robot"}))).await;
        refused_with(code, &v, 400, "token.bad_purpose");
        let (code, v) = e.admin("POST", "/v1/tokens", Some(json!({"account": p, "purpose": "personal-tool"}))).await;
        refused_with(code, &v, 400, "token.bad_purpose");
        let (_, at) = e.agent(&format!("tool-bot-{n}")).await;
        let (code, v) = e.call("POST", &at, "/v1/tokens", Some(json!({"purpose": "personal-tool"}))).await;
        refused_with(code, &v, 400, "token.bad_purpose");

        // the list: purpose, label, and the token of the request marked current
        let (code, list) = e.call("GET", &tool, "/v1/tokens", None).await;
        assert_eq!(code, 200, "{list}");
        let rows = list.as_array().unwrap();
        let row = |id: Uuid| rows.iter().find(|r| r["id"] == json!(id)).unwrap_or_else(|| panic!("{id} not listed: {list}"));
        assert_eq!(
            (row(tool_id)["current"].as_bool(), row(tool_id)["purpose"].as_str(), row(tool_id)["label"].as_str()),
            (Some(true), Some("personal-tool"), Some("editor plugin")),
            "{list}"
        );
        assert_eq!((row(plain_id)["current"].as_bool(), row(plain_id)["label"].as_str()), (Some(false), Some("personal tool")), "{list}");
        assert_eq!(rows.iter().filter(|r| r["current"] == json!(true)).count(), 1, "{list}");
        assert!(rows.iter().all(|r| r["account"] == json!(p)), "{list}");
        let (_, list) = e.call("GET", &pt, "/v1/tokens", None).await;
        let current: Vec<&Value> = list.as_array().unwrap().iter().filter(|r| r["current"] == json!(true)).collect();
        assert!(current.len() == 1 && current[0]["purpose"].is_null(), "the person's own token: {list}");

        // it acts as the person: a humanOnly operation runs, a write names it in the audit trail
        let (code, v) = e.call("POST", &tool, "/v1/modules/agents/ops/greet", Some(json!({}))).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.doc(&tool, None, "by a tool").await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.doc(&plain, None, "by another tool").await;
        assert_eq!(code, 200, "{v}");
        let labels: Vec<(Uuid, Option<String>)> = e
            .store
            .client()
            .await
            .unwrap()
            .query(
                "SELECT token_id, token_label FROM txn WHERE tenant_id=$1 AND token_id = ANY($2) ORDER BY id",
                &[&e.tenant, &vec![tool_id, plain_id]],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        assert!(labels.contains(&(tool_id, Some("personal tool: editor plugin".into()))), "{labels:?}");
        assert!(labels.contains(&(plain_id, Some("personal tool".into()))), "{labels:?}");

        // it issues nothing and revokes no other credential
        let some = Uuid::new_v4();
        for (method, path, body) in [
            ("POST", "/v1/tokens".to_string(), Some(json!({}))),
            ("POST", "/v1/tokens".to_string(), Some(json!({"purpose": "personal-tool"}))),
            ("POST", "/v1/invitations".to_string(), Some(json!({}))),
            ("POST", "/v1/agent-invitations".to_string(), Some(json!({"label": "x", "mode": "copy"}))),
            ("POST", format!("/v1/agent-invitations/{some}/renew"), Some(json!({}))),
            ("POST", format!("/v1/agent-invitations/{some}/reactivate"), Some(json!({}))),
            ("POST", "/v1/drones".to_string(), Some(json!({"name": "d", "profiles": []}))),
            ("POST", format!("/v1/drones/{some}/rotate-token"), Some(json!({}))),
            ("POST", "/v1/operator/session".to_string(), None),
            ("DELETE", format!("/v1/tokens/{plain_id}"), None),
            ("DELETE", format!("/v1/devices/{some}"), None),
            ("DELETE", format!("/v1/invitations/{some}"), None),
            ("DELETE", format!("/v1/agent-invitations/{some}"), None),
        ] {
            let (code, v) = e.call(method, &tool, &path, body).await;
            assert_eq!((code, v["error_id"].as_str()), (403, Some("token.tool_cannot_issue")), "{method} {path}: {v}");
        }
        let (code, list) = e.call("GET", &pt, "/v1/tokens", None).await;
        assert_eq!(code, 200, "{list}");
        assert!(list.as_array().unwrap().iter().all(|r| r["revokedAt"].is_null()), "nothing revoked: {list}");
        // an invited agent of the person (with all its tokens) and a device invitation stay
        let (inv, _, agent_t) = e.invited(&pt, "own").await;
        let (code, v) = e.call("DELETE", &tool, &format!("/v1/agent-invitations/{inv}"), None).await;
        refused_with(code, &v, 403, "token.tool_cannot_issue");
        let (code, v) = e.call("GET", &agent_t, "/v1/me", None).await;
        assert_eq!(code, 200, "the agent's token works on: {v}");
        let (code, di) = e.call("POST", &pt, "/v1/invitations", Some(json!({}))).await;
        assert_eq!(code, 200, "{di}");
        let (code, v) = e.call("DELETE", &tool, &format!("/v1/invitations/{}", uuid_at(&di, "id")), None).await;
        refused_with(code, &v, 403, "token.tool_cannot_issue");

        // the store refuses on its own as well, behind the route guard
        let mut ctx = e.store.ctx(e.tenant, p).await.unwrap();
        ctx.personal_tool = true;
        ctx.token = Some(tool_id);
        let id_of = |r: Result<_, i3cm_core::BaseError>| r.err().map(|e| e.error_id).unwrap_or_default();
        let tool_err = "token.tool_cannot_issue".to_string();
        assert_eq!(id_of(e.store.create_invitation(&ctx, None, None, None).await.map(|_| ())), tool_err);
        assert_eq!(id_of(e.store.revoke_invitation(&ctx, uuid_at(&di, "id")).await), tool_err);
        assert_eq!(id_of(e.store.revoke_credential(&ctx, plain_id, None).await), tool_err);
        assert_eq!(id_of(e.store.create_agent_invitation(&ctx, "x", "own", None, None).await.map(|_| ())), tool_err);
        assert_eq!(id_of(e.store.renew_agent(&ctx, inv, None).await.map(|_| ())), tool_err);
        assert_eq!(id_of(e.store.reactivate_agent(&ctx, inv).await.map(|_| ())), tool_err);
        assert_eq!(id_of(e.store.revoke_agent(&ctx, inv).await.map(|_| ())), tool_err);

        // no other token or device takes a label that reads like a personal tool's
        for label in ["personal tool", "Personal Tool: editor plugin"] {
            let (code, v) = e.call("POST", &pt, "/v1/tokens", Some(json!({"label": label}))).await;
            refused_with(code, &v, 400, "token.bad_label");
            assert_eq!(e.store.create_token_labeled(e.tenant, p, Some(1), Some(label)).await.unwrap_err().error_id, "token.bad_label");
        }
        let (code, di) = e.call("POST", &pt, "/v1/invitations", Some(json!({}))).await;
        assert_eq!(code, 200, "{di}");
        let r = e
            .http
            .post(format!("{}/v1/invitations/redeem", e.base))
            .header("x-i3cm-request", "1")
            .header("x-real-ip", format!("10.9.{}.{}", rand_byte(), rand_byte()))
            .json(&json!({"secret": di["secret"], "deviceName": "PERSONAL TOOL"}))
            .send()
            .await
            .unwrap();
        let (code, v): (u16, Value) = (r.status().as_u16(), r.json().await.unwrap());
        refused_with(code, &v, 400, "device.bad_name");

        // what it may: stage uploads, release tickets (as the person's own token does)
        let (code, v) = e.call("POST", &tool, "/v1/upload-tokens", Some(json!({}))).await;
        assert!(code == 200 && v["token"].is_string(), "{v}");
        let (code, v) = e.call("POST", &tool, "/v1/tickets/release", Some(json!({"ticket": "tk_none"}))).await;
        let (code_p, v_p) = e.call("POST", &pt, "/v1/tickets/release", Some(json!({"ticket": "tk_none"}))).await;
        assert_eq!((code, &v["error_id"]), (code_p, &v_p["error_id"]), "{v} {v_p}");
        assert_ne!(v["error_id"].as_str(), Some("token.tool_cannot_issue"), "{v}");

        // it revokes itself
        let (code, v) = e.call("DELETE", &tool, &format!("/v1/tokens/{tool_id}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e.call("GET", &tool, "/v1/tokens", None).await;
        refused_with(code, &v, 401, "auth.revoked_token");
    });
}

/// Module code hands out no redemption code for a request with a personal tool's token and ends
/// no agent's tokens for it: the token issues and ends no credential, also not through a module.
#[test]
fn no_redemption_code_for_a_personal_tool_token() {
    rt().block_on(async {
        let e = Env::crew().await;
        let n = Uuid::new_v4().simple().to_string();
        let (_, pt) = e.person(&format!("p-tool-{n}"), &[]).await;
        let (code, t) = e.call("POST", &pt, "/v1/tokens", Some(json!({"purpose": "personal-tool"}))).await;
        assert_eq!(code, 200, "{t}");
        let tool = t["token"].as_str().unwrap().to_string();
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "create", "name": "helper", "room": "crew/agents"})).await;
        assert_eq!(code, 200, "{v}");
        let a = uuid_at(&v, "account");
        let (code, v) = crew(&e, &tool, "agentCode", json!({"action": "code", "account": a})).await;
        refused_with(code, &v, 403, "token.tool_cannot_issue");
        let (code, c) = crew(&e, &pt, "agentCode", json!({"action": "code", "account": a})).await;
        assert_eq!(code, 200, "with the person's own token: {c}");
        // nor does it end the agent's tokens through the module
        let (code, r) = e.redeem(c["secret"].as_str().unwrap()).await;
        assert_eq!(code, 200, "{r}");
        let ta = r["token"].as_str().unwrap().to_string();
        let (code, v) = crew(&e, &tool, "agent", json!({"action": "revoke", "account": a})).await;
        refused_with(code, &v, 403, "token.tool_cannot_issue");
        assert_eq!(crew(&e, &ta, "echo", json!({})).await.0, 200, "the agent's token works on");
        let (code, v) = crew(&e, &pt, "agent", json!({"action": "revoke", "account": a})).await;
        assert_eq!((code, v["revoked"].as_i64()), (200, Some(1)), "{v}");
    });
}

/// A module's carrier never gets a token, device or invitation: `POST /v1/tokens` for it, a
/// device invitation for it and the command line are refused (`token.carrier_refused`, 403).
#[test]
fn a_carrier_gets_no_token_device_or_invitation() {
    rt().block_on(async {
        let e = Env::new().await;
        let carrier = e.store.module_carrier(e.tenant, "agents", "agents:system").await.unwrap();
        let (code, v) = e.admin("POST", "/v1/tokens", Some(json!({"account": carrier}))).await;
        refused_with(code, &v, 403, "token.carrier_refused");
        let (code, v) = e.admin("POST", "/v1/invitations", Some(json!({"account": carrier}))).await;
        refused_with(code, &v, 403, "token.carrier_refused");
        assert_eq!(e.store.create_token_unchecked(e.tenant, carrier, Some(1)).await.unwrap_err().error_id, "token.carrier_refused");
        assert_eq!(e.store.create_invitation_unchecked(e.tenant, carrier, None).await.unwrap_err().error_id, "token.carrier_refused");
        let none: i64 = e
            .sql_one("SELECT count(*) FROM t_base_token WHERE tenant_id=$1 AND \"account\"=$2::text", &[&e.tenant, &carrier.to_string()])
            .await;
        assert_eq!(none, 0);
    });
}

/// The tokens a carrier holds from before (an account that became a module's carrier, rows of an
/// earlier version) are refused at sign-in at once (as unknown tokens) and revoked: on demand and
/// at every start, which logs how many.
#[test]
fn the_start_revokes_the_tokens_of_carriers() {
    rt().block_on(async {
        let (cat, dir) = setup();
        let url = db_named("carrier_tokens_test");
        let e = Env::with(cat, dir, &url, &["agents"]).await;
        let n = Uuid::new_v4().simple().to_string();
        let became = |account: Uuid, name: String| {
            let e = &e;
            async move {
                e.store
                    .client()
                    .await
                    .unwrap()
                    .execute(
                        "INSERT INTO module_carrier (tenant_id, module, name, account) VALUES ($1, 'gone', $2, $3)",
                        &[&e.tenant, &name, &account],
                    )
                    .await
                    .unwrap();
            }
        };
        let (a, at) = e.person(&format!("was-a-{n}"), &[]).await;
        let (b, bt) = e.person(&format!("was-b-{n}"), &[]).await;
        let (_, ct) = e.person(&format!("stays-{n}"), &[]).await;
        for t in [&at, &bt, &ct] {
            let (code, v) = e.call("GET", t, "/v1/me", None).await;
            assert_eq!(code, 200, "{v}");
        }
        became(a, format!("gone:a-{n}")).await;
        // the sign-in refuses it at once, as an unknown token
        let (code, v) = e.call("GET", &at, "/v1/me", None).await;
        refused_with(code, &v, 401, "auth.invalid_token");
        assert_eq!(e.store.revoke_carrier_tokens(Some(e.tenant)).await.unwrap(), 1);
        assert_eq!(e.store.revoke_carrier_tokens(Some(e.tenant)).await.unwrap(), 0, "a second pass revokes nothing");
        // at start
        became(b, format!("gone:b-{n}")).await;
        let again = Store::connect(&url, i3cm_server::load_catalog(cat).unwrap(), 2).await.unwrap();
        drop(again);
        let (code, v) = e.call("GET", &bt, "/v1/me", None).await;
        refused_with(code, &v, 401, "auth.invalid_token");
        let open: i64 = e
            .sql_one(
                "SELECT count(*) FROM t_base_token WHERE tenant_id=$1 AND \"account\" IN ($2, $3) AND valid_to IS NULL AND \"revokedAt\" IS NULL",
                &[&e.tenant, &a.to_string(), &b.to_string()],
            )
            .await;
        assert_eq!(open, 0, "both revoked");
        let (code, v) = e.call("GET", &ct, "/v1/me", None).await;
        assert_eq!(code, 200, "another account keeps its token: {v}");
        let by: i64 = e.sql_one("SELECT count(*) FROM txn WHERE tenant_id=$1 AND function='carrierTokens'", &[&e.tenant]).await;
        assert_eq!(by, 2, "one transaction each");
    });
}

/// A move of an assignment through module code: a person calls an operation that impersonates
/// the module's carrier, which ends an assignment of the module's own profile and makes one in
/// another of the module's rooms for the same holder. The end of the order, which runs as the
/// person, pairs them and the new one names the old room in `movedFrom`; without the old one
/// ending, `grant.beyond_own` (`partner`) and nothing stays.
#[test]
fn carrier_moves_through_an_operation_a_person_calls() {
    rt().block_on(async {
        let e = Env::new().await;
        let (_, pt) = e.person("move-caller", &["agents:writer"]).await;
        let (holder, _) = e.person("move-holder", &[]).await;
        let mroom = e.module_room().await;
        let mut rooms = vec![];
        for name in ["move-a", "move-b"] {
            let (code, v) = e
                .order(
                    &e.token,
                    json!([{"op": "create", "ref": "r", "room": mroom, "types": {"base:Room": {"name": name}}},
                        {"op": "link", "reference": "base:Room.parent", "from": "r", "to": mroom}]),
                )
                .await;
            assert_eq!(code, 200, "{v}");
            rooms.push(Env::created(&v, "r"));
        }
        let (a, b) = (rooms[0], rooms[1]);
        // the carrier does not hold the profile's rights
        let old = e.assign("agents:outsider", holder, Some(a), false).await;
        let create = json!({"op": "create", "ref": "n", "room": b, "types": {"base:Assignment": {"profile": "agents:outsider"}}});
        let link = json!({"op": "link", "reference": "base:Assignment.holder", "from": "n", "to": holder});
        let outsider = |list: &Value| -> Vec<Value> {
            list.as_array().unwrap().iter().filter(|x| x["profile"] == "agents:outsider").cloned().collect()
        };
        let (code, v) =
            e.call("POST", &pt, "/v1/modules/agents/ops/orderAsSystem", Some(json!({"order": [create.clone(), link.clone()]}))).await;
        assert_eq!((v["error_id"].as_str(), v["params"]["reason"].as_str()), (Some("grant.beyond_own"), Some("partner")), "{code} {v}");
        let (code, list) = e.admin("GET", &format!("/v1/assignments?carrier={holder}"), None).await;
        assert_eq!(code, 200, "{list}");
        assert_eq!(outsider(&list).len(), 1, "nothing stayed: {list}");
        let (code, v) = e
            .call("POST", &pt, "/v1/modules/agents/ops/orderAsSystem", Some(json!({"order": [{"op": "delete", "id": old}, create, link]})))
            .await;
        assert_eq!(code, 200, "{v}");
        let (_, list) = e.admin("GET", &format!("/v1/assignments?carrier={holder}"), None).await;
        let moved = outsider(&list);
        assert_eq!(moved.len(), 1, "{list}");
        assert_ne!(moved[0]["id"], json!(old), "{list}");
        assert_eq!((moved[0]["room"].clone(), moved[0]["movedFrom"].clone()), (json!(b), json!(a.to_string())), "{list}");
    });
}

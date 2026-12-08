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
        let _ = Command::new(&pg_ctl)
            .args(["stop", "-m", "immediate", "-D"])
            .arg(&data)
            .output();
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// The database of these tests on the shared embedded server.
fn db_url() -> String {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        std::thread::spawn(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                let db = *DB.get_or_init(|| {
                    std::thread::spawn(|| {
                        let rt = tokio::runtime::Runtime::new().unwrap();
                        rt.block_on(async {
                            let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                            let st = db.pg.settings();
                            *PG_STOP.lock().unwrap() =
                                Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                            unsafe { atexit(stop_pg) };
                            &*Box::leak(Box::new(db))
                        })
                    })
                    .join()
                    .unwrap()
                });
                db.database("agents_test").await.unwrap()
            })
        })
        .join()
        .unwrap()
    })
    .clone()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn typecat(out: &Path, modules: &[PathBuf]) {
    let root = root();
    let mut cmd = Command::new("node");
    cmd.arg(root.join("tools/typecat/typecat.mjs"))
        .arg(root.join("types"));
    for m in modules {
        cmd.arg("--module").arg(m);
    }
    let st = cmd
        .arg("--out")
        .arg(out)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("node");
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
            .args([
                "build",
                "--release",
                "--target",
                "wasm32-wasip2",
                "--manifest-path",
            ])
            .arg(ex.join("ops/Cargo.toml"))
            .status()
            .expect("cargo");
        assert!(
            st.success(),
            "building the example component failed (rustup target add wasm32-wasip2)"
        );
        let out = std::env::temp_dir().join(format!("i3cm-agents-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        typecat(&cat, &[root.join("tests/modules/agents")]);
        let wasm = ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm");
        std::fs::copy(&wasm, out.join("agents.wasm")).unwrap();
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
        let data = std::env::temp_dir().join(format!("i3cm-agents-data-{}", Uuid::new_v4()));
        let store = Store::connect(&db_url(), i3cm_server::load_catalog(cat).unwrap(), 16)
            .await
            .unwrap()
            .with_files(&data)
            .unwrap();
        let rt = i3cm_server::runtime_with(
            &store,
            dir,
            &i3cm_server::install::Trust {
                keys: vec![],
                allow_unsigned: true,
            },
        )
        .unwrap();
        let init = store
            .init_tenant(&format!("p-{}", Uuid::new_v4()), "admin")
            .await
            .unwrap();
        let (addr, _t) = serve_with(store.clone(), Some(rt), "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let e = Env {
            base: format!("http://{addr}"),
            token: init.token,
            store,
            tenant: init.tenant,
            root: init.root_room,
            http: reqwest::Client::new(),
        };
        for m in ["agents"] {
            let (code, v) = e
                .call(
                    "POST",
                    &e.token.clone(),
                    &format!("/v1/modules/{m}/activate"),
                    Some(json!({})),
                )
                .await;
            assert_eq!(code, 200, "{v}");
        }
        e
    }

    /// A request with a bearer token. A collision with a parallel writer (`order.retry`) is
    /// repeated, as any client does.
    async fn call(
        &self,
        method: &str,
        token: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        for attempt in 0.. {
            let mut r = self
                .http
                .request(method.parse().unwrap(), format!("{}{path}", self.base))
                .bearer_auth(token);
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
        let (code, v) = self.admin("POST", "/v1/orders", Some(json!({"ops": [
            {"op": "create", "ref": "p", "types": {"base:Person": {"lastName": login}, "base:PersonAccount": {"login": login}}}
        ]}))).await;
        assert_eq!(code, 200, "{v}");
        let id = Uuid::parse_str(v["created"]["p"].as_str().unwrap()).unwrap();
        for p in profiles {
            self.assign(p, id, None, false).await;
        }
        (
            id,
            self.store
                .create_token_unchecked(self.tenant, id, Some(1))
                .await
                .unwrap()
                .token,
        )
    }

    /// An agent account with a token.
    async fn agent(&self, login: &str) -> (Uuid, String) {
        let (code, v) = self.admin("POST", "/v1/orders", Some(json!({"ops": [{"op": "create", "ref": "a", "types": {"base:AgentAccount": {"login": login}}}]}))).await;
        assert_eq!(code, 200, "{v}");
        let id = Uuid::parse_str(v["created"]["a"].as_str().unwrap()).unwrap();
        (
            id,
            self.store
                .create_token_unchecked(self.tenant, id, Some(1))
                .await
                .unwrap()
                .token,
        )
    }

    /// The audit lines of the tenant with this action: (identity, target).
    async fn audit(&self, action: &str) -> Vec<(Uuid, Option<String>)> {
        let c = self.store.client().await.unwrap();
        c.query("SELECT identity, target FROM txn_audit WHERE tenant_id=$1 AND action=$2 ORDER BY txn, seq", &[&self.tenant, &action]).await.unwrap().iter().map(|r| (r.get(0), r.get(1))).collect()
    }

    /// A device cookie for the holder of `token` (a self-invitation, redeemed).
    async fn cookie(&self, token: &str) -> String {
        let (st, inv) = self
            .call("POST", token, "/v1/invitations", Some(json!({})))
            .await;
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
        let c = r
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        c.split(';')
            .next()
            .unwrap()
            .trim()
            .strip_prefix("i3cm_device=")
            .unwrap()
            .to_string()
    }

    async fn with_cookie(
        &self,
        method: &str,
        cookie: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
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
        Uuid::parse_str(
            v["created"][local]
                .as_str()
                .unwrap_or_else(|| panic!("{local} not created: {v}")),
        )
        .unwrap()
    }

    /// An order of the holder of `token`.
    async fn order(&self, token: &str, ops: Value) -> (u16, Value) {
        self.call("POST", token, "/v1/orders", Some(json!({"ops": ops})))
            .await
    }

    /// The module's own room `agents`.
    async fn module_room(&self) -> Uuid {
        self.sql_one(
            "SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='agents'",
            &[&self.tenant],
        )
        .await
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
    async fn assign(
        &self,
        profile: &str,
        carrier: Uuid,
        room: Option<Uuid>,
        profile_rooms: bool,
    ) -> Uuid {
        let mut t = json!({"profile": profile});
        if profile_rooms {
            t["profileRooms"] = json!(true);
        }
        let mut op = json!({"op": "create", "ref": "a", "types": {"base:Assignment": t}});
        if let Some(r) = room {
            op["room"] = json!(r);
        }
        let (code, v) = self.order(&self.token, json!([op, {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": carrier}])).await;
        assert_eq!(code, 200, "{profile}: {v}");
        Self::created(&v, "a")
    }

    /// A group (with `members`); its id.
    async fn group(&self, name: &str, members: &[Uuid]) -> Uuid {
        let (code, v) = self
            .order(
                &self.token,
                json!([{"op": "create", "ref": "g", "types": {"base:Group": {"name": name}}}]),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let g = Self::created(&v, "g");
        for m in members {
            let (code, v) = self.add_member(&self.token, g, *m).await;
            assert_eq!(code, 200, "{v}");
        }
        g
    }

    async fn add_member(&self, token: &str, group: Uuid, member: Uuid) -> (u16, Value) {
        self.order(token, json!([
            {"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}},
            {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": group},
            {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": member}
        ])).await
    }

    /// Invite an agent (the answer as it came).
    async fn invite(&self, token: &str, body: Value) -> (u16, Value) {
        self.call("POST", token, "/v1/agent-invitations", Some(body))
            .await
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
        assert!(
            r.headers().get("set-cookie").is_none(),
            "an agent gets no cookie"
        );
        (code, r.json().await.unwrap_or(Value::Null))
    }

    /// Invite and redeem: (invitation id, agent account, agent token).
    async fn invited(&self, token: &str, mode: &str) -> (Uuid, Uuid, String) {
        let (code, v) = self
            .invite(
                token,
                json!({"label": format!("{mode} agent"), "mode": mode}),
            )
            .await;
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
    async fn copy(
        &self,
        token: &str,
        inv: Uuid,
    ) -> Vec<(String, Uuid, bool, Option<String>, Uuid)> {
        let (code, v) = self
            .call(
                "GET",
                token,
                &format!("/v1/agent-invitations/{inv}/assignments"),
                None,
            )
            .await;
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
        v.as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == json!(inv))
            .cloned()
            .unwrap_or_else(|| panic!("{inv} not listed: {v}"))
    }

    async fn deactivate(&self, account: Uuid, off: bool) {
        let (code, v) = self
            .admin(
                "PATCH",
                &format!("/v1/objects/{account}"),
                Some(json!({"types": {"base:Account": {"deactivated": off}}})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
    }

    async fn sql_one<T: for<'a> tokio_postgres::types::FromSql<'a>>(
        &self,
        q: &str,
        p: &[&(dyn tokio_postgres::types::ToSql + Sync)],
    ) -> T {
        self.store
            .client()
            .await
            .unwrap()
            .query_one(q, p)
            .await
            .unwrap()
            .get(0)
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

        // nobody adds it to a group, not even the tenant administrator
        let (code, v) = e.add_member(&e.token, g, agent).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "{v}");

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

/// an agent invited read only reads what the person reads; writes and operations
/// that are no data source are refused, data sources run; an assignment for it needs the mask
/// `read` (`agent.read_only`, also for the tenant administrator); two agents of one person, each in
/// its own mode.
#[test]
fn a_read_agent_reads_and_runs_only_data_sources() {
    rt().block_on(async {
        let e = Env::new().await;
        let (_, pt) = e
            .person("cid", &["base:agentInviter", "agents:writer"])
            .await;
        let (code, v) = e.doc(&pt, None, "existing").await;
        assert_eq!(code, 200, "{v}");
        let d = id_of(&v);
        let (inv, reader, rt_) = e.invited(&pt, "read").await;
        let (_, _, ot) = e.invited(&pt, "own").await;
        assert!(
            e.copy(&pt, inv)
                .await
                .iter()
                .all(|c| c.3.as_deref() == Some("read")),
            "read mode copies with the mask"
        );

        let (code, v) = e.call("GET", &rt_, &format!("/v1/objects/{d}"), None).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .call(
                "PATCH",
                &rt_,
                &format!("/v1/objects/{d}"),
                Some(json!({"types": {"agents:Doc": {"title": "no"}}})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (404, Some("rights.denied")),
            "{v}"
        );
        let (code, v) = e.doc(&rt_, None, "no").await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (404, Some("rights.denied")),
            "{v}"
        );
        let (code, v) = e
            .call("POST", &rt_, "/v1/modules/agents/ops/echo", Some(json!({})))
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (404, Some("rights.denied")),
            "{v}"
        );
        let (code, v) = e
            .call(
                "POST",
                &rt_,
                "/v1/modules/agents/ops/noteData",
                Some(json!({})),
            )
            .await;
        assert_eq!(code, 200, "{v}");

        // the other agent writes
        let (code, v) = e
            .call(
                "PATCH",
                &ot,
                &format!("/v1/objects/{d}"),
                Some(json!({"types": {"agents:Doc": {"title": "yes"}}})),
            )
            .await;
        assert_eq!(code, 200, "{v}");

        // the tenant administrator adds to the read agent only with the mask
        let (code, v) = e
            .admin(
                "POST",
                "/v1/assignments",
                Some(json!({"profile": "agents:writer", "carrier": reader})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (409, Some("agent.read_only")),
            "{v}"
        );
        let (code, v) = e
            .admin(
                "POST",
                "/v1/assignments",
                Some(json!({"profile": "agents:writer", "carrier": reader, "mask": "write"})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (400, Some("assignment.bad_mask")),
            "{v}"
        );
        let (code, v) = e
            .admin(
                "POST",
                "/v1/assignments",
                Some(json!({"profile": "agents:writer", "carrier": reader, "mask": "read"})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        // ... and so does the person
        let (code, v) = e
            .call(
                "POST",
                &pt,
                &format!("/v1/agent-invitations/{inv}/assignments"),
                Some(json!({"profile": "agents:writer"})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (409, Some("agent.read_only")),
            "{v}"
        );
        let (code, v) = e
            .call(
                "POST",
                &pt,
                &format!("/v1/agent-invitations/{inv}/assignments"),
                Some(json!({"profile": "agents:writer", "mask": "read"})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .call(
                "PATCH",
                &rt_,
                &format!("/v1/objects/{d}"),
                Some(json!({"types": {"agents:Doc": {"title": "still no"}}})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (404, Some("rights.denied")),
            "{v}"
        );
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
        let mut want = vec![("agents:noteReader".to_string(), e.root, true), ("agents:reader".to_string(), e.root, false), ("agents:writer".to_string(), room, false)];
        want.sort();
        assert_eq!(copy, want, "groups, nested groups, profileRooms, each pair once");
        let members: i64 = e.sql_one("SELECT count(*) FROM r_base_groupmembership_member WHERE tenant_id=$1 AND b_id=$2", &[&e.tenant, &agent]).await;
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
            let (code, v) = e.admin("POST", "/v1/assignments", Some(json!({"profile": "agents:reader", "carrier": agent, "room": room}))).await;
            assert_eq!(code, 200, "{v}");
            Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
        };
        for a in [reader_copy, by_admin] {
            let (code, v) = e.call("DELETE", &pt, &format!("/v1/agent-invitations/{inv}/assignments/{a}"), None).await;
            assert_eq!(code, 200, "{v}");
        }
        assert_eq!(entry_wider(&e, &pt, inv).await, json!(false));
        // adds a pair the person holds; not one they lack, not one that grants
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:writer"}))).await;
        assert_eq!(code, 200, "{v}");
        let added = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:outsider"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:deputy"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "a profile that grants through what it includes: {v}");
        let (code, v) = e.call("POST", &pt, &format!("/v1/agent-invitations/{inv}/assignments"), Some(json!({"profile": "agents:granter"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("grant.reserved")), "{v}");
        // the administrator ends one through the assignment route
        let (code, v) = e.admin("DELETE", &format!("/v1/assignments/{added}"), None).await;
        assert_eq!(code, 200, "{v}");
        // a third person who may grant cannot touch the agent's assignments
        let (_, tt) = e.person("third", &["agents:granter", "agents:reader"]).await;
        let (code, v) = e.order(&tt, json!([
            {"op": "create", "ref": "a", "types": {"base:Assignment": {"profile": "agents:reader"}}},
            {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": agent}
        ])).await;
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
        let (cat, _) = setup();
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
        assert!(report.warnings.iter().any(|w| w.contains(&agent.to_string()) && w.contains("agents:writer") && w.contains("grant")), "{:?}", report.warnings);
        let (code, v) = e.call("PATCH", &at, &format!("/v1/objects/{d}"), Some(json!({"types": {"agents:Doc": {"title": "no longer"}}}))).await;
        assert_eq!(code, 404, "the profile gives the agent nothing, not even read: {v}");
        let (code, v) = e.call("PATCH", &pt, &format!("/v1/objects/{d}"), Some(json!({"types": {"agents:Doc": {"title": "the person still may"}}}))).await;
        assert_eq!(code, 200, "{v}");
    });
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

        // the person deactivated: the agents too, their assignments stay; an open invitation fails
        let (inv2, agent2, at2) = e.invited(&pt, "own").await;
        let (code, open) = e.invite(&pt, json!({"label": "open", "mode": "own"})).await;
        assert_eq!(code, 200, "{open}");
        e.deactivate(person, true).await;
        let (code, _) = e.call("GET", &at2, "/v1/me", None).await;
        assert_eq!(code, 401, "the agent is deactivated with its person");
        let held: i64 = e.sql_one("SELECT count(*) FROM room_grant WHERE tenant_id=$1 AND holder=$2", &[&e.tenant, &agent2]).await;
        assert!(held > 0, "its assignments stay");
        let (code, v) = e.redeem(open["secret"].as_str().unwrap()).await;
        assert_eq!((code, v["error_id"].as_str()), (401, Some("invitation.inactive")), "{v}");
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

        // the person deleted: copied assignments go, the record says so
        let (code, v) = e.admin("DELETE", &format!("/v1/objects/{person}"), None).await;
        assert_eq!(code, 200, "{v}");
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
        let lock = |t: String, mode: &'static str| async move { ee.call("POST", &t, "/v1/locks", Some(json!({"objects": [d], "mode": mode, "ttl": 60}))).await };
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
            ("POST", format!("/v1/agents/{agent}/pane/keys")), ("GET", "/v1/operator".into()), ("POST", "/v1/operator/anything/new".into()),
            ("GET", "/v1/hosts".into()), ("POST", "/v1/hosts".into()), ("GET", "/v1/deployments".into()), ("GET", "/v1/backup".into()),
            ("POST", "/v1/registry/packages".into()), ("POST", "/v1/installs".into()), ("GET", "/v1/installs/x".into()),
        ] {
            let body = (m == "POST").then(|| json!({}));
            let (code, v) = e.call(m, &at, &p, body).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{m} {p}: {v}");
        }

        // the tenant administrator lists the person's agents; copyWider once the person lost a right
        let writer = e.sql_one::<Uuid>("SELECT assignment_id FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile='agents:writer'", &[&e.tenant, &person]).await;
        let (code, v) = e.admin("DELETE", &format!("/v1/assignments/{writer}"), None).await;
        assert!(code < 300, "{v}");
        let (code, v) = e.admin("GET", &format!("/v1/agent-invitations?person={person}"), None).await;
        assert_eq!(code, 200, "{v}");
        let mine = v.as_array().unwrap();
        assert_eq!(mine.len(), 2, "{v}");
        let own = mine.iter().find(|i| i["id"] == json!(inv)).unwrap();
        assert_eq!((own["person"].clone(), own["account"].clone(), own["copyWider"].clone()), (json!(person), json!(agent), json!(true)), "{own}");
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

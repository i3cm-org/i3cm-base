//! Operations only a request starts (`directOnly`, `humanOnly`) and the panes of agents through the
//! kernel (`GET /v1/agents/{a}/pane`, `POST /v1/agents/{a}/pane/keys`). The module `panes`
//! (`tests/modules/panes`) runs the example module's component under its own name; the example
//! module is the other module that tries to call its operations.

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
                db.database("panes_test").await.unwrap()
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

/// The example component, built once, in a modules directory as `example.wasm` and `panes.wasm`,
/// and a catalog with both modules; returns (catalog, modules directory).
fn setup() -> &'static (PathBuf, PathBuf) {
    static S: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    S.get_or_init(|| {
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
        let out = std::env::temp_dir().join(format!("i3cm-panes-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        typecat(&cat, &[ex.clone(), root.join("tests/modules/panes")]);
        let wasm = ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm");
        std::fs::copy(&wasm, out.join("example.wasm")).unwrap();
        std::fs::copy(&wasm, out.join("panes.wasm")).unwrap();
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
    http: reqwest::Client,
}

impl Env {
    async fn new() -> Env {
        let (cat, dir) = setup();
        let data = std::env::temp_dir().join(format!("i3cm-panes-data-{}", Uuid::new_v4()));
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
            http: reqwest::Client::new(),
        };
        for m in ["panes", "example"] {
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
            let (code, v) = self
                .admin(
                    "POST",
                    "/v1/assignments",
                    Some(json!({"profile": p, "carrier": id})),
                )
                .await;
            assert_eq!(code, 200, "{v}");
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

    /// An agent account with a token and the profile to register its own pane.
    async fn agent(&self, login: &str) -> (Uuid, String) {
        let (code, v) = self.admin("POST", "/v1/orders", Some(json!({"ops": [{"op": "create", "ref": "a", "types": {"base:AgentAccount": {"login": login}}}]}))).await;
        assert_eq!(code, 200, "{v}");
        let id = Uuid::parse_str(v["created"]["a"].as_str().unwrap()).unwrap();
        let (code, v) = self
            .admin(
                "POST",
                "/v1/assignments",
                Some(json!({"profile": "panes:agent", "carrier": id})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        (
            id,
            self.store
                .create_token_unchecked(self.tenant, id, Some(1))
                .await
                .unwrap()
                .token,
        )
    }

    /// A pane object the agent registers itself (with its own token).
    async fn pane(&self, agent: Uuid, agent_t: &str) -> Uuid {
        self.pane_by(agent, agent_t).await
    }

    /// A pane object linked to the agent by whoever holds `token`.
    async fn pane_by(&self, agent: Uuid, token: &str) -> Uuid {
        let (code, v) = self
            .call(
                "POST",
                token,
                "/v1/orders",
                Some(json!({"ops": [
                    {"op": "create", "ref": "p", "types": {"panes:Pane": {"title": "agent pane"}}},
                    {"op": "link", "reference": "panes:Pane.agent", "from": "p", "to": agent}
                ]})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        Uuid::parse_str(v["created"]["p"].as_str().unwrap()).unwrap()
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
}

/// With `write` on the agent's pane object `sendkeys` runs the provider's
/// operation and the input stands word for word in the audit trail; more than 1,024 characters
/// are refused; with `read` alone `showpane` works and leaves a line without content, `sendkeys`
/// does not; without `read` there is no pane; a call of the operation from another module is
/// refused.
#[test]
fn panes_run_the_provider_with_the_callers_rights_and_audit_every_input() {
    rt().block_on(async {
        let e = Env::new().await;
        let (agent, agent_t) = e.agent("agent-p").await;
        let pane = e.pane(agent, &agent_t).await;
        let (typist, typist_t) = e.person("typist", &["panes:typist"]).await;
        let (viewer, viewer_t) = e.person("viewer", &["panes:viewer"]).await;
        let (_, nobody_t) = e.person("nobody", &[]).await;
        let keys_path = format!("/v1/agents/{agent}/pane/keys");
        let show_path = format!("/v1/agents/{agent}/pane");

        // write: the provider's operation runs in the caller's identity, the input is audited as it came
        let (code, v) = e.call("POST", &typist_t, &keys_path, Some(json!({"keys": "ls -la | head \"x\"", "enter": true}))).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!((v["sent"].as_str(), v["enter"].as_bool(), v["me"].as_str()), (Some("ls -la | head \"x\""), Some(true), Some(typist.to_string().as_str())), "{v}");
        assert_eq!(v["object"].as_str(), Some(pane.to_string().as_str()), "{v}");
        assert!(v.get("_written").is_none(), "{v}");
        let lines = e.audit("pane.keys").await;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].0, typist);
        let target: Value = serde_json::from_str(lines[0].1.as_deref().unwrap()).unwrap();
        assert_eq!(target, json!({"agent": agent, "keys": "ls -la | head \"x\"", "enter": true}));
        // `enter` defaults to false; 1,024 characters (not bytes) are the limit
        let at_limit = "ä".repeat(1024);
        let (code, v) = e.call("POST", &typist_t, &keys_path, Some(json!({"keys": at_limit}))).await;
        assert_eq!((code, v["enter"].as_bool()), (200, Some(false)), "{v}");
        let (code, v) = e.call("POST", &typist_t, &keys_path, Some(json!({"keys": "x".repeat(1025)}))).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("pane.keys_too_long")), "{v}");
        assert_eq!(e.audit("pane.keys").await.len(), 2, "a refused input leaves no line");

        // read alone: a snapshot, one line without content per minute; no input
        let (code, v) = e.call("GET", &viewer_t, &show_path, None).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["text"].as_str(), Some(format!("pane of {agent}").as_str()), "{v}");
        assert_eq!(v["me"].as_str(), Some(viewer.to_string().as_str()));
        let (code, _) = e.call("GET", &viewer_t, &show_path, None).await;
        assert_eq!(code, 200);
        let shows = e.audit("pane.show").await;
        assert_eq!(shows, vec![(viewer, Some(json!({"agent": agent}).to_string()))], "one line, no content");
        let (code, v) = e.call("POST", &viewer_t, &keys_path, Some(json!({"keys": "rm -rf /"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
        assert_eq!(e.audit("pane.keys").await.len(), 2);

        // without read: no pane at all, the same as an account without a provider
        for (m, p, b) in [("GET", show_path.clone(), None), ("POST", keys_path.clone(), Some(json!({"keys": "x"})))] {
            let (code, v) = e.call(m, &nobody_t, &p, b).await;
            assert_eq!((code, v["error_id"].as_str()), (404, Some("pane.no_provider")), "{m} {v}");
        }
        let (code, v) = e.call("GET", &typist_t, &format!("/v1/agents/{}/pane", Uuid::new_v4()), None).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("pane.no_provider")), "{v}");
        let (code, v) = e.call("GET", &typist_t, &format!("/v1/agents/{typist}/pane"), None).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("pane.no_provider")), "a person has no pane: {v}");

        // another module's code calls the operation: refused, nothing typed
        let (code, v) = e.admin("POST", "/v1/modules/example/ops/callAny", Some(json!({"op": "panes:paneKeys", "params": {"agent": agent, "object": pane, "keys": "whoami"}}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("operation.direct_only")), "{v}");
        assert_eq!(e.audit("pane.keys").await.len(), 2);

        // a pane object somebody else linked to the agent does not count: no takeover, no ambiguity
        let forged = e.pane_by(agent, &e.token.clone()).await;
        let (code, v) = e.call("GET", &typist_t, &show_path, None).await;
        assert_eq!((code, v["object"].as_str()), (200, Some(pane.to_string().as_str())), "not {forged}: {v}");
        let (code, v) = e.call("POST", &typist_t, &keys_path, Some(json!({"keys": "id"}))).await;
        assert_eq!((code, v["object"].as_str()), (200, Some(pane.to_string().as_str())), "{v}");
        assert_eq!(e.audit("pane.keys").await.len(), 3);

        // two pane objects the agent registered and the caller reads: which one is meant is unclear
        e.pane(agent, &agent_t).await;
        let (code, v) = e.call("GET", &typist_t, &show_path, None).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("pane.ambiguous")), "{v}");
    });
}

/// `directOnly`: a request of any account runs the operation; module code (its own module's too,
/// also as a carrier through `impersonate`) and a generator do not. `humanOnly`: only a person's
/// request, also with the device cookie or a token made in a browser session; agents, drones and
/// carriers are refused. Input into a pane refuses the cookie and such tokens.
#[test]
fn direct_and_human_only_operations_run_only_for_requests_of_the_right_accounts() {
    rt().block_on(async {
        let e = Env::new().await;
        // a person's request runs both
        let (code, v) = e
            .admin("POST", "/v1/modules/panes/ops/echo", Some(json!({"a": 1})))
            .await;
        assert_eq!((code, &v["params"]["a"]), (200, &json!(1)), "{v}");
        let (code, v) = e
            .admin(
                "POST",
                "/v1/modules/panes/ops/greet",
                Some(json!({"name": "Ada"})),
            )
            .await;
        assert_eq!((code, v["hello"].as_str()), (200, Some("Ada")), "{v}");

        // module code: the module's own, as its carrier, another module's
        for (path, op) in [
            ("/v1/modules/panes/ops/callAny", "panes:echo"),
            ("/v1/modules/panes/ops/callAny", "panes:greet"),
            ("/v1/modules/panes/ops/callAsSystem", "panes:echo"),
            ("/v1/modules/example/ops/callAny", "panes:greet"),
        ] {
            let (code, v) = e
                .admin("POST", path, Some(json!({"op": op, "params": {}})))
                .await;
            assert_eq!(
                (code, v["error_id"].as_str()),
                (409, Some("operation.direct_only")),
                "{path} {op}: {v}"
            );
        }
        // a generator cannot name it
        for op in ["panes:echo", "panes:greet"] {
            let (code, v) = e
                .admin(
                    "POST",
                    "/v1/generators",
                    Some(json!({"rrule": "FREQ=DAILY", "target": {"op": op}})),
                )
                .await;
            assert_eq!(
                (code, v["error_id"].as_str()),
                (409, Some("operation.direct_only")),
                "{op}: {v}"
            );
        }

        // an agent account, a drone and the module's carrier: their own requests run directOnly, never humanOnly
        let (_, agent_t) = e.agent("agent-h").await;
        let (code, d) = e
            .admin(
                "POST",
                "/v1/drones",
                Some(json!({"name": "drone-h", "profiles": []})),
            )
            .await;
        assert_eq!(code, 200, "{d}");
        let drone_t = d["token"]["token"].as_str().unwrap().to_string();
        let carrier = e
            .store
            .module_carrier(e.tenant, "panes", "panes:system")
            .await
            .unwrap();
        let carrier_t = e
            .store
            .create_token_unchecked(e.tenant, carrier, Some(1))
            .await
            .unwrap()
            .token;
        for (who, t) in [
            ("agent", &agent_t),
            ("drone", &drone_t),
            ("carrier", &carrier_t),
        ] {
            let (code, v) = e
                .call("POST", t, "/v1/modules/panes/ops/echo", Some(json!({})))
                .await;
            assert_eq!(code, 200, "{who}: {v}");
            let (code, v) = e
                .call("POST", t, "/v1/modules/panes/ops/greet", Some(json!({})))
                .await;
            assert_eq!(
                (code, v["error_id"].as_str()),
                (409, Some("operation.human_only")),
                "{who}: {v}"
            );
        }

        // a person signed in through the browser, and a token made in that session: their requests
        let (person, person_t) = e.person("browser", &["panes:typist"]).await;
        let cookie = e.cookie(&person_t).await;
        let (code, v) = e
            .with_cookie(
                "POST",
                &cookie,
                "/v1/modules/panes/ops/greet",
                Some(json!({})),
            )
            .await;
        assert_eq!(
            (code, v["me"].as_str()),
            (200, Some(person.to_string().as_str())),
            "{v}"
        );
        let (code, t) = e
            .with_cookie(
                "POST",
                &cookie,
                "/v1/tokens",
                Some(json!({"label": "page"})),
            )
            .await;
        assert_eq!(code, 200, "{t}");
        let session_t = t["token"].as_str().unwrap().to_string();
        let (code, v) = e
            .call(
                "POST",
                &session_t,
                "/v1/modules/panes/ops/greet",
                Some(json!({})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        // ... and the pane routes take them alike
        // ... the snapshot takes them too; typing into a pane does not (page code could send it)
        let (agent, agent_t) = e.agent("agent-b").await;
        e.pane(agent, &agent_t).await;
        let (code, v) = e
            .with_cookie("GET", &cookie, &format!("/v1/agents/{agent}/pane"), None)
            .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = e
            .with_cookie(
                "POST",
                &cookie,
                &format!("/v1/agents/{agent}/pane/keys"),
                Some(json!({"keys": "date"})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (403, Some("pane.token_required")),
            "{v}"
        );
        let (code, v) = e
            .call(
                "POST",
                &session_t,
                &format!("/v1/agents/{agent}/pane/keys"),
                Some(json!({"keys": "date", "enter": true})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (403, Some("pane.token_required")),
            "{v}"
        );
        let (code, v) = e
            .call(
                "POST",
                &person_t,
                &format!("/v1/agents/{agent}/pane/keys"),
                Some(json!({"keys": "date", "enter": true})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        // a drone with read and write on the pane object types into it: it is an account's own request
        let (code, d) = e
            .admin(
                "POST",
                "/v1/drones",
                Some(json!({"name": "drone-p", "profiles": ["panes:typist"]})),
            )
            .await;
        assert_eq!(code, 200, "{d}");
        let (code, v) = e
            .call(
                "POST",
                d["token"]["token"].as_str().unwrap(),
                &format!("/v1/agents/{agent}/pane/keys"),
                Some(json!({"keys": "uptime"})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(e.audit("pane.keys").await.len(), 2);
    });
}

/// The operations behind a pane run only from the pane routes: not through the operation route
/// (a drone, an agent, a person without write, the administrator), not as a call.
#[test]
fn pane_operations_run_only_from_the_pane_routes() {
    rt().block_on(async {
        let e = Env::new().await;
        let (agent, agent_t) = e.agent("agent-o").await;
        let pane = e.pane(agent, &agent_t).await;
        let (_, viewer_t) = e.person("viewer-o", &["panes:viewer"]).await;
        let (code, d) = e
            .admin(
                "POST",
                "/v1/drones",
                Some(json!({"name": "drone-o", "profiles": ["panes:typist"]})),
            )
            .await;
        assert_eq!(code, 200, "{d}");
        let drone_t = d["token"]["token"].as_str().unwrap().to_string();
        let body = json!({"agent": agent, "object": pane, "keys": "x".repeat(5000), "enter": true});
        for (who, t) in [
            ("drone", &drone_t),
            ("agent", &agent_t),
            ("viewer", &viewer_t),
            ("admin", &e.token),
        ] {
            for op in ["paneKeys", "paneShow"] {
                let (code, v) = e
                    .call(
                        "POST",
                        t,
                        &format!("/v1/modules/panes/ops/{op}"),
                        Some(body.clone()),
                    )
                    .await;
                assert_eq!(
                    (code, v["error_id"].as_str()),
                    (409, Some("operation.pane_only")),
                    "{who} {op}: {v}"
                );
            }
        }
        let (code, v) = e
            .admin(
                "POST",
                "/v1/modules/example/ops/callAny",
                Some(json!({"op": "panes:paneShow", "params": body})),
            )
            .await;
        assert_eq!(
            (code, v["error_id"].as_str()),
            (409, Some("operation.direct_only")),
            "{v}"
        );
        assert!(e.audit("pane.keys").await.is_empty());
        // through the route the drone, which holds write, types
        let (code, v) = e
            .call(
                "POST",
                &drone_t,
                &format!("/v1/agents/{agent}/pane/keys"),
                Some(json!({"keys": "ok"})),
            )
            .await;
        assert_eq!((code, v["sent"].as_str()), (200, Some("ok")), "{v}");
    });
}

/// The server refuses a catalog whose pane operations are not `directOnly`, whose `directOnly`
/// operation is run by a hook or a schedule, or whose pane type has no reference to an agent.
#[test]
fn the_server_checks_direct_operations_and_panes_in_the_catalog() {
    let (cat, _) = setup();
    let base: Value = serde_json::from_str(&std::fs::read_to_string(cat).unwrap()).unwrap();
    assert!(i3cm_server::load_catalog(cat).is_ok());
    let edit = |f: &dyn Fn(&mut Value)| -> String {
        let mut c = base.clone();
        let m = c["modules"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|m| m["name"] == "panes")
            .unwrap();
        f(m);
        let p = std::env::temp_dir().join(format!("i3cm-panes-cat-{}.json", Uuid::new_v4()));
        std::fs::write(&p, c.to_string()).unwrap();
        match i3cm_server::load_catalog(&p) {
            Ok(_) => "ok".into(),
            Err(e) => format!("{e:#}"),
        }
    };
    let op = |m: &mut Value, name: &str| -> usize {
        m["operations"]
            .as_array()
            .unwrap()
            .iter()
            .position(|o| o["name"] == name)
            .unwrap()
    };
    let e = edit(&|m| {
        let i = op(m, "paneKeys");
        m["operations"][i]
            .as_object_mut()
            .unwrap()
            .remove("directOnly");
    });
    assert!(e.contains("pane.not_direct"), "{e}");
    let e = edit(&|m| {
        m["hooks"] = json!([{"type": "panes:Pane", "on": "update", "phase": "after", "op": "echo"}])
    });
    assert!(e.contains("operation.direct_only"), "{e}");
    let e = edit(&|m| m["schedules"] = json!([{"op": "greet", "rrule": "FREQ=DAILY"}]));
    assert!(e.contains("operation.direct_only"), "{e}");
    let e = edit(&|m| m["pane"]["type"] = json!("base:AgentAccount"));
    assert!(e.contains("pane.bad_type"), "{e}");
    let e = edit(&|m| m["pane"]["show"] = json!("nope"));
    assert!(e.contains("pane.unknown_operation"), "{e}");
}

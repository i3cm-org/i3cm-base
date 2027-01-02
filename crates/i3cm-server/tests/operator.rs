//! The operator tenant, `base:operator`, operator sessions, tenants created with a claim, the
//! features in `GET /v1/version` and `--out` of the command line. Every test has a database of its
//! own: an instance has one operator tenant at most.

use i3cm_client::{Client, Order};
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use i3cm_store::tenant::hash_token;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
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

/// A database of its own on the shared embedded server.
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

async fn store(url: &str) -> Store {
    let model = i3cm_server::load_catalog(&i3cm_server::test_catalog()).unwrap();
    let dir = std::env::temp_dir().join(format!("i3cm-op-data-{}", Uuid::new_v4()));
    Store::connect(url, model, 8).await.unwrap().with_files(&dir).unwrap()
}

/// A server on its own database with the operator tenant `ops` (first person `alice`).
struct Env {
    store: Store,
    base: String,
    ops: i3cm_store::tenant::TenantInit,
}

async fn env(db: &str) -> Env {
    // the test client stands for a proxy on the loopback address that names the source address
    static PROXY: std::sync::Once = std::sync::Once::new();
    PROXY.call_once(|| unsafe { std::env::set_var("I3CM_TRUSTED_PROXIES", "127.0.0.1") });
    let store = store(&db_named(db)).await;
    let ops = store.init_operator_tenant("ops", "alice", None).await.unwrap();
    let (addr, _t) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    Env { store, base: format!("http://{addr}"), ops }
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>, bearer: Option<&str>, cookie: Option<&str>) -> (u16, Value) {
        let (st, _, v) = self.req_h(method, path, body, bearer, cookie).await;
        (st, v)
    }

    async fn req_h(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        bearer: Option<&str>,
        cookie: Option<&str>,
    ) -> (u16, reqwest::header::HeaderMap, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut r = reqwest::Client::new()
            .request(m, format!("{}{}", self.base, path))
            .header("x-real-ip", format!("10.7.{}.{}", rand_byte(), rand_byte()));
        if let Some(b) = body {
            r = r.json(&b);
        }
        if let Some(t) = bearer {
            r = r.bearer_auth(t);
        }
        if let Some(c) = cookie {
            r = r.header("cookie", format!("i3cm_device={c}")).header("x-i3cm-request", "1");
        }
        let resp = r.send().await.unwrap();
        let st = resp.status().as_u16();
        let h = resp.headers().clone();
        let text = resp.text().await.unwrap();
        (st, h, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    fn client(&self, token: &str) -> Client {
        Client::new(&self.base, token)
    }

    /// A person account in the operator tenant (created by alice) and a token for it.
    async fn person(&self, login: &str) -> (Uuid, String) {
        let alice = self.client(&self.ops.token);
        let mut o = Order::new();
        o.create("p", None, json!({"base:Person": {"lastName": login}, "base:PersonAccount": {"login": login}}));
        let id = alice.order(&o).await.unwrap().created["p"];
        (id, alice.create_token(id).await.unwrap())
    }

    /// A device cookie for the holder of `token` (a self-invitation, redeemed).
    async fn cookie(&self, token: &str) -> String {
        let (st, inv) = self.req("POST", "/v1/invitations", Some(json!({})), Some(token), None).await;
        assert_eq!(st, 200, "{inv}");
        let (st, h, v) = self.redeem(inv["secret"].as_str().unwrap()).await;
        assert_eq!(st, 200, "{v}");
        let c = h.get("set-cookie").unwrap().to_str().unwrap();
        c.split(';').next().unwrap().trim().strip_prefix("i3cm_device=").unwrap().to_string()
    }

    async fn redeem(&self, secret: &str) -> (u16, reqwest::header::HeaderMap, Value) {
        let r = reqwest::Client::new()
            .post(format!("{}/v1/invitations/redeem", self.base))
            .header("x-i3cm-request", "1")
            .header("x-real-ip", format!("10.8.{}.{}", rand_byte(), rand_byte()))
            .json(&json!({"secret": secret, "deviceName": "laptop"}))
            .send()
            .await
            .unwrap();
        let st = r.status().as_u16();
        let h = r.headers().clone();
        (st, h, r.json().await.unwrap_or(Value::Null))
    }

    /// Audit lines of a tenant: (identity, action, target, tool of the transaction).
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
}

fn rand_byte() -> u8 {
    Uuid::new_v4().as_bytes()[0]
}

fn err(v: &Value) -> &str {
    v["error_id"].as_str().unwrap_or("")
}

/// The operator tenant: created once, its first person holds `base:operator`, which is assigned
/// only there, at the root, to person accounts, by a holder, and never loses its last holder.
#[tokio::test]
async fn the_operator_tenant_and_who_holds_base_operator() {
    let e = env("op_profile").await;
    let alice = e.ops.admin_account;
    assert!(e.store.is_operator(e.ops.tenant, alice).await.unwrap());
    assert_eq!(e.store.operator_tenant().await.unwrap(), Some((e.ops.tenant, "ops".to_string())));
    // a second operator tenant is refused, and nothing of it stays
    let second = e.store.init_operator_tenant("ops2", "eve", None).await.unwrap_err();
    assert_eq!(second.error_id, "operator.exists");
    assert!(e.store.tenant_by_name("ops2").await.is_err());

    // in another tenant: reserved, even for its administrator
    let plain = e.store.init_tenant("plain", "bob").await.unwrap();
    let (st, v) = e
        .req("POST", "/v1/assignments", Some(json!({"profile": "base:operator", "carrier": plain.admin_account})), Some(&plain.token), None)
        .await;
    assert_eq!((st, err(&v)), (404, "grant.reserved"), "{v}");
    assert!(!e.store.is_operator(plain.tenant, plain.admin_account).await.unwrap());

    // at another room, to an agent account, to a group: reserved
    let a = e.client(&e.ops.token);
    let (carol, carol_token) = e.person("carol").await;
    let mut o = Order::new();
    o.create("r", None, json!({"base:Room": {"name": "sub"}}));
    o.create("bot", None, json!({"base:AgentAccount": {"login": "bot"}}));
    let made = a.order(&o).await.unwrap().created;
    for body in [
        json!({"profile": "base:operator", "carrier": carol, "room": made["r"]}),
        json!({"profile": "base:operator", "carrier": made["bot"]}),
        json!({"profile": "base:operator", "carrier": e.ops.admin_group}),
    ] {
        let (st, v) = e.req("POST", "/v1/assignments", Some(body.clone()), Some(&e.ops.token), None).await;
        assert_eq!((st, err(&v)), (404, "grant.reserved"), "{body}: {v}");
    }
    // an administrator of the operator tenant who does not hold it: reserved
    let (dave, dave_token) = e.person("dave").await;
    let mut o = Order::new();
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", e.ops.admin_group).link("base:GroupMembership.member", "m", dave);
    a.order(&o).await.unwrap();
    let (st, v) =
        e.req("POST", "/v1/assignments", Some(json!({"profile": "base:operator", "carrier": carol})), Some(&dave_token), None).await;
    assert_eq!((st, err(&v)), (404, "grant.reserved"), "{v}");
    // alice, who holds it, gives it to carol at the root
    let (st, v) =
        e.req("POST", "/v1/assignments", Some(json!({"profile": "base:operator", "carrier": carol})), Some(&e.ops.token), None).await;
    assert_eq!(st, 200, "{v}");
    let carols = v["id"].as_str().unwrap().to_string();
    assert!(e.store.is_operator(e.ops.tenant, carol).await.unwrap());
    // dave cannot end it either
    let (st, v) = e.req("DELETE", &format!("/v1/assignments/{carols}"), None, Some(&dave_token), None).await;
    assert_eq!((st, err(&v)), (404, "grant.reserved"), "{v}");
    // carol cannot end it without the right to grant rights; alice ends it, and hers is the last
    // one, which does not end
    let (st, _) = e.req("DELETE", &format!("/v1/assignments/{carols}"), None, Some(&carol_token), None).await;
    assert_eq!(st, 404);
    let (st, v) = e.req("DELETE", &format!("/v1/assignments/{carols}"), None, Some(&e.ops.token), None).await;
    assert_eq!(st, 200, "{v}");
    assert!(!e.store.is_operator(e.ops.tenant, carol).await.unwrap());
    let (_, list) = e.req("GET", &format!("/v1/assignments?carrier={alice}"), None, Some(&e.ops.token), None).await;
    let alices = list.as_array().unwrap().iter().find(|x| x["profile"] == "base:operator").unwrap_or_else(|| panic!("{list}"))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, v) = e.req("DELETE", &format!("/v1/assignments/{alices}"), None, Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (409, "operator.last"), "{v}");
    // nor does deactivating her account take the last one away
    let mut o = Order::new();
    o.update(alice, json!({"base:Account": {"deactivated": true}}));
    let e2 = a.order(&o).await.unwrap_err();
    assert_eq!(e2.error_id(), Some("operator.last"), "{e2:?}");
    assert!(e.store.is_operator(e.ops.tenant, alice).await.unwrap());
}

/// A tenant created through the operator routes: with the hash of the administrator's secret,
/// never a secret in the answer or the audit; only the secret redeems it, once, within 7 days.
#[tokio::test]
async fn the_operator_creates_a_tenant_with_a_claim() {
    let e = env("op_claim").await;
    let secret = format!("clm_{}", Uuid::new_v4().simple());
    let hash = hash_token(&secret);
    // the operator secret is not set: the routes take the person
    let (st, v) = e
        .req(
            "POST",
            "/v1/operator/tenants",
            Some(json!({"name": "acme", "adminLogin": "boss", "adminClaim": hash})),
            Some(&e.ops.token),
            None,
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let text = v.to_string();
    assert!(!text.contains(&secret) && v.get("token").is_none() && v.get("secret").is_none(), "{v}");
    let acme: Uuid = v["id"].as_str().unwrap().parse().unwrap();
    let boss: Uuid = v["adminAccount"].as_str().unwrap().parse().unwrap();
    let expires: chrono::DateTime<chrono::Utc> = v["claimExpiresAt"].as_str().unwrap().parse().unwrap();
    let days = (expires - chrono::Utc::now()).num_hours();
    assert!((167..=168).contains(&days), "{days}");
    // a bad hash, a hash given before
    let (st, v) = e
        .req("POST", "/v1/operator/tenants", Some(json!({"name": "x1", "adminLogin": "a", "adminClaim": "abc"})), Some(&e.ops.token), None)
        .await;
    assert_eq!((st, err(&v)), (400, "claim.bad_hash"), "{v}");
    let (st, v) = e
        .req("POST", "/v1/operator/tenants", Some(json!({"name": "x2", "adminLogin": "a", "adminClaim": hash})), Some(&e.ops.token), None)
        .await;
    assert_eq!((st, err(&v)), (400, "claim.bad_hash"), "{v}");
    assert!(e.store.tenant_by_name("x2").await.is_err());

    // without the profile: refused, in the operator tenant and elsewhere
    let (_, carol_token) = e.person("carol").await;
    let plain = e.store.init_tenant("plain", "bob").await.unwrap();
    for t in [&carol_token, &plain.token] {
        let (st, v) = e
            .req(
                "POST",
                "/v1/operator/tenants",
                Some(json!({"name": "nope", "adminLogin": "a", "adminClaim": hash_token("x")})),
                Some(t),
                None,
            )
            .await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
        let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(t), None).await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    }

    // the operator cannot redeem with anything the answer or the audit tells
    let audit_ops = e.audit(e.ops.tenant).await;
    let audit_acme = e.audit(acme).await;
    for (_, _, target, tool) in audit_ops.iter().chain(audit_acme.iter()) {
        assert!(!target.clone().unwrap_or_default().contains(&secret) && !tool.clone().unwrap_or_default().contains(&secret));
    }
    for guess in [hash.clone(), format!("clm_{hash}"), acme.to_string(), boss.to_string(), expires.to_rfc3339()] {
        let (st, _, v) = e.redeem(&guess).await;
        assert_eq!((st, err(&v)), (409, "claim.invalid"), "{guess}: {v}");
    }
    // a claim is not looked up (it answers as unknown), it is redeemed all the same
    let r = reqwest::Client::new()
        .post(format!("{}/v1/invitations/peek", e.base))
        .header("x-i3cm-request", "1")
        .header("x-real-ip", format!("10.8.{}.{}", rand_byte(), rand_byte()))
        .json(&json!({"secret": secret}))
        .send()
        .await
        .unwrap();
    let st = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    assert_eq!((st, err(&v)), (404, "invitation.unknown"), "{v}");
    // the administrator redeems: a device of the new tenant's administrator
    let (st, h, v) = e.redeem(&secret).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["account"].as_str(), Some(boss.to_string().as_str()));
    assert!(h.get("set-cookie").is_some());
    assert!(e.store.ctx(acme, boss).await.unwrap().subject.guardian, "the claim's holder is the administrator");
    // once only
    let (st, _, v) = e.redeem(&secret).await;
    assert_eq!((st, err(&v)), (409, "claim.invalid"), "{v}");
    // after 7 days no more
    let late = format!("clm_{}", Uuid::new_v4().simple());
    let (st, v) = e
        .req(
            "POST",
            "/v1/operator/tenants",
            Some(json!({"name": "late", "adminLogin": "boss", "adminClaim": hash_token(&late)})),
            Some(&e.ops.token),
            None,
        )
        .await;
    assert_eq!(st, 200, "{v}");
    {
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE t_base_invitation SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=(SELECT object_id FROM token_hash WHERE hash=$1) AND valid_to IS NULL", &[&hash_token(&late)]).await.unwrap();
    }
    let (st, _, v) = e.redeem(&late).await;
    assert_eq!((st, err(&v)), (409, "claim.invalid"), "{v}");
    // a new claim for the tenant nobody claimed; the lapsed one stays invalid
    let late_id = e.store.tenant_by_name("late").await.unwrap();
    let again = format!("clm_{}", Uuid::new_v4().simple());
    let (st, v) =
        e.req("POST", &format!("/v1/operator/tenants/{late_id}/claim"), Some(json!({"adminClaim": hash})), Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (400, "claim.bad_hash"), "a hash given before: {v}");
    let (st, v) = e
        .req(
            "POST",
            &format!("/v1/operator/tenants/{late_id}/claim"),
            Some(json!({"adminClaim": hash_token(&again)})),
            Some(&carol_token),
            None,
        )
        .await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, v) = e
        .req(
            "POST",
            &format!("/v1/operator/tenants/{late_id}/claim"),
            Some(json!({"adminClaim": hash_token(&again)})),
            Some(&e.ops.token),
            None,
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(!v.to_string().contains(&again) && v["claimExpiresAt"].is_string(), "{v}");
    let (st, _, v) = e.redeem(&late).await;
    assert_eq!((st, err(&v)), (409, "claim.invalid"), "{v}");
    let (st, _, v) = e.redeem(&again).await;
    assert_eq!(st, 200, "{v}");
    // claimed now, created without a claim, unknown: no new claim
    let fresh = hash_token(&format!("clm_{}", Uuid::new_v4().simple()));
    for (t, want) in [
        (late_id, (409, "claim.redeemed")),
        (acme, (409, "claim.redeemed")),
        (plain.tenant, (409, "claim.redeemed")),
        (Uuid::new_v4(), (404, "tenant.unknown")),
    ] {
        let (st, v) =
            e.req("POST", &format!("/v1/operator/tenants/{t}/claim"), Some(json!({"adminClaim": fresh})), Some(&e.ops.token), None).await;
        assert_eq!((st, err(&v)), want, "{t}: {v}");
    }
    let late_audit = e.audit(late_id).await;
    assert!(
        late_audit.iter().any(|(_, action, target, _)| action == "operator.claim_reissued" && target.as_deref() == Some("operator:alice")),
        "{late_audit:?}"
    );

    // the audit of both sides
    let alice = e.ops.admin_account;
    assert!(
        audit_ops.iter().any(|(who, action, target, _)| *who == alice
            && action == "operator.tenant_created"
            && target.as_deref().is_some_and(|t| t.contains(&acme.to_string()))),
        "{audit_ops:?}"
    );
    assert!(
        audit_acme.iter().any(|(_, action, target, tool)| action == "operator.tenant_created"
            && target.as_deref() == Some("operator:alice")
            && tool.as_deref() == Some("operator:alice")),
        "{audit_acme:?}"
    );

    // the list of tenants
    let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(&e.ops.token), None).await;
    assert_eq!(st, 200, "{v}");
    let names: Vec<(&str, bool)> =
        v.as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), t["operator"].as_bool().unwrap())).collect();
    assert!(names.contains(&("ops", true)) && names.contains(&("acme", false)) && names.contains(&("plain", false)), "{v}");
    assert!(v[0]["createdAt"].is_string() && v[0]["id"].is_string());
    // listing the tenants reads across the instance: audited in the operator tenant
    assert!(e.audit(e.ops.tenant).await.iter().any(|(who, action, _, _)| *who == alice && action == "operator.tenants_listed"));

    // the operator reads no object of another tenant through the object API
    let (st, _) = e.req("GET", &format!("/v1/objects/{boss}"), None, Some(&e.ops.token), None).await;
    assert_eq!(st, 404);
    let (st, _) = e.req("GET", &format!("/v1/objects/{}", plain.admin_account), None, Some(&e.ops.token), None).await;
    assert_eq!(st, 404);
}

/// Operator routes take an operator session or the person's own token, never the browser's
/// sign-in (nor a token made with it); a session lasts 30 minutes and counts nowhere else.
#[tokio::test]
async fn operator_routes_need_an_operator_session_not_the_cookie() {
    let e = env("op_session").await;
    let cookie = e.cookie(&e.ops.token).await;
    // page code running for alice in this origin has her cookie, and nothing more
    for (m, p) in [("GET", "/v1/operator/tenants"), ("POST", "/v1/operator/session"), ("GET", "/v1/operator/ui/pages")] {
        let (st, v) = e.req(m, p, None, None, Some(&cookie)).await;
        assert_eq!((st, err(&v)), (401, "operator.session_required"), "{m} {p}: {v}");
    }
    let (st, v) = e
        .req(
            "POST",
            "/v1/operator/tenants",
            Some(json!({"name": "x", "adminLogin": "a", "adminClaim": hash_token("x")})),
            None,
            Some(&cookie),
        )
        .await;
    assert_eq!((st, err(&v)), (401, "operator.session_required"), "{v}");
    // a token made with the cookie, or with such a token, is no way in either
    let (st, v) = e.req("POST", "/v1/tokens", Some(json!({"label": "page"})), None, Some(&cookie)).await;
    assert_eq!(st, 200, "{v}");
    let made = v["token"].as_str().unwrap().to_string();
    let (st, v) = e.req("POST", "/v1/tokens", Some(json!({"label": "page 2"})), Some(&made), None).await;
    assert_eq!(st, 200, "{v}");
    let made2 = v["token"].as_str().unwrap().to_string();
    for t in [&made, &made2] {
        let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(t), None).await;
        assert_eq!((st, err(&v)), (401, "operator.session_required"), "{v}");
        let (st, v) = e.req("POST", "/v1/operator/session", None, Some(t), None).await;
        assert_eq!((st, err(&v)), (401, "operator.session_required"), "{v}");
    }
    // the person's own token opens a session of 30 minutes
    let (st, h, v) = e.req_h("POST", "/v1/operator/session", None, Some(&e.ops.token), None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(h.get("cache-control").and_then(|x| x.to_str().ok()), Some("no-store"));
    let session = v["token"].as_str().unwrap().to_string();
    let expires: chrono::DateTime<chrono::Utc> = v["expiresAt"].as_str().unwrap().parse().unwrap();
    let minutes = (expires - chrono::Utc::now()).num_minutes();
    assert!((29..=30).contains(&minutes), "{minutes}");
    let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(&session), None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = e.req("GET", "/v1/operator/ui/pages", None, Some(&session), None).await;
    assert_eq!(st, 200, "{v}");
    // only at operator routes; it does not extend itself
    let (st, v) = e.req("GET", "/v1/me", None, Some(&session), None).await;
    assert_eq!((st, err(&v)), (401, "auth.operator_session"), "{v}");
    let (st, v) = e.req("POST", "/v1/operator/session", None, Some(&session), None).await;
    assert_eq!((st, err(&v)), (401, "operator.session_required"), "{v}");
    assert!(e.audit(e.ops.tenant).await.iter().any(|(who, action, _, _)| *who == e.ops.admin_account && action == "operator.session"));
    // after 30 minutes it no longer counts
    {
        let c = e.store.client().await.unwrap();
        c.execute("UPDATE t_base_token SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=(SELECT object_id FROM token_hash WHERE hash=$1) AND valid_to IS NULL", &[&hash_token(&session)]).await.unwrap();
    }
    let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(&session), None).await;
    assert_eq!((st, err(&v)), (401, "auth.expired_token"), "{v}");

    // a session ends with the token it was opened with: never later, and when it is revoked
    let (_, carol_token) = e.person("carol").await;
    let alice2 = e.store.create_token_unchecked(e.ops.tenant, e.ops.admin_account, Some(1)).await.unwrap();
    {
        let c = e.store.client().await.unwrap();
        c.execute(
            "UPDATE t_base_token SET \"expiresAt\" = now() + interval '10 minutes' WHERE object_id=$1 AND valid_to IS NULL",
            &[&alice2.id],
        )
        .await
        .unwrap();
    }
    let (st, v) = e.req("POST", "/v1/operator/session", None, Some(&alice2.token), None).await;
    assert_eq!(st, 200, "{v}");
    let short = v["token"].as_str().unwrap().to_string();
    let expires: chrono::DateTime<chrono::Utc> = v["expiresAt"].as_str().unwrap().parse().unwrap();
    assert!((expires - chrono::Utc::now()).num_minutes() <= 10, "{v}");
    let (st, v) = e.req("DELETE", &format!("/v1/tokens/{}", alice2.id), None, Some(&e.ops.token), None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(&short), None).await;
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    // at most five open sessions per person: the oldest end first
    let mut opened = vec![];
    for _ in 0..6 {
        let (st, v) = e.req("POST", "/v1/operator/session", None, Some(&e.ops.token), None).await;
        assert_eq!(st, 200, "{v}");
        opened.push(v["token"].as_str().unwrap().to_string());
    }
    let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(&opened[0]), None).await;
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    for t in &opened[1..] {
        let (st, v) = e.req("GET", "/v1/operator/ui/pages", None, Some(t), None).await;
        assert_eq!(st, 200, "{v}");
    }
    // the session ends itself; the own token or another's session cannot end it this way
    let (st, v) = e.req("DELETE", "/v1/operator/session", None, Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, v) = e.req("DELETE", "/v1/operator/session", None, Some(&carol_token), None).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    let (st, v) = e.req("DELETE", "/v1/operator/session", None, Some(&opened[5]), None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(&opened[5]), None).await;
    assert_eq!((st, err(&v)), (401, "auth.revoked_token"), "{v}");
    assert!(e.audit(e.ops.tenant).await.iter().any(|(_, action, _, _)| action == "operator.session_ended"));

    // accounts that are no person holding base:operator: a module's carrier and an agent of the
    // operator tenant (module code acts as them), a person without the profile
    let carrier: Option<Uuid> = {
        let c = e.store.client().await.unwrap();
        c.query_opt("SELECT account FROM module_carrier WHERE tenant_id=$1 LIMIT 1", &[&e.ops.tenant]).await.unwrap().map(|r| r.get(0))
    };
    let mut o = Order::new();
    o.create("bot", None, json!({"base:AgentAccount": {"login": "bot"}}));
    let bot = e.client(&e.ops.token).order(&o).await.unwrap().created["bot"];
    let mut accounts = vec![bot];
    accounts.extend(carrier);
    for acc in accounts {
        let t = e.store.test_token_unguarded(e.ops.tenant, acc, Some(1)).await.unwrap().token;
        let (st, v) = e.req("GET", "/v1/operator/tenants", None, Some(&t), None).await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
        let (st, v) = e.req("POST", "/v1/operator/session", None, Some(&t), None).await;
        assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    }
}

/// An operator session opens no tenant route, so it is no way in that keeps the last
/// administrator: revoking the only other token is refused as before.
#[tokio::test]
async fn an_operator_session_is_no_way_in_for_the_last_administrator() {
    let e = env("op_lastadmin").await;
    let (st, v) = e.req("POST", "/v1/operator/session", None, Some(&e.ops.token), None).await;
    assert_eq!(st, 200, "{v}");
    let start = e.store.authenticate(&e.ops.token).await.unwrap().token;
    let (st, v) = e.req("DELETE", &format!("/v1/tokens/{start}"), None, Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (409, "tenant.last_admin"), "{v}");
}

/// A tenant whose creation fails half-way is removed again: the name, and the one operator
/// tenant, stay free for the next attempt.
#[tokio::test]
async fn a_failed_tenant_creation_leaves_nothing_behind() {
    let s = store(&db_named("op_undo")).await;
    // the assignment of base:operator fails (after the tenant row and its first orders were written)
    let c = s.client().await.unwrap();
    c.batch_execute(
        "CREATE FUNCTION test_refuse_operator() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.profile = 'base:operator' THEN RAISE EXCEPTION 'refused by the test'; END IF; RETURN NEW; END $$; \
         CREATE TRIGGER test_refuse_operator BEFORE INSERT ON room_grant FOR EACH ROW EXECUTE FUNCTION test_refuse_operator();",
    )
    .await
    .unwrap();
    assert!(s.init_operator_tenant("ops", "alice", None).await.is_err());
    assert!(s.tenant_by_name("ops").await.is_err());
    assert_eq!(s.operator_tenant().await.unwrap(), None);
    c.batch_execute("DROP TRIGGER test_refuse_operator ON room_grant; DROP FUNCTION test_refuse_operator();").await.unwrap();
    drop(c);
    let ops = s.init_operator_tenant("ops", "alice", None).await.unwrap();
    assert!(s.is_operator(ops.tenant, ops.admin_account).await.unwrap());
    // a claim whose hash another call took meanwhile: the tenant goes again
    let taken = hash_token("clm_taken");
    {
        let c = s.client().await.unwrap();
        c.execute(
            "INSERT INTO token_hash (hash, tenant_id, kind, object_id, account) VALUES ($3,$1,'invitation',gen_random_uuid(),$2)",
            &[&ops.tenant, &ops.admin_account, &taken],
        )
        .await
        .unwrap();
    }
    let caller = i3cm_store::operator::OperatorCaller::Host;
    let e = s.operator_create_tenant(&caller, "acme", "boss", &taken, None).await.unwrap_err();
    assert_eq!(e.error_id, "claim.bad_hash");
    assert!(s.tenant_by_name("acme").await.is_err());
}

/// An instance from before the operator tenant: the normal start brings its tables up to date,
/// its tenants and tokens go on as they were, and the operator tenant is created afterwards.
#[tokio::test]
async fn an_existing_instance_gets_its_operator_tenant_after_the_upgrade() {
    let url = db_named("op_upgrade");
    let old = store(&url).await;
    let t = old.init_tenant("old", "admin").await.unwrap();
    let inv = old.create_invitation_unchecked(t.tenant, t.admin_account, None).await.unwrap();
    let token_id = old.authenticate(&t.token).await.unwrap().token;
    // the database as an earlier version left it: tokens and invitations in tables of their own
    // (without the columns of later versions), no operator tenant
    {
        let c = old.client().await.unwrap();
        c.batch_execute(
            "DROP INDEX tenant_one_operator; ALTER TABLE tenant DROP COLUMN operator; DELETE FROM schema_state;
             CREATE TABLE token (hash text PRIMARY KEY, tenant_id uuid NOT NULL, account uuid NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), id uuid NOT NULL DEFAULT gen_random_uuid(),
               label text, expires_at timestamptz, revoked_at timestamptz, last_used timestamptz, kind text NOT NULL DEFAULT 'bearer');
             CREATE TABLE invitation (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), tenant_id uuid NOT NULL, account uuid NOT NULL, hash text UNIQUE NOT NULL, created_by uuid NOT NULL,
               created_at timestamptz NOT NULL DEFAULT now(), expires_at timestamptz NOT NULL, used_at timestamptz, revoked_at timestamptz, device uuid, device_expires_at timestamptz);
             INSERT INTO token (hash, tenant_id, account, created_at, id, label, expires_at, kind)
               SELECT h.hash, h.tenant_id, h.account, o.created_at, h.object_id, x.\"label\", x.\"expiresAt\", x.\"kind\" FROM token_hash h
               JOIN t_base_token x ON x.tenant_id=h.tenant_id AND x.object_id=h.object_id AND x.valid_to IS NULL JOIN object o ON o.tenant_id=h.tenant_id AND o.id=h.object_id;
             INSERT INTO invitation (id, tenant_id, account, hash, created_by, created_at, expires_at)
               SELECT h.object_id, h.tenant_id, h.account, h.hash, x.\"createdBy\"::uuid, o.created_at, x.\"expiresAt\" FROM token_hash h
               JOIN t_base_invitation x ON x.tenant_id=h.tenant_id AND x.object_id=h.object_id AND x.valid_to IS NULL JOIN object o ON o.tenant_id=h.tenant_id AND o.id=h.object_id;
             CREATE TEMP TABLE gone AS SELECT object_id AS id FROM token_hash;
             DELETE FROM token_hash; DELETE FROM token_use; DELETE FROM t_base_token; DELETE FROM t_base_invitation;
             DELETE FROM object_type WHERE object_id IN (SELECT id FROM gone); DELETE FROM object_state WHERE object_id IN (SELECT id FROM gone);
             DELETE FROM object_room WHERE object_id IN (SELECT id FROM gone); DELETE FROM object_change WHERE object_id IN (SELECT id FROM gone);
             DELETE FROM object WHERE id IN (SELECT id FROM gone);",
        )
        .await
        .unwrap();
        assert!(old.authenticate(&t.token).await.is_err());
    }
    drop(old);
    // the start of the new version: the rows became objects with their ids, the hashes moved to
    // token_hash and into the objects, the former tables are renamed
    let s = store(&url).await;
    assert_eq!(s.operator_tenant().await.unwrap(), None);
    let a = s.authenticate(&t.token).await.unwrap();
    assert!(!a.from_session && a.kind == "bearer");
    assert_eq!(a.token, token_id);
    {
        let c = s.client().await.unwrap();
        let left: bool = c
            .query_one("SELECT to_regclass('token') IS NULL AND to_regclass('invitation') IS NULL AND to_regclass('token_moved') IS NOT NULL AND to_regclass('invitation_moved') IS NOT NULL", &[])
            .await
            .unwrap()
            .get(0);
        assert!(left, "the former tables are renamed");
        // the objects carry the hashes, and token_hash equals a rebuild from them
        let carried: i64 = c.query_one("SELECT count(*) FROM token_hash h JOIN t_base_token x ON x.tenant_id=h.tenant_id AND x.object_id=h.object_id AND x.valid_to IS NULL AND x.\"hash\"=h.hash", &[]).await.unwrap().get(0);
        assert!(carried >= 1);
        let objects: i64 = c.query_one("SELECT count(*) FROM token_hash h JOIN object_type t ON t.tenant_id=h.tenant_id AND t.object_id=h.object_id AND t.valid_to IS NULL", &[]).await.unwrap().get(0);
        assert_eq!(objects, 2);
    }
    let redeemed = s.redeem_invitation(&inv.secret, Some("laptop")).await.unwrap();
    assert_eq!(redeemed.account, t.admin_account);
    assert!(!s.ctx(t.tenant, t.admin_account).await.unwrap().operator);
    let (addr, _t) = serve(s.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    // the existing tenant's administrator is no operator
    let r = reqwest::Client::new().get(format!("http://{addr}/v1/operator/tenants")).bearer_auth(&t.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
    // the operator creates the operator tenant, once
    let ops = s.init_operator_tenant("ops", "alice", None).await.unwrap();
    assert_eq!(s.operator_tenant().await.unwrap(), Some((ops.tenant, "ops".into())));
    assert_eq!(s.init_operator_tenant("ops-again", "x", None).await.unwrap_err().error_id, "operator.exists");
    let r = reqwest::Client::new().get(format!("http://{addr}/v1/operator/tenants")).bearer_auth(&ops.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let list: Value = r.json().await.unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}");
}

/// `GET /v1/version` names what the kernel offers.
#[tokio::test]
async fn version_names_the_features() {
    let s = store(&db_named("op_version")).await;
    let (addr, _t) = serve(s, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let v: Value = reqwest::get(format!("http://{addr}/v1/version")).await.unwrap().json().await.unwrap();
    let f: Vec<&str> = v["features"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    for want in [
        "install-dry-run",
        "link-replace",
        "seat-adopt",
        "room-protect",
        "folder-supertype",
        "query-room",
        "weak-references",
        "get-with",
        "host-room-protection",
        "object-protected-by",
        "solo-http",
        "cli-out",
        "operator-tenant",
        "ui-pages",
        "audit-token",
        "cli-audit",
        "cli-json",
        "db-url-file",
        "events",
        "host-trust-audit",
        "keys-by-prefix",
        "keys-reload",
        "list-search",
        "blockers",
        "clone",
        "pane-typed",
        "assignment-move",
    ] {
        assert!(f.contains(&want), "{v}");
    }
    assert!(v["version"].is_string() && v["revision"].is_string());
}

/// `--out` of `init-tenant`, `create-token` and `invite`: the secret goes to a new file with mode
/// 0600 and nowhere else; an existing file stays and the command fails.
#[tokio::test]
async fn out_writes_the_secret_to_a_private_file_only() {
    let url = db_named("op_cli");
    let s = store(&url).await;
    let dir = std::env::temp_dir().join(format!("i3cm-op-cli-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_i3cm-server"))
            .args(args)
            .env("I3CM_DATABASE_URL", &url)
            .env("I3CM_CATALOG", i3cm_server::test_catalog())
            .env("I3CM_PUBLIC_URL", "https://example.org")
            .env_remove("I3CM_ALLOW_DEVELOPMENT")
            .output()
            .unwrap()
    };
    let mode = |p: &PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let f = dir.join("admin.token");
    let out = run(&["init-tenant", "cli-ops", "--operator", "--admin", "root", "--out", f.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let token = std::fs::read_to_string(&f).unwrap().trim().to_string();
    assert!(token.starts_with("bt_"), "{token}");
    assert_eq!(mode(&f), 0o600);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(!stdout.contains(&token) && !String::from_utf8_lossy(&out.stderr).contains(&token), "{out:?}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    assert!(v.get("token").is_none() && v["tokenFile"].is_string() && v["operator"] == json!(true), "{v}");
    let a = s.authenticate(&token).await.unwrap();
    assert!(s.is_operator(a.tenant, a.account).await.unwrap());
    // an existing file stays as it is; nothing is created
    let out = run(&["init-tenant", "cli-two", "--out", f.to_str().unwrap()]);
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(&f).unwrap().trim(), token);
    assert!(s.tenant_by_name("cli-two").await.is_err());
    // a second operator tenant from the command line
    let out = run(&["init-tenant", "cli-ops2", "--operator"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("operator.exists"), "{out:?}");
    // create-token and invite
    let f2 = dir.join("second.token");
    let out = run(&["create-token", "cli-ops", "root", "--out", f2.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let t2 = std::fs::read_to_string(&f2).unwrap().trim().to_string();
    assert!(t2.starts_with("bt_") && mode(&f2) == 0o600);
    assert!(!String::from_utf8_lossy(&out.stdout).contains(&t2) && !String::from_utf8_lossy(&out.stderr).contains(&t2), "{out:?}");
    assert!(s.authenticate(&t2).await.is_ok());
    let out = run(&["create-token", "cli-ops", "root", "--out", f2.to_str().unwrap()]);
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&f2).unwrap().trim(), t2);
    let f3 = dir.join("invite.link");
    let out = run(&["invite", "cli-ops", "root", "--out", f3.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let link = std::fs::read_to_string(&f3).unwrap().trim().to_string();
    let secret = link.split_once("#invite=").unwrap().1.to_string();
    assert!(link.starts_with("https://example.org/#invite=inv_") && mode(&f3) == 0o600, "{link}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains(&secret) && !String::from_utf8_lossy(&out.stderr).contains(&secret), "{out:?}");
    let out = run(&["invite", "cli-ops", "root", "--out", f3.to_str().unwrap()]);
    assert!(!out.status.success());
    // nothing else was left in the directory (no temporary files of the failed commands)
    let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    names.sort();
    assert_eq!(names, ["admin.token", "invite.link", "second.token"]);
    // a new claim from the command line for a tenant nobody claimed
    let made = s
        .operator_create_tenant(&i3cm_store::operator::OperatorCaller::Host, "claimed-late", "boss", &hash_token("clm_first"), None)
        .await
        .unwrap();
    let out = run(&["new-claim", "claimed-late", &hash_token("clm_second")]);
    assert!(out.status.success(), "{out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["id"].as_str(), Some(made.id.to_string().as_str()), "{v}");
    assert!(v["claimExpiresAt"].is_string());
}

/// The command line: an audit line per command (never the secret), `--label`, `--json`, fixed
/// exit codes, a repeated `init-tenant` that changes nothing, and the database URL from a file.
#[tokio::test]
async fn cli_audits_labels_json_exit_codes_and_url_file() {
    let url = db_named("op_cli_o");
    let s = store(&url).await;
    let dir = std::env::temp_dir().join(format!("i3cm-op-cli-o-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let url_file = dir.join("db.url");
    std::fs::write(&url_file, format!("\n{url}\n")).unwrap();
    // `how`: the URL in the environment, in a file, in both, or nowhere
    let run_with = |how: &str, args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_i3cm-server"));
        c.args(args)
            .env("I3CM_CATALOG", i3cm_server::test_catalog())
            .env("I3CM_PUBLIC_URL", "https://example.org")
            .env("USER", "ops-test")
            .env_remove("I3CM_ALLOW_DEVELOPMENT")
            .env_remove("I3CM_DATABASE_URL")
            .env_remove("I3CM_DATABASE_URL_FILE");
        match how {
            "env" => {
                c.env("I3CM_DATABASE_URL", &url);
            }
            "file" => {
                c.env("I3CM_DATABASE_URL_FILE", &url_file);
            }
            "both" => {
                c.env("I3CM_DATABASE_URL", &url).env("I3CM_DATABASE_URL_FILE", &url_file);
            }
            _ => {}
        }
        c.output().unwrap()
    };
    let run = |args: &[&str]| run_with("env", args);
    let code = |o: &std::process::Output| o.status.code().unwrap_or(-1);
    let json_of = |o: &std::process::Output| serde_json::from_slice::<Value>(&o.stdout).unwrap_or_else(|_| panic!("{o:?}"));
    let audit = |tenant: Uuid| {
        let s = s.clone();
        async move {
            let c = s.client().await.unwrap();
            c.query(
                "SELECT a.action, a.target, t.tool, a.identity FROM txn_audit a JOIN txn t ON t.tenant_id=a.tenant_id AND t.id=a.txn WHERE a.tenant_id=$1 AND a.function='cli' ORDER BY a.txn, a.seq",
                &[&tenant],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get::<_, String>(0), r.get::<_, Option<String>>(1).unwrap_or_default(), r.get::<_, Option<String>>(2).unwrap_or_default(), r.get::<_, Uuid>(3)))
            .collect::<Vec<_>>()
        }
    };

    // init-tenant with a label, the URL from a file: the token's id in the answer, the label on
    // the token, an audit line with id and label but not the token
    let f = dir.join("start.token");
    let out = run_with(
        "file",
        &["init-tenant", "cli-o", "--operator", "--admin", "root", "--label", "start of h1", "--out", f.to_str().unwrap(), "--json"],
    );
    assert_eq!(code(&out), 0, "{out:?}");
    let v = json_of(&out);
    let token = std::fs::read_to_string(&f).unwrap().trim().to_string();
    let a = s.authenticate(&token).await.unwrap();
    assert_eq!(v["token_id"], json!(a.token), "{v}");
    let tokens = s.ctx(a.tenant, a.account).await.unwrap();
    let list = s.tokens(&tokens, None).await.unwrap();
    assert!(list.iter().any(|t| t.id == a.token && t.label.as_deref() == Some("start of h1")), "{list:?}");
    let lines = audit(a.tenant).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].0, "cli.init_tenant");
    assert!(lines[0].1.contains(&a.token.to_string()) && lines[0].1.contains("start of h1") && !lines[0].1.contains(&token), "{lines:?}");
    assert_eq!((lines[0].2.as_str(), lines[0].3), ("cli:ops-test", Uuid::nil()));

    // again: nothing changes, exit code 3, the error as JSON with --json
    let out = run(&["init-tenant", "cli-o", "--operator", "--json"]);
    assert_eq!(code(&out), 3, "{out:?}");
    let v = json_of(&out);
    assert_eq!(v["error"]["exitCode"].as_i64(), Some(3), "{v}");
    assert!(["operator.exists", "tenant.exists"].contains(&v["error"]["errorId"].as_str().unwrap_or("")), "{v}");
    let out = run(&["init-tenant", "cli-o"]);
    assert_eq!(code(&out), 3, "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("tenant.exists"), "{out:?}");
    assert_eq!(audit(a.tenant).await.len(), 1);

    // create-token: --json without --out holds the token; the line names id and label
    let out = run(&["create-token", "cli-o", "root", "--label", "robot", "--json"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let v = json_of(&out);
    let t2 = v["token"].as_str().unwrap().to_string();
    assert_eq!(v["label"], "robot");
    assert_eq!(v["id"], json!(s.authenticate(&t2).await.unwrap().token));
    let lines = audit(a.tenant).await;
    assert_eq!(lines[1].0, "cli.create_token");
    assert_eq!(lines[1].1, format!("root {} robot", v["id"].as_str().unwrap()));
    // plain output: the token alone on stdout, its id on stderr
    let out = run(&["create-token", "cli-o", "root"]);
    assert_eq!(code(&out), 0, "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).trim().starts_with("bt_") && String::from_utf8_lossy(&out.stderr).contains("id: "),
        "{out:?}"
    );
    // invite: --json holds the link, the line names the invitation
    let out = run(&["invite", "cli-o", "root", "--json"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let v = json_of(&out);
    assert!(v["link"].as_str().unwrap().starts_with("https://example.org/#invite=inv_"), "{v}");
    let lines = audit(a.tenant).await;
    assert_eq!((lines.len(), lines[3].0.as_str(), lines[3].1.clone()), (4, "cli.invite", format!("root {}", v["id"].as_str().unwrap())));

    // exit codes: not found, bad input, database
    let out = run(&["create-token", "nobody", "root", "--json"]);
    assert_eq!(code(&out), 4, "{out:?}");
    assert_eq!(json_of(&out)["error"]["errorId"], "tenant.not_found");
    assert_eq!(code(&run(&["create-token", "cli-o", "ghost"])), 4);
    let out = run(&["create-token", "cli-o", "root", "--label", "tab\there"]);
    assert_eq!(code(&out), 2, "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("token.bad_label"), "{out:?}");
    assert_eq!(code(&run(&["create-token", "cli-o", "root", "--ttl", "999"])), 2);
    assert_eq!(code(&run(&["create-token", "cli-o"])), 2, "usage (clap)");
    let out = run(&["create-token", "cli-o", "--json"]);
    assert_eq!((code(&out), json_of(&out)["error"]["errorId"].as_str()), (2, Some("usage")), "{out:?}");
    let out = run_with("both", &["create-token", "cli-o", "root", "--json"]);
    assert_eq!(code(&out), 5, "{out:?}");
    assert_eq!(json_of(&out)["error"]["errorId"], "database.not_configured");
    assert_eq!(code(&run_with("none", &["create-token", "cli-o", "root"])), 5);
    let missing = dir.join("missing.url");
    let out = Command::new(env!("CARGO_BIN_EXE_i3cm-server"))
        .args(["create-token", "cli-o", "root"])
        .env("I3CM_CATALOG", i3cm_server::test_catalog())
        .env_remove("I3CM_DATABASE_URL")
        .env("I3CM_DATABASE_URL_FILE", &missing)
        .output()
        .unwrap();
    assert_eq!(code(&out), 5, "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains(&url), "the URL is never shown");
    let out = Command::new(env!("CARGO_BIN_EXE_i3cm-server"))
        .args(["create-token", "cli-o", "root"])
        .env("I3CM_CATALOG", i3cm_server::test_catalog())
        .env("I3CM_DATABASE_URL", "postgres://nobody:secret@127.0.0.1:1/none")
        .env_remove("I3CM_DATABASE_URL_FILE")
        .output()
        .unwrap();
    assert_eq!(code(&out), 5, "{out:?}");
    // a development tenant on an instance that does not allow them: refused
    assert_eq!(code(&run(&["init-tenant", "cli-dev", "--development"])), 6);
    assert!(s.tenant_by_name("cli-dev").await.is_err());
}

/// An existing tenant switched to development mode through the operator route: only where the
/// instance allows development tenants, only with its name as confirmation, never the operator
/// tenant, and never back; audited in both tenants and shown in the tenant's info.
#[tokio::test]
async fn the_operator_switches_a_tenant_to_development_for_good() {
    let e = env("op_devswitch").await;
    let acme = e.store.init_tenant("acme", "bob").await.unwrap();
    let path = format!("/v1/operator/tenants/{}/development", acme.tenant);
    let on = |confirm: Option<&str>| json!({"development": true, "confirm": confirm});
    // the instance does not allow development tenants: refused, nothing changed
    e.store.set_development_allowed(false);
    let (st, v) = e.req("PUT", &path, Some(on(Some("acme"))), Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (409, "tenant.development_not_allowed"), "{v}");
    assert!(v["hint"].as_str().unwrap_or("").contains("I3CM_ALLOW_DEVELOPMENT"), "{v}");
    assert!(!e.store.tenant_is_development(acme.tenant).await.unwrap());
    e.store.set_development_allowed(true);
    // without the profile: refused
    let (st, v) = e.req("PUT", &path, Some(on(Some("acme"))), Some(&acme.token), None).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "{v}");
    // without confirmation, with another name: refused
    for c in [None, Some("other")] {
        let (st, v) = e.req("PUT", &path, Some(on(c)), Some(&e.ops.token), None).await;
        assert_eq!((st, err(&v)), (400, "tenant.development_not_confirmed"), "{v}");
    }
    assert!(!e.store.tenant_is_development(acme.tenant).await.unwrap());
    // the tenant's info before: an ordinary tenant
    let (_, me) = e.req("GET", "/v1/me", None, Some(&acme.token), None).await;
    assert_eq!((me["_tenant"]["development"].as_bool(), me["_tenant"]["developmentSince"].is_null()), (Some(false), true), "{me}");
    // switched
    let (st, v) = e.req("PUT", &path, Some(on(Some("acme"))), Some(&e.ops.token), None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(
        (v["id"].as_str(), v["name"].as_str(), v["development"].as_bool(), v["unchanged"].as_bool()),
        (Some(acme.tenant.to_string().as_str()), Some("acme"), Some(true), Some(false)),
        "{v}"
    );
    let since: chrono::DateTime<chrono::Utc> = v["developmentSince"].as_str().unwrap().parse().unwrap();
    assert!(e.store.tenant_is_development(acme.tenant).await.unwrap());
    // shown in the tenant's info: /v1/me and the operator's list
    let (_, me) = e.req("GET", "/v1/me", None, Some(&acme.token), None).await;
    assert_eq!(me["_tenant"]["development"].as_bool(), Some(true), "{me}");
    assert_eq!(
        me["_tenant"]["developmentSince"].as_str().map(|s| s.parse::<chrono::DateTime<chrono::Utc>>().unwrap()),
        Some(since),
        "{me}"
    );
    let (_, list) = e.req("GET", "/v1/operator/tenants", None, Some(&e.ops.token), None).await;
    let row = |n: &str| list.as_array().unwrap().iter().find(|t| t["name"] == n).cloned().unwrap_or_else(|| panic!("{list}"));
    assert_eq!((row("acme")["development"].as_bool(), row("acme")["developmentSince"].is_string()), (Some(true), true), "{list}");
    assert_eq!((row("ops")["development"].as_bool(), row("ops").get("developmentSince").is_none()), (Some(false), true), "{list}");
    // never back: false in the body, DELETE; refused even where development is allowed
    let (st, v) = e.req("PUT", &path, Some(json!({"development": false, "confirm": "acme"})), Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (409, "tenant.development_one_way"), "{v}");
    assert!(v["hint"].as_str().unwrap_or("").contains("create a new one"), "{v}");
    let (st, v) = e.req("DELETE", &path, None, Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (409, "tenant.development_one_way"), "{v}");
    let (st, v) = e.req("DELETE", &path, None, Some(&acme.token), None).await;
    assert_eq!((st, err(&v)), (404, "rights.denied"), "the caller is checked first: {v}");
    assert!(e.store.tenant_is_development(acme.tenant).await.unwrap());
    // again: unchanged, the first time kept, no confirmation needed
    let (st, v) = e.req("PUT", &path, Some(on(None)), Some(&e.ops.token), None).await;
    assert_eq!((st, v["unchanged"].as_bool()), (200, Some(true)), "{v}");
    assert_eq!(v["developmentSince"].as_str().unwrap().parse::<chrono::DateTime<chrono::Utc>>().unwrap(), since, "{v}");
    // a tenant created as a development tenant: unchanged, since its creation
    let dev = e.store.init_tenant_with("born-dev", "carl", true).await.unwrap();
    let (st, v) = e.req("PUT", &format!("/v1/operator/tenants/{}/development", dev.tenant), Some(on(None)), Some(&e.ops.token), None).await;
    assert_eq!((st, v["unchanged"].as_bool(), v["developmentSince"].is_string()), (200, Some(true), true), "{v}");
    // the operator tenant, an unknown tenant, a bad body
    let (st, v) =
        e.req("PUT", &format!("/v1/operator/tenants/{}/development", e.ops.tenant), Some(on(Some("ops"))), Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (409, "tenant.development_operator"), "{v}");
    for id in [Uuid::new_v4().to_string(), "nope".to_string()] {
        let (st, v) = e.req("PUT", &format!("/v1/operator/tenants/{id}/development"), Some(on(Some("x"))), Some(&e.ops.token), None).await;
        assert_eq!((st, err(&v)), (404, "tenant.not_found"), "{v}");
    }
    let (st, v) = e.req("PUT", &path, Some(json!({"confirm": "acme"})), Some(&e.ops.token), None).await;
    assert_eq!((st, err(&v)), (400, "operator.bad_request"), "{v}");
    // the audit: in the tenant with the operator as actor, in the operator tenant with alice
    let target = format!("{} acme", acme.tenant);
    let lines = e.audit(acme.tenant).await;
    let switched: Vec<_> = lines.iter().filter(|(_, a, _, _)| a == "tenant.development_on").collect();
    assert_eq!(switched.len(), 2, "the switch and the unchanged repeat: {lines:?}");
    assert_eq!((switched[0].2.as_deref(), switched[0].3.as_deref()), (Some(target.as_str()), Some("operator:alice")), "{lines:?}");
    assert_eq!(
        (switched[1].2.clone(), switched[1].3.as_deref()),
        (Some(format!("{target} unchanged")), Some("operator:alice")),
        "{lines:?}"
    );
    let alice = e.ops.admin_account;
    let ops = e.audit(e.ops.tenant).await;
    assert!(
        ops.iter().any(|(who, a, t, _)| *who == alice && a == "tenant.development_on" && t.as_deref() == Some(target.as_str())),
        "{ops:?}"
    );
    assert!(
        ops.iter().any(|(who, a, t, _)| *who == alice
            && a == "tenant.development_on"
            && t.as_deref() == Some(format!("{target} unchanged").as_str())),
        "{ops:?}"
    );
}

/// `set-development` on the command line: the instance's switch, the confirmation, `--off`
/// refused, exit codes, an audit line per call.
#[tokio::test]
async fn set_development_on_the_command_line() {
    let url = db_named("op_cli_devswitch");
    let s = store(&url).await;
    let plain = s.init_tenant("cli-plain", "root").await.unwrap();
    let run = |allow: bool, args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_i3cm-server"));
        c.args(args)
            .env("I3CM_CATALOG", i3cm_server::test_catalog())
            .env("USER", "ops-test")
            .env("I3CM_DATABASE_URL", &url)
            .env_remove("I3CM_DATABASE_URL_FILE")
            .env_remove("I3CM_ALLOW_UNSIGNED_PACKAGES");
        if allow {
            c.env("I3CM_ALLOW_DEVELOPMENT", "true");
        } else {
            c.env_remove("I3CM_ALLOW_DEVELOPMENT");
        }
        c.output().unwrap()
    };
    let code = |o: &std::process::Output| o.status.code().unwrap_or(-1);
    let json_of = |o: &std::process::Output| serde_json::from_slice::<Value>(&o.stdout).unwrap_or_else(|_| panic!("{o:?}"));
    let stderr = |o: &std::process::Output| String::from_utf8_lossy(&o.stderr).to_string();
    // not allowed on the instance: exit 6, nothing changed
    let out = run(false, &["set-development", "cli-plain", "--confirm", "cli-plain", "--json"]);
    assert_eq!((code(&out), json_of(&out)["error"]["errorId"].as_str()), (6, Some("tenant.development_not_allowed")), "{out:?}");
    assert!(!s.tenant_is_development(plain.tenant).await.unwrap());
    // without confirmation: exit 2, the hint names --confirm
    let out = run(true, &["set-development", "cli-plain"]);
    assert_eq!(code(&out), 2, "{out:?}");
    assert!(stderr(&out).contains("tenant.development_not_confirmed"), "{out:?}");
    assert!(!s.tenant_is_development(plain.tenant).await.unwrap());
    // unknown tenant: exit 4
    assert_eq!(code(&run(true, &["set-development", "nobody", "--confirm", "nobody"])), 4);
    // switched
    let out = run(true, &["set-development", "cli-plain", "--confirm", "cli-plain"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let v = json_of(&out);
    assert_eq!(
        (v["development"].as_bool(), v["unchanged"].as_bool(), v["developmentSince"].is_string()),
        (Some(true), Some(false), true),
        "{v}"
    );
    assert!(s.tenant_is_development(plain.tenant).await.unwrap());
    // never back: --off is refused, with or without the instance's switch
    for allow in [true, false] {
        let out = run(allow, &["set-development", "cli-plain", "--off", "--json"]);
        assert_eq!((code(&out), json_of(&out)["error"]["errorId"].as_str()), (6, Some("tenant.development_one_way")), "{out:?}");
    }
    assert!(s.tenant_is_development(plain.tenant).await.unwrap());
    // again: unchanged, exit 0
    let out = run(true, &["set-development", "cli-plain"]);
    assert_eq!((code(&out), json_of(&out)["unchanged"].as_bool()), (0, Some(true)), "{out:?}");
    assert!(stderr(&out).contains("unchanged"), "{out:?}");
    // the audit: one line per call that reached the tenant, by the host's user
    let c = s.client().await.unwrap();
    let lines: Vec<(String, String, String)> = c
        .query(
            "SELECT a.action, a.target, t.tool FROM txn_audit a JOIN txn t ON t.tenant_id=a.tenant_id AND t.id=a.txn WHERE a.tenant_id=$1 AND a.function='cli' ORDER BY a.txn, a.seq",
            &[&plain.tenant],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get::<_, Option<String>>(1).unwrap_or_default(), r.get::<_, Option<String>>(2).unwrap_or_default()))
        .collect();
    let target = format!("{} cli-plain", plain.tenant);
    let tool = "cli:ops-test".to_string();
    assert_eq!(
        lines,
        vec![
            ("tenant.development_on".to_string(), target.clone(), tool.clone()),
            ("tenant.development_on".to_string(), format!("{target} unchanged"), tool)
        ]
    );
}

/// Remove the settings object of `tenant` as a database of an earlier version had none.
async fn drop_settings_object(c: &tokio_postgres::Client, tenant: Uuid) {
    c.batch_execute(&format!(
        "CREATE TEMP TABLE IF NOT EXISTS gone_settings (id uuid); DELETE FROM gone_settings;
         INSERT INTO gone_settings SELECT object_id FROM t_base_tenantsettings WHERE tenant_id='{tenant}';
         DELETE FROM t_base_tenantsettings WHERE tenant_id='{tenant}';
         DELETE FROM object_type WHERE object_id IN (SELECT id FROM gone_settings); DELETE FROM object_state WHERE object_id IN (SELECT id FROM gone_settings);
         DELETE FROM object_room WHERE object_id IN (SELECT id FROM gone_settings); DELETE FROM object_change WHERE object_id IN (SELECT id FROM gone_settings);
         DELETE FROM object WHERE id IN (SELECT id FROM gone_settings);"
    ))
    .await
    .unwrap();
}

/// A database of an earlier version: generators, their templates, runs and notices in tables of
/// their own, the settings of the tenant in its columns. The start of the new version moves them
/// into objects with their ids (the latest run, the notice and the template's content kept), keeps
/// what cannot be moved, renames the former tables and gives the tenant its settings object.
#[tokio::test]
async fn generators_and_settings_of_an_earlier_version_become_objects() {
    let url = db_named("g2_upgrade");
    let old = store(&url).await;
    let t = old.init_tenant("old", "admin").await.unwrap();
    let (gid, tid, orphan, doc) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (kept_tid, gone_doc) = (Uuid::new_v4(), Uuid::new_v4());
    let root: Uuid;
    {
        let c = old.client().await.unwrap();
        root = c.query_one("SELECT root_room FROM tenant WHERE id=$1", &[&t.tenant]).await.unwrap().get(0);
        drop_settings_object(&c, t.tenant).await;
        c.execute("UPDATE tenant SET time_zone='Europe/Berlin' WHERE id=$1", &[&t.tenant]).await.unwrap();
        c.batch_execute(
            "DELETE FROM schema_state;
             CREATE TABLE generator (tenant_id uuid NOT NULL, id uuid NOT NULL, origin text NOT NULL, module text, name text, identity uuid NOT NULL, owner uuid, rrule text NOT NULL, target jsonb NOT NULL,
               rules jsonb NOT NULL DEFAULT '{}', state text NOT NULL DEFAULT 'active', failures int NOT NULL DEFAULT 0, runs bigint NOT NULL DEFAULT 0, since timestamptz NOT NULL DEFAULT now(),
               created_at timestamptz NOT NULL DEFAULT now(), updated_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, id));
             CREATE TABLE generator_template (tenant_id uuid NOT NULL, generator_id uuid NOT NULL, id uuid NOT NULL, ord int NOT NULL, data jsonb NOT NULL, PRIMARY KEY (tenant_id, generator_id, id));
             CREATE TABLE generator_run (tenant_id uuid NOT NULL, generator_id uuid NOT NULL, due timestamptz NOT NULL, done_at timestamptz, worker text, result text, error jsonb, created jsonb, PRIMARY KEY (tenant_id, generator_id, due));
             CREATE TABLE generator_notice (tenant_id uuid NOT NULL, generator_id uuid NOT NULL, error jsonb NOT NULL, count int NOT NULL, updated_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, generator_id));",
        )
        .await
        .unwrap();
        let ins = "INSERT INTO generator (tenant_id, id, origin, name, identity, owner, rrule, target, rules, failures, runs, since) VALUES ($1,$2,'user','closing',$3,$3,'FREQ=DAILY','{\"clone\": true, \"room\": null}','{\"title\": \"{month}\"}',1,2,'2026-01-01T00:00:00Z')";
        c.execute(ins, &[&t.tenant, &gid, &t.admin_account]).await.unwrap();
        // an id an object has already: kept, not moved
        c.execute(ins, &[&t.tenant, &root, &t.admin_account]).await.unwrap();
        c.execute(
            "INSERT INTO generator_run (tenant_id, generator_id, due, done_at, worker, result, created) VALUES ($1,$2,'2026-01-02T00:00:00Z','2026-01-02T00:00:01Z','one','ok','{\"t0\": \"x\"}'), \
             ($1,$2,'2026-01-01T00:00:00Z','2026-01-01T00:00:01Z','one','ok',NULL)",
            &[&t.tenant, &gid],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO generator_notice (tenant_id, generator_id, error, count) VALUES ($1,$2,'{\"error_id\": \"rights.denied\"}',1)",
            &[&t.tenant, &gid],
        )
        .await
        .unwrap();
        let data =
            json!({"types": {"base:Person": {"lastName": "{run}"}}, "content": {"from": doc.to_string(), "sha256": "00", "size": 1}});
        c.execute(
            "INSERT INTO generator_template (tenant_id, generator_id, id, ord, data) VALUES ($1,$2,$3,0,$4)",
            &[&t.tenant, &gid, &tid, &data],
        )
        .await
        .unwrap();
        // a template whose object is gone, but whose content is still the tenant's: kept for it
        c.execute("INSERT INTO tenant_blob (tenant_id, sha256, size, refs) VALUES ($1,'11',2,1)", &[&t.tenant]).await.unwrap();
        let data = json!({"types": {"base:Person": {"lastName": "kept"}}, "content": {"from": gone_doc.to_string(), "sha256": "11", "size": 2, "mediaType": "text/plain", "filename": "a.txt"}});
        c.execute(
            "INSERT INTO generator_template (tenant_id, generator_id, id, ord, data) VALUES ($1,$2,$3,1,$4)",
            &[&t.tenant, &gid, &kept_tid, &data],
        )
        .await
        .unwrap();
        // a template whose generator is not moved
        c.execute(
            "INSERT INTO generator_template (tenant_id, generator_id, id, ord, data) VALUES ($1,$2,$3,0,'{}')",
            &[&t.tenant, &Uuid::new_v4(), &orphan],
        )
        .await
        .unwrap();
    }
    drop(old);
    let s = store(&url).await;
    let c = s.client().await.unwrap();
    let renamed: bool = c
        .query_one(
            "SELECT to_regclass('generator') IS NULL AND to_regclass('generator_template') IS NULL AND to_regclass('generator_run') IS NULL AND to_regclass('generator_notice') IS NULL \
             AND to_regclass('generator_moved') IS NOT NULL AND to_regclass('generator_template_moved') IS NOT NULL AND to_regclass('generator_run_moved') IS NOT NULL AND to_regclass('generator_notice_moved') IS NOT NULL",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(renamed, "the former tables are renamed");
    // with all their rows: the run history of before stays there for one release
    for (tb, want) in [("generator_moved", 2), ("generator_template_moved", 3), ("generator_run_moved", 2), ("generator_notice_moved", 1)] {
        let n: i64 = c.query_one(&format!("SELECT count(*) FROM {tb} WHERE tenant_id=$1"), &[&t.tenant]).await.unwrap().get(0);
        assert_eq!(n, want, "{tb}");
    }
    // the templates of before no longer hold their blobs; the content kept for one does
    let refs: i64 = c.query_one("SELECT refs FROM tenant_blob WHERE tenant_id=$1 AND sha256='11'", &[&t.tenant]).await.unwrap().get(0);
    assert_eq!(refs, 1, "held by the content kept for the template");
    let unmoved: Vec<(String, String)> = c
        .query("SELECT kind, reason FROM generators_unmoved WHERE tenant_id=$1 ORDER BY kind", &[&t.tenant])
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert_eq!(
        unmoved,
        vec![
            ("generator".to_string(), "an object has its id".to_string()),
            ("template".to_string(), "its generator was not moved".to_string())
        ]
    );
    // the generator, its template and its run as objects with their ids, each with a commit number
    let seqs: i64 = c
        .query_one("SELECT count(*) FROM object o JOIN txn x ON x.tenant_id=o.tenant_id AND x.id=o.created_txn WHERE o.tenant_id=$1 AND o.id = ANY($2) AND x.seq IS NOT NULL", &[&t.tenant, &vec![gid, tid]])
        .await
        .unwrap()
        .get(0);
    assert_eq!(seqs, 2);
    let ctx = s.ctx(t.tenant, t.admin_account).await.unwrap();
    let g = s.generator(&ctx, gid).await.unwrap();
    assert_eq!(
        (g["name"].as_str(), g["failures"].as_i64(), g["rules"]["title"].as_str(), g["target"]["clone"].as_bool()),
        (Some("closing"), Some(1), Some("{month}"), Some(true)),
        "{g}"
    );
    assert_eq!(g["runs"].as_array().unwrap().len(), 1, "the latest run is kept: {g}");
    assert_eq!((g["runs"][0]["result"].as_str(), &g["runs"][0]["created"]), (Some("ok"), &json!({"t0": "x"})), "{g}");
    assert_eq!((g["notice"]["count"].as_i64(), g["notice"]["error"]["error_id"].as_str()), (Some(1), Some("rights.denied")), "{g}");
    assert_eq!(g["templates"][0]["id"], json!(tid), "{g}");
    assert_eq!(
        g["templates"][0]["template"]["content"],
        json!({"from": doc}),
        "the content is the object it was taken from (gone, its blob too): {g}"
    );
    // the object the other one took its content from is gone: the content it was given is kept
    // for it, by the kernel, and its runs take that
    assert_eq!(g["templates"][1]["id"], json!(kept_tid), "{g}");
    let kept = &g["templates"][1]["template"]["content"];
    assert_eq!(
        (kept["sha256"].as_str(), kept["size"].as_i64(), kept["mediaType"].as_str(), kept["filename"].as_str()),
        (Some("11"), Some(2), Some("text/plain"), Some("a.txt")),
        "{g}"
    );
    let kept_id = Uuid::parse_str(kept["from"].as_str().unwrap()).unwrap();
    assert_ne!(kept_id, gone_doc);
    let ty: String = c
        .query_one(
            "SELECT type_name FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND NOT implied",
            &[&t.tenant, &kept_id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(ty, "base:TemplateContent");
    let preview = s.generator_preview(&ctx, gid, 1).await.unwrap();
    assert_eq!(preview["run"], 3, "{preview}");
    // the settings of the tenant: an object from its columns, the columns derived from it
    let tz: Option<String> = c
        .query_one(
            "SELECT x.\"timeZone\" FROM t_base_tenantsettings x WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL",
            &[&t.tenant],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(tz.as_deref(), Some("Europe/Berlin"));
    assert_eq!(s.ctx(t.tenant, t.admin_account).await.unwrap().time_zone.as_deref(), Some("Europe/Berlin"));
}

/// Generators, their templates and the settings of the tenant are objects in the park room of
/// `base`: every change through the routes is a version with a commit number, an order cannot
/// write them (`base.managed`), the administrator reads the settings but not the generators, and
/// the columns the requests read follow the settings object, also after a start that finds them
/// changed behind its back.
#[tokio::test]
async fn generators_and_settings_are_objects_with_versions() {
    let url = db_named("g2_objects");
    let s = store(&url).await;
    let t = s.init_tenant("objs", "admin").await.unwrap();
    let (addr, _task) = serve(s.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let base = format!("http://{addr}");
    let http = reqwest::Client::new();
    let admin = Client::new(&base, &t.token);
    let send = |m: reqwest::Method, path: String, body: Option<Value>| {
        let mut r = http.request(m, format!("{base}{path}")).bearer_auth(&t.token);
        if let Some(b) = body {
            r = r.json(&b);
        }
        async move {
            let r = r.send().await.unwrap();
            let code = r.status().as_u16();
            (code, r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let (code, g) = send(
        reqwest::Method::POST,
        "/v1/generators".into(),
        Some(json!({"name": "daily", "rrule": "FREQ=DAILY", "target": {"clone": true}})),
    )
    .await;
    assert_eq!(code, 200, "{g}");
    let gid = Uuid::parse_str(g["id"].as_str().unwrap()).unwrap();
    let (code, tpl) =
        send(reqwest::Method::POST, format!("/v1/generators/{gid}/templates"), Some(json!({"types": {"base:Person": {"lastName": "x"}}})))
            .await;
    assert_eq!(code, 200, "{tpl}");
    let tid = Uuid::parse_str(tpl["id"].as_str().unwrap()).unwrap();
    let (code, v) = send(reqwest::Method::PATCH, format!("/v1/generators/{gid}"), Some(json!({"rrule": "FREQ=WEEKLY"}))).await;
    assert_eq!((code, v["rrule"].as_str()), (200, Some("FREQ=WEEKLY")), "{v}");
    let (code, v) = send(reqwest::Method::PUT, "/v1/tenant/time-zone".into(), Some(json!({"timeZone": "Europe/Berlin"}))).await;
    assert_eq!(code, 200, "{v}");
    let c = s.client().await.unwrap();
    // a run holds the generator: a change waits a moment, then answers that it is running
    {
        let mut hold = s.client().await.unwrap();
        let tx = hold.transaction().await.unwrap();
        tx.query_one("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&t.tenant, &gid]).await.unwrap();
        let (code, v) = send(reqwest::Method::PATCH, format!("/v1/generators/{gid}"), Some(json!({"name": "held"}))).await;
        assert_eq!((code, v["error_id"].as_str()), (409, Some("generator.running")), "{v}");
        tx.rollback().await.unwrap();
    }
    let versions = |tb: &'static str, id: Uuid| {
        let c = &c;
        async move {
            c.query(&format!("SELECT t.seq FROM {tb} x JOIN txn t ON t.tenant_id=x.tenant_id AND t.id=x.valid_from WHERE x.object_id=$1 ORDER BY x.valid_from"), &[&id])
                .await
                .unwrap()
                .iter()
                .map(|r| r.get::<_, Option<i64>>(0))
                .collect::<Vec<_>>()
        }
    };
    let gv = versions("t_base_generator", gid).await;
    assert_eq!(gv.len(), 2, "created and changed: {gv:?}");
    assert!(gv.iter().all(Option::is_some), "each version has a commit number: {gv:?}");
    // the volume of the run log: each run is one such version (plus its line in object_change
    // and its txn), 1440 a day for a schedule every minute
    let bytes: i64 = c
        .query_one(
            "SELECT (SELECT max(pg_column_size(x.*)) FROM t_base_generator x WHERE x.object_id=$1) + (SELECT max(pg_column_size(s.*)) FROM object_state s WHERE s.object_id=$1) \
             + (SELECT max(pg_column_size(oc.*)) FROM object_change oc WHERE oc.object_id=$1) + (SELECT max(pg_column_size(t.*)) FROM txn t JOIN t_base_generator x ON x.tenant_id=t.tenant_id AND t.id=x.valid_from WHERE x.object_id=$1)",
            &[&gid],
        )
        .await
        .unwrap()
        .get::<_, i32>(0) as i64;
    eprintln!("generator version: {bytes} bytes of rows (without indexes), {} KiB a day at one run a minute", bytes * 1440 / 1024);
    assert!(bytes < 2048, "{bytes}");
    let sid: Uuid = c
        .query_one("SELECT object_id FROM t_base_tenantsettings WHERE tenant_id=$1 AND valid_to IS NULL", &[&t.tenant])
        .await
        .unwrap()
        .get(0);
    let sv = versions("t_base_tenantsettings", sid).await;
    assert_eq!(sv.len(), 2, "made with the tenant, changed by the route: {sv:?}");
    assert!(sv.iter().all(Option::is_some), "{sv:?}");
    // orders cannot write them
    for (ty, attrs) in [
        (
            "base:Generator",
            json!({"origin": "user", "identity": t.admin_account.to_string(), "rrule": "FREQ=DAILY", "target": "{}", "state": "active", "since": "2026-01-01T00:00:00Z"}),
        ),
        ("base:GeneratorTemplate", json!({"generator": gid.to_string(), "ord": 1, "data": "{}"})),
        ("base:TenantSettings", json!({})),
    ] {
        let mut o = Order::new();
        o.create("x", None, json!({ ty: attrs }));
        assert_eq!(admin.order(&o).await.unwrap_err().error_id(), Some("base.managed"), "{ty}");
    }
    let mut o = Order::new();
    o.update(sid, json!({"base:TenantSettings": {"timeZone": "UTC"}}));
    assert_eq!(admin.order(&o).await.unwrap_err().error_id(), Some("base.managed"));
    // nor placed, removed, deleted or linked: the settings (which the administrator reads) are
    // refused as managed; the generator and its template, which nobody reads through orders, are
    // refused without saying whether they exist
    let room = admin.order(Order::new().create("r", None, json!({"base:Room": {"name": "elsewhere"}}))).await.unwrap().created["r"];
    let park: Uuid =
        c.query_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='base:park'", &[&t.tenant]).await.unwrap().get(0);
    for id in [sid, gid, tid] {
        let mut remove = Order::new();
        remove.ops.push(json!({"op": "remove", "id": id, "room": park}));
        for o in [
            Order::new().place(id, room).clone(),
            remove,
            Order::new().delete(id).clone(),
            Order::new().move_to(id, room).clone(),
            Order::new().link("base:Room.parent", id, room).clone(),
        ] {
            let e = admin.order(&o).await.unwrap_err();
            let want: &[&str] = if id == sid { &["base.managed"] } else { &["base.managed", "object.not_found", "rights.denied"] };
            assert!(want.contains(&e.error_id().unwrap_or("")), "{id} {o:?}: {e:?}");
        }
    }
    let still: i64 = c
        .query_one(
            "SELECT count(*) FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NULL",
            &[&t.tenant, &vec![sid, gid, tid]],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(still, 3, "none of them changed");
    // the administrator reads the settings, not the generators or templates (their routes decide)
    let (code, v) = send(reqwest::Method::GET, format!("/v1/objects/{sid}"), None).await;
    assert_eq!(code, 200, "{v}");
    assert!(v.to_string().contains("Europe/Berlin"), "{v}");
    for id in [gid, tid] {
        let (code, v) = send(reqwest::Method::GET, format!("/v1/objects/{id}"), None).await;
        assert_eq!(code, 404, "{v}");
    }
    // deleting the generator deletes its template: both end with a version marked deleted
    let (code, v) = send(reqwest::Method::DELETE, format!("/v1/generators/{gid}"), None).await;
    assert_eq!(code, 200, "{v}");
    let deleted: i64 = c
        .query_one(
            "SELECT count(*) FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND deleted_at IS NOT NULL",
            &[&t.tenant, &vec![gid, tid]],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(deleted, 2);
    let (code, _) = send(reqwest::Method::GET, format!("/v1/generators/{gid}"), None).await;
    assert_eq!(code, 404);
    // the columns follow the object: changed behind its back, the next start derives them again
    c.execute("UPDATE tenant SET time_zone='UTC', search_configs=ARRAY['simple'] WHERE id=$1", &[&t.tenant]).await.unwrap();
    let again = store(&url).await;
    let ctx = again.ctx(t.tenant, t.admin_account).await.unwrap();
    assert_eq!(ctx.time_zone.as_deref(), Some("Europe/Berlin"));
    let cfgs: Option<Vec<String>> = c.query_one("SELECT search_configs FROM tenant WHERE id=$1", &[&t.tenant]).await.unwrap().get(0);
    assert_eq!(cfgs, None);
}

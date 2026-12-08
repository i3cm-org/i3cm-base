//! A single-user installation over local HTTP (`I3CM_PUBLIC_URL=http://localhost:8480`): people
//! of every tenant sign in over plain HTTP from this machine only; tokens work from anywhere; an
//! `https` address changes nothing. One test: the setting is per process.

use i3cm_api::session::{Solo, set_solo};
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use serde_json::{Value, json};
use uuid::Uuid;

async fn call(
    base: &str,
    method: &str,
    path: &str,
    host: &str,
    body: Option<Value>,
    bearer: Option<&str>,
    cookie: Option<&str>,
) -> (u16, reqwest::header::HeaderMap, Value) {
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let mut r = reqwest::Client::new()
        .request(m, format!("{base}{path}"))
        .header("host", host)
        .header("x-i3cm-request", "1");
    if let Some(b) = body {
        r = r.json(&b);
    }
    if let Some(t) = bearer {
        r = r.bearer_auth(t);
    }
    if let Some(c) = cookie {
        r = r.header("cookie", format!("i3cm_device={c}"));
    }
    let resp = r.send().await.unwrap();
    let st = resp.status().as_u16();
    let h = resp.headers().clone();
    let text = resp.text().await.unwrap();
    (
        st,
        h,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

fn err(v: &Value) -> &str {
    v["error_id"].as_str().unwrap_or("")
}

#[tokio::test]
async fn people_sign_in_over_local_http_from_this_machine_only() {
    assert!(
        std::env::var_os("I3CM_ALLOW_DEVELOPMENT").is_none(),
        "no development switch for a single-user installation"
    );
    assert!(
        i3cm_api::session::is_solo_url("http://localhost:8480")
            && i3cm_api::session::is_solo_url("http://127.0.0.1")
            && i3cm_api::session::is_solo_url("http://localhost/")
    );
    assert!(
        !i3cm_api::session::is_solo_url("https://localhost:8480")
            && !i3cm_api::session::is_solo_url("http://localhost.example.org")
            && !i3cm_api::session::is_solo_url("http://example.org")
    );
    for userinfo in [
        "http://localhost:80@example.org",
        "http://localhost:x@example.org/",
        "http://127.0.0.1:8480@evil",
    ] {
        assert!(!i3cm_api::session::is_solo_url(userinfo), "{userinfo}");
    }
    let db = EmbeddedDb::start(None).await.unwrap();
    let url = db.database("solo_test").await.unwrap();
    let model = i3cm_server::load_catalog(&i3cm_server::test_catalog()).unwrap();
    let store = Store::connect(&url, model, 8)
        .await
        .unwrap()
        .with_files(&std::env::temp_dir().join(format!("i3cm-solo-{}", Uuid::new_v4())))
        .unwrap();
    // an ordinary tenant (no development tenant)
    let t = store.init_tenant("home", "me").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let base = format!("http://{addr}");
    let invite = |host: &'static str| {
        let (base, token) = (base.clone(), t.token.clone());
        async move {
            let (st, _, v) = call(
                &base,
                "POST",
                "/v1/invitations",
                host,
                Some(json!({})),
                Some(&token),
                None,
            )
            .await;
            assert_eq!(st, 200, "{v}");
            v["secret"].as_str().unwrap().to_string()
        }
    };

    set_solo(Some(Solo {
        on: true,
        peers: None,
        container: false,
    }));
    // signed in over HTTP, with the cookie without Secure
    let secret = invite("localhost:8480").await;
    let (st, _, v) = call(
        &base,
        "POST",
        "/v1/invitations/redeem",
        "example.org",
        Some(json!({"secret": secret})),
        None,
        None,
    )
    .await;
    assert_eq!((st, err(&v)), (403, "signin.not_local"), "{v}");
    // a bearer header of any kind does not take redeeming past the check
    let (st, _, v) = call(
        &base,
        "POST",
        "/v1/invitations/redeem",
        "example.org",
        Some(json!({"secret": secret})),
        Some("bogus"),
        None,
    )
    .await;
    assert_eq!((st, err(&v)), (403, "signin.not_local"), "{v}");
    let (st, h, v) = call(
        &base,
        "POST",
        "/v1/invitations/redeem",
        "localhost:8480",
        Some(json!({"secret": secret})),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let set = h.get("set-cookie").unwrap().to_str().unwrap().to_string();
    assert!(!set.contains("Secure") && set.contains("HttpOnly"), "{set}");
    let cookie = set
        .split(';')
        .next()
        .unwrap()
        .trim()
        .strip_prefix("i3cm_device=")
        .unwrap()
        .to_string();
    for host in [
        "localhost:8480",
        "127.0.0.1:8480",
        "localhost",
        "[::1]:8480",
    ] {
        let (st, _, v) = call(&base, "GET", "/v1/me", host, None, None, Some(&cookie)).await;
        assert_eq!(st, 200, "{host}: {v}");
    }
    // another name in Host: refused
    for host in ["example.org", "example.org:8480", "localhost.example.org"] {
        let (st, _, v) = call(&base, "GET", "/v1/me", host, None, None, Some(&cookie)).await;
        assert_eq!((st, err(&v)), (403, "signin.not_local"), "{host}: {v}");
    }
    // a token does not depend on Host
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "kern:8480",
        None,
        Some(&t.token),
        None,
    )
    .await;
    assert_eq!(st, 200, "{v}");

    // with I3CM_SOLO_PEERS the peer must come from there (this one does not)
    set_solo(Some(Solo {
        on: true,
        peers: Some("10.99.0.0/16".into()),
        container: false,
    }));
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "localhost:8480",
        None,
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!((st, err(&v)), (403, "signin.not_local"), "{v}");
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "kern:8480",
        None,
        Some(&t.token),
        None,
    )
    .await;
    assert_eq!(st, 200, "{v}");
    set_solo(Some(Solo {
        on: true,
        peers: Some("127.0.0.0/8".into()),
        container: true,
    }));
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "localhost:8480",
        None,
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    // in a container without I3CM_SOLO_PEERS the peer cannot be told apart: refused (fail closed);
    // `*` lets any peer through on purpose
    set_solo(Some(Solo {
        on: true,
        peers: None,
        container: true,
    }));
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "localhost:8480",
        None,
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!((st, err(&v)), (403, "signin.not_local"), "{v}");
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "kern:8480",
        None,
        Some(&t.token),
        None,
    )
    .await;
    assert_eq!(st, 200, "{v}");
    set_solo(Some(Solo {
        on: true,
        peers: Some("*".into()),
        container: true,
    }));
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "localhost:8480",
        None,
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(st, 200, "{v}");

    // packages are checked as on any instance: without the development switch an unsigned one is refused
    let trust = i3cm_server::install::Trust::from_env(&[]).unwrap();
    assert!(!trust.allow_unsigned);
    let dir = std::env::temp_dir().join(format!("i3cm-solo-mods-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let pkg = dir.join("x-0.1.0.tar.gz");
    std::fs::write(&pkg, b"not signed").unwrap();
    let e =
        i3cm_server::install::install_with(&url, &i3cm_server::test_catalog(), &dir, &pkg, &trust)
            .await
            .unwrap_err();
    assert!(format!("{e:#}").contains("signature"), "{e:#}");

    // an https address: as before (Secure, no check of Host)
    set_solo(Some(Solo::default()));
    let secret = invite("example.org").await;
    let (st, h, v) = call(
        &base,
        "POST",
        "/v1/invitations/redeem",
        "example.org",
        Some(json!({"secret": secret})),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert!(
        h.get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Secure")
    );
    let (st, _, v) = call(
        &base,
        "GET",
        "/v1/me",
        "example.org",
        None,
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    set_solo(None);
    db.stop().await.unwrap();
}

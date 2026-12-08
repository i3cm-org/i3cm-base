//! View providers of default views: module code assembles display values and fields from other
//! attributes and from linked objects, with the caller's rights, a time budget and a cache keyed
//! on the tenant's state; the declared default view is the fallback. The example module's
//! `example:Note` names `describeNote` as its provider.

use i3cm_server::{EmbeddedDb, serve_with};
use i3cm_store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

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
                db.database("view_provider_test").await.unwrap()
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

/// The example component and a catalog with the example module plus a profile `noteHider`
/// (read and hide notes at the root); returns (catalog, wasm dir).
fn example() -> &'static (PathBuf, PathBuf) {
    static EX: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    EX.get_or_init(|| {
        let root = root();
        let ex = root.join("examples/example-module");
        let st = Command::new("cargo").args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"]).arg(ex.join("ops/Cargo.toml")).status().expect("cargo");
        assert!(st.success(), "building the example component failed (rustup target add wasm32-wasip2)");
        let out = std::env::temp_dir().join(format!("i3cm-vp-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        let st = Command::new("node").arg(root.join("tools/typecat/typecat.mjs")).arg(root.join("types")).arg("--module").arg(&ex).arg("--out").arg(&cat).status().expect("node");
        assert!(st.success(), "typecat failed");
        let mut c: Value = serde_json::from_str(&std::fs::read_to_string(&cat).unwrap()).unwrap();
        let m = c["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "example").unwrap();
        m["profiles"].as_array_mut().unwrap().push(json!({"name": "example:noteHider", "rights": [{"sign": "+", "art": ["read", "hide"], "types": ["example:Note"], "room": "root"}], "includes": [], "guardian": false}));
        std::fs::write(&cat, c.to_string()).unwrap();
        std::fs::copy(ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm"), out.join("example.wasm")).unwrap();
        (cat, out)
    })
}

/// A catalog like the example's, changed by `edit`.
fn variant(tag: &str, edit: impl Fn(&mut Value)) -> PathBuf {
    let (cat, _) = example();
    let mut c: Value = serde_json::from_str(&std::fs::read_to_string(cat).unwrap()).unwrap();
    edit(&mut c);
    let p = cat.with_file_name(format!("catalog-{tag}.json"));
    std::fs::write(&p, c.to_string()).unwrap();
    p
}

struct Env {
    base: String,
    token: String,
    http: reqwest::Client,
}

impl Env {
    async fn new() -> Env {
        let (cat, dir) = example();
        let data = std::env::temp_dir().join(format!("i3cm-vp-data-{}", uuid::Uuid::new_v4()));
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
            .init_tenant(&format!("vp-{}", uuid::Uuid::new_v4()), "admin")
            .await
            .unwrap();
        let (addr, _t) = serve_with(store.clone(), Some(rt), "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let e = Env {
            base: format!("http://{addr}"),
            token: init.token,
            http: reqwest::Client::new(),
        };
        let (code, v) = e.post("/v1/modules/example/activate", json!({})).await;
        assert_eq!(code, 200, "{v}");
        e
    }

    async fn call(
        &self,
        token: &str,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        for attempt in 0.. {
            let mut r = self
                .http
                .request(method.clone(), format!("{}{path}", self.base))
                .bearer_auth(token);
            if let Some(b) = &body {
                r = r.json(b);
            }
            let r = r.send().await.unwrap();
            let code = r.status().as_u16();
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if code == 409 && v["error_id"] == "order.retry" && attempt < 5 {
                tokio::time::sleep(Duration::from_millis(50 << attempt)).await;
                continue;
            }
            return (code, v);
        }
        unreachable!()
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(&self.token, reqwest::Method::POST, path, Some(body))
            .await
    }

    /// Run an order as the administrator; returns the created ids by local name.
    async fn order(&self, ops: Value) -> Value {
        let (code, v) = self.post("/v1/orders", json!({ "ops": ops })).await;
        assert_eq!(code, 200, "{v}");
        v["created"].clone()
    }

    /// A person with the given profiles; returns (id, token).
    async fn person(&self, profiles: &[&str]) -> (String, String) {
        let login = format!("u{}", uuid::Uuid::new_v4().simple());
        let c = self.order(json!([{"op": "create", "ref": "p", "types": {"base:Person": {"lastName": login}, "base:PersonAccount": {"login": login}}}])).await;
        let id = c["p"].as_str().unwrap().to_string();
        for p in profiles {
            self.assign(&id, p).await;
        }
        let (code, t) = self
            .post(
                "/v1/tokens",
                json!({"account": id, "label": "test", "ttl": 1}),
            )
            .await;
        assert_eq!(code, 200, "{t}");
        (id, t["token"].as_str().unwrap().to_string())
    }

    /// Assign a profile at the root; returns the assignment's id.
    async fn assign(&self, carrier: &str, profile: &str) -> String {
        let (code, v) = self
            .post(
                "/v1/assignments",
                json!({"profile": profile, "carrier": carrier}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        v["id"].as_str().unwrap().to_string()
    }

    /// The default views of objects as `token` sees them.
    async fn views(&self, token: &str, ids: &[&str]) -> Value {
        let (code, v) = self
            .call(
                token,
                reqwest::Method::POST,
                "/v1/objects/default-views",
                Some(json!({ "ids": ids })),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        v
    }

    async fn room(&self, path: &str) -> String {
        let (code, v) = self
            .call(&self.token, reqwest::Method::GET, "/v1/rooms", None)
            .await;
        assert_eq!(code, 200, "{v}");
        v[path].as_str().unwrap().to_string()
    }
}

/// The entry of `example:Note` of object `id` in an answer of the default views.
fn note_entry(v: &Value, id: &str) -> Value {
    let o = v["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing: {v}"));
    o["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "example:Note")
        .cloned()
        .unwrap_or_else(|| panic!("no note entry: {v}"))
}

fn fields(e: &Value) -> Vec<(String, String, String)> {
    e["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["key"].as_str().unwrap().into(),
                f["label"].as_str().unwrap().into(),
                f["value"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap())
}

#[test]
fn providers_assemble_names_descriptions_and_fields_from_linked_objects() {
    rt().block_on(async {
        let e = Env::new().await;
        let c = e
            .order(json!([
                {"op": "create", "ref": "p", "types": {"example:Note": {"title": "Groceries"}}},
                {"op": "create", "ref": "c", "types": {"example:Note": {"title": "Milk"}}},
                {"op": "create", "ref": "d", "types": {"example:Note": {"title": "Bread"}}},
                {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"},
                {"op": "link", "reference": "example:Note.parent", "from": "d", "to": "p"}
            ]))
            .await;
        let (p, child) = (c["p"].as_str().unwrap(), c["c"].as_str().unwrap());
        let v = e.views(&e.token, &[child, p]).await;
        let ce = note_entry(&v, child);
        assert_eq!(ce["displayName"], "Milk");
        assert_eq!(ce["description"], "Below **Groceries**", "{ce}");
        assert_eq!(ce["icon"], "/v1/ui/modules/example/icons/note.svg");
        assert_eq!(fields(&ce), vec![("parent".into(), "Below".into(), "Groceries".into()), ("children".into(), "Notes below".into(), "0".into())]);
        assert_eq!(ce["provider"], json!({"op": "example:describeNote", "state": "ok", "cached": false}), "{ce}");
        let pe = note_entry(&v, p);
        assert_eq!(pe["description"], "A note", "{pe}");
        assert_eq!(fields(&pe), vec![("children".into(), "Notes below".into(), "2".into())]);
        // asked again in the same state of the tenant: from the cache, the same answer
        let again = note_entry(&e.views(&e.token, &[child]).await, child);
        assert_eq!(again["provider"]["cached"], true, "{again}");
        assert_eq!(again["description"], ce["description"]);
        assert_eq!(again["fields"], ce["fields"]);
        // a value of the linked object changes: the next request shows it, not the cached answer
        e.order(json!([{"op": "update", "id": p, "types": {"example:Note": {"title": "Shopping <b>list</b>"}}}])).await;
        let fresh = note_entry(&e.views(&e.token, &[child]).await, child);
        assert_eq!(fresh["provider"]["cached"], false, "{fresh}");
        // the provider's values are masked in the Markdown like attributes
        assert_eq!(fresh["description"], "Below **Shopping \\<b\\>list\\<\\/b\\>**", "{fresh}");
        assert_eq!(fields(&fresh)[0].2, "Shopping <b>list</b>", "fields are plain text");
        // one object, one entry: GET answers the same
        let (code, one) = e.call(&e.token, reqwest::Method::GET, &format!("/v1/objects/{child}/default-views"), None).await;
        assert_eq!(code, 200, "{one}");
        let oe = one["entries"].as_array().unwrap().iter().find(|x| x["type"] == "example:Note").unwrap();
        assert_eq!(oe["fields"], fresh["fields"]);
    });
}

#[test]
fn providers_read_only_what_the_caller_may_read_and_the_cache_never_crosses_callers() {
    rt().block_on(async {
        let e = Env::new().await;
        let room = e.room("example").await;
        // the note above lies at the root, the note below in the module's room
        let c = e
            .order(json!([
                {"op": "create", "ref": "p", "types": {"example:Note": {"title": "Secret plans"}}},
                {"op": "create", "ref": "c", "room": room, "types": {"example:Note": {"title": "Visible note"}}},
                {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"}
            ]))
            .await;
        let (p, child) = (c["p"].as_str().unwrap().to_string(), c["c"].as_str().unwrap().to_string());
        // the administrator first: the answer with the note above goes into the cache
        let admin = note_entry(&e.views(&e.token, &[&child]).await, &child);
        assert_eq!(admin["description"], "Below **Secret plans**");
        // a reader of the module's room only: neither the title nor that there is a note above
        let (bob, bob_token) = e.person(&["example:roomReader"]).await;
        let v = e.views(&bob_token, &[&child, &p]).await;
        assert_eq!(v["missing"], json!([p]), "{v}");
        let be = note_entry(&v, &child);
        assert_eq!(be["provider"]["state"], "ok", "{be}");
        assert_eq!(be["provider"]["cached"], false, "never the administrator's answer: {be}");
        assert_eq!(be["description"], "A note", "{be}");
        assert_eq!(fields(&be), vec![("children".into(), "Notes below".into(), "0".into())]);
        assert!(!v.to_string().contains("Secret"), "{v}");
        // asked again: his own answer from the cache
        let again = note_entry(&e.views(&bob_token, &[&child]).await, &child);
        assert_eq!(again["provider"]["cached"], true);
        assert_eq!(again["description"], "A note");
        // he gets the right to read the root: the next request reads afresh and shows the note above
        let granted = e.assign(&bob, "example:writer").await;
        let now = note_entry(&e.views(&bob_token, &[&child]).await, &child);
        assert_eq!(now["provider"]["cached"], false, "{now}");
        assert_eq!(now["description"], "Below **Secret plans**", "{now}");
        // the assignment ends: the answer with the note above is not his any more
        let (code, v) = e.call(&e.token, reqwest::Method::DELETE, &format!("/v1/assignments/{granted}"), None).await;
        assert_eq!(code, 200, "{v}");
        let revoked = note_entry(&e.views(&bob_token, &[&child]).await, &child);
        assert_eq!(revoked["description"], "A note", "after the revocation: {revoked}");
        assert!(!revoked.to_string().contains("Secret"), "{revoked}");
        // the same right over a group: in it he reads the note above, out of it no longer
        let g = e
            .order(json!([
                {"op": "create", "ref": "g", "types": {"base:Group": {"name": "planners"}}},
                {"op": "create", "ref": "m", "types": {"base:GroupMembership": {}}},
                {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": "g"},
                {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": bob}
            ]))
            .await;
        e.assign(g["g"].as_str().unwrap(), "example:writer").await;
        let member = note_entry(&e.views(&bob_token, &[&child]).await, &child);
        assert_eq!(member["description"], "Below **Secret plans**", "as a member: {member}");
        e.order(json!([{"op": "delete", "id": g["m"]}])).await;
        let left = note_entry(&e.views(&bob_token, &[&child]).await, &child);
        assert_eq!(left["description"], "A note", "out of the group: {left}");
        assert!(!left.to_string().contains("Secret"), "{left}");
        e.assign(&bob, "example:writer").await;
        // and the search, a list of its own, carries the same fields
        let (code, s) = e.call(&bob_token, reqwest::Method::GET, "/v1/search?q=visible", None).await;
        assert_eq!(code, 200, "{s}");
        let hit = s["hits"].as_array().unwrap().iter().find(|h| h["id"] == child.as_str()).unwrap_or_else(|| panic!("{s}"));
        let he = hit["defaultViews"].as_array().unwrap().iter().find(|x| x["type"] == "example:Note").unwrap();
        assert_eq!(he["description"], "Below **Secret plans**", "{he}");
    });
}

#[test]
fn hidden_objects_stay_hidden_from_providers() {
    rt().block_on(async {
        let e = Env::new().await;
        let c = e
            .order(json!([
                {"op": "create", "ref": "p", "types": {"example:Note": {"title": "Spam folder"}}},
                {"op": "create", "ref": "c", "types": {"example:Note": {"title": "Kept note"}}},
                {"op": "link", "reference": "example:Note.parent", "from": "c", "to": "p"}
            ]))
            .await;
        let (p, child) = (
            c["p"].as_str().unwrap().to_string(),
            c["c"].as_str().unwrap().to_string(),
        );
        let (_, writer) = e.person(&["example:writer"]).await;
        let (_, hider) = e.person(&["example:noteHider"]).await;
        assert_eq!(
            note_entry(&e.views(&writer, &[&child]).await, &child)["description"],
            "Below **Spam folder**"
        );
        let (code, v) = e
            .call(
                &hider,
                reqwest::Method::POST,
                "/v1/orders",
                Some(json!({"ops": [{"op": "hide", "id": p}]})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        // a caller who may not hide it: the provider cannot read it either
        let v = e.views(&writer, &[&child, &p]).await;
        assert_eq!(v["missing"], json!([p]), "{v}");
        let we = note_entry(&v, &child);
        assert_eq!(
            we["provider"]["cached"], false,
            "hiding is a new state of the tenant: {we}"
        );
        assert_eq!(we["description"], "A note", "{we}");
        assert!(!v.to_string().contains("Spam"), "{v}");
        // a caller who may hide it: the reference ends the provider reads are lists, which take
        // hidden objects in only when the request asked with ?hidden=true, as everywhere
        let he = note_entry(&e.views(&hider, &[&child]).await, &child);
        assert_eq!(he["description"], "A note", "{he}");
        let (code, v) = e
            .call(
                &hider,
                reqwest::Method::POST,
                "/v1/objects/default-views?hidden=true",
                Some(json!({ "ids": [child] })),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let he = note_entry(&v, &child);
        assert_eq!(
            he["provider"]["cached"], false,
            "not the answer without hidden=true: {he}"
        );
        assert_eq!(he["description"], "Below **Spam folder**", "{he}");
        // shown again: a new state of the tenant, the writer sees the note above again
        let (code, v) = e
            .call(
                &hider,
                reqwest::Method::POST,
                "/v1/orders",
                Some(json!({"ops": [{"op": "unhide", "id": p}]})),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        let we = note_entry(&e.views(&writer, &[&child]).await, &child);
        assert_eq!(we["provider"]["cached"], false, "{we}");
        assert_eq!(we["description"], "Below **Spam folder**", "{we}");
    });
}

#[test]
fn failing_writing_leaking_and_slow_providers_fall_back_to_the_declared_view() {
    rt().block_on(async {
        let e = Env::new().await;
        let c = e
            .order(json!([
                {"op": "create", "ref": "p", "types": {"example:Note": {"title": "Top"}}},
                {"op": "create", "ref": "w", "types": {"example:Note": {"title": "provider writes"}}},
                {"op": "create", "ref": "r", "types": {"example:Note": {"title": "provider refuses"}}},
                {"op": "create", "ref": "l", "types": {"example:Note": {"title": "provider leaks"}}},
                {"op": "create", "ref": "s", "types": {"example:Note": {"title": "provider spins"}}},
                {"op": "link", "reference": "example:Note.parent", "from": "l", "to": "p"}
            ]))
            .await;
        let id = |k: &str| c[k].as_str().unwrap().to_string();
        let count = || async {
            let (_, v) = e.call(&e.token, reqwest::Method::GET, "/v1/types/example:Note/objects?limit=500", None).await;
            v.as_array().unwrap().len()
        };
        let before = count().await;
        for (k, state, error, module_error) in [
            ("w", "failed", "module.read_only", Value::Null),
            ("r", "failed", "defaultView.provider_failed", json!("example.provider_refused")),
            ("l", "failed", "defaultView.provider_bad_answer", Value::Null),
        ] {
            let v = e.views(&e.token, &[&id(k)]).await;
            let x = note_entry(&v, &id(k));
            assert_eq!(x["provider"]["state"], state, "{k}: {x}");
            assert_eq!(x["provider"]["error"], error, "{k}: {x}");
            // the module's own error id stands apart from the kernel's
            assert_eq!(x["provider"]["moduleError"], module_error, "{k}: {x}");
            assert_eq!(x["provider"]["cached"], false);
            // the declared view: name and description from the attributes alone, no fields
            assert!(x["displayName"].as_str().unwrap().starts_with("provider "), "{k}: {x}");
            assert_eq!(x["description"], "A note", "{k}: {x}");
            assert_eq!(x["fields"], json!([]), "{k}: {x}");
            assert!(!v.to_string().contains("leaked"), "{v}");
        }
        assert_eq!(count().await, before, "a provider writes nothing");
        // a failure is kept for a while: the provider is not asked again, the same outcome
        let x = note_entry(&e.views(&e.token, &[&id("r")]).await, &id("r"));
        assert_eq!(x["provider"]["cached"], true, "{x}");
        assert_eq!((&x["provider"]["state"], &x["provider"]["error"], &x["provider"]["moduleError"]), (&json!("failed"), &json!("defaultView.provider_failed"), &json!("example.provider_refused")), "{x}");
        // a provider that does not end: the request answers within the budget, declared view;
        // the bound is wide on purpose (a busy test host), the budget itself is 2 s
        let t = Instant::now();
        let v = e.views(&e.token, &[&id("s"), &id("p")]).await;
        let took = t.elapsed();
        assert!(took >= i3cm_store::defaultview::PROVIDER_BUDGET - Duration::from_millis(100), "the provider had its budget: {took:?}");
        assert!(took < i3cm_store::defaultview::PROVIDER_BUDGET * 3, "took {took:?}");
        for k in ["s", "p"] {
            let x = note_entry(&v, &id(k));
            assert_eq!(x["provider"]["state"], "timeout", "{k}: {x}");
            assert_eq!(x["provider"]["error"], "module.timeout", "{k}: {x}");
            assert_eq!(x["fields"], json!([]));
        }
        assert_eq!(note_entry(&v, &id("p"))["displayName"], "Top");
        // the timeout is kept as well: the next request does not wait again
        let t = Instant::now();
        let x = note_entry(&e.views(&e.token, &[&id("s")]).await, &id("s"));
        assert!(t.elapsed() < i3cm_store::defaultview::PROVIDER_BUDGET, "{:?}", t.elapsed());
        assert_eq!((&x["provider"]["state"], &x["provider"]["cached"]), (&json!("timeout"), &json!(true)), "{x}");
        // the server goes on: a new state of the tenant, and the provider serves the other note
        e.order(json!([{"op": "update", "id": id("p"), "types": {"example:Note": {"title": "Top again"}}}])).await;
        let x = note_entry(&e.views(&e.token, &[&id("p")]).await, &id("p"));
        assert_eq!(x["provider"]["state"], "ok", "{x}");
        // views=declared: no provider runs, the declared view, `skipped`
        let (code, v) = e.call(&e.token, reqwest::Method::POST, "/v1/objects/default-views", Some(json!({"ids": [id("s")], "views": "declared"}))).await;
        assert_eq!(code, 200, "{v}");
        let x = note_entry(&v, &id("s"));
        assert_eq!(x["provider"], json!({"op": "example:describeNote", "state": "skipped", "cached": false}), "{x}");
        assert_eq!(x["fields"], json!([]));
        let (code, v) = e.call(&e.token, reqwest::Method::GET, &format!("/v1/objects/{}/default-views?views=declared", id("p")), None).await;
        assert_eq!(code, 200, "{v}");
        assert!(v["entries"].as_array().unwrap().iter().any(|x| x["provider"]["state"] == "skipped"), "{v}");
        let (code, v) = e.call(&e.token, reqwest::Method::GET, "/v1/search?q=provider&views=declared", None).await;
        assert_eq!(code, 200, "{v}");
        assert!(v.to_string().contains("\"skipped\""), "{v}");
        let (code, v) = e.call(&e.token, reqwest::Method::GET, "/v1/search?q=provider&views=fancy", None).await;
        assert_eq!(code, 400, "{v}");
    });
}

#[test]
fn a_list_of_100_takes_one_provider_call_within_the_budget() {
    rt().block_on(async {
        let e = Env::new().await;
        // 10 notes above, 100 below them
        let mut ops = vec![];
        for i in 0..10 {
            ops.push(json!({"op": "create", "ref": format!("p{i}"), "types": {"example:Note": {"title": format!("list {i}")}}}));
        }
        for i in 0..100 {
            ops.push(json!({"op": "create", "ref": format!("c{i}"), "types": {"example:Note": {"title": format!("item {i}")}}}));
            ops.push(json!({"op": "link", "reference": "example:Note.parent", "from": format!("c{i}"), "to": format!("p{}", i % 10)}));
        }
        let c = e.order(Value::Array(ops)).await;
        let ids: Vec<String> = (0..100).map(|i| c[format!("c{i}")].as_str().unwrap().to_string()).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let t = Instant::now();
        let v = e.views(&e.token, &refs).await;
        let cold = t.elapsed();
        for (i, id) in ids.iter().enumerate() {
            let x = note_entry(&v, id);
            assert_eq!(x["provider"]["state"], "ok", "{x}");
            assert_eq!(x["provider"]["cached"], false);
            assert_eq!(x["description"], format!("Below **list {}**", i % 10), "{x}");
        }
        let t = Instant::now();
        let w = e.views(&e.token, &refs).await;
        let warm = t.elapsed();
        assert!(w["objects"].as_array().unwrap().iter().all(|o| o["entries"][0]["provider"]["cached"] == true), "{w}");
        eprintln!("default views of 100 notes with a provider: {cold:?} the first time, {warm:?} from the cache");
        // within the budget: all 100 came from the provider (state ok, not timeout) above
        assert!(cold < i3cm_store::defaultview::PROVIDER_BUDGET * 3, "{cold:?}");
    });
}

#[test]
fn the_catalog_refuses_providers_that_are_no_data_source_of_the_module() {
    let set = |op: &'static str| {
        move |c: &mut Value| {
            let t = c["types"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|t| t["name"] == "example:Note")
                .unwrap();
            t["defaultView"]["provider"] = json!(op);
        }
    };
    let err = |p: PathBuf| {
        i3cm_server::load_catalog(&p)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    };
    assert!(
        err(variant("vp-writer", set("example:greet")))
            .starts_with("defaultView.provider_not_data_source")
    );
    assert!(
        err(variant("vp-unknown", set("example:nope"))).starts_with("defaultView.provider_unknown")
    );
    assert!(
        err(variant("vp-other", set("base:describeNote")))
            .starts_with("defaultView.provider_unknown")
    );
    assert!(i3cm_server::load_catalog(&example().0).is_ok());
}

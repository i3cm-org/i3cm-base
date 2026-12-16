//! `i3cm op`: a module operation with the caller's own token, its parameters from `--param` or
//! `--json`, errors with the kernel's error code, and the `Idempotency-Key` passed on. The module
//! `agents` (`tests/modules/agents`) runs the example module's component under its own name.

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// The example component, built once, as `agents.wasm` in a modules directory, and a catalog with
/// the module; returns (catalog, modules directory).
fn setup() -> &'static (PathBuf, PathBuf) {
    static S: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    S.get_or_init(|| {
        let root = root();
        let ex = root.join("examples/example-module");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component failed (rustup target add wasm32-wasip2)");
        let out = std::env::temp_dir().join(format!("i3cm-cli-op-test-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let cat = out.join("catalog.json");
        let st = Command::new("node")
            .arg(root.join("tools/typecat/typecat.mjs"))
            .arg(root.join("types"))
            .arg("--module")
            .arg(root.join("tests/modules/agents"))
            .arg("--out")
            .arg(&cat)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("node");
        assert!(st.success(), "typecat failed");
        std::fs::copy(ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm"), out.join("agents.wasm")).unwrap();
        (cat, out)
    })
}

fn json_out(o: &std::process::Output) -> Value {
    serde_json::from_str(&text(o)).unwrap_or_else(|e| panic!("no JSON on standard output ({e}): {o:?}"))
}

fn stderr(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn op_runs_a_module_operation_with_the_callers_token() {
    let (cat, dir) = setup();
    let env = env_with_modules(cat, dir, &["agents"]);
    env.links();
    env.init();

    // --param: a value that parses as JSON is taken as JSON, anything else as a string
    let out = env.run(
        "i3cm",
        &["op", "agents", "echo", "--param", "n=3", "--param", "on=true", "--param", "none=null", "--param", "o={\"a\":[1]}"],
        &[],
        None,
    );
    assert!(out.status.success(), "{out:?}");
    let v = json_out(&out);
    assert_eq!(v["params"], json!({"n": 3, "on": true, "none": null, "o": {"a": [1]}}), "{v}");
    assert!(v["me"].is_string(), "{v}");
    let out = env.run("i3cm", &["op", "agents", "echo", "--param", "big=123456789012345678901234567890"], &[], None);
    assert_eq!(json_out(&out)["params"], json!({"big": "123456789012345678901234567890"}), "digits beyond 64 bits stay a string: {out:?}");
    let out = env.run("i3cm", &["op", "agents", "echo", "--param", "s=\"7\"", "--param", "w=hello world", "--param", "e="], &[], None);
    assert_eq!(json_out(&out)["params"], json!({"s": "7", "w": "hello world", "e": ""}), "{out:?}");
    // the answer is pretty-printed and stands alone on standard output
    assert!(text(&out).contains("\n  \"params\""), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");

    // no parameters: an empty object
    let out = env.run("i3cm", &["op", "agents", "echo"], &[], None);
    assert_eq!(json_out(&out)["params"], json!({}), "{out:?}");

    // --json from standard input and from a file
    let out = env.run("i3cm", &["op", "agents", "echo", "--json", "-"], &[], Some("{\"from\": \"stdin\", \"deep\": {\"x\": 1}}\n"));
    assert_eq!(json_out(&out)["params"], json!({"from": "stdin", "deep": {"x": 1}}), "{out:?}");
    let f = env.home.join("params.json");
    std::fs::write(&f, "{\"from\": \"file\"}").unwrap();
    let out = env.run("i3cm", &["op", "agents", "echo", "--json", f.to_str().unwrap()], &[], None);
    assert_eq!(json_out(&out)["params"], json!({"from": "file"}), "{out:?}");

    // usage errors before any request: exit 2, nothing on standard output
    for (args, msg) in [
        (vec!["op", "agents", "echo", "--json", "-", "--param", "a=1"], "exclude each other"),
        (vec!["op", "agents", "echo", "--param", "a"], "KEY=VALUE"),
        (vec!["op", "agents", "echo", "--param", "a=1", "--param", "a=2"], "given twice"),
        (vec!["op", "agents", "echo", "--json", "/nonexistent/params.json"], "/nonexistent/params.json"),
        (vec!["op", "agents", "echo", "--out", "x"], "unknown option --out"),
        (vec!["op", "agents"], "usage: i3cm op"),
        (vec!["op", "../agents", "echo"], "module"),
    ] {
        let out = env.run("i3cm", &args, &[], Some("{}"));
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty() && stderr(&out).contains(msg), "{args:?}: {out:?}");
    }
    let out = env.run("i3cm", &["op", "agents", "echo", "--json", "-"], &[], Some("[1, 2]"));
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(stderr(&out).contains("not a JSON object"), "{out:?}");

    // the kernel's error: its code on standard error, a non-zero exit, nothing on standard output
    let out = env.run("i3cm", &["op", "agents", "noSuchOperation"], &[], None);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(stderr(&out).starts_with("i3cm op: ") && stderr(&out).contains("404 module.unknown_operation"), "{out:?}");
    let out = env.run("i3cm", &["op", "agents", "echo"], &[("I3CM_TOKEN_FILE", "/dev/null")], None);
    assert_ne!(out.status.code(), Some(0), "an empty token is refused: {out:?}");
}

#[test]
fn op_passes_the_idempotency_key() {
    let (cat, dir) = setup();
    let env = env_with_modules(cat, dir, &["agents"]);
    env.links();
    env.init();
    let root = env.root;
    // the module's carrier creates a document: a second run would create a second one
    let order = json!({"order": [{"op": "create", "ref": "d", "room": root, "types": {"agents:Doc": {"title": "once"}}}]}).to_string();
    let run = |key: &str, body: &str| {
        env.run("i3cm", &["op", "agents", "orderAsSystem", "--json", "-", "--idempotency-key", key], &[], Some(body))
    };

    let first = run("k-1", &order);
    assert!(first.status.success(), "{first:?}");
    let again = run("k-1", &order);
    assert!(again.status.success(), "{again:?}");
    // `_written` is the caller's view of this run, not part of the stored answer
    let created = |o: &std::process::Output| {
        let mut v = json_out(o);
        v.as_object_mut().unwrap().remove("_written");
        v
    };
    assert!(created(&first)["d"].is_string(), "{first:?}");
    assert_eq!(created(&first), created(&again), "the repeat answers the stored answer");
    let other = run("k-2", &order);
    assert!(other.status.success(), "{other:?}");
    assert_ne!(created(&first)["d"], created(&other)["d"], "a new key runs the operation again");

    // the same key with other parameters is refused by the kernel
    let changed = order.replace("once", "twice");
    let out = run("k-1", &changed);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(stderr(&out).contains("409 idempotency.conflict"), "{out:?}");
    // a key the kernel would not take is refused before any request
    let out = env.run("i3cm", &["op", "agents", "echo", "--idempotency-key", "with space"], &[], None);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(stderr(&out).contains("--idempotency-key"), "{out:?}");
}

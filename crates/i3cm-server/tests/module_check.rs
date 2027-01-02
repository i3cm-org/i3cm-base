//! `i3cm-server module check`: the checks of the start and of an installation on module packages,
//! without a database. A package the kernel would refuse or leave out at its start fails here.

use i3cm_server::install::{CheckReport, check_modules};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// A directory of its own per test.
fn work(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("i3cm-modcheck-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The example module packed with its component (unsigned), built once.
fn example_package() -> &'static PathBuf {
    static PKG: OnceLock<PathBuf> = OnceLock::new();
    PKG.get_or_init(|| {
        let root = root();
        let ex = root.join("examples/example-module");
        let st = Command::new("cargo")
            .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(ex.join("ops/Cargo.toml"))
            .status()
            .expect("cargo");
        assert!(st.success(), "building the example component failed (rustup target add wasm32-wasip2)");
        let out = work("pkg");
        let st = Command::new("node")
            .arg(root.join("tools/typecat/pack.mjs"))
            .arg(root.join("types"))
            .arg(&ex)
            .arg("--wasm")
            .arg(ex.join("ops/target/wasm32-wasip2/release/i3cm_example_module.wasm"))
            .args(["--version", "0.6.0", "--out"])
            .arg(&out)
            .env_remove("I3CM_SIGNING_KEY")
            .status()
            .expect("node");
        assert!(st.success(), "pack failed");
        out.join("example-0.6.0.tar.gz")
    })
}

/// The files of a package by name.
fn files_of(pkg: &Path) -> Vec<(String, Vec<u8>)> {
    let bytes = std::fs::read(pkg).unwrap();
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
    let mut out = vec![];
    for e in ar.entries().unwrap() {
        let mut e = e.unwrap();
        let n = e.path().unwrap().to_string_lossy().to_string();
        let mut b = vec![];
        e.read_to_end(&mut b).unwrap();
        out.push((n, b));
    }
    out
}

/// A package with these files, SHA256SUMS written anew.
fn package(path: &Path, files: &[(String, Vec<u8>)]) {
    use sha2::Digest;
    let mut files: Vec<(String, Vec<u8>)> = files.iter().filter(|(n, _)| n != "SHA256SUMS").cloned().collect();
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
    std::fs::write(path, b.into_inner().unwrap().finish().unwrap()).unwrap();
}

/// The example package with its module part changed by `edit` (and its code replaced by `wasm`
/// when given; an empty one is left out).
fn example_with(dir: &Path, edit: impl Fn(&mut Value), wasm: Option<&[u8]>) -> PathBuf {
    let mut files = files_of(example_package());
    for (n, d) in files.iter_mut() {
        if n == "module.json" {
            let mut v: Value = serde_json::from_slice(d).unwrap();
            edit(&mut v);
            *d = serde_json::to_vec(&v).unwrap();
        }
    }
    if let Some(w) = wasm {
        files.retain(|(n, _)| n != "module.wasm");
        if !w.is_empty() {
            files.push(("module.wasm".into(), w.to_vec()));
        }
    }
    let p = dir.join("example-0.6.0.tar.gz");
    package(&p, &files);
    p
}

/// The module part of the example package as a file of its own.
fn example_part(dir: &Path, edit: impl Fn(&mut Value)) -> PathBuf {
    let (_, d) = files_of(example_package()).into_iter().find(|(n, _)| n == "module.json").unwrap();
    let mut v: Value = serde_json::from_slice(&d).unwrap();
    edit(&mut v);
    let p = dir.join("example.json");
    std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
    p
}

fn check(files: &[PathBuf]) -> CheckReport {
    check_modules(&i3cm_server::default_catalog(), None, files).unwrap()
}

fn ids(r: &CheckReport) -> Vec<String> {
    r.errors.iter().map(|e| e.error_id.clone()).collect()
}

#[test]
fn a_package_the_kernel_loads_passes_with_its_code_compiled_and_linked() {
    let r = check(&[example_package().clone()]);
    assert!(r.ok, "{:?}", r.errors);
    let ex = r.modules.iter().find(|m| m.name == "example").expect("example in the model");
    assert_eq!((ex.from.as_str(), ex.code), ("example-0.6.0.tar.gz", "checked"));
    assert!(r.modules.iter().any(|m| m.name == "base" && m.from == "kernel"));
    assert!(!r.not_checked.is_empty());
    // the module part alone: the catalog checks pass, the code is not checked
    let dir = work("part");
    let r = check(&[example_part(&dir, |_| {})]);
    assert!(r.ok, "{:?}", r.errors);
    assert_eq!(r.modules.iter().find(|m| m.name == "example").unwrap().code, "not checked");
}

/// The version as an installation takes it: a part without one, or a file named for another
/// version, fails the check as the install would be refused; a file named otherwise passes.
#[test]
fn a_package_an_install_would_refuse_for_its_version_fails_the_check() {
    let dir = work("version");
    let files = files_of(example_package());
    for name in ["build.tar.gz", "example-latest.tar.gz", "example-signed.tar.gz"] {
        let odd = dir.join(name);
        package(&odd, &files);
        let r = check(&[odd]);
        assert!(r.ok, "{name}: {:?}", r.errors);
        assert_eq!(r.modules.iter().find(|m| m.name == "example").and_then(|m| m.version.as_deref()), Some("0.6.0"), "{name}");
    }
    let other = dir.join("example-0.6.1.tar.gz");
    package(&other, &files);
    let r = check(std::slice::from_ref(&other));
    assert_eq!(ids(&r), vec!["install.version_mismatch"], "{:?}", r.errors);
    assert_eq!(r.errors[0].module.as_deref(), Some("example"));
    assert!(r.errors[0].description.contains("0.6.1") && r.errors[0].description.contains("0.6.0"), "{:?}", r.errors);
    let none = example_with(
        &dir,
        |v| {
            v["modules"][0].as_object_mut().unwrap().remove("version");
        },
        None,
    );
    let r = check(&[none]);
    assert_eq!(ids(&r), vec!["install.no_version"], "{:?}", r.errors);
}

#[test]
fn a_model_error_of_the_start_fails_the_check() {
    // a path naming what the type does not have (as `cutStatus` on mail:Mail did)
    let dir = work("model");
    let pkg = example_with(
        &dir,
        |v| {
            let a = &mut v["modules"][0]["aspects"][0]["entry"];
            a["groupBy"] = json!(["cutStatus"]);
        },
        None,
    );
    let r = check(&[pkg]);
    assert!(!r.ok);
    assert_eq!(ids(&r), vec!["aspect.unknown_name".to_string()], "{:?}", r.errors);
    // a link hook on an end the type does not have
    let r = check(&[example_part(&dir, |v| {
        let hooks = v["modules"][0]["hooks"].as_array_mut().unwrap();
        hooks.push(json!({"type": "example:Note", "on": "link", "end": "nosuchend", "op": "onLink"}));
    })]);
    assert!(!r.ok, "a hook on an unknown end passed");
}

#[test]
fn a_module_the_start_would_leave_out_fails_the_check() {
    let dir = work("left-out");
    // a part for a later kernel: the start leaves it out and goes on, the check fails
    let r = check(&[example_part(&dir, |v| v["modules"][0]["minKernel"] = json!("99.0.0"))]);
    assert!(!r.ok);
    assert!(r.errors.iter().any(|e| e.error_id == "module.kernel_too_old" && e.module.as_deref() == Some("example")), "{:?}", r.errors);
    // the same as a package: refused as an installation refuses it
    let pkg = example_with(&dir, |v| v["modules"][0]["minKernel"] = json!("99.0.0"), None);
    let r = check(&[pkg]);
    assert_eq!(ids(&r), vec!["module.kernel_too_old".to_string()], "{:?}", r.errors);
    assert_eq!(r.errors[0].module.as_deref(), Some("example"));
    assert_eq!(r.errors[0].params["file"], "example-0.6.0.tar.gz");
}

#[test]
fn module_code_that_is_missing_or_does_not_compile_fails_the_check() {
    let dir = work("code");
    let r = check(&[example_with(&dir, |_| {}, Some(b"not a component"))]);
    assert!(!r.ok);
    assert!(
        r.errors.iter().any(|e| e.module.as_deref() == Some("example") && e.description.contains("module code invalid")),
        "{:?}",
        r.errors
    );
    let r = check(&[example_with(&dir, |_| {}, Some(b""))]);
    assert!(!r.ok);
    assert!(
        r.errors.iter().any(|e| e.module.as_deref() == Some("example") && e.description.contains("module code missing")),
        "{:?}",
        r.errors
    );
}

#[test]
fn a_required_module_not_given_fails_the_check() {
    let dir = work("requires");
    let r = check(&[example_part(&dir, |v| v["modules"][0]["requires"] = json!(["nosuchmodule"]))]);
    assert_eq!(ids(&r), vec!["module.requires_missing".to_string()], "{:?}", r.errors);
    assert_eq!(r.errors[0].module.as_deref(), Some("example"));
}

#[test]
fn the_command_prints_the_report_and_fails_with_exit_1() {
    let bin = env!("CARGO_BIN_EXE_i3cm-server");
    let catalog = i3cm_server::default_catalog();
    let run = |file: &Path| {
        Command::new(bin).arg("--catalog").arg(&catalog).args(["module", "check", "--no-bundled"]).arg(file).output().unwrap()
    };
    let out = run(example_package());
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["kernel"], env!("CARGO_PKG_VERSION"));
    let dir = work("cli");
    let out = run(&example_part(&dir, |v| v["modules"][0]["minKernel"] = json!("99.0.0")));
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert_eq!(v["errors"][0]["error_id"], "module.kernel_too_old");
    // a file that is neither a package nor a part is a usage error
    let other = dir.join("notes.txt");
    std::fs::write(&other, "x").unwrap();
    assert_eq!(run(&other).status.code(), Some(2));
}

#[test]
fn bundled_modules_join_and_a_package_replaces_one_of_its_name() {
    let dir = work("bundled");
    let bundled = dir.join("bundled");
    std::fs::create_dir_all(&bundled).unwrap();
    // a bundled module the kernel would leave out fails the check of any package
    let (_, d) = files_of(example_package()).into_iter().find(|(n, _)| n == "module.json").unwrap();
    let mut v: Value = serde_json::from_slice(&d).unwrap();
    v["modules"][0]["minKernel"] = json!("99.0.0");
    std::fs::write(bundled.join("example.json"), serde_json::to_vec(&v).unwrap()).unwrap();
    let r = check_modules(&i3cm_server::default_catalog(), Some(&bundled), &[example_part(&dir, |_| {})]).unwrap();
    assert!(r.ok, "the part given should replace the bundled module: {:?}", r.errors);
    assert_eq!(r.modules.iter().find(|m| m.name == "example").unwrap().from, "example.json");
    let r = check_modules(&i3cm_server::default_catalog(), Some(&bundled), &[]).unwrap();
    assert!(!r.ok);
    assert_eq!(r.errors[0].module.as_deref(), Some("example"));
}

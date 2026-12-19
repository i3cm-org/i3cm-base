//! The kernel and typecat resolve the end of a link or unlink hook the same way: a module that
//! `typecat check --server none` passes loads, and one the kernel refuses for its hook end fails
//! the check with the same error id. The catalog comes from typecat (fixture `hook-ends-module`),
//! each case adds one link hook to it; the kernel's model and typecat's `checkSteps` judge the
//! same file.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

#[test]
fn kernel_and_typecat_agree_on_hook_ends() {
    let root = root();
    let dir = std::env::temp_dir().join(format!("i3cm-hook-ends-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cat = dir.join("catalog.json");
    let st = Command::new("node")
        .arg(root.join("tools/typecat/typecat.mjs"))
        .arg(root.join("types"))
        .arg("--module")
        .arg(root.join("crates/i3cm-server/tests/fixtures/hook-ends-module"))
        .arg("--out")
        .arg(&cat)
        .status()
        .expect("node");
    assert!(st.success(), "typecat failed");
    let base: Value = serde_json::from_str(&std::fs::read_to_string(&cat).unwrap()).unwrap();
    i3cm_core::Model::new(serde_json::from_value(base.clone()).unwrap()).expect("the fixture loads without hooks");

    // (type, end, expected error id or "ok")
    let cases = [
        ("hookends:Facet", "room", "path.ambiguous"),
        ("hookends:Host", "room", "path.ambiguous"),
        ("hookends:Stamp", "room", "path.ambiguous"),
        ("hookends:Other", "room", "ok"),
        ("hookends:Facet", "desk", "ok"),
        ("hookends:Sub", "owner", "ok"),
        ("base:Room", "hookendsFacets", "ok"),
        ("hookends:Facet", "nope", "path.unknown_step"),
        ("hookends:Nope", "room", "hook.unknown_type"),
    ];
    let mut files = vec![];
    let mut kernel = vec![];
    for (i, (t, end, _)) in cases.iter().enumerate() {
        let mut c = base.clone();
        let m = c["modules"].as_array_mut().unwrap().iter_mut().find(|m| m["name"] == "hookends").unwrap();
        m["hooks"] = json!([{ "type": t, "on": "link", "end": end, "phase": "before", "op": "guard" }]);
        let f = dir.join(format!("case-{i}.json"));
        std::fs::write(&f, c.to_string()).unwrap();
        files.push(f);
        kernel.push(match i3cm_core::Model::new(serde_json::from_value(c).unwrap()) {
            Ok(_) => "ok".to_string(),
            Err(e) => {
                if e.error_id == "path.ambiguous" {
                    assert_eq!(e.hint.as_deref(), Some(i3cm_core::checker::HOOK_END_AMBIGUOUS), "{t}.{end}");
                }
                e.error_id
            }
        });
    }

    let script = "import fs from 'node:fs';\n\
        const { checkSteps } = await import(process.env.TYPECAT_URL);\n\
        for (const f of process.argv.slice(1)) {\n\
          const e = checkSteps(JSON.parse(fs.readFileSync(f, 'utf8')));\n\
          console.log(e.length ? e[0].id + ' ' + (e[0].hint ?? '') : 'ok');\n\
        }\n";
    let url = format!("file://{}", root.join("tools/typecat/typecat.mjs").display());
    let out = Command::new("node").args(["--input-type=module", "-e", script]).args(&files).env("TYPECAT_URL", url).output().expect("node");
    assert!(out.status.success(), "node: {}", String::from_utf8_lossy(&out.stderr));
    let typecat: Vec<String> = String::from_utf8(out.stdout).unwrap().lines().map(str::to_string).collect();
    assert_eq!(typecat.len(), cases.len());
    for (((t, end, want), k), tc) in cases.iter().zip(&kernel).zip(&typecat) {
        let (id, hint) = tc.split_once(' ').unwrap_or((tc.as_str(), ""));
        assert_eq!(k, want, "kernel on {t}.{end}");
        assert_eq!(id, *want, "typecat on {t}.{end}");
        if *want == "path.ambiguous" {
            assert_eq!(hint, i3cm_core::checker::HOOK_END_AMBIGUOUS, "typecat's hint on {t}.{end}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

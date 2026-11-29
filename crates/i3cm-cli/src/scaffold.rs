//! `i3cm scaffold`: frames for the IDE in a module repository. Nothing is overwritten unless
//! `--force` is given; the files are written below the repository root found by `i3cm/module.ts`.
//!
//! * `ops --lang rust`: a WebAssembly component (`wasm32-wasip2`) against the kernel's WIT world
//!   `i3cm:module`, with the WIT file, a dispatcher with one branch per operation declared in
//!   `i3cm/module.ts` (naming the hooks and schedules that run it) and a unit test.
//! * `ui [--code]`: `i3cm/ui/<module>.html` with one template per aspect and node type found in
//!   `i3cm/aspects/`; with `--code` also `i3cm/ui/<module>.ts`, the entry of the module's browser
//!   code with one component, used in the first template.
//! * `worker --lang rust <name>`: a worker against the kernel's WIT world `i3cm:worker` in
//!   `workers/<name>/`, with `worker.json`, a `run` that reads its input and a unit test.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The kernel's WIT world, shipped with the program so scaffolds match it.
pub const MODULE_WIT: &str = include_str!("../../../wit/module.wit");

/// The kernel's WIT world for workers.
pub const WORKER_WIT: &str = include_str!("../../../wit/worker/worker.wit");

/// Languages `scaffold ops` knows.
pub const LANGUAGES: &[&str] = &["rust"];

/// Files of a scaffold: relative path and content.
pub type Files = Vec<(String, String)>;

/// Crate name for a module name: `[a-z0-9-]`, prefixed with `i3cm-`.
pub fn crate_name(module: &str) -> String {
    let s: String = module.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("i3cm-{}", s.trim_matches('-'))
}

/// What `i3cm/module.ts` declares for module code: the operations in their order and, per
/// operation, who runs it (`before create ns:Type`, `schedule FREQ=…`).
#[derive(Debug, Default, PartialEq)]
pub struct ModuleCode {
    pub operations: Vec<String>,
    pub callers: std::collections::BTreeMap<String, Vec<String>>,
}

/// The source with `//` and `/* */` comments replaced by spaces (strings kept, escapes honoured),
/// so quotes, braces or `export` in comments do not count.
pub fn strip_comments(source: &str) -> String {
    let cs: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if matches!(c, '"' | '\'' | '`') {
            out.push(c);
            i += 1;
            while i < cs.len() {
                out.push(cs[i]);
                if cs[i] == '\\' && i + 1 < cs.len() {
                    out.push(cs[i + 1]);
                    i += 2;
                    continue;
                }
                i += 1;
                if cs[i - 1] == c {
                    break;
                }
            }
        } else if c == '/' && cs.get(i + 1) == Some(&'/') {
            while i < cs.len() && cs[i] != '\n' {
                out.push(' ');
                i += 1;
            }
        } else if c == '/' && cs.get(i + 1) == Some(&'*') {
            out.push_str("  ");
            i += 2;
            while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                out.push(if cs[i] == '\n' { '\n' } else { ' ' });
                i += 1;
            }
            if i < cs.len() {
                out.push_str("  ");
                i += 2;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// The source of one `export const <name>` up to the next `export` (or the end).
fn export_block<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(i) = source[from..].find("export const ") {
        let at = from + i + "export const ".len();
        let rest = &source[at..];
        let ident: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if ident == name {
            let end = rest[ident.len()..].find("export ").map(|j| at + ident.len() + j).unwrap_or(source.len());
            return Some(&source[at..end]);
        }
        from = at;
    }
    None
}

/// The `{ … }` items of a list (outermost braces after the first `[` behind `=`), strings skipped.
fn items(block: &str) -> Vec<&str> {
    let Some(eq) = block.find('=') else { return vec![] };
    let Some(open) = block[eq..].find('[').map(|i| eq + i) else { return vec![] };
    let mut out = vec![];
    let (mut depth, mut start, mut quote) = (0usize, 0usize, None::<char>);
    let mut escaped = false;
    for (i, c) in block[open..].char_indices().map(|(i, c)| (open + i, c)) {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if matches!(c, '"' | '\'' | '`') {
            quote = Some(c);
        } else if c == '{' {
            if depth == 0 {
                start = i;
            }
            depth += 1;
        } else if c == '}' && depth > 0 {
            depth -= 1;
            if depth == 0 {
                out.push(&block[start..=i]);
            }
        } else if c == ']' && depth == 0 {
            break;
        }
    }
    out
}

/// The string value of `key: "…"` in an item (any of the three quotes).
fn field(item: &str, key: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = item[from..].find(key) {
        let at = from + i;
        from = at + key.len();
        let before = item[..at].chars().next_back();
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let rest = item[from..].trim_start();
        let Some(rest) = rest.strip_prefix(':') else { continue };
        let rest = rest.trim_start();
        let Some(q) = rest.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else { continue };
        return rest[1..].find(q).map(|end| rest[1..1 + end].to_string());
    }
    None
}

/// Operations, hooks and schedules of `i3cm/module.ts`.
pub fn module_code(source: &str) -> ModuleCode {
    let source = &strip_comments(source);
    let mut code = ModuleCode::default();
    for item in export_block(source, "operations").map(items).unwrap_or_default() {
        if let Some(n) = field(item, "name") {
            if !code.operations.contains(&n) {
                code.operations.push(n);
            }
        }
    }
    for item in export_block(source, "hooks").map(items).unwrap_or_default() {
        let Some(op) = field(item, "op") else { continue };
        let on = field(item, "on").unwrap_or_default();
        let phase = field(item, "phase").unwrap_or_else(|| "after".into());
        let what = match (field(item, "filter"), field(item, "type"), field(item, "end")) {
            (Some(f), _, _) => f,
            (None, Some(t), Some(e)) => format!("{t}.{e}"),
            (None, Some(t), None) => t,
            _ => String::new(),
        };
        code.callers.entry(op).or_default().push(format!("hook: {phase} {on} {what}").trim_end().to_string());
    }
    for item in export_block(source, "schedules").map(items).unwrap_or_default() {
        let Some(op) = field(item, "op") else { continue };
        code.callers.entry(op).or_default().push(format!("schedule: {}", field(item, "rrule").unwrap_or_default()));
    }
    code
}

/// A Rust function name for an operation: `checkPath` becomes `op_check_path`.
pub fn op_fn(op: &str) -> String {
    let mut out = String::from("op_");
    for (i, c) in op.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    out
}

pub fn ops_rust(module: &str, code: &ModuleCode) -> Files {
    let name = crate_name(module);
    let ops: Vec<String> = if code.operations.is_empty() { vec!["hello".into()] } else { code.operations.clone() };
    let mut arms = String::new();
    let mut fns = String::new();
    let mut used = BTreeSet::new();
    for op in &ops {
        let mut f = op_fn(op);
        let base = f.clone();
        let mut n = 2;
        while !used.insert(f.clone()) {
            f = format!("{base}_{n}");
            n += 1;
        }
        arms.push_str(&format!("            \"{op}\" => {f}(conn, &p),\n"));
        let mut doc = format!("/// Operation `{op}`.");
        for c in code.callers.get(op).into_iter().flatten() {
            doc.push_str(&format!("\n/// Run by {c}."));
        }
        let body = if code.operations.is_empty() {
            "Ok(json!({ \"hello\": p[\"name\"].as_str().unwrap_or(\"world\"), \"me\": conn.me() }).to_string())".to_string()
        } else {
            "let _ = (conn, p);\n    Ok(\"{}\".into())".to_string()
        };
        fns.push_str(&format!("\n{doc}\nfn {f}(conn: &Connection, p: &Value) -> Result<String, String> {{\n    {body}\n}}\n"));
    }
    let cargo = format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"
license = "Apache-2.0"
publish = false

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
wit-bindgen = "0.63"
serde_json = "1"

[profile.release]
opt-level = "s"
lto = true
strip = true

[workspace]
"#
    );
    let lib = format!(
        r#"//! Operations and hooks of the module `{module}`: one WebAssembly component, operations
//! dispatched by name. Declare them in `i3cm/module.ts` (`operations`, `hooks`, `schedules`).

wit_bindgen::generate!({{ path: "wit", world: "module" }});

use serde_json::{{json, Value}};

struct Module;

/// Parameters as JSON (`null` if they do not parse).
pub fn params(text: &str) -> Value {{
    serde_json::from_str(text).unwrap_or(Value::Null)
}}

/// An error the kernel shows as `{{error_id, description, params, hint}}` with HTTP `status`
/// (400, 404, 409 or 422). Name the caller's next step in `hint`.
pub fn error(id: &str, description: &str, params: Value, hint: &str, status: u16) -> String {{
    json!({{ "error_id": id, "description": description, "params": params, "hint": hint, "status": status }}).to_string()
}}
{fns}
impl Guest for Module {{
    fn run(conn: &Connection, op: String, params_text: String) -> Result<String, String> {{
        let p = params(&params_text);
        match op.as_str() {{
{arms}            other => Err(error("{module}.unknown_operation", "unknown operation", json!({{ "op": other }}),
                "declare the operation in i3cm/module.ts and give it a branch here", 404)),
        }}
    }}
}}

export!(Module);

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn errors_are_json_objects() {{
        let e: Value = serde_json::from_str(&error("x.y", "d", json!({{ "a": 1 }}), "h", 409)).unwrap();
        assert_eq!(e["error_id"], "x.y");
        assert_eq!(e["status"], 409);
        assert_eq!(params("{{\"name\": \"n\"}}")["name"], "n");
        assert!(params("not json").is_null());
    }}
}}
"#
    );
    let readme = format!(
        r#"# Module code of `{module}`

Build the component and run it with a local kernel:

```sh
rustup target add wasm32-wasip2          # once
cargo test                                # unit tests on the host
cargo build --release --target wasm32-wasip2
mkdir -p ../modules && cp target/wasm32-wasip2/release/{lib}.wasm ../modules/{module}.wasm
```

`wit/module.wit` is the kernel's interface; take a newer copy from the kernel when it changes
(`i3cm scaffold ops --lang rust --force` rewrites the scaffold, so commit first).
"#,
        lib = name.replace('-', "_")
    );
    vec![
        ("ops/Cargo.toml".into(), cargo),
        ("ops/src/lib.rs".into(), lib),
        ("ops/wit/module.wit".into(), MODULE_WIT.to_string()),
        ("ops/README.md".into(), readme),
        ("ops/.gitignore".into(), "/target\n".into()),
    ]
}

/// Aspect names and the node types of each, read from the sources of `i3cm/aspects/`:
/// `aspect("name", …)` and quoted keys `"ns:Type":` after it.
pub fn aspects_in(source: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = vec![];
    let mut rest = source;
    while let Some(i) = rest.find("aspect(") {
        rest = &rest[i + 7..];
        let s = rest.trim_start();
        let Some(q) = s.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else { continue };
        let Some(end) = s[1..].find(q) else { continue };
        let name = s[1..1 + end].to_string();
        let body_end = rest.find("aspect(").unwrap_or(rest.len());
        let body = &rest[..body_end];
        let mut types = BTreeSet::new();
        let mut b = body;
        while let Some(j) = b.find('"') {
            let after = &b[j + 1..];
            let Some(k) = after.find('"') else { break };
            let key = &after[..k];
            let tail = after[k + 1..].trim_start();
            if tail.starts_with(':') && key.contains(':') && !key.contains(' ') && key.split(':').nth(1).is_some_and(|t| t.starts_with(|c: char| c.is_ascii_uppercase())) {
                types.insert(key.to_string());
            }
            b = &after[k + 1..];
        }
        out.push((name, types.into_iter().collect()));
    }
    out
}

/// Tag of the component `ui --code` writes: `<ns>-summary` with the module name as it is, because
/// tags of a module start with exactly `<ns>-` (typecat's `ui.tag_name`).
pub fn component_tag(module: &str) -> String {
    format!("{module}-summary")
}

pub fn ui(module: &str, aspects: &[(String, Vec<String>)], code: bool) -> Files {
    let tag = component_tag(module);
    let mut html = String::new();
    let mut first = true;
    for (aspect, types) in aspects {
        for t in types {
            let class = t.replace(':', "-").to_lowercase();
            let component = if code && first { format!("    <{tag}></{tag}>\n") } else { String::new() };
            first = false;
            html.push_str(&format!(
                "<template data-aspect=\"{aspect}\" data-type=\"{t}\">\n  <div class=\"{class}\">\n    <!-- <span data-label=\"key\"></span>: <span data-attr=\"key\"></span> for an attribute of the aspect -->\n    <div data-field=\"displayName\"></div>\n{component}  </div>\n</template>\n"
            ));
        }
    }
    if html.is_empty() {
        html.push_str("<!-- one <template data-aspect=\"…\" data-type=\"…\"> per node type of an aspect; see the kernel's docs/developer/ui.md -->\n");
    }
    let mut files = vec![(format!("i3cm/ui/{module}.html"), html)];
    if code {
        let words: String = tag.split(|c: char| !c.is_ascii_alphanumeric()).map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default() }).collect();
        let class = if words.starts_with(|c: char| c.is_ascii_digit()) { format!("M{words}") } else { words };
        files.push((format!("i3cm/ui/{module}.ts"), format!(
            r#"// Browser code of the module `{module}`: the entry the frame imports (see the kernel's docs/developer/ui.md).
// Imports: "@i3cm/ui" and this module's own files only; tags start with `{prefix}-`.
import {{ I3cmElement, el }} from "@i3cm/ui";

/** `<{tag}>`: one line about the object of the snippet it stands in. */
class {class} extends I3cmElement {{
  override update(): void {{
    const name = String(this.context?.attrs?.displayName ?? this.context?.id ?? "");
    this.replaceChildren(el("span", {{}}, name));
  }}
}}
customElements.define("{tag}", {class});
"#,
            prefix = module
        )));
    }
    files
}

/// Whether `name` can name a worker: lower case letters, digits and `-`, starting with a letter.
pub fn worker_name_ok(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && name.len() <= 64
}

/// A worker in `workers/<name>/` against `i3cm:worker`: it reads its input `content` and answers
/// its length as a metric. Packed with the kernel's `pack.mjs worker`.
pub fn worker_rust(name: &str) -> Files {
    let dir = format!("workers/{name}");
    let crate_ = format!("i3cm-worker-{name}");
    let lib = crate_.replace('-', "_");
    let cargo = format!(
        r#"[package]
name = "{crate_}"
version = "0.1.0"
edition = "2024"
license = "Apache-2.0"
publish = false

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
wit-bindgen = "0.63"
serde_json = "1"

[profile.release]
opt-level = "s"
lto = true
strip = true

[workspace]
"#
    );
    let json = format!(
        "{{\n  \"name\": \"{name}\",\n  \"version\": \"0.1.0\",\n  \"world\": \"i3cm:worker@0.1.0\",\n  \"description\": \"What {name} does\",\n  \"tools\": [],\n  \"inputs\": [\"content\"]\n}}\n"
    );
    let src = format!(
        r#"//! The worker `{name}`: reads the input `content` and reports its size. Replace `judge` with the
//! work; the worker sees no database, network or file system, only its host.

/// The verdict and metrics for an input, without the host (tested with `cargo test`).
pub fn judge(input: &[u8]) -> (&'static str, u64) {{
    if input.is_empty() {{ ("empty", 0) }} else {{ ("ok", input.len() as u64) }}
}}

#[cfg(target_arch = "wasm32")]
mod component {{
    wit_bindgen::generate!({{ path: "wit", world: "worker" }});

    use i3cm::worker::host;
    use i3cm::worker::types::Verdict;

    struct Worker;

    fn err(id: &str, description: &str, hint: &str) -> Error {{
        Error {{ error_id: id.into(), description: description.into(), hint: Some(hint.into()) }}
    }}

    /// The whole input, read in pieces of 1 MiB (the host gives at most 4 MiB per call).
    fn read_all(name: &str) -> Result<Vec<u8>, Error> {{
        let mut out = vec![];
        loop {{
            let b = host::read_input(name, out.len() as u64, 1 << 20)?;
            if b.is_empty() {{
                return Ok(out);
            }}
            out.extend_from_slice(&b);
        }}
    }}

    impl Guest for Worker {{
        fn run(_task: String, inputs: Vec<InputRef>) -> Result<Output, Error> {{
            if !inputs.iter().any(|i| i.name == "content") {{
                return Err(err("worker.bad_input", "the input `content` is missing", "hand the object's content as input `content`"));
            }}
            let (grade, size) = super::judge(&read_all("content")?);
            host::log(&format!("{name}: {{size}} bytes"));
            Ok(Output {{
                verdict: if grade == "ok" {{ Verdict::Ok }} else {{ Verdict::Empty }},
                texts: vec![],
                blobs: vec![],
                metrics: vec![("bytes".into(), size)],
                note: None,
                tool_version: Some(concat!("{name} ", env!("CARGO_PKG_VERSION")).into()),
            }})
        }}
    }}

    export!(Worker);
}}

#[cfg(test)]
mod tests {{
    #[test]
    fn judges_empty_and_filled_inputs() {{
        assert_eq!(super::judge(b""), ("empty", 0));
        assert_eq!(super::judge(b"abc"), ("ok", 3));
    }}
}}
"#
    );
    let readme = format!(
        r#"# Worker `{name}`

```sh
rustup target add wasm32-wasip2          # once
cargo test                                # unit tests on the host
cargo build --release --target wasm32-wasip2
node $KERNEL/tools/typecat/pack.mjs worker . --wasm target/wasm32-wasip2/release/{lib}.wasm --out dist [--key signing.pem]
```

`worker.json` names the inputs (`content` is the object's content, other names are its texts) and
the tools the worker runs (empty: it also runs as a preview in the kernel). `wit/worker.wit` is the
kernel's interface; see the kernel's docs/developer/workers.md.
"#
    );
    vec![
        (format!("{dir}/Cargo.toml"), cargo),
        (format!("{dir}/worker.json"), json),
        (format!("{dir}/src/lib.rs"), src),
        (format!("{dir}/wit/worker.wit"), WORKER_WIT.to_string()),
        (format!("{dir}/README.md"), readme),
        (format!("{dir}/.gitignore"), "/target\n/dist\n".into()),
    ]
}

/// Write files below `root`; refuses existing files unless `force`. Returns the written paths.
pub fn write(root: &Path, files: &Files, force: bool) -> Result<Vec<PathBuf>, String> {
    if !force {
        let existing: Vec<String> = files.iter().filter(|(p, _)| root.join(p).exists()).map(|(p, _)| p.clone()).collect();
        if !existing.is_empty() {
            return Err(format!("exists already (use --force to overwrite): {}", existing.join(", ")));
        }
    }
    let mut out = vec![];
    for (p, content) in files {
        let target = root.join(p);
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&target, content).map_err(|e| format!("{}: {e}", target.display()))?;
        out.push(target);
    }
    Ok(out)
}

/// Sources of all `.ts` files below `i3cm/aspects/`.
pub fn aspect_sources(repo: &Path) -> String {
    let mut all = String::new();
    let mut stack = vec![repo.join("i3cm").join("aspects")];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for p in paths {
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "ts") {
                all.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
                all.push('\n');
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_names() {
        assert_eq!(crate_name("studio"), "i3cm-studio");
        assert_eq!(crate_name("Mein_Verein"), "i3cm-mein-verein");
    }

    #[test]
    fn rust_scaffold_uses_the_kernel_wit() {
        let files = ops_rust("demo", &ModuleCode::default());
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["ops/Cargo.toml", "ops/src/lib.rs", "ops/wit/module.wit", "ops/README.md", "ops/.gitignore"]);
        assert!(files[0].1.contains("name = \"i3cm-demo\""));
        assert!(files[1].1.contains("world: \"module\"") && files[1].1.contains("demo.unknown_operation"));
        assert!(files[2].1.contains("world module"));
        assert!(files[3].1.contains("i3cm_demo.wasm") && files[3].1.contains("../modules/demo.wasm"));
        assert!(files[1].1.contains("\"hello\" => op_hello(conn, &p),"));
    }

    const MODULE_TS: &str = r#"
import type { OperationDef, HookDef, ScheduleDef } from "@i3cm/lib";
export const module = { name: "lend", requires: ["base"] };
export const profiles = [ { name: "notAnOperation", rights: [] } ];
export const operations: OperationDef[] = [ { name: "checkLoan" }, { name: 'remind', impersonates: ["system"] }, { name: "checkLoan" } ];
export const hooks: HookDef[] = [
  { type: "lend:Loan", on: "create", phase: "before", op: "checkLoan" },
  { filter: "@late", on: "enter", op: "remind" },
  { type: "lend:Loan", on: "link", end: "item", phase: "commit", op: "checkLoan" },
];
export const schedules: ScheduleDef[] = [ { op: "remind", rrule: "FREQ=DAILY;BYHOUR=7" } ];
"#;

    #[test]
    fn module_code_from_module_ts() {
        let code = module_code(MODULE_TS);
        assert_eq!(code.operations, ["checkLoan", "remind"]);
        assert_eq!(code.callers["checkLoan"], ["hook: before create lend:Loan", "hook: commit link lend:Loan.item"]);
        assert_eq!(code.callers["remind"], ["hook: after enter @late", "schedule: FREQ=DAILY;BYHOUR=7"]);
        assert_eq!(module_code("export const module = { name: \"x\" };"), ModuleCode::default());
        let commented = r#"
// export const operations = [ { name: "old" } ];
export const operations: OperationDef[] = [
  { name: "a" }, // the user's check: { name: "b" }
  /* { name: "c" } */ { name: "d\\" },
  { name: "e" },
];
export const hooks = [ { type: "x:Y", on: "create", op: "a" } ]; // "export const hooks"
"#;
        let code = module_code(commented);
        assert_eq!(code.operations, ["a", "d\\\\", "e"]);
        assert_eq!(code.callers["a"], ["hook: after create x:Y"]);
        assert_eq!(strip_comments("a // b\nc /* d\ne */ f \"//x\""), "a     \nc     \n     f \"//x\"");
        assert_eq!(op_fn("checkLoan"), "op_check_loan");
        assert_eq!(op_fn("x-y"), "op_x_y");
    }

    #[test]
    fn rust_scaffold_has_a_branch_per_operation() {
        let files = ops_rust("lend", &module_code(MODULE_TS));
        let lib = &files[1].1;
        assert!(lib.contains("\"checkLoan\" => op_check_loan(conn, &p),"));
        assert!(lib.contains("\"remind\" => op_remind(conn, &p),"));
        assert!(lib.contains("/// Run by hook: before create lend:Loan."));
        assert!(lib.contains("/// Run by schedule: FREQ=DAILY;BYHOUR=7."));
        assert!(!lib.contains("op_hello"));
        let clash = ops_rust("x", &module_code("export const operations = [ { name: \"checkPath\" }, { name: \"check_path\" } ];"));
        assert!(clash[1].1.contains("\"checkPath\" => op_check_path(conn, &p),") && clash[1].1.contains("\"check_path\" => op_check_path_2(conn, &p),"));
        assert!(lib.contains("\"status\": status"));
    }

    #[test]
    fn aspects_and_node_types_from_sources() {
        let src = r#"
import { aspect } from "@i3cm/lib";
export const loans = aspect("loans", {
  entry: { type: "lend:Loan", groupBy: ["due"] },
  nodes: {
    "lend:Loan": { attributes: { due: "due" }, subNodes: { items: { path: "item" } } },
    "lend:Item": { attributes: { title: "title" } },
  },
});
export const people = aspect('people', { entry: { type: "base:Person" }, nodes: { "base:Person": {} } });
"#;
        assert_eq!(aspects_in(src), vec![
            ("loans".to_string(), vec!["lend:Item".to_string(), "lend:Loan".to_string()]),
            ("people".to_string(), vec!["base:Person".to_string()]),
        ]);
    }

    #[test]
    fn ui_templates_per_aspect_and_type() {
        let files = ui("lend", &[("loans".into(), vec!["lend:Loan".into()])], false);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "i3cm/ui/lend.html");
        assert!(files[0].1.contains("<template data-aspect=\"loans\" data-type=\"lend:Loan\">"));
        assert!(!files[0].1.contains("lend-summary"));
        assert!(ui("lend", &[], false)[0].1.starts_with("<!--"));
    }

    #[test]
    fn ui_with_code_adds_the_entry_and_uses_its_component_once() {
        let files = ui("lend", &[("loans".into(), vec!["lend:Item".into(), "lend:Loan".into()])], true);
        assert_eq!(files.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["i3cm/ui/lend.html", "i3cm/ui/lend.ts"]);
        assert_eq!(files[0].1.matches("<lend-summary></lend-summary>").count(), 1);
        assert!(files[1].1.contains("customElements.define(\"lend-summary\", LendSummary);"));
        assert!(files[1].1.contains("from \"@i3cm/ui\""));
        assert_eq!(component_tag("mein_verein"), "mein_verein-summary");
        assert!(ui("2do", &[], true)[1].1.contains("class M2doSummary extends I3cmElement"));
    }

    #[test]
    fn group_tabs_are_no_node_types() {
        let src = r#"export const a = aspect("loans", { entry: { type: "lend:Loan", groupBy: ["status"],
          groupTabs: { open: { path: "items", columns: { "due": "due" } } } }, nodes: { "lend:Loan": {} } });"#;
        assert_eq!(aspects_in(src), vec![("loans".to_string(), vec!["lend:Loan".to_string()])]);
    }

    #[test]
    fn worker_scaffold() {
        assert!(worker_name_ok("ocr-pages2") && !worker_name_ok("Ocr") && !worker_name_ok("2x") && !worker_name_ok("a/b") && !worker_name_ok(""));
        let files = worker_rust("count");
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["workers/count/Cargo.toml", "workers/count/worker.json", "workers/count/src/lib.rs",
            "workers/count/wit/worker.wit", "workers/count/README.md", "workers/count/.gitignore"]);
        let json: serde_json::Value = serde_json::from_str(&files[1].1).unwrap();
        assert_eq!(json["world"], "i3cm:worker@0.1.0");
        assert_eq!(json["name"], "count");
        assert!(files[2].1.contains("world: \"worker\""));
        assert!(files[3].1.contains("package i3cm:worker@"));
        assert!(files[4].1.contains("i3cm_worker_count.wasm"));
    }

    #[test]
    fn write_refuses_existing_files() {
        let root = std::env::temp_dir().join(format!("i3cm-scaffold-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let files: Files = vec![("a/b.txt".into(), "1".into())];
        assert_eq!(write(&root, &files, false).unwrap().len(), 1);
        assert!(write(&root, &files, false).unwrap_err().contains("a/b.txt"));
        write(&root, &vec![("a/b.txt".into(), "2".into())], true).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("a/b.txt")).unwrap(), "2");
        std::fs::remove_dir_all(&root).unwrap();
    }
}

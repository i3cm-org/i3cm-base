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
    let s: String = module
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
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

/// Characters of `src` outside string literals, each with its byte offset and the nesting depth of
/// `()`, `[]` and `{}` (for an opening bracket the depth outside it, for a closing one as well).
fn outside_strings(src: &str) -> Vec<(usize, char, usize)> {
    let (mut out, mut depth, mut quote, mut escaped) = (vec![], 0usize, None::<char>, false);
    for (i, c) in src.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '(' | '[' | '{' => {
                out.push((i, c, depth));
                depth += 1;
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                out.push((i, c, depth));
            }
            _ => out.push((i, c, depth)),
        }
    }
    out
}

fn ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// The source of one `export const <name>` up to the next `export` at the top level (or the end);
/// `export` inside strings or nested code does not count. Comments must be stripped first.
fn export_block<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let starts: Vec<usize> = outside_strings(source)
        .into_iter()
        .filter(|&(i, c, d)| {
            d == 0
                && c == 'e'
                && source[i..].starts_with("export")
                && !source[..i].chars().next_back().is_some_and(ident_char)
                && !source[i + 6..].chars().next().is_some_and(ident_char)
        })
        .map(|(i, _, _)| i)
        .collect();
    for (k, &at) in starts.iter().enumerate() {
        let rest = source[at + 6..].trim_start();
        let Some(rest) = rest.strip_prefix("const") else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let ident: String = rest
            .trim_start()
            .chars()
            .take_while(|&c| ident_char(c))
            .collect();
        if ident == name {
            let end = starts.get(k + 1).copied().unwrap_or(source.len());
            return Some(&source[at..end]);
        }
    }
    None
}

/// The `{ … }` items of the list a block assigns (`= [ … ]`), at the list's own level only.
fn items(block: &str) -> Vec<&str> {
    let scan = outside_strings(block);
    let Some(eq) = scan.iter().position(|&(_, c, d)| c == '=' && d == 0) else {
        return vec![];
    };
    let Some(open) = scan[eq..]
        .iter()
        .position(|&(_, c, d)| c == '[' && d == 0)
        .map(|k| eq + k)
    else {
        return vec![];
    };
    let mut out = vec![];
    let mut start = None;
    for &(i, c, d) in &scan[open + 1..] {
        match (c, d) {
            (']', 0) => break,
            ('{', 1) => start = Some(i),
            ('}', 1) => {
                if let Some(s) = start.take() {
                    out.push(&block[s..=i]);
                }
            }
            _ => {}
        }
    }
    out
}

/// A string literal at the start of `s` (any of the three quotes), with escapes decoded.
fn string_literal(s: &str) -> Option<String> {
    let mut cs = s.chars();
    let q = cs.next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    let mut out = String::new();
    while let Some(c) = cs.next() {
        match c {
            '\\' => match cs.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                x => out.push(x),
            },
            c if c == q => return Some(out),
            c => out.push(c),
        }
    }
    None
}

/// The string value of `key: "…"` among the item's own keys (not those of nested objects).
fn field(item: &str, key: &str) -> Option<String> {
    for (i, c, d) in outside_strings(item) {
        if d != 1 || !c.is_ascii_alphabetic() || !item[i..].starts_with(key) {
            continue;
        }
        if item[..i].chars().next_back().is_some_and(ident_char)
            || item[i + key.len()..].chars().next().is_some_and(ident_char)
        {
            continue;
        }
        let Some(rest) = item[i + key.len()..].trim_start().strip_prefix(':') else {
            continue;
        };
        return string_literal(rest.trim_start());
    }
    None
}

/// Whether `name` can name a module in a scaffold: a letter, then letters, digits, `_` or `-`, at
/// most 64 characters; so it is safe in paths, tags and generated code.
pub fn module_name_ok(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && name.len() <= 64
}

/// Whether `op` can name an operation in generated code: a letter or `_`, then letters, digits,
/// `_` or `-`, at most 64 characters.
pub fn operation_name_ok(op: &str) -> bool {
    op.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && op
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && op.len() <= 64
}

/// Text for a `///` comment: control characters (line breaks included) become spaces.
fn comment_text(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Operations, hooks and schedules of `i3cm/module.ts`.
pub fn module_code(source: &str) -> ModuleCode {
    let source = &strip_comments(source);
    let mut code = ModuleCode::default();
    for item in export_block(source, "operations")
        .map(items)
        .unwrap_or_default()
    {
        if let Some(n) = field(item, "name") {
            if !code.operations.contains(&n) {
                code.operations.push(n);
            }
        }
    }
    for item in export_block(source, "hooks").map(items).unwrap_or_default() {
        let Some(op) = field(item, "op") else {
            continue;
        };
        let on = field(item, "on").unwrap_or_default();
        let phase = field(item, "phase").unwrap_or_else(|| "after".into());
        let what = match (
            field(item, "filter"),
            field(item, "type"),
            field(item, "end"),
        ) {
            (Some(f), _, _) => f,
            (None, Some(t), Some(e)) => format!("{t}.{e}"),
            (None, Some(t), None) => t,
            _ => String::new(),
        };
        code.callers
            .entry(op)
            .or_default()
            .push(format!("hook: {phase} {on} {what}").trim_end().to_string());
    }
    for item in export_block(source, "schedules")
        .map(items)
        .unwrap_or_default()
    {
        let Some(op) = field(item, "op") else {
            continue;
        };
        code.callers.entry(op).or_default().push(format!(
            "schedule: {}",
            field(item, "rrule").unwrap_or_default()
        ));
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
    let ops: Vec<String> = if code.operations.is_empty() {
        vec!["hello".into()]
    } else {
        code.operations.clone()
    };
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
        arms.push_str(&format!("            {op:?} => {f}(conn, &p),\n"));
        let mut doc = format!("/// Operation `{}`.", comment_text(op));
        for c in code.callers.get(op).into_iter().flatten() {
            doc.push_str(&format!("\n/// Run by {}.", comment_text(c)));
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
        let Some(q) = s.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else {
            continue;
        };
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
            if tail.starts_with(':')
                && key.contains(':')
                && !key.contains(' ')
                && key
                    .split(':')
                    .nth(1)
                    .is_some_and(|t| t.starts_with(|c: char| c.is_ascii_uppercase()))
            {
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

/// Text for an HTML attribute value in double quotes.
fn html_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&#39;")
}

/// A CSS class for a type: `lend:Loan` becomes `lend-loan`; anything but letters, digits, `_` and `-`
/// becomes `-`.
fn type_class(t: &str) -> String {
    t.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

pub fn ui(module: &str, aspects: &[(String, Vec<String>)], code: bool) -> Files {
    let tag = component_tag(module);
    let mut html = String::new();
    let mut first = true;
    for (aspect, types) in aspects {
        for t in types {
            let class = type_class(t);
            let (aspect, t) = (html_attr(aspect), html_attr(t));
            let component = if code && first {
                format!("    <{tag}></{tag}>\n")
            } else {
                String::new()
            };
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
        let words: String = tag
            .split(|c: char| !c.is_ascii_alphanumeric())
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                    .unwrap_or_default()
            })
            .collect();
        let class = if words.starts_with(|c: char| c.is_ascii_digit()) {
            format!("M{words}")
        } else {
            words
        };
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
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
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

/// Most bytes of one input the worker reads; a larger input is refused.
pub const MAX_INPUT: u64 = 64 << 20;
/// Most calls to read one input.
pub const MAX_READS: u32 = 4096;
/// Bytes asked for per call (the host gives at most 4 MiB per call).
pub const PIECE: u32 = 1 << 20;

/// Why reading an input stopped.
#[derive(Debug, PartialEq)]
pub enum ReadError<E> {{
    Host(E),
    TooLarge,
    TooManyReads,
}}

/// The whole input, read piece by piece with `read(offset, length)` until an empty piece. Stops at
/// [`MAX_INPUT`] bytes or [`MAX_READS`] calls, so a host that ignores the offset cannot keep the
/// worker reading or growing.
pub fn read_all<E>(mut read: impl FnMut(u64, u32) -> Result<Vec<u8>, E>) -> Result<Vec<u8>, ReadError<E>> {{
    let mut out = Vec::new();
    for _ in 0..MAX_READS {{
        let piece = read(out.len() as u64, PIECE).map_err(ReadError::Host)?;
        if piece.is_empty() {{
            return Ok(out);
        }}
        if (out.len() + piece.len()) as u64 > MAX_INPUT {{
            return Err(ReadError::TooLarge);
        }}
        out.extend_from_slice(&piece);
    }}
    Err(ReadError::TooManyReads)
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

    /// The whole input `name` (see [`super::read_all`] for the limits).
    fn read_input(name: &str) -> Result<Vec<u8>, Error> {{
        super::read_all(|offset, len| host::read_input(name, offset, len)).map_err(|e| match e {{
            super::ReadError::Host(e) => e,
            super::ReadError::TooLarge => err("worker.input_too_large", "the input is larger than the worker reads", "raise MAX_INPUT in src/lib.rs if larger inputs are expected"),
            super::ReadError::TooManyReads => err("worker.input_unreadable", "the input did not end within the most reads", "the host answered without reaching the end of the input"),
        }})
    }}

    impl Guest for Worker {{
        fn run(_task: String, inputs: Vec<InputRef>) -> Result<Output, Error> {{
            if !inputs.iter().any(|i| i.name == "content") {{
                return Err(err("worker.bad_input", "the input `content` is missing", "hand the object's content as input `content`"));
            }}
            let (grade, size) = super::judge(&read_input("content")?);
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

    #[test]
    fn reads_an_input_in_pieces() {{
        let data = vec![7u8; 3 * super::PIECE as usize + 5];
        let got = super::read_all::<()>(|o, n| Ok(data.iter().skip(o as usize).take(n as usize).copied().collect()));
        assert_eq!(got.unwrap().len(), data.len());
    }}

    #[test]
    fn a_host_that_ignores_the_offset_cannot_keep_it_reading() {{
        // whole pieces: the size limit ends it
        assert_eq!(super::read_all::<()>(|_, n| Ok(vec![1; n as usize])), Err(super::ReadError::TooLarge));
        // one byte at a time: the limit of reads ends it
        assert_eq!(super::read_all::<()>(|_, _| Ok(vec![1])), Err(super::ReadError::TooManyReads));
    }}
}}
"#
    );
    let readme = format!(
        r#"# Worker `{name}`

`$KERNEL` is a checkout of the i3cm kernel (`i3cm-org/i3cm-base`) with `npm ci` run once in
`tools/typecat`.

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

pub const USAGE: &str =
    "usage: i3cm scaffold ops --lang rust | ui [--code] | worker --lang rust NAME [--force]";

/// What `i3cm scaffold` is asked to write.
#[derive(Debug, PartialEq)]
pub enum Kind {
    Ops,
    Ui { code: bool },
    Worker { name: String },
}

#[derive(Debug, PartialEq)]
pub struct Args {
    pub kind: Kind,
    pub force: bool,
}

/// The arguments after `scaffold`: the kind first, then `--lang L` (ops and worker), `--code` (ui),
/// one `NAME` (worker) and `--force`, in any order.
pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let kind = args.first().map(String::as_str);
    let (mut lang, mut code, mut force, mut names) = (None, false, false, vec![]);
    let mut rest = args.iter().skip(1);
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--force" => force = true,
            "--code" if kind == Some("ui") => code = true,
            "--lang" if matches!(kind, Some("ops" | "worker")) => match rest.next() {
                Some(l) if !l.starts_with('-') => lang = Some(l.clone()),
                _ => {
                    return Err(format!(
                        "--lang needs a language (known: {})",
                        LANGUAGES.join(" ")
                    ));
                }
            },
            name if kind == Some("worker") && !name.starts_with('-') => {
                names.push(name.to_string())
            }
            bad => return Err(format!("unknown option {bad}; {USAGE}")),
        }
    }
    let check_lang = |what: &str| match lang.as_deref() {
        Some(l) if LANGUAGES.contains(&l) => Ok(()),
        Some(l) => Err(format!(
            "unknown language {l} for {what} (known: {})",
            LANGUAGES.join(" ")
        )),
        None => Err(format!(
            "--lang is required (known: {})",
            LANGUAGES.join(" ")
        )),
    };
    let kind = match kind {
        Some("ops") => {
            check_lang("ops")?;
            Kind::Ops
        }
        Some("ui") => Kind::Ui { code },
        Some("worker") => {
            check_lang("worker")?;
            let [name] = names.as_slice() else {
                return Err(USAGE.into());
            };
            if !worker_name_ok(name) {
                return Err(format!(
                    "{name}: a worker name has lower case letters, digits and -, and starts with a letter"
                ));
            }
            Kind::Worker { name: name.clone() }
        }
        _ => return Err(USAGE.into()),
    };
    Ok(Args { kind, force })
}

/// Write files below `root`; refuses existing files unless `force`. Returns the written paths.
pub fn write(root: &Path, files: &Files, force: bool) -> Result<Vec<PathBuf>, String> {
    for (p, _) in files {
        let inside = !p.is_empty()
            && !p.starts_with('/')
            && !p.contains('\\')
            && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..");
        if !inside {
            return Err(format!("{p}: not a path inside the repository"));
        }
        crate::studio::no_symlinks(root, p)?;
    }
    if !force {
        let existing: Vec<String> = files
            .iter()
            .filter(|(p, _)| root.join(p).exists())
            .map(|(p, _)| p.clone())
            .collect();
        if !existing.is_empty() {
            return Err(format!(
                "exists already (use --force to overwrite): {}",
                existing.join(", ")
            ));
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
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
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
        assert_eq!(
            paths,
            [
                "ops/Cargo.toml",
                "ops/src/lib.rs",
                "ops/wit/module.wit",
                "ops/README.md",
                "ops/.gitignore"
            ]
        );
        assert!(files[0].1.contains("name = \"i3cm-demo\""));
        assert!(
            files[1].1.contains("world: \"module\"")
                && files[1].1.contains("demo.unknown_operation")
        );
        assert!(files[2].1.contains("world module"));
        assert!(
            files[3].1.contains("i3cm_demo.wasm") && files[3].1.contains("../modules/demo.wasm")
        );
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
        assert_eq!(
            code.callers["checkLoan"],
            [
                "hook: before create lend:Loan",
                "hook: commit link lend:Loan.item"
            ]
        );
        assert_eq!(
            code.callers["remind"],
            ["hook: after enter @late", "schedule: FREQ=DAILY;BYHOUR=7"]
        );
        assert_eq!(
            module_code("export const module = { name: \"x\" };"),
            ModuleCode::default()
        );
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
        assert_eq!(code.operations, ["a", "d\\", "e"]);
        assert_eq!(code.callers["a"], ["hook: after create x:Y"]);
        assert_eq!(
            strip_comments("a // b\nc /* d\ne */ f \"//x\""),
            "a     \nc     \n     f \"//x\""
        );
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
        let clash = ops_rust(
            "x",
            &module_code(
                "export const operations = [ { name: \"checkPath\" }, { name: \"check_path\" } ];",
            ),
        );
        assert!(
            clash[1]
                .1
                .contains("\"checkPath\" => op_check_path(conn, &p),")
                && clash[1]
                    .1
                    .contains("\"check_path\" => op_check_path_2(conn, &p),")
        );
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
        assert_eq!(
            aspects_in(src),
            vec![
                (
                    "loans".to_string(),
                    vec!["lend:Item".to_string(), "lend:Loan".to_string()]
                ),
                ("people".to_string(), vec!["base:Person".to_string()]),
            ]
        );
    }

    #[test]
    fn ui_templates_per_aspect_and_type() {
        let files = ui("lend", &[("loans".into(), vec!["lend:Loan".into()])], false);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "i3cm/ui/lend.html");
        assert!(
            files[0]
                .1
                .contains("<template data-aspect=\"loans\" data-type=\"lend:Loan\">")
        );
        assert!(!files[0].1.contains("lend-summary"));
        assert!(ui("lend", &[], false)[0].1.starts_with("<!--"));
    }

    #[test]
    fn ui_with_code_adds_the_entry_and_uses_its_component_once() {
        let files = ui(
            "lend",
            &[("loans".into(), vec!["lend:Item".into(), "lend:Loan".into()])],
            true,
        );
        assert_eq!(
            files.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
            ["i3cm/ui/lend.html", "i3cm/ui/lend.ts"]
        );
        assert_eq!(
            files[0].1.matches("<lend-summary></lend-summary>").count(),
            1
        );
        assert!(
            files[1]
                .1
                .contains("customElements.define(\"lend-summary\", LendSummary);")
        );
        assert!(files[1].1.contains("from \"@i3cm/ui\""));
        assert_eq!(component_tag("my_club"), "my_club-summary");
        assert!(
            ui("2do", &[], true)[1]
                .1
                .contains("class M2doSummary extends I3cmElement")
        );
    }

    #[test]
    fn group_tabs_are_no_node_types() {
        let src = r#"export const a = aspect("loans", { entry: { type: "lend:Loan", groupBy: ["status"],
          groupTabs: { open: { path: "items", columns: { "due": "due" } } } }, nodes: { "lend:Loan": {} } });"#;
        assert_eq!(
            aspects_in(src),
            vec![("loans".to_string(), vec!["lend:Loan".to_string()])]
        );
    }

    #[test]
    fn module_ts_parser_keeps_to_its_level() {
        let src = r#"
export const module = { name: "lend", note: "export const operations = [ { name: 'fake' } ]" };
export const operations: OperationDef[] = [
  { name: "a", meta: { name: "nested" } },
  { impersonates: ["system"], name: "b" },
  { name: "c\"d" },
];
export const hooks = [ { type: "x:Y", on: "create", op: "a", extra: { op: "b" } } ];
export const schedules = [ { op: "b", rrule: "FREQ=DAILY\nINJECTED" } ];
"#;
        let code = module_code(src);
        assert_eq!(code.operations, ["a", "b", "c\"d"]);
        assert_eq!(code.callers["a"], ["hook: after create x:Y"]);
        assert_eq!(code.callers["b"], ["schedule: FREQ=DAILY\nINJECTED"]);
        // line breaks never leave a doc comment; literals are escaped
        let lib = &ops_rust(
            "lend",
            &ModuleCode {
                operations: vec!["b".into()],
                callers: code.callers.clone(),
            },
        )[1]
        .1;
        assert!(lib.contains("/// Run by schedule: FREQ=DAILY INJECTED."));
        assert!(!lib.contains("\nINJECTED"));
    }

    #[test]
    fn names_for_generated_code() {
        for ok in ["lend", "my_club", "a-b", "Tasks2"] {
            assert!(module_name_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "../../x",
            "a/b",
            "a b",
            "1x",
            "x\"y",
            "a\nb",
            &"a".repeat(65),
        ] {
            assert!(!module_name_ok(bad), "{bad:?}");
        }
        assert!(
            operation_name_ok("checkPath") && operation_name_ok("_x") && operation_name_ok("a-b")
        );
        for bad in ["", "a\"); evil(); (\"", "a b", "a\nb", "1x"] {
            assert!(!operation_name_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn write_stays_inside_the_repository() {
        let root =
            std::env::temp_dir().join(format!("i3cm-scaffold-inside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for bad in ["../x", "/etc/x", "a//b", "./a", "a\\b", ""] {
            assert!(
                write(&root, &vec![(bad.to_string(), "1".into())], true)
                    .unwrap_err()
                    .contains("inside"),
                "{bad}"
            );
        }
        assert!(
            write(
                &root,
                &vec![("ops/.gitignore".into(), "/target\n".into())],
                false
            )
            .is_ok()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn arguments() {
        let a = |s: &str| parse_args(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
        assert_eq!(
            a("ops --lang rust").unwrap(),
            Args {
                kind: Kind::Ops,
                force: false
            }
        );
        assert_eq!(
            a("ops --force --lang rust").unwrap(),
            Args {
                kind: Kind::Ops,
                force: true
            }
        );
        assert_eq!(
            a("ui --code").unwrap(),
            Args {
                kind: Kind::Ui { code: true },
                force: false
            }
        );
        assert_eq!(
            a("ui").unwrap(),
            Args {
                kind: Kind::Ui { code: false },
                force: false
            }
        );
        assert_eq!(
            a("worker count --lang rust --force").unwrap(),
            Args {
                kind: Kind::Worker {
                    name: "count".into()
                },
                force: true
            }
        );
        assert!(a("ops").unwrap_err().contains("--lang is required"));
        assert!(a("ops --lang go").unwrap_err().contains("unknown language"));
        assert!(
            a("worker --lang --force x")
                .unwrap_err()
                .contains("needs a language")
        );
        assert!(a("worker --lang rust").is_err() && a("worker --lang rust a b").is_err());
        assert!(
            a("worker --lang rust ../x")
                .unwrap_err()
                .contains("worker name")
        );
        assert!(
            a("ops --lang rust --code")
                .unwrap_err()
                .contains("unknown option")
        );
        assert!(a("ui name").unwrap_err().contains("unknown option"));
        assert!(a("").is_err() && a("other").is_err());
    }

    #[test]
    fn ui_scaffold_escapes_names_in_html() {
        let html = &ui(
            "lend",
            &[(
                "x\"><script>a</script>".into(),
                vec!["lend:Lo\"an<b>".into()],
            )],
            false,
        )[0]
        .1;
        assert!(
            !html.contains("<script>") && !html.contains("<b>"),
            "{html}"
        );
        assert!(
            html.contains("data-aspect=\"x&quot;&gt;&lt;script&gt;a&lt;/script&gt;\""),
            "{html}"
        );
        assert!(
            html.contains("data-type=\"lend:Lo&quot;an&lt;b&gt;\""),
            "{html}"
        );
        assert!(html.contains("<div class=\"lend-lo-an-b-\">"), "{html}");
    }

    #[test]
    fn worker_reads_its_input_within_limits() {
        let src = &worker_rust("count")[2].1;
        for needle in [
            "pub const MAX_INPUT",
            "pub const MAX_READS",
            "pub fn read_all",
            "ReadError::TooLarge",
            "ReadError::TooManyReads",
            "fn a_host_that_ignores_the_offset_cannot_keep_it_reading",
        ] {
            assert!(src.contains(needle), "{needle}");
        }
    }

    #[test]
    fn worker_scaffold() {
        assert!(
            worker_name_ok("ocr-pages2")
                && !worker_name_ok("Ocr")
                && !worker_name_ok("2x")
                && !worker_name_ok("a/b")
                && !worker_name_ok("")
        );
        let files = worker_rust("count");
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "workers/count/Cargo.toml",
                "workers/count/worker.json",
                "workers/count/src/lib.rs",
                "workers/count/wit/worker.wit",
                "workers/count/README.md",
                "workers/count/.gitignore"
            ]
        );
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

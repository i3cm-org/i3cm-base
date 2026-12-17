//! `i3cm`: one program, the role follows the name it is called by.
//!
//! * `grep`, `ls`, `cat`, … (via links first in `PATH`): on paths in a i3cm mount the tool
//!   calls the server directly; on other paths it hands over to the next program of that name
//!   in `PATH`.
//! * `i3cm-grep`, `i3cm-ls`, …: without a mount, on tree paths (`/mail:mailbox/…`), relative
//!   to `I3CM_PWD` (default `/`).
//! * `i3cm-init`: store server, tenant and token. `i3cm-mount`: mount read-only (FUSE).
//! * `i3cm links <dir>`: create the links for all names in `<dir>`.
//! * `i3cm-cd <path>`: remember the working path of the `i3cm-*` tools for this shell session.
//! * `sort`, `uniq`, `cut`: run here as usual; files in a mount are fetched in one request.
//! * `i3cm config`: every setting with its source. `i3cm --version`: version and revision.
//! * `i3cm default-views <id>… [--all] [--aspect A]`: the default views of objects (JSON, as
//!   `POST /v1/objects/default-views`). `i3cm search <words>… [--all] [--limit N]`: the hits of
//!   the full-text search with their default-view entries.
//! * `i3cm studio load|save|status [--force]`: the module repository's `i3cm/` and its copy in a
//!   development tenant (no merging; refuses to throw away changes of the other side).
//!   `i3cm studio register --tenant NAME`: server and tenant of this repository in
//!   `.i3cm/studio.toml`. `i3cm -C <path> studio|scaffold …` starts in `<path>` (as git does).
//! * `i3cm scaffold ops --lang rust | ui [--code] | worker --lang rust NAME [--force]`: frames for
//!   the IDE in the module repository.
//! * `i3cm claim new --out FILE`: a secret for the administrator of a tenant the operator creates
//!   (written to FILE with mode 0600, never overwritten); prints its SHA-256, which goes to the
//!   operator as `adminClaim`.
//! * `i3cm showpane <agent-account-id>`: a snapshot of the agent's pane (`GET /v1/agents/{a}/pane`);
//!   prints the answer's `text`, or the answer as JSON. `i3cm sendkeys <agent-account-id> [--enter]
//!   [--] <input>|-`: types into the pane (`POST /v1/agents/{a}/pane/keys`), `-` reads the input
//!   from standard input; every input stands word for word in the audit trail.
//! * `i3cm op <module> <operation> [--param k=v]… [--json -|<file>] [--idempotency-key K]`: runs
//!   a module operation (`POST /v1/modules/{m}/ops/{op}`) with the caller's own token and prints
//!   the answer as JSON on standard output, the only place a secret answer goes.

use i3cm_cli::{api, config, fuse, scaffold, studio};
use i3cm_tools::{Call, TOOLS, Tool, join, parse, render};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::exit;

const MOUNT_TYPE: &str = "fuse.i3cm";
const MOUNT_SOURCE: &str = "i3cm";
/// Programs that run here on fetched data (not on the server).
const LOCAL: &[&str] = &["sort", "uniq", "cut"];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let name =
        Path::new(args.first().map(|s| s.as_str()).unwrap_or("i3cm")).file_name().and_then(|s| s.to_str()).unwrap_or("i3cm").to_string();
    let code = match name.as_str() {
        "i3cm-init" => init(&args[1..]),
        "i3cm-mount" => mount(&args[1..]),
        "i3cm-cd" => cd(&args[1..]),
        n if LOCAL.contains(&n) || n.strip_prefix("i3cm-").is_some_and(|x| LOCAL.contains(&x)) => local_tool(n, &args),
        n if n.starts_with("i3cm-") && Tool::from_name(n).is_some() => tree_tool(n, &args),
        n if Tool::from_name(n).is_some() => mounted_tool(n, &args),
        _ => base(&args[1..]),
    };
    exit(code)
}

fn usage() -> i32 {
    eprintln!(
        "usage: i3cm links <dir>            create links for all tools and i3cm-* names\n       \
         i3cm init --server URL --tenant NAME [--token-file FILE] [--lang LANG]\n       \
         i3cm mount <mountpoint> [--ttl SECONDS]\n       \
         i3cm default-views <id>… [--all] [--aspect ASPECT]\n       \
         i3cm search <words>… [--all] [--limit N]\n       \
         i3cm [-C PATH] studio load|save|status [--force]   module repository <-> development tenant\n       \
         i3cm [-C PATH] studio register --tenant NAME [--server URL] [--token-file FILE]\n       \
         i3cm [-C PATH] scaffold ops --lang rust | ui [--code] | worker --lang rust NAME [--force]\n       \
         i3cm claim new --out FILE          secret for a tenant the operator creates; prints its SHA-256\n       \
         i3cm showpane <agent-account-id>   snapshot of an agent's pane\n       \
         i3cm sendkeys <agent-account-id> [--enter] [--] <input>|-   type into an agent's pane (- reads standard input;\n       \
                                            audited word for word: never type secrets)\n       \
         i3cm op <module> <operation> [--param KEY=VALUE]… [--json -|FILE] [--idempotency-key KEY]\n       \
                                            run a module operation with your token; the answer, also a\n       \
                                            secret one, as JSON on standard output only\n       \
         i3cm <tool> args…                 tool on tree paths (tools: {})",
        TOOLS.join(" ")
    );
    2
}

fn base(args: &[String]) -> i32 {
    // `-C <path>` before the command, as git has it: each one relative to the one before.
    let mut start = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut args = args;
    let mut given = false;
    while args.first().is_some_and(|a| a == "-C") {
        let Some(p) = args.get(1) else {
            return fail("i3cm", "-C needs a path");
        };
        start = start.join(p);
        given = true;
        args = &args[2..];
    }
    if given {
        if !start.is_dir() {
            return fail("i3cm", &format!("-C {}: not a directory", start.display()));
        }
        return match args.first().map(|s| s.as_str()) {
            Some("studio") => studio_cmd(&args[1..], &start),
            Some("scaffold") => scaffold_cmd(&args[1..], &start),
            _ => fail("i3cm", "-C applies to studio and scaffold"),
        };
    }
    match args.first().map(|s| s.as_str()) {
        Some("links") if args.len() == 2 => links(&args[1]),
        Some("init") => init(&args[1..]),
        Some("mount") => mount(&args[1..]),
        Some("--version") => {
            println!("i3cm {} ({})", env!("CARGO_PKG_VERSION"), env!("I3CM_REV"));
            0
        }
        Some("cd") => cd(&args[1..]),
        Some("default-views") => default_views(&args[1..]),
        Some("claim") => claim(&args[1..]),
        Some("search") => search(&args[1..]),
        Some("showpane") => showpane(&args[1..]),
        Some("sendkeys") => sendkeys(&args[1..]),
        Some("op") => op(&args[1..]),
        Some("studio") => studio_cmd(&args[1..], &start),
        Some("scaffold") => scaffold_cmd(&args[1..], &start),
        Some("config") => {
            for (k, v, src) in config::describe(studio::find_repo(&start).as_deref()) {
                println!("{k:<7} {v:<40} {src}");
            }
            0
        }
        Some(t) if Tool::from_name(t).is_some() => {
            let mut argv = vec![format!("i3cm-{t}")];
            argv.extend(args[1..].iter().cloned());
            tree_tool(&argv[0].clone(), &argv)
        }
        _ => usage(),
    }
}

/// `i3cm studio load|save|status [--force]` from `here` (or below it); `register` apart.
fn studio_cmd(args: &[String], here: &Path) -> i32 {
    if args.first().is_some_and(|a| a == "register") {
        return register(&args[1..], here);
    }
    if let Some(bad) = args.iter().skip(1).find(|a| *a != "--force") {
        return fail("i3cm studio", &format!("unknown option {bad} (supported: --force)"));
    }
    let force = args.iter().any(|a| a == "--force");
    let what = args.first().map(|s| s.as_str());
    if !matches!(what, Some("load" | "save" | "status")) {
        return fail(
            "i3cm studio",
            "usage: i3cm studio load|save|status [--force] | register --tenant NAME [--server URL] [--token-file FILE]",
        );
    }
    let repo = studio::find_repo(here);
    let (cfg, origin) = match config::load_for(repo.as_deref()) {
        Ok(c) => c,
        Err(e) => return fail("i3cm studio", &e),
    };
    if what == Some("status") {
        println!("server {} (from {}), tenant {} (from {})", cfg.server, origin.server, cfg.tenant, origin.tenant);
    }
    let api = api::Api::new(&cfg);
    // Before anything is read or written: the token's tenant must be the configured one.
    match api.me() {
        Ok(me) => {
            if let Err(e) = studio::check_tenant(&me, &cfg.tenant) {
                eprintln!("i3cm studio: stopped, {e} (token from {})", origin.token);
                return 3;
            }
        }
        Err(e) => return fail("i3cm studio", &format!("token from {} rejected by {}: {e}", origin.token, cfg.server)),
    }
    let r = match what {
        Some("load") => studio::load(&api, here, force),
        Some("save") => studio::save(&api, here, force),
        _ => studio::status(&api, here),
    };
    r.unwrap_or_else(|e| fail("i3cm studio", &e))
}

/// `i3cm studio register --tenant NAME [--server URL] [--token-file FILE]`: server and tenant of
/// the module repository in `.i3cm/studio.toml` (never the token), `.i3cm/` in `.gitignore`.
fn register(args: &[String], here: &Path) -> i32 {
    const NAME: &str = "i3cm studio register";
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--tenant" | "--server" | "--token-file" => {
                if rest.next().is_none() {
                    return fail(NAME, &format!("{a} needs a value"));
                }
            }
            bad => return fail(NAME, &format!("unknown option {bad} (supported: --tenant, --server, --token-file)")),
        }
    }
    let Some(tenant) = flag(args, "--tenant") else {
        return fail(NAME, "usage: i3cm studio register --tenant NAME [--server URL] [--token-file FILE]");
    };
    if let Err(e) = config::check_tenant(tenant) {
        return fail(NAME, &e);
    }
    let Some(repo) = studio::find_repo(here) else {
        return fail(NAME, &format!("no i3cm/module.ts in {} or above", here.display()));
    };
    let user: config::Config = std::fs::read_to_string(config::path()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default();
    let server = flag(args, "--server")
        .map(String::from)
        .or_else(|| std::env::var("I3CM_SERVER").ok())
        .filter(|s| !s.is_empty())
        .or_else(|| Some(user.server.clone()).filter(|s| !s.is_empty()));
    let Some(server) = server.map(|s| s.trim_end_matches('/').to_string()) else {
        return fail(NAME, &format!("no server: give --server URL (or set it with i3cm-init; expected {})", config::path().display()));
    };
    if let Err(e) = config::host_of(&server) {
        return fail(NAME, &e);
    }
    let given = match flag(args, "--token-file").map(|f| config::token_from(Some(f))) {
        Some(Ok(t)) if t.is_empty() => return fail(NAME, "empty token"),
        Some(Ok(t)) => Some(t),
        Some(Err(e)) => return fail(NAME, &e),
        None => None,
    };
    let token = given.clone().map(|t| (t, "--token-file".to_string())).or_else(|| match std::env::var("I3CM_TOKEN_FILE") {
        Ok(f) => std::fs::read_to_string(&f).ok().map(|t| (t.trim().to_string(), format!("I3CM_TOKEN_FILE ({f})"))),
        Err(_) => config::token_for(&server, tenant, &user),
    });
    if let Some((t, from)) = &token {
        let cfg = config::Config { server: server.clone(), tenant: tenant.to_string(), token: t.clone(), lang: config::lang_from_env() };
        match api::Api::new(&cfg).me() {
            Ok(me) => {
                if let Err(e) = studio::check_tenant(&me, tenant) {
                    return fail(NAME, &format!("{e} (token from {from}); nothing written"));
                }
            }
            Err(e) => return fail(NAME, &format!("token from {from} rejected by {server}: {e}; nothing written")),
        }
    }
    if let Some(t) = &given {
        match config::save_tenant_token(&server, tenant, t) {
            Ok(p) => println!("{NAME}: token stored in {}", p.display()),
            Err(e) => return fail(NAME, &e),
        }
    }
    let file = config::repo_file(&repo);
    let old = match config::read_repo(&repo) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{NAME}: replacing an unreadable file: {e}");
            None
        }
    };
    let new = config::RepoConfig { server: Some(server.clone()), tenant: Some(tenant.to_string()) };
    if let Some(o) = old.filter(|o| *o != new) {
        println!("{NAME}: was {} (tenant {}), now {server} (tenant {tenant})", o.server.unwrap_or_default(), o.tenant.unwrap_or_default());
    }
    if let Err(e) = std::fs::create_dir_all(file.parent().unwrap())
        .map_err(|e| e.to_string())
        .and_then(|_| config::write_atomic(&file, &config::repo_text(&new), 0o644))
    {
        return fail(NAME, &format!("{}: {e}", file.display()));
    }
    let gi = repo.join(".gitignore");
    let text = std::fs::read_to_string(&gi).unwrap_or_default();
    if let Some(t) = studio::with_repo_dir_ignored(&text) {
        if let Err(e) = config::write_atomic(&gi, &t, 0o644) {
            return fail(NAME, &e);
        }
        println!("{NAME}: added .i3cm/ to {}", gi.display());
    }
    let tracked = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["ls-files", "--error-unmatch", ".i3cm/studio.toml"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if tracked.is_ok_and(|s| s.success()) {
        eprintln!("{NAME}: .i3cm/studio.toml is tracked by git; untrack it with: git -C {} rm --cached .i3cm/studio.toml", repo.display());
    }
    println!("{NAME}: {} -> {server} (tenant {tenant})", repo.display());
    if token.is_none() {
        let p = config::tenant_token_path(&server, tenant).map(|p| p.display().to_string()).unwrap_or_default();
        eprintln!("{NAME}: no token for tenant {tenant} on this server yet; store it with --token-file FILE (it goes to {p})");
    }
    0
}

/// `i3cm scaffold ops --lang rust | ui [--code] | worker --lang rust NAME [--force]` in the
/// module repository.
fn scaffold_cmd(args: &[String], here: &Path) -> i32 {
    let a = match scaffold::parse_args(args) {
        Ok(a) => a,
        Err(e) => return fail("i3cm scaffold", &e),
    };
    let Some(repo) = studio::find_repo(here) else {
        return fail("i3cm scaffold", "no i3cm/module.ts here or above");
    };
    let source = std::fs::read_to_string(repo.join("i3cm/module.ts")).unwrap_or_default();
    let Some(module) = studio::module_name(&source) else {
        return fail("i3cm scaffold", "module.ts names no module");
    };
    if !scaffold::module_name_ok(&module) {
        return fail(
            "i3cm scaffold",
            &format!("{module:?}: a module name for scaffolds has letters, digits, _ and -, starts with a letter, at most 64 characters"),
        );
    }
    let force = a.force;
    let files = match a.kind {
        scaffold::Kind::Ops => {
            let code = scaffold::module_code(&source);
            if let Some(bad) = code.operations.iter().find(|o| !scaffold::operation_name_ok(o)) {
                return fail(
                    "i3cm scaffold",
                    &format!(
                        "operation {bad:?}: an operation name for scaffolds starts with a letter or _, then letters, digits, _ and -, at most 64 characters"
                    ),
                );
            }
            scaffold::ops_rust(&module, &code)
        }
        scaffold::Kind::Ui { code } => scaffold::ui(&module, &scaffold::aspects_in(&scaffold::aspect_sources(&repo)), code),
        scaffold::Kind::Worker { name } => scaffold::worker_rust(&name),
    };
    match scaffold::write(&repo, &files, force) {
        Ok(written) => {
            for p in written {
                println!("{}", p.display());
            }
            0
        }
        Err(e) => fail("i3cm scaffold", &e),
    }
}

/// Links for every name the program answers to.
fn links(dir: &str) -> i32 {
    let me = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return fail("i3cm", &e.to_string()),
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        return fail("i3cm", &format!("{dir}: {e}"));
    }
    let names = TOOLS.iter().chain(LOCAL.iter()).flat_map(|t| [t.to_string(), format!("i3cm-{t}")]).chain([
        "i3cm".to_string(),
        "i3cm-init".to_string(),
        "i3cm-mount".to_string(),
        "i3cm-cd".to_string(),
    ]);
    for n in names {
        let p = Path::new(dir).join(&n);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if !m.file_type().is_symlink() => continue, // never replace a real file (e.g. the program itself)
            Ok(_) => std::fs::remove_file(&p).unwrap_or_default(),
            Err(_) => {}
        }
        if let Err(e) = std::os::unix::fs::symlink(&me, &p) {
            return fail("i3cm", &format!("{}: {e}", p.display()));
        }
    }
    let abs = std::fs::canonicalize(dir).unwrap_or_else(|_| PathBuf::from(dir));
    println!("links created; put them first in PATH:\n  export PATH=\"{}:$PATH\"", abs.display());
    0
}

fn fail(name: &str, msg: &str) -> i32 {
    eprintln!("{name}: {msg}");
    2
}

/// `i3cm claim new --out FILE`: a 256-bit secret (`clm_…`) in a new file with mode 0600; the
/// output is its SHA-256 only, which the operator gives as `adminClaim` when creating the tenant.
/// The secret is redeemed like an invitation (open `<server>/#invite=<secret>`) within 7 days.
fn claim(args: &[String]) -> i32 {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    const NAME: &str = "i3cm claim";
    let (Some("new"), Some(out), 3) = (args.first().map(String::as_str), flag(args, "--out"), args.len()) else {
        return fail(NAME, "usage: i3cm claim new --out FILE");
    };
    let mut b = [0u8; 32];
    if let Err(e) = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)) {
        return fail(NAME, &format!("random source unavailable: {e}"));
    }
    let secret = format!("clm_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b));
    let file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(out);
    let mut file = match file {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return fail(NAME, &format!("{out} exists: it is not overwritten; name a new file"));
        }
        Err(e) => return fail(NAME, &format!("cannot create {out}: {e}")),
    };
    if let Err(e) = writeln!(file, "{secret}").and_then(|_| file.sync_all()) {
        let _ = std::fs::remove_file(out);
        return fail(NAME, &format!("cannot write {out}: {e}"));
    }
    let hash: String = Sha256::digest(secret.as_bytes()).iter().map(|x| format!("{x:02x}")).collect();
    println!("{hash}");
    eprintln!(
        "the secret is in {out}; give the operator only the line above (adminClaim). Redeem the secret within 7 days of the tenant's creation: open <server>/#invite=<secret>"
    );
    0
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}

fn init(args: &[String]) -> i32 {
    let (Some(server), Some(tenant)) = (flag(args, "--server"), flag(args, "--tenant")) else {
        return fail(
            "i3cm-init",
            "usage: i3cm-init --server URL --tenant NAME [--token-file FILE] [--lang LANG]  (token from stdin without --token-file)",
        );
    };
    let token = match config::token_from(flag(args, "--token-file")) {
        Ok(t) if !t.is_empty() => t,
        Ok(_) => return fail("i3cm-init", "empty token"),
        Err(e) => return fail("i3cm-init", &e),
    };
    let cfg = config::Config {
        server: server.into(),
        tenant: tenant.into(),
        token,
        lang: flag(args, "--lang").map(String::from).unwrap_or_else(config::lang_from_env),
    };
    let me = match api::Api::new(&cfg).me() {
        Ok(v) => v,
        Err(e) => return fail("i3cm-init", &format!("token rejected: {e}")),
    };
    match config::save(&cfg) {
        Ok(p) => {
            let who = me["types"][0]["displayName"].as_str().unwrap_or("?");
            println!(
                "i3cm-init: {} (tenant {}) as {who}; stored in {} and {}",
                cfg.server,
                cfg.tenant,
                p.display(),
                config::token_path().display()
            );
            0
        }
        Err(e) => fail("i3cm-init", &e),
    }
}

/// The words of a command without its options (`--all`, and `--aspect`/`--limit` with a value).
fn plain_args<'a>(args: &'a [String], with_value: &[&str]) -> Result<Vec<&'a str>, String> {
    let mut out = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if with_value.contains(&a) {
            i += 2;
            continue;
        }
        if a == "--all" {
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            return Err(format!("unknown option {a}"));
        }
        out.push(a);
        i += 1;
    }
    Ok(out)
}

/// `i3cm default-views <id>… [--all] [--aspect A]`: the answer of `POST /v1/objects/default-views`.
fn default_views(args: &[String]) -> i32 {
    let ids = match plain_args(args, &["--aspect"]) {
        Ok(ids) if !ids.is_empty() => ids,
        Ok(_) => return fail("i3cm default-views", "usage: i3cm default-views <id>… [--all] [--aspect ASPECT]"),
        Err(e) => return fail("i3cm default-views", &e),
    };
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail("i3cm default-views", &e),
    };
    let mut body = serde_json::json!({"ids": ids, "all": args.iter().any(|a| a == "--all")});
    if let Some(a) = flag(args, "--aspect") {
        body["aspect"] = serde_json::Value::String(a.to_string());
    }
    match api::Api::new(&cfg).post_json("/objects/default-views", &body) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            0
        }
        Err(e) => fail("i3cm default-views", &e),
    }
}

/// `i3cm search <words>… [--all] [--limit N]`: one line per hit, below it its default-view
/// entries (type, display name, first line of the description, the views).
fn search(args: &[String]) -> i32 {
    let words = match plain_args(args, &["--limit"]) {
        Ok(w) if !w.is_empty() => w.join(" "),
        Ok(_) => return fail("i3cm search", "usage: i3cm search <words>… [--all] [--limit N]"),
        Err(e) => return fail("i3cm search", &e),
    };
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail("i3cm search", &e),
    };
    let mut q: Vec<(&str, &str)> = vec![("q", words.as_str())];
    if args.iter().any(|a| a == "--all") {
        q.push(("all", "true"));
    }
    if let Some(l) = flag(args, "--limit") {
        q.push(("limit", l));
    }
    let v = match api::Api::new(&cfg).get_json("/search", &q) {
        Ok(v) => v,
        Err(e) => return fail("i3cm search", &e),
    };
    for h in v["hits"].as_array().into_iter().flatten() {
        println!("{}  {}", h["id"].as_str().unwrap_or(""), h["displayName"].as_str().unwrap_or(""));
        for e in h["defaultViews"].as_array().into_iter().flatten() {
            let desc = e["description"].as_str().unwrap_or("").lines().next().unwrap_or("");
            let views: Vec<String> = e["views"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| format!("{} ({})", w["aspect"].as_str().unwrap_or(""), w["href"].as_str().unwrap_or("")))
                .collect();
            println!(
                "    {}  {}{}{}",
                e["type"].as_str().unwrap_or(""),
                e["displayName"].as_str().unwrap_or(""),
                if desc.is_empty() { String::new() } else { format!(" — {desc}") },
                if views.is_empty() { String::new() } else { format!("  [{}]", views.join(", ")) }
            );
        }
    }
    0
}

/// `i3cm showpane <agent-account-id>`: the snapshot the module offering the agent's pane answers; its `text`
/// as it is, any other answer as JSON.
fn showpane(args: &[String]) -> i32 {
    let [agent] = args else {
        return fail("i3cm showpane", "usage: i3cm showpane <agent-account-id>");
    };
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail("i3cm showpane", &e),
    };
    match api::Api::new(&cfg).get_json(&format!("/agents/{agent}/pane"), &[]) {
        Ok(v) => {
            match v["text"].as_str() {
                Some(t) => print!("{t}{}", if t.ends_with('\n') { "" } else { "\n" }),
                None => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
            }
            0
        }
        Err(e) => fail("i3cm showpane", &e),
    }
}

/// `i3cm sendkeys <agent-account-id> [--enter] [--] <input>|-`: types the input into the agent's
/// pane, with `--enter` followed by Enter; after `--` the input may start with dashes. `-` reads
/// the input from standard input (one final line break dropped), so it stays out of the process
/// list and the shell history.
fn sendkeys(args: &[String]) -> i32 {
    const USAGE: &str = "usage: i3cm sendkeys <agent-account-id> [--enter] [--] <input>|-";
    let (mut enter, mut words, mut literal) = (false, vec![], false);
    for a in args {
        match a.as_str() {
            "--" if !literal => literal = true,
            "--enter" if !literal => enter = true,
            x if !literal && x.starts_with("--") => return fail("i3cm sendkeys", &format!("unknown option {x} ({USAGE})")),
            _ => words.push(a.clone()),
        }
    }
    let [agent, keys] = words.as_slice() else {
        return fail("i3cm sendkeys", USAGE);
    };
    let keys = if keys == "-" && !literal_dash(args) {
        let mut s = String::new();
        if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut s) {
            return fail("i3cm sendkeys", &format!("standard input: {e}"));
        }
        if s.ends_with('\n') {
            s.pop();
            if s.ends_with('\r') {
                s.pop();
            }
        }
        s
    } else {
        keys.clone()
    };
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail("i3cm sendkeys", &e),
    };
    match api::Api::new(&cfg).post_json(&format!("/agents/{agent}/pane/keys"), &serde_json::json!({ "keys": keys, "enter": enter })) {
        Ok(_) => 0,
        Err(e) => fail("i3cm sendkeys", &e),
    }
}

/// `i3cm op <module> <operation> [--param k=v]… [--json -|<file>] [--idempotency-key K]`: runs
/// the module operation with the caller's own token (`POST /v1/modules/{m}/ops/{op}`). The
/// parameters are an object: each `--param` sets a key (the value as JSON if it parses, else as a
/// string), or `--json` reads the whole object from standard input (`-`) or a file; not both. The
/// answer goes to standard output as JSON, nowhere else: an operation marked `secretResult`
/// answers a secret, which this program neither logs nor writes to a file.
fn op(args: &[String]) -> i32 {
    const NAME: &str = "i3cm op";
    const USAGE: &str = "usage: i3cm op <module> <operation> [--param KEY=VALUE]… [--json -|FILE] [--idempotency-key KEY]";
    let (mut words, mut params, mut json_src, mut key) = (vec![], serde_json::Map::new(), None::<&str>, None::<&str>);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--param" | "--json" | "--idempotency-key" => {
                let Some(v) = it.next() else {
                    return fail(NAME, &format!("{a} needs a value ({USAGE})"));
                };
                match a.as_str() {
                    "--param" => {
                        let Some((k, raw)) = v.split_once('=').filter(|(k, _)| !k.is_empty()) else {
                            return fail(NAME, &format!("--param {}: expected KEY=VALUE", v.split('=').next().unwrap_or_default()));
                        };
                        let value = match serde_json::from_str::<serde_json::Value>(raw) {
                            // an integer beyond 64 bits would lose digits as a number
                            Ok(serde_json::Value::Number(n))
                                if raw.trim_start_matches('-').bytes().all(|b| b.is_ascii_digit()) && n.to_string() != raw =>
                            {
                                serde_json::Value::String(raw.to_string())
                            }
                            Ok(v) => v,
                            Err(_) => serde_json::Value::String(raw.to_string()),
                        };
                        if params.insert(k.to_string(), value).is_some() {
                            return fail(NAME, &format!("--param {k} given twice"));
                        }
                    }
                    "--json" if json_src.is_some() => return fail(NAME, "--json given twice"),
                    "--json" => json_src = Some(v),
                    _ if key.is_some() => return fail(NAME, "--idempotency-key given twice"),
                    _ => key = Some(v),
                }
            }
            x if x.starts_with("--") => return fail(NAME, &format!("unknown option {x} ({USAGE})")),
            _ => words.push(a.as_str()),
        }
    }
    let [module, operation] = words.as_slice() else {
        return fail(NAME, USAGE);
    };
    for (what, n) in [("module", module), ("operation", operation)] {
        let ok = n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !ok {
            return fail(NAME, &format!("{what} {n:?}: letters, digits, '-', '_' and '.' only"));
        }
    }
    if let Some(k) = key
        && (k.is_empty() || k.len() > 255 || !k.bytes().all(|b| b.is_ascii_graphic()))
    {
        return fail(NAME, "--idempotency-key: 1 to 255 visible ASCII characters");
    }
    let params = match json_src {
        Some(_) if !params.is_empty() => return fail(NAME, "--json and --param exclude each other"),
        Some(src) => {
            let text = if src == "-" {
                let mut s = String::new();
                if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut s) {
                    return fail(NAME, &format!("standard input: {e}"));
                }
                s
            } else {
                match std::fs::read_to_string(src) {
                    Ok(s) => s,
                    Err(e) => return fail(NAME, &format!("{src}: {e}")),
                }
            };
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(v @ serde_json::Value::Object(_)) => v,
                Ok(_) => return fail(NAME, &format!("--json {src}: not a JSON object")),
                Err(e) => return fail(NAME, &format!("--json {src}: {e}")),
            }
        }
        None => serde_json::Value::Object(params),
    };
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail(NAME, &e),
    };
    match api::Api::new(&cfg).op(module, operation, &params, key) {
        Ok(v) => {
            let mut out = std::io::stdout().lock();
            match writeln!(out, "{}", serde_json::to_string_pretty(&v).unwrap_or_default()).and_then(|_| out.flush()) {
                Ok(()) => 0,
                Err(e) => fail(NAME, &format!("standard output: {e}")),
            }
        }
        // the request may have reached the server and run there: say so
        Err(e) if e.starts_with("server not reachable") => fail(
            NAME,
            &format!("{e} (the operation may have run; repeat with the same --idempotency-key to get its answer without running it twice)"),
        ),
        Err(e) => fail(NAME, &e),
    }
}

/// Whether `-` came after `--` (then it is the input itself, not standard input).
fn literal_dash(args: &[String]) -> bool {
    args.iter().position(|a| a == "--").is_some_and(|i| args[i + 1..].iter().any(|a| a == "-"))
}

fn mount(args: &[String]) -> i32 {
    let Some(mp) = args.iter().find(|a| !a.starts_with("--") && Some(a.as_str()) != flag(args, "--ttl")) else {
        return fail("i3cm-mount", "usage: i3cm-mount <mountpoint> [--ttl SECONDS]");
    };
    let ttl = flag(args, "--ttl").and_then(|s| s.parse().ok()).unwrap_or(5);
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail("i3cm-mount", &e),
    };
    match fuse::mount(api::Api::new(&cfg), mp, std::time::Duration::from_secs(ttl)) {
        Ok(()) => 0,
        Err(e) => fail("i3cm-mount", &e.to_string()),
    }
}

/// Run a call on the server and print like the real tool; returns the exit status.
fn run_remote(name: &str, call: &Call) -> i32 {
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail(name, &e),
    };
    match api::Api::new(&cfg).tool(call) {
        Ok(res) => {
            let (out, err) = render(&res);
            let _ = std::io::stdout().write_all(&out);
            let _ = std::io::stdout().flush();
            eprint!("{err}");
            res.status
        }
        Err(e) => fail(name, &e),
    }
}

/// `i3cm-<tool>`: paths in the tree, relative to `I3CM_PWD`.
fn tree_tool(name: &str, args: &[String]) -> i32 {
    let mut call = match parse(args) {
        Ok(c) => c,
        Err(e) => return fail_tool(&e),
    };
    call.req.cwd = config::pwd();
    run_remote(name, &call)
}

/// `i3cm-cd <path>`: check that it is a directory of the tree and remember it.
fn cd(args: &[String]) -> i32 {
    let target = join(&config::pwd(), args.first().map(|s| s.as_str()).unwrap_or("/"));
    let call = Call {
        tool: Tool::Stat,
        req: i3cm_tools::Request { cwd: "/".into(), paths: vec![target.clone()], display: vec![], options: Default::default() },
    };
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail("i3cm-cd", &e),
    };
    match api::Api::new(&cfg).tool(&call) {
        Ok(res) => match res.records.first() {
            Some(i3cm_tools::Rec::Stat { entry, .. }) if entry.dir => match config::write_pwd(&target) {
                Ok(()) => {
                    println!("{target}");
                    0
                }
                Err(e) => fail("i3cm-cd", &e),
            },
            Some(i3cm_tools::Rec::Stat { .. }) => fail("i3cm-cd", &format!("{target}: Not a directory")),
            _ => fail("i3cm-cd", &format!("{target}: No such file or directory")),
        },
        Err(e) => fail("i3cm-cd", &e),
    }
}

/// Options of the local programs that take a value (to tell them from file operands).
fn takes_value(prog: &str, opt: &str) -> bool {
    let short: &[&str] = match prog {
        "sort" => &["-k", "-t", "-o", "-S", "-T"],
        "cut" => &["-d", "-f", "-c", "-b"],
        "uniq" => &["-f", "-s", "-w"],
        _ => &[],
    };
    short.contains(&opt)
}

/// `sort`, `uniq`, `cut`: files in a mount (or tree paths for `i3cm-*`) are fetched in one
/// request and given to the program of that name on standard input.
fn local_tool(name: &str, args: &[String]) -> i32 {
    let prog = name.strip_prefix("i3cm-").unwrap_or(name).to_string();
    let tree_mode = name.starts_with("i3cm-");
    let ms = if tree_mode { vec![] } else { mounts() };
    let cwd = std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into());
    let (mut opts, mut files) = (vec![], vec![]);
    let mut i = 1;
    let mut done = false;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if !done && a == "--" {
            done = true;
            continue;
        }
        if !done && a.starts_with('-') && a != "-" {
            opts.push(a.clone());
            if takes_value(&prog, a) && i < args.len() {
                opts.push(args[i].clone());
                i += 1;
            }
            continue;
        }
        files.push(a.clone());
    }
    let tree_paths: Vec<Option<String>> =
        files.iter().map(|f| if tree_mode { Some(join(&config::pwd(), f)) } else { in_mount(&ms, &join(&cwd, f)).map(|x| x.1) }).collect();
    if files.is_empty() || tree_paths.iter().all(|x| x.is_none()) {
        if tree_mode {
            return fail(name, "missing file operand");
        }
        return handoff(&prog, args);
    }
    if tree_paths.iter().any(|x| x.is_none()) {
        return fail(name, "paths inside and outside a i3cm mount cannot be mixed");
    }
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => return fail(name, &e),
    };
    let call = Call {
        tool: Tool::Cat,
        req: i3cm_tools::Request {
            cwd: "/".into(),
            paths: tree_paths.into_iter().flatten().collect(),
            display: files.clone(),
            options: Default::default(),
        },
    };
    let res = match api::Api::new(&cfg).tool(&call) {
        Ok(r) => r,
        Err(e) => return fail(name, &e),
    };
    let mut input = vec![];
    for r in &res.records {
        match r {
            i3cm_tools::Rec::Data { data, .. } => input.extend_from_slice(data),
            i3cm_tools::Rec::Error { message } => eprintln!("{message}"),
            _ => {}
        }
    }
    if res.status != 0 {
        return res.status;
    }
    // the next program of that name in PATH, fed on stdin
    let me = std::env::current_exe().ok().and_then(|p| std::fs::canonicalize(p).ok());
    for dir in std::env::var("PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()) {
        let cand = Path::new(dir).join(&prog);
        if !cand.is_file() || std::fs::canonicalize(&cand).ok() == me {
            continue;
        }
        let mut child = match std::process::Command::new(&cand).args(&opts).stdin(std::process::Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => return fail(name, &format!("{}: {e}", cand.display())),
        };
        let mut stdin = child.stdin.take().expect("stdin");
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let status = child.wait().map(|s| s.code().unwrap_or(1)).unwrap_or(1);
        let _ = writer.join();
        return status;
    }
    eprintln!("{name}: no '{prog}' in PATH");
    127
}

fn fail_tool(e: &i3cm_tools::ToolError) -> i32 {
    eprintln!("{e}");
    2
}

/// Mount points of i3cm file systems (from /proc/self/mountinfo).
fn mounts() -> Vec<String> {
    let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let unescape = |s: &str| s.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\");
    text.lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let mut r = right.split(' ');
            let (fstype, source) = (r.next()?, r.next().unwrap_or(""));
            // the kernel shows `fuse.i3cm`, or plain `fuse` with source `i3cm` when the subtype is dropped
            (fstype == MOUNT_TYPE || (fstype == "fuse" && source == MOUNT_SOURCE)).then(|| unescape(left.split(' ').nth(4).unwrap_or("")))
        })
        .collect()
}

/// (mount point, tree path) if `abs` lies in a mount.
fn in_mount(mounts: &[String], abs: &str) -> Option<(String, String)> {
    mounts
        .iter()
        .filter_map(|m| {
            if abs == m {
                Some((m.clone(), "/".to_string()))
            } else {
                abs.strip_prefix(&format!("{}/", m.trim_end_matches('/'))).map(|rest| (m.clone(), format!("/{rest}")))
            }
        })
        .max_by_key(|(m, _)| m.len())
}

/// Hand over to the next program of the same name in PATH (not this one).
fn handoff(name: &str, args: &[String]) -> i32 {
    let me = std::env::current_exe().ok().and_then(|p| std::fs::canonicalize(p).ok());
    for dir in std::env::var("PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()) {
        let cand = Path::new(dir).join(name);
        let Ok(meta) = std::fs::metadata(&cand) else { continue };
        if !meta.is_file() || std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 == 0 {
            continue;
        }
        if std::fs::canonicalize(&cand).ok() == me {
            continue;
        }
        let e = std::process::Command::new(&cand).arg0(name).args(&args[1..]).exec();
        return fail(name, &format!("{}: {e}", cand.display()));
    }
    eprintln!("{name}: no other '{name}' in PATH");
    127
}

/// A tool called by its plain name: server for paths in a mount, otherwise hand over.
fn mounted_tool(name: &str, args: &[String]) -> i32 {
    let ms = mounts();
    if ms.is_empty() {
        return handoff(name, args);
    }
    let cwd = std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into());
    let cwd_in = in_mount(&ms, &cwd);
    let mut call = match parse(args) {
        Ok(c) => c,
        Err(e) => {
            // an unknown option is an error only for calls on the mount
            let touches =
                cwd_in.is_some() || args[1..].iter().filter(|a| !a.starts_with('-')).any(|a| in_mount(&ms, &join(&cwd, a)).is_some());
            return if touches { fail_tool(&e) } else { handoff(name, args) };
        }
    };
    let implicit = call.req.paths.is_empty();
    if implicit {
        let needs_cwd = match call.tool {
            Tool::Ls | Tool::Find => true,
            Tool::Grep => call.req.options.recursive,
            _ => false,
        };
        match (&cwd_in, needs_cwd) {
            (Some((_, v)), true) => {
                call.req.paths = vec![v.clone()];
                call.req.display = vec![".".into()];
            }
            _ => return handoff(name, args),
        }
    } else {
        let mut inside = vec![];
        for p in &call.req.paths {
            inside.push(in_mount(&ms, &join(&cwd, p)));
        }
        if inside.iter().all(|x| x.is_none()) {
            return handoff(name, args);
        }
        if inside.iter().any(|x| x.is_none()) || inside.iter().any(|x| x.as_ref().map(|y| &y.0) != inside[0].as_ref().map(|y| &y.0)) {
            return fail(name, "paths inside and outside a i3cm mount cannot be mixed");
        }
        call.req.display = call.req.paths.clone();
        call.req.paths = inside.into_iter().map(|x| x.unwrap().1).collect();
    }
    call.req.cwd = cwd_in.map(|x| x.1).unwrap_or_else(|| "/".into());
    // find -exec with a foreign program: the server finds, the program runs here per file
    if let Some(exec) = call.req.options.exec.clone().filter(|e| Tool::from_name(&e.argv[0]).is_none()) {
        call.req.options.exec = None;
        let cfg = match config::load() {
            Ok(c) => c,
            Err(e) => return fail(name, &e),
        };
        let res = match api::Api::new(&cfg).tool(&call) {
            Ok(r) => r,
            Err(e) => return fail(name, &e),
        };
        let mut found = vec![];
        for r in &res.records {
            match r {
                i3cm_tools::Rec::Name { path } => found.push(path.clone()),
                i3cm_tools::Rec::Error { message } => eprintln!("{message}"),
                _ => {}
            }
        }
        let mut status = res.status;
        let run = |argv: Vec<String>| std::process::Command::new(&argv[0]).args(&argv[1..]).status().map(|s| s.success()).unwrap_or(false);
        if exec.batch {
            if !found.is_empty() && !run(exec.argv.iter().flat_map(|a| if a == "{}" { found.clone() } else { vec![a.clone()] }).collect()) {
                status = 1;
            }
        } else {
            for f in &found {
                run(exec.argv.iter().map(|a| a.replace("{}", f)).collect());
            }
        }
        return status;
    }
    run_remote(name, &call)
}

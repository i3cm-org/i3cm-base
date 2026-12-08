//! `i3cm-server offers`: what the operator may add to an instance, written as Compose overlays.
//! The kernel manages no containers: the command writes the overlay and the instance settings,
//! the operator starts Compose.

use anyhow::{Context, Result, bail};
use std::path::Path;

/// An offer: name, what it is, its files (published path below `offers/`, content).
pub struct Offer {
    pub name: &'static str,
    pub what: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

pub const OFFERS: &[Offer] = &[
    Offer {
        name: "collabora",
        what: "Collabora Online (CODE) as the online office, behind the web proxy on its own port",
        files: &[
            (
                "office/collabora.yaml",
                include_str!("../../../deploy/offers/office/collabora.yaml"),
            ),
            (
                "office/collabora.nginx.conf",
                include_str!("../../../deploy/offers/office/collabora.nginx.conf"),
            ),
        ],
    },
    Offer {
        name: "onlyoffice",
        what: "ONLYOFFICE Docs Community Edition (WOPI) as the online office, behind the web proxy on its own port",
        files: &[
            (
                "office/onlyoffice.yaml",
                include_str!("../../../deploy/offers/office/onlyoffice.yaml"),
            ),
            (
                "office/onlyoffice.nginx.conf",
                include_str!("../../../deploy/offers/office/onlyoffice.nginx.conf"),
            ),
            (
                "office/onlyoffice.local.json",
                include_str!("../../../deploy/offers/office/onlyoffice.local.json"),
            ),
        ],
    },
];

/// Tools for drones: an unmodified official image with `i3cm-runner` mounted read-only as its
/// entrypoint, alone on an internal network, no published port, no Docker socket.
pub const TOOLS: &[Offer] = &[
    Offer {
        name: "ocrmypdf",
        what: "OCRmyPDF as a tool for drones (text layer for scans), driven by i3cm-runner",
        files: &[(
            "tools/ocrmypdf.yaml",
            include_str!("../../../deploy/offers/tools/ocrmypdf.yaml"),
        )],
    },
    Offer {
        name: "docling",
        what: "docling (command line) as a tool for drones (documents to Markdown), driven by i3cm-runner",
        files: &[(
            "tools/docling.yaml",
            include_str!("../../../deploy/offers/tools/docling.yaml"),
        )],
    },
    Offer {
        name: "converter",
        what: "collabora/code as a document converter for drones (not the online office), driven by i3cm-runner",
        files: &[(
            "tools/converter.yaml",
            include_str!("../../../deploy/offers/tools/converter.yaml"),
        )],
    },
];

/// The office image versions `offers enable` pins (`I3CM_OFFICE_TAG`): checked releases, never
/// `latest`. The operator chooses another one in `offers/office.local.env`.
pub const OFFICE_TAGS: &[(&str, &str)] =
    &[("onlyoffice", "10.0.0.1"), ("collabora", "26.04.6.2.1")];

/// The operator's own settings next to the generated ones: created once, never changed by
/// `offers enable` (later files win: `--env-file` and `-f` in this order).
const LOCAL_ENV: &str = "# Operator settings for the online office; i3cm-server offers enable never changes this file.\n\
# Values here win over offers/office.env, e.g.\n\
# I3CM_OFFICE_TAG=10.0.0.1\n\
# I3CM_OFFICE_MEMORY=6g\n\
# CPUs for the office container (0 or unset: no limit)\n\
# I3CM_OFFICE_CPUS=4\n\
# the whole image instead of the pinned one (another registry, a subscription build, a digest)\n\
# I3CM_OFFICE_IMAGE=registry.example.com/collabora-online@sha256:...\n\
# further Collabora switches, separated by spaces (the kernel's own switches win)\n\
# I3CM_OFFICE_EXTRA=--o:per_document.limit_virt_mem_mb=2048\n";
const LOCAL_YAML: &str = "# Operator overrides for the online office (Compose); i3cm-server offers enable never changes\n\
# this file. Image, CPUs and further switches have variables in offers/office.local.env; this\n\
# file is for what has none, e.g.\n\
#   services:\n\
#     office:\n\
#       security_opt: [...]\n\
services: {}\n";

/// The user Collabora's image runs as (`collabora/code`, user 1001).
const COLLABORA_UID: u32 = 1001;

/// The effective user id of this process.
#[cfg(unix)]
unsafe fn libc_geteuid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() }
}

/// Offers without an overlay: named so the operator knows they exist.
pub const NOTES: &[(&str, &str)] = &[
    (
        "external",
        "an online office run elsewhere: `offers external <office-url>`",
    ),
    (
        "m365",
        "Microsoft 365 for the web: needs Microsoft's Cloud Storage Partner Program; no overlay",
    ),
];

fn check_url(what: &str, u: &str) -> Result<(String, String, Option<u16>)> {
    let u = u.trim().trim_end_matches('/');
    let Some((scheme, rest)) = u.split_once("://") else {
        bail!("{what} {u}: give the full URL with scheme (https://…)")
    };
    if scheme != "https" && scheme != "http" {
        bail!("{what} {u}: the scheme must be https or http");
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || rest.len() != host.len() {
        bail!("{what} {u}: give the origin only (scheme, host and port), no path");
    }
    // the value goes into settings files, the proxy's content security policy and the office's
    // parameters: host names, addresses and a port only
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
    {
        bail!("{what} {u}: the host may only contain letters, digits, '.', '-', ':' and brackets");
    }
    let port = host
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok());
    Ok((scheme.to_string(), host.to_string(), port))
}

/// The settings file of the office offers (`offers/office.env`).
/// The web proxy serves the office on plain HTTP (port 9980 in the container). Plain `http://`
/// with an explicit port publishes that port on all addresses; `https://` (TLS ends at a proxy in
/// front) or a default port publishes 9980 on the loopback address only, for that proxy.
fn env_file(public_url: &str, office_url: &str) -> Result<String> {
    let (_, _, _) = check_url("--public-url", public_url)?;
    let (scheme, host, port) = check_url("office URL", office_url)?;
    // the files of this instance as the office's WOPISrc names them, plain and URL-encoded, as
    // regular expressions for the proxy (ONLYOFFICE has no host list of its own): the base, then
    // exactly one object id and at most the WOPI suffix `/contents`; the proxy anchors both ends,
    // so `../` (also encoded) and anything after the id are refused
    let wopi = format!("{}/wopi/files/", public_url.trim().trim_end_matches('/'));
    let enc: String = wopi
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let rx = |s: &str| {
        s.chars()
            .map(|c| {
                if ".+*?()[]{}|^$\\".contains(c) {
                    format!("\\{c}")
                } else {
                    c.to_string()
                }
            })
            .collect::<String>()
    };
    let id = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
    // the same file as it stands decoded in a Collabora document path (/cool/<document URL>/…):
    // nginx decodes the path and merges slashes, so `scheme://host` reads `scheme:/host`
    let (pscheme, prest) = public_url
        .trim()
        .trim_end_matches('/')
        .split_once("://")
        .unwrap_or(("https", ""));
    let path_rx = format!("{pscheme}:/+{}/wopi/files/{id}", rx(prest));
    let bind = match port {
        Some(p) if scheme == "http" && p != 80 => p.to_string(),
        _ => "127.0.0.1:9980".to_string(),
    };
    Ok(format!(
        "# online office (written by i3cm-server offers)\n\
         I3CM_PUBLIC_URL={}\n\
         I3CM_OFFICE_URL={}\n\
         I3CM_OFFICE_HOST={host}\n\
         I3CM_OFFICE_BIND={bind}\n\
         I3CM_OFFICE_TLS={}\n\
         I3CM_OFFICE_SCHEME={scheme}\n\
         I3CM_WOPI_SRC_RX={}{id}(/contents)?\n\
         I3CM_WOPI_SRC_RX_ENC={}{id}(%2Fcontents)?\n\
         I3CM_WOPI_PATH_RX={path_rx}\n\
         # the office network: the proxy's fixed address there is the one address ONLYOFFICE may call\n\
         # (dynamic addresses only from the upper half; on AWS, 172.31.0.0/16 is the default VPC: choose\n\
         # another subnet in offers/office.local.env)\n\
         I3CM_OFFICE_SUBNET=172.31.250.0/24\n\
         I3CM_OFFICE_DYNAMIC_RANGE=172.31.250.128/25\n\
         I3CM_OFFICE_PROXY_IP=172.31.250.2\n",
        public_url.trim().trim_end_matches('/'),
        office_url.trim().trim_end_matches('/'),
        scheme == "https",
        rx(&wopi),
        rx(&enc)
    ))
}

/// A random secret (hex) for the office's own API (ONLYOFFICE JWT).
fn secret() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no random source: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn write(dir: &Path, rel: &str, content: &str) -> Result<()> {
    let p = dir.join("offers").join(rel);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    std::fs::write(&p, content).with_context(|| format!("cannot write {}", p.display()))?;
    println!("wrote {}", p.display());
    Ok(())
}

/// Write a file with secrets: created with mode 0600 (no moment with a wider mode); an existing
/// file is set to 0600 through its open handle before anything is written.
fn write_private(dir: &Path, rel: &str, content: &str) -> Result<()> {
    use std::io::Write;
    let p = dir.join("offers").join(rel);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o
        .open(&p)
        .with_context(|| format!("cannot write {}", p.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(content.as_bytes())
        .with_context(|| format!("cannot write {}", p.display()))?;
    println!("wrote {} (mode 0600)", p.display());
    Ok(())
}

/// Printed after an office offer was written: a server that is already running reads the
/// discovery of the new office within 5 minutes; a restart makes it immediate.
pub const RESTART_NOTE: &str = "if the server is already running (another office before): restart it with the same command plus `--force-recreate server`, so it reads the new office's discovery at once (otherwise it follows within 5 minutes; sessions opened in between fail)";

pub fn list() {
    for o in OFFERS {
        println!("{:<12} {}", o.name, o.what);
    }
    for (n, w) in NOTES {
        println!("{n:<12} {w}");
    }
    for o in TOOLS {
        println!("tool {:<7} {}", o.name, o.what);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// Write a tool offer: its overlay, the runner binary (copied, mode 0755) and its checksum. The
/// checksum the runner's release names is required: a different binary, a malformed checksum or a
/// file that is no 64-bit Linux executable for amd64 or arm64 is refused before anything is
/// written; the checksum is kept in `offers/tools/runner.sha256`.
pub fn tool(dir: &Path, name: &str, runner: &Path, expect_sha256: &str) -> Result<()> {
    let Some(o) = TOOLS.iter().find(|o| o.name == name) else {
        bail!("no tool offer {name}; `i3cm-server offers list` names them");
    };
    let bytes = std::fs::read(runner)
        .with_context(|| format!("cannot read the runner {}", runner.display()))?;
    let want = expect_sha256.trim().to_ascii_lowercase();
    if want.len() != 64 || !want.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("--runner-sha256 needs the 64 hex digits the runner's release names");
    }
    // a 64-bit little-endian ELF executable (ET_EXEC or ET_DYN) for amd64 (62) or arm64 (183) with a
    // whole ELF64 header: not a script, an object file, a core dump or an archive
    let elf_ok = bytes.len() >= 64
        && &bytes[..4] == b"\x7fELF"
        && bytes[4] == 2
        && bytes[5] == 1
        && matches!(u16::from_le_bytes([bytes[16], bytes[17]]), 2 | 3)
        && matches!(u16::from_le_bytes([bytes[18], bytes[19]]), 62 | 183);
    if !elf_ok {
        bail!(
            "{} is not a 64-bit Linux executable for amd64 or arm64; take i3cm-runner from its release",
            runner.display()
        );
    }
    let sum = sha256_hex(&bytes);
    if want != sum {
        bail!("the runner's SHA-256 is {sum}, the release names {want}: not written");
    }
    for (rel, content) in o.files {
        write(dir, rel, content)?;
    }
    let bin = dir.join("offers/tools/bin");
    std::fs::create_dir_all(&bin).with_context(|| format!("cannot create {}", bin.display()))?;
    let target = bin.join("i3cm-runner");
    // a running tool container executes this file: replace it atomically (a new file renamed over
    // the old one) instead of writing into it, which Linux refuses while it runs (ETXTBSY)
    let same = std::fs::read(&target)
        .map(|b| sha256_hex(&b) == sum)
        .unwrap_or(false);
    if !same {
        let tmp = bin.join(format!(".i3cm-runner.{}", std::process::id()));
        let put = || -> anyhow::Result<()> {
            std::fs::write(&tmp, &bytes)
                .with_context(|| format!("cannot write {}", tmp.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            }
            std::fs::rename(&tmp, &target)
                .with_context(|| format!("cannot replace {}", target.display()))?;
            Ok(())
        };
        if let Err(e) = put() {
            // no half-written runner is left behind
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    println!("wrote {} (sha256 {sum})", target.display());
    write(
        dir,
        "tools/runner.sha256",
        &format!("{sum}  bin/i3cm-runner\n"),
    )?;
    println!("start: docker compose -f compose.ui.yaml -f offers/tools/{name}.yaml up -d");
    println!(
        "a drone joins the network i3cm-tool-{name} and reaches the runner at tool-{name}:8700 (files: :8701)"
    );
    Ok(())
}

/// Variables of an env file as Compose reads them: `KEY=VALUE` lines, comments and blank lines
/// skipped, one pair of surrounding quotes removed.
fn env_vars(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("export ").unwrap_or(l).split_once('='))
        .map(|(k, v)| {
            let v = v.trim();
            let v = if v.len() >= 2
                && ((v.starts_with('"') && v.ends_with('"'))
                    || (v.starts_with('\'') && v.ends_with('\'')))
            {
                &v[1..v.len() - 1]
            } else {
                // unquoted: ` #` starts a comment
                v.split_once(" #").map(|(a, _)| a.trim_end()).unwrap_or(v)
            };
            (k.trim().to_string(), v.to_string())
        })
        .collect()
}

fn env_get(vars: &[(String, String)], key: &str) -> Option<String> {
    vars.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

/// The settings `offers/office.env` held before this run (empty when there was none).
fn old_settings(dir: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(dir.join("offers/office.env"))
        .map(|t| env_vars(&t))
        .unwrap_or_default()
}

/// The offer enabled before: `I3CM_OFFICE_OFFER` in the old settings; written by 0.11.1 and
/// earlier without that line, the overlay of the other office offer that lies in offers/office.
fn previous_offer(dir: &Path, old: &[(String, String)], name: &str) -> Option<String> {
    if let Some(p) = env_get(old, "I3CM_OFFICE_OFFER").filter(|p| !p.is_empty()) {
        return Some(p);
    }
    OFFERS
        .iter()
        .map(|o| o.name)
        .find(|o| *o != name && dir.join(format!("offers/office/{o}.yaml")).is_file())
        .map(str::to_string)
}

/// The Compose line of an office offer with a command.
fn compose_line(name: &str, cmd: &str) -> String {
    format!(
        "docker compose -f compose.ui.yaml -f offers/office/{name}.yaml -f offers/office.local.yaml --env-file offers/office.env --env-file offers/office.local.env {cmd}"
    )
}

/// After switching from one office offer to another: the old office's container still runs
/// until it is removed with the old offer's Compose line (which keeps working: the settings it
/// needs stay in offers/office.env).
fn switch_note(dir: &Path, prev: Option<&str>, name: &str) {
    if let Some(p) = prev
        && p != name
        && OFFERS.iter().any(|o| o.name == p)
    {
        println!(
            "another office offer was enabled before ({p}): remove its container with\n  {}\nbefore you start the new one",
            compose_line(p, "rm -s -v office")
        );
    }
    // the operator's image and switches are for one office; they stay when the offer changes
    if prev.is_some_and(|p| p != name) {
        let local = std::fs::read_to_string(dir.join("offers/office.local.env"))
            .map(|t| env_vars(&t))
            .unwrap_or_default();
        for k in ["I3CM_OFFICE_IMAGE", "I3CM_OFFICE_EXTRA", "I3CM_OFFICE_TAG"] {
            if env_get(&local, k).is_some_and(|v| !v.is_empty()) {
                println!(
                    "offers/office.local.env sets {k} for the office before: check it fits {name}"
                );
            }
        }
    }
}

/// Settings kept from the old file whatever the offer: the ONLYOFFICE secret (a new one would cut
/// a running office off, and the old offer's Compose line needs it to remove its container) and,
/// for an offer without a version of its own, the old tag (the same reason).
fn keep_line(env: &mut String, old: &[(String, String)], key: &str) {
    if let Some(v) = env_get(old, key).filter(|v| !v.is_empty()) {
        env.push_str(&format!("{key}={v}\n"));
    }
}

/// Write an offer's overlay and the settings next to the compose file in `dir`. `key_uid` is the
/// owner of a new Collabora proof key (as root; default 1001, the user of `collabora/code`).
pub fn enable(
    dir: &Path,
    name: &str,
    public_url: &str,
    office_url: &str,
    key_uid: Option<u32>,
) -> Result<()> {
    let Some(o) = OFFERS.iter().find(|o| o.name == name) else {
        bail!("no offer {name}; `i3cm-server offers list` names them");
    };
    let old = old_settings(dir);
    let prev = previous_offer(dir, &old, name);
    let mut env = env_file(public_url, office_url)?;
    let tag = OFFICE_TAGS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, t)| *t)
        .unwrap_or_default();
    env.push_str(&format!("# the checked office version (another one goes into offers/office.local.env)\nI3CM_OFFICE_TAG={tag}\n"));
    env.push_str(&format!(
        "# the offer these settings were written for\nI3CM_OFFICE_OFFER={name}\n"
    ));
    // the editor API of ONLYOFFICE (conversion, commands) answers only signed requests; a secret
    // written by an earlier run stays, for every offer (switching back keeps the running office's
    // secret, and the old offer's Compose line still works)
    match env_get(&old, "I3CM_OFFICE_JWT").filter(|j| !j.is_empty()) {
        Some(j) => env.push_str(&format!("I3CM_OFFICE_JWT={j}\n")),
        None if name == "onlyoffice" => env.push_str(&format!("I3CM_OFFICE_JWT={}\n", secret()?)),
        None => {}
    }
    // named first: a later step that fails (no openssl) must not swallow it on the next run
    switch_note(dir, prev.as_deref(), name);
    for (rel, content) in o.files {
        write(dir, rel, content)?;
    }
    // the settings hold the office's secret: 0600 from the start
    write_private(dir, "office.env", &env)?;
    if name == "collabora" {
        proof_key(dir, key_uid.unwrap_or(COLLABORA_UID))?;
    } else if key_uid.is_some() {
        println!("--key-uid is for collabora only (ONLYOFFICE keeps its proof keys itself)");
    }
    local_files(dir)?;
    // ONLYOFFICE is ready only after its start script (see the health check in its overlay)
    let up = if name == "onlyoffice" {
        "up -d --wait"
    } else {
        "up -d"
    };
    println!("start: {}", compose_line(name, up));
    println!(
        "check: i3cm-server offers check {name}, and after the start {}",
        compose_line(name, "exec -T server i3cm-server offers check --live")
    );
    println!("{RESTART_NOTE}");
    Ok(())
}

/// The operator's files, created once when missing; existing ones are left exactly as they are.
fn local_files(dir: &Path) -> Result<()> {
    use std::io::Write;
    for (rel, content) in [
        ("office.local.env", LOCAL_ENV),
        ("office.local.yaml", LOCAL_YAML),
    ] {
        let p = dir.join("offers").join(rel);
        std::fs::create_dir_all(dir.join("offers"))?;
        // created only if absent, in one step: an existing file is never touched
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        match o.open(&p) {
            Ok(mut f) => {
                f.write_all(content.as_bytes())
                    .with_context(|| format!("cannot write {}", p.display()))?;
                println!(
                    "wrote {} (the operator's; never changed again)",
                    p.display()
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                println!("kept {} (the operator's)", p.display())
            }
            Err(e) => return Err(e).with_context(|| format!("cannot create {}", p.display())),
        }
    }
    Ok(())
}

/// A new RSA key (PEM) at `key`, which must not exist: created with 0600 (`O_EXCL`, so a symlink
/// planted there is refused), filled from openssl's output through that handle, then given its
/// owner (as root) and mode through the same handle; nothing goes by path after the create.
/// Removed again when anything fails.
fn new_key(key: &Path, owner: Option<(u32, u32)>, mode: u32) -> Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o
        .open(key)
        .with_context(|| format!("cannot create {}", key.display()))?;
    let fill = |f: &mut std::fs::File| -> Result<()> {
        let run = |args: &[&str]| std::process::Command::new("openssl").args(args).output();
        let hint = "openssl is needed to create the office's proof key (or create offers/office/keys/proof_key yourself: openssl genrsa -traditional 2048; before OpenSSL 3: openssl genrsa 2048)";
        let mut st = run(&["genrsa", "-traditional", "2048"]).context(hint)?;
        // OpenSSL before 3 (and LibreSSL) know no -traditional and write that form anyway
        if !st.status.success() {
            st = run(&["genrsa", "2048"]).context(hint)?;
        }
        if !st.status.success() || !st.stdout.starts_with(b"-----BEGIN RSA PRIVATE KEY-----") {
            bail!(
                "openssl could not create the key: {}",
                String::from_utf8_lossy(&st.stderr).trim()
            );
        }
        f.write_all(&st.stdout)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some((uid, gid)) = owner {
                std::os::unix::fs::fchown(&*f, Some(uid), Some(gid))?;
            }
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = (owner, mode);
        f.sync_all()?;
        Ok(())
    };
    if let Err(e) = fill(&mut f) {
        // no empty or half key left behind (a later run would keep it)
        drop(f);
        let _ = std::fs::remove_file(key);
        return Err(e.context(format!("cannot write {}", key.display())));
    }
    Ok(())
}

/// The proof key of Collabora (RSA, PEM), written once with `openssl`; an existing key stays
/// (`offers rotate-key` replaces it). The directory is for the operator only; the file is readable
/// for the office's user (`uid`) inside its container.
fn proof_key(dir: &Path, uid: u32) -> Result<()> {
    let keys = dir.join("offers/office/keys");
    let key = keys.join("proof_key");
    if key.is_file() {
        println!("kept {}", key.display());
        if uid != COLLABORA_UID {
            println!(
                "--key-uid changes nothing for an existing key: `i3cm-server offers rotate-key collabora --key-uid {uid}` writes a new one for that owner"
            );
        }
        return Ok(());
    }
    // the directory for the operator only (0700 from the start)
    let mut db = std::fs::DirBuilder::new();
    db.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut db, 0o700);
    db.create(&keys)
        .with_context(|| format!("cannot create {}", keys.display()))?;
    // the office reads the key as its own user through a bind mount: as root the key goes to that
    // user with 0600; otherwise it must stay readable (0644), protected by the directory (0700)
    #[cfg(unix)]
    let root = unsafe { libc_geteuid() } == 0;
    #[cfg(not(unix))]
    let root = false;
    if root {
        new_key(&key, Some((uid, uid)), 0o600)?;
    } else {
        if uid != COLLABORA_UID {
            println!(
                "--key-uid {uid} works as root only: the key stays yours, readable for all (0644) in a directory for you only (0700)"
            );
        }
        new_key(&key, None, 0o644)?;
    }
    println!("wrote {} (proof key of the office)", key.display());
    Ok(())
}

/// Replace Collabora's proof key with a new one, with the old key's owner and mode (or the owner
/// `key_uid`): written next to it, then renamed over it, so the office never reads half a key. No
/// copy of the old key stays. The office reads the new key after its restart.
pub fn rotate_key(dir: &Path, name: &str, key_uid: Option<u32>) -> Result<()> {
    if name != "collabora" {
        bail!(
            "only collabora has its proof key in offers/office/keys; ONLYOFFICE keeps its keys in its own data"
        );
    }
    let keys = dir.join("offers/office/keys");
    let key = keys.join("proof_key");
    match std::fs::metadata(&key) {
        Ok(m) if m.is_file() => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => bail!(
            "cannot read {}: it belongs to another user; run the command with sudo",
            key.display()
        ),
        _ => bail!(
            "no proof key {}: `i3cm-server offers enable collabora` writes the first one",
            key.display()
        ),
    }
    let next = keys.join("proof_key.new");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m =
            std::fs::metadata(&key).with_context(|| format!("cannot read {}", key.display()))?;
        let (uid, gid) = match key_uid {
            Some(u) => (u, u),
            None => (m.uid(), m.gid()),
        };
        let mode = m.mode() & 0o777;
        let me = unsafe { libc_geteuid() };
        if me != 0 && uid != me {
            bail!(
                "the key belongs to uid {uid}: only root can give the new key that owner; run the command with sudo"
            );
        }
        // a leftover of an interrupted run goes first
        let _ = std::fs::remove_file(&next);
        new_key(&next, (me == 0).then_some((uid, gid)), mode)?;
        if let Err(e) = std::fs::rename(&next, &key) {
            let _ = std::fs::remove_file(&next);
            return Err(e).with_context(|| format!("cannot replace {}", key.display()));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = key_uid;
        new_key(&next, None, 0o600)?;
        std::fs::rename(&next, &key)
            .with_context(|| format!("cannot replace {}", key.display()))?;
    }
    println!("wrote {} (new proof key of the office)", key.display());
    println!("next: {}", compose_line("collabora", "restart office"));
    println!(
        "then: {}",
        compose_line(
            "collabora",
            "exec -T server i3cm-server offers check --live"
        )
    );
    println!(
        "the server reads the office's new key at the first call it refuses for its proof (once a minute at most; otherwise within 5 minutes); no copy of the old key was kept"
    );
    Ok(())
}

/// An office run elsewhere: only the settings of the server and the proxy.
pub fn external(dir: &Path, office_url: &str, public_url: &str) -> Result<()> {
    let old = old_settings(dir);
    let prev = previous_offer(dir, &old, "external");
    let mut env = env_file(public_url, office_url)?;
    env.push_str("# the offer these settings were written for\nI3CM_OFFICE_OFFER=external\n");
    // kept for the Compose line of an office offer enabled before (it removes its container)
    keep_line(&mut env, &old, "I3CM_OFFICE_TAG");
    keep_line(&mut env, &old, "I3CM_OFFICE_JWT");
    switch_note(dir, prev.as_deref(), "external");
    write(
        dir,
        "office/external.yaml",
        include_str!("../../../deploy/offers/office/external.yaml"),
    )?;
    write_private(dir, "office.env", &env)?;
    local_files(dir)?;
    println!("start: {}", compose_line("external", "up -d"));
    println!(
        "check: i3cm-server offers check external, and after the start {}",
        compose_line("external", "exec -T server i3cm-server offers check --live")
    );
    println!("{RESTART_NOTE}");
    Ok(())
}

/// The result of one check of `offers check`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

/// One line of `offers check`: the level and what was found (with the remedy). Never a secret.
#[derive(Debug)]
pub struct Finding {
    pub level: Level,
    pub text: String,
}

fn found(level: Level, text: impl Into<String>) -> Finding {
    Finding {
        level,
        text: text.into(),
    }
}

/// Owner and mode (permission bits) of a file, as `offers check` reads them; a parameter so that
/// tests can give owners they cannot set without root.
pub type Meta<'a> = &'a dyn Fn(&Path) -> Option<(u32, u32)>;

/// Owner and mode from the file system.
pub fn file_meta(p: &Path) -> Option<(u32, u32)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p)
            .ok()
            .map(|m| (m.uid(), m.mode() & 0o7777))
    }
    #[cfg(not(unix))]
    {
        p.exists().then_some((0, 0o600))
    }
}

/// A Compose address the office port is published on, on the loopback address only.
fn loopback(bind: &str) -> bool {
    bind.starts_with("127.") || bind.starts_with("localhost:") || bind.starts_with("[::1]:")
}

/// An image reference that pins nothing: `latest`, or no tag and no digest.
fn moving_image(image: &str) -> bool {
    if image.contains('@') {
        return false;
    }
    let last = image.rsplit('/').next().unwrap_or(image);
    match last.split_once(':') {
        Some((_, tag)) => tag.is_empty() || tag == "latest",
        None => true,
    }
}

/// The checks of the files on the host (`offers check <offer>`): what `offers enable` (or
/// `offers external`) wrote, the operator's settings, the proof key. Needs no database and no
/// network. Without `name`, the offer the settings were written for.
pub fn check_files(dir: &Path, name: Option<&str>, meta: Meta) -> Vec<Finding> {
    use Level::*;
    let mut out = vec![];
    let env_path = dir.join("offers/office.env");
    let env_text = match std::fs::read_to_string(&env_path) {
        Result::Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            out.push(found(
                Fail,
                format!(
                    "cannot read {}: run the check as the user who wrote it (or with sudo)",
                    env_path.display()
                ),
            ));
            return out;
        }
        Err(_) => {
            out.push(found(
                Fail,
                format!(
                    "no {}: run `i3cm-server offers enable <offer>` (or `offers external`)",
                    env_path.display()
                ),
            ));
            return out;
        }
    };
    let env = env_vars(&env_text);
    let written_for = env_get(&env, "I3CM_OFFICE_OFFER").filter(|o| !o.is_empty());
    let Some(name) = name.map(str::to_string).or(written_for.clone()) else {
        out.push(found(Fail, "offers/office.env names no offer (written by an earlier version): name the offer, or run `offers enable` again"));
        return out;
    };
    let files: Vec<(&str, &str)> = if name == "external" {
        vec![(
            "office/external.yaml",
            include_str!("../../../deploy/offers/office/external.yaml"),
        )]
    } else if let Some(o) = OFFERS.iter().find(|o| o.name == name) {
        o.files.to_vec()
    } else {
        out.push(found(
            Fail,
            format!("no office offer {name}: collabora, onlyoffice or external"),
        ));
        return out;
    };
    let again = if name == "external" {
        "run `i3cm-server offers external <office-url>` again".to_string()
    } else {
        format!("run `i3cm-server offers enable {name}` again")
    };
    match written_for.as_deref() {
        Some(w) if w != name => out.push(found(
            Fail,
            format!("offers/office.env was written for {w}, not {name}: {again}, or check {w}"),
        )),
        Some(_) => out.push(found(Ok, format!("offers/office.env written for {name}"))),
        None => out.push(found(
            Fail,
            format!("offers/office.env names no offer (written by an earlier version): {again}"),
        )),
    }
    // the generated files, exactly as this kernel writes them
    for (rel, content) in &files {
        let p = dir.join("offers").join(rel);
        match std::fs::read_to_string(&p) {
            Result::Ok(t) if t == *content => out.push(found(Ok, format!("offers/{rel} as this version writes it"))),
            Result::Ok(_) => out.push(found(Fail, format!("offers/{rel} differs from what this version writes: {again} (your changes belong in offers/office.local.yaml)"))),
            Err(_) => out.push(found(Fail, format!("offers/{rel} is missing: {again}"))),
        }
    }
    // the settings: 0600 (they hold the office's secret) and every variable enable writes
    match meta(&env_path) {
        Some((_, mode)) if mode & 0o077 == 0 => out.push(found(Ok, "offers/office.env is for its owner only")),
        Some((_, mode)) => out.push(found(Fail, format!("offers/office.env has mode {mode:04o}: it holds the office's secret; chmod 600 offers/office.env"))),
        None => out.push(found(Fail, "offers/office.env: owner and mode unreadable")),
    }
    let mut want: Vec<String> =
        env_vars(&env_file("https://a.example", "https://b.example").unwrap_or_default())
            .into_iter()
            .map(|(k, _)| k)
            .collect();
    want.push("I3CM_OFFICE_OFFER".into());
    if name != "external" {
        want.push("I3CM_OFFICE_TAG".into());
    }
    if name == "onlyoffice" {
        want.push("I3CM_OFFICE_JWT".into());
    }
    let missing: Vec<&String> = want
        .iter()
        .filter(|k| env_get(&env, k).is_none_or(|v| v.is_empty()))
        .collect();
    if missing.is_empty() {
        out.push(found(Ok, "offers/office.env has every setting"));
    } else {
        out.push(found(
            Fail,
            format!(
                "offers/office.env lacks {}: {again}",
                missing
                    .iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    // what counts: offers/office.local.env wins over offers/office.env
    let local_text =
        std::fs::read_to_string(dir.join("offers/office.local.env")).unwrap_or_default();
    let mut eff = env.clone();
    eff.extend(env_vars(&local_text));
    let get = |k: &str| env_get(&eff, k).filter(|v| !v.is_empty());
    let local_yaml =
        std::fs::read_to_string(dir.join("offers/office.local.yaml")).unwrap_or_default();
    let yaml_sets = |k: &str| local_yaml.lines().any(|l| l.trim_start().starts_with(k));
    if name != "external" {
        let pin = OFFICE_TAGS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, t)| *t)
            .unwrap_or_default();
        match get("I3CM_OFFICE_IMAGE") {
            Some(img) if moving_image(&img) => out.push(found(Fail, format!("I3CM_OFFICE_IMAGE={img} names no fixed version: give a tag (not latest) or a digest"))),
            Some(img) => out.push(found(Warn, format!("image {img} (I3CM_OFFICE_IMAGE): not the image this version of i3cm was checked with ({}); check editing and saving by hand{}", format!("{}:{pin}", if name == "collabora" { "collabora/code" } else { "onlyoffice/documentserver" }), if name == "onlyoffice" { ", and that the office becomes healthy (the health check follows the start script of the checked version)" } else { "" }))),
            None if yaml_sets("image:") => out.push(found(Warn, "offers/office.local.yaml sets the image: it wins over the pinned version and I3CM_OFFICE_TAG; give it as I3CM_OFFICE_IMAGE in offers/office.local.env instead (offers check then checks it)")),
            None => match get("I3CM_OFFICE_TAG") {
                None => out.push(found(Fail, format!("I3CM_OFFICE_TAG is empty: {again}"))),
                Some(t) if t == "latest" => out.push(found(Fail, "I3CM_OFFICE_TAG=latest: give a fixed version (offers/office.local.env)")),
                Some(t) if t != pin => out.push(found(Warn, format!("I3CM_OFFICE_TAG={t}: this version of i3cm was checked with {pin}"))),
                Some(t) => out.push(found(Ok, format!("office version {t} (checked)"))),
            },
        }
        match get("I3CM_OFFICE_BIND") {
            Some(b) if loopback(&b) => out.push(found(Ok, format!("office port on the loopback address ({b})"))),
            Some(b) => out.push(found(Warn, format!("I3CM_OFFICE_BIND={b} publishes the plain office port on all addresses: for tests only; behind a TLS proxy use 127.0.0.1:9980"))),
            None => out.push(found(Ok, "office port on the loopback address (default)")),
        }
    }
    for (k, what) in [
        ("I3CM_PUBLIC_URL", "the public URL"),
        ("I3CM_OFFICE_URL", "the office URL"),
    ] {
        match get(k) {
            Some(u) => {
                let host = u.split_once("://").map(|(_, r)| r).unwrap_or("");
                let local = host.starts_with("localhost")
                    || host.starts_with("127.")
                    || host.starts_with("[::1]");
                if u.starts_with("https://") && !local {
                    out.push(found(Ok, format!("{what} {u}")));
                } else {
                    out.push(found(
                        Warn,
                        format!("{what} {u} is not https:// on a public host: for tests only"),
                    ));
                }
            }
            None => out.push(found(Fail, format!("{k} is empty: {again}"))),
        }
    }
    if name == "collabora" {
        let keys = dir.join("offers/office/keys");
        let key = keys.join("proof_key");
        match meta(&keys) {
            Some((_, m)) if m & 0o777 == 0o700 => {
                out.push(found(Ok, "offers/office/keys is for its owner only"))
            }
            Some((_, m)) => out.push(found(
                Fail,
                format!("offers/office/keys has mode {m:04o}: chmod 700 offers/office/keys"),
            )),
            None => out.push(found(
                Fail,
                format!("offers/office/keys is missing: {again}"),
            )),
        }
        match meta(&key) {
            None => out.push(found(Fail, format!("no proof key offers/office/keys/proof_key, or not readable for this user: {again}, or run the check with sudo"))),
            Some((uid, m)) => {
                let m = m & 0o777;
                let private = m & 0o077 == 0 && m & 0o400 != 0;
                if m == 0o644 || (private && uid == COLLABORA_UID) {
                    out.push(found(Ok, format!("proof key readable for the office (uid {uid}, mode {m:04o})")));
                } else if private {
                    out.push(found(Warn, format!("proof key belongs to uid {uid} with mode {m:04o}: the office (uid {COLLABORA_UID} in collabora/code) reads it only if it runs as {uid} (rootless Docker, another image); otherwise it starts without proof key")));
                } else {
                    out.push(found(Fail, format!("proof key has mode {m:04o}: 0600 for the office's user (as root: chown {COLLABORA_UID}:{COLLABORA_UID}) or 0644 in the 0700 directory")));
                }
                match std::fs::read_to_string(&key) {
                    Result::Ok(t) if t.starts_with("-----BEGIN RSA PRIVATE KEY-----") => out.push(found(Ok, "proof key is an RSA key (PEM)")),
                    Result::Ok(_) => out.push(found(Fail, "proof key is no RSA key in PEM form: `i3cm-server offers rotate-key collabora` writes a new one")),
                    Err(_) => out.push(found(Warn, "proof key not readable for this user: run the check as root to check its form")),
                }
            }
        }
    }
    if name == "onlyoffice" && get("I3CM_OFFICE_JWT").is_none() {
        out.push(found(Fail, format!("I3CM_OFFICE_JWT is empty: {again}")));
    }
    if name == "onlyoffice" && get("I3CM_OFFICE_EXTRA").is_some() {
        out.push(found(
            Warn,
            "I3CM_OFFICE_EXTRA is set: it holds Collabora switches; ONLYOFFICE ignores it",
        ));
    }
    for k in ["extra_params:", "aliasgroup1:"] {
        if yaml_sets(k) {
            out.push(found(Warn, format!("offers/office.local.yaml sets {}: it replaces the overlay's value; compare it with offers/office/{name}.yaml after every upgrade", k.trim_end_matches(':'))));
        }
    }
    // the overlay of the other office offer: its container may still run
    for o in OFFERS.iter().filter(|o| o.name != name) {
        if dir.join(format!("offers/office/{}.yaml", o.name)).is_file() {
            out.push(found(Warn, format!("offers/office/{}.yaml lies there too: is its office removed ({})? Then delete its files in offers/office", o.name, compose_line(o.name, "rm -s -v office"))));
        }
    }
    out
}

/// What `offers check --live` reads from the environment of the server container.
#[derive(Default)]
pub struct LiveSettings {
    pub discovery: Option<String>,
    pub office_origin: Option<String>,
    pub public_url: Option<String>,
    pub proof: Option<String>,
}

impl LiveSettings {
    pub fn from_env() -> Self {
        let v = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        LiveSettings {
            discovery: v("I3CM_WOPI_DISCOVERY"),
            office_origin: v("I3CM_OFFICE_ORIGIN"),
            public_url: v("I3CM_PUBLIC_URL"),
            proof: v("I3CM_WOPI_PROOF"),
        }
    }
}

/// The checks of the running instance (`offers check --live`, inside the server container): the
/// discovery as the server reads it, the proof key, the actions on the office origin, the proof
/// mode. Reads the discovery itself; what the running server took over shows `GET /v1/office`.
pub async fn check_live(s: &LiveSettings) -> Vec<Finding> {
    use Level::*;
    let mut out = vec![];
    match s.proof.as_deref() {
        None | Some("enforce") => out.push(found(
            Ok,
            format!(
                "I3CM_WOPI_PROOF {} (enforce)",
                if s.proof.is_none() {
                    "unset"
                } else {
                    "enforce"
                }
            ),
        )),
        Some("log") => out.push(found(
            Warn,
            "I3CM_WOPI_PROOF=log: proofs are only logged; for development tenants only",
        )),
        Some(p) => out.push(found(
            Fail,
            format!("I3CM_WOPI_PROOF={p}: use enforce (or leave it unset)"),
        )),
    }
    match &s.public_url {
        Some(u) => out.push(found(Ok, format!("I3CM_PUBLIC_URL {u}"))),
        None => out.push(found(
            Fail,
            "I3CM_PUBLIC_URL is not set: the office's proofs cannot be checked",
        )),
    }
    let Some(url) = &s.discovery else {
        out.push(found(Fail, "I3CM_WOPI_DISCOVERY is not set: run the check inside the server container (`... exec -T server i3cm-server offers check --live`)"));
        return out;
    };
    let body = match i3cm_api::wopi::fetch_discovery_body(url).await {
        Result::Ok(b) => b,
        Err(e) => {
            out.push(found(Fail, format!("{e}: is the office up (and healthy)?")));
            return out;
        }
    };
    let xml = String::from_utf8_lossy(&body);
    match i3cm_api::wopi::parse_discovery(&xml) {
        Result::Ok((Some(_), _)) => out.push(found(Ok, "proof key announced")),
        Result::Ok((None, _)) => out.push(found(Fail, "the discovery announces no proof key: every call of the office is refused (Collabora: is offers/office/keys/proof_key readable for the office? see `offers check collabora`)")),
        Err(e) => out.push(found(Fail, e)),
    }
    let want = i3cm_api::wopi::allowed_origin(url, s.office_origin.as_deref());
    match i3cm_api::wopi::parse_actions(&xml) {
        Result::Ok(all) => {
            let total = all.len();
            let kept = i3cm_api::wopi::same_origin(all, want.clone());
            let mut exts: Vec<&str> = kept.iter().map(|a| a.ext.as_str()).collect();
            exts.sort();
            exts.dedup();
            let origin = want.unwrap_or_else(|| "(none)".into());
            if kept.is_empty() {
                out.push(found(Fail, format!("discovery {url}: none of its {total} actions is on the office origin {origin}: I3CM_OFFICE_URL must be the origin the office's pages are on")));
            } else {
                out.push(found(
                    Ok,
                    format!("discovery {url} ({} extensions on {origin})", exts.len()),
                ));
            }
        }
        Err(e) => out.push(found(Fail, e)),
    }
    out
}

/// Print the findings, one line each; the exit status: 1 with a failure (with `strict` also with a
/// warning), else 0.
pub fn report(findings: &[Finding], strict: bool) -> i32 {
    for f in findings {
        let l = match f.level {
            Level::Ok => "ok  ",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        };
        println!("{l}  {}", f.text);
    }
    let worst = findings.iter().map(|f| f.level).max().unwrap_or(Level::Ok);
    i32::from(worst == Level::Fail || (strict && worst == Level::Warn))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_urls() {
        let e = env_file("https://erp.example.com/", "https://office.example.com").unwrap();
        // TLS ends in front: the plain office port only on the loopback address, never on 443
        assert!(
            e.contains("I3CM_OFFICE_HOST=office.example.com\n")
                && e.contains("I3CM_OFFICE_BIND=127.0.0.1:9980\n")
                && e.contains("I3CM_OFFICE_TLS=true\n"),
            "{e}"
        );
        assert!(!e.contains("443"), "{e}");
        assert!(
            e.contains("I3CM_WOPI_SRC_RX=https://erp\\.example\\.com/wopi/files/[0-9a-f]{8}-"),
            "{e}"
        );
        assert!(e.contains("I3CM_WOPI_SRC_RX_ENC=https%3A%2F%2Ferp\\.example\\.com%2Fwopi%2Ffiles%2F[0-9a-f]{8}-"), "{e}");
        assert!(
            e.contains("I3CM_OFFICE_PROXY_IP=172.31.250.2\n")
                && e.contains("I3CM_OFFICE_SUBNET=172.31.250.0/24\n"),
            "{e}"
        );
        let e = env_file("http://10.0.0.5:8090", "http://10.0.0.5:9980").unwrap();
        assert!(
            e.contains("I3CM_OFFICE_HOST=10.0.0.5:9980\n") && e.contains("I3CM_OFFICE_BIND=9980\n"),
            "{e}"
        );
        assert!(env_file("https://erp", "https://o;rm -rf").is_err());
        assert!(env_file("https://erp", "https://o\"x").is_err());
        assert!(env_file("erp", "https://o").is_err());
        assert!(env_file("https://erp", "https://o/path").is_err());
        assert!(env_file("https://erp", "ftp://o").is_err());
    }

    #[test]
    fn overlays_publish_no_port_of_the_office() {
        for o in OFFERS {
            let (_, yaml) = o.files.iter().find(|(p, _)| p.ends_with(".yaml")).unwrap();
            let office = yaml
                .split("\n  office:\n")
                .nth(1)
                .unwrap()
                .split("\n  server:\n")
                .next()
                .unwrap();
            assert!(
                !office.contains("ports:"),
                "{}: the office publishes no port",
                o.name
            );
            assert!(
                yaml.contains("I3CM_OFFICE_ORIGIN: ${I3CM_OFFICE_URL}"),
                "{}: the proxy allows the office origin",
                o.name
            );
            assert!(
                yaml.contains("${I3CM_OFFICE_BIND:-127.0.0.1:9980}:9980"),
                "{}: the plain office port is bound as configured",
                o.name
            );
        }
    }

    #[test]
    fn tools_run_the_runner_alone_on_an_internal_network() {
        for o in TOOLS {
            let (_, yaml) = o.files[0];
            assert!(
                !yaml.contains("ports:") && !yaml.contains("expose:"),
                "{}: no published port",
                o.name
            );
            assert!(
                !yaml.contains("docker.sock") && !yaml.contains("privileged"),
                "{}: no Docker socket, not privileged",
                o.name
            );
            assert!(
                yaml.contains("entrypoint: [\"/i3cm/i3cm-runner\"]"),
                "{}: the runner is the entrypoint",
                o.name
            );
            assert!(
                yaml.contains("./offers/tools/bin/i3cm-runner:/i3cm/i3cm-runner:ro"),
                "{}: the runner is mounted read-only",
                o.name
            );
            assert!(
                yaml.contains(&format!("networks: [tool-{}]", o.name)),
                "{}: only its own network",
                o.name
            );
            assert!(
                yaml.contains(&format!("name: i3cm-tool-{}\n    internal: true", o.name)),
                "{}: the network is internal",
                o.name
            );
            assert!(
                !yaml.contains("\n  server:")
                    && !yaml.contains("\n  web:")
                    && !yaml.contains("\n  office:"),
                "{}: nothing shared with the server or the office",
                o.name
            );
            assert!(
                !yaml.contains(":-latest}"),
                "{}: no moving default tag",
                o.name
            );
        }
    }

    #[test]
    fn a_tool_offer_checks_the_runner() {
        let dir = std::env::temp_dir().join(format!("i3cm-offers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let runner = dir.join("runner");
        // an ELF header: 64 bit, little endian, machine at offset 18
        let elf_t = |e_type: u16, machine: u16| {
            let mut b = b"\x7fELF\x02\x01\x01".to_vec();
            b.resize(16, 0);
            b.extend_from_slice(&e_type.to_le_bytes());
            b.extend_from_slice(&machine.to_le_bytes());
            b.resize(64, 0);
            b.extend_from_slice(b"rest of a runner");
            b
        };
        let elf = |machine: u16| elf_t(2, machine);
        std::fs::write(&runner, b"#!/bin/sh\necho\n").unwrap();
        assert!(
            tool(&dir, "ocrmypdf", &runner, &sha256_hex(b"#!/bin/sh\necho\n")).is_err(),
            "a script is no runner"
        );
        std::fs::write(&runner, elf(3)).unwrap();
        assert!(
            tool(&dir, "ocrmypdf", &runner, &sha256_hex(&elf(3))).is_err(),
            "an i386 binary is no runner here"
        );
        std::fs::write(&runner, elf(62)).unwrap();
        let sum = sha256_hex(&elf(62));
        assert!(
            tool(&dir, "ocrmypdf", &runner, &"0".repeat(64)).is_err(),
            "another checksum is refused"
        );
        assert!(
            tool(&dir, "ocrmypdf", &runner, "").is_err()
                && tool(&dir, "ocrmypdf", &runner, "abc").is_err(),
            "a checksum is required"
        );
        assert!(
            !dir.join("offers/tools/ocrmypdf.yaml").exists(),
            "nothing written when refused"
        );
        // an object file (ET_REL) or a header cut short is no runner either
        std::fs::write(&runner, elf_t(1, 62)).unwrap();
        assert!(
            tool(&dir, "ocrmypdf", &runner, &sha256_hex(&elf_t(1, 62))).is_err(),
            "an object file is no runner"
        );
        let short = elf(62)[..40].to_vec();
        std::fs::write(&runner, &short).unwrap();
        assert!(
            tool(&dir, "ocrmypdf", &runner, &sha256_hex(&short)).is_err(),
            "a cut header is no runner"
        );
        std::fs::write(&runner, elf(62)).unwrap();
        tool(&dir, "ocrmypdf", &runner, &sum.to_uppercase()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("offers/tools/runner.sha256")).unwrap(),
            format!("{sum}  bin/i3cm-runner\n")
        );
        // a running tool keeps executing the old file: the new runner replaces it by rename, so a
        // file held open for reading (as an executing one is) keeps its old content
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let held = std::fs::File::open(dir.join("offers/tools/bin/i3cm-runner")).unwrap();
            let ino = held.metadata().unwrap().ino();
            let mut newer = elf(183);
            newer.extend_from_slice(b"v2");
            std::fs::write(&runner, &newer).unwrap();
            tool(&dir, "docling", &runner, &sha256_hex(&newer)).unwrap();
            let now = std::fs::metadata(dir.join("offers/tools/bin/i3cm-runner")).unwrap();
            assert_ne!(
                now.ino(),
                ino,
                "replaced by a new file, not written into the running one"
            );
            assert_eq!(
                std::fs::read(dir.join("offers/tools/bin/i3cm-runner")).unwrap(),
                newer
            );
            std::fs::write(&runner, elf(62)).unwrap();
        }
        assert!(
            dir.join("offers/tools/bin/i3cm-runner").is_file()
                && dir.join("offers/tools/ocrmypdf.yaml").is_file()
        );
        assert!(tool(&dir, "nmap", &runner, &sum).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `offers enable` keeps what the operator set: the local files stay untouched, the tag is
    /// pinned (never `latest`), the office's secret survives a second run.
    #[test]
    fn enable_keeps_the_operators_settings_and_pins_the_version() {
        let dir = std::env::temp_dir().join(format!("i3cm-offers-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        enable(
            &dir,
            "onlyoffice",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        let env1 = std::fs::read_to_string(dir.join("offers/office.env")).unwrap();
        assert!(env1.contains("I3CM_OFFICE_TAG=10.0.0.1\n"), "{env1}");
        let jwt = |e: &str| {
            e.lines()
                .find_map(|l| l.strip_prefix("I3CM_OFFICE_JWT=").map(str::to_string))
                .unwrap()
        };
        std::fs::write(
            dir.join("offers/office.local.env"),
            "I3CM_OFFICE_TAG=9.3.0.1\nI3CM_OFFICE_MEMORY=6g\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("offers/office.local.yaml"),
            "services:\n  office:\n    image: registry.example.com/office:1\n",
        )
        .unwrap();
        enable(
            &dir,
            "onlyoffice",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        let env2 = std::fs::read_to_string(dir.join("offers/office.env")).unwrap();
        assert_eq!(jwt(&env1), jwt(&env2), "the secret stays");
        assert_eq!(
            std::fs::read_to_string(dir.join("offers/office.local.env")).unwrap(),
            "I3CM_OFFICE_TAG=9.3.0.1\nI3CM_OFFICE_MEMORY=6g\n"
        );
        assert!(
            std::fs::read_to_string(dir.join("offers/office.local.yaml"))
                .unwrap()
                .contains("registry.example.com/office:1")
        );
        for o in OFFERS {
            let (_, yaml) = o.files.iter().find(|(p, _)| p.ends_with(".yaml")).unwrap();
            assert!(
                !yaml.contains(":-latest") && yaml.contains("${I3CM_OFFICE_TAG:?"),
                "{}: no silent latest",
                o.name
            );
            assert!(
                OFFICE_TAGS
                    .iter()
                    .any(|(n, t)| *n == o.name && !t.is_empty() && *t != "latest"),
                "{}: a pinned tag",
                o.name
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Both office proxies deny by default: one catch-all location answers 403; the office sees the
    /// configured host; parameter names are guarded; the error log is critical-only; the access
    /// log line holds neither the query nor (Collabora) the document path; the kernel's discovery
    /// is on a port of its own.
    #[test]
    fn office_proxies_deny_by_default_and_log_without_tokens() {
        for o in OFFERS {
            let (_, conf) = o.files.iter().find(|(p, _)| p.ends_with(".conf")).unwrap();
            let (_, yaml) = o.files.iter().find(|(p, _)| p.ends_with(".yaml")).unwrap();
            let main = conf.split("listen 9981;").next().unwrap();
            assert!(
                main.contains(
                    "location / {\n        set $office_denied denied;\n        return 403;"
                ),
                "{}: deny by default",
                o.name
            );
            assert!(
                main.contains("error_log /var/log/nginx/error.log crit;")
                    && main.contains("access_log /var/log/nginx/access.log office_noquery;"),
                "{}",
                o.name
            );
            assert!(
                main.contains("proxy_set_header Host ${I3CM_OFFICE_HOST};")
                    && main.contains("proxy_set_header X-Forwarded-Host ${I3CM_OFFICE_HOST};")
                    && !conf.contains("$http_host"),
                "{}: the configured host",
                o.name
            );
            assert!(
                main.contains(r#"if ($args ~ "(^|&)[A-Za-z0-9_-]*[^A-Za-z0-9_=&-]")"#)
                    && main.contains(r#"if ($args ~* "(^|&)wopisrc=.*&wopisrc=")"#),
                "{}: parameter names guarded",
                o.name
            );
            assert!(
                !main.contains("hosting/discovery"),
                "{}: discovery not from outside",
                o.name
            );
            assert!(
                conf.contains("listen 9981;")
                    && yaml.contains("I3CM_WOPI_DISCOVERY: http://web:9981/hosting/discovery"),
                "{}: the kernel's port",
                o.name
            );
            // the actions name the office URL, not the discovery's port: the kernel keeps them
            assert!(
                yaml.split("  web:")
                    .next()
                    .unwrap()
                    .contains("I3CM_OFFICE_ORIGIN: ${I3CM_OFFICE_URL}"),
                "{}: the server knows the office origin",
                o.name
            );
            assert!(
                !yaml.contains("9981:"),
                "{}: the kernel's port is not published",
                o.name
            );
            let log = conf
                .lines()
                .find(|l| l.starts_with("log_format office_noquery"))
                .unwrap();
            assert!(
                !log.contains("$request_uri")
                    && !log.contains("$args")
                    && !log.contains("$query_string")
                    && !log.contains("\"$request\""),
                "{}: {log}",
                o.name
            );
        }
        let c = OFFERS
            .iter()
            .find(|o| o.name == "collabora")
            .unwrap()
            .files
            .iter()
            .find(|(p, _)| p.ends_with(".conf"))
            .unwrap()
            .1;
        assert!(
            c.contains("$office_log_path") && c.contains("~^/cool/ /cool/-;"),
            "collabora: the document path (with its token) is not logged"
        );
        assert!(
            c.contains("^/(cool|lool)/${I3CM_WOPI_PATH_RX}"),
            "collabora: document paths of this instance only"
        );
        assert!(
            c.contains(r#"location ~ "^/browser/[^/]+/(?!admin/)""#)
                && !c.contains("location ^~ /browser/"),
            "collabora: the editor's assets, not the admin console"
        );
        assert!(
            c.contains(r#"location ~ "^/(cool|lool)/(ws|collab/ws|clipboard|media)$""#),
            "collabora: the WebSocket, clipboard and media with a WOPISrc"
        );
        assert!(
            c.contains(r#"if ($request_uri ~* "^/(cool|lool)/[^?]*(\.|%2e)(\.|%2e)")"#),
            "collabora: no `..` in the raw document path"
        );
    }

    /// The WOPISrc filter of the proxy, as nginx applies it (`~`, case-sensitive, anchored in the template):
    /// only this instance's `/wopi/files/<id>` (and `/contents`), plain or URL-encoded.
    #[test]
    fn the_proxy_accepts_only_wopi_files_of_this_instance() {
        let o = OFFERS.iter().find(|o| o.name == "onlyoffice").unwrap();
        let (_, conf) = o.files.iter().find(|(p, _)| p.ends_with(".conf")).unwrap();
        let e = env_file("http://web", "http://web:9980").unwrap();
        let var = |k: &str| {
            e.lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .unwrap()
                .to_string()
        };
        let filters: Vec<regex::Regex> = ["I3CM_WOPI_SRC_RX", "I3CM_WOPI_SRC_RX_ENC"]
            .iter()
            .map(|k| {
                // the pattern exactly as the template writes it, with the variable filled in
                let line = conf
                    .lines()
                    .find(|l| l.contains(&format!("${{{k}}}")) && l.contains("$arg_wopisrc"))
                    .unwrap();
                let pat = line
                    .split('"')
                    .nth(1)
                    .unwrap()
                    .replace(&format!("${{{k}}}"), &var(k));
                regex::Regex::new(&pat).unwrap()
            })
            .collect();
        let ok = |v: &str| filters.iter().any(|r| r.is_match(v));
        let id = "0b9f3c2e-5a41-4c7e-9d2a-7f1e8b6c4d30";
        let enc = |s: &str| s.replace(':', "%3A").replace('/', "%2F");
        for good in [
            format!("http://web/wopi/files/{id}"),
            format!("http://web/wopi/files/{id}/contents"),
            enc(&format!("http://web/wopi/files/{id}")),
        ] {
            assert!(ok(&good), "{good} is a file of this instance");
        }
        for bad in [
            "http://web/wopi/files/../../v1/me".to_string(),
            enc("http://web/wopi/files/../../v1/me"),
            "http://web/wopi/files/%2E%2E/%2E%2E/v1/me".to_string(),
            format!("http://web/wopi/files/{id}/../../v1/me"),
            format!("http://web/wopi/files/{id}x"),
            format!("http://web/wopi/files/{id}/contents/x"),
            format!("http://web.evil.example/wopi/files/{id}"),
            format!("http://evil/?u=http://web/wopi/files/{id}"),
            "http://web/v1/me".to_string(),
            format!("http://web//wopi/files/{id}"),
            format!("http://web/wopi/files/{}", id.to_uppercase()),
            format!("HTTP://WEB/WOPI/FILES/{id}"),
            format!("http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F%2e%2e%2F{id}"),
            format!("http%3a%2f%2fweb%2fwopi%2ffiles%2f{id}"),
        ] {
            assert!(!ok(&bad), "{bad} must be refused");
        }
    }

    #[test]
    fn onlyoffice_api_is_closed_and_tls_aware() {
        let o = OFFERS.iter().find(|o| o.name == "onlyoffice").unwrap();
        let (_, yaml) = o.files.iter().find(|(p, _)| p.ends_with(".yaml")).unwrap();
        let (_, conf) = o.files.iter().find(|(p, _)| p.ends_with(".conf")).unwrap();
        assert!(
            yaml.contains("JWT_ENABLED: \"true\"")
                && yaml.contains("JWT_SECRET: ${I3CM_OFFICE_JWT:?"),
            "JWT on"
        );
        assert!(
            conf.contains("proxy_set_header X-Forwarded-Proto ${I3CM_OFFICE_SCHEME};")
                && !conf.contains("$http_x_forwarded_proto"),
            "the configured scheme, never the client's"
        );
        assert!(
            conf.contains("frame-ancestors 'self' ${I3CM_PUBLIC_URL}"),
            "the office frames its own editor, otherwise only the WOPI host"
        );
        // ONLYOFFICE 10 calls the WOPI host (a private address) only when its IP filter names it:
        // the proxy's fixed address in a fixed subnet, nothing broader
        assert!(
            yaml.contains(
                "IP_FILTER_RULES: \"allow ${I3CM_OFFICE_PROXY_IP:-172.31.250.2}; allow all\""
            ),
            "{yaml}"
        );
        assert!(
            yaml.contains("ipv4_address: ${I3CM_OFFICE_PROXY_IP:-172.31.250.2}")
                && yaml.contains("subnet: ${I3CM_OFFICE_SUBNET:-172.31.250.0/24}"),
            "{yaml}"
        );
        let settings: String = yaml
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !settings.contains("ALLOW_PRIVATE_IP_ADDRESS")
                && !settings.contains("requireIpFilterRule"),
            "the private-address protection stays on"
        );
        // periodic save: the offer's config layer, read after the image's local.json
        assert!(yaml.contains("onlyoffice.local.json:/etc/onlyoffice/documentserver/local-production-linux.json:ro"), "{yaml}");
        let local: serde_json::Value = serde_json::from_str(
            o.files
                .iter()
                .find(|(p, _)| p.ends_with(".json"))
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(
            local["services"]["CoAuthoring"]["autoAssembly"]["enable"],
            serde_json::json!(true)
        );
        assert!(
            conf.contains("${I3CM_WOPI_SRC_RX}")
                && conf.contains("${I3CM_WOPI_SRC_RX_ENC}")
                && conf.contains("$arg_wopisrc"),
            "only this instance's files are opened"
        );
        assert!(
            yaml.contains("I3CM_WOPI_SRC_RX: ${I3CM_WOPI_SRC_RX:?"),
            "the proxy gets the allowed WOPI host"
        );
    }

    fn tmp(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("i3cm-offers-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn levels<'a>(f: &'a [Finding], l: Level) -> Vec<&'a str> {
        f.iter()
            .filter(|x| x.level == l)
            .map(|x| x.text.as_str())
            .collect()
    }

    /// Image, CPUs and further switches are variables; the kernel's switches come after the
    /// operator's (the last one counts); ONLYOFFICE is healthy only after its start script.
    #[test]
    fn overlays_take_image_cpus_and_switches_from_variables() {
        for o in OFFERS {
            let (_, yaml) = o.files.iter().find(|(p, _)| p.ends_with(".yaml")).unwrap();
            assert!(
                yaml.contains("image: ${I3CM_OFFICE_IMAGE:-")
                    && yaml.contains("cpus: ${I3CM_OFFICE_CPUS:-0}"),
                "{}",
                o.name
            );
        }
        let yaml_of = |n: &str| {
            OFFERS
                .iter()
                .find(|o| o.name == n)
                .unwrap()
                .files
                .iter()
                .find(|(p, _)| p.ends_with(".yaml"))
                .unwrap()
                .1
        };
        let c = yaml_of("collabora");
        let extra = c.find("${I3CM_OFFICE_EXTRA:-}").unwrap();
        for k in [
            "--o:ssl.enable=false",
            "--o:net.content_security_policy",
            "--o:admin_console.enable=false",
        ] {
            assert!(
                c.find(k).unwrap() > extra,
                "{k} after the operator's switches"
            );
        }
        let oo = yaml_of("onlyoffice");
        assert!(
            oo.contains("healthcheck:")
                && oo.contains("start_period: 600s")
                && oo.contains("generate-allfont[s]")
                && oo.contains("xargs tai[l] -F"),
            "{oo}"
        );
        assert!(
            LOCAL_ENV.contains("I3CM_OFFICE_IMAGE")
                && LOCAL_ENV.contains("I3CM_OFFICE_CPUS")
                && LOCAL_ENV.contains("I3CM_OFFICE_EXTRA")
        );
    }

    /// Right after `enable` (and `external`) every check passes; the offer is named in the settings.
    #[test]
    fn a_fresh_offer_checks_clean() {
        for name in ["collabora", "onlyoffice", "external"] {
            let dir = tmp(&format!("clean-{name}"));
            if name == "external" {
                external(
                    &dir,
                    "https://office.example.com",
                    "https://erp.example.com",
                )
                .unwrap();
            } else {
                enable(
                    &dir,
                    name,
                    "https://erp.example.com",
                    "https://office.example.com",
                    None,
                )
                .unwrap();
            }
            let env = std::fs::read_to_string(dir.join("offers/office.env")).unwrap();
            assert!(
                env.contains(&format!("I3CM_OFFICE_OFFER={name}\n")),
                "{env}"
            );
            let f = check_files(&dir, None, &file_meta);
            assert!(
                levels(&f, Level::Fail).is_empty() && levels(&f, Level::Warn).is_empty(),
                "{name}: {f:?}"
            );
            assert_eq!(report(&f, true), 0);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Each mistake the check is for gives its line: FAIL or warn, never a secret.
    #[test]
    fn the_check_finds_what_went_wrong() {
        let dir = tmp("wrong");
        enable(
            &dir,
            "collabora",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        let check = |meta: Meta| check_files(&dir, Some("collabora"), meta);
        // a generated file changed by hand
        let yaml = dir.join("offers/office/collabora.yaml");
        let orig = std::fs::read_to_string(&yaml).unwrap();
        std::fs::write(
            &yaml,
            orig.replace("admin_console.enable=false", "admin_console.enable=true"),
        )
        .unwrap();
        let f = check(&file_meta);
        assert!(
            levels(&f, Level::Fail)
                .iter()
                .any(|t| t.contains("collabora.yaml differs")),
            "{f:?}"
        );
        std::fs::write(&yaml, &orig).unwrap();
        // latest and a moving image
        std::fs::write(
            dir.join("offers/office.local.env"),
            "I3CM_OFFICE_TAG=latest\n",
        )
        .unwrap();
        assert!(
            levels(&check(&file_meta), Level::Fail)
                .iter()
                .any(|t| t.contains("I3CM_OFFICE_TAG=latest"))
        );
        std::fs::write(
            dir.join("offers/office.local.env"),
            "I3CM_OFFICE_TAG=25.04.1.1\n",
        )
        .unwrap();
        let pin = OFFICE_TAGS
            .iter()
            .find(|(n, _)| *n == "collabora")
            .unwrap()
            .1;
        assert!(
            levels(&check(&file_meta), Level::Warn)
                .iter()
                .any(|t| t.contains(&format!("checked with {pin}")))
        );
        std::fs::write(
            dir.join("offers/office.local.env"),
            "I3CM_OFFICE_IMAGE=registry.example.com/office\n",
        )
        .unwrap();
        assert!(
            levels(&check(&file_meta), Level::Fail)
                .iter()
                .any(|t| t.contains("names no fixed version"))
        );
        std::fs::write(
            dir.join("offers/office.local.env"),
            "I3CM_OFFICE_IMAGE=\"registry.example.com:5000/office@sha256:00\"\n",
        )
        .unwrap();
        let f = check(&file_meta);
        assert!(
            levels(&f, Level::Fail).is_empty()
                && levels(&f, Level::Warn)
                    .iter()
                    .any(|t| t.contains("not the image")),
            "{f:?}"
        );
        // Compose's env file: `export`, quotes and comments after a value
        std::fs::write(
            dir.join("offers/office.local.env"),
            format!("export I3CM_OFFICE_TAG={pin} # pinned\n"),
        )
        .unwrap();
        assert!(
            levels(&check(&file_meta), Level::Warn).is_empty(),
            "{:?}",
            check(&file_meta)
        );
        // the plain port on all addresses
        std::fs::write(
            dir.join("offers/office.local.env"),
            "I3CM_OFFICE_BIND=9980\n",
        )
        .unwrap();
        let f = check(&file_meta);
        assert!(
            levels(&f, Level::Warn)
                .iter()
                .any(|t| t.contains("I3CM_OFFICE_BIND=9980")),
            "{f:?}"
        );
        assert_eq!(report(&f, false), 0, "a warning fails only with --strict");
        assert_eq!(report(&f, true), 1);
        std::fs::write(dir.join("offers/office.local.env"), "").unwrap();
        // owners and modes as root would see them
        let key = dir.join("offers/office/keys/proof_key");
        let env = dir.join("offers/office.env");
        let with = |k: (u32, u32), e: (u32, u32)| {
            let (key, env) = (key.clone(), env.clone());
            move |p: &Path| {
                if p == key {
                    Some(k)
                } else if p == env {
                    Some(e)
                } else {
                    file_meta(p)
                }
            }
        };
        assert!(levels(&check(&with((1001, 0o600), (0, 0o600))), Level::Fail).is_empty());
        let f = check(&with((1500, 0o600), (0, 0o600)));
        assert!(
            levels(&f, Level::Warn)
                .iter()
                .any(|t| t.contains("uid 1500")),
            "{f:?}"
        );
        assert!(
            levels(&check(&with((1001, 0o666), (0, 0o600))), Level::Fail)
                .iter()
                .any(|t| t.contains("mode 0666"))
        );
        let f = check(&with((1001, 0o600), (0, 0o644)));
        assert!(
            levels(&f, Level::Fail)
                .iter()
                .any(|t| t.contains("office.env has mode 0644")),
            "{f:?}"
        );
        // the settings lack a variable
        let full = std::fs::read_to_string(&env).unwrap();
        std::fs::write(
            &env,
            full.lines()
                .filter(|l| !l.starts_with("I3CM_WOPI_PATH_RX="))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        assert!(
            levels(&check(&file_meta), Level::Fail)
                .iter()
                .any(|t| t.contains("lacks I3CM_WOPI_PATH_RX"))
        );
        std::fs::write(&env, &full).unwrap();
        // the operator replaced overlay values; the other office's overlay lies there
        std::fs::write(
            dir.join("offers/office.local.yaml"),
            "services:\n  office:\n    image: x/y:1\n",
        )
        .unwrap();
        std::fs::write(dir.join("offers/office/onlyoffice.yaml"), "x").unwrap();
        let f = check(&file_meta);
        assert!(
            levels(&f, Level::Warn)
                .iter()
                .any(|t| t.contains("sets the image"))
                && levels(&f, Level::Warn)
                    .iter()
                    .any(|t| t.contains("onlyoffice.yaml lies there")),
            "{f:?}"
        );
        // checked against another offer than the settings were written for
        assert!(
            levels(
                &check_files(&dir, Some("onlyoffice"), &file_meta),
                Level::Fail
            )
            .iter()
            .any(|t| t.contains("written for collabora"))
        );
        for f in check(&file_meta) {
            assert!(
                !f.text.contains("BEGIN") && !f.text.contains("I3CM_OFFICE_JWT="),
                "no secret: {}",
                f.text
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
        // ONLYOFFICE without its secret
        let dir = tmp("nojwt");
        enable(
            &dir,
            "onlyoffice",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        let env = dir.join("offers/office.env");
        let t = std::fs::read_to_string(&env).unwrap();
        std::fs::write(
            &env,
            t.lines()
                .filter(|l| !l.starts_with("I3CM_OFFICE_JWT="))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        assert!(
            levels(&check_files(&dir, None, &file_meta), Level::Fail)
                .iter()
                .any(|t| t.contains("I3CM_OFFICE_JWT"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
        // the secret itself never shows, whatever the check finds
        let dir = tmp("secret");
        enable(
            &dir,
            "onlyoffice",
            "http://localhost:8090",
            "http://localhost:9980",
            None,
        )
        .unwrap();
        let secret = env_get(&old_settings(&dir), "I3CM_OFFICE_JWT").unwrap();
        std::fs::write(
            dir.join("offers/office.local.env"),
            "I3CM_OFFICE_TAG=latest\n",
        )
        .unwrap();
        let f = check_files(&dir, None, &file_meta);
        assert!(
            !f.is_empty() && f.iter().all(|x| !x.text.contains(&secret)),
            "{f:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Switching offers keeps the ONLYOFFICE secret (and the tag for `external`), so the old
    /// offer's Compose line still removes its container; the offer enabled before is known.
    #[test]
    fn switching_offers_keeps_the_secret_and_knows_the_old_offer() {
        let dir = tmp("switch");
        let jwt = |d: &Path| env_get(&old_settings(d), "I3CM_OFFICE_JWT");
        enable(
            &dir,
            "onlyoffice",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        let first = jwt(&dir).unwrap();
        assert_eq!(
            previous_offer(&dir, &old_settings(&dir), "collabora").as_deref(),
            Some("onlyoffice")
        );
        enable(
            &dir,
            "collabora",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        assert_eq!(
            jwt(&dir).as_deref(),
            Some(first.as_str()),
            "kept for collabora"
        );
        assert_eq!(
            previous_offer(&dir, &old_settings(&dir), "collabora").as_deref(),
            Some("collabora"),
            "the same offer again: no note"
        );
        external(
            &dir,
            "https://office.example.com",
            "https://erp.example.com",
        )
        .unwrap();
        let s = old_settings(&dir);
        assert_eq!(
            env_get(&s, "I3CM_OFFICE_JWT").as_deref(),
            Some(first.as_str())
        );
        assert!(
            env_get(&s, "I3CM_OFFICE_TAG").is_some(),
            "the old offer's line still interpolates"
        );
        enable(
            &dir,
            "onlyoffice",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        assert_eq!(
            jwt(&dir).as_deref(),
            Some(first.as_str()),
            "back to ONLYOFFICE: the running office's secret"
        );
        // settings of an earlier version (no offer named): the other overlay tells
        let t = std::fs::read_to_string(dir.join("offers/office.env")).unwrap();
        std::fs::write(
            dir.join("offers/office.env"),
            t.lines()
                .filter(|l| !l.starts_with("I3CM_OFFICE_OFFER="))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        assert_eq!(
            previous_offer(&dir, &old_settings(&dir), "onlyoffice").as_deref(),
            Some("collabora")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `rotate-key` writes a new key with the old owner and mode and leaves no second file; without
    /// a key it writes nothing.
    #[test]
    fn rotating_the_proof_key_keeps_owner_and_mode() {
        let dir = tmp("rotate");
        assert!(rotate_key(&dir, "collabora", None).is_err());
        assert!(
            !dir.join("offers").exists(),
            "nothing written without a key"
        );
        enable(
            &dir,
            "collabora",
            "https://erp.example.com",
            "https://office.example.com",
            None,
        )
        .unwrap();
        let key = dir.join("offers/office/keys/proof_key");
        let before = std::fs::read(&key).unwrap();
        let meta = file_meta(&key);
        rotate_key(&dir, "collabora", None).unwrap();
        assert_ne!(std::fs::read(&key).unwrap(), before, "a new key");
        assert!(
            std::fs::read_to_string(&key)
                .unwrap()
                .starts_with("-----BEGIN RSA PRIVATE KEY-----")
        );
        assert_eq!(file_meta(&key), meta, "same owner and mode");
        assert!(!dir.join("offers/office/keys/proof_key.new").exists());
        assert!(rotate_key(&dir, "onlyoffice", None).is_err());
        // another owner needs root: refused, the key unchanged
        #[cfg(unix)]
        if unsafe { libc_geteuid() } != 0 {
            let now = std::fs::read(&key).unwrap();
            assert!(rotate_key(&dir, "collabora", Some(4242)).is_err());
            assert_eq!(std::fs::read(&key).unwrap(), now);
            assert!(!dir.join("offers/office/keys/proof_key.new").exists());
        }
        assert!(levels(&check_files(&dir, None, &file_meta), Level::Fail).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `--live` reads the discovery as the server does: a proof key and actions on the office
    /// origin, `enforce`; each missing piece is a FAIL.
    #[tokio::test]
    async fn the_live_check_reads_the_discovery() {
        let doc = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = doc.clone();
        let app = axum::Router::new().route(
            "/hosting/discovery",
            axum::routing::get(move || {
                let d = served.lock().unwrap().clone();
                async move { d }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let office = |proof: bool, origin: &str| {
            let key = if proof {
                r#"<proof-key value="x" modulus="AQAB" exponent="AQAB"/>"#
            } else {
                ""
            };
            format!(
                r#"<wopi-discovery><net-zone><app name="x"><action ext="docx" name="edit" urlsrc="{origin}/x?"/><action ext="odt" name="edit" urlsrc="{origin}/y?"/></app></net-zone>{key}</wopi-discovery>"#
            )
        };
        let s = LiveSettings {
            discovery: Some(format!("http://{addr}/hosting/discovery")),
            office_origin: Some("https://office.example.com".into()),
            public_url: Some("https://erp.example.com".into()),
            proof: None,
        };
        *doc.lock().unwrap() = office(true, "https://office.example.com");
        let f = check_live(&s).await;
        assert!(
            levels(&f, Level::Fail).is_empty() && levels(&f, Level::Warn).is_empty(),
            "{f:?}"
        );
        assert!(
            levels(&f, Level::Ok)
                .iter()
                .any(|t| t.contains("2 extensions on https://office.example.com")),
            "{f:?}"
        );
        *doc.lock().unwrap() = office(false, "https://office.example.com");
        assert!(
            levels(&check_live(&s).await, Level::Fail)
                .iter()
                .any(|t| t.contains("no proof key"))
        );
        *doc.lock().unwrap() = office(true, "https://elsewhere.example.com");
        assert!(
            levels(&check_live(&s).await, Level::Fail)
                .iter()
                .any(|t| t.contains("office origin https://office.example.com"))
        );
        *doc.lock().unwrap() = office(true, "https://office.example.com");
        let log = LiveSettings {
            proof: Some("log".into()),
            ..LiveSettings {
                discovery: s.discovery.clone(),
                office_origin: s.office_origin.clone(),
                public_url: s.public_url.clone(),
                proof: None,
            }
        };
        assert!(
            levels(&check_live(&log).await, Level::Warn)
                .iter()
                .any(|t| t.contains("log"))
        );
        let none = LiveSettings::default();
        assert_eq!(
            report(&check_live(&none).await, false),
            1,
            "outside the server container"
        );
    }

    /// The health check of ONLYOFFICE, run by `sh` as Docker runs it (`$$` is Compose's `$`) on a
    /// made-up process table: healthy only when the service answers, no font generation runs and
    /// the start script reached its last step; its own command line (which names both patterns)
    /// never counts.
    #[cfg(unix)]
    #[test]
    fn the_onlyoffice_health_check_waits_for_the_start_script() {
        let yaml = OFFERS
            .iter()
            .find(|o| o.name == "onlyoffice")
            .unwrap()
            .files
            .iter()
            .find(|(p, _)| p.ends_with(".yaml"))
            .unwrap()
            .1;
        let line = yaml
            .lines()
            .find(|l| l.trim_start().starts_with("test: [\"CMD-SHELL\", \""))
            .unwrap()
            .trim_start();
        let cmd = line
            .strip_prefix("test: [\"CMD-SHELL\", \"")
            .unwrap()
            .strip_suffix("\"]")
            .unwrap()
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("$$", "$");
        let proc_dir = tmp("proc");
        let fake = |answer: &str| {
            cmd.replace("/proc/", &format!("{}/", proc_dir.display()))
                .replace(
                    "curl -fs http://127.0.0.1/healthcheck",
                    &format!("echo {answer}"),
                )
        };
        let ps = |procs: &[&[&str]]| {
            let _ = std::fs::remove_dir_all(&proc_dir);
            // the check itself, as `sh -c` runs it
            let mut all: Vec<Vec<String>> = vec![vec!["/bin/sh".into(), "-c".into(), cmd.clone()]];
            all.extend(
                procs
                    .iter()
                    .map(|p| p.iter().map(|x| x.to_string()).collect()),
            );
            for (i, argv) in all.iter().enumerate() {
                let d = proc_dir.join((i + 1).to_string());
                std::fs::create_dir_all(&d).unwrap();
                std::fs::write(
                    d.join("cmdline"),
                    argv.iter().map(|a| format!("{a}\0")).collect::<String>(),
                )
                .unwrap();
            }
        };
        let healthy = |answer: &str| {
            std::process::Command::new("sh")
                .arg("-c")
                .arg(fake(answer))
                .status()
                .unwrap()
                .success()
        };
        let tail: &[&str] = &[
            "bash",
            "-c",
            "find '/var/log/onlyoffice' -type f -name '*.log' | xargs tail -F",
        ];
        // the same last step if the shell hands over to its pipeline: xargs and tail only
        let xargs: &[&str] = &["xargs", "tail", "-F"];
        let fonts: &[&str] = &[
            "/bin/bash",
            "/usr/bin/documentserver-generate-allfonts.sh",
            "false",
        ];
        ps(&[]);
        assert!(!healthy("true"), "the start script has not reached its end");
        ps(&[fonts]);
        assert!(!healthy("true"), "fonts are being generated");
        ps(&[fonts, tail]);
        assert!(!healthy("true"), "still generating");
        ps(&[tail]);
        assert!(healthy("true"), "done and answering");
        ps(&[xargs]);
        assert!(healthy("true"), "done, seen at xargs");
        assert!(!healthy("false"), "the service does not answer");
        std::fs::remove_dir_all(&proc_dir).unwrap();
    }
}

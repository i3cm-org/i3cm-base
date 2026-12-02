//! `i3cm-server offers`: what the operator may add to an instance, written as Compose overlays.
//! The kernel manages no containers: the command writes the overlay and the instance settings,
//! the operator starts Compose.

use anyhow::{bail, Context, Result};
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
            ("office/collabora.yaml", include_str!("../../../deploy/offers/office/collabora.yaml")),
            ("office/collabora.nginx.conf", include_str!("../../../deploy/offers/office/collabora.nginx.conf")),
        ],
    },
    Offer {
        name: "onlyoffice",
        what: "ONLYOFFICE Docs Community Edition (WOPI) as the online office, behind the web proxy on its own port",
        files: &[
            ("office/onlyoffice.yaml", include_str!("../../../deploy/offers/office/onlyoffice.yaml")),
            ("office/onlyoffice.nginx.conf", include_str!("../../../deploy/offers/office/onlyoffice.nginx.conf")),
            ("office/onlyoffice.local.json", include_str!("../../../deploy/offers/office/onlyoffice.local.json")),
        ],
    },
];

/// Tools for drones: an unmodified official image with `i3cm-runner` mounted read-only as its
/// entrypoint, alone on an internal network, no published port, no Docker socket.
pub const TOOLS: &[Offer] = &[
    Offer {
        name: "ocrmypdf",
        what: "OCRmyPDF as a tool for drones (text layer for scans), driven by i3cm-runner",
        files: &[("tools/ocrmypdf.yaml", include_str!("../../../deploy/offers/tools/ocrmypdf.yaml"))],
    },
    Offer {
        name: "docling",
        what: "docling (command line) as a tool for drones (documents to Markdown), driven by i3cm-runner",
        files: &[("tools/docling.yaml", include_str!("../../../deploy/offers/tools/docling.yaml"))],
    },
    Offer {
        name: "converter",
        what: "collabora/code as a document converter for drones (not the online office), driven by i3cm-runner",
        files: &[("tools/converter.yaml", include_str!("../../../deploy/offers/tools/converter.yaml"))],
    },
];

/// The office image versions `offers enable` pins (`I3CM_OFFICE_TAG`): checked releases, never
/// `latest`. The operator chooses another one in `offers/office.local.env`.
pub const OFFICE_TAGS: &[(&str, &str)] = &[("onlyoffice", "10.0.0.1"), ("collabora", "26.04.6.2.1")];

/// The operator's own settings next to the generated ones: created once, never changed by
/// `offers enable` (later files win: `--env-file` and `-f` in this order).
const LOCAL_ENV: &str = "# Operator settings for the online office; i3cm-server offers enable never changes this file.\n\
# Values here win over offers/office.env, e.g.\n\
# I3CM_OFFICE_TAG=10.0.0.1\n\
# I3CM_OFFICE_MEMORY=6g\n";
const LOCAL_YAML: &str = "# Operator overrides for the online office (Compose); i3cm-server offers enable never changes\n\
# this file. Example: another image (a subscription build) or a CPU limit:\n\
#   services:\n\
#     office:\n\
#       image: registry.example.com/office:1.2.3\n\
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
    ("external", "an online office run elsewhere: `offers external <office-url>`"),
    ("m365", "Microsoft 365 for the web: needs Microsoft's Cloud Storage Partner Program; no overlay"),
];

fn check_url(what: &str, u: &str) -> Result<(String, String, Option<u16>)> {
    let u = u.trim().trim_end_matches('/');
    let Some((scheme, rest)) = u.split_once("://") else { bail!("{what} {u}: give the full URL with scheme (https://…)") };
    if scheme != "https" && scheme != "http" {
        bail!("{what} {u}: the scheme must be https or http");
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || rest.len() != host.len() {
        bail!("{what} {u}: give the origin only (scheme, host and port), no path");
    }
    // the value goes into settings files, the proxy's content security policy and the office's
    // parameters: host names, addresses and a port only
    if !host.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c)) {
        bail!("{what} {u}: the host may only contain letters, digits, '.', '-', ':' and brackets");
    }
    let port = host.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok());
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
    let enc: String = wopi.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let rx = |s: &str| s.chars().map(|c| if ".+*?()[]{}|^$\\".contains(c) { format!("\\{c}") } else { c.to_string() }).collect::<String>();
    let id = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
    // the same file as it stands decoded in a Collabora document path (/cool/<document URL>/…):
    // nginx decodes the path and merges slashes, so `scheme://host` reads `scheme:/host`
    let (pscheme, prest) = public_url.trim().trim_end_matches('/').split_once("://").unwrap_or(("https", ""));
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
    let mut f = o.open(&p).with_context(|| format!("cannot write {}", p.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(content.as_bytes()).with_context(|| format!("cannot write {}", p.display()))?;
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
    let bytes = std::fs::read(runner).with_context(|| format!("cannot read the runner {}", runner.display()))?;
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
        bail!("{} is not a 64-bit Linux executable for amd64 or arm64; take i3cm-runner from its release", runner.display());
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
    let same = std::fs::read(&target).map(|b| sha256_hex(&b) == sum).unwrap_or(false);
    if !same {
        let tmp = bin.join(format!(".i3cm-runner.{}", std::process::id()));
        let put = || -> anyhow::Result<()> {
            std::fs::write(&tmp, &bytes).with_context(|| format!("cannot write {}", tmp.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            }
            std::fs::rename(&tmp, &target).with_context(|| format!("cannot replace {}", target.display()))?;
            Ok(())
        };
        if let Err(e) = put() {
            // no half-written runner is left behind
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    println!("wrote {} (sha256 {sum})", target.display());
    write(dir, "tools/runner.sha256", &format!("{sum}  bin/i3cm-runner\n"))?;
    println!("start: docker compose -f compose.ui.yaml -f offers/tools/{name}.yaml up -d");
    println!("a drone joins the network i3cm-tool-{name} and reaches the runner at tool-{name}:8700 (files: :8701)");
    Ok(())
}

/// Write an offer's overlay and the settings next to the compose file in `dir`.
pub fn enable(dir: &Path, name: &str, public_url: &str, office_url: &str) -> Result<()> {
    let Some(o) = OFFERS.iter().find(|o| o.name == name) else {
        bail!("no offer {name}; `i3cm-server offers list` names them");
    };
    let mut env = env_file(public_url, office_url)?;
    let tag = OFFICE_TAGS.iter().find(|(n, _)| *n == name).map(|(_, t)| *t).unwrap_or_default();
    env.push_str(&format!("# the checked office version (another one goes into offers/office.local.env)\nI3CM_OFFICE_TAG={tag}\n"));
    if name == "onlyoffice" {
        // the editor API (conversion, commands) answers only signed requests; a secret written
        // by an earlier run stays (a new one would cut the running office off)
        let old = std::fs::read_to_string(dir.join("offers/office.env")).ok().and_then(|e| e.lines().find_map(|l| l.strip_prefix("I3CM_OFFICE_JWT=").map(str::to_string))).filter(|j| !j.is_empty());
        env.push_str(&format!("I3CM_OFFICE_JWT={}\n", match old {
            Some(j) => j,
            None => secret()?,
        }));
    }
    for (rel, content) in o.files {
        write(dir, rel, content)?;
    }
    // the settings hold the office's secret: 0600 from the start
    write_private(dir, "office.env", &env)?;
    if name == "collabora" {
        proof_key(dir)?;
    }
    local_files(dir)?;
    println!("start: docker compose -f compose.ui.yaml -f offers/office/{name}.yaml -f offers/office.local.yaml --env-file offers/office.env --env-file offers/office.local.env up -d");
    println!("{RESTART_NOTE}");
    Ok(())
}

/// The operator's files, created once when missing; existing ones are left exactly as they are.
fn local_files(dir: &Path) -> Result<()> {
    use std::io::Write;
    for (rel, content) in [("office.local.env", LOCAL_ENV), ("office.local.yaml", LOCAL_YAML)] {
        let p = dir.join("offers").join(rel);
        std::fs::create_dir_all(dir.join("offers"))?;
        // created only if absent, in one step: an existing file is never touched
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        match o.open(&p) {
            Ok(mut f) => {
                f.write_all(content.as_bytes()).with_context(|| format!("cannot write {}", p.display()))?;
                println!("wrote {} (the operator's; never changed again)", p.display());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => println!("kept {} (the operator's)", p.display()),
            Err(e) => return Err(e).with_context(|| format!("cannot create {}", p.display())),
        }
    }
    Ok(())
}

/// The proof key of Collabora (RSA, PEM), written once with `openssl`; an existing key stays (a
/// new one would only rotate it). The directory is for the operator only; the file is readable
/// for the office's user inside its container.
fn proof_key(dir: &Path) -> Result<()> {
    let keys = dir.join("offers/office/keys");
    let key = keys.join("proof_key");
    if key.is_file() {
        println!("kept {}", key.display());
        return Ok(());
    }
    // the directory for the operator only (0700 from the start), the key created empty with 0600
    // before openssl fills it (openssl keeps the mode of an existing file)
    let mut db = std::fs::DirBuilder::new();
    db.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut db, 0o700);
    db.create(&keys).with_context(|| format!("cannot create {}", keys.display()))?;
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        o.open(&key).with_context(|| format!("cannot create {}", key.display()))?;
    }
    let st = std::process::Command::new("openssl")
        .args(["genrsa", "-traditional", "-out"])
        .arg(&key)
        .arg("2048")
        .output()
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&key);
        })
        .context("openssl is needed to create the office's proof key (or create offers/office/keys/proof_key yourself: openssl genrsa -traditional 2048)")?;
    if !st.status.success() {
        // no empty key left behind (a later run would keep it)
        let _ = std::fs::remove_file(&key);
        bail!("openssl could not create {}: {}", key.display(), String::from_utf8_lossy(&st.stderr).trim());
    }
    // the office reads the key as its own user (Collabora: uid 1001) through a bind mount: as root
    // the key goes to that user with 0600; otherwise it must stay readable (0644), protected by the
    // directory (0700)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc_geteuid() } == 0 {
            std::os::unix::fs::chown(&key, Some(COLLABORA_UID), Some(COLLABORA_UID))?;
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600))?;
        } else {
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644))?;
        }
    }
    println!("wrote {} (proof key of the office)", key.display());
    Ok(())
}

/// An office run elsewhere: only the settings of the server and the proxy.
pub fn external(dir: &Path, office_url: &str, public_url: &str) -> Result<()> {
    let env = env_file(public_url, office_url)?;
    write(dir, "office/external.yaml", include_str!("../../../deploy/offers/office/external.yaml"))?;
    write_private(dir, "office.env", &env)?;
    local_files(dir)?;
    println!("start: docker compose -f compose.ui.yaml -f offers/office/external.yaml -f offers/office.local.yaml --env-file offers/office.env --env-file offers/office.local.env up -d");
    println!("{RESTART_NOTE}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_urls() {
        let e = env_file("https://erp.example.com/", "https://office.example.com").unwrap();
        // TLS ends in front: the plain office port only on the loopback address, never on 443
        assert!(e.contains("I3CM_OFFICE_HOST=office.example.com\n") && e.contains("I3CM_OFFICE_BIND=127.0.0.1:9980\n") && e.contains("I3CM_OFFICE_TLS=true\n"), "{e}");
        assert!(!e.contains("443"), "{e}");
        assert!(e.contains("I3CM_WOPI_SRC_RX=https://erp\\.example\\.com/wopi/files/[0-9a-f]{8}-"), "{e}");
        assert!(e.contains("I3CM_WOPI_SRC_RX_ENC=https%3A%2F%2Ferp\\.example\\.com%2Fwopi%2Ffiles%2F[0-9a-f]{8}-"), "{e}");
        assert!(e.contains("I3CM_OFFICE_PROXY_IP=172.31.250.2\n") && e.contains("I3CM_OFFICE_SUBNET=172.31.250.0/24\n"), "{e}");
        let e = env_file("http://10.0.0.5:8090", "http://10.0.0.5:9980").unwrap();
        assert!(e.contains("I3CM_OFFICE_HOST=10.0.0.5:9980\n") && e.contains("I3CM_OFFICE_BIND=9980\n"), "{e}");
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
            let office = yaml.split("\n  office:\n").nth(1).unwrap().split("\n  server:\n").next().unwrap();
            assert!(!office.contains("ports:"), "{}: the office publishes no port", o.name);
            assert!(yaml.contains("I3CM_OFFICE_ORIGIN: ${I3CM_OFFICE_URL}"), "{}: the proxy allows the office origin", o.name);
            assert!(yaml.contains("${I3CM_OFFICE_BIND:-127.0.0.1:9980}:9980"), "{}: the plain office port is bound as configured", o.name);
        }
    }

    #[test]
    fn tools_run_the_runner_alone_on_an_internal_network() {
        for o in TOOLS {
            let (_, yaml) = o.files[0];
            assert!(!yaml.contains("ports:") && !yaml.contains("expose:"), "{}: no published port", o.name);
            assert!(!yaml.contains("docker.sock") && !yaml.contains("privileged"), "{}: no Docker socket, not privileged", o.name);
            assert!(yaml.contains("entrypoint: [\"/i3cm/i3cm-runner\"]"), "{}: the runner is the entrypoint", o.name);
            assert!(yaml.contains("./offers/tools/bin/i3cm-runner:/i3cm/i3cm-runner:ro"), "{}: the runner is mounted read-only", o.name);
            assert!(yaml.contains(&format!("networks: [tool-{}]", o.name)), "{}: only its own network", o.name);
            assert!(yaml.contains(&format!("name: i3cm-tool-{}\n    internal: true", o.name)), "{}: the network is internal", o.name);
            assert!(!yaml.contains("\n  server:") && !yaml.contains("\n  web:") && !yaml.contains("\n  office:"), "{}: nothing shared with the server or the office", o.name);
            assert!(!yaml.contains(":-latest}"), "{}: no moving default tag", o.name);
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
        assert!(tool(&dir, "ocrmypdf", &runner, &sha256_hex(b"#!/bin/sh\necho\n")).is_err(), "a script is no runner");
        std::fs::write(&runner, elf(3)).unwrap();
        assert!(tool(&dir, "ocrmypdf", &runner, &sha256_hex(&elf(3))).is_err(), "an i386 binary is no runner here");
        std::fs::write(&runner, elf(62)).unwrap();
        let sum = sha256_hex(&elf(62));
        assert!(tool(&dir, "ocrmypdf", &runner, &"0".repeat(64)).is_err(), "another checksum is refused");
        assert!(tool(&dir, "ocrmypdf", &runner, "").is_err() && tool(&dir, "ocrmypdf", &runner, "abc").is_err(), "a checksum is required");
        assert!(!dir.join("offers/tools/ocrmypdf.yaml").exists(), "nothing written when refused");
        // an object file (ET_REL) or a header cut short is no runner either
        std::fs::write(&runner, elf_t(1, 62)).unwrap();
        assert!(tool(&dir, "ocrmypdf", &runner, &sha256_hex(&elf_t(1, 62))).is_err(), "an object file is no runner");
        let short = elf(62)[..40].to_vec();
        std::fs::write(&runner, &short).unwrap();
        assert!(tool(&dir, "ocrmypdf", &runner, &sha256_hex(&short)).is_err(), "a cut header is no runner");
        std::fs::write(&runner, elf(62)).unwrap();
        tool(&dir, "ocrmypdf", &runner, &sum.to_uppercase()).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("offers/tools/runner.sha256")).unwrap(), format!("{sum}  bin/i3cm-runner\n"));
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
            assert_ne!(now.ino(), ino, "replaced by a new file, not written into the running one");
            assert_eq!(std::fs::read(dir.join("offers/tools/bin/i3cm-runner")).unwrap(), newer);
            std::fs::write(&runner, elf(62)).unwrap();
        }
        assert!(dir.join("offers/tools/bin/i3cm-runner").is_file() && dir.join("offers/tools/ocrmypdf.yaml").is_file());
        assert!(tool(&dir, "nmap", &runner, &sum).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `offers enable` keeps what the operator set: the local files stay untouched, the tag is
    /// pinned (never `latest`), the office's secret survives a second run.
    #[test]
    fn enable_keeps_the_operators_settings_and_pins_the_version() {
        let dir = std::env::temp_dir().join(format!("i3cm-offers-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        enable(&dir, "onlyoffice", "https://erp.example.com", "https://office.example.com").unwrap();
        let env1 = std::fs::read_to_string(dir.join("offers/office.env")).unwrap();
        assert!(env1.contains("I3CM_OFFICE_TAG=10.0.0.1\n"), "{env1}");
        let jwt = |e: &str| e.lines().find_map(|l| l.strip_prefix("I3CM_OFFICE_JWT=").map(str::to_string)).unwrap();
        std::fs::write(dir.join("offers/office.local.env"), "I3CM_OFFICE_TAG=9.3.0.1\nI3CM_OFFICE_MEMORY=6g\n").unwrap();
        std::fs::write(dir.join("offers/office.local.yaml"), "services:\n  office:\n    image: registry.example.com/office:1\n").unwrap();
        enable(&dir, "onlyoffice", "https://erp.example.com", "https://office.example.com").unwrap();
        let env2 = std::fs::read_to_string(dir.join("offers/office.env")).unwrap();
        assert_eq!(jwt(&env1), jwt(&env2), "the secret stays");
        assert_eq!(std::fs::read_to_string(dir.join("offers/office.local.env")).unwrap(), "I3CM_OFFICE_TAG=9.3.0.1\nI3CM_OFFICE_MEMORY=6g\n");
        assert!(std::fs::read_to_string(dir.join("offers/office.local.yaml")).unwrap().contains("registry.example.com/office:1"));
        for o in OFFERS {
            let (_, yaml) = o.files.iter().find(|(p, _)| p.ends_with(".yaml")).unwrap();
            assert!(!yaml.contains(":-latest") && yaml.contains("${I3CM_OFFICE_TAG:?"), "{}: no silent latest", o.name);
            assert!(OFFICE_TAGS.iter().any(|(n, t)| *n == o.name && !t.is_empty() && *t != "latest"), "{}: a pinned tag", o.name);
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
            assert!(main.contains("location / {\n        set $office_denied denied;\n        return 403;"), "{}: deny by default", o.name);
            assert!(main.contains("error_log /var/log/nginx/error.log crit;") && main.contains("access_log /var/log/nginx/access.log office_noquery;"), "{}", o.name);
            assert!(main.contains("proxy_set_header Host ${I3CM_OFFICE_HOST};") && main.contains("proxy_set_header X-Forwarded-Host ${I3CM_OFFICE_HOST};") && !conf.contains("$http_host"), "{}: the configured host", o.name);
            assert!(main.contains(r#"if ($args ~ "(^|&)[A-Za-z0-9_-]*[^A-Za-z0-9_=&-]")"#) && main.contains(r#"if ($args ~* "(^|&)wopisrc=.*&wopisrc=")"#), "{}: parameter names guarded", o.name);
            assert!(!main.contains("hosting/discovery"), "{}: discovery not from outside", o.name);
            assert!(conf.contains("listen 9981;") && yaml.contains("I3CM_WOPI_DISCOVERY: http://web:9981/hosting/discovery"), "{}: the kernel's port", o.name);
            // the actions name the office URL, not the discovery's port: the kernel keeps them
            assert!(yaml.split("  web:").next().unwrap().contains("I3CM_OFFICE_ORIGIN: ${I3CM_OFFICE_URL}"), "{}: the server knows the office origin", o.name);
            assert!(!yaml.contains("9981:"), "{}: the kernel's port is not published", o.name);
            let log = conf.lines().find(|l| l.starts_with("log_format office_noquery")).unwrap();
            assert!(!log.contains("$request_uri") && !log.contains("$args") && !log.contains("$query_string") && !log.contains("\"$request\""), "{}: {log}", o.name);
        }
        let c = OFFERS.iter().find(|o| o.name == "collabora").unwrap().files.iter().find(|(p, _)| p.ends_with(".conf")).unwrap().1;
        assert!(c.contains("$office_log_path") && c.contains("~^/cool/ /cool/-;"), "collabora: the document path (with its token) is not logged");
        assert!(c.contains("^/(cool|lool)/${I3CM_WOPI_PATH_RX}"), "collabora: document paths of this instance only");
        assert!(c.contains(r#"location ~ "^/browser/[^/]+/(?!admin/)""#) && !c.contains("location ^~ /browser/"), "collabora: the editor's assets, not the admin console");
        assert!(c.contains(r#"location ~ "^/(cool|lool)/(ws|collab/ws|clipboard|media)$""#), "collabora: the WebSocket, clipboard and media with a WOPISrc");
        assert!(c.contains(r#"if ($request_uri ~* "^/(cool|lool)/[^?]*(\.|%2e)(\.|%2e)")"#), "collabora: no `..` in the raw document path");
    }

    /// The WOPISrc filter of the proxy, as nginx applies it (`~`, case-sensitive, anchored in the template):
    /// only this instance's `/wopi/files/<id>` (and `/contents`), plain or URL-encoded.
    #[test]
    fn the_proxy_accepts_only_wopi_files_of_this_instance() {
        let o = OFFERS.iter().find(|o| o.name == "onlyoffice").unwrap();
        let (_, conf) = o.files.iter().find(|(p, _)| p.ends_with(".conf")).unwrap();
        let e = env_file("http://web", "http://web:9980").unwrap();
        let var = |k: &str| e.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap().to_string();
        let filters: Vec<regex::Regex> = ["I3CM_WOPI_SRC_RX", "I3CM_WOPI_SRC_RX_ENC"]
            .iter()
            .map(|k| {
                // the pattern exactly as the template writes it, with the variable filled in
                let line = conf.lines().find(|l| l.contains(&format!("${{{k}}}")) && l.contains("$arg_wopisrc")).unwrap();
                let pat = line.split('"').nth(1).unwrap().replace(&format!("${{{k}}}"), &var(k));
                regex::Regex::new(&pat).unwrap()
            })
            .collect();
        let ok = |v: &str| filters.iter().any(|r| r.is_match(v));
        let id = "0b9f3c2e-5a41-4c7e-9d2a-7f1e8b6c4d30";
        let enc = |s: &str| s.replace(':', "%3A").replace('/', "%2F");
        for good in [format!("http://web/wopi/files/{id}"), format!("http://web/wopi/files/{id}/contents"), enc(&format!("http://web/wopi/files/{id}"))] {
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
        assert!(yaml.contains("JWT_ENABLED: \"true\"") && yaml.contains("JWT_SECRET: ${I3CM_OFFICE_JWT:?"), "JWT on");
        assert!(conf.contains("proxy_set_header X-Forwarded-Proto ${I3CM_OFFICE_SCHEME};") && !conf.contains("$http_x_forwarded_proto"), "the configured scheme, never the client's");
        assert!(conf.contains("frame-ancestors 'self' ${I3CM_PUBLIC_URL}"), "the office frames its own editor, otherwise only the WOPI host");
        // ONLYOFFICE 10 calls the WOPI host (a private address) only when its IP filter names it:
        // the proxy's fixed address in a fixed subnet, nothing broader
        assert!(yaml.contains("IP_FILTER_RULES: \"allow ${I3CM_OFFICE_PROXY_IP:-172.31.250.2}; allow all\""), "{yaml}");
        assert!(yaml.contains("ipv4_address: ${I3CM_OFFICE_PROXY_IP:-172.31.250.2}") && yaml.contains("subnet: ${I3CM_OFFICE_SUBNET:-172.31.250.0/24}"), "{yaml}");
        let settings: String = yaml.lines().filter(|l| !l.trim_start().starts_with('#')).collect::<Vec<_>>().join("\n");
        assert!(!settings.contains("ALLOW_PRIVATE_IP_ADDRESS") && !settings.contains("requireIpFilterRule"), "the private-address protection stays on");
        // periodic save: the offer's config layer, read after the image's local.json
        assert!(yaml.contains("onlyoffice.local.json:/etc/onlyoffice/documentserver/local-production-linux.json:ro"), "{yaml}");
        let local: serde_json::Value = serde_json::from_str(o.files.iter().find(|(p, _)| p.ends_with(".json")).unwrap().1).unwrap();
        assert_eq!(local["services"]["CoAuthoring"]["autoAssembly"]["enable"], serde_json::json!(true));
        assert!(conf.contains("${I3CM_WOPI_SRC_RX}") && conf.contains("${I3CM_WOPI_SRC_RX_ENC}") && conf.contains("$arg_wopisrc"), "only this instance's files are opened");
        assert!(yaml.contains("I3CM_WOPI_SRC_RX: ${I3CM_WOPI_SRC_RX:?"), "the proxy gets the allowed WOPI host");
    }
}

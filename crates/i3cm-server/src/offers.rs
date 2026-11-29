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
    // regular expressions for the proxy (ONLYOFFICE has no host list of its own)
    let wopi = format!("{}/wopi/files/", public_url.trim().trim_end_matches('/'));
    let enc: String = wopi.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let rx = |s: &str| s.chars().map(|c| if ".+*?()[]{}|^$\\".contains(c) { format!("\\{c}") } else { c.to_string() }).collect::<String>();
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
         I3CM_WOPI_SRC_RX={}\n\
         I3CM_WOPI_SRC_RX_ENC={}\n",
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
    if name == "onlyoffice" {
        // the editor API (conversion, commands) answers only signed requests
        env.push_str(&format!("I3CM_OFFICE_JWT={}\n", secret()?));
    }
    for (rel, content) in o.files {
        write(dir, rel, content)?;
    }
    write(dir, "office.env", &env)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("offers/office.env"), std::fs::Permissions::from_mode(0o600))?;
    }
    if name == "collabora" {
        proof_key(dir)?;
    }
    println!("start: docker compose -f compose.ui.yaml -f offers/office/{name}.yaml --env-file offers/office.env up -d");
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
    std::fs::create_dir_all(&keys).with_context(|| format!("cannot create {}", keys.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700))?;
    }
    let st = std::process::Command::new("openssl")
        .args(["genrsa", "-traditional", "-out"])
        .arg(&key)
        .arg("2048")
        .output()
        .context("openssl is needed to create the office's proof key (or create offers/office/keys/proof_key yourself: openssl genrsa -traditional 2048)")?;
    if !st.status.success() {
        bail!("openssl could not create {}: {}", key.display(), String::from_utf8_lossy(&st.stderr).trim());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644))?;
    }
    println!("wrote {} (proof key of the office)", key.display());
    Ok(())
}

/// An office run elsewhere: only the settings of the server and the proxy.
pub fn external(dir: &Path, office_url: &str, public_url: &str) -> Result<()> {
    let env = env_file(public_url, office_url)?;
    write(dir, "office/external.yaml", include_str!("../../../deploy/offers/office/external.yaml"))?;
    write(dir, "office.env", &env)?;
    println!("start: docker compose -f compose.ui.yaml -f offers/office/external.yaml --env-file offers/office.env up -d");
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
        assert!(e.contains("I3CM_WOPI_SRC_RX=https://erp\\.example\\.com/wopi/files/\n"), "{e}");
        assert!(e.contains("I3CM_WOPI_SRC_RX_ENC=https%3A%2F%2Ferp\\.example\\.com%2Fwopi%2Ffiles%2F\n"), "{e}");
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

    #[test]
    fn onlyoffice_api_is_closed_and_tls_aware() {
        let o = OFFERS.iter().find(|o| o.name == "onlyoffice").unwrap();
        let (_, yaml) = o.files.iter().find(|(p, _)| p.ends_with(".yaml")).unwrap();
        let (_, conf) = o.files.iter().find(|(p, _)| p.ends_with(".conf")).unwrap();
        assert!(yaml.contains("JWT_ENABLED: \"true\"") && yaml.contains("JWT_SECRET: ${I3CM_OFFICE_JWT:?"), "JWT on");
        assert!(conf.contains("ConvertService") && conf.contains("return 403"), "native API closed at the proxy");
        assert!(!conf.contains("X-Forwarded-Proto $scheme"), "the forwarded scheme of a TLS proxy is kept");
        assert!(conf.contains("frame-ancestors ${I3CM_PUBLIC_URL}"), "only the WOPI host frames the office");
        assert!(conf.contains("${I3CM_WOPI_SRC_RX}") && conf.contains("${I3CM_WOPI_SRC_RX_ENC}") && conf.contains("$arg_wopisrc"), "only this instance's files are opened");
        assert!(yaml.contains("I3CM_WOPI_SRC_RX: ${I3CM_WOPI_SRC_RX:?"), "the proxy gets the allowed WOPI host");
    }
}

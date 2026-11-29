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
    let port = host.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok());
    Ok((scheme.to_string(), host.to_string(), port))
}

/// The settings file of the office offers (`offers/office.env`).
fn env_file(public_url: &str, office_url: &str) -> Result<String> {
    let (_, _, _) = check_url("--public-url", public_url)?;
    let (scheme, host, port) = check_url("office URL", office_url)?;
    let port = port.unwrap_or(if scheme == "https" { 443 } else { 80 });
    Ok(format!(
        "# online office (written by i3cm-server offers)\n\
         I3CM_PUBLIC_URL={}\n\
         I3CM_OFFICE_URL={}\n\
         I3CM_OFFICE_HOST={host}\n\
         I3CM_OFFICE_PORT={port}\n\
         I3CM_OFFICE_TLS={}\n",
        public_url.trim().trim_end_matches('/'),
        office_url.trim().trim_end_matches('/'),
        scheme == "https"
    ))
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
}

/// Write an offer's overlay and the settings next to the compose file in `dir`.
pub fn enable(dir: &Path, name: &str, public_url: &str, office_url: &str) -> Result<()> {
    let Some(o) = OFFERS.iter().find(|o| o.name == name) else {
        bail!("no offer {name}; `i3cm-server offers list` names them");
    };
    let env = env_file(public_url, office_url)?;
    for (rel, content) in o.files {
        write(dir, rel, content)?;
    }
    write(dir, "office.env", &env)?;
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
        .stderr(std::process::Stdio::null())
        .status()
        .context("openssl is needed to create the office's proof key (or create offers/office/keys/proof_key yourself: openssl genrsa -traditional 2048)")?;
    if !st.success() {
        bail!("openssl could not create {}", key.display());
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
        assert!(e.contains("I3CM_OFFICE_HOST=office.example.com\n") && e.contains("I3CM_OFFICE_PORT=443\n") && e.contains("I3CM_OFFICE_TLS=true\n"), "{e}");
        let e = env_file("http://10.0.0.5:8090", "http://10.0.0.5:9980").unwrap();
        assert!(e.contains("I3CM_OFFICE_HOST=10.0.0.5:9980\n") && e.contains("I3CM_OFFICE_PORT=9980\n"), "{e}");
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
        }
    }
}

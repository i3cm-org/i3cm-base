//! The `drones` section of a module package: the drone forms a module brings (file `drones.json`
//! of the package, carried in `module.json` under `drones`). The kernel checks it against the
//! drone manifest schema (format 2) when a package is installed or loaded
//! (`module.drones_invalid`) and creates a deployment `requested` for each form when the module is
//! activated in a tenant.
//!
//! What a form may ask for: an image name (the digest comes from the signed list, never from the
//! package), a size class, at most 4 tools, fixed outbound targets (TLS with SNI on 443, 465 or
//! 993; at most 10), a frame for outbound targets that are tenant data (`egressDynamic`), a data
//! volume, a host secret, named secrets, a stop grace and the profiles the drone account needs
//! (shown only). Nothing else: unknown keys are refused.

use crate::BaseError;
use serde_json::{Map, Value};

/// The format of the section this kernel reads.
pub const FORMAT: i64 = 2;
/// Most tools of one form, all counts added up.
pub const MAX_TOOLS: i64 = 4;
/// Most fixed outbound targets of one form.
pub const MAX_EGRESS: usize = 10;
/// The ports of outbound targets.
pub const EGRESS_PORTS: &[i64] = &[443, 465, 993];
/// Names a tool may not take.
const RESERVED_TOOLS: &[&str] = &["kern", "egress", "drone", "relay"];

fn bad(path: &str, why: &str) -> BaseError {
    BaseError::invalid(
        "module.drones_invalid",
        "the drones section of the module does not fit the drone manifest schema (format 2)",
    )
    .with("path", path)
    .with("reason", why)
}

fn is_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn is_tool_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b[b.len() - 1].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && !RESERVED_TOOLS.contains(&s)
}

/// A fully qualified host name: labels of letters, digits and inner hyphens, at least two, the
/// last starting with a letter; no wildcard, no address.
pub fn is_hostname(s: &str) -> bool {
    if s.is_empty() || s.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = s.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let label_ok = |l: &str| {
        let b = l.as_bytes();
        !b.is_empty()
            && b.len() <= 63
            && b[0].is_ascii_alphanumeric()
            && b[b.len() - 1].is_ascii_alphanumeric()
            && b.iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
    };
    labels.iter().all(|l| label_ok(l))
        && labels
            .last()
            .is_some_and(|l| l.as_bytes()[0].is_ascii_lowercase() && l.len() >= 2)
}

/// A full image name with registry, without tag or digest (`ghcr.io/i3cm-org/i3cm-drone`).
fn is_image(s: &str) -> bool {
    let Some((reg, path)) = s.split_once('/') else {
        return false;
    };
    if !is_hostname(reg) || path.is_empty() {
        return false;
    }
    path.split('/').all(|seg| {
        let b = seg.as_bytes();
        !b.is_empty()
            && b[0].is_ascii_alphanumeric()
            && b[b.len() - 1].is_ascii_alphanumeric()
            && b.iter().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
            })
            && !seg.contains("..")
    })
}

fn is_version(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

fn is_profile(s: &str) -> bool {
    let Some((ns, name)) = s.split_once(':') else {
        return false;
    };
    let nb = ns.as_bytes();
    let pb = name.as_bytes();
    !nb.is_empty()
        && nb[0].is_ascii_lowercase()
        && nb
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && !pb.is_empty()
        && pb[0].is_ascii_lowercase()
        && pb.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

fn only(o: &Map<String, Value>, path: &str, keys: &[&str]) -> Result<(), BaseError> {
    match o.keys().find(|k| !keys.contains(&k.as_str())) {
        Some(k) => Err(bad(&format!("{path}/{k}"), "not allowed here")),
        None => Ok(()),
    }
}

fn int_in(v: &Value, path: &str, min: i64, max: i64) -> Result<i64, BaseError> {
    match v.as_i64() {
        Some(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err(bad(path, &format!("an integer from {min} to {max}"))),
    }
}

fn str_of<'a>(v: &'a Value, path: &str) -> Result<&'a str, BaseError> {
    v.as_str().ok_or_else(|| bad(path, "a string"))
}

fn size(v: &Value, path: &str) -> Result<(), BaseError> {
    match v.as_str() {
        Some("S" | "M" | "L") => Ok(()),
        _ => Err(bad(path, "S, M or L")),
    }
}

fn unique_strings<'a>(v: &'a Value, path: &str, max: usize) -> Result<Vec<&'a str>, BaseError> {
    let a = v.as_array().ok_or_else(|| bad(path, "a list"))?;
    if a.len() > max {
        return Err(bad(path, &format!("at most {max} entries")));
    }
    let mut out: Vec<&str> = vec![];
    for (i, x) in a.iter().enumerate() {
        let s = str_of(x, &format!("{path}/{i}"))?;
        if out.contains(&s) {
            return Err(bad(&format!("{path}/{i}"), "entries are unique"));
        }
        out.push(s);
    }
    Ok(out)
}

/// One fixed outbound target of a form, as `host:port`.
pub fn egress_of(form: &Value) -> Vec<String> {
    form.get("egress")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some(format!(
                        "{}:{}",
                        e.get("host")?.as_str()?,
                        e.get("port")?.as_i64()?
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The frame for dynamic outbound targets of a form: port → most names.
pub fn egress_dynamic_of(form: &Value) -> Vec<(i64, i64)> {
    form.get("egressDynamic")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| Some((e.get("port")?.as_i64()?, e.get("max")?.as_i64()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The forms of a checked section: name → form.
pub fn forms(section: &Value) -> Vec<(String, Value)> {
    section
        .get("drones")
        .and_then(Value::as_object)
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

/// Check a drones section (`{"format": 2, "drones": {...}}`) against the drone manifest schema and
/// the rules the schema cannot express (tool counts add up to at most 4, tool names unique, at
/// most one dynamic frame per port, their maxima add up to at most 20).
pub fn check(section: &Value) -> Result<(), BaseError> {
    let o = section.as_object().ok_or_else(|| bad("", "an object"))?;
    only(o, "", &["format", "drones"])?;
    match o.get("format") {
        Some(v) if v.as_i64() == Some(FORMAT) => {}
        _ => return Err(bad("/format", "the format is 2")),
    }
    let drones = o
        .get("drones")
        .and_then(Value::as_object)
        .ok_or_else(|| bad("/drones", "an object of drone forms"))?;
    if drones.is_empty() {
        return Err(bad("/drones", "at least one drone form"));
    }
    for (name, form) in drones {
        let p = format!("/drones/{name}");
        if !is_name(name) {
            return Err(bad(
                &p,
                "a form name is a lower-case letter, then up to 31 lower-case letters, digits or hyphens",
            ));
        }
        check_form(form, &p)?;
    }
    Ok(())
}

fn check_form(form: &Value, p: &str) -> Result<(), BaseError> {
    let f = form.as_object().ok_or_else(|| bad(p, "an object"))?;
    only(
        f,
        p,
        &[
            "description",
            "image",
            "size",
            "tools",
            "egress",
            "egressDynamic",
            "data",
            "dataMb",
            "hostSecret",
            "secrets",
            "stopGrace",
            "profiles",
        ],
    )?;
    if let Some(d) = f.get("description")
        && str_of(d, &format!("{p}/description"))?.chars().count() > 200
    {
        return Err(bad(&format!("{p}/description"), "at most 200 characters"));
    }
    let image = f
        .get("image")
        .ok_or_else(|| bad(&format!("{p}/image"), "required"))?;
    if !is_image(str_of(image, &format!("{p}/image"))?) {
        return Err(bad(
            &format!("{p}/image"),
            "a full image name with registry, without tag or digest",
        ));
    }
    size(
        f.get("size")
            .ok_or_else(|| bad(&format!("{p}/size"), "required"))?,
        &format!("{p}/size"),
    )?;
    if let Some(tools) = f.get("tools") {
        let tp = format!("{p}/tools");
        let a = tools.as_array().ok_or_else(|| bad(&tp, "a list"))?;
        if a.len() > MAX_TOOLS as usize {
            return Err(bad(&tp, "at most 4 tools"));
        }
        let mut names: Vec<&str> = vec![];
        let mut count = 0;
        for (i, t) in a.iter().enumerate() {
            let ip = format!("{tp}/{i}");
            let to = t.as_object().ok_or_else(|| bad(&ip, "an object"))?;
            only(
                to,
                &ip,
                &["name", "image", "version", "size", "count", "assets"],
            )?;
            let n = str_of(
                to.get("name")
                    .ok_or_else(|| bad(&format!("{ip}/name"), "required"))?,
                &format!("{ip}/name"),
            )?;
            if !is_tool_name(n) {
                return Err(bad(
                    &format!("{ip}/name"),
                    "a logical name of lower-case letters, digits and hyphens that ends with a letter; kern, egress, drone and relay are reserved",
                ));
            }
            if names.contains(&n) {
                return Err(bad(&format!("{ip}/name"), "tool names are unique"));
            }
            names.push(n);
            if !is_image(str_of(
                to.get("image")
                    .ok_or_else(|| bad(&format!("{ip}/image"), "required"))?,
                &format!("{ip}/image"),
            )?) {
                return Err(bad(
                    &format!("{ip}/image"),
                    "a full image name with registry, without tag or digest",
                ));
            }
            if let Some(v) = to.get("version")
                && !is_version(str_of(v, &format!("{ip}/version"))?)
            {
                return Err(bad(
                    &format!("{ip}/version"),
                    "a version name of letters, digits, dots, underscores and hyphens",
                ));
            }
            size(
                to.get("size")
                    .ok_or_else(|| bad(&format!("{ip}/size"), "required"))?,
                &format!("{ip}/size"),
            )?;
            count += match to.get("count") {
                Some(c) => int_in(c, &format!("{ip}/count"), 1, 4)?,
                None => 1,
            };
            if let Some(assets) = to.get("assets") {
                for (j, x) in unique_strings(assets, &format!("{ip}/assets"), 2)?
                    .iter()
                    .enumerate()
                {
                    if !is_name(x) {
                        return Err(bad(&format!("{ip}/assets/{j}"), "an asset name"));
                    }
                }
            }
        }
        if count > MAX_TOOLS {
            return Err(bad(&tp, "the counts of all tools add up to at most 4"));
        }
    }
    if let Some(eg) = f.get("egress") {
        let ep = format!("{p}/egress");
        let a = eg.as_array().ok_or_else(|| bad(&ep, "a list"))?;
        if a.len() > MAX_EGRESS {
            return Err(bad(&ep, "at most 10 targets"));
        }
        let mut seen: Vec<(String, i64)> = vec![];
        for (i, e) in a.iter().enumerate() {
            let ip = format!("{ep}/{i}");
            let eo = e.as_object().ok_or_else(|| bad(&ip, "an object"))?;
            only(eo, &ip, &["host", "port"])?;
            let h = str_of(
                eo.get("host")
                    .ok_or_else(|| bad(&format!("{ip}/host"), "required"))?,
                &format!("{ip}/host"),
            )?;
            if !is_hostname(h) {
                return Err(bad(
                    &format!("{ip}/host"),
                    "a fully qualified host name; no wildcard, no address",
                ));
            }
            let port = eo
                .get("port")
                .and_then(Value::as_i64)
                .filter(|x| EGRESS_PORTS.contains(x))
                .ok_or_else(|| bad(&format!("{ip}/port"), "443, 465 or 993"))?;
            if seen.contains(&(h.to_string(), port)) {
                return Err(bad(&ip, "targets are unique"));
            }
            seen.push((h.to_string(), port));
        }
    }
    if let Some(dy) = f.get("egressDynamic") {
        let dp = format!("{p}/egressDynamic");
        let a = dy.as_array().ok_or_else(|| bad(&dp, "a list"))?;
        if a.len() > 3 {
            return Err(bad(&dp, "at most 3 entries"));
        }
        let mut ports: Vec<i64> = vec![];
        let mut sum = 0;
        for (i, e) in a.iter().enumerate() {
            let ip = format!("{dp}/{i}");
            let eo = e.as_object().ok_or_else(|| bad(&ip, "an object"))?;
            only(eo, &ip, &["port", "max"])?;
            let port = eo
                .get("port")
                .and_then(Value::as_i64)
                .filter(|x| EGRESS_PORTS.contains(x))
                .ok_or_else(|| bad(&format!("{ip}/port"), "443, 465 or 993"))?;
            if ports.contains(&port) {
                return Err(bad(&ip, "at most one entry per port"));
            }
            ports.push(port);
            sum += int_in(
                eo.get("max")
                    .ok_or_else(|| bad(&format!("{ip}/max"), "required"))?,
                &format!("{ip}/max"),
                1,
                20,
            )?;
        }
        if sum > 20 {
            return Err(bad(&dp, "the max values add up to at most 20"));
        }
    }
    let data = match f.get("data") {
        None => "none",
        Some(v) => match v.as_str() {
            Some(s @ ("none" | "optional" | "required")) => s,
            _ => return Err(bad(&format!("{p}/data"), "none, optional or required")),
        },
    };
    match (data, f.get("dataMb")) {
        ("none", Some(_)) => {
            return Err(bad(
                &format!("{p}/dataMb"),
                "only with data optional or required",
            ));
        }
        ("none", None) => {}
        (_, None) => {
            return Err(bad(
                &format!("{p}/dataMb"),
                "required with data optional or required",
            ));
        }
        (_, Some(v)) => {
            int_in(v, &format!("{p}/dataMb"), 1, 102_400)?;
        }
    }
    if let Some(v) = f.get("hostSecret")
        && !v.is_boolean()
    {
        return Err(bad(&format!("{p}/hostSecret"), "true or false"));
    }
    if let Some(v) = f.get("secrets") {
        for (i, s) in unique_strings(v, &format!("{p}/secrets"), 8)?
            .iter()
            .enumerate()
        {
            if !is_name(s) {
                return Err(bad(&format!("{p}/secrets/{i}"), "a secret name"));
            }
        }
    }
    if let Some(v) = f.get("stopGrace") {
        int_in(v, &format!("{p}/stopGrace"), 0, 600)?;
    }
    if let Some(v) = f.get("profiles") {
        for (i, s) in unique_strings(v, &format!("{p}/profiles"), usize::MAX)?
            .iter()
            .enumerate()
        {
            if !is_profile(s) {
                return Err(bad(
                    &format!("{p}/profiles/{i}"),
                    "a profile name <module>:<name>",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok() -> Value {
        json!({"format": 2, "drones": {"shipper": {
            "image": "ghcr.io/i3cm-org/i3cm-backup",
            "size": "S",
            "tools": [{"name": "ocr", "image": "docker.io/jbarlow83/ocrmypdf", "size": "M", "count": 2}],
            "egress": [{"host": "backup.example.org", "port": 443}],
            "egressDynamic": [{"port": 465, "max": 5}],
            "data": "required", "dataMb": 1024, "hostSecret": true, "secrets": ["target"], "stopGrace": 300,
            "profiles": ["backup:shipper"]
        }}})
    }

    #[test]
    fn a_full_form_passes() {
        check(&ok()).unwrap();
        assert_eq!(
            egress_of(&forms(&ok())[0].1),
            vec!["backup.example.org:443".to_string()]
        );
    }

    #[test]
    fn what_the_schema_refuses() {
        let cases: Vec<(&str, Value)> = vec![
            ("/format", json!(1)),
            ("/drones/shipper/image", json!("i3cm-backup:latest")),
            ("/drones/shipper/size", json!("XL")),
            ("/drones/shipper/capabilities", json!(["NET_ADMIN"])),
            ("/drones/shipper/egress/0/host", json!("*.example.org")),
            ("/drones/shipper/egress/0/port", json!(587)),
            ("/drones/shipper/dataMb", json!(0)),
            ("/drones/shipper/tools/0/name", json!("kern")),
            ("/drones/shipper/tools/0/count", json!(5)),
        ];
        for (path, v) in cases {
            let mut s = ok();
            let ptr = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
            let mut cur = &mut s;
            for k in &ptr[..ptr.len() - 1] {
                cur = match cur {
                    Value::Array(a) => &mut a[k.parse::<usize>().unwrap()],
                    o => &mut o[*k],
                };
            }
            cur[ptr[ptr.len() - 1]] = v;
            let e = check(&s).unwrap_err();
            assert_eq!(e.error_id, "module.drones_invalid", "{path}");
        }
        // tool counts add up to more than 4
        let mut s = ok();
        s["drones"]["shipper"]["tools"] = json!([{"name": "a", "image": "docker.io/x/y", "size": "S", "count": 3}, {"name": "b", "image": "docker.io/x/y", "size": "S", "count": 2}]);
        assert_eq!(
            check(&s).unwrap_err().params["path"],
            json!("/drones/shipper/tools")
        );
        // data without dataMb
        let mut s = ok();
        s["drones"]["shipper"]
            .as_object_mut()
            .unwrap()
            .remove("dataMb");
        assert!(check(&s).is_err());
        // an empty section
        assert!(check(&json!({"format": 2, "drones": {}})).is_err());
    }
}

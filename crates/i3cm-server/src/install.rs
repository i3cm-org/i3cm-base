//! Installing module packages (operator): verify the signature and checksums, check
//! the merged catalog, create the tables in one transaction, then place the files in the modules
//! directory. The new catalog is in force after the next start of the main container.

use anyhow::{Context, Result, bail};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use i3cm_core::Model;
use i3cm_core::catalog::{Catalog, ModuleCode, NotLoaded};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, serde::Serialize)]
pub struct Installed {
    pub module: String,
    pub sha256: String,
    pub tables: usize,
    pub files: Vec<String>,
    /// Set when an unsigned (or not trusted) package was accepted (`I3CM_ALLOW_UNSIGNED_PACKAGES`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The same package was installed already, with all its files in place: nothing was done.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
}

/// The built-in key file of i3cm-org (`deploy/keys/i3cm-org.pub`).
const BUILTIN_KEYS: &str = include_str!("../../../deploy/keys/i3cm-org.pub");

/// Keys of a key file that hold for every package: one hex key per line, `#` starts a comment;
/// lines that bind a key to a prefix (`<key> <prefix>`) are left out (see [`parse_bound`]).
pub fn parse_keys(text: &str) -> Vec<String> {
    key_lines(text).filter(|f| f.len() == 1).map(|f| f[0].to_string()).collect()
}

/// Keys of a key file bound to a name prefix: lines `<key> <prefix>`; the key holds only for
/// module and worker packages whose name is the prefix or continues it after a separator (see
/// [`prefix_matches`]).
pub fn parse_bound(text: &str) -> Vec<(String, String)> {
    key_lines(text).filter(|f| f.len() == 2).map(|f| (f[0].to_string(), f[1].to_string())).collect()
}

/// The fields of the lines of a key file that are not empty or comments.
fn key_lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().map(|l| l.split('#').next().unwrap_or("").split_whitespace().collect::<Vec<_>>()).filter(|f| !f.is_empty())
}

/// Whether a package name falls under a key's prefix: the name is the prefix, or begins with it
/// and continues after a separator (`-`, `_`, `.`, `:`), which may also end the prefix itself. So
/// `acme` and `acme-` cover `acme-x` and `acme.x`, never `acmeevil`.
pub fn prefix_matches(name: &str, prefix: &str) -> bool {
    const SEP: &str = "-_.:";
    if prefix.is_empty() || !name.starts_with(prefix) {
        return false;
    }
    let rest = &name[prefix.len()..];
    rest.is_empty() || prefix.ends_with(|c| SEP.contains(c)) || rest.starts_with(|c| SEP.contains(c))
}

/// Check a key file: each line a key (64 hex characters) and at most a prefix (letters, digits,
/// `-`, `_`, `.`, `:`; at most 64 characters). A file of comments only is valid. A file that is
/// not empty must end with a newline: one without it may be read while it is being written, and a
/// line cut short could bind a key to a shorter prefix or to none.
pub fn check_key_file(text: &str) -> std::result::Result<(), String> {
    if !text.is_empty() && !text.ends_with('\n') {
        return Err("the file does not end with a newline, so it may be in the middle of being written; replace the file by renaming a complete one over it".into());
    }
    for (n, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
        if f.is_empty() {
            continue;
        }
        let key_ok = f[0].len() == 64 && f[0].chars().all(|c| c.is_ascii_hexdigit());
        let prefix_ok = f.get(1).is_none_or(|p| p.len() <= 64 && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c)));
        if f.len() > 2 || !key_ok || !prefix_ok {
            return Err(format!(
                "line {}: write a key as 64 hex characters, optionally followed by one name prefix (letters, digits, - _ . :), and nothing else",
                n + 1
            ));
        }
    }
    Ok(())
}

/// What the instance trusts: the built-in key of i3cm-org, the operator's keys (for every package,
/// or bound to a name prefix), and whether packages without a trusted signature are accepted
/// (development instances with
/// `I3CM_ALLOW_UNSIGNED_PACKAGES` only).
#[derive(Debug, Clone, Default)]
pub struct Trust {
    /// Keys that hold for every package.
    pub keys: Vec<String>,
    /// Keys that hold only for packages whose name begins with the prefix: (key, prefix).
    pub bound: Vec<(String, String)>,
    pub allow_unsigned: bool,
}

/// A package refused for its signature (no trusted key made it, or the key is bound to another
/// name prefix); the command line ends with its own exit code.
#[derive(Debug)]
pub struct Refused {
    pub id: &'static str,
    pub text: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Refused {}

impl Trust {
    /// Exactly these keys, signatures required (tests, tools).
    pub fn keys(keys: &[String]) -> Trust {
        Trust { keys: keys.to_vec(), bound: vec![], allow_unsigned: false }
    }

    /// The keys that hold for the package `name`: those for every package and those bound to a
    /// prefix of the name.
    pub fn keys_for(&self, name: &str) -> Vec<String> {
        let mut k = self.keys.clone();
        k.extend(self.bound.iter().filter(|(_, p)| prefix_matches(name, p)).map(|(k, _)| k.clone()));
        k
    }

    /// Every key, bound or not (a signature is checked against all of them first; the name of
    /// the package decides afterwards).
    pub fn all_keys(&self) -> Vec<String> {
        let mut k = self.keys.clone();
        k.extend(self.bound.iter().map(|(k, _)| k.clone()));
        k
    }

    /// The trust workers are loaded with: the same keys (bound keys only for workers whose name
    /// begins with their prefix); without a trusted signature a worker loads (marked untrusted)
    /// only on an instance that allows unsigned packages.
    pub fn for_workers(&self) -> i3cm_wasm::worker::WorkerTrust {
        let me = self.clone();
        i3cm_wasm::worker::WorkerTrust {
            verify: std::sync::Arc::new(move |name, pkg, sig| signing_key(pkg, Some(sig), &me.keys_for(name))),
            allow_untrusted: self.allow_unsigned,
            cache_key: None,
        }
    }

    /// The built-in keys of i3cm-org.
    pub fn builtin() -> Vec<String> {
        parse_keys(BUILTIN_KEYS)
    }

    /// The instance's trust: built-in keys, `extra` (command line), `I3CM_TRUSTED_KEYS`
    /// (comma-separated), the file `I3CM_TRUSTED_KEYS_FILE` (a line `<key> <prefix>` binds a key to
    /// packages whose name is the prefix or continues it after a separator); packages without a
    /// trusted signature are accepted only with both switches, see [`unsigned_packages_allowed`].
    /// The file is read at every call, so a changed file is in force at the next check without a
    /// restart; a malformed line stops.
    pub fn from_env(extra: &[String]) -> Result<Trust> {
        let file = match std::env::var("I3CM_TRUSTED_KEYS_FILE") {
            Ok(f) => {
                let text = std::fs::read_to_string(&f).with_context(|| format!("cannot read I3CM_TRUSTED_KEYS_FILE {f}"))?;
                check_key_file(&text).map_err(|e| anyhow::anyhow!("I3CM_TRUSTED_KEYS_FILE {f}: {e}"))?;
                Some(text)
            }
            Err(_) => None,
        };
        let env = std::env::var("I3CM_TRUSTED_KEYS").unwrap_or_default();
        Ok(Trust::build(BUILTIN_KEYS, extra, &env, file.as_deref(), unsigned_packages_allowed()?))
    }

    /// The trust from its sources: built-in key file, extra keys, a comma-separated list, a key
    /// file of the operator, and whether packages without a trusted signature are accepted.
    pub fn build(builtin: &str, extra: &[String], list: &str, file: Option<&str>, allow_unsigned: bool) -> Trust {
        let mut keys = parse_keys(builtin);
        keys.extend(extra.iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()));
        keys.extend(list.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()));
        keys.extend(file.map(parse_keys).unwrap_or_default());
        keys.sort();
        keys.dedup();
        let mut bound = file.map(parse_bound).unwrap_or_default();
        // a key that holds for every package needs no binding
        bound.retain(|(k, _)| !keys.contains(k));
        bound.sort();
        bound.dedup();
        Trust { keys, bound, allow_unsigned }
    }
}

/// What an operator sets to accept packages without a trusted signature; named in every refusal.
pub const UNSIGNED_HINT: &str = "packages without a trusted signature are accepted only on a development instance with I3CM_ALLOW_DEVELOPMENT=true and I3CM_ALLOW_UNSIGNED_PACKAGES=true";

/// Whether packages without a trusted signature (module packages, worker packages, catalog
/// entries of the source `dev`) are accepted: only with `I3CM_ALLOW_DEVELOPMENT` and
/// `I3CM_ALLOW_UNSIGNED_PACKAGES` both set. The second alone is an error that stops the start.
pub fn unsigned_packages_allowed() -> Result<bool> {
    unsigned_switches(flag("I3CM_ALLOW_DEVELOPMENT")?, flag("I3CM_ALLOW_UNSIGNED_PACKAGES")?)
}

/// [`unsigned_packages_allowed`] from the two switches.
pub fn unsigned_switches(development: bool, unsigned: bool) -> Result<bool> {
    if unsigned && !development {
        bail!(
            "I3CM_ALLOW_UNSIGNED_PACKAGES=true needs I3CM_ALLOW_DEVELOPMENT=true: unsigned packages are accepted only on a development instance; set both, or remove I3CM_ALLOW_UNSIGNED_PACKAGES"
        );
    }
    Ok(development && unsigned)
}

/// A yes/no setting: unset is no; `true`, `1`, `yes` and `false`, `0`, `no` in any case; anything
/// else is an error instead of a silent "no".
pub fn flag(name: &str) -> Result<bool> {
    match std::env::var(name) {
        Err(_) => Ok(false),
        Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(true),
            "false" | "0" | "no" | "" => Ok(false),
            _ => bail!("{name}={v:?} is not a yes/no value; use true or false"),
        },
    }
}

fn hex_sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// Merge the base catalog with the module parts in `dir` (`<module>.json`). A part that may not
/// load (a guardian profile outside `base`, a malformed part) is left out, with the modules that
/// require it; see [`merged_catalog_checked`].
pub fn merged_catalog(base: &Path, dir: Option<&Path>) -> Result<Catalog> {
    Ok(merged_catalog_checked(base, dir, &|_, _, _| Verdict::Load)?.catalog)
}

/// What a check says about a module part.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Loads, unchecked.
    Load,
    /// Loads; its code and browser files were checked and must still be these when used.
    Verified(ModuleCode),
    /// Loads, marked untrusted (unsigned packages allowed), with the reason.
    LoadUntrusted(String),
    /// Stays out: error id and hint.
    Drop(String, String),
    /// Stays out for want of a kept package or signature (`module.untrusted`); fetched from the
    /// registry after the start.
    Fetch(String),
}

/// A check per module part: its path, the bytes read from it (read once; the part used is the
/// one parsed from these bytes) and the parsed part.
pub type PartCheck<'a> = dyn Fn(&Path, &[u8], &Catalog) -> Verdict + 'a;

/// What loading the module parts found: the catalog, the parts left out, the parts loaded but
/// not trusted, the checked code.
pub struct Merged {
    pub catalog: Catalog,
    pub not_loaded: Vec<NotLoaded>,
    pub untrusted: Vec<(String, String)>,
    pub code: BTreeMap<String, ModuleCode>,
    /// The catalog's model, when the catalog check ran on it here.
    model: Option<Model>,
}

/// Merge the base catalog with the module parts in `dir`, checking each part on its own before
/// it joins. A part is `<name>.json` holding exactly the module `<name>`, never `base` (which comes
/// only with the kernel) (`module.bad_part`); none of its profiles may be or include a guardian
/// profile, and none of its carriers may hold one (`profile.guardian_not_allowed`); its pages must
/// pass the page check (`page.*`); then `check` decides. Every part that requires a module left out
/// stays out as well. Last, the parts kept must pass the kernel's catalog check together with the
/// base ([`Model::new`]); a part with which it fails stays out with the check's error id (see
/// [`check_combined`]). The server then starts
/// with the other modules; the parts left out are returned (and logged) instead of failing the
/// whole catalog.
pub fn merged_catalog_checked(base: &Path, dir: Option<&Path>, check: &PartCheck) -> Result<Merged> {
    let mut cat: Catalog =
        serde_json::from_str(&std::fs::read_to_string(base).with_context(|| format!("cannot read {}", base.display()))?)?;
    let mut out: Vec<NotLoaded> = vec![];
    let mut untrusted: Vec<(String, String)> = vec![];
    let mut code: BTreeMap<String, ModuleCode> = BTreeMap::new();
    let mut model = None;
    if let Some(dir) = dir {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "json")).collect())
            .unwrap_or_default();
        paths.sort();
        let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut parts: Vec<(PathBuf, Vec<u8>, Catalog)> = vec![];
        for p in paths {
            let bytes = std::fs::read(&p).with_context(|| format!("cannot read {}", p.display()))?;
            match serde_json::from_slice::<Catalog>(&bytes) {
                Ok(part) => parts.push((p, bytes, part)),
                // well-formed JSON this kernel cannot map (made for a later kernel) is left out
                // with the modules that require it, and the start goes on; a damaged file (syntax,
                // cut short) stops the start as before
                Err(e) if e.classify() != serde_json::error::Category::Data => {
                    return Err(anyhow::Error::new(e).context(format!("module part {}", p.display())));
                }
                Err(e) => out.push(NotLoaded {
                    name: stem(&p),
                    error_id: "module.bad_part".into(),
                    hint: format!("this kernel cannot read the module part {} ({e}); install a version of the module made for kernel {KERNEL_VERSION}", p.display()),
                    fetch: false,
                }),
            }
        }
        let mut keep = vec![true; parts.len()];
        for (i, (p, bytes, part)) in parts.iter().enumerate() {
            let name = stem(p);
            let others: Vec<&Catalog> =
                std::iter::once(&cat).chain(parts.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, x)| &x.2)).collect();
            let verdict = if part.modules.len() != 1 || part.modules[0].name != name {
                Verdict::Drop(
                    "module.bad_part".into(),
                    format!("the module part {name}.json must hold exactly the module {name}; install the module again"),
                )
            } else if name == "base" {
                Verdict::Drop("module.bad_part".into(), "the module base comes only with the kernel, not from the modules directory".into())
            } else if let Some((_, how)) = i3cm_core::catalog::guardian_reached_with(part, &others) {
                Verdict::Drop("profile.guardian_not_allowed".into(), format!("{how}; only the module base brings guardian profiles"))
            } else if let Some((min, why)) = kernel_refused(part) {
                // a package for a later kernel: left out, the start goes on
                Verdict::Drop(
                    why.into(),
                    match why {
                        KERNEL_TOO_OLD => format!(
                            "the module needs kernel {min} or later, this kernel is {KERNEL_VERSION}; upgrade the kernel or install a version of the module for this kernel"
                        ),
                        _ => format!(
                            "the module names its smallest kernel version as {min:?}, not as MAJOR.MINOR.PATCH (optionally with a pre-release such as -alpha.2); install the module again"
                        ),
                    },
                )
            } else if let Some(feature) = feature_missing(part) {
                // a package needing a feature this kernel lacks: left out, the start goes on
                Verdict::Drop(
                    KERNEL_FEATURE_MISSING.into(),
                    format!(
                        "the module needs the kernel feature {feature}, which this kernel ({KERNEL_VERSION}) does not list; upgrade the kernel or install a version of the module for this kernel"
                    ),
                )
            } else if let Some(profile) = conditional_profile(part) {
                // a package built for an earlier kernel: left out, the start goes on (0.12)
                Verdict::Drop(
                    "module.conditions_unsupported".into(),
                    format!(
                        "the profile {profile} has a right with a condition (`when`) or a minus sign; install a version of the module without them"
                    ),
                )
            } else if let Some(e) = drones_refused(part) {
                // a drones section that does not fit the schema leaves this module out, not the start
                Verdict::Drop(e.error_id.clone(), drones_hint(&e))
            } else if let Some(e) = part_pages_refused(part, &others) {
                // a page naming what the catalog lacks leaves this module out, not the start
                let hint = e.hint.clone().or_else(|| i3cm_core::hints::hint_for(&e.error_id).map(str::to_string)).unwrap_or_default();
                let params: Vec<String> = e
                    .params
                    .iter()
                    .map(|(k, v)| format!("{k} {}", v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))
                    .collect();
                Verdict::Drop(e.error_id.clone(), format!("{} ({}); {hint}", e.description, params.join(", ")))
            } else {
                check(p, bytes, part)
            };
            match verdict {
                Verdict::Load => {}
                Verdict::Verified(c) => {
                    code.insert(name, c);
                }
                Verdict::LoadUntrusted(why) => untrusted.push((name, why)),
                Verdict::Drop(error_id, hint) => {
                    keep[i] = false;
                    out.push(NotLoaded { name, error_id, hint, fetch: false });
                }
                Verdict::Fetch(hint) => {
                    keep[i] = false;
                    out.push(NotLoaded { name, error_id: "module.untrusted".into(), hint, fetch: true });
                }
            }
        }
        // modules that require a module left out stay out too
        loop {
            // a part left out under the name of a module the kernel brings (base) leaves that one
            let gone: BTreeSet<String> = out.iter().map(|n| n.name.clone()).filter(|n| !cat.modules.iter().any(|m| &m.name == n)).collect();
            let mut more = false;
            for (i, (p, _, part)) in parts.iter().enumerate() {
                if !keep[i] {
                    continue;
                }
                if let Some(r) = part.modules.iter().flat_map(|m| m.requires.iter()).find(|r| gone.contains(*r)) {
                    keep[i] = false;
                    more = true;
                    let cause = out.iter().find(|n| &n.name == r).map(|n| n.error_id.clone()).unwrap_or_default();
                    out.push(NotLoaded {
                        name: stem(p),
                        error_id: cause,
                        hint: format!("requires the module {r}, which was not loaded"),
                        fetch: false,
                    });
                }
            }
            if !more {
                break;
            }
        }
        if !parts.is_empty() {
            model = check_combined(&mut cat, &parts, &mut keep, &mut out, &stem)?;
        }
    }
    for n in &out {
        tracing::error!(module = %n.name, error_id = %n.error_id, hint = %n.hint, "module not loaded");
    }
    for (n, why) in &untrusted {
        tracing::warn!(module = %n, "module loaded untrusted (I3CM_ALLOW_UNSIGNED_PACKAGES): {why}");
    }
    untrusted.retain(|(n, _)| !out.iter().any(|o| &o.name == n));
    code.retain(|n, _| !out.iter().any(|o| &o.name == n));
    Ok(Merged { catalog: cat, not_loaded: out, untrusted, code, model })
}

/// `error_id: description params` of a failed catalog check.
fn catalog_failure(e: &i3cm_core::BaseError) -> String {
    format!("{}: {} {}", e.error_id, e.description, serde_json::Value::Object(e.params.clone()))
}

/// Add the kept `parts` to `cat` and run the kernel's catalog check ([`Model::new`]) on the
/// whole. When it fails, the parts are added one by one instead, each after the kept parts it
/// requires, and a part with which the check fails is left out (with the check's error id) together
/// with the modules that require it; the others load (a part left out gets another chance once
/// the rest is in, for a part it uses without requiring it). When the base alone fails the check, the
/// whole catalog is returned unchecked, so that the caller reports the failure as before. A
/// mandatory module left out this way stops the start. Returns the checked model, if any.
fn check_combined(
    cat: &mut Catalog,
    parts: &[(PathBuf, Vec<u8>, Catalog)],
    keep: &mut [bool],
    out: &mut Vec<NotLoaded>,
    stem: &dyn Fn(&Path) -> String,
) -> Result<Option<Model>> {
    let mut full = cat.clone();
    for ((_, _, part), k) in parts.iter().zip(keep.iter()) {
        if *k {
            add_part(&mut full, part.clone());
        }
    }
    if let Ok(m) = Model::new(full.clone()) {
        *cat = full;
        return Ok(Some(m));
    }
    let Ok(mut model) = Model::new(cat.clone()) else {
        *cat = full;
        return Ok(None);
    };
    let first_out = out.len();
    let mut done = vec![false; parts.len()];
    let mut aside: Vec<usize> = vec![];
    let requires = |i: usize| parts[i].2.modules.iter().flat_map(|m| m.requires.iter()).cloned().collect::<Vec<String>>();
    loop {
        // the next kept part whose required parts were all taken in (in a cycle: the first one left)
        let waiting = |r: &String| parts.iter().enumerate().any(|(j, p)| keep[j] && !done[j] && &stem(&p.0) == r);
        let open: Vec<usize> = (0..parts.len()).filter(|&i| keep[i] && !done[i]).collect();
        let Some(&i) = open.iter().find(|&&i| !requires(i).iter().any(&waiting)).or(open.first()) else {
            break;
        };
        done[i] = true;
        let name = stem(&parts[i].0);
        let gone: BTreeSet<String> = out.iter().map(|n| n.name.clone()).filter(|n| !cat.modules.iter().any(|m| &m.name == n)).collect();
        if let Some(r) = requires(i).into_iter().find(|r| gone.contains(r)) {
            keep[i] = false;
            aside.push(i);
            let cause = out.iter().find(|n| n.name == r).map(|n| n.error_id.clone()).unwrap_or_default();
            out.push(NotLoaded { name, error_id: cause, hint: format!("requires the module {r}, which was not loaded"), fetch: false });
            continue;
        }
        let mut next = cat.clone();
        add_part(&mut next, parts[i].2.clone());
        match Model::new(next.clone()) {
            Ok(m) => {
                *cat = next;
                model = m;
            }
            Err(e) => {
                keep[i] = false;
                aside.push(i);
                let hint = e
                    .hint
                    .clone()
                    .or_else(|| i3cm_core::hints::hint_for(&e.error_id).map(str::to_string))
                    .map(|h| format!("{h}; "))
                    .unwrap_or_default();
                out.push(NotLoaded {
                    name,
                    error_id: e.error_id.clone(),
                    hint: format!(
                        "the module's catalog part fails the catalog check together with the base and the other modules ({}); {hint}install a version of the module that passes it",
                        catalog_failure(&e)
                    ),
                    fetch: false,
                });
            }
        }
    }
    // a part judged before a part it uses without requiring it gets another chance against all
    // that was taken in, and so do the parts that require it
    let mut again = true;
    while again {
        again = false;
        for &i in &aside {
            if keep[i] {
                continue;
            }
            let name = stem(&parts[i].0);
            let gone: BTreeSet<String> =
                out.iter().map(|n| n.name.clone()).filter(|n| n != &name && !cat.modules.iter().any(|m| &m.name == n)).collect();
            if requires(i).iter().any(|r| gone.contains(r)) {
                continue;
            }
            let mut next = cat.clone();
            add_part(&mut next, parts[i].2.clone());
            if let Ok(m) = Model::new(next.clone()) {
                *cat = next;
                model = m;
                keep[i] = true;
                out.retain(|n| n.name != name);
                again = true;
            }
        }
    }
    // a mandatory module must load: the start stops as it did before
    for n in &out[first_out..] {
        let mandatory =
            parts.iter().flat_map(|p| p.2.modules.iter()).any(|m| m.name == n.name && m.mandatory != i3cm_core::catalog::Mandatory::No);
        if mandatory {
            bail!("the mandatory module {} cannot be loaded: {}: {}", n.name, n.error_id, n.hint);
        }
    }
    Ok(Some(model))
}

/// Why the pages of a module part are refused, checked against the part and every other catalog
/// (the base and the other parts); see [`i3cm_core::pages::check_module_pages`]. A page names only
/// profiles and types of its own module, of base or of a module it requires, so a module left out
/// later takes the pages naming it along through `requires`.
fn part_pages_refused(part: &Catalog, others: &[&Catalog]) -> Option<i3cm_core::BaseError> {
    let all = || std::iter::once(part).chain(others.iter().copied());
    let profile_known = |name: &str| all().any(|c| c.modules.iter().any(|m| m.profiles.iter().any(|p| p.name == name)));
    let type_known = |name: &str| all().any(|c| c.types.iter().any(|t| t.name == name));
    part.modules.iter().find_map(|m| i3cm_core::pages::check_module_pages(m, &profile_known, &type_known).err())
}

/// Why the drones section of a module part is refused (`module.drones_invalid`), if it is.
fn drones_refused(part: &Catalog) -> Option<i3cm_core::BaseError> {
    part.modules.iter().find_map(|m| m.drones.as_ref().and_then(|d| i3cm_core::drones::check(d).err()))
}

fn drones_hint(e: &i3cm_core::BaseError) -> String {
    let at = |k: &str| e.params.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    format!("{} (at {}: {}); fix drones.json of the module and pack it again", e.description, at("path"), at("reason"))
}

/// The drones section of a package: `module.json` carries it under `drones`, and the package holds
/// the same section as `drones.json`; a section without the file, a file without the section, a
/// difference between them or a section that does not fit the schema is `module.drones_invalid`.
fn check_package_drones(part: &Catalog, files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    let section = part.modules.first().and_then(|m| m.drones.as_ref());
    let file = match files.get("drones.json") {
        Some(b) => Some(
            serde_json::from_slice::<serde_json::Value>(b)
                .map_err(|e| anyhow::anyhow!("module.drones_invalid: drones.json of the package is not JSON: {e}"))?,
        ),
        None => None,
    };
    match (section, file) {
        (None, None) => Ok(()),
        (Some(s), Some(f)) if *s == f => match i3cm_core::drones::check(s) {
            Ok(()) => Ok(()),
            Err(e) => bail!("module.drones_invalid: {}", drones_hint(&e)),
        },
        (Some(_), Some(_)) => {
            bail!("module.drones_invalid: the drones section of module.json differs from drones.json of the package; pack the module again")
        }
        (Some(_), None) => {
            bail!("module.drones_invalid: module.json names a drones section, but the package holds no drones.json; pack the module again")
        }
        (None, Some(_)) => {
            bail!("module.drones_invalid: the package holds drones.json, but module.json carries no drones section; pack the module again")
        }
    }
}

fn add_part(cat: &mut Catalog, part: Catalog) {
    for m in &part.modules {
        let n = m.name.clone();
        let own = |x: &str| x.split(':').next() == Some(n.as_str());
        cat.modules.retain(|x| x.name != n);
        cat.types.retain(|t| !own(&t.name));
        cat.references.retain(|r| !own(&r.name));
        cat.text_types.retain(|t| !own(&t.name));
    }
    cat.modules.extend(part.modules);
    cat.types.extend(part.types);
    cat.references.extend(part.references);
    cat.text_types.extend(part.text_types);
}

/// Load the catalog for serving: base plus installed module parts.
pub fn load_model(base: &Path, dir: Option<&Path>) -> Result<Model> {
    load_model_checked(base, dir, &|_, _, _| Verdict::Load)
}

/// The version of this kernel, compared with the smallest kernel version a module names (`minKernel`).
pub const KERNEL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Error id of a module that needs a later kernel than this one.
pub const KERNEL_TOO_OLD: &str = "module.kernel_too_old";

/// Error id of a module that needs a feature this kernel does not list in `GET /v1/version`.
pub const KERNEL_FEATURE_MISSING: &str = "module.kernel_feature_missing";

/// Why this kernel refuses a module part for its smallest kernel version (`minKernel`): the
/// version it names and the error id (`module.kernel_too_old` when this kernel is older,
/// `module.bad_part` when the version cannot be read); `None` when the part names none or this
/// kernel is recent enough.
pub fn kernel_refused(part: &Catalog) -> Option<(String, &'static str)> {
    kernel_refused_by(part, KERNEL_VERSION)
}

/// Whether `v` is a version as `minKernel` takes it: MAJOR.MINOR.PATCH without leading zeros,
/// optionally followed by a SemVer pre-release (`-alpha.2`: dot-separated identifiers of
/// letters, digits and hyphens, numeric ones without leading zeros); no build metadata.
fn min_kernel_readable(v: &str) -> bool {
    let number = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()) && (x.len() == 1 || !x.starts_with('0'));
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let n: Vec<&str> = core.split('.').collect();
    if n.len() != 3 || !n.iter().all(|x| number(x)) {
        return false;
    }
    pre.is_none_or(|p| {
        p.split('.').all(|id| {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                // a numeric identifier compares as a number: at most 19 digits (fits u64)
                && (!id.bytes().all(|b| b.is_ascii_digit()) || (number(id) && id.len() <= 19))
        })
    })
}

fn kernel_refused_by(part: &Catalog, kernel: &str) -> Option<(String, &'static str)> {
    let min = part.modules.iter().find_map(|m| m.min_kernel.clone())?;
    if !min_kernel_readable(&min) {
        return Some((min, "module.bad_part"));
    }
    // ordered as SemVer (0.13.0-alpha.1 < 0.13.0-alpha.2 < 0.13.0) when the module names a
    // pre-release; a smallest version without one is met by the pre-releases of that release too
    // (a module for 0.13.0 runs on 0.13.0-alpha.2), as before
    let kernel = kernel.split('+').next().unwrap_or(kernel);
    let kernel = if min.contains('-') { kernel } else { kernel.split('-').next().unwrap_or(kernel) };
    match i3cm_store::tenant::version_order(Some(kernel), Some(&min)) {
        Some(std::cmp::Ordering::Less) => Some((min, KERNEL_TOO_OLD)),
        Some(_) => None,
        // a number too large to compare: refused, never loaded unchecked
        None => Some((min, "module.bad_part")),
    }
}

/// The first feature a module part needs (`kernelFeatures`) that this kernel does not list in
/// `GET /v1/version`; `None` when it has them all.
pub fn feature_missing(part: &Catalog) -> Option<String> {
    feature_missing_from(part, i3cm_api::FEATURES)
}

fn feature_missing_from(part: &Catalog, features: &[&str]) -> Option<String> {
    part.modules.iter().flat_map(|m| m.kernel_features.iter()).find(|f| !features.contains(&f.as_str())).cloned()
}

/// The code of a package (`module.wasm`) checked as the start loads it: compiled and linked
/// against the kernel's interfaces ([`i3cm_wasm::CodeFit`]). Code that does not fit is refused
/// with `module.code_mismatch` (or `module.code_invalid`) before anything is written.
/// Compiling takes seconds: it runs on a blocking thread, not on the server's async workers. A
/// kernel that cannot set up its engine answers `internal` (a fault of the kernel, not of the
/// package).
async fn check_package_code(module: &str, part: &Catalog, files: &Files) -> Result<()> {
    let Some(wasm) = files.get("module.wasm") else {
        return Ok(());
    };
    // code of a module without operations is never loaded
    if part.modules.iter().all(|m| m.operations.is_empty()) {
        return Ok(());
    }
    let (module, wasm) = (module.to_string(), wasm.clone());
    tokio::task::spawn_blocking(move || {
        let fit = i3cm_wasm::CodeFit::new().map_err(|e| anyhow::anyhow!("{INTERNAL}: {}: {}", e.error_id, e.description))?;
        if let Err(e) = fit.check(&module, &wasm) {
            bail!("{}", code_refusal(&module, &e));
        }
        Ok(())
    })
    .await
    .map_err(|e| anyhow::anyhow!("{INTERNAL}: the check of the module code ended: {e}"))?
}

/// The prefix of an installation error that is a fault of the kernel (`internal: ...`).
pub const INTERNAL: &str = "internal";

/// `<error id>: <text>` of module code that does not fit, naming the import and the next step.
fn code_refusal(module: &str, e: &i3cm_core::BaseError) -> String {
    match e.params.get("import").and_then(|v| v.as_str()).filter(|i| !i.is_empty()) {
        Some(import) => format!(
            "{}: the code of the module {module} imports {import}, which this kernel ({KERNEL_VERSION}) does not offer as the code expects it; install a version of the module built for this kernel ({})",
            e.error_id, e.description
        ),
        None => {
            format!("{}: the code of the module {module} cannot be loaded by this kernel ({KERNEL_VERSION}): {}", e.error_id, e.description)
        }
    }
}

/// The first profile of a module part with a right that carries a condition or a minus sign,
/// which the kernel refuses since 0.12.
fn conditional_profile(part: &Catalog) -> Option<String> {
    part.modules
        .iter()
        .flat_map(|m| m.profiles.iter())
        .find(|r| r.rights.iter().any(|x| x.when.is_some() || x.sign == i3cm_core::catalog::Sign::Minus))
        .map(|r| r.name.clone())
}

/// Like [`load_model`], with a further check per module part ([`merged_catalog_checked`]); the
/// parts left out are in [`Model::not_loaded`], the checked code in [`Model::code`].
pub fn load_model_checked(base: &Path, dir: Option<&Path>, check: &PartCheck) -> Result<Model> {
    let merged = merged_catalog_checked(base, dir, check)?;
    let mut m = match merged.model {
        Some(m) => m,
        None => Model::new(merged.catalog).map_err(|e| anyhow::anyhow!("{}", catalog_failure(&e)))?,
    };
    crate::warn_reserved_ends(&m);
    m.not_loaded = merged.not_loaded;
    m.untrusted = merged.untrusted.into_iter().map(|(n, _)| n).collect();
    m.code = merged.code;
    Ok(m)
}

/// The package a module was installed from, kept on the modules volume beside it:
/// `.packages/<module>.tar.gz` and its signature `.packages/<module>.tar.gz.sig`.
pub fn kept_package(dir: &Path, module: &str) -> (PathBuf, PathBuf) {
    let p = dir.join(".packages").join(format!("{module}.tar.gz"));
    let s = PathBuf::from(format!("{}.sig", p.display()));
    (p, s)
}

/// Note shown while a missing package is fetched from the registry.
pub const FETCHING: &str = "no kept package; it is fetched from the registry (I3CM_REGISTRY) and the module loads after the next start";

/// The checksums of every package installed per module (`module_install` and its history
/// `module_install_history`: name → SHA-256s); empty when the database has none yet (a new
/// database without the tables). A database that cannot be read is an error: the start stops with
/// the cause instead of leaving every packaged module out with a misleading reason.
pub async fn installed_packages(db_url: &str) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let (client, conn) = tokio_postgres::connect(db_url, tokio_postgres::NoTls)
        .await
        .context("cannot connect to the database to read the installed packages")?;
    let task = tokio::spawn(conn);
    let r = client
        .query_one("SELECT to_regclass('module_install') IS NOT NULL, to_regclass('module_install_history') IS NOT NULL", &[])
        .await
        .context("cannot read the installed packages")?;
    let (latest, history): (bool, bool) = (r.get(0), r.get(1));
    let mut rows: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sql = vec![];
    if latest {
        sql.push("SELECT name, sha256 FROM module_install");
    }
    if history {
        sql.push("SELECT name, sha256 FROM module_install_history");
    }
    for q in sql {
        for r in client.query(q, &[]).await.context("cannot read the installed packages (module_install)")? {
            rows.entry(r.get::<_, String>(0)).or_default().insert(r.get::<_, String>(1));
        }
    }
    drop(client);
    let _ = task.await;
    Ok(rows)
}

/// Browser files of a module below `<dir>/ui` (`<module>.html`, `<module>/…`), by their path
/// below `ui`, with their checksums.
fn ui_hashes(dir: &Path, name: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let ui = dir.join("ui");
    if let Ok(b) = std::fs::read(ui.join(format!("{name}.html"))) {
        out.insert(format!("{name}.html"), hex_sha(&b));
    }
    fn walk(ui: &Path, rel: &str, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(ui.join(rel)) else { return };
        for e in entries.flatten() {
            let r = format!("{rel}/{}", e.file_name().to_string_lossy());
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                walk(ui, &r, out);
            } else if let Ok(b) = std::fs::read(e.path()) {
                out.insert(r, hex_sha(&b));
            }
        }
    }
    walk(&ui, name, &mut out);
    out
}

/// Whether the module in `dir` is the image's bundle byte for byte (catalog part and files).
pub fn from_bundle(dir: &Path, bundled: Option<&Path>, name: &str) -> bool {
    let Some(b) = bundled else { return false };
    let same_part = matches!((std::fs::read(dir.join(format!("{name}.json"))), std::fs::read(b.join(format!("{name}.json")))), (Ok(x), Ok(y)) if x == y);
    same_part && matches!((module_hash(dir, name), module_hash(b, name)), (Ok(Some(x)), Ok(Some(y))) if x == y)
}

/// The trust check of module parts at start, as for workers. A module whose part is byte for
/// byte the image's bundle (`bundled`), with the same files, is trusted through the image; any
/// other module needs its kept package, signed by a key trusted now, being the package recorded
/// at installation (`installed`: `module_install`), and holding exactly the module's catalog part
/// and code. Other instances leave other modules out (`module.untrusted`); instances that allow
/// unsigned packages load them marked untrusted. The checksums of the checked code and browser files are
/// returned ([`Verdict::Verified`]): code is compiled, and files are served, only while they are
/// still these.
pub fn trust_check<'a>(
    dir: &'a Path,
    bundled: Option<&'a Path>,
    trust: &'a Trust,
    installed: &'a BTreeMap<String, BTreeSet<String>>,
) -> impl Fn(&Path, &[u8], &Catalog) -> Verdict + 'a {
    move |_p: &Path, bytes: &[u8], part: &Catalog| {
        let Some(name) = part.modules.first().map(|m| m.name.clone()) else {
            return Verdict::Drop("module.bad_part".into(), "module part without module".into());
        };
        if let Some(b) = bundled
            && std::fs::read(b.join(format!("{name}.json"))).is_ok_and(|image| image == bytes)
            && let (Ok(Some(mine)), Ok(Some(image))) = (module_hash(dir, &name), module_hash(b, &name))
            && mine == image
        {
            let wasm = std::fs::read(b.join(format!("{name}.wasm"))).ok().map(|w| hex_sha(&w));
            return Verdict::Verified(ModuleCode { wasm, ui: ui_hashes(b, &name), package: None });
        }
        // a refusal names the switches that would admit the module unsigned
        let refuse = |why: String| {
            if trust.allow_unsigned {
                Verdict::LoadUntrusted(why)
            } else {
                Verdict::Drop("module.untrusted".into(), format!("{why}; {UNSIGNED_HINT}"))
            }
        };
        let missing = |why: String| if trust.allow_unsigned { Verdict::LoadUntrusted(why) } else { Verdict::Fetch(why) };
        let (pkg_path, sig_path) = kept_package(dir, &name);
        let Ok(pkg) = std::fs::read(&pkg_path) else {
            return missing(FETCHING.into());
        };
        let Ok(sig) = std::fs::read_to_string(&sig_path) else {
            return missing(format!(
                "the kept package of {name} has no signature; it is fetched from the registry (I3CM_REGISTRY) and the module loads after the next start ({UNSIGNED_HINT})"
            ));
        };
        if !signed_by(&pkg, &sig, &trust.keys_for(&name)) {
            return refuse(format!(
                "the kept package of {name} is not signed by a key the server trusts now for this name; install it again with a trusted signature"
            ));
        }
        // any package once installed on this instance counts (an earlier version kept on its own
        // modules volume, a rollback); one never installed does not; the signature was checked
        // above under the current trust
        if !installed.get(&name).is_some_and(|s| s.contains(&hex_sha(&pkg))) {
            return refuse(format!("the kept package of {name} is not one installed on this instance (module_install); install it again"));
        }
        // the files in use are the package's: catalog part and code (unpacked without a second
        // trust check: the signature was checked above, and a check without it would log the
        // package as unsigned)
        let files = match unpack(&pkg) {
            Ok(f) => f,
            Err(e) => return refuse(format!("the kept package of {name} cannot be read: {e}")),
        };
        let same_part =
            files.get("module.json").and_then(|b| serde_json::from_slice::<Catalog>(b).ok()).and_then(|c| serde_json::to_value(c).ok())
                == serde_json::to_value(part).ok();
        let wasm = std::fs::read(dir.join(format!("{name}.wasm"))).ok();
        if !same_part || files.get("module.wasm") != wasm.as_ref() {
            return refuse(format!("the files of {name} differ from its kept package; install it again"));
        }
        let ui = files.iter().filter_map(|(k, v)| k.strip_prefix("ui/").map(|r| (r.to_string(), hex_sha(v)))).collect();
        Verdict::Verified(ModuleCode { wasm: files.get("module.wasm").map(|w| hex_sha(w)), ui, package: Some(hex_sha(&pkg)) })
    }
}

/// The check of module code at the start: compiled through the instance's precompiled code
/// (its key read from `instance_secret` when the database has one, so the runtime takes the code
/// compiled here) and linked as [`i3cm_wasm::Runtime::new`] links it.
pub async fn code_fit(db_url: &str, dir: &Path) -> Result<i3cm_wasm::CodeFit> {
    let (client, conn) = tokio_postgres::connect(db_url, tokio_postgres::NoTls)
        .await
        .context("cannot connect to the database to read the key of precompiled module code")?;
    let task = tokio::spawn(conn);
    let has: bool = client
        .query_one("SELECT to_regclass('instance_secret') IS NOT NULL", &[])
        .await
        .context("cannot read the key of precompiled module code")?
        .get(0);
    let key: Option<Vec<u8>> = if has {
        client
            .query_opt("SELECT value FROM instance_secret WHERE name='wasm_cache'", &[])
            .await
            .context("cannot read the key of precompiled module code")?
            .map(|r| r.get(0))
    } else {
        None
    };
    drop(client);
    let _ = task.await;
    // a database the kernel never served has no key yet: the code compiled here is handed to
    // the runtime of this process instead
    i3cm_wasm::CodeFit::for_start(dir, key.and_then(|k| <[u8; 32]>::try_from(k).ok()))
        .map_err(|e| anyhow::anyhow!("{}: {}", e.error_id, e.description))
}

/// Like `check`, and the code of a part it lets load (`<dir>/<module>.wasm` of a module with
/// operations) must compile and link against the kernel's interfaces (`fit`): code that does
/// not fit leaves its module out (`module.code_mismatch` or `module.code_invalid`, with the
/// modules that require it) and the start goes on. A mandatory module left out this way is
/// named in `mandatory` (the caller stops the start). Code that is missing is reported by the
/// runtime as before.
pub fn fit_check<'a>(
    dir: &'a Path,
    check: impl Fn(&Path, &[u8], &Catalog) -> Verdict + 'a,
    fit: &'a i3cm_wasm::CodeFit,
    mandatory: &'a std::cell::RefCell<Vec<String>>,
) -> impl Fn(&Path, &[u8], &Catalog) -> Verdict + 'a {
    move |p: &Path, bytes: &[u8], part: &Catalog| {
        let verdict = check(p, bytes, part);
        if !matches!(verdict, Verdict::Load | Verdict::Verified(_) | Verdict::LoadUntrusted(_)) {
            return verdict;
        }
        // every module of the part with operations, as the runtime loads them
        for m in part.modules.iter().filter(|m| !m.operations.is_empty()) {
            let Ok(wasm) = std::fs::read(dir.join(format!("{}.wasm", m.name))) else {
                continue;
            };
            if let Err(e) = fit.check(&m.name, &wasm) {
                let why = code_refusal(&m.name, &e);
                if m.mandatory != i3cm_core::catalog::Mandatory::No {
                    mandatory.borrow_mut().push(format!("the mandatory module {} cannot be loaded: {why}", m.name));
                }
                let text = why.split_once(": ").map(|(_, t)| t).unwrap_or(&why);
                return Verdict::Drop(
                    e.error_id.clone(),
                    format!(
                        "{text}; the kernel starts without it, its operations, hooks and pages stay off; install a fitting version, then restart"
                    ),
                );
            }
        }
        verdict
    }
}

/// Fetch the packages of modules left out for want of a kept package (installed before packages
/// were kept): from the registry, matching name, version and checksum of `module_install`, the
/// signature checked against `trust`. Runs after the start, at most `per` per package and `total`
/// in all; a module fetched loads after the next start. Returns one line per module.
pub async fn fetch_missing_packages(
    db_url: &str,
    dir: &Path,
    registry_src: Option<&str>,
    trust: &Trust,
    missing: &[String],
    per: std::time::Duration,
    total: std::time::Duration,
) -> Vec<String> {
    let mut out = vec![];
    if missing.is_empty() {
        return out;
    }
    let Some(src) = registry_src.filter(|s| !s.trim().is_empty()) else {
        return missing.iter().map(|m| format!("{m}: no registry (I3CM_REGISTRY) to fetch its package from; install it again")).collect();
    };
    let work = async {
        let mut lines = vec![];
        let rows: Vec<(String, String, String)> = match tokio_postgres::connect(db_url, tokio_postgres::NoTls).await {
            Ok((client, conn)) => {
                tokio::spawn(conn);
                client
                    .query("SELECT name, version, sha256 FROM module_install", &[])
                    .await
                    .map(|r| r.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
                    .unwrap_or_default()
            }
            Err(e) => return missing.iter().map(|m| format!("{m}: cannot read module_install: {e}")).collect(),
        };
        let entries = match tokio::time::timeout(per, registry(src)).await {
            Ok(Ok(e)) => e,
            Ok(Err(e)) => return missing.iter().map(|m| format!("{m}: registry not readable: {e:#}")).collect(),
            Err(_) => return missing.iter().map(|m| format!("{m}: registry did not answer")).collect(),
        };
        for m in missing {
            let Some((_, version, sha)) = rows.iter().find(|r| &r.0 == m) else {
                lines.push(format!("{m}: not installed through the installer (no module_install entry); install it again"));
                continue;
            };
            let Some(e) = entries.iter().find(|e| &e.name == m && &e.version == version && &e.sha256 == sha) else {
                lines.push(format!("{m}: the registry has no package {m}@{version} with the installed checksum; install it again"));
                continue;
            };
            if e.signature.trim().is_empty() {
                lines.push(format!("{m}: the registry entry of {m}@{version} names no signature; ask its publisher to add one"));
                continue;
            }
            let got = tokio::time::timeout(per, async {
                Ok::<_, anyhow::Error>((fetch_from(&e.package, src).await?, fetch_from(&e.signature, src).await?))
            })
            .await;
            let (pkg, sig) = match got {
                Ok(Ok(x)) => x,
                Ok(Err(err)) => {
                    lines.push(format!("{m}: fetching failed: {err:#}"));
                    continue;
                }
                Err(_) => {
                    lines.push(format!("{m}: fetching took longer than {}s", per.as_secs()));
                    continue;
                }
            };
            if &hex_sha(&pkg) != sha || !signed_by(&pkg, &String::from_utf8_lossy(&sig), &trust.keys_for(m)) {
                lines.push(format!(
                    "{m}: the fetched package does not match the installed checksum or has no trusted signature; install it again"
                ));
                continue;
            }
            let (pp, sp) = kept_package(dir, m);
            let kept = keep_package(&pp, &sp, &pkg, &sig);
            match kept {
                Ok(()) => lines.push(format!("{m}: package fetched; restart needed to load it")),
                Err(err) => lines.push(format!("{m}: cannot keep the package: {err}")),
            }
        }
        lines
    };
    match tokio::time::timeout(total, work).await {
        Ok(l) => out.extend(l),
        Err(_) => out.extend(
            missing.iter().map(|m| format!("{m}: fetching packages took longer than {}s; install it again or restart", total.as_secs())),
        ),
    }
    out
}

/// Whether `sig_hex` is a signature of the package by one of the keys.
fn signed_by(pkg: &[u8], sig_hex: &str, keys: &[String]) -> bool {
    let digest = Sha256::digest(pkg);
    let Some(sig) = hex::decode(sig_hex.trim()).ok().and_then(|b| Signature::from_slice(&b).ok()) else { return false };
    keys.iter().any(|k| {
        hex::decode(k.trim())
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
            .and_then(|b| VerifyingKey::from_bytes(&b).ok())
            .is_some_and(|vk| vk.verify(&digest, &sig).is_ok())
    })
}

/// Verify a package against the trusted public keys (hex ed25519) and unpack it in memory.
pub fn verify(pkg: &[u8], sig_hex: &str, keys: &[String]) -> Result<BTreeMap<String, Vec<u8>>> {
    Ok(verify_with(pkg, Some(sig_hex), &Trust::keys(keys))?.0)
}

/// Bytes a package may unpack to.
pub const MAX_UNPACKED_BYTES: u64 = 512 << 20;

/// Files of a package by name.
pub type Files = BTreeMap<String, Vec<u8>>;

/// Verify a package against the instance's trust and unpack it; the second value lists
/// warnings (a package without a trusted signature accepted where unsigned packages are allowed).
/// The checksums in SHA256SUMS are always checked.
pub fn verify_with(pkg: &[u8], sig_hex: Option<&str>, trust: &Trust) -> Result<(Files, Vec<String>)> {
    let mut warnings = vec![];
    // against every key first: nothing without a trusted signature is unpacked; whether a key
    // bound to a prefix holds for this package's name is checked once the name is read
    let key = signing_key(pkg, sig_hex, &trust.all_keys());
    let untrusted = |why: &str, warnings: &mut Vec<String>| -> Result<()> {
        if !trust.allow_unsigned {
            return Err(Refused { id: "package.untrusted", text: format!("{why}; {UNSIGNED_HINT}") }.into());
        }
        tracing::warn!("{why}: accepted because the instance allows unsigned packages (I3CM_ALLOW_UNSIGNED_PACKAGES)");
        warnings.push(format!("{why}: accepted because the instance allows unsigned packages (I3CM_ALLOW_UNSIGNED_PACKAGES)"));
        Ok(())
    };
    if key.is_none() {
        untrusted(
            if sig_hex.is_none() { "package has no signature" } else { "package signature does not match any trusted key" },
            &mut warnings,
        )?;
    }
    let files = unpack(pkg)?;
    if let Some(k) = &key
        && !trust.keys.contains(k)
    {
        let name = package_name(&files).unwrap_or_default();
        if !trust.keys_for(&name).contains(k) {
            let prefixes: Vec<&str> = trust.bound.iter().filter(|(b, _)| b == k).map(|(_, p)| p.as_str()).collect();
            untrusted(
                &format!("package {name:?} is signed by a key trusted only for names beginning with {}", prefixes.join(" or ")),
                &mut warnings,
            )?;
        }
    }
    Ok((files, warnings))
}

/// Unpack a package without looking at its signature: regular files only, within
/// [`MAX_UNPACKED_BYTES`], every file listed in SHA256SUMS with its checksum.
fn unpack(pkg: &[u8]) -> Result<Files> {
    let mut files = BTreeMap::new();
    // unpacked, a package may not grow beyond this (a small archive can unpack to anything)
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(pkg).take(MAX_UNPACKED_BYTES + 1));
    let mut unpacked: u64 = 0;
    for e in ar.entries()? {
        let mut e = e?;
        let name = e.path()?.to_string_lossy().to_string();
        if name.contains("..") || name.starts_with('/') {
            bail!("unsafe path in package: {name}");
        }
        // regular files only: a link would point anywhere once unpacked
        match e.header().entry_type() {
            tar::EntryType::Regular => {}
            tar::EntryType::Directory => continue,
            other => bail!("package entry {name} is not a regular file ({other:?})"),
        }
        let mut b = vec![];
        e.read_to_end(&mut b)?;
        unpacked += b.len() as u64;
        if unpacked > MAX_UNPACKED_BYTES {
            bail!("package unpacks to more than {} MiB", MAX_UNPACKED_BYTES >> 20);
        }
        files.insert(name, b);
    }
    let sums = String::from_utf8(files.get("SHA256SUMS").context("package without SHA256SUMS")?.clone())?;
    let mut listed = 0;
    for line in sums.lines().filter(|l| !l.trim().is_empty()) {
        let (sum, name) = line.split_once("  ").context("bad SHA256SUMS line")?;
        let data = files.get(name).with_context(|| format!("{name} listed but missing"))?;
        if hex_sha(data) != sum {
            bail!("checksum mismatch for {name}");
        }
        listed += 1;
    }
    if listed + 1 != files.len() {
        bail!("package contains files not listed in SHA256SUMS");
    }
    Ok(files)
}

/// The name of a module package (`module.json`) or worker package (`worker.json`); none for a
/// package that holds both (no key bound to a prefix holds for it).
fn package_name(files: &Files) -> Option<String> {
    if files.contains_key("module.json") && files.contains_key("worker.json") {
        return None;
    }
    if let Some(b) = files.get("module.json") {
        return serde_json::from_slice::<Catalog>(b).ok().and_then(|c| c.modules.first().map(|m| m.name.clone()));
    }
    let b = files.get("worker.json")?;
    serde_json::from_slice::<serde_json::Value>(b).ok().and_then(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
}

/// The trusted key that signed the package, if any.
fn signing_key(pkg: &[u8], sig_hex: Option<&str>, keys: &[String]) -> Option<String> {
    let s = sig_hex?;
    keys.iter().find(|k| signed_by(pkg, s, std::slice::from_ref(k))).cloned()
}

/// What installing a worker did.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledWorker {
    pub worker: String,
    pub version: String,
    pub sha256: String,
    pub signed: bool,
    /// The package came with a signature that was kept (also one of an untrusted key on a
    /// instance that allows unsigned packages: drones verify it against their own keys).
    pub signature_kept: bool,
    pub tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The same package was installed already: nothing was done.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
}

/// Install a worker package (signature in `<file>.sig`) into `<modules dir>/workers/<name>/`:
/// verify signature and checksums, check manifest and component, then swap the directory in
/// whole. In force after the next start.
pub fn install_worker(modules_dir: &Path, pkg_path: &Path, trust: &Trust) -> Result<InstalledWorker> {
    use i3cm_wasm::worker::{InstallRecord, MAX_PACKAGE_BYTES, Manifest, check_component};
    let meta = std::fs::metadata(pkg_path).with_context(|| format!("cannot read {}", pkg_path.display()))?;
    if meta.len() as usize > MAX_PACKAGE_BYTES {
        bail!("worker package is larger than {} MiB", MAX_PACKAGE_BYTES >> 20);
    }
    let pkg = std::fs::read(pkg_path)?;
    let sig_path = PathBuf::from(format!("{}.sig", pkg_path.display()));
    let sig = std::fs::read_to_string(&sig_path).ok();
    let (files, warnings) = verify_with(&pkg, sig.as_deref(), trust)?;
    if files.contains_key("module.json") {
        return Err(Refused {
            id: "package.ambiguous",
            text: "the package holds both module.json and worker.json; a worker package holds worker.json only".into(),
        }
        .into());
    }
    let manifest = Manifest::parse(files.get("worker.json").context("package without worker.json")?)
        .map_err(|e| anyhow::anyhow!("{}: {}", e.error_id, e.description))?;
    let key = signing_key(&pkg, sig.as_deref(), &trust.keys_for(&manifest.name));
    if key.is_none() && !trust.allow_unsigned {
        return Err(Refused {
            id: "package.untrusted",
            text: format!("worker {:?} is not signed by a key trusted for its name; {UNSIGNED_HINT}", manifest.name),
        }
        .into());
    }
    let wasm = files.get("worker.wasm").context("package without worker.wasm")?;
    check_component(wasm)
        .map_err(|e| anyhow::anyhow!("{}: {} {}", e.error_id, e.description, serde_json::Value::Object(e.params.clone())))?;
    let root = modules_dir.join("workers");
    // the same package installed already (package, signature and unpacked files alike): nothing to do
    let installed = root.join(&manifest.name);
    let same = |name: &str, want: Option<&[u8]>| std::fs::read(installed.join(name)).ok().as_deref() == want;
    let sig_now = sig.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if same("package.tar.gz", Some(&pkg))
        && same("package.tar.gz.sig", sig_now.map(str::as_bytes))
        && same("worker.json", files.get("worker.json").map(Vec::as_slice))
        && same("worker.wasm", Some(wasm))
        && std::fs::read(installed.join("installed.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<InstallRecord>(&b).ok())
            .is_some_and(|r| r.sha256 == hex_sha(&pkg))
    {
        return Ok(InstalledWorker {
            worker: manifest.name,
            version: manifest.version,
            sha256: hex_sha(&pkg),
            signed: key.is_some(),
            signature_kept: sig_now.is_some(),
            tools: manifest.tools,
            warnings,
            unchanged: true,
        });
    }
    std::fs::create_dir_all(&root)?;
    let tmp = root.join(format!(".{}.install-{}", manifest.name, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    // a signature is kept as it came, trusted or not: `signed` says whether a trusted key made it
    let sig = sig.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let record = InstallRecord {
        signed: key.is_some(),
        key,
        sig_sha256: sig.as_ref().map(|s| hex_sha(s.as_bytes())),
        sha256: hex_sha(&pkg),
        wasm_sha256: hex_sha(wasm),
        manifest_sha256: hex_sha(files.get("worker.json").expect("checked")),
        installed_at: chrono::Utc::now().to_rfc3339(),
    };
    std::fs::write(tmp.join("worker.json"), files.get("worker.json").expect("checked"))?;
    std::fs::write(tmp.join("worker.wasm"), wasm)?;
    std::fs::write(tmp.join("installed.json"), serde_json::to_vec_pretty(&record)?)?;
    std::fs::write(tmp.join("package.tar.gz"), &pkg)?;
    if let Some(s) = &sig {
        std::fs::write(tmp.join("package.tar.gz.sig"), s)?;
    }
    // swap in whole: the old version moves aside and goes, the new one takes its place
    let dest = root.join(&manifest.name);
    let old = root.join(format!(".{}.old-{}", manifest.name, std::process::id()));
    let had = dest.exists();
    if had {
        std::fs::rename(&dest, &old)?;
    }
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        // the old version comes back
        if had {
            let _ = std::fs::rename(&old, &dest);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e.into());
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(InstalledWorker {
        worker: manifest.name,
        version: manifest.version,
        sha256: record.sha256,
        signed: record.signed,
        signature_kept: sig.is_some(),
        tools: manifest.tools,
        warnings,
        unchanged: false,
    })
}

/// Install a worker as the command line does: checked with `trust` (the server's keys plus keys
/// given with `--trusted`), but the server checks the signature again at every start with its own
/// keys (`server`). A package signed only by a key given on the command line would not load on a
/// production instance, so it is refused there; on an instance that allows unsigned packages it
/// installs with a warning and loads marked untrusted.
pub fn install_worker_for(modules_dir: &Path, pkg_path: &Path, trust: &Trust, server: &Trust) -> Result<InstalledWorker> {
    let pkg = std::fs::read(pkg_path).with_context(|| format!("cannot read {}", pkg_path.display()))?;
    let sig = std::fs::read_to_string(format!("{}.sig", pkg_path.display())).ok();
    let only_cli =
        signing_key(&pkg, sig.as_deref(), &trust.all_keys()).is_some() && signing_key(&pkg, sig.as_deref(), &server.all_keys()).is_none();
    let why = "the package is signed by a key given only with --trusted; the server checks workers at every start against its own trusted keys (built-in, I3CM_TRUSTED_KEYS, I3CM_TRUSTED_KEYS_FILE)";
    if only_cli && !server.allow_unsigned {
        bail!("{why} and would not load it on this instance; add the key there and install again ({UNSIGNED_HINT})");
    }
    let mut r = install_worker(modules_dir, pkg_path, trust)?;
    if only_cli {
        r.warnings.push(format!("{why}: it loads marked untrusted until the key is added there"));
    }
    Ok(r)
}

/// Install a package (signature in `<file>.sig`) with exactly these keys.
pub async fn install(db_url: &str, base: &Path, dir: &Path, pkg_path: &Path, keys: &[String]) -> Result<Installed> {
    install_with(db_url, base, dir, pkg_path, &Trust::keys(keys)).await
}

/// Install a package: verify, check the merged catalog, create tables (one transaction), place files.
/// A schema statement that does not get its table lock in time (a running server holds it) ends
/// the transaction; the whole install is tried again after a pause without locks, at most
/// `ATTEMPTS` times in all, then it fails with `database.schema_busy` and installs nothing.
pub async fn install_with(db_url: &str, base: &Path, dir: &Path, pkg_path: &Path, trust: &Trust) -> Result<Installed> {
    Box::pin(install_path(db_url, base, dir, pkg_path, trust, None)).await
}

/// [`install_with`], the package's version checked against the file name or, for a package
/// fetched from the registry, against the registry entry (`entry`: its name and version).
async fn install_path(
    db_url: &str,
    base: &Path,
    dir: &Path,
    pkg_path: &Path,
    trust: &Trust,
    entry: Option<(&str, &str)>,
) -> Result<Installed> {
    use i3cm_store::schema_ensure::{ATTEMPTS, is_retryable};
    let mut attempt = 1;
    loop {
        match Box::pin(install_once(db_url, base, dir, pkg_path, trust, entry)).await {
            Err(e) if attempt < ATTEMPTS && e.downcast_ref::<i3cm_core::BaseError>().is_some_and(is_retryable) => {
                tracing::warn!(attempt, of = ATTEMPTS, error = %e, "the install waited too long for a table lock; trying again");
                tokio::time::sleep(std::time::Duration::from_secs(u64::from(attempt))).await;
                attempt += 1;
            }
            r => return r,
        }
    }
}

/// The checks of a module package that need neither the database nor the other modules, made
/// by an installation before anything is written and by [`check_modules`]: its part
/// (`module.json`) holds exactly one module, never base; its drone forms fit; it needs no later
/// kernel; its browser files lie only in the module's own places. Returns the module's name and
/// part.
pub fn package_part(files: &Files) -> Result<(String, Catalog)> {
    let part: Catalog = serde_json::from_slice(files.get("module.json").context("package without module.json")?)?;
    let module = part.modules.first().context("module.json without module")?.name.clone();
    // guardian profiles come only from base: refused before anything is written
    if module == "base" || part.modules.len() != 1 {
        bail!("module.bad_part: a package holds exactly one module, and never the module base (it comes only with the kernel)");
    }
    // the drone forms the package brings, checked before anything is written
    check_package_drones(&part, files)?;
    // a package for a later kernel is refused before anything is written
    if let Some((min, why)) = kernel_refused(&part) {
        if why == KERNEL_TOO_OLD {
            bail!(
                "{KERNEL_TOO_OLD}: the module {module} needs kernel {min} or later, this kernel is {KERNEL_VERSION}; upgrade the kernel first"
            );
        }
        bail!(
            "module.bad_part: the module {module} names its smallest kernel version as {min:?}, not as MAJOR.MINOR.PATCH (optionally with a pre-release such as -alpha.2)"
        );
    }
    // a package needing a feature this kernel does not offer is refused before anything is written
    if let Some(feature) = feature_missing(&part) {
        bail!(
            "{KERNEL_FEATURE_MISSING}: the module {module} needs the kernel feature {feature}, which this kernel ({KERNEL_VERSION}) does not list in GET /v1/version; upgrade the kernel first"
        );
    }
    // browser code only in the module's own places: a package must not replace another module's
    // template or code (served publicly under /v1/ui/modules/)
    for name in files.keys().filter(|n| n.starts_with("ui/")) {
        let own = *name == format!("ui/{module}.html") || name.starts_with(&format!("ui/{module}/"));
        if !own || name.split('/').any(|c| c.is_empty() || c == "." || c == ".." || c.starts_with('.')) {
            bail!("ui file {name} is outside the module's own places (ui/{module}.html, ui/{module}/...)");
        }
    }
    Ok((module, part))
}

async fn install_once(
    db_url: &str,
    base: &Path,
    dir: &Path,
    pkg_path: &Path,
    trust: &Trust,
    entry: Option<(&str, &str)>,
) -> Result<Installed> {
    let pkg = std::fs::read(pkg_path).with_context(|| format!("cannot read {}", pkg_path.display()))?;
    let sig_path = PathBuf::from(format!("{}.sig", pkg_path.display()));
    let sig = match std::fs::read_to_string(&sig_path) {
        Ok(s) => Some(s),
        Err(_) if trust.allow_unsigned => None,
        Err(e) => return Err(anyhow::anyhow!("signature {} missing: {e}; {UNSIGNED_HINT}", sig_path.display())),
    };
    let file_name = pkg_path.file_name().and_then(|f| f.to_str()).unwrap_or_default();
    let origin = match entry {
        Some((name, version)) => Origin::Registry { name, version },
        None => Origin::File(file_name),
    };
    Ok(Box::pin(install_bytes(db_url, base, dir, &pkg, sig, origin, trust, false)).await?.0)
}

/// What a dry run of an installation found: what the installation would do (`files` it would
/// place, `tables` its statements) and the catalog the next start would load with it.
pub struct DryInstall {
    pub installed: Installed,
    pub model: Model,
}

/// A dry run of [`install_with`] for a package given as bytes (`file_name` as the package file
/// would be named, see [`package_version`]): every check of the installation, the tables created
/// in a transaction that is rolled back; no file is written but the lock of the modules
/// directory. Retried as the installation is when a table lock is not had in time.
pub async fn dry_install_with(
    db_url: &str,
    base: &Path,
    dir: &Path,
    pkg: &[u8],
    sig: Option<String>,
    file_name: &str,
    trust: &Trust,
) -> Result<DryInstall> {
    Box::pin(dry_install_from(db_url, base, dir, pkg, sig, Origin::File(file_name), trust)).await
}

/// [`dry_install_with`] for a package named by `origin`.
async fn dry_install_from(
    db_url: &str,
    base: &Path,
    dir: &Path,
    pkg: &[u8],
    sig: Option<String>,
    origin: Origin<'_>,
    trust: &Trust,
) -> Result<DryInstall> {
    use i3cm_store::schema_ensure::{ATTEMPTS, is_retryable};
    let mut attempt = 1;
    loop {
        match Box::pin(install_bytes(db_url, base, dir, pkg, sig.clone(), origin, trust, true)).await {
            Err(e) if attempt < ATTEMPTS && e.downcast_ref::<i3cm_core::BaseError>().is_some_and(is_retryable) => {
                tokio::time::sleep(std::time::Duration::from_secs(u64::from(attempt))).await;
                attempt += 1;
            }
            Ok((installed, model)) => return Ok(DryInstall { installed, model: model.context("dry run without its catalog")? }),
            Err(e) => return Err(e),
        }
    }
}

/// The files an installation of `module` places, as paths relative to the modules directory.
fn placed_names(module: &str, files: &Files, signed: bool) -> Vec<String> {
    let mut out = vec![format!("{module}.json"), format!(".packages/{module}.tar.gz")];
    if signed {
        out.push(format!(".packages/{module}.tar.gz.sig"));
    }
    if files.contains_key("module.wasm") {
        out.push(format!("{module}.wasm"));
    }
    out.extend(files.keys().filter(|n| n.starts_with("ui/")).cloned());
    out.extend(files.keys().filter_map(|n| n.strip_prefix("src/")).map(|r| format!("src/{module}/i3cm/{r}")));
    out
}

/// Whether the chain of supertypes `new` is `old` with `base:Folder` and its supertype
/// `base:Structure` added on top: the one change of supertypes allowed for a type with objects.
fn folder_added(old: &[String], new: &[String]) -> bool {
    use i3cm_core::catalog::{FOLDER, STRUCTURE};
    new.len() == old.len() + 2
        && new[..old.len()] == *old
        && new[old.len()..] == [FOLDER.to_string(), STRUCTURE.to_string()]
        && !old.iter().any(|t| t == FOLDER || t == STRUCTURE)
}

/// The version of the package of `module` with the part `part`, named `file_name`: the version
/// its part (`module.json`) declares. A part that declares none is refused (`install.no_version`);
/// a file named `<module>-<version>.tar.gz` (the version starting with a digit and holding a dot)
/// for another version than the part's is refused (`install.version_mismatch`). A file named
/// otherwise (`build.tar.gz`, `<module>-latest.tar.gz`) names no version.
pub fn package_version(module: &str, part: &Catalog, file_name: &str) -> Result<String> {
    let declared = part.modules.iter().find(|m| m.name == module).and_then(|m| m.version.as_deref()).map(str::trim).unwrap_or_default();
    if declared.is_empty() {
        bail!(
            "{NO_VERSION}: the package of the module {module} declares no version in its module.json (module.version); pack it again with a version"
        );
    }
    let named = file_name
        .strip_prefix(&format!("{module}-"))
        .and_then(|f| f.strip_suffix(".tar.gz"))
        .filter(|n| n.starts_with(|c: char| c.is_ascii_digit()) && n.contains('.'));
    if let Some(named) = named.filter(|n| *n != declared) {
        bail!(
            "{VERSION_MISMATCH}: the package file {file_name} names the version {named}, its module.json declares {declared}; rename the file to {module}-{declared}.tar.gz or pack it again"
        );
    }
    Ok(declared.to_string())
}

/// The error id of a package whose part declares no version.
pub const NO_VERSION: &str = "install.no_version";
/// The error id of a package file or registry entry that names another version than its part.
pub const VERSION_MISMATCH: &str = "install.version_mismatch";
/// The error id of a registry entry whose package holds another module than the entry names.
pub const NAME_MISMATCH: &str = "install.name_mismatch";

/// Where the name of a package to install comes from: its file, or the registry entry it was
/// fetched by (name and version).
#[derive(Clone, Copy)]
enum Origin<'a> {
    File(&'a str),
    Registry { name: &'a str, version: &'a str },
}

/// The version of a package as [`package_version`] takes it; for a package fetched from the
/// registry, the entry's name and version must be the module's and the version its part declares.
fn origin_version(module: &str, part: &Catalog, origin: Origin<'_>) -> Result<String> {
    match origin {
        Origin::File(file_name) => package_version(module, part, file_name),
        Origin::Registry { name, version } => {
            if name != module {
                bail!(
                    "{NAME_MISMATCH}: the registry entry {name}@{version} holds a package of the module {module}; the entry must name the module its package holds (ask the registry's publisher to correct it)"
                );
            }
            let declared = package_version(module, part, "")?;
            if declared != version.trim() {
                bail!(
                    "{VERSION_MISMATCH}: the registry entry {name}@{version} names the version {version}, the package's module.json declares {declared}; the entry must name the version of its package (ask the registry's publisher to correct it)"
                );
            }
            Ok(declared)
        }
    }
}

/// Install a package given as bytes; with `dry` check everything and keep nothing, and give
/// back the catalog with the package as well.
#[allow(clippy::too_many_arguments)]
async fn install_bytes(
    db_url: &str,
    base: &Path,
    dir: &Path,
    pkg: &[u8],
    sig: Option<String>,
    origin: Origin<'_>,
    trust: &Trust,
    dry: bool,
) -> Result<(Installed, Option<Model>)> {
    let pkg = pkg.to_vec();
    let (files, warnings) = verify_with(&pkg, sig.as_deref(), trust)?;
    let (module, part) = package_part(&files)?;
    // code that the kernel could not load at its next start is refused before anything is written
    check_package_code(&module, &part, &files).await?;
    // the modules directory is written by one install or bundle copy at a time
    let _lock = lock_modules_dir(dir)?;
    let mut cat = merged_catalog(base, Some(dir))?;
    if let Some((_, how)) = i3cm_core::catalog::guardian_reached_with(&part, &[&cat]) {
        bail!("profile.guardian_not_allowed: the module {module}: {how}; only the module base brings guardian profiles");
    }
    // the version is the one the package's part declares; a file name that names another is refused
    let version = origin_version(&module, &part, origin)?;
    // the catalog as it was installed before, to take over a database an earlier version set up
    let before = Model::new(cat.clone()).ok();
    add_part(&mut cat, part.clone());
    let model = Model::new(cat)
        .map_err(|e| anyhow::anyhow!("catalog check failed: {}: {} {}", e.error_id, e.description, serde_json::Value::Object(e.params)))?;
    // tables of the new catalog in one transaction (PostgreSQL DDL is transactional)
    let (mut client, conn) = tokio_postgres::connect(db_url, tokio_postgres::NoTls).await?;
    tokio::spawn(conn);
    let tx = client.transaction().await?;
    // only statements not applied before run (see `i3cm_store::schema_ensure`): on a current
    // schema the install runs no DDL, so it neither waits for nor deadlocks with a running server.
    // When some are due, the advisory lock of migrations is taken before this transaction reads
    // any other table.
    use i3cm_store::schema_ensure::{self as ensure, Mode};
    let be = anyhow::Error::new;
    let system = i3cm_store::schema::statements(i3cm_store::schema::SYSTEM);
    let ddl = i3cm_store::schema::catalog_ddl(&model);
    let all: Vec<String> = system.iter().chain(&ddl).cloned().collect();
    if ensure::due(&tx, &all).await.map_err(be)? {
        ensure::lock_xact(&tx).await.map_err(be)?;
        // a database set up by an earlier version for the catalog installed so far is taken over
        // as it is: then only the new module's statements run
        if let Some(before) = &before {
            let old_ddl = i3cm_store::schema::catalog_ddl(before);
            let old: Vec<String> = system.iter().chain(&old_ddl).cloned().collect();
            if ensure::due(&tx, &old).await.map_err(be)? {
                ensure::adopt(&tx, &ensure::whole_hash(i3cm_store::schema::SYSTEM, &old_ddl), &old).await.map_err(be)?;
            }
        }
    }
    Box::pin(ensure::ensure(&tx, &system, Mode::Transaction)).await.map_err(be)?;
    let sha = hex_sha(&pkg);
    // the same package installed already under the same version, with every file in place:
    // nothing to do (an entry recorded under another version, such as the 0.0.0 earlier kernels
    // wrote for a package named otherwise, is written again)
    if same_install(&tx, dir, &module, &version, &sha, &part, &files, sig.as_deref()).await? {
        return Ok((Installed { module, sha256: sha, tables: 0, files: vec![], warnings, unchanged: true }, dry.then_some(model)));
    }
    // an existing column of another type (an attribute dropped by an earlier version and now
    // declared again differently) is refused: the new type would silently get the old column
    for (table, column, sql) in i3cm_store::schema::expected_columns(&model) {
        let row = tx
            .query_opt(
                "SELECT format_type(a.atttypid, a.atttypmod) FROM pg_attribute a WHERE a.attrelid = to_regclass($1) AND a.attname = $2 AND a.attnum > 0 AND NOT a.attisdropped AND a.atttypid <> $3::text::regtype",
                &[&table, &column, &sql],
            )
            .await?;
        if let Some(r) = row {
            let have: String = r.get(0);
            bail!(
                "attribute.type_changed: the attribute {column} ({table}) is stored as {have} from an earlier version, the package declares {sql}; give the attribute a new name"
            );
        }
    }
    // a type whose chain of supertypes changes (an `extends` added, removed or pointing
    // elsewhere, here or further up) while objects carry it is refused: they have no row in a
    // new supertype's table (writes would fail with `type.not_attached`), and one dropped would
    // leave rows nothing reads. Every current type row counts, also of a detached type or a
    // deleted object: both can come back and would then miss the row as well
    if let Some(before) = &before {
        let chain = |m: &Model, t: &str| m.ancestors(t).iter().skip(1).map(|d| d.name.clone()).collect::<Vec<_>>();
        let changed: Vec<(String, Vec<String>, Vec<String>)> = model
            .catalog
            .types
            .iter()
            .filter(|t| before.type_def(&t.name).is_some())
            .map(|t| (t.name.clone(), chain(before, &t.name), chain(&model, &t.name)))
            .filter(|(_, old, new)| old != new)
            .collect();
        for (t, old, new) in changed {
            // the one change allowed: `base:Folder` (with `base:Structure`) added on top of the
            // chain; the module sync attaches both parts to the existing objects and moves their
            // items and name (`itemsFrom`, `nameFrom`). Never to objects that are rooms
            if folder_added(&old, &new) {
                let rooms: Vec<String> = model
                    .catalog
                    .types
                    .iter()
                    .filter(|d| d.name == i3cm_core::catalog::ROOM || model.is_a(&d.name, i3cm_core::catalog::ROOM))
                    .map(|d| d.name.clone())
                    .collect();
                let n: i64 = tx
                    .query_one(
                        "SELECT count(DISTINCT (o.tenant_id, o.object_id)) FROM object_type o WHERE o.type_name=$1 AND o.valid_to IS NULL \
                         AND EXISTS (SELECT 1 FROM object_type r WHERE r.tenant_id=o.tenant_id AND r.object_id=o.object_id AND r.type_name = ANY($2) AND r.valid_to IS NULL)",
                        &[&t, &rooms],
                    )
                    .await?
                    .get(0);
                if n > 0 {
                    bail!(
                        "folder.attach_room: the type {t} becomes a folder type ({} gets base:Folder), but {n} of its objects are rooms; a room becomes a folder only when it is created as one",
                        old.last().unwrap_or(&t)
                    );
                }
                continue;
            }
            let n: i64 = tx
                .query_one("SELECT count(DISTINCT (tenant_id, object_id)) FROM object_type WHERE type_name=$1 AND valid_to IS NULL", &[&t])
                .await?
                .get(0);
            if n > 0 {
                let show = |c: &[String]| if c.is_empty() { "none".to_string() } else { c.join(" < ") };
                bail!(
                    "install.supertype_changed: the type {t} has {n} object(s); its supertypes were {}, the package makes them {}; keep the supertypes of a type with objects, or declare a new type (a facet with @requires attaches to the existing objects)",
                    show(&old),
                    show(&new)
                );
            }
        }
    }
    Box::pin(ensure::ensure(&tx, &ddl, Mode::Transaction)).await.map_err(be)?;
    if dry {
        // everything is checked: the transaction is rolled back, no file is placed
        tx.rollback().await?;
        let files = placed_names(&module, &files, sig.is_some());
        return Ok((Installed { module, sha256: sha, tables: ddl.len(), files, warnings, unchanged: false }, Some(model)));
    }
    tx.execute(
        "INSERT INTO module_install (name, version, sha256, catalog) VALUES ($1,$2,$3,$4) ON CONFLICT (name) DO UPDATE SET version=EXCLUDED.version, sha256=EXCLUDED.sha256, catalog=EXCLUDED.catalog, installed_at=now()",
        &[&module, &version, &sha, &serde_json::to_value(&part)?],
    )
    .await?;
    tx.execute(
        "INSERT INTO module_install_history (name, version, sha256) VALUES ($1,$2,$3) ON CONFLICT (name, sha256) DO UPDATE SET version=EXCLUDED.version, installed_at=now()",
        &[&module, &version, &sha],
    )
    .await?;
    // files: all written to temporary names before the commit, renamed after it; a failure before
    // the commit leaves neither database nor files changed
    std::fs::create_dir_all(dir.join("ui"))?;
    let mut staged: Vec<(PathBuf, PathBuf, String)> = vec![];
    let mut stage = |name: String, data: &[u8]| -> Result<()> {
        let tmp = dir.join(format!(".{}.tmp", name.replace('/', "_")));
        if let Some(parent) = dir.join(&name).parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&tmp, data)?;
        staged.push((tmp, dir.join(&name), name));
        Ok(())
    };
    let staged_ok = (|| -> Result<()> {
        stage(format!("{module}.json"), &serde_json::to_vec_pretty(&part)?)?;
        // the package and its signature stay beside the module: checked again at every start
        stage(format!(".packages/{module}.tar.gz"), &pkg)?;
        if let Some(sig) = &sig {
            stage(format!(".packages/{module}.tar.gz.sig"), sig.as_bytes())?;
        }
        if let Some(w) = files.get("module.wasm") {
            stage(format!("{module}.wasm"), w)?;
        }
        for (name, data) in files.iter().filter(|(n, _)| n.starts_with("ui/")) {
            stage(name.clone(), data)?;
        }
        // sources (for checks of dependent modules): <dir>/src/<module>/i3cm/...
        for (name, data) in files.iter().filter(|(n, _)| n.starts_with("src/")) {
            stage(format!("src/{module}/i3cm/{}", &name[4..]), data)?;
        }
        Ok(())
    })();
    if let Err(e) = staged_ok {
        for (tmp, _, _) in &staged {
            let _ = std::fs::remove_file(tmp);
        }
        return Err(e);
    }
    // publish the files first (keeping the previous versions), then commit; if the commit fails,
    // the previous files come back, so database and files never disagree
    let mut placed: Vec<(PathBuf, Option<PathBuf>, String)> = vec![];
    let restore = |placed: &[(PathBuf, Option<PathBuf>, String)]| {
        for (target, bak, _) in placed.iter().rev() {
            match bak {
                Some(b) => {
                    let _ = std::fs::rename(b, target);
                }
                None => {
                    let _ = std::fs::remove_file(target);
                }
            }
        }
    };
    for (tmp, target, name) in &staged {
        let bak = if target.exists() {
            let b = dir.join(format!(".{}.bak", name.replace('/', "_")));
            std::fs::rename(target, &b)?;
            Some(b)
        } else {
            None
        };
        if let Err(e) = std::fs::rename(tmp, target) {
            if let Some(b) = &bak {
                let _ = std::fs::rename(b, target);
            }
            restore(&placed);
            for (t, _, _) in &staged {
                let _ = std::fs::remove_file(t);
            }
            return Err(anyhow::anyhow!("placing {name} failed: {e}; nothing installed"));
        }
        placed.push((target.clone(), bak, name.clone()));
    }
    if let Err(e) = tx.commit().await {
        restore(&placed);
        return Err(anyhow::anyhow!("database commit failed: {e}; files restored, nothing installed"));
    }
    for (_, bak, _) in &placed {
        if let Some(b) = bak {
            let _ = std::fs::remove_file(b);
        }
    }
    // an unsigned reinstall (development) leaves no signature of the previous package behind
    if sig.is_none() {
        let _ = std::fs::remove_file(kept_package(dir, &module).1);
    }
    let placed: Vec<String> = placed.into_iter().map(|(_, _, n)| n).collect();
    // files of the previous version that the new package no longer carries: browser code would
    // stay publicly served (/v1/ui/modules/), sources would stay in checks
    remove_stale(dir, &module, &placed);
    Ok((Installed { module, sha256: sha, tables: ddl.len(), files: placed, warnings, unchanged: false }, None))
}

/// Whether package `sha` of `module` is installed already with every file it would place, byte
/// for byte (the kept package and its signature included): installing it again changes nothing.
#[allow(clippy::too_many_arguments)]
async fn same_install(
    tx: &tokio_postgres::Transaction<'_>,
    dir: &Path,
    module: &str,
    version: &str,
    sha: &str,
    part: &Catalog,
    files: &BTreeMap<String, Vec<u8>>,
    sig: Option<&str>,
) -> Result<bool> {
    // the same package recorded under another version (the 0.0.0 earlier kernels wrote for a
    // package file named otherwise) is installed again: entry and history take the declared one
    let row = tx.query_opt("SELECT sha256, version FROM module_install WHERE name=$1", &[&module]).await?;
    if row.map(|r| (r.get::<_, String>(0), r.get::<_, String>(1))) != Some((sha.to_string(), version.to_string())) {
        return Ok(false);
    }
    let same = |name: &str, want: &[u8]| std::fs::read(dir.join(name)).ok().as_deref() == Some(want);
    let (pp, sp) = kept_package(dir, module);
    let kept_sig = std::fs::read(&sp).ok();
    if std::fs::read(&pp).ok().map(|b| hex_sha(&b)).as_deref() != Some(sha) || kept_sig.as_deref() != sig.map(str::as_bytes) {
        return Ok(false);
    }
    if !same(&format!("{module}.json"), &serde_json::to_vec_pretty(part)?) {
        return Ok(false);
    }
    if files.get("module.wasm").is_some_and(|w| !same(&format!("{module}.wasm"), w)) {
        return Ok(false);
    }
    for (name, data) in files {
        let placed = if name.starts_with("ui/") {
            name.clone()
        } else if let Some(rest) = name.strip_prefix("src/") {
            format!("src/{module}/i3cm/{rest}")
        } else {
            continue;
        };
        if !same(&placed, data) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Remove the files of `module` under `ui/` and `src/<module>/` that are not in `kept` (paths
/// relative to `dir`, as placed by the install), and directories left empty.
fn remove_stale(dir: &Path, module: &str, kept: &[String]) {
    let kept: std::collections::BTreeSet<&str> = kept.iter().map(String::as_str).collect();
    let template = format!("ui/{module}.html");
    if !kept.contains(template.as_str()) {
        let _ = std::fs::remove_file(dir.join(&template));
    }
    fn walk(dir: &Path, rel: &str, kept: &std::collections::BTreeSet<&str>) {
        let Ok(entries) = std::fs::read_dir(dir.join(rel)) else { return };
        for e in entries.flatten() {
            let r = format!("{rel}/{}", e.file_name().to_string_lossy());
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                walk(dir, &r, kept);
                let _ = std::fs::remove_dir(dir.join(&r));
            } else if !kept.contains(r.as_str()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    walk(dir, &format!("ui/{module}"), &kept);
    let _ = std::fs::remove_dir(dir.join(format!("ui/{module}")));
    walk(dir, &format!("src/{module}"), &kept);
}

/// Registry entry (`registry.json` of `i3cm-org/i3cm-registry`).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct RegistryEntry {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub requires: Vec<String>,
    pub sha256: String,
    pub package: String,
    /// Empty when the entry names none: such an entry is listed, but not installed
    /// (`registry.no_signature`).
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub key: Option<String>,
}

/// Write a fetched package and its signature beside the module, each first under a temporary
/// name: the signature is placed before the package, so a kept package never lacks its signature.
fn keep_package(pp: &Path, sp: &Path, pkg: &[u8], sig: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(pp.parent().unwrap_or(Path::new(".")))?;
    let tmp = |p: &Path| PathBuf::from(format!("{}.part-{}", p.display(), std::process::id()));
    let (tp, ts) = (tmp(pp), tmp(sp));
    let res = (|| {
        std::fs::write(&ts, sig)?;
        std::fs::write(&tp, pkg)?;
        std::fs::rename(&ts, sp)?;
        std::fs::rename(&tp, pp)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tp);
        let _ = std::fs::remove_file(&ts);
    }
    res
}

/// The host part of a URL (lower case), if it is one.
fn host_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
}

/// Whether `I3CM_REGISTRY_TOKEN` goes to `url`: only to the registry's own host and to the hosts
/// listed in `I3CM_REGISTRY_TOKEN_HOSTS` (comma separated), never to another host a registry
/// entry points to.
fn token_allowed(url: &str, registry_src: &str) -> bool {
    let Some(h) = host_of(url) else { return false };
    let extra = std::env::var("I3CM_REGISTRY_TOKEN_HOSTS").unwrap_or_default();
    host_of(registry_src).as_deref() == Some(h.as_str())
        || extra.split(',').map(|x| x.trim().to_ascii_lowercase()).any(|x| !x.is_empty() && x == h)
}

/// Whether `url` names a loopback host (`localhost`, `127.0.0.0/8`, `::1`, and `127.0.0.0/8`
/// written as an IPv4-mapped IPv6 address).
fn loopback(url: &str) -> bool {
    host_of(url).is_some_and(|h| {
        h == "localhost"
            || h.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
    })
}

/// Redirects a registry fetch follows at most.
const MAX_REDIRECTS: usize = 10;

/// Whether a request to `url` may carry the registry token: over `https://`, or over plain
/// `http://` to a loopback host only.
fn token_transport_ok(url: &str) -> bool {
    url.starts_with("https://") || (url.starts_with("http://") && loopback(url))
}

/// Whether the request to `url` carries `token`: only where [`token_allowed`] says. A token that
/// would go out over plain `http://` to another host than loopback is refused, never sent
/// unencrypted.
fn bearer_for<'t>(url: &str, registry_src: &str, token: Option<&'t str>) -> Result<Option<&'t str>> {
    let Some(t) = token.filter(|t| !t.is_empty()) else { return Ok(None) };
    if !token_allowed(url, registry_src) {
        return Ok(None);
    }
    if !token_transport_ok(url) {
        bail!(
            "registry.insecure: {url} is plain http, and I3CM_REGISTRY_TOKEN would go to it unencrypted; use an https:// URL, or unset I3CM_REGISTRY_TOKEN for this registry"
        );
    }
    Ok(Some(t))
}

async fn fetch(src: &str) -> Result<Vec<u8>> {
    fetch_from(src, src).await
}

/// Fetch `src` (URL or file) for the registry `registry_src`, with `I3CM_REGISTRY_TOKEN` where
/// [`bearer_for`] says.
async fn fetch_from(src: &str, registry_src: &str) -> Result<Vec<u8>> {
    if src.starts_with("http://") || src.starts_with("https://") {
        let token = std::env::var("I3CM_REGISTRY_TOKEN").ok();
        fetch_url(src, registry_src, token.as_deref()).await
    } else {
        Ok(std::fs::read(src.strip_prefix("file://").unwrap_or(src)).with_context(|| format!("cannot read {src}"))?)
    }
}

/// Fetch the URL `src` with `token`, following at most [`MAX_REDIRECTS`] redirects one by one:
/// each hop is checked with [`bearer_for`] on its own, so the token goes only to hops on the
/// hosts it is meant for, and never over plain `http://` to another host than loopback.
/// Loopback hosts are reached directly, never through a proxy.
async fn fetch_url(src: &str, registry_src: &str, token: Option<&str>) -> Result<Vec<u8>> {
    // private registries: a token for GitHub release assets, given by the operator
    let mut accept_octets = false;
    let mut url = src.to_string();
    for hop in 0..=MAX_REDIRECTS {
        let bearer = bearer_for(&url, registry_src, token)?;
        accept_octets |= hop == 0 && bearer.is_some();
        let mut client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
        if loopback(&url) {
            client = client.no_proxy();
        }
        let mut req = client.build()?.get(&url);
        if let Some(t) = bearer {
            req = req.bearer_auth(t);
        }
        if accept_octets {
            req = req.header("Accept", "application/octet-stream");
        }
        let r = req.send().await.map_err(|e| anyhow::anyhow!("fetching {url}: {}", error_chain(&e)))?;
        if r.status().is_redirection()
            && let Some(location) = r.headers().get(reqwest::header::LOCATION)
        {
            let location = location.to_str().with_context(|| format!("fetching {url}: unreadable redirect"))?;
            let next = reqwest::Url::parse(&url)?.join(location).with_context(|| format!("fetching {url}: redirect to {location}"))?;
            if !matches!(next.scheme(), "http" | "https") {
                bail!("fetching {url}: redirect to {next}, neither http nor https");
            }
            url = next.to_string();
            continue;
        }
        if !r.status().is_success() {
            bail!("fetching {url}: HTTP {}", r.status());
        }
        return Ok(r.bytes().await?.to_vec());
    }
    bail!("fetching {src}: more than {MAX_REDIRECTS} redirects")
}

/// An error with its sources, so the reason of a refused redirect is shown.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut next = e.source();
    while let Some(s) = next {
        text.push_str(": ");
        text.push_str(&s.to_string());
        next = s.source();
    }
    text
}

/// The registry entry for `name`: the named `version`, or else the newest release by SemVer
/// (`0.10.0` after `0.9.0`). A pre-release (`0.10.0-rc.1`) and an entry whose version is no
/// SemVer version are never taken as the newest; they are installed only when named.
fn registry_entry<'a>(entries: &'a [RegistryEntry], name: &str, version: Option<&str>) -> Result<&'a RegistryEntry> {
    let named = entries.iter().filter(|e| e.name == name);
    if let Some(v) = version {
        return named.clone().find(|e| e.version == v).with_context(|| format!("{name}@{v} not in the registry"));
    }
    let all: Vec<&RegistryEntry> = named.collect();
    if all.is_empty() {
        bail!("{name} not in the registry");
    }
    let readable: Vec<(semver::Version, &RegistryEntry)> =
        all.iter().filter_map(|e| semver::Version::parse(&e.version).ok().map(|v| (v, *e))).collect();
    // a pre-release as the catalog's installs tell it (identical for SemVer versions)
    if let Some((_, e)) = readable.iter().filter(|(_, e)| !i3cm_store::installs::is_prerelease(&e.version)).max_by(|a, b| a.0.cmp(&b.0)) {
        return Ok(e);
    }
    if !readable.is_empty() {
        let pre: Vec<&str> = readable.iter().map(|(_, e)| e.version.as_str()).collect();
        bail!(
            "registry.only_prereleases: only pre-releases of {name} are in the registry ({}); name the version to install one",
            pre.join(", ")
        );
    }
    let found: Vec<&str> = all.iter().map(|e| e.version.as_str()).collect();
    bail!(
        "registry.bad_version: no entry of {name} has a SemVer version ({}), so none is the newest; name the version to install",
        found.join(", ")
    )
}

/// Read the registry (URL or file) and return its module entries. An entry that cannot be read
/// (a field missing or of the wrong kind) is left out with a warning, so one broken entry does
/// not hide the others.
pub async fn registry(src: &str) -> Result<Vec<RegistryEntry>> {
    Ok(registry_all(src).await?.0)
}

/// The readable entries of the registry, and the name and version of each one left out.
async fn registry_all(src: &str) -> Result<(Vec<RegistryEntry>, Vec<(String, String)>)> {
    let v: serde_json::Value = serde_json::from_slice(&fetch(src).await?).context("registry is not JSON")?;
    let list: Vec<serde_json::Value> = serde_json::from_value(v.get("modules").cloned().unwrap_or_default()).context("registry modules")?;
    let (mut ok, mut skipped) = (vec![], vec![]);
    for e in list {
        match serde_json::from_value::<RegistryEntry>(e.clone()) {
            Ok(x) => ok.push(x),
            Err(err) => {
                let name = e.get("name").and_then(|n| n.as_str()).unwrap_or("?").to_string();
                let version = e.get("version").and_then(|n| n.as_str()).unwrap_or("?").to_string();
                tracing::warn!(module = ?name, version = ?version, "registry entry left out: {err}");
                skipped.push((name, version));
            }
        }
    }
    Ok((ok, skipped))
}

/// The entry of `name` (and `version`) to install: as [`registry_entry`], refused when it names
/// no signature (`registry.no_signature`), and when an entry the registry lists but the server
/// cannot read is the version named or a newer release than the one chosen
/// (`registry.unreadable_entry`): the installation never falls back to an older version silently.
fn signed_entry<'a>(
    entries: &'a [RegistryEntry],
    skipped: &[(String, String)],
    name: &str,
    version: Option<&str>,
) -> Result<&'a RegistryEntry> {
    let broken: Vec<&str> = skipped.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect();
    let bad = |v: &str| {
        anyhow::anyhow!("registry.unreadable_entry: the registry entry of {name}@{v} cannot be read; ask its publisher to fix it")
    };
    if let Some(v) = version
        && broken.contains(&v)
    {
        return Err(bad(v));
    }
    let e = match registry_entry(entries, name, version) {
        Ok(e) => e,
        Err(_) if version.is_none() && !broken.is_empty() => return Err(bad(broken[0])),
        Err(e) => return Err(e),
    };
    if version.is_none()
        && let Ok(chosen) = semver::Version::parse(&e.version)
        && let Some(v) = broken.iter().find(|v| semver::Version::parse(v).is_ok_and(|b| b.pre.is_empty() && b > chosen))
    {
        return Err(bad(v));
    }
    if e.signature.trim().is_empty() {
        bail!("registry.no_signature: the registry entry of {}@{} names no signature; ask its publisher to add one", e.name, e.version);
    }
    Ok(e)
}

/// Install `name@version` from the registry: download package and signature, check the checksum
/// listed in the registry, then verify the signature against the operator's trusted keys (the
/// registry only locates packages; trust comes from the operator's configuration).
pub async fn install_from_registry(
    db_url: &str,
    base: &Path,
    dir: &Path,
    registry_src: &str,
    name: &str,
    version: Option<&str>,
    keys: &[String],
) -> Result<Installed> {
    install_from_registry_with(db_url, base, dir, registry_src, name, version, &Trust::keys(keys)).await
}

/// As [`install_from_registry`], with the instance's trust.
pub async fn install_from_registry_with(
    db_url: &str,
    base: &Path,
    dir: &Path,
    registry_src: &str,
    name: &str,
    version: Option<&str>,
    trust: &Trust,
) -> Result<Installed> {
    let (entries, skipped) = registry_all(registry_src).await?;
    let e = signed_entry(&entries, &skipped, name, version)?.clone();
    let pkg = fetch_from(&e.package, registry_src).await?;
    if hex_sha(&pkg) != e.sha256 {
        bail!("package checksum differs from the registry entry");
    }
    let sig = fetch_from(&e.signature, registry_src).await?;
    let dl = dir.join(".downloads");
    std::fs::create_dir_all(&dl)?;
    let file = dl.join(format!("{}-{}.tar.gz", e.name, e.version));
    std::fs::write(&file, &pkg)?;
    std::fs::write(PathBuf::from(format!("{}.sig", file.display())), &sig)?;
    Box::pin(install_path(db_url, base, dir, &file, trust, Some((&e.name, &e.version)))).await
}

/// A dry run of [`install_from_registry_with`]: the same entry, fetched and checked the same way,
/// kept in memory only (see [`dry_install_with`]). Gives the version of the entry as well.
pub async fn dry_install_from_registry_with(
    db_url: &str,
    base: &Path,
    dir: &Path,
    registry_src: &str,
    name: &str,
    version: Option<&str>,
    trust: &Trust,
) -> Result<(String, DryInstall)> {
    let (entries, skipped) = registry_all(registry_src).await?;
    let e = signed_entry(&entries, &skipped, name, version)?.clone();
    let pkg = fetch_from(&e.package, registry_src).await?;
    if hex_sha(&pkg) != e.sha256 {
        bail!("package checksum differs from the registry entry");
    }
    let sig = fetch_from(&e.signature, registry_src).await?;
    // the signature as the installation reads it from its file
    let sig = String::from_utf8(sig).context("the signature is not text")?;
    let origin = Origin::Registry { name: &e.name, version: &e.version };
    let dry = Box::pin(dry_install_from(db_url, base, dir, &pkg, Some(sig), origin, trust)).await?;
    Ok((e.version, dry))
}

/// Fail unless `dir` exists (or can be created) and is writable; the message says what to do.
pub fn ensure_writable(dir: &Path) -> Result<()> {
    let hint = || {
        format!(
            "the modules directory {} is not writable by this process; mount a volume there that this user can write \
             (the image runs as uid {}; for an existing volume created by root: \
             `docker run --rm -v <volume>:/d debian chown -R 10001:10001 /d`), or point I3CM_MODULES_DIR to a writable directory",
            dir.display(),
            current_uid()
        )
    };
    std::fs::create_dir_all(dir).with_context(hint)?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let probe = dir.join(format!(".write-probe-{}-{nanos}", std::process::id()));
    std::fs::write(&probe, b"").with_context(hint)?;
    std::fs::remove_file(&probe).with_context(hint)?;
    Ok(())
}

fn current_uid() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).and_then(|l| l.split_whitespace().nth(1)).map(str::to_string))
        .unwrap_or_else(|| "?".into())
}

/// Copy the modules bundled with the image (`bundled`) into the modules directory `dir`.
///
/// A bundled module is copied when `dir` lacks it, or when the copy in `dir` is still the one
/// copied from an earlier bundle (marker `.bundled/<name>.sha256`) and the bundle changed. A module
/// installed by the operator (no marker, or its files differ from the marker) is kept, unless the
/// bundled module carries a higher version (semantic versioning, pre-releases below their
/// release: `0.3.1` < `0.4.0-pre.2` < `0.4.0`): then the bundled one replaces it. Returns one
/// line per change.
pub fn sync_bundled(bundled: &Path, dir: &Path) -> Result<Vec<String>> {
    // not while an install writes the same directory (another container on a shared volume)
    let _lock = lock_modules_dir(dir)?;
    let mut out = vec![];
    let mut names: Vec<String> = vec![];
    for e in std::fs::read_dir(bundled).with_context(|| format!("cannot read the bundled modules in {}", bundled.display()))? {
        let p = e.with_context(|| format!("cannot read the bundled modules in {}", bundled.display()))?.path();
        if p.extension().is_some_and(|x| x == "json") {
            names.push(
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
                    .with_context(|| format!("bad module file name {}", p.display()))?,
            );
        }
    }
    names.sort();
    let markers = dir.join(".bundled");
    std::fs::create_dir_all(&markers)?;
    for name in names {
        let bsha = module_hash(bundled, &name)?.context("bundled module without catalog part")?;
        let marker = markers.join(format!("{name}.sha256"));
        let current = module_hash(dir, &name)?;
        let last = std::fs::read_to_string(&marker).ok().map(|s| s.trim().to_string());
        let copy = match (&current, &last) {
            (None, _) => true,
            (Some(cur), Some(last)) => cur == last && *cur != bsha,
            (Some(_), None) => false,
        };
        // installed by the operator, and the image brings a higher version: the image's wins
        let by_operator = current.is_some() && current != last && current.as_deref() != Some(bsha.as_str());
        let upgrade = if by_operator {
            let (have, image) = (part_version(dir, &name), part_version(bundled, &name));
            match i3cm_store::tenant::version_order(image.as_deref(), have.as_deref()) {
                Some(std::cmp::Ordering::Greater) => Some((have.unwrap_or_default(), image.unwrap_or_default())),
                _ => None,
            }
        } else {
            None
        };
        if copy {
            copy_module(bundled, dir, &name)?;
            out.push(format!("{name}: copied from the image"));
        } else if let Some((have, image)) = upgrade {
            copy_module(bundled, dir, &name)?;
            out.push(format!("{name}: {REPLACED} {have} installed by the operator with the image's version {image}"));
        } else if current.as_deref() != Some(bsha.as_str()) {
            if current.is_some() && last.is_none() {
                out.push(format!("{name}: kept the copy in the modules directory (not from this image)"));
            } else if current != last {
                out.push(format!("{name}: kept the version installed by the operator"));
            }
            continue;
        }
        std::fs::write(&marker, &bsha)?;
    }
    Ok(out)
}

/// Words of a line of [`sync_bundled`] for a module the operator installed that the image's
/// higher version replaced (logged as a warning).
pub const REPLACED: &str = "replaced version";

/// An exclusive lock on the modules directory (`<dir>/.lock`), held while bundled modules are
/// copied or a package is installed, so that containers sharing the directory never interleave
/// their writes. Released when dropped.
pub fn lock_modules_dir(dir: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create the modules directory {}", dir.display()))?;
    let path = dir.join(".lock");
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    f.lock().with_context(|| format!("cannot lock {}", path.display()))?;
    Ok(f)
}

/// The version the module part `<dir>/<name>.json` declares, if it can be read and names one.
fn part_version(dir: &Path, name: &str) -> Option<String> {
    let part: Catalog = serde_json::from_slice(&std::fs::read(dir.join(format!("{name}.json"))).ok()?).ok()?;
    part.modules.into_iter().find(|m| m.name == name)?.version
}

/// Hash over all files of a module in `dir` (`<name>.json`, `<name>.wasm`, `ui/<name>.html`,
/// `src/<name>/…` with their paths), or `None` without its catalog part.
fn module_hash(dir: &Path, name: &str) -> Result<Option<String>> {
    let json = dir.join(format!("{name}.json"));
    if !json.exists() {
        return Ok(None);
    }
    let mut files: Vec<(String, PathBuf)> = vec![(format!("{name}.json"), json)];
    for f in [format!("{name}.wasm"), format!("ui/{name}.html")] {
        if dir.join(&f).exists() {
            files.push((f.clone(), dir.join(&f)));
        }
    }
    fn walk(base: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
        let p = base.join(rel);
        if !p.exists() {
            return Ok(());
        }
        for e in std::fs::read_dir(&p)? {
            let e = e?;
            let r = format!("{rel}/{}", e.file_name().to_string_lossy());
            if e.file_type()?.is_dir() {
                walk(base, &r, out)?;
            } else {
                out.push((r, e.path()));
            }
        }
        Ok(())
    }
    walk(dir, &format!("src/{name}"), &mut files)?;
    walk(dir, &format!("ui/{name}"), &mut files)?;
    files.sort();
    let mut h = Sha256::new();
    for (rel, p) in files {
        h.update(rel.as_bytes());
        h.update([0]);
        h.update(Sha256::digest(std::fs::read(&p)?));
    }
    Ok(Some(hex::encode(h.finalize())))
}

/// Copy one module's files (`<name>.json`, `<name>.wasm`, `ui/<name>.html`, `src/<name>/`): all
/// are staged under temporary names first and renamed into place only when every copy succeeded,
/// the catalog part last, so that a failure leaves the previous version intact.
fn copy_module(from: &Path, to: &Path, name: &str) -> Result<()> {
    // unique per run, not only per process (containers often all run as process 1)
    let tag = format!(".sync-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple());
    // (staged copy, target) pairs and the files removed
    type Staged = (Vec<(PathBuf, PathBuf)>, Vec<PathBuf>);
    let stage = || -> Result<Staged> {
        let mut staged = vec![];
        let mut removed = vec![];
        for f in [format!("{name}.wasm"), format!("ui/{name}.html")] {
            let src = from.join(&f);
            let dst = to.join(&f);
            if src.exists() {
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p)?;
                }
                let tmp = PathBuf::from(format!("{}{tag}", dst.display()));
                std::fs::copy(&src, &tmp).with_context(|| format!("copying {}", src.display()))?;
                staged.push((tmp, dst));
            } else if dst.exists() {
                removed.push(dst);
            }
        }
        // sources and browser code: whole directories
        for sub in ["src", "ui"] {
            let src = from.join(sub).join(name);
            let dst = to.join(sub).join(name);
            if src.is_dir() {
                std::fs::create_dir_all(to.join(sub))?;
                // hidden while it is copied (the UI route never serves dot names)
                let tmp = to.join(sub).join(format!(".{name}{tag}"));
                if tmp.exists() {
                    std::fs::remove_dir_all(&tmp)?;
                }
                copy_dir(&src, &tmp)?;
                staged.push((tmp, dst));
            } else if dst.is_dir() {
                removed.push(dst);
            }
        }
        let tmp = to.join(format!("{name}.json{tag}"));
        std::fs::copy(from.join(format!("{name}.json")), &tmp)?;
        staged.push((tmp, to.join(format!("{name}.json"))));
        Ok((staged, removed))
    };
    let (staged, removed) = match stage() {
        Ok(x) => x,
        Err(e) => {
            // leave no temporary copies behind; the old version stays as it was
            for d in [to.to_path_buf(), to.join("ui"), to.join("src")] {
                for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                    if e.file_name().to_string_lossy().ends_with(&tag) {
                        let p = e.path();
                        let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
                    }
                }
            }
            return Err(e);
        }
    };
    for (tmp, dst) in staged {
        if dst.is_dir() {
            std::fs::remove_dir_all(&dst)?;
        }
        std::fs::rename(&tmp, &dst).with_context(|| format!("placing {}", dst.display()))?;
    }
    for p in removed {
        if p.is_dir() {
            std::fs::remove_dir_all(&p)?;
        } else {
            std::fs::remove_file(&p)?;
        }
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let p = e.path();
        if e.file_type()?.is_dir() {
            copy_dir(&p, &to.join(e.file_name()))?;
        } else {
            std::fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// One module of a model `module check` loaded, and where its part came from: `kernel` (the base
/// catalog), `bundled` (the image's bundled modules) or the file named on the command line.
#[derive(Debug, serde::Serialize)]
pub struct CheckedModule {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub from: String,
    /// `checked` (compiled and linked), `none` (no operations, so no code to load) or `not checked`
    /// (only its catalog part was given).
    pub code: &'static str,
}

/// An error `module check` found, as the kernel would report it at its start.
#[derive(Debug, serde::Serialize)]
pub struct CheckIssue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    pub error_id: String,
    pub description: String,
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub params: serde_json::Map<String, serde_json::Value>,
}

impl CheckIssue {
    fn from_base(module: Option<String>, e: i3cm_core::BaseError) -> CheckIssue {
        let module = module.or_else(|| e.params.get("module").and_then(|v| v.as_str()).map(str::to_string));
        let description = match e.hint.as_deref().or_else(|| i3cm_core::hints::hint_for(&e.error_id)) {
            Some(h) => format!("{}; {h}", e.description),
            None => e.description,
        };
        CheckIssue { module, error_id: e.error_id, description, params: e.params }
    }

    /// A refusal of the file `file` written as `<error id>: <text>` (as installations report them).
    fn from_text(file: &str, module: Option<String>, fallback_id: &str, text: String) -> CheckIssue {
        let id = text
            .split_once(": ")
            .map(|(id, _)| id)
            .filter(|id| id.contains('.') && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_'));
        let (error_id, description) = match id {
            Some(id) => (id.to_string(), text[id.len() + 2..].to_string()),
            None => (fallback_id.to_string(), text),
        };
        let mut params = serde_json::Map::new();
        if !file.is_empty() {
            params.insert("file".into(), file.into());
        }
        CheckIssue { module, error_id, description, params }
    }
}

/// What `module check` found: `ok` when the kernel would load every module with its code.
#[derive(Debug, serde::Serialize)]
pub struct CheckReport {
    pub ok: bool,
    pub kernel: &'static str,
    pub modules: Vec<CheckedModule>,
    pub errors: Vec<CheckIssue>,
    /// What this check leaves out (it runs without a database).
    pub not_checked: Vec<&'static str>,
}

/// What [`check_modules`] cannot check without a database or the instance's settings.
pub const NOT_CHECKED: [&str; 3] = [
    "signatures and trust: whether the instance trusts the key a package is signed with, and that it is the package installed (module_install)",
    "the database: the schema changes of the start and of an installation (an attribute stored with another type, the supertypes of a type with objects)",
    "the module sync per tenant at the start (activation, the modules' lifecycle hooks)",
];

/// A temporary modules directory, removed when dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The checks the kernel makes on module packages at its start and at their installation, without
/// a database: `files` are module packages (`<name>-<version>.tar.gz`, their signature is not
/// looked at) or module parts (`<name>.json`, the module's part of a catalog as typecat writes it;
/// its code is not checked). They join the base catalog `base` and the modules bundled in
/// `bundled` (a package replaces a bundled module of its name) in a modules directory of their
/// own, as an installation places them. Then, as at the start: each package's own checks
/// ([`package_part`]), each part's checks and the merge with the base catalog
/// ([`merged_catalog_checked`]; a module the start would leave out is an error here), the model
/// ([`Model::new`]), the translations, and the code of every module with operations (compiled and
/// linked against the kernel's interfaces, [`i3cm_wasm::check_code`]) together with the named
/// filters hooks are bound to. An error in a file named or a base catalog that cannot be read is
/// an error of the call; everything the kernel would refuse is in the report.
pub fn check_modules(base: &Path, bundled: Option<&Path>, files: &[PathBuf]) -> Result<CheckReport> {
    let tmp = TempDir(std::env::temp_dir().join(format!("i3cm-module-check-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple())));
    std::fs::create_dir_all(&tmp.0).with_context(|| format!("cannot create {}", tmp.0.display()))?;
    let dir = tmp.0.as_path();
    let mut from: BTreeMap<String, String> = BTreeMap::new();
    let mut parts_only: BTreeSet<String> = BTreeSet::new();
    let mut errors: Vec<CheckIssue> = vec![];
    if let Some(b) = bundled {
        let entries = std::fs::read_dir(b).with_context(|| format!("cannot read the bundled modules in {}", b.display()))?;
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect();
        names.sort();
        for n in names {
            for f in [format!("{n}.json"), format!("{n}.wasm")] {
                if b.join(&f).exists() {
                    std::fs::copy(b.join(&f), dir.join(&f)).with_context(|| format!("cannot copy {}", b.join(&f).display()))?;
                }
            }
            from.insert(n, "bundled".into());
        }
    }
    let mut named: BTreeSet<String> = BTreeSet::new();
    for f in files {
        let label = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.display().to_string());
        let bytes = std::fs::read(f).with_context(|| format!("cannot read {}", f.display()))?;
        let (name, part_bytes, wasm) = if label.ends_with(".tar.gz") || label.ends_with(".tgz") {
            let files = match unpack(&bytes) {
                Ok(x) => x,
                Err(e) => {
                    errors.push(CheckIssue::from_text(&label, None, "package.unreadable", format!("{e:#}")));
                    continue;
                }
            };
            let (name, part) = match package_part(&files) {
                Ok(x) => x,
                Err(e) => {
                    // the module's name, if its part names one
                    let module = files
                        .get("module.json")
                        .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
                        .and_then(|v| v["modules"][0]["name"].as_str().map(str::to_string));
                    errors.push(CheckIssue::from_text(&label, module, "package.refused", format!("{e:#}")));
                    continue;
                }
            };
            // the version as an installation takes it: declared in module.json, a file name for
            // another version refused
            if let Err(e) = package_version(&name, &part, &label) {
                errors.push(CheckIssue::from_text(&label, Some(name), "package.refused", format!("{e:#}")));
                continue;
            }
            // as an installation writes it
            (name, serde_json::to_vec_pretty(&part)?, files.get("module.wasm").cloned())
        } else if label.ends_with(".json") {
            let part: Catalog = match serde_json::from_slice(&bytes) {
                Ok(p) => p,
                Err(e) => {
                    errors.push(CheckIssue::from_text(&label, None, "module.bad_part", format!("{} is no module part: {e}", f.display())));
                    continue;
                }
            };
            let [m] = part.modules.as_slice() else {
                errors.push(CheckIssue::from_text(
                    &label,
                    None,
                    "module.bad_part",
                    format!("{} must hold exactly one module, it holds {}", f.display(), part.modules.len()),
                ));
                continue;
            };
            parts_only.insert(m.name.clone());
            (m.name.clone(), bytes, None)
        } else {
            bail!("{}: expected a module package (.tar.gz) or a module part (.json)", f.display());
        };
        if name == "base" || name.is_empty() || name.contains(['/', '\\', '.']) {
            errors.push(CheckIssue::from_text(&label, None, "module.bad_part", format!("no module may be named {name:?} here")));
            continue;
        }
        if !named.insert(name.clone()) {
            bail!("the module {name} is named twice");
        }
        std::fs::write(dir.join(format!("{name}.json")), &part_bytes)?;
        let code = dir.join(format!("{name}.wasm"));
        match wasm {
            Some(w) => std::fs::write(&code, w)?,
            None if code.exists() => std::fs::remove_file(&code)?,
            None => {}
        }
        from.insert(name, label);
    }
    // as the start loads them (`load_model_checked`), but every module left out is an error
    let mut model = None;
    match merged_catalog_checked(base, Some(dir), &|_, _, _| Verdict::Load) {
        // a base catalog that cannot be read, a damaged part, a mandatory module left out
        Err(e) => errors.push(CheckIssue::from_text("", None, "catalog.check_failed", format!("{e:#}"))),
        Ok(merged) => {
            for n in merged.not_loaded {
                errors.push(CheckIssue { module: Some(n.name), error_id: n.error_id, description: n.hint, params: Default::default() });
            }
            match Model::new(merged.catalog) {
                Ok(m) => model = Some(m),
                Err(e) => errors.push(CheckIssue::from_base(None, e)),
            }
        }
    }
    let mut modules = vec![];
    if let Some(m) = &model {
        if let Err(e) = i3cm_core::i18n::I18n::new(m) {
            errors.push(CheckIssue::from_base(None, e));
        }
        for e in i3cm_wasm::check_code(m, dir, &parts_only) {
            errors.push(CheckIssue::from_base(None, e));
        }
        // the start loads such a module, but no tenant can activate it (`module.requires_inactive`)
        let loaded: BTreeSet<&str> = m.catalog.modules.iter().map(|d| d.name.as_str()).collect();
        for d in &m.catalog.modules {
            for r in d.requires.iter().filter(|r| !loaded.contains(r.as_str())) {
                errors.push(CheckIssue {
                    module: Some(d.name.clone()),
                    error_id: "module.requires_missing".into(),
                    description: format!(
                        "requires the module {r}, which is not among the modules checked; no tenant could activate {}; give the package of {r} as well",
                        d.name
                    ),
                    params: Default::default(),
                });
            }
        }
        for d in &m.catalog.modules {
            modules.push(CheckedModule {
                name: d.name.clone(),
                version: d.version.clone(),
                from: from.get(&d.name).cloned().unwrap_or_else(|| "kernel".into()),
                code: if d.operations.is_empty() {
                    "none"
                } else if parts_only.contains(&d.name) {
                    "not checked"
                } else {
                    "checked"
                },
            });
        }
    }
    // the temporary directory is gone once this returns: name the place instead
    let shown = dir.display().to_string();
    for e in &mut errors {
        e.description = e.description.replace(&shown, "<modules dir>");
    }
    Ok(CheckReport { ok: errors.is_empty(), kernel: KERNEL_VERSION, modules, errors, not_checked: NOT_CHECKED.to_vec() })
}

#[cfg(test)]
mod bundle_tests {
    use super::*;

    #[tokio::test]
    async fn an_unreadable_database_stops_the_start_instead_of_leaving_modules_out() {
        // nothing listens on port 1: an error, not an empty list that would keep every packaged
        // module out with the wrong reason
        let e = installed_packages("postgresql://u:p@127.0.0.1:1/none").await.unwrap_err();
        assert!(format!("{e:#}").contains("installed packages"), "{e:#}");
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("i3cm-bundle-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn bundled_modules_are_copied_updated_and_never_override_an_operator_install() {
        let b = tmp("b");
        let d = tmp("d");
        std::fs::write(b.join("tasks.json"), "v1").unwrap();
        std::fs::write(b.join("tasks.wasm"), "w1").unwrap();
        std::fs::create_dir_all(b.join("src/tasks/i3cm")).unwrap();
        std::fs::write(b.join("src/tasks/i3cm/module.ts"), "s1").unwrap();
        // first start: copied
        assert_eq!(sync_bundled(&b, &d).unwrap(), vec!["tasks: copied from the image"]);
        assert_eq!(std::fs::read_to_string(d.join("tasks.wasm")).unwrap(), "w1");
        assert_eq!(std::fs::read_to_string(d.join("src/tasks/i3cm/module.ts")).unwrap(), "s1");
        // unchanged start: nothing to do
        assert!(sync_bundled(&b, &d).unwrap().is_empty());
        // newer image: updated
        std::fs::write(b.join("tasks.json"), "v2").unwrap();
        assert_eq!(sync_bundled(&b, &d).unwrap(), vec!["tasks: copied from the image"]);
        assert_eq!(std::fs::read_to_string(d.join("tasks.json")).unwrap(), "v2");
        // the operator installs another version: kept, also when the image changes again
        std::fs::write(d.join("tasks.json"), "operator").unwrap();
        std::fs::write(b.join("tasks.json"), "v3").unwrap();
        assert_eq!(sync_bundled(&b, &d).unwrap(), vec!["tasks: kept the version installed by the operator"]);
        assert_eq!(std::fs::read_to_string(d.join("tasks.json")).unwrap(), "operator");
        let _ = std::fs::remove_dir_all(&b);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The image that copied a module from `deploy/modules` (catalog part without a version,
    /// template and sources, no code) is followed by one that bundles the module's package
    /// (version, code, template, icons under `ui/<name>/`, other sources): the copy in the
    /// modules directory is replaced as a whole, files the package lacks are gone. A copy the
    /// operator put there (no marker) is kept, also with the image's higher version, because
    /// the copy names none to compare with.
    #[test]
    fn a_copied_module_is_replaced_by_its_package_and_its_stale_files_go() {
        let write = |base: &Path, rel: &str, data: &str| {
            let p = base.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, data).unwrap();
        };
        let old = tmp("copy-old");
        let copy = serde_json::json!({"format": 1, "modules": [{"name": "dms", "requires": ["base"], "rooms": ["dms"], "profiles": [], "i18n": {}}],
            "types": [], "references": [], "textTypes": []});
        write(&old, "dms.json", &copy.to_string());
        write(&old, "ui/dms.html", "<template>copy</template>");
        write(&old, "src/dms/i3cm/module.ts", "copy");
        write(&old, "src/dms/i3cm/old-only.ts", "gone with the copy");
        let new = tmp("copy-new");
        write(&new, "dms.json", &part("dms", "0.5.2"));
        write(&new, "dms.wasm", "code");
        write(&new, "ui/dms.html", "<template>package</template>");
        write(&new, "ui/dms/icons/document.svg", "<svg/>");
        write(&new, "src/dms/i3cm/module.ts", "package");
        // the modules directory as the earlier image left it
        let d = tmp("copy-dir");
        assert_eq!(sync_bundled(&old, &d).unwrap(), vec!["dms: copied from the image"]);
        assert_eq!(std::fs::read_to_string(d.join(".bundled/dms.sha256")).unwrap(), module_hash(&old, "dms").unwrap().unwrap());
        // the new image
        assert_eq!(sync_bundled(&new, &d).unwrap(), vec!["dms: copied from the image"]);
        assert_eq!(part_version(&d, "dms").as_deref(), Some("0.5.2"));
        assert_eq!(std::fs::read_to_string(d.join("dms.wasm")).unwrap(), "code");
        assert_eq!(std::fs::read_to_string(d.join("ui/dms.html")).unwrap(), "<template>package</template>");
        assert!(d.join("ui/dms/icons/document.svg").is_file());
        assert_eq!(std::fs::read_to_string(d.join("src/dms/i3cm/module.ts")).unwrap(), "package");
        assert!(!d.join("src/dms/i3cm/old-only.ts").exists(), "a file only the copy had is gone");
        assert_eq!(module_hash(&d, "dms").unwrap(), module_hash(&new, "dms").unwrap());
        assert_eq!(std::fs::read_to_string(d.join(".bundled/dms.sha256")).unwrap(), module_hash(&new, "dms").unwrap().unwrap());
        assert!(sync_bundled(&new, &d).unwrap().is_empty(), "the next start has nothing to do");
        // the same copy, put there by the operator (no marker): kept
        let op = tmp("copy-op");
        for f in ["dms.json", "ui/dms.html", "src/dms/i3cm/module.ts"] {
            write(&op, f, &std::fs::read_to_string(old.join(f)).unwrap());
        }
        assert_eq!(sync_bundled(&new, &op).unwrap(), vec!["dms: kept the copy in the modules directory (not from this image)"]);
        assert!(!op.join("dms.wasm").exists());
        for x in [old, new, d, op] {
            let _ = std::fs::remove_dir_all(x);
        }
    }

    /// A catalog part of module `name` declaring `version`.
    fn part(name: &str, version: &str) -> String {
        serde_json::json!({"format": 1, "modules": [{"name": name, "requires": ["base"], "rooms": [], "profiles": [], "i18n": {}, "version": version}],
            "types": [], "references": [], "textTypes": []})
        .to_string()
    }

    #[test]
    fn a_bundled_higher_version_replaces_one_the_operator_installed() {
        // (installed by the operator, bundled, replaced?)
        for (have, image, replaced) in [
            ("0.3.1", "0.4.0-pre.2", true),
            ("0.4.0-pre.2", "0.4.0", true),
            ("0.3.1", "0.3.10", true),
            ("0.4.0", "0.4.0", false),
            ("0.4.0", "0.4.0-pre.2", false),
            ("0.5.0", "0.4.0", false),
            ("0.4.0-pre.10", "0.4.0-pre.2", false),
        ] {
            let b = tmp("vb");
            let d = tmp("vd");
            std::fs::write(b.join("studio.json"), part("studio", image)).unwrap();
            std::fs::create_dir_all(b.join("ui/studio")).unwrap();
            std::fs::write(b.join("ui/studio/studio.js"), "image").unwrap();
            // installed by hand: no marker; its own files
            std::fs::write(d.join("studio.json"), part("studio", have)).unwrap();
            std::fs::create_dir_all(d.join("ui/studio")).unwrap();
            std::fs::write(d.join("ui/studio/studio.js"), "operator").unwrap();
            std::fs::write(d.join("ui/studio/old.js"), "operator").unwrap();
            let lines = sync_bundled(&b, &d).unwrap();
            if replaced {
                assert_eq!(
                    lines,
                    vec![format!("studio: replaced version {have} installed by the operator with the image's version {image}")]
                );
                assert_eq!(std::fs::read_to_string(d.join("ui/studio/studio.js")).unwrap(), "image", "{have} -> {image}");
                assert!(!d.join("ui/studio/old.js").exists(), "files of the replaced version are gone");
                assert!(from_bundle(&d, Some(&b), "studio"), "the copy is the image's, trusted through it");
                // the marker is written: the next start changes nothing
                assert!(sync_bundled(&b, &d).unwrap().is_empty());
            } else {
                assert_eq!(
                    lines,
                    vec!["studio: kept the copy in the modules directory (not from this image)".to_string()],
                    "{have} -> {image}"
                );
                assert_eq!(std::fs::read_to_string(d.join("ui/studio/studio.js")).unwrap(), "operator", "{have} -> {image}");
            }
            let _ = std::fs::remove_dir_all(&b);
            let _ = std::fs::remove_dir_all(&d);
        }
        // installed by the operator over a copy from the image (the marker names the image's
        // copy): replaced as well when the next image brings a higher version
        let b = tmp("vb2");
        let d = tmp("vd2");
        std::fs::write(b.join("tasks.json"), part("tasks", "0.2.0")).unwrap();
        assert_eq!(sync_bundled(&b, &d).unwrap(), vec!["tasks: copied from the image"]);
        std::fs::write(d.join("tasks.json"), part("tasks", "0.3.0")).unwrap();
        assert_eq!(sync_bundled(&b, &d).unwrap(), vec!["tasks: kept the version installed by the operator"]);
        std::fs::write(b.join("tasks.json"), part("tasks", "0.4.0")).unwrap();
        assert_eq!(
            sync_bundled(&b, &d).unwrap(),
            vec!["tasks: replaced version 0.3.0 installed by the operator with the image's version 0.4.0"]
        );
        assert!(sync_bundled(&b, &d).unwrap().is_empty());
        // without a version on either side the operator's module stays
        std::fs::write(d.join("tasks.json"), "{}").unwrap();
        assert_eq!(sync_bundled(&b, &d).unwrap(), vec!["tasks: kept the version installed by the operator"]);
        let _ = std::fs::remove_dir_all(&b);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_module_for_a_later_kernel_is_refused_by_its_smallest_kernel_version() {
        let with = |min: Option<&str>| -> Catalog {
            let mut v: serde_json::Value = serde_json::from_str(&part("m", "1.0.0")).unwrap();
            if let Some(min) = min {
                v["modules"][0]["minKernel"] = serde_json::json!(min);
            }
            serde_json::from_value(v).unwrap()
        };
        assert_eq!(kernel_refused_by(&with(None), "0.12.1"), None);
        assert_eq!(kernel_refused_by(&with(Some("0.12.1")), "0.12.1"), None);
        assert_eq!(kernel_refused_by(&with(Some("0.12.0")), "0.12.1"), None);
        assert_eq!(kernel_refused_by(&with(Some("0.12.2")), "0.12.1"), Some(("0.12.2".into(), KERNEL_TOO_OLD)));
        assert_eq!(kernel_refused_by(&with(Some("0.13.0")), "0.12.10"), Some(("0.13.0".into(), KERNEL_TOO_OLD)));
        // a pre-release kernel counts as its release
        assert_eq!(kernel_refused_by(&with(Some("0.12.1")), "0.12.1-rc.1"), None);
        assert_eq!(kernel_refused_by(&with(Some(">=0.12.1")), "0.12.1"), Some((">=0.12.1".into(), "module.bad_part")));
        assert_eq!(kernel_refused_by(&with(Some("0.12")), "0.12.1"), Some(("0.12".into(), "module.bad_part")));
        assert_eq!(kernel_refused_by(&with(Some("01.2.3")), "0.12.1"), Some(("01.2.3".into(), "module.bad_part")));
        assert_eq!(
            kernel_refused_by(&with(Some("99999999999999999999.0.0")), "0.12.1"),
            Some(("99999999999999999999.0.0".into(), "module.bad_part"))
        );
        // a smallest version with a pre-release is ordered as SemVer against the whole kernel
        // version: 0.13.0-alpha.1 < 0.13.0-alpha.2 < 0.13.0
        let pre = Some("0.13.0-alpha.2");
        assert_eq!(kernel_refused_by(&with(pre), "0.13.0-alpha.1"), Some(("0.13.0-alpha.2".into(), KERNEL_TOO_OLD)));
        assert_eq!(kernel_refused_by(&with(pre), "0.13.0-alpha.2"), None);
        assert_eq!(kernel_refused_by(&with(pre), "0.13.0-alpha.3"), None);
        assert_eq!(kernel_refused_by(&with(pre), "0.13.0-alpha.10"), None, "numeric identifiers compare as numbers");
        assert_eq!(kernel_refused_by(&with(pre), "0.13.0-beta.1"), None);
        assert_eq!(kernel_refused_by(&with(pre), "0.13.0"), None);
        assert_eq!(kernel_refused_by(&with(pre), "0.13.1-alpha.1"), None);
        assert_eq!(kernel_refused_by(&with(pre), "0.12.9"), Some(("0.13.0-alpha.2".into(), KERNEL_TOO_OLD)));
        assert_eq!(kernel_refused_by(&with(pre), "0.13.0-alpha.2+abc"), None, "build metadata of the kernel does not count");
        assert_eq!(kernel_refused_by(&with(Some("0.13.0-alpha")), "0.13.0-alpha.1"), None, "fewer identifiers come first");
        // without a pre-release the smallest version is met by the pre-releases of its release
        assert_eq!(kernel_refused_by(&with(Some("0.13.0")), "0.13.0-alpha.1"), None);
        assert_eq!(kernel_refused_by(&with(Some("0.13.0-alpha.1234567890123456789")), "0.13.0"), None, "19 digits are read");
        for bad in [
            "0.13.0-",
            "0.13.0-alpha..1",
            "0.13.0-01",
            "0.13.0-rc_1",
            "0.13.0+build",
            "0.13.0-alpha+build",
            "0.13.0-alpha.12345678901234567890",
        ] {
            assert_eq!(kernel_refused_by(&with(Some(bad)), "0.13.0"), Some((bad.into(), "module.bad_part")), "{bad}");
        }
    }

    #[test]
    fn a_module_needing_a_kernel_feature_this_kernel_lacks_is_refused() {
        let with = |features: &[&str]| -> Catalog {
            let mut v: serde_json::Value = serde_json::from_str(&part("m", "1.0.0")).unwrap();
            if !features.is_empty() {
                v["modules"][0]["kernelFeatures"] = serde_json::json!(features);
            }
            serde_json::from_value(v).unwrap()
        };
        let have = &["module-list", "tenant-time"];
        assert_eq!(feature_missing_from(&with(&[]), have), None);
        assert_eq!(feature_missing_from(&with(&["tenant-time"]), have), None);
        assert_eq!(feature_missing_from(&with(&["tenant-time", "teleport"]), have), Some("teleport".into()));
        // the kernel's own list (GET /v1/version)
        assert_eq!(feature_missing(&with(&["module-transactions"])), None);
        assert_eq!(feature_missing(&with(&["no-such-feature"])), Some("no-such-feature".into()));
        // written back only when named
        assert!(serde_json::to_value(with(&[])).unwrap()["modules"][0].get("kernelFeatures").is_none());
        let mut files = Files::new();
        files.insert("module.json".into(), serde_json::to_vec(&with(&["no-such-feature"])).unwrap());
        let e = package_part(&files).unwrap_err().to_string();
        assert!(e.starts_with("module.kernel_feature_missing:") && e.contains("no-such-feature"), "{e}");
    }

    #[test]
    fn module_parts_this_kernel_cannot_read_or_needing_a_later_kernel_stay_out_and_the_start_goes_on() {
        let d = tmp("parts");
        let base = d.join("base.json");
        std::fs::write(&base, serde_json::json!({"format": 1, "modules": [], "types": [], "references": [], "textTypes": []}).to_string())
            .unwrap();
        let mods = d.join("modules");
        std::fs::create_dir_all(&mods).unwrap();
        let mut later: serde_json::Value = serde_json::from_str(&part("later", "1.0.0")).unwrap();
        later["modules"][0]["minKernel"] = serde_json::json!("99.0.0");
        later["modules"][0]["requires"] = serde_json::json!([]);
        std::fs::write(mods.join("later.json"), later.to_string()).unwrap();
        let mut odd: serde_json::Value = serde_json::from_str(&part("odd", "1.0.0")).unwrap();
        odd["modules"][0]["mandatory"] = serde_json::json!("always");
        std::fs::write(mods.join("odd.json"), odd.to_string()).unwrap();
        let mut dev: serde_json::Value = serde_json::from_str(&part("dev", "1.0.0")).unwrap();
        dev["modules"][0]["mandatory"] = serde_json::json!("development");
        dev["modules"][0]["developmentOnly"] = serde_json::json!(true);
        dev["modules"][0]["minKernel"] = serde_json::json!(KERNEL_VERSION.split(['-', '+']).next().unwrap());
        dev["modules"][0]["requires"] = serde_json::json!([]);
        std::fs::write(mods.join("dev.json"), dev.to_string()).unwrap();
        let mut needs: serde_json::Value = serde_json::from_str(&part("needs", "1.0.0")).unwrap();
        needs["modules"][0]["requires"] = serde_json::json!(["later"]);
        std::fs::write(mods.join("needs.json"), needs.to_string()).unwrap();
        let m = merged_catalog_checked(&base, Some(&mods), &|_, _, _| Verdict::Load).unwrap();
        // a damaged part (cut short) still stops the start, with its name
        let damaged = d.join("damaged");
        std::fs::create_dir_all(&damaged).unwrap();
        std::fs::write(damaged.join("cut.json"), &part("cut", "1.0.0")[..40]).unwrap();
        let e = merged_catalog_checked(&base, Some(&damaged), &|_, _, _| Verdict::Load).err().expect("a damaged part stops the start");
        assert!(format!("{e:#}").contains("cut.json"), "{e:#}");
        let out: Vec<(String, String)> = m.not_loaded.iter().map(|n| (n.name.clone(), n.error_id.clone())).collect();
        assert_eq!(
            out,
            vec![
                ("odd".into(), "module.bad_part".into()),
                ("later".into(), KERNEL_TOO_OLD.into()),
                ("needs".into(), KERNEL_TOO_OLD.into())
            ]
        );
        let loaded: Vec<&str> = m.catalog.modules.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(loaded, vec!["dev"]);
        assert_eq!(m.catalog.modules[0].mandatory, i3cm_core::catalog::Mandatory::Development);
        let _ = std::fs::remove_dir_all(&d);
    }

    fn entry(name: &str, version: &str) -> RegistryEntry {
        RegistryEntry {
            name: name.into(),
            version: version.into(),
            requires: vec![],
            sha256: String::new(),
            package: String::new(),
            signature: String::new(),
            key: None,
        }
    }

    #[test]
    fn the_newest_registry_entry_is_chosen_by_semver_not_by_text() {
        let newest = |list: &[&str]| {
            let entries: Vec<RegistryEntry> = list.iter().map(|v| entry("crm", v)).chain([entry("other", "9.0.0")]).collect();
            registry_entry(&entries, "crm", None).map(|e| e.version.clone())
        };
        assert_eq!(newest(&["0.9.0", "0.10.0"]).unwrap(), "0.10.0");
        assert_eq!(newest(&["0.10.0", "0.9.0"]).unwrap(), "0.10.0");
        // a pre-release is never the newest, also when it is above every release
        assert_eq!(newest(&["0.10.0-rc.2", "0.10.0", "0.10.0-rc.10"]).unwrap(), "0.10.0");
        assert_eq!(newest(&["0.10.0-rc.1", "0.9.0"]).unwrap(), "0.9.0");
        assert_eq!(newest(&["0.9.0", "1.0.0-beta+build.5", "0.10.0-rc.10"]).unwrap(), "0.9.0");
        let e = newest(&["0.10.0-alpha", "0.10.0-beta", "latest"]).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.starts_with("registry.only_prereleases:") && e.contains("0.10.0-alpha, 0.10.0-beta") && e.contains("name the version"),
            "{e}"
        );
        // an unreadable version is skipped for the newest, but can still be named
        assert_eq!(newest(&["latest", "0.2.0", "1.0"]).unwrap(), "0.2.0");
        let e = newest(&["latest", "1.0"]).unwrap_err();
        assert!(format!("{e:#}").starts_with("registry.bad_version:") && format!("{e:#}").contains("latest, 1.0"), "{e:#}");
        let entries = vec![entry("crm", "latest"), entry("crm", "0.9.0"), entry("crm", "0.10.0-rc.1")];
        assert_eq!(registry_entry(&entries, "crm", Some("latest")).unwrap().version, "latest");
        assert_eq!(registry_entry(&entries, "crm", Some("0.10.0-rc.1")).unwrap().version, "0.10.0-rc.1");
        assert!(format!("{:#}", registry_entry(&entries, "crm", Some("0.10.0")).unwrap_err()).contains("crm@0.10.0 not in the registry"));
        assert!(format!("{:#}", registry_entry(&entries, "none", None).unwrap_err()).contains("none not in the registry"));
    }

    #[test]
    fn the_registry_token_never_goes_out_over_plain_http() {
        let reg = "https://registry.example/registry.json";
        let tok = Some("secret");
        // https: sent to the registry's host, not to another one
        assert_eq!(bearer_for("https://registry.example/a.tar.gz", reg, tok).unwrap(), Some("secret"));
        assert_eq!(bearer_for("https://elsewhere.example/a.tar.gz", reg, tok).unwrap(), None);
        // plain http to the registry's host: refused, not sent
        let http = "http://registry.example/registry.json";
        let e = bearer_for(http, http, tok).unwrap_err();
        assert!(format!("{e:#}").starts_with("registry.insecure:"), "{e:#}");
        assert!(bearer_for("http://registry.example/a.tar.gz", reg, tok).is_err());
        // without a token plain http is fetched as before; a host the token never goes to is no matter
        assert_eq!(bearer_for(http, http, None).unwrap(), None);
        assert_eq!(bearer_for(http, http, Some("")).unwrap(), None);
        assert_eq!(bearer_for("http://elsewhere.example/a.tar.gz", reg, tok).unwrap(), None);
        // loopback (tests and local mirrors) may use plain http
        for local in ["http://127.0.0.1:8080/registry.json", "http://localhost/registry.json", "http://[::1]:9/registry.json"] {
            assert_eq!(bearer_for(local, local, tok).unwrap(), Some("secret"), "{local}");
        }
        // what a redirect of a request with the token may lead to
        assert!(token_transport_ok("https://objects.example/x"));
        assert!(token_transport_ok("http://127.0.0.2/x"));
        assert!(!token_transport_ok("http://objects.example/x"));
        assert!(!token_transport_ok("http://127.0.0.1.example/x"));
        assert!(!token_transport_ok("http://localhost.evil.com/x"));
        assert!(token_transport_ok("http://[::ffff:127.0.0.1]:8080/x"));
        assert!(!token_transport_ok("http://[::ffff:10.0.0.1]/x"));
    }

    /// A local server: `/r/<n>` redirects `n` times (to itself), `/hop/<host>/<path>` redirects to
    /// `http://<host>:<port>/<path>`, every other path answers `ok`. It records each request's
    /// host, path and `Authorization`.
    async fn redirect_server() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<(String, String, Option<String>)>>>) {
        use axum::http::{HeaderMap, StatusCode, Uri, header};
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = seen.clone();
        let app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let log = log.clone();
            async move {
                let text = |n: header::HeaderName| headers.get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
                let path = uri.path().to_string();
                log.lock().unwrap().push((text(header::HOST).unwrap_or_default(), path.clone(), text(header::AUTHORIZATION)));
                let to = |l: String| (StatusCode::FOUND, [(header::LOCATION, l)], String::new());
                if let Some(n) = path.strip_prefix("/r/").and_then(|n| n.parse::<usize>().ok()) {
                    return if n == 0 {
                        (StatusCode::OK, [(header::LOCATION, String::new())], "ok".into())
                    } else {
                        to(format!("/r/{}", n - 1))
                    };
                }
                if let Some((host, rest)) = path.strip_prefix("/hop/").and_then(|p| p.split_once('/')) {
                    return to(format!("http://{host}:{port}/{rest}"));
                }
                (StatusCode::OK, [(header::LOCATION, String::new())], "ok".into())
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (port, seen)
    }

    #[tokio::test]
    async fn the_registry_token_follows_redirects_only_to_its_own_hosts() {
        let (port, seen) = redirect_server().await;
        let reg = format!("http://127.0.0.1:{port}/registry.json");
        // registry host -> other host -> other host -> back to the registry host
        let src = format!("http://127.0.0.1:{port}/hop/localhost/hop/localhost/hop/127.0.0.1/pkg");
        assert_eq!(fetch_url(&src, &reg, Some("secret")).await.unwrap(), b"ok");
        let log = seen.lock().unwrap().clone();
        assert_eq!(log.len(), 4, "{log:?}");
        for (host, path, auth) in &log {
            let to_registry = host.starts_with("127.0.0.1:");
            assert_eq!(auth.as_deref(), to_registry.then_some("Bearer secret"), "{host}{path}: {log:?}");
        }
        assert!(log[1].0.starts_with("localhost:") && log[2].0.starts_with("localhost:"), "{log:?}");
        // at most 10 redirects
        assert_eq!(fetch_url(&format!("http://127.0.0.1:{port}/r/10"), &reg, None).await.unwrap(), b"ok");
        let e = fetch_url(&format!("http://127.0.0.1:{port}/r/11"), &reg, None).await.unwrap_err();
        assert!(format!("{e:#}").contains("more than 10 redirects"), "{e:#}");
        // a redirect to plain http on a host the token goes to, not loopback: refused before the request
        let e = fetch_url(&format!("http://127.0.0.1:{port}/hop/registry.example/x"), "http://registry.example/registry.json", Some("t"))
            .await
            .unwrap_err();
        assert!(format!("{e:#}").starts_with("registry.insecure:"), "{e:#}");
    }

    #[test]
    fn a_directory_that_cannot_be_written_is_reported_with_advice() {
        let e = ensure_writable(Path::new("/proc/i3cm-not-writable")).unwrap_err();
        assert!(format!("{e:#}").contains("mount a volume"), "{e:#}");
    }
}

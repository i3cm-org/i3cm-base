//! `i3cm studio load|save|status`: the declarative part of a module repository (the files below
//! `i3cm/`) and its copy in a development tenant, kept as `studio:ModuleSource` with parts
//! `studio:SourceFile` (path, content, hash of the disk state at the last load or save).
//!
//! There is no merging: `load` makes the tenant equal to the disk (one order), `save` makes the disk equal to
//! the tenant. Each refuses (unless `--force`) when it would throw away changes made on the other
//! side since the last load or save; git does versions, branches and merges.

use crate::api::Api;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const CONTAINER_TYPE: &str = "studio:ModuleSource";
pub const FILE_TYPE: &str = "studio:SourceFile";
pub const FILE_END: &str = "files";
pub const FILE_REFERENCE: &str = "studio:SourceFile.module";
pub const ROOM: &str = "studio";
/// Directory of the declarative part inside a module repository.
pub const SOURCE_DIR: &str = "i3cm";
/// Media type of the source files in the tenant.
const MEDIA_TYPE: &str = "text/plain";
/// The most bytes a file may have for an upload in one request.
const MAX_FILE: usize = 64 * 1024 * 1024;

/// Hex SHA-256 of some bytes.
pub fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The repository root: the first directory from `start` upwards that holds `i3cm/module.ts`.
pub fn find_repo(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        if d.join(SOURCE_DIR).join("module.ts").is_file() {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

/// The module name from `export const module = { name: "…", … }` in `module.ts`, read without
/// running the file.
pub fn module_name(module_ts: &str) -> Option<String> {
    let start = module_ts.find("export const module")?;
    let rest = &module_ts[start..];
    let open = rest.find('{')?;
    let body = &rest[open..rest[open..].find('}').map(|i| open + i)?];
    let at = body.find("name")?;
    let after = body[at + 4..].trim_start().strip_prefix(':')?.trim_start();
    let quote = after.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    let value = &after[1..];
    let end = value.find(quote)?;
    Some(value[..end].to_string()).filter(|s| !s.is_empty())
}

/// All files below `<repo>/i3cm/` as relative paths with `/` separators, without hidden files
/// and directories and without `node_modules`; sorted.
pub fn disk_files(repo: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let root = repo.join(SOURCE_DIR);
    let mut out = BTreeMap::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for e in entries {
            let e = e.map_err(|e| e.to_string())?;
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let p = e.path();
            let t = e.file_type().map_err(|e| e.to_string())?;
            if t.is_dir() {
                stack.push(p);
            } else if t.is_file() {
                let rel = p
                    .strip_prefix(&root)
                    .map_err(|e| e.to_string())?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(rel, std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?);
            }
        }
    }
    Ok(out)
}

/// A file as the tenant holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct TenantFile {
    pub id: String,
    pub path: String,
    pub content: Vec<u8>,
    /// Hash of the disk state at the last load or save (None: never synchronised).
    pub disk_hash: Option<String>,
}

/// State of one path, comparing tenant and disk with the hash of the last load or save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Same,
    ChangedInTenant,
    ChangedOnDisk,
    ChangedBoth,
    /// Only in the tenant: new there (`known` false) or deleted on disk since the last sync.
    OnlyTenant {
        known: bool,
    },
    /// Only on disk: new there (or deleted in the tenant; the tenant keeps no trace of that).
    OnlyDisk,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Same => "same",
            State::ChangedInTenant => "changed in tenant",
            State::ChangedOnDisk => "changed on disk",
            State::ChangedBoth => "changed on both sides",
            State::OnlyTenant { known: false } => "new in tenant",
            State::OnlyTenant { known: true } => "deleted on disk",
            State::OnlyDisk => "only on disk",
        }
    }
    /// `load` would throw away a change made in the tenant.
    pub fn blocks_load(self) -> bool {
        matches!(self, State::ChangedInTenant | State::ChangedBoth | State::OnlyTenant { known: false })
    }
    /// `save` would throw away a change made on disk.
    pub fn blocks_save(self) -> bool {
        matches!(self, State::ChangedOnDisk | State::ChangedBoth | State::OnlyDisk | State::OnlyTenant { known: true })
    }
}

/// State of every path that occurs on either side, sorted by path.
pub fn compare(tenant: &[TenantFile], disk: &BTreeMap<String, Vec<u8>>) -> Vec<(String, State)> {
    let by_path: BTreeMap<&str, &TenantFile> = tenant.iter().map(|f| (f.path.as_str(), f)).collect();
    let paths: BTreeSet<&str> = by_path.keys().copied().chain(disk.keys().map(|s| s.as_str())).collect();
    paths
        .into_iter()
        .map(|p| {
            let state = match (by_path.get(p), disk.get(p)) {
                (Some(t), Some(d)) => {
                    let (ht, hd) = (hash(&t.content), hash(d));
                    if ht == hd {
                        State::Same
                    } else {
                        match &t.disk_hash {
                            None => State::ChangedBoth,
                            Some(h0) => match (&ht != h0, &hd != h0) {
                                (true, false) => State::ChangedInTenant,
                                (false, true) => State::ChangedOnDisk,
                                _ => State::ChangedBoth,
                            },
                        }
                    }
                }
                (Some(t), None) => State::OnlyTenant { known: t.disk_hash.is_some() },
                (None, Some(_)) => State::OnlyDisk,
                (None, None) => unreachable!(),
            };
            (p.to_string(), state)
        })
        .collect()
}

/// Paths that stop `load` or `save` (without `--force`).
pub fn conflicts(states: &[(String, State)], for_load: bool) -> Vec<(String, State)> {
    states.iter().filter(|(_, s)| if for_load { s.blocks_load() } else { s.blocks_save() }).cloned().collect()
}

/// What `load` changes in the tenant.
#[derive(Debug, Default, PartialEq)]
pub struct LoadPlan {
    pub create: Vec<String>,
    pub update: Vec<String>,
    pub delete: Vec<String>,
}

pub fn plan_load(states: &[(String, State)]) -> LoadPlan {
    let mut p = LoadPlan::default();
    for (path, s) in states {
        match s {
            State::Same => {}
            State::OnlyDisk => p.create.push(path.clone()),
            State::OnlyTenant { .. } => p.delete.push(path.clone()),
            _ => p.update.push(path.clone()),
        }
    }
    p
}

/// What `save` changes on disk.
#[derive(Debug, Default, PartialEq)]
pub struct SavePlan {
    pub write: Vec<String>,
    pub delete: Vec<String>,
}

pub fn plan_save(states: &[(String, State)]) -> SavePlan {
    let mut p = SavePlan::default();
    for (path, s) in states {
        match s {
            State::Same => {}
            State::OnlyDisk => p.delete.push(path.clone()),
            _ => p.write.push(path.clone()),
        }
    }
    p
}

/// A path that is safe to write below `i3cm/`: relative, no `..`, no empty or hidden parts.
pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|c| !c.is_empty() && c != "." && c != ".." && !c.starts_with('.'))
}

/// Refuses to write `rel` below `root` when `root` or any existing part of the way, the file itself
/// included, is a symbolic link: a link could lead the write outside the repository.
pub fn no_symlinks(root: &Path, rel: &str) -> Result<(), String> {
    let mut at = root.to_path_buf();
    let check = |p: &Path| match std::fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_symlink() => Err(format!("{}: is a symbolic link; not written through it", p.display())),
        _ => Ok(()),
    };
    check(&at)?;
    for part in rel.split('/') {
        at.push(part);
        check(&at)?;
    }
    Ok(())
}

/// UTC time as RFC 3339 (seconds), from seconds since the Unix epoch.
pub fn rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // civil from days (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn now() -> String {
    rfc3339(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

/// `git describe --always --dirty` of the repository, if git is there.
fn revision(repo: &Path) -> Option<String> {
    let out = std::process::Command::new("git").arg("-C").arg(repo).args(["describe", "--always", "--dirty"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

fn attr<'a>(obj: &'a Value, ty: &str, name: &str) -> Option<&'a Value> {
    obj["parts"].as_array()?.iter().find(|p| p["type"] == ty).map(|p| &p["attributes"][name])
}

/// The module under development and its files, as the tenant holds them.
pub struct Remote {
    pub container: Option<String>,
    /// The first room of the container the caller may read (`rooms` of `GET /v1/objects/{id}`).
    pub room: Option<String>,
    pub files: Vec<TenantFile>,
}

/// Page size when reading the files of a module (reference ends are read by offset).
const PAGE: usize = 500;
const PAGE_STR: &str = "500";
/// At most this many pages (250,000 files): a server that ignored `offset` would answer the same
/// page forever.
const MAX_PAGES: usize = 500;

/// All items of a list read by offset, `page(offset)` giving one page of up to [`PAGE`] items.
/// The server leaves out items the caller cannot read, so a short page is not the last: reading
/// ends at an empty page, at a page that brings no new id, or after [`MAX_PAGES`] (an error).
/// Items are kept once per id.
pub fn read_pages(mut page: impl FnMut(usize) -> Result<Vec<Value>, String>) -> Result<Vec<Value>, String> {
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for n in 0..MAX_PAGES {
        let items = page(n * PAGE)?;
        let before = out.len();
        for item in items {
            let id = item["id"].as_str().unwrap_or_default().to_string();
            if seen.insert(id) {
                out.push(item);
            }
        }
        if out.len() == before {
            return Ok(out);
        }
    }
    Err(format!("more than {MAX_PAGES} pages of files; the server may ignore offset"))
}

fn fetch(api: &Api, name: &str) -> Result<Remote, String> {
    let list = api.get_json(&format!("/types/{CONTAINER_TYPE}/objects"), &[("attr", "name"), ("eq", name), ("limit", "2")])?;
    let Some(id) = list.as_array().and_then(|a| a.first()).and_then(|o| o["id"].as_str()).map(String::from) else {
        return Ok(Remote { container: None, room: None, files: vec![] });
    };
    let container = api.get_json(&format!("/objects/{id}"), &[])?;
    let room = container["rooms"].as_array().and_then(|r| r.first()).and_then(|r| r.as_str()).map(String::from);
    let ends = read_pages(|offset| {
        let offset = offset.to_string();
        let page = api.get_json(&format!("/objects/{id}/ends/{FILE_END}"), &[("limit", PAGE_STR), ("offset", &offset)])?;
        Ok(page.as_array().cloned().unwrap_or_default())
    })?;
    let mut files = vec![];
    for e in ends {
        let fid = e["id"].as_str().unwrap_or_default().to_string();
        let obj = api.get_json(&format!("/objects/{fid}"), &[])?;
        let path = attr(&obj, FILE_TYPE, "path").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let disk_hash = attr(&obj, FILE_TYPE, "diskHash").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
        let content = if obj["content"].is_null() { vec![] } else { api.get_bytes(&format!("/objects/{fid}/content"), &[])? };
        files.push(TenantFile { id: fid, path, content, disk_hash });
    }
    let mut seen = BTreeSet::new();
    for f in &files {
        if !seen.insert(f.path.as_str()) {
            return Err(format!("the tenant holds {} twice in module {name}; delete one in the studio", f.path));
        }
    }
    Ok(Remote { container: Some(id), room, files })
}

/// Whether a `.gitignore` already ignores `.i3cm/` (one of the four usual spellings on a line).
pub fn ignores_repo_dir(gitignore: &str) -> bool {
    gitignore.lines().any(|l| matches!(l.trim(), ".i3cm" | ".i3cm/" | "/.i3cm" | "/.i3cm/"))
}

/// The `.gitignore` with `.i3cm/` added, or `None` if it already ignores it.
pub fn with_repo_dir_ignored(gitignore: &str) -> Option<String> {
    if ignores_repo_dir(gitignore) {
        return None;
    }
    let mut t = gitignore.to_string();
    if !t.is_empty() && !t.ends_with('\n') {
        t.push('\n');
    }
    t.push_str(".i3cm/\n");
    Some(t)
}

/// Check the tenant behind the token (`GET /v1/me`): a development tenant, and the configured
/// one when the server reports its name.
pub fn check_tenant(me: &Value, tenant: &str) -> Result<(), String> {
    let t = &me["_tenant"];
    if let Some(name) = t["name"].as_str().filter(|n| *n != tenant) {
        return Err(format!("the token belongs to tenant {name}, not to {tenant}"));
    }
    // while the tenant is set up or brought to new module versions, the server does not say yet
    if t["development"].is_null() && t["syncing"].as_bool() == Some(true) {
        return Err(format!("tenant {tenant} is still being brought to the installed module versions; try again in a moment"));
    }
    if t["development"].as_bool() != Some(true) {
        return Err(format!("tenant {tenant} is not a development tenant"));
    }
    Ok(())
}

/// Repository, module name and the files on disk.
/// Repository root, module name, files below `i3cm/`.
type Local = (PathBuf, String, BTreeMap<String, Vec<u8>>);

fn local(start: &Path) -> Result<Local, String> {
    let repo = find_repo(start).ok_or_else(|| format!("no {SOURCE_DIR}/module.ts in {} or above", start.display()))?;
    let module_ts = std::fs::read_to_string(repo.join(SOURCE_DIR).join("module.ts")).map_err(|e| e.to_string())?;
    let name = module_name(&module_ts).ok_or("module.ts names no module (export const module = { name: \"…\" })")?;
    let files = disk_files(&repo)?;
    Ok((repo, name, files))
}

fn report(states: &[(String, State)]) {
    for (p, s) in states {
        println!("{:<22} {p}", s.label());
    }
}

fn refuse(what: &str, list: &[(String, State)]) -> Result<i32, String> {
    eprintln!("i3cm studio {what}: stopped, it would throw away these changes (use --force to go on):");
    for (p, s) in list {
        eprintln!("  {:<22} {p}", s.label());
    }
    Ok(3)
}

pub fn status(api: &Api, start: &Path) -> Result<i32, String> {
    let (_, name, disk) = local(start)?;
    let remote = fetch(api, &name)?;
    if remote.container.is_none() {
        println!("module {name} is not in the tenant yet (i3cm studio load)");
    }
    report(&compare(&remote.files, &disk));
    Ok(0)
}

/// The operations of `load`: the container if missing, new files with their link, contents of new
/// and changed files, deleted files, the hashes of the disk state, time and revision. One order,
/// all or nothing. `room` is the room of the module: a missing container and every new file are
/// created in it (without one, the server files them in the root room). `tickets` holds the pickup
/// ticket of each new and changed file, by path ([`upload`]).
#[allow(clippy::too_many_arguments)]
pub fn load_ops(
    name: &str,
    room: Option<&str>,
    remote: &Remote,
    disk: &BTreeMap<String, Vec<u8>>,
    plan: &LoadPlan,
    tickets: &BTreeMap<String, String>,
    now: &str,
    revision: Option<&str>,
) -> Vec<Value> {
    let mut ops = vec![];
    let container = match &remote.container {
        Some(id) => id.clone(),
        None => {
            let mut op = json!({"op": "create", "ref": "m", "types": {CONTAINER_TYPE: {"name": name}}});
            if let Some(room) = room {
                op["room"] = json!(room);
            }
            ops.push(op);
            "m".to_string()
        }
    };
    let mut ids: BTreeMap<&str, String> = remote.files.iter().map(|f| (f.path.as_str(), f.id.clone())).collect();
    for (i, p) in plan.create.iter().enumerate() {
        let r = format!("f{i}");
        let mut op = json!({"op": "create", "ref": r, "types": {FILE_TYPE: {"path": p}}});
        if let Some(room) = room {
            op["room"] = json!(room);
        }
        ops.push(op);
        ops.push(json!({"op": "link", "reference": FILE_REFERENCE, "from": r, "to": container}));
        ids.insert(p.as_str(), r);
    }
    for p in plan.create.iter().chain(plan.update.iter()) {
        let file_name = p.rsplit('/').next().unwrap_or(p);
        ops.push(json!({"op": "content", "id": ids[p.as_str()], "mediaType": MEDIA_TYPE, "filename": file_name, "ticket": tickets[p]}));
    }
    for p in &plan.delete {
        ops.push(json!({"op": "delete", "id": ids[p.as_str()]}));
    }
    for (p, b) in disk {
        ops.push(json!({"op": "update", "id": ids[p.as_str()], "types": {FILE_TYPE: {"diskHash": hash(b)}}}));
    }
    let mut values = json!({"loadedAt": now});
    if let Some(r) = revision {
        values["revision"] = json!(r);
    }
    ops.push(json!({"op": "update", "id": container, "types": {CONTAINER_TYPE: values}}));
    ops
}

/// The message of a failed order; with the way to look when its outcome is not known.
fn order_error(e: crate::api::OrderError) -> String {
    if e.uncertain { format!("{}; look with i3cm studio status before you repeat the command", e.message) } else { e.message }
}

/// The message of a refused `load`. When live references protect files it would delete
/// (`object.referenced`), it names them: file, type and id of the referring object, field. The server
/// lists only references the caller may read and says when there are others.
fn refusal(e: &crate::api::OrderError, files: &[TenantFile]) -> String {
    let Some(blockers) = e.params["blockers"].as_array().filter(|_| e.error_id.as_deref() == Some("object.referenced")) else {
        return e.message.clone();
    };
    let mut out = format!("{}; nothing was loaded", e.message);
    for b in blockers {
        let target = match b["target"].as_str() {
            Some(id) => files.iter().find(|f| f.id == id).map_or(id.to_string(), |f| format!("{SOURCE_DIR}/{}", f.path)),
            None => "an object you may not read".into(),
        };
        let [object, of_type, field] = ["object", "type", "field"].map(|k| b[k].as_str().unwrap_or("?"));
        out.push_str(&format!("\n  {target}: referred to by {of_type} {object} ({field})"));
    }
    let more = e.params["total"].as_u64().unwrap_or(0).saturating_sub(blockers.len() as u64);
    if more > 0 {
        let least = if e.params["total_capped"] == true { "at least " } else { "" };
        out.push_str(&format!("\n  and {least}{more} more references"));
    }
    if e.params["more_hidden"] == true {
        out.push_str(if blockers.is_empty() {
            "\n  referred to only by objects you may not read"
        } else {
            "\n  and references of objects you may not read"
        });
    }
    out.push_str("\nremove these references or keep the files, then load again");
    out
}

/// Give up the tickets of an order that did not go through, so that they stop counting against the
/// account's limits. Ends at the first failure (a server that does not answer would hold up the
/// message once per file); what is left expires after a day.
fn release(api: &Api, tickets: &BTreeMap<String, String>) {
    for t in tickets.values() {
        if api.release_ticket(t).is_err() {
            return;
        }
    }
}

/// Upload the files `paths` of `disk`, one request each; answers their pickup tickets by path. If one
/// fails, the tickets of the others are given up.
fn upload(api: &Api, disk: &BTreeMap<String, Vec<u8>>, paths: &[&String]) -> Result<BTreeMap<String, String>, String> {
    let mut tickets = BTreeMap::new();
    if paths.is_empty() {
        return Ok(tickets);
    }
    if let Some(p) = paths.iter().find(|p| disk[**p].len() > MAX_FILE) {
        return Err(format!("{SOURCE_DIR}/{p}: larger than 64 MiB, the most one upload takes; nothing was uploaded"));
    }
    let token = api.upload_token()?;
    for p in paths {
        let data = &disk[*p];
        match api.upload(&token, data, MEDIA_TYPE, &hash(data)) {
            Ok(t) => tickets.insert(p.to_string(), t),
            Err(e) => {
                release(api, &tickets);
                return Err(format!("{SOURCE_DIR}/{p}: {e}"));
            }
        };
    }
    Ok(tickets)
}

/// Make the tenant equal to the disk: the contents of new and changed files are uploaded first, then
/// one order writes everything.
pub fn load(api: &Api, start: &Path, force: bool) -> Result<i32, String> {
    let (repo, name, disk) = local(start)?;
    for p in disk.keys() {
        if !safe_path(p) {
            return Err(format!("unsafe file name below {SOURCE_DIR}/: {p}"));
        }
    }
    let remote = fetch(api, &name)?;
    let states = compare(&remote.files, &disk);
    let blocking = conflicts(&states, true);
    if !blocking.is_empty() && !force {
        return refuse("load", &blocking);
    }
    let plan = plan_load(&states);
    // The module's room: the first room of its container, else (a new container, or one in no
    // room the caller may read) the studio room.
    let room = match &remote.room {
        Some(r) => Some(r.clone()),
        None if remote.container.is_none() || !plan.create.is_empty() => api.get_json("/rooms", &[])?[ROOM].as_str().map(String::from),
        None => None,
    };
    let tickets = upload(api, &disk, &plan.create.iter().chain(&plan.update).collect::<Vec<_>>())?;
    let ops = load_ops(&name, room.as_deref(), &remote, &disk, &plan, &tickets, &now(), revision(&repo).as_deref());
    if let Err(e) = api.order(&ops) {
        if e.uncertain {
            // the tickets stay: the order may still use them
            return Err(order_error(e));
        }
        release(api, &tickets);
        return Err(refusal(&e, &remote.files));
    }
    println!("i3cm studio load: module {name}: {} new, {} changed, {} deleted", plan.create.len(), plan.update.len(), plan.delete.len());
    Ok(0)
}

/// Make the disk equal to the tenant; never touches anything outside `i3cm/`.
pub fn save(api: &Api, start: &Path, force: bool) -> Result<i32, String> {
    let (repo, name, disk) = local(start)?;
    let remote = fetch(api, &name)?;
    let Some(container) = remote.container.clone() else {
        return Err(format!("module {name} is not in the tenant (i3cm studio load first)"));
    };
    for f in &remote.files {
        if !safe_path(&f.path) {
            return Err(format!("unsafe file name in the tenant: {}", f.path));
        }
    }
    let states = compare(&remote.files, &disk);
    let blocking = conflicts(&states, false);
    if !blocking.is_empty() && !force {
        return refuse("save", &blocking);
    }
    let plan = plan_save(&states);
    let root = repo.join(SOURCE_DIR);
    let by_path: BTreeMap<&str, &TenantFile> = remote.files.iter().map(|f| (f.path.as_str(), f)).collect();
    // stage first: every new content goes to a hidden sibling; only when all are written are they
    // renamed into place and the deleted files removed, so a failing write changes nothing
    let staged: Vec<(PathBuf, PathBuf)> = plan
        .write
        .iter()
        .map(|p| {
            let target = root.join(p);
            let tmp = target
                .with_file_name(format!(".{}.i3cm-save", target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
            (tmp, target)
        })
        .collect();
    for p in plan.write.iter().chain(plan.delete.iter()) {
        no_symlinks(&repo, &format!("{SOURCE_DIR}/{p}"))?;
    }
    let written = (|| -> Result<(), String> {
        for ((tmp, target), p) in staged.iter().zip(&plan.write) {
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            std::fs::write(tmp, &by_path[p.as_str()].content).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        Ok(())
    })();
    if let Err(e) = written {
        for (tmp, _) in &staged {
            let _ = std::fs::remove_file(tmp);
        }
        return Err(e);
    }
    for (tmp, target) in &staged {
        std::fs::rename(tmp, target).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    for p in &plan.delete {
        let target = root.join(p);
        std::fs::remove_file(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    let mut ops: Vec<Value> =
        remote.files.iter().map(|f| json!({"op": "update", "id": f.id, "types": {FILE_TYPE: {"diskHash": hash(&f.content)}}})).collect();
    ops.push(json!({"op": "update", "id": container, "types": {CONTAINER_TYPE: {"savedAt": now()}}}));
    api.order(&ops).map_err(order_error)?;
    println!("i3cm studio save: module {name}: {} written, {} deleted", plan.write.len(), plan.delete.len());
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tf(path: &str, content: &str, disk_hash: Option<&str>) -> TenantFile {
        TenantFile {
            id: format!("id-{path}"),
            path: path.into(),
            content: content.as_bytes().to_vec(),
            disk_hash: disk_hash.map(|s| hash(s.as_bytes())),
        }
    }
    fn disk(files: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        files.iter().map(|(p, c)| (p.to_string(), c.as_bytes().to_vec())).collect()
    }

    #[test]
    fn module_name_is_read_without_running_the_file() {
        assert_eq!(module_name("import x;\nexport const module = { name: \"studio\", requires: [\"base\"] };").as_deref(), Some("studio"));
        assert_eq!(
            module_name("export const module = {\n  requires: ['base'],\n  name: 'dms', mandatory: true,\n};").as_deref(),
            Some("dms")
        );
        assert_eq!(module_name("export const rooms = [];"), None);
        assert_eq!(module_name("export const module = { name: \"\" };"), None);
    }

    #[test]
    fn the_six_states() {
        let t = vec![
            tf("same.ts", "a", Some("a")),
            tf("tenant.ts", "b2", Some("b")),
            tf("disk.ts", "c", Some("c")),
            tf("both.ts", "d2", Some("d")),
            tf("newtenant.ts", "e", None),
            tf("gone.ts", "f", Some("f")),
            tf("unsynced.ts", "g", None),
        ];
        let d =
            disk(&[("same.ts", "a"), ("tenant.ts", "b"), ("disk.ts", "c2"), ("both.ts", "d3"), ("newdisk.ts", "h"), ("unsynced.ts", "g2")]);
        let s: BTreeMap<String, State> = compare(&t, &d).into_iter().collect();
        assert_eq!(s["same.ts"], State::Same);
        assert_eq!(s["tenant.ts"], State::ChangedInTenant);
        assert_eq!(s["disk.ts"], State::ChangedOnDisk);
        assert_eq!(s["both.ts"], State::ChangedBoth);
        assert_eq!(s["newtenant.ts"], State::OnlyTenant { known: false });
        assert_eq!(s["gone.ts"], State::OnlyTenant { known: true });
        assert_eq!(s["newdisk.ts"], State::OnlyDisk);
        assert_eq!(s["unsynced.ts"], State::ChangedBoth, "different without a known common state counts as both");
        let names: Vec<String> = compare(&t, &d).into_iter().map(|(p, _)| p).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn load_and_save_refuse_what_they_would_throw_away() {
        let t =
            vec![tf("tenant.ts", "b2", Some("b")), tf("disk.ts", "c", Some("c")), tf("gone.ts", "f", Some("f")), tf("new.ts", "n", None)];
        let d = disk(&[("tenant.ts", "b"), ("disk.ts", "c2"), ("local.ts", "l")]);
        let states = compare(&t, &d);
        let load: Vec<String> = conflicts(&states, true).into_iter().map(|(p, _)| p).collect();
        let save: Vec<String> = conflicts(&states, false).into_iter().map(|(p, _)| p).collect();
        assert_eq!(load, ["new.ts", "tenant.ts"]);
        assert_eq!(save, ["disk.ts", "gone.ts", "local.ts"]);
    }

    #[test]
    fn plans() {
        let t = vec![tf("same.ts", "a", Some("a")), tf("changed.ts", "x", Some("y")), tf("onlytenant.ts", "o", Some("o"))];
        let d = disk(&[("same.ts", "a"), ("changed.ts", "y2"), ("onlydisk.ts", "n")]);
        let states = compare(&t, &d);
        assert_eq!(
            plan_load(&states),
            LoadPlan { create: vec!["onlydisk.ts".into()], update: vec!["changed.ts".into()], delete: vec!["onlytenant.ts".into()] }
        );
        assert_eq!(
            plan_save(&states),
            SavePlan { write: vec!["changed.ts".into(), "onlytenant.ts".into()], delete: vec!["onlydisk.ts".into()] }
        );
    }

    fn tickets(plan: &LoadPlan) -> BTreeMap<String, String> {
        plan.create.iter().chain(&plan.update).map(|p| (p.clone(), format!("tk_{p}"))).collect()
    }

    /// A server for one test: answers each request from `answer(request line, body)` and hands back
    /// what it was asked, as (request line, value of `Authorization`, body, `Idempotency-Key`).
    type Request = (String, String, String, String);
    type Asked = std::sync::Arc<std::sync::Mutex<Vec<Request>>>;
    fn stub(answer: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> (Api, Asked) {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", l.local_addr().unwrap());
        let asked = Asked::default();
        let log = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut first, mut auth, mut key, mut len) = (String::new(), String::new(), String::new(), 0);
                r.read_line(&mut first).unwrap();
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    let Some((k, v)) = h.trim_end().split_once(": ") else { break };
                    match k.to_ascii_lowercase().as_str() {
                        "authorization" => auth = v.into(),
                        "idempotency-key" => key = v.into(),
                        "content-length" => len = v.parse().unwrap(),
                        _ => {}
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let (first, body) = (first.trim_end_matches(" HTTP/1.1\r\n").to_string(), String::from_utf8(body).unwrap());
                log.lock().unwrap().push((first.clone(), auth, body.clone(), key));
                let (code, out) = answer(&first, &body);
                if code == 0 {
                    continue; // the connection breaks without an answer
                }
                write!(
                    s,
                    "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}",
                    out.len()
                )
                .unwrap();
            }
        });
        let c = crate::config::Config { server, token: "secret".into(), lang: "en".into(), ..Default::default() };
        (Api::new(&c), asked)
    }

    const TOKEN: &str = r#"{"token": "ut", "url": "https://public.example.org/upload/t1", "expires": "x"}"#;

    #[test]
    fn contents_are_uploaded_one_by_one_and_answered_with_tickets() {
        let (api, asked) = stub(|line, body| match line {
            "POST /v1/upload-tokens" => (200, TOKEN.into()),
            _ => (200, json!({ "ticket": format!("tk_{body}") }).to_string()),
        });
        let d = disk(&[("a.ts", "A"), ("b.ts", "B"), ("same.ts", "S")]);
        let t = upload(&api, &d, &[&"a.ts".to_string(), &"b.ts".to_string()]).unwrap();
        assert_eq!(t, BTreeMap::from([("a.ts".into(), "tk_A".into()), ("b.ts".into(), "tk_B".into())]));
        let asked = asked.lock().unwrap();
        // one token for all files; the uploads go to the configured server, not to the public address
        let line = |c: &str| format!("POST /upload/t1?single=1&mediaType=text%2Fplain&sha256={}", hash(c.as_bytes()));
        let lines: Vec<&str> = asked.iter().map(|a| a.0.as_str()).collect();
        assert_eq!(lines, ["POST /v1/upload-tokens", &line("A"), &line("B")]);
        assert_eq!((asked[0].1.as_str(), asked[1].1.as_str()), ("Bearer secret", "Upload ut"));
        drop(asked);
        // nothing to upload: no request at all
        let (api, asked) = stub(|_, _| (500, "{}".into()));
        assert!(upload(&api, &d, &[]).unwrap().is_empty());
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn an_upload_is_repeated_after_a_passing_error() {
        let answers = std::sync::Mutex::new(
            vec![(0, ""), (409, r#"{"error_id": "upload.too_many", "description": "too many"}"#), (200, r#"{"ticket": "tk_3"}"#)]
                .into_iter(),
        );
        let (api, asked) = stub(move |line, _| match line {
            "POST /v1/upload-tokens" => (200, TOKEN.into()),
            _ => answers.lock().unwrap().next().map_or((0, String::new()), |(c, b)| (c, b.to_string())),
        });
        let t = upload(&api, &disk(&[("a.ts", "A")]), &[&"a.ts".to_string()]).unwrap();
        assert_eq!(t["a.ts"], "tk_3");
        let asked = asked.lock().unwrap();
        // three attempts, the ticket of the last one
        assert_eq!(asked.len(), 4);
        assert!(asked[2..].iter().all(|a| (&a.0, &a.2) == (&asked[1].0, &asked[1].2)));
    }

    #[test]
    fn an_upload_that_keeps_failing_ends_and_gives_up_the_other_tickets() {
        for (code, body) in [(0, ""), (502, ""), (500, r#"{"error_id": "internal", "description": "internal error"}"#)] {
            let (api, asked) = stub(move |line, sent| match (line, sent) {
                ("POST /v1/upload-tokens", _) => (200, TOKEN.into()),
                ("POST /v1/tickets/release", _) => (200, r#"{"released": true}"#.into()),
                (_, "B") => (code, body.to_string()),
                _ => (200, json!({ "ticket": format!("tk_{sent}") }).to_string()),
            });
            let e = upload(&api, &disk(&[("a.ts", "A"), ("b.ts", "B")]), &[&"a.ts".to_string(), &"b.ts".to_string()]).unwrap_err();
            assert!(e.starts_with("i3cm/b.ts: "), "{e}");
            let asked = asked.lock().unwrap();
            assert_eq!(asked.iter().filter(|a| a.2 == "B").count(), 3, "{code}: two repeats in the tests");
            let last = asked.last().unwrap();
            assert_eq!((last.0.as_str(), last.2.as_str()), ("POST /v1/tickets/release", r#"{"ticket":"tk_A"}"#), "{code}");
        }
    }

    #[test]
    fn the_message_tells_a_running_order_from_a_busy_server() {
        let running = r#"{"error_id": "idempotency.in_progress", "description": "still running"}"#;
        let e = load_with_orders("msg-running", vec![(504, ""), (409, running), (409, running)]).0.unwrap_err();
        assert!(e.contains("the order is still running; wait"), "{e}");
        let retry = r#"{"error_id": "order.retry", "description": "repeat the order"}"#;
        let e = load_with_orders("msg-busy", vec![(409, retry); 3]).0.unwrap_err();
        assert!(e.contains("gave up repeating the order; it wrote nothing"), "{e}");
    }

    #[test]
    fn a_file_too_large_stops_before_the_first_upload() {
        let (api, asked) = stub(|_, _| (500, "{}".into()));
        let mut d = disk(&[("a.ts", "A")]);
        d.insert("b.ts".into(), vec![b' '; MAX_FILE + 1]);
        let e = upload(&api, &d, &[&"a.ts".to_string(), &"b.ts".to_string()]).unwrap_err();
        assert!(e.starts_with("i3cm/b.ts: larger than 64 MiB"), "{e}");
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failed_upload_gives_up_the_tickets_of_the_others() {
        let (api, asked) = stub(|line, body| match (line, body) {
            ("POST /v1/upload-tokens", _) => (200, TOKEN.into()),
            ("POST /v1/tickets/release", _) => (200, r#"{"released": true}"#.into()),
            (_, "B") => (409, r#"{"error_id": "upload.staging_full", "description": "full"}"#.into()),
            _ => (200, json!({ "ticket": format!("tk_{body}") }).to_string()),
        });
        let e = upload(&api, &disk(&[("a.ts", "A"), ("b.ts", "B")]), &[&"a.ts".to_string(), &"b.ts".to_string()]).unwrap_err();
        assert_eq!(e, "i3cm/b.ts: full (409 upload.staging_full)");
        let asked = asked.lock().unwrap();
        let last = asked.last().unwrap();
        assert_eq!((last.0.as_str(), last.2.as_str()), ("POST /v1/tickets/release", r#"{"ticket":"tk_A"}"#));
    }

    /// Status and body of an answer; status 0 breaks the connection.
    type Answer = (u16, &'static str);

    /// `load` of a new module with one file, against a server that answers its orders in turn.
    fn load_with_orders(dir: &str, orders: Vec<Answer>) -> (Result<i32, String>, Vec<Request>) {
        let base = std::env::temp_dir().join(format!("i3cm-studio-{dir}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("i3cm")).unwrap();
        std::fs::write(base.join("i3cm/module.ts"), "export const module = { name: \"demo\" };").unwrap();
        let orders = std::sync::Mutex::new(orders.into_iter());
        let (api, asked) = stub(move |line, _| match line {
            "POST /v1/upload-tokens" => (200, TOKEN.into()),
            "POST /v1/tickets/release" => (200, r#"{"released": true}"#.into()),
            "POST /v1/orders" => orders.lock().unwrap().next().map_or((0, String::new()), |(c, b)| (c, b.to_string())),
            l if l.starts_with("POST /upload/") => (200, r#"{"ticket": "tk_1"}"#.into()),
            "GET /v1/rooms" => (200, r#"{"studio": "r1"}"#.into()),
            _ => (200, "[]".into()), // no such module in the tenant yet
        });
        let r = load(&api, &base, false);
        std::fs::remove_dir_all(&base).unwrap();
        let asked = asked.lock().unwrap().clone();
        (r, asked)
    }

    #[test]
    fn a_refused_order_gives_up_its_tickets() {
        let (r, asked) = load_with_orders("refused", vec![(409, r#"{"error_id": "lock.held", "description": "locked"}"#)]);
        assert_eq!(r.unwrap_err(), "locked (409 lock.held)");
        let order = asked.iter().find(|a| a.0 == "POST /v1/orders").unwrap();
        assert!(order.2.contains(r#""ticket":"tk_1""#) && !order.2.contains("base64"), "{}", order.2);
        assert_eq!(asked.last().unwrap().0, "POST /v1/tickets/release");
    }

    #[test]
    fn a_load_refused_for_references_names_them() {
        let files = [tf("a.ts", "a", None), tf("b.ts", "b", None)];
        let said = |id: &str, params: Value| {
            let e = crate::api::OrderError { message: "M".into(), uncertain: false, error_id: Some(id.into()), params };
            refusal(&e, &files)
        };
        let task = |target: Value| json!({"object": "t1", "type": "tasks:Task", "field": "concerns", "target": target});
        const END: &str = "\nremove these references or keep the files, then load again";
        assert_eq!(
            said("object.referenced", json!({"blockers": [task(json!("id-a.ts"))], "total": 1, "more_hidden": false})),
            format!("M; nothing was loaded\n  i3cm/a.ts: referred to by tasks:Task t1 (concerns){END}")
        );
        // a target that is no file of the module, one the caller may not read, more than the server lists
        assert_eq!(
            said(
                "object.referenced",
                json!({"blockers": [task(json!("x")), task(Value::Null)], "total": 1000, "total_capped": true, "more_hidden": true})
            ),
            format!(
                "M; nothing was loaded\n  x: referred to by tasks:Task t1 (concerns)\n  an object you may not read: referred to by \
                 tasks:Task t1 (concerns)\n  and at least 998 more references\n  and references of objects you may not read{END}"
            )
        );
        // only references the caller may not read
        assert_eq!(
            said("object.referenced", json!({"blockers": [], "total": 0, "more_hidden": true})),
            format!("M; nothing was loaded\n  referred to only by objects you may not read{END}")
        );
        // other refusals, and a server that names nothing, keep their message
        assert_eq!(said("lock.held", json!({"blockers": []})), "M");
        assert_eq!(said("object.referenced", Value::Null), "M");
    }

    #[test]
    fn a_load_refused_for_references_gives_up_its_tickets_and_shows_them() {
        const REFERENCED: &str = r#"{"error_id": "object.referenced", "description": "live references", "params": {"blockers": [{"object": "t1", "type": "tasks:Task", "field": "concerns", "target": "f1"}], "total": 1, "more_hidden": false}}"#;
        let (r, asked) = load_with_orders("referenced", vec![(409, REFERENCED)]);
        let e = r.unwrap_err();
        assert!(e.starts_with("live references (409 object.referenced); nothing was loaded\n  f1: referred to by tasks:Task t1"), "{e}");
        assert_eq!(asked.last().unwrap().0, "POST /v1/tickets/release");
    }

    #[test]
    fn an_order_with_an_unknown_outcome_is_repeated_with_its_key_and_not_called_failed() {
        const RUNNING: &str = r#"{"error_id": "idempotency.in_progress", "description": "still running"}"#;
        const SYNCING: &str = r#"{"error_id": "tenant.syncing", "description": "syncing"}"#;
        const DENIED: &str = r#"{"error_id": "auth.invalid", "description": "denied"}"#;
        const INTERNAL: &str = r#"{"error_id": "internal", "description": "internal error"}"#;
        const CONFLICT: &str = r#"{"error_id": "idempotency.conflict", "description": "other body"}"#;
        const RETRY: &str = r#"{"error_id": "order.retry", "description": "repeat the order"}"#;
        const BUSY: &str = r#"{"error_id": "tenant.busy", "description": "busy"}"#;
        const LOCKED: &str = r#"{"error_id": "lock.held", "description": "locked"}"#;
        // the answers in turn (0: the connection breaks); the result: done, refused or not known
        let cases: [(&str, Vec<Answer>, &str); 20] = [
            ("answered-again", vec![(0, ""), (200, "{}")], "done"),
            ("gateway-timeout", vec![(504, "<html>"), (409, RUNNING), (200, "{}")], "done"),
            ("no-answer", vec![(0, ""), (0, ""), (0, "")], "not known"),
            ("gateway-only", vec![(502, ""), (504, ""), (502, "")], "not known"),
            ("still-running", vec![(504, ""), (409, RUNNING), (409, RUNNING)], "not known"),
            ("internal", vec![(500, INTERNAL), (200, "{}")], "done"),
            ("unreadable", vec![(200, "<html>"), (200, "{}")], "done"),
            ("conflict", vec![(0, ""), (409, CONFLICT), (409, CONFLICT)], "not known"),
            // the server asks to repeat: same key, same tickets
            ("retry", vec![(409, RETRY), (409, BUSY), (200, "{}")], "done"),
            ("retry-only", vec![(409, RETRY), (409, RETRY), (409, RETRY)], "refused"),
            ("lost-then-retry", vec![(0, ""), (409, RETRY), (409, RETRY)], "not known"),
            ("lost-retry-denied", vec![(0, ""), (409, RETRY), (401, DENIED)], "not known"),
            ("lost-retry-refused", vec![(0, ""), (409, RETRY), (409, LOCKED)], "refused"),
            ("lost-then-busy", vec![(0, ""), (409, BUSY), (409, BUSY)], "not known"),
            // these answers come before the server looks at the key
            ("syncing", vec![(0, ""), (503, SYNCING), (503, SYNCING)], "not known"),
            ("denied", vec![(0, ""), (401, DENIED), (401, DENIED)], "not known"),
            // the repeat ran and was refused: nothing was written
            ("refused-again", vec![(0, ""), (409, LOCKED)], "refused"),
            ("denied-at-once", vec![(401, DENIED)], "refused"),
            // a proxy that lets no order through
            ("too-large", vec![(413, "<html>")], "refused"),
            ("too-many", vec![(0, ""), (429, ""), (429, "")], "not known"),
        ];
        for (name, answers, want) in cases {
            let n = answers.len();
            let (r, asked) = load_with_orders(name, answers);
            let orders: Vec<&Request> = asked.iter().filter(|a| a.0 == "POST /v1/orders").collect();
            assert_eq!(orders.len(), n, "{name}");
            assert!(
                !orders[0].3.is_empty() && orders.iter().all(|o| (&o.2, &o.3) == (&orders[0].2, &orders[0].3)),
                "{name}: same key and body"
            );
            let released = asked.iter().any(|a| a.0 == "POST /v1/tickets/release");
            let got = match &r {
                Ok(_) => "done",
                Err(e) if e.contains("look with i3cm studio status") => "not known",
                Err(_) => "refused",
            };
            assert_eq!((got, released), (want, want == "refused"), "{name}: {r:?}");
        }
    }

    #[test]
    fn an_order_that_was_never_sent_failed() {
        let server = "http://127.0.0.1:1".to_string(); // nobody listens there
        let api = Api::new(&crate::config::Config { server, ..Default::default() });
        let e = api.order(&[]).unwrap_err();
        assert!(!e.uncertain && e.message.starts_with("server not reachable"), "{e:?}");
    }

    #[test]
    fn load_is_one_order_with_contents() {
        let remote = Remote { container: None, room: None, files: vec![tf("old.ts", "o", Some("o")), tf("changed.ts", "x", Some("x"))] };
        let d = disk(&[("changed.ts", "y"), ("module.ts", "export const module = { name: \"demo\" };")]);
        let plan = plan_load(&compare(&remote.files, &d));
        let ops = load_ops("demo", Some("room-1"), &remote, &d, &plan, &tickets(&plan), "2026-11-27T00:00:00Z", Some("v1-2-gabc"));
        let kinds: Vec<String> =
            ops.iter().map(|o| format!("{}:{}", o["op"].as_str().unwrap(), o["id"].as_str().or(o["ref"].as_str()).unwrap_or(""))).collect();
        assert_eq!(
            kinds,
            [
                "create:m",
                "create:f0",
                "link:",
                "content:f0",
                "content:id-changed.ts",
                "delete:id-old.ts",
                "update:id-changed.ts",
                "update:f0",
                "update:m",
            ]
        );
        assert_eq!(ops[0]["room"], "room-1");
        assert_eq!(ops[1]["types"][FILE_TYPE]["path"], "module.ts");
        assert_eq!(ops[1]["room"], "room-1");
        assert_eq!(ops[2]["to"], "m");
        assert_eq!(ops[3]["filename"], "module.ts");
        assert_eq!((&ops[3]["ticket"], &ops[4]["ticket"]), (&json!("tk_module.ts"), &json!("tk_changed.ts")));
        assert!(ops.iter().all(|o| o.get("base64").is_none()), "no content inside the order");
        assert_eq!(ops[6]["types"][FILE_TYPE]["diskHash"], hash(b"y"));
        assert_eq!(ops[8]["types"][CONTAINER_TYPE]["revision"], "v1-2-gabc");
    }

    #[test]
    fn new_files_of_an_existing_module_go_into_its_room() {
        let remote = Remote { container: Some("c1".into()), room: Some("room-2".into()), files: vec![tf("changed.ts", "x", Some("x"))] };
        let d = disk(&[("changed.ts", "y"), ("new.ts", "n")]);
        let plan = plan_load(&compare(&remote.files, &d));
        let ops = load_ops("demo", remote.room.as_deref(), &remote, &d, &plan, &tickets(&plan), "2026-11-27T00:00:00Z", None);
        let creates: Vec<&Value> = ops.iter().filter(|o| o["op"] == "create").collect();
        assert_eq!(creates.len(), 1);
        assert_eq!(creates[0]["types"][FILE_TYPE]["path"], "new.ts");
        assert_eq!(creates[0]["room"], "room-2");
        assert!(ops.iter().filter(|o| o["op"] != "create").all(|o| o.get("room").is_none()));
        assert_eq!(ops.iter().find(|o| o["op"] == "link").unwrap()["to"], "c1");
    }

    #[test]
    fn pages_end_on_empty_or_repeated_pages_and_keep_each_id_once() {
        use serde_json::json;
        let item = |i: usize| json!({ "id": format!("f{i}") });
        // short pages (unreadable ends left out) do not end reading; the empty page does
        let mut asked = vec![];
        let got = read_pages(|o| {
            asked.push(o);
            Ok(match o {
                0 => (0..499).map(item).collect(),
                500 => (500..520).map(item).collect(),
                _ => vec![],
            })
        })
        .unwrap();
        assert_eq!((got.len(), asked), (519, vec![0, 500, 1000]));
        // a server that ignores offset: the second page brings nothing new
        let got = read_pages(|_| Ok((0..500).map(item).collect())).unwrap();
        assert_eq!(got.len(), 500);
        // overlapping pages: each id once
        let got = read_pages(|o| {
            Ok(match o {
                0 => (0..500).map(item).collect(),
                500 => (499..600).map(item).collect(),
                _ => vec![],
            })
        })
        .unwrap();
        assert_eq!(got.len(), 600);
        // a server that answers new ids forever stops at the limit
        assert!(read_pages(|o| Ok(vec![item(o)])).unwrap_err().contains("pages"));
    }

    #[test]
    fn writes_refuse_symbolic_links() {
        let base = std::env::temp_dir().join(format!("i3cm-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("repo/i3cm")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), base.join("repo/i3cm/types")).unwrap();
        assert!(no_symlinks(&base.join("repo"), "i3cm/module.ts").is_ok());
        assert!(no_symlinks(&base.join("repo"), "i3cm/types/a.ts").unwrap_err().contains("symbolic link"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn safe_paths_only() {
        assert!(safe_path("types/x.ts"));
        assert!(safe_path("module.ts"));
        for bad in ["", "/etc/passwd", "../x", "a/../b", "a//b", ".hidden", "a/.git/config", "a\\b", "./x"] {
            assert!(!safe_path(bad), "{bad}");
        }
    }

    #[test]
    fn time_format() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_795_740_000), "2026-11-27T00:40:00Z");
    }

    #[test]
    fn repo_and_files_on_disk() {
        let base = std::env::temp_dir().join(format!("i3cm-studio-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("i3cm/types")).unwrap();
        std::fs::create_dir_all(base.join("i3cm/.cache")).unwrap();
        std::fs::create_dir_all(base.join("i3cm/node_modules/x")).unwrap();
        std::fs::create_dir_all(base.join("ops/src")).unwrap();
        std::fs::write(base.join("i3cm/module.ts"), "export const module = { name: \"demo\" };").unwrap();
        std::fs::write(base.join("i3cm/types/a.ts"), "class A {}").unwrap();
        std::fs::write(base.join("i3cm/.cache/x"), "no").unwrap();
        std::fs::write(base.join("i3cm/node_modules/x/y.js"), "no").unwrap();
        std::fs::write(base.join("ops/src/lib.rs"), "no").unwrap();
        assert_eq!(find_repo(&base.join("ops/src")).as_deref(), Some(base.as_path()));
        let files = disk_files(&base).unwrap();
        assert_eq!(files.keys().cloned().collect::<Vec<_>>(), ["module.ts", "types/a.ts"]);
        assert_eq!(find_repo(Path::new("/")), None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn gitignore_gets_the_repository_directory_once() {
        assert_eq!(with_repo_dir_ignored("").as_deref(), Some(".i3cm/\n"));
        assert_eq!(with_repo_dir_ignored("target/").as_deref(), Some("target/\n.i3cm/\n"));
        assert_eq!(with_repo_dir_ignored("target/\n").as_deref(), Some("target/\n.i3cm/\n"));
        for has in [".i3cm", ".i3cm/", "/.i3cm", "/.i3cm/", "x\n  .i3cm/  \ny"] {
            assert_eq!(with_repo_dir_ignored(has), None, "{has:?}");
        }
        assert!(with_repo_dir_ignored("# .i3cm/\n").is_some(), "a comment does not count");
    }

    #[test]
    fn the_tenant_behind_the_token() {
        let me = |name: Option<&str>, dev: bool| json!({"_tenant": {"id": "x", "name": name, "development": dev}});
        assert!(check_tenant(&me(Some("dev"), true), "dev").is_ok());
        assert!(check_tenant(&me(Some("prod"), true), "dev").unwrap_err().contains("belongs to tenant prod"));
        assert!(check_tenant(&me(Some("dev"), false), "dev").unwrap_err().contains("not a development tenant"));
        assert!(check_tenant(&json!({"_tenant": {"development": true}}), "dev").is_ok(), "older servers report no name");
        // while the tenant is set up, the server names it but does not say what it is
        let e = check_tenant(&json!({"_tenant": {"id": "x", "name": "dev", "syncing": true}}), "dev").unwrap_err();
        assert!(e.contains("still being brought to the installed module versions"), "{e}");
        let e = check_tenant(&json!({"_tenant": {"id": "x", "name": "prod", "syncing": true}}), "dev").unwrap_err();
        assert!(e.contains("belongs to tenant prod"), "{e}");
    }

    #[test]
    fn hash_is_sha256_hex() {
        assert_eq!(hash(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}

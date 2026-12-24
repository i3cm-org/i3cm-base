//! The FUSE driver. It shows the API faithfully: a directory lists exactly the
//! children from `children` (a node as `<name>/` plus its index `<name>.md`, a file as `<name>`),
//! a file holds exactly the bytes from `file` or `index`, and `stat` matches. Directories are
//! fetched completely (paged internally) and the files of a directory are read in one request,
//! so a recursive reader costs requests per directory, not per file.
//!
//! Writing: a written file is buffered and sent when the last handle that opened it for writing
//! is released, or earlier on `fsync`. A `flush` (every `close`, also of a duplicated descriptor)
//! sends nothing: a shell's `echo x > f` closes a duplicate before it writes. `O_TRUNC` comes with
//! the open (atomic `O_TRUNC`, required at mount), so opening with it never sends an empty file
//! on its own; only `truncate` by path with no write handle open is sent at once. Each send is
//! one order on the server, so rights and checks apply as always. A rejected send returns `EIO`
//! to `fsync` (the kernel does not pass the answer to `release` on to the program, so `close`
//! reports nothing), and the server's message is kept in `/.i3cm-errors`. A new file in a folder
//! whose view declares `dropType` creates an object at its first send; later sends write that
//! object's file. Buffers still unsent at unmount are sent then.
//!
//! Installing: `/_registry/<name>/` lists what the operator offers, a file per version and
//! `latest`; `/_installed/<name>` is an install of the tenant. `mv _registry/<m> _installed/<m>`
//! installs the newest version (`_installed/<m>@<version>`, or moving a version's file, a given
//! one), `rm _installed/<m>` takes an install back. Each is one request; a refusal lands in
//! `/.i3cm-errors`.

use crate::api::{Api, Child};
use fuser::{
    Errno, FileAttr, FileHandle, FileType, FopenFlags, Generation, INodeNo, OpenFlags, ReplyAttr, ReplyData, ReplyDirectory, ReplyEntry,
    ReplyOpen, Request,
};
use i3cm_tools::{Named, Slot, fs_name, project};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Directory node ids live above the inode numbers of the server (< 2^53).
const DIR_BASE: u64 = 1 << 60;
/// Read files of a directory together up to this size each and in total.
const BATCH_FILE: u64 = 1 << 20;
const BATCH_TOTAL: u64 = 16 << 20;
/// The error log at the root of the mount.
const ERR_INO: u64 = 2;
const ERR_NAME: &str = ".i3cm-errors";
/// Inodes of files created in this mount but not yet sent.
const NEW_BASE: u64 = 1 << 59;
/// `/_registry` and `/_installed` at the root of the mount.
const REG_INO: u64 = 3;
const INST_INO: u64 = 4;
const REG_NAME: &str = "_registry";
const INST_NAME: &str = "_installed";
/// File handle of a write handle (read handles are 0).
const WRITE_FH: u64 = 1;

#[derive(Debug, Clone)]
enum Kind {
    Root,
    Dir {
        aspect: String,
        node: String,
    },
    File {
        aspect: String,
        node: String,
        name: String,
    },
    Index {
        aspect: String,
        node: String,
        dir: String,
    },
    /// The content of an object created here by a drop: read and written through the object
    /// itself, since the view need not show it under the dropped name.
    Content {
        id: String,
        name: String,
    },
    /// Created here, sent at the last release (drop into a folder).
    New {
        aspect: String,
        folder: String,
        name: String,
    },
    Errors,
    /// `/_registry`, `/_registry/<name>`, `/_installed`.
    Registry,
    RegistryName {
        name: String,
    },
    Installed,
    /// A version of an entry (`version` none for `latest`), or an install: its JSON.
    Offer {
        name: String,
        version: Option<String>,
        body: Arc<Vec<u8>>,
    },
    Install {
        id: String,
        body: Arc<Vec<u8>>,
    },
}

/// A file being written. It lives while write handles are open and holds the bytes written so far.
#[derive(Default)]
struct WBuf {
    data: Vec<u8>,
    dirty: bool,
    /// Open write handles.
    opens: u32,
    /// Counts changes: a send marks the buffer clean only if nothing changed while it ran.
    changes: u64,
    /// A new file whose object exists already (an earlier send created it): it keeps its name in
    /// the folder until its last release.
    created: bool,
}

#[derive(Debug, Clone)]
struct Ino {
    kind: Kind,
    dir: bool,
    size: u64,
    nlink: u32,
    mtime: SystemTime,
    /// Directory the entry was last seen in (for reading a directory's files together).
    parent: u64,
    /// Path of a directory (gives it a stable node id).
    path: String,
}

#[derive(Default)]
struct State {
    inodes: HashMap<u64, Ino>,
    dir_ids: HashMap<String, u64>,
    next_dir: u64,
    listings: HashMap<u64, (Instant, Vec<(String, u64)>)>,
    data: HashMap<u64, (Instant, Arc<Vec<u8>>)>,
    wbuf: HashMap<u64, WBuf>,
    errors: Vec<String>,
    next_new: u64,
}

pub struct Fs {
    api: Api,
    ttl: Duration,
    uid: u32,
    gid: u32,
    started: SystemTime,
    st: Mutex<State>,
    /// One send at a time per file: two sends of one file must not overtake each other.
    sending: Mutex<HashMap<u64, Arc<Mutex<()>>>>,
}

fn time(s: &Option<String>, default: SystemTime) -> SystemTime {
    s.as_deref().and_then(chrono_like_parse).map(|secs| UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64)).unwrap_or(default)
}

/// Seconds of an RFC 3339 time `YYYY-MM-DDTHH:MM:SS[.f](Z|±HH:MM)`.
fn chrono_like_parse(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let (y, mo, d) = (n(&t[0..4])?, n(&t[5..7])?, n(&t[8..10])?);
    let (h, mi, s) = (n(&t[11..13])?, n(&t[14..16])?, n(&t[17..19])?);
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut secs = days * 86400 + h * 3600 + mi * 60 + s;
    let rest = &t[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(off) = rest.get(0..6).filter(|o| o.starts_with('+') || o.starts_with('-')) {
        let sign = if off.starts_with('-') { -1 } else { 1 };
        secs -= sign * (n(&off[1..3])? * 3600 + n(&off[4..6])? * 60);
    }
    Some(secs)
}

impl Fs {
    pub fn new(api: Api, ttl: Duration) -> Fs {
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        let mut st = State { next_dir: DIR_BASE, next_new: NEW_BASE, ..Default::default() };
        st.inodes.insert(1, Ino { kind: Kind::Root, dir: true, size: 0, nlink: 1, mtime: SystemTime::now(), parent: 1, path: "/".into() });
        Fs { api, ttl, uid, gid, started: SystemTime::now(), st: Mutex::new(st), sending: Mutex::default() }
    }

    fn attr(&self, id: u64, i: &Ino) -> FileAttr {
        FileAttr {
            ino: INodeNo(id),
            size: i.size,
            blocks: i.size.div_ceil(512),
            atime: i.mtime,
            mtime: i.mtime,
            ctime: i.mtime,
            crtime: i.mtime,
            kind: if i.dir { FileType::Directory } else { FileType::RegularFile },
            perm: if i.dir {
                0o755
            } else if matches!(i.kind, Kind::Errors) {
                0o444
            } else {
                0o644
            },
            nlink: i.nlink,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    fn dir_id(st: &mut State, path: &str) -> u64 {
        if let Some(id) = st.dir_ids.get(path) {
            return *id;
        }
        st.next_dir += 1;
        let id = st.next_dir;
        st.dir_ids.insert(path.to_string(), id);
        id
    }

    fn child_path(parent: &str, name: &str) -> String {
        if parent == "/" { format!("/{name}") } else { format!("{parent}/{name}") }
    }

    /// Register the entries of a listing and return (name, node id).
    fn register(&self, st: &mut State, parent: u64, ppath: &str, aspect: &str, children: &[Child]) -> Vec<(String, u64)> {
        let named: Vec<Named> =
            children.iter().map(|c| Named { name: &c.name, file: c.file, fallback: c.fallback_name.as_deref(), key: &c.node }).collect();
        let entries = project(&named);
        let mut out = vec![];
        for (name, slot) in entries.iter().cloned() {
            let (id, ino) = match slot {
                Slot::Dir(i) => {
                    let c = &children[i];
                    let path = Self::child_path(ppath, &name);
                    let id = Self::dir_id(st, &path);
                    (
                        id,
                        Ino {
                            kind: Kind::Dir { aspect: aspect.into(), node: c.node.clone() },
                            dir: true,
                            size: 0,
                            nlink: 1,
                            mtime: time(&c.changed_at, self.started),
                            parent,
                            path,
                        },
                    )
                }
                Slot::Index(i) => {
                    let c = &children[i];
                    let obj = c.id.is_some() && c.node.starts_with("o:");
                    let dir = i3cm_tools::dir_name(&entries, i).unwrap_or(&c.name).to_string();
                    // under another name than the server assumed, the index links differ: own inode
                    let id = if dir == c.name {
                        c.ino.unwrap_or_else(|| i3cm_tools::ino(&["i", aspect, &c.node]))
                    } else {
                        i3cm_tools::ino(&["i", aspect, &c.node, &dir])
                    };
                    let kind = Kind::Index { aspect: aspect.into(), node: c.node.clone(), dir };
                    (
                        id,
                        Ino {
                            kind,
                            dir: false,
                            size: c.size.unwrap_or(0),
                            nlink: if obj { 2 } else { 1 },
                            mtime: time(&c.changed_at, self.started),
                            parent,
                            path: String::new(),
                        },
                    )
                }
                Slot::File(i) => {
                    let c = &children[i];
                    let id = c.ino.unwrap_or_else(|| i3cm_tools::ino(&["f", aspect, &c.node, &c.display_name]));
                    let kind = Kind::File { aspect: aspect.into(), node: c.node.clone(), name: c.display_name.clone() };
                    (
                        id,
                        Ino {
                            kind,
                            dir: false,
                            size: c.size.unwrap_or(0),
                            nlink: 2,
                            mtime: time(&c.changed_at, self.started),
                            parent,
                            path: String::new(),
                        },
                    )
                }
            };
            st.inodes.insert(id, ino);
            out.push((name, id));
        }
        out
    }

    /// The (cached) listing of a directory.
    fn listing(&self, dir: u64) -> Result<Vec<(String, u64)>, Errno> {
        let (kind, path) = {
            let st = self.st.lock().unwrap();
            if let Some((t, l)) = st.listings.get(&dir)
                && t.elapsed() < self.ttl
            {
                return Ok(l.clone());
            }
            let i = st.inodes.get(&dir).ok_or(Errno::ENOENT)?;
            if !i.dir {
                return Err(Errno::ENOTDIR);
            }
            (i.kind.clone(), i.path.clone())
        };
        let list = match kind {
            Kind::Root => {
                let aspects = self.api.aspects().map_err(|_| Errno::EIO)?;
                let mut st = self.st.lock().unwrap();
                let mut out = vec![];
                for a in aspects {
                    let name = a["name"].as_str().unwrap_or_default().to_string();
                    let fname = fs_name(&name);
                    let path = Self::child_path("/", &fname);
                    let id = Self::dir_id(&mut st, &path);
                    st.inodes.insert(
                        id,
                        Ino {
                            kind: Kind::Dir { aspect: name.clone(), node: String::new() },
                            dir: true,
                            size: 0,
                            nlink: 1,
                            mtime: self.started,
                            parent: 1,
                            path,
                        },
                    );
                    out.push((fname.clone(), id));
                    let iid = a["ino"].as_u64().unwrap_or_else(|| i3cm_tools::ino(&["i", &name, ""]));
                    let kind = Kind::Index { aspect: name, node: String::new(), dir: fname.clone() };
                    st.inodes.insert(
                        iid,
                        Ino {
                            kind,
                            dir: false,
                            size: a["size"].as_u64().unwrap_or(0),
                            nlink: 1,
                            mtime: self.started,
                            parent: 1,
                            path: String::new(),
                        },
                    );
                    out.push((format!("{fname}.md"), iid));
                }
                for (id, name, kind) in [(REG_INO, REG_NAME, Kind::Registry), (INST_INO, INST_NAME, Kind::Installed)] {
                    st.inodes
                        .insert(id, Ino { kind, dir: true, size: 0, nlink: 1, mtime: self.started, parent: 1, path: format!("/{name}") });
                    out.push((name.to_string(), id));
                }
                if !st.errors.is_empty() {
                    let size = st.errors.iter().map(|e| e.len() as u64 + 1).sum();
                    st.inodes.insert(
                        ERR_INO,
                        Ino { kind: Kind::Errors, dir: false, size, nlink: 1, mtime: SystemTime::now(), parent: 1, path: String::new() },
                    );
                    out.push((ERR_NAME.into(), ERR_INO));
                }
                st.listings.insert(dir, (Instant::now(), out.clone()));
                out
            }
            Kind::Dir { aspect, node } => {
                let children = self.api.children(&aspect, &node).map_err(|_| Errno::EIO)?;
                let out = {
                    let mut st = self.st.lock().unwrap();
                    let out = self.register(&mut st, dir, &path, &aspect, &children);
                    st.listings.insert(dir, (Instant::now(), out.clone()));
                    out
                };
                self.fetch_renamed_indexes(&aspect, &children, &out);
                out
            }
            Kind::Registry | Kind::RegistryName { .. } | Kind::Installed => {
                let out = self.install_listing(dir, &kind, &path)?;
                self.st.lock().unwrap().listings.insert(dir, (Instant::now(), out.clone()));
                out
            }
            _ => return Err(Errno::ENOTDIR),
        };
        Ok(list)
    }

    /// `/_id/<id>` and `/_id/<id>.md`: the entry of `_id` lists nothing but reaches every object.
    fn by_id(&self, parent: u64, name: &str) -> Option<u64> {
        let (u, index) = match name.strip_suffix(".md") {
            Some(u) => (u, true),
            None => (name, false),
        };
        if u.len() != 36 || !u.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            return None;
        }
        let node = format!("o:{u}");
        let c = self.api.entry("_id", &node, u).ok()?;
        let mut st = self.st.lock().unwrap();
        let mtime = time(&c.changed_at, self.started);
        if index {
            let id = c.ino?;
            st.inodes.insert(
                id,
                Ino {
                    kind: Kind::Index { aspect: "_id".into(), node, dir: u.into() },
                    dir: false,
                    size: c.size.unwrap_or(0),
                    nlink: 2,
                    mtime,
                    parent,
                    path: String::new(),
                },
            );
            Some(id)
        } else {
            let path = format!("/_id/{u}");
            let id = Self::dir_id(&mut st, &path);
            st.inodes.insert(id, Ino { kind: Kind::Dir { aspect: "_id".into(), node }, dir: true, size: 0, nlink: 1, mtime, parent, path });
            Some(id)
        }
    }

    fn is_id_root(&self, dir: u64) -> bool {
        matches!(self.st.lock().unwrap().inodes.get(&dir).map(|i| &i.kind), Some(Kind::Dir { aspect, node }) if aspect == "_id" && node.is_empty())
    }

    /// Bytes of a file; on a miss the small files of its directory are fetched together.
    fn data(&self, id: u64) -> Result<Arc<Vec<u8>>, Errno> {
        let (ino, parent) = {
            let st = self.st.lock().unwrap();
            // bytes written but not yet sent come before anything read earlier
            if let Some(b) = st.wbuf.get(&id) {
                return Ok(Arc::new(b.data.clone()));
            }
            if let Some((t, d)) = st.data.get(&id)
                && t.elapsed() < self.ttl
            {
                return Ok(d.clone());
            }
            let i = st.inodes.get(&id).ok_or(Errno::ENOENT)?.clone();
            if matches!(i.kind, Kind::Errors) {
                return Ok(Arc::new(st.errors.iter().map(|e| format!("{e}\n")).collect::<String>().into_bytes()));
            }
            if matches!(i.kind, Kind::New { .. }) {
                return Ok(Arc::new(vec![]));
            }
            if let Kind::Offer { body, .. } | Kind::Install { body, .. } = &i.kind {
                return Ok(body.clone());
            }
            let p = i.parent;
            (i, p)
        };
        if ino.size <= BATCH_FILE {
            self.prefetch(parent);
            if let Some((_, d)) = self.st.lock().unwrap().data.get(&id) {
                return Ok(d.clone());
            }
        }
        let bytes = match &ino.kind {
            Kind::File { aspect, node, name } => self.api.file(aspect, node, name),
            Kind::Content { id, .. } => self.api.content(id),
            Kind::Index { aspect, node, dir } => self.api.index(aspect, node, dir),
            _ => return Err(Errno::EISDIR),
        }
        .map_err(|_| Errno::EIO)?;
        let d = Arc::new(bytes);
        self.st.lock().unwrap().data.insert(id, (Instant::now(), d.clone()));
        Ok(d)
    }

    /// Indexes shown under another name than the server assumed (collisions) have other links and
    /// so another size: fetch them in one request so that `stat` is exact.
    fn fetch_renamed_indexes(&self, aspect: &str, children: &[Child], out: &[(String, u64)]) {
        let mut items: Vec<(u64, Value)> = vec![];
        {
            let st = self.st.lock().unwrap();
            for (_, id) in out {
                if let Some(Ino { kind: Kind::Index { node, dir, .. }, .. }) = st.inodes.get(id)
                    && children.iter().any(|c| &c.node == node && !c.file && &c.name != dir)
                {
                    items.push((*id, json!({"node": node, "name": dir, "index": true})));
                }
            }
        }
        if items.is_empty() {
            return;
        }
        let body: Vec<Value> = items.iter().map(|x| x.1.clone()).collect();
        if let Ok(res) = self.api.files(aspect, &body) {
            let mut st = self.st.lock().unwrap();
            for ((id, _), d) in items.iter().zip(res) {
                if let Some(d) = d {
                    if let Some(i) = st.inodes.get_mut(id) {
                        i.size = d.len() as u64;
                    }
                    st.data.insert(*id, (Instant::now(), Arc::new(d)));
                }
            }
        }
    }

    /// Fetch all small, not yet cached files of a directory in one request per aspect.
    fn prefetch(&self, dir: u64) {
        let Ok(list) = self.listing(dir) else { return };
        let mut want: Vec<(u64, String, Value)> = vec![];
        {
            let st = self.st.lock().unwrap();
            let mut total = 0;
            for (_, id) in &list {
                if st.data.get(id).map(|(t, _)| t.elapsed() < self.ttl).unwrap_or(false) {
                    continue;
                }
                let Some(i) = st.inodes.get(id) else { continue };
                if i.dir || i.size > BATCH_FILE || total + i.size > BATCH_TOTAL {
                    continue;
                }
                total += i.size;
                match &i.kind {
                    Kind::File { aspect, node, name } => want.push((*id, aspect.clone(), json!({"node": node, "name": name}))),
                    Kind::Index { aspect, node, dir } => {
                        want.push((*id, aspect.clone(), json!({"node": node, "name": dir, "index": true})))
                    }
                    _ => {}
                }
            }
        }
        let mut by_aspect: HashMap<String, Vec<(u64, Value)>> = HashMap::new();
        for (id, a, item) in want {
            by_aspect.entry(a).or_default().push((id, item));
        }
        for (aspect, items) in by_aspect {
            let body: Vec<Value> = items.iter().map(|x| x.1.clone()).collect();
            if let Ok(res) = self.api.files(&aspect, &body) {
                let mut st = self.st.lock().unwrap();
                for ((id, _), d) in items.iter().zip(res) {
                    if let Some(d) = d {
                        st.data.insert(*id, (Instant::now(), Arc::new(d)));
                    }
                }
            }
        }
    }
}

impl Fs {
    /// Start or continue writing `ino`: the buffer holds the current bytes, none with `trunc`.
    /// With `open` a write handle is counted in the same step, so that a release of another handle
    /// cannot drop the buffer in between.
    fn wbuf_open(&self, ino: u64, open: bool, trunc: bool) -> Result<(), Errno> {
        let cut = |b: &mut WBuf| {
            b.data.clear();
            b.dirty = true;
            b.changes += 1;
        };
        {
            let mut st = self.st.lock().unwrap();
            if let Some(b) = st.wbuf.get_mut(&ino) {
                b.opens += u32::from(open);
                if trunc {
                    cut(b);
                }
                return Ok(());
            }
        }
        let kind = self.st.lock().unwrap().inodes.get(&ino).map(|i| i.kind.clone()).ok_or(Errno::ENOENT)?;
        match kind {
            Kind::File { .. } | Kind::Index { .. } | Kind::New { .. } | Kind::Content { .. } => {}
            _ => return Err(Errno::EACCES),
        }
        let cur = if trunc { Arc::new(vec![]) } else { self.data(ino)? };
        let mut st = self.st.lock().unwrap();
        let b = st.wbuf.entry(ino).or_insert_with(|| WBuf { data: cur.as_ref().clone(), ..Default::default() });
        b.opens += u32::from(open);
        if trunc {
            cut(b);
        }
        Ok(())
    }

    fn log_error(st: &mut State, line: String) {
        st.errors.push(line);
        if st.errors.len() > 100 {
            st.errors.remove(0);
        }
    }

    /// Send a dirty buffer to the server (one order). On failure the message goes to the log; the
    /// buffer stays dirty unless this is the `last` attempt (the last release), which then tries
    /// again. A new file's first send creates its object; the node then stands for that object's
    /// file, so later sends write it instead of creating another one.
    fn commit(&self, ino: u64, last: bool) -> Result<(), Errno> {
        // nothing to send: no lock entry either (it would outlive the buffer)
        if !self.st.lock().unwrap().wbuf.get(&ino).is_some_and(|b| b.dirty) {
            return Ok(());
        }
        let lock = self.sending.lock().unwrap().entry(ino).or_default().clone();
        let _one = lock.lock().unwrap();
        let (kind, data, path, seen) = {
            let mut st = self.st.lock().unwrap();
            let Some(b) = st.wbuf.get(&ino) else { return Ok(()) };
            if !b.dirty {
                return Ok(());
            }
            let (data, seen, created) = (b.data.clone(), b.changes, b.created);
            let i = st.inodes.get(&ino).ok_or(Errno::ENOENT)?;
            let (kind, path) = (i.kind.clone(), i.path.clone());
            if let (true, Kind::New { name, .. }) = (created, &kind) {
                // created, but the server named no object: a second drop would create another one
                let line = format!("{} {}: written after it was stored; the later bytes were not sent", chrono_now(), clean(name));
                Self::log_error(&mut st, line);
                if let Some(b) = st.wbuf.get_mut(&ino) {
                    b.dirty = false;
                }
                return Err(Errno::EIO);
            }
            (kind, data, path, seen)
        };
        let len = data.len() as u64;
        let res = match &kind {
            Kind::File { aspect, node, name } => self.api.put_file(aspect, node, name, data).map(|_| None),
            // the media type the drop gave it stays
            Kind::Content { id, name } => self
                .api
                .content_type(id)
                .and_then(|t| self.api.put_content(id, data, t.as_deref().unwrap_or("application/octet-stream"), name))
                .map(|_| None),
            Kind::Index { aspect, node, .. } => self.api.put_index(aspect, node, data).map(|_| None),
            Kind::New { aspect, folder, name } => self.api.drop_file(aspect, folder, name, data),
            _ => Err("not writable".into()),
        };
        let mut st = self.st.lock().unwrap();
        // what was read before is stale now
        st.data.clear();
        st.listings.clear();
        let ok = res.is_ok();
        if let Some(b) = st.wbuf.get_mut(&ino) {
            // changes made while the send ran are still to be sent
            if b.changes == seen && (ok || last) {
                b.dirty = false;
            }
        }
        match res {
            Ok(created) => {
                if let Kind::New { name, .. } = kind {
                    if let Some(b) = st.wbuf.get_mut(&ino) {
                        b.created = true;
                    }
                    if let (Some(id), Some(i)) = (created, st.inodes.get_mut(&ino)) {
                        // its own inode, not the one the listing gives the object's file: one link
                        i.kind = Kind::Content { id, name };
                    }
                }
                // a file holds what was sent (an index is rendered anew by the server); the
                // node of a new file is in no listing that would correct its size
                if let Some(i) = st.inodes.get_mut(&ino)
                    && matches!(i.kind, Kind::File { .. } | Kind::Content { .. })
                {
                    (i.size, i.mtime) = (len, SystemTime::now());
                }
                Ok(())
            }
            Err(e) => {
                let what = match &kind {
                    Kind::File { name, .. } | Kind::New { name, .. } | Kind::Content { name, .. } => name.clone(),
                    Kind::Index { dir, .. } => format!("{dir}.md"),
                    _ => path,
                };
                Self::log_error(&mut st, format!("{} {}: {}", chrono_now(), clean(&what), clean(&e)));
                Err(Errno::EIO)
            }
        }
    }

    /// The listing of `/_registry`, `/_registry/<name>` or `/_installed`.
    fn install_listing(&self, dir: u64, kind: &Kind, path: &str) -> Result<Vec<(String, u64)>, Errno> {
        let json = |v: &Value| Arc::new(serde_json::to_vec_pretty(v).unwrap_or_default());
        let mut out = vec![];
        match kind {
            Kind::Installed => {
                let list = self.api.get_json("/installs", &[]).map_err(|_| Errno::EIO)?;
                let items = list.as_array().cloned().unwrap_or_default();
                let mut st = self.st.lock().unwrap();
                for v in &items {
                    let name = v["name"].as_str().unwrap_or_default();
                    let same = |x: &&Value| x["name"] == v["name"];
                    let fname = if items.iter().filter(same).count() <= 1 {
                        fs_name(name)
                    } else if items.iter().filter(same).filter(|x| x["version"] == v["version"]).count() <= 1 {
                        format!("{}@{}", fs_name(name), v["version"].as_str().unwrap_or_default())
                    } else {
                        // a failed install and a new one of the same version: the id tells them apart
                        format!(
                            "{}@{}~{}",
                            fs_name(name),
                            v["version"].as_str().unwrap_or_default(),
                            v["id"].as_str().unwrap_or_default().chars().take(8).collect::<String>()
                        )
                    };
                    let id = i3cm_tools::ino(&["installed", v["id"].as_str().unwrap_or_default()]);
                    let body = json(v);
                    st.inodes.insert(
                        id,
                        Ino {
                            kind: Kind::Install { id: v["id"].as_str().unwrap_or_default().into(), body: body.clone() },
                            dir: false,
                            size: body.len() as u64,
                            nlink: 1,
                            mtime: SystemTime::now(),
                            parent: dir,
                            path: String::new(),
                        },
                    );
                    out.push((fname, id));
                }
            }
            Kind::Registry | Kind::RegistryName { .. } => {
                let reg = self.api.get_json("/registry", &[]).map_err(|_| Errno::EIO)?;
                let entries = reg["entries"].as_array().cloned().unwrap_or_default();
                let mut st = self.st.lock().unwrap();
                if let Kind::RegistryName { name } = kind {
                    // the server lists the newest version of a name first
                    let mine: Vec<&Value> =
                        entries.iter().filter(|e| e["name"].as_str() == Some(name) && e["installable"] == true).collect();
                    for (i, e) in mine.iter().enumerate() {
                        let version = e["version"].as_str().unwrap_or_default().to_string();
                        let body = json(e);
                        let mut add = |fname: String, v: Option<String>| {
                            let id = i3cm_tools::ino(&["registry", name, &fname]);
                            st.inodes.insert(
                                id,
                                Ino {
                                    kind: Kind::Offer { name: name.clone(), version: v, body: body.clone() },
                                    dir: false,
                                    size: body.len() as u64,
                                    nlink: 1,
                                    mtime: SystemTime::now(),
                                    parent: dir,
                                    path: String::new(),
                                },
                            );
                            out.push((fname, id));
                        };
                        if i == 0 {
                            add("latest".into(), None);
                        }
                        add(fs_name(&version), Some(version.clone()));
                    }
                } else {
                    let mut names: Vec<String> =
                        entries.iter().filter(|e| e["installable"] == true).filter_map(|e| e["name"].as_str().map(String::from)).collect();
                    names.dedup();
                    for name in names {
                        let fname = fs_name(&name);
                        let p = Self::child_path(path, &fname);
                        let id = Self::dir_id(&mut st, &p);
                        st.inodes.insert(
                            id,
                            Ino {
                                kind: Kind::RegistryName { name },
                                dir: true,
                                size: 0,
                                nlink: 1,
                                mtime: self.started,
                                parent: dir,
                                path: p,
                            },
                        );
                        out.push((fname, id));
                    }
                }
            }
            _ => return Err(Errno::ENOTDIR),
        }
        Ok(out)
    }

    fn note_error(&self, what: &str, e: &str) {
        let mut st = self.st.lock().unwrap();
        Self::log_error(&mut st, format!("{} {}: {}", chrono_now(), clean(what), clean(e)));
    }

    /// `mv _registry/<m>[/<version>] _installed/<m>[@<version>]`: install a module.
    pub fn rename_entry(&self, parent: u64, name: &str, newparent: u64, newname: &str) -> Result<(), Errno> {
        let ino = self.lookup_name(parent, name)?.ino.0;
        let (src, target) = {
            let st = self.st.lock().unwrap();
            (st.inodes.get(&ino).map(|i| i.kind.clone()), st.inodes.get(&newparent).map(|i| i.kind.clone()))
        };
        if !matches!(target, Some(Kind::Installed)) {
            return Err(Errno::EPERM);
        }
        let (module, mut version) = match src {
            Some(Kind::RegistryName { name }) => (name, None),
            Some(Kind::Offer { name, version, .. }) => (name, version),
            _ => return Err(Errno::EPERM),
        };
        // the target is named after the module: `<m>` or `<m>@<version>`
        match newname.split_once('@') {
            Some((m, v)) if m == fs_name(&module) && !v.is_empty() => version = Some(v.to_string()),
            None if newname == fs_name(&module) => {}
            _ => return Err(Errno::EINVAL),
        }
        let mut body = json!({"name": module});
        if let Some(v) = &version {
            body["version"] = json!(v);
        }
        let res = self.api.post_json("/installs", &body);
        let mut st = self.st.lock().unwrap();
        st.listings.clear();
        st.data.clear();
        drop(st);
        match res {
            Ok(_) => Ok(()),
            Err(e) => {
                self.note_error(&format!("{INST_NAME}/{newname}"), &e);
                Err(Errno::EIO)
            }
        }
    }

    /// `rm _installed/<m>`: take an install back.
    pub fn unlink_entry(&self, parent: u64, name: &str) -> Result<(), Errno> {
        let ino = self.lookup_name(parent, name)?.ino.0;
        let kind = self.st.lock().unwrap().inodes.get(&ino).map(|i| i.kind.clone());
        let Some(Kind::Install { id, .. }) = kind else { return Err(Errno::EPERM) };
        let res = self.api.delete_json(&format!("/installs/{id}"));
        let mut st = self.st.lock().unwrap();
        st.listings.clear();
        st.data.clear();
        drop(st);
        match res {
            Ok(_) => Ok(()),
            Err(e) => {
                self.note_error(&format!("{INST_NAME}/{name}"), &e);
                Err(Errno::EIO)
            }
        }
    }

    /// The entry `name` in directory `parent`, as the kernel's lookup sees it.
    pub fn lookup_name(&self, parent: u64, name: &str) -> Result<FileAttr, Errno> {
        let pending = {
            let st = self.st.lock().unwrap();
            // a new file, also one whose object exists already
            st.inodes
                .iter()
                .find(|(id, i)| {
                    i.parent == parent
                        && match &i.kind {
                            Kind::New { name: n, .. } => n == name,
                            // a new file whose object exists: while it is open, and for the time
                            // the kernel may cache names after its last send (one inode per name)
                            Kind::Content { name: n, .. } => {
                                n == name
                                    && (st.wbuf.get(id).is_some_and(|b| b.created)
                                        || i.mtime.elapsed().map(|e| e < self.ttl).unwrap_or(false))
                            }
                            _ => false,
                        }
                })
                .map(|(id, _)| *id)
        };
        let found = if let Some(p) = pending {
            Some(p)
        } else if self.is_id_root(parent) {
            self.by_id(parent, name)
        } else {
            self.listing(parent)?.into_iter().find(|(n, _)| n == name).map(|x| x.1)
        };
        let id = found.ok_or(Errno::ENOENT)?;
        let mut st = self.st.lock().unwrap();
        let i = st.inodes.get_mut(&id).ok_or(Errno::ENOENT)?;
        i.parent = parent;
        Ok(self.attr(id, i))
    }

    pub fn getattr_of(&self, ino: u64) -> Result<FileAttr, Errno> {
        let st = self.st.lock().unwrap();
        let i = st.inodes.get(&ino).ok_or(Errno::ENOENT)?;
        let mut a = self.attr(ino, i);
        if let Some(b) = st.wbuf.get(&ino) {
            a.size = b.data.len() as u64;
            a.blocks = a.size.div_ceil(512);
        }
        Ok(a)
    }

    /// Names and node ids of a directory (without `.` and `..`).
    pub fn entries(&self, dir: u64) -> Result<Vec<(String, u64)>, Errno> {
        self.listing(dir)
    }

    /// All bytes of a file.
    pub fn content(&self, ino: u64) -> Result<Arc<Vec<u8>>, Errno> {
        self.data(ino)
    }

    /// `count` bytes of a file from `offset` (a read through a handle).
    pub fn read_at(&self, ino: u64, offset: u64, count: u32) -> Result<Vec<u8>, Errno> {
        let slice = |d: &[u8]| {
            let start = (offset as usize).min(d.len());
            let end = start.saturating_add(count as usize).min(d.len());
            d[start..end].to_vec()
        };
        if let Some(b) = self.st.lock().unwrap().wbuf.get(&ino) {
            return Ok(slice(&b.data));
        }
        Ok(slice(&self.data(ino)?))
    }

    /// `open` for writing (`trunc`: with `O_TRUNC`): the file handle.
    pub fn open_write(&self, ino: u64, trunc: bool) -> Result<u64, Errno> {
        self.wbuf_open(ino, true, trunc)?;
        Ok(WRITE_FH)
    }

    /// `create` of `name` in `parent`: a new file, kept here until its last handle is released.
    /// Only folders of a view take new files (and only those with `dropType`, checked by the server
    /// when the file is sent).
    pub fn create_file(&self, parent: u64, name: &str) -> Result<(FileAttr, u64), Errno> {
        let mut st = self.st.lock().unwrap();
        let Some(Kind::Dir { aspect, node }) = st.inodes.get(&parent).map(|i| i.kind.clone()) else { return Err(Errno::EACCES) };
        if !node.starts_with("f:") {
            return Err(Errno::EACCES);
        }
        st.next_new += 1;
        let id = st.next_new;
        let ino = Ino {
            kind: Kind::New { aspect, folder: node, name: name.to_string() },
            dir: false,
            size: 0,
            nlink: 1,
            mtime: SystemTime::now(),
            parent,
            path: String::new(),
        };
        let attr = self.attr(id, &ino);
        st.inodes.insert(id, ino);
        // dirty from the start: an empty new file is a file too (`touch`)
        st.wbuf.insert(id, WBuf { dirty: true, opens: 1, ..Default::default() });
        Ok((attr, WRITE_FH))
    }

    /// `write` at `offset` through a write handle: into the buffer only.
    pub fn write_at(&self, ino: u64, offset: u64, data: &[u8]) -> Result<u32, Errno> {
        let mut st = self.st.lock().unwrap();
        let b = st.wbuf.get_mut(&ino).ok_or(Errno::EBADF)?;
        let end = offset as usize + data.len();
        if b.data.len() < end {
            b.data.resize(end, 0);
        }
        b.data[offset as usize..end].copy_from_slice(data);
        b.dirty = true;
        b.changes += 1;
        Ok(data.len() as u32)
    }

    /// Truncate or extend to `size`. Through a write handle (`ftruncate`) the buffer changes and is
    /// sent at the last release. By path (`truncate`) without a write handle open the change is
    /// sent at once, since no release follows. (`open` with `O_TRUNC` does not come here: it
    /// arrives as one open with the flag, see `init`.)
    pub fn set_size(&self, ino: u64, size: u64, handle: bool) -> Result<(), Errno> {
        if !handle {
            self.wbuf_open(ino, false, false)?;
        }
        let unheld = {
            let mut st = self.st.lock().unwrap();
            let b = st.wbuf.get_mut(&ino).ok_or(Errno::EBADF)?;
            if b.data.len() as u64 != size {
                b.data.resize(size as usize, 0);
                b.dirty = true;
                b.changes += 1;
            }
            b.opens == 0
        };
        if unheld {
            self.finish(ino)?;
        }
        Ok(())
    }

    /// `flush`, called on every `close` of a descriptor, duplicates included. It sends nothing: a
    /// shell's `echo x > f` opens `f`, duplicates the descriptor onto its standard output and
    /// closes the original before anything is written; a send here would store an empty file
    /// (and drop a new file's node, so the following write failed with `ENOENT`).
    pub fn flush_file(&self, _ino: u64, _fh: u64) -> Result<(), Errno> {
        Ok(())
    }

    /// `fsync`: send now, and report a refusal to the caller. A refused buffer stays dirty: the
    /// last release tries once more.
    pub fn fsync_file(&self, ino: u64) -> Result<(), Errno> {
        self.commit(ino, false)
    }

    /// `release` of a handle. The last write handle sends the file; then the buffer goes. A new
    /// file whose send failed goes with it; one whose object was created stays known under its
    /// inode as that object's file, so a name the kernel still caches keeps working. A refusal is
    /// logged in `/.i3cm-errors`; the error returned here does not reach the program, since
    /// `close` has returned already.
    pub fn release_file(&self, ino: u64, fh: u64) -> Result<(), Errno> {
        if fh != WRITE_FH {
            return Ok(());
        }
        let last = {
            let mut st = self.st.lock().unwrap();
            match st.wbuf.get_mut(&ino) {
                Some(b) => {
                    b.opens = b.opens.saturating_sub(1);
                    b.opens == 0
                }
                None => false,
            }
        };
        if !last {
            return Ok(());
        }
        self.finish(ino)
    }

    /// The last send of a buffer no handle holds: send until it is clean (a change made while a
    /// send ran is sent too), then drop it. Returns the first error.
    fn finish(&self, ino: u64) -> Result<(), Errno> {
        let mut res = Ok(());
        loop {
            let r = self.commit(ino, true);
            if res.is_ok() {
                res = r;
            }
            // without a handle nothing changes it any more, so this ends
            if !self.st.lock().unwrap().wbuf.get(&ino).is_some_and(|b| b.dirty && b.opens == 0) {
                break;
            }
        }
        self.drop_unheld(ino);
        res
    }

    /// Send every buffer not yet sent (at unmount). Each failure is a line in `/.i3cm-errors`
    /// (written by the send) and is printed; returns how many failed.
    pub fn send_all(&self) -> usize {
        let dirty: Vec<u64> = self.st.lock().unwrap().wbuf.iter().filter(|(_, b)| b.dirty).map(|(id, _)| *id).collect();
        let mut failed = 0;
        for ino in dirty {
            if self.commit(ino, true).is_err() {
                failed += 1;
                let mut st = self.st.lock().unwrap();
                let line = st.errors.last().cloned().unwrap_or_default();
                eprintln!("i3cm-mount: not stored at unmount: {line}");
                Self::log_error(&mut st, format!("{} the line before: not stored at unmount", chrono_now()));
            }
        }
        failed
    }

    /// The kernel forgot `ino`: a new file's own inode, kept for names the kernel still cached
    /// after its object was created, goes now.
    pub fn forget_ino(&self, ino: u64) {
        if !(NEW_BASE..DIR_BASE).contains(&ino) {
            return;
        }
        let mut st = self.st.lock().unwrap();
        if !st.wbuf.contains_key(&ino) {
            st.inodes.remove(&ino);
            st.data.remove(&ino);
        }
    }

    /// Drop a buffer no handle holds any more and that has nothing left to send (it may have
    /// been opened again while it was sent), and with it the node of a new file never stored.
    fn drop_unheld(&self, ino: u64) {
        let mut st = self.st.lock().unwrap();
        if st.wbuf.get(&ino).is_some_and(|b| b.opens == 0 && !b.dirty) {
            st.wbuf.remove(&ino);
            if matches!(st.inodes.get(&ino).map(|i| &i.kind), Some(Kind::New { .. })) {
                st.inodes.remove(&ino);
            }
            drop(st);
            let mut sending = self.sending.lock().unwrap();
            if sending.get(&ino).is_some_and(|l| Arc::strong_count(l) == 1) {
                sending.remove(&ino);
            }
        }
    }
}

impl fuser::Filesystem for Fs {
    fn init(&mut self, _req: &Request, config: &mut fuser::KernelConfig) -> std::io::Result<()> {
        // `open(O_TRUNC)` arrives as one open with the flag, not as an open followed by a
        // truncation that would be sent on its own (an empty file on the server). Without it the
        // mount does not start.
        if let Err(e) = config.add_capabilities(fuser::InitFlags::FUSE_ATOMIC_O_TRUNC) {
            eprintln!("i3cm-mount: the kernel does not offer atomic O_TRUNC ({e:?}); not mounting");
            return Err(std::io::Error::from_raw_os_error(libc::EPROTO));
        }
        Ok(())
    }

    fn destroy(&mut self) {
        self.send_all();
    }

    fn forget(&self, _req: &Request, ino: INodeNo, _nlookup: u64) {
        self.forget_ino(ino.0);
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let Some(name) = name.to_str() else { return reply.error(Errno::ENOENT) };
        match self.lookup_name(parent.0, name) {
            Ok(a) => reply.entry(&self.ttl, &a, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.getattr_of(ino.0) {
            Ok(a) => reply.attr(&self.ttl, &a),
            Err(e) => reply.error(e),
        }
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, _kill: bool, reply: ReplyOpen) {
        let trunc = flags.0 & libc::O_TRUNC != 0;
        if flags.acc_mode() == fuser::OpenAccMode::O_RDONLY && trunc {
            // unspecified by POSIX; truncating needs write access
            return reply.error(Errno::EINVAL);
        }
        if flags.acc_mode() != fuser::OpenAccMode::O_RDONLY {
            return match self.open_write(ino.0, trunc) {
                Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::FOPEN_DIRECT_IO),
                Err(e) => reply.error(e),
            };
        }
        let kind = self.st.lock().unwrap().inodes.get(&ino.0).map(|i| (i.dir, matches!(i.kind, Kind::Errors)));
        match kind {
            Some((false, true)) => reply.opened(FileHandle(0), FopenFlags::FOPEN_DIRECT_IO),
            // no kernel page cache across opens: after a write the next open reads fresh bytes (the
            // driver's own cache still saves requests)
            Some((false, false)) => reply.opened(FileHandle(0), FopenFlags::empty()),
            Some(_) => reply.error(Errno::EISDIR),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock: Option<fuser::LockOwner>,
        reply: ReplyData,
    ) {
        match self.read_at(ino.0, offset, size) {
            Ok(d) => reply.data(&d),
            Err(e) => reply.error(e),
        }
    }

    fn write(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        data: &[u8],
        _wf: fuser::WriteFlags,
        _flags: OpenFlags,
        _lock: Option<fuser::LockOwner>,
        reply: fuser::ReplyWrite,
    ) {
        match self.write_at(ino.0, offset, data) {
            Ok(n) => reply.written(n),
            Err(e) => reply.error(e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        _mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<fuser::TimeOrNow>,
        _mtime: Option<fuser::TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill: bool,
        reply: ReplyAttr,
    ) {
        if let Some(n) = size
            && let Err(e) = self.set_size(ino.0, n, fh.is_some())
        {
            return reply.error(e);
        }
        match self.getattr_of(ino.0) {
            Ok(a) => reply.attr(&self.ttl, &a),
            Err(e) => reply.error(e),
        }
    }

    fn flush(&self, _req: &Request, ino: INodeNo, fh: FileHandle, _lock: fuser::LockOwner, reply: fuser::ReplyEmpty) {
        match self.flush_file(ino.0, fh.0) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn fsync(&self, _req: &Request, ino: INodeNo, _fh: FileHandle, _datasync: bool, reply: fuser::ReplyEmpty) {
        match self.fsync_file(ino.0) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn release(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock: Option<fuser::LockOwner>,
        _flush: bool,
        reply: fuser::ReplyEmpty,
    ) {
        match self.release_file(ino.0, fh.0) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        _flags: i32,
        _kill: bool,
        _owner: fuser::Owner,
        reply: fuser::ReplyCreate,
    ) {
        let Some(name) = name.to_str() else { return reply.error(Errno::EINVAL) };
        match self.create_file(parent.0, name) {
            Ok((attr, fh)) => reply.created(&self.ttl, &attr, Generation(0), FileHandle(fh), FopenFlags::FOPEN_DIRECT_IO),
            Err(e) => reply.error(e),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        _flags: fuser::RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: fuser::ReplyEmpty,
    ) {
        let (Some(name), Some(newname)) = (name.to_str(), newname.to_str()) else { return reply.error(Errno::ENOENT) };
        // an exchange of two names is no install (no-replace is fine: the target is new)
        if !_flags.difference(fuser::RenameFlags::RENAME_NOREPLACE).is_empty() {
            return reply.error(Errno::EINVAL);
        }
        match self.rename_entry(parent.0, name, newparent.0, newname) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: fuser::ReplyEmpty) {
        let Some(name) = name.to_str() else { return reply.error(Errno::ENOENT) };
        match self.unlink_entry(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn readdir(&self, _req: &Request, ino: INodeNo, _fh: FileHandle, offset: u64, mut reply: ReplyDirectory) {
        let list = match self.listing(ino.0) {
            Ok(l) => l,
            Err(e) => return reply.error(e),
        };
        let parent = self.st.lock().unwrap().inodes.get(&ino.0).map(|i| i.parent).unwrap_or(1);
        let mut all: Vec<(u64, FileType, String)> =
            vec![(ino.0, FileType::Directory, ".".into()), (parent, FileType::Directory, "..".into())];
        {
            let st = self.st.lock().unwrap();
            for (n, id) in list {
                let dir = st.inodes.get(&id).map(|i| i.dir).unwrap_or(false);
                all.push((id, if dir { FileType::Directory } else { FileType::RegularFile }, n));
            }
        }
        for (i, (id, kind, name)) in all.into_iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(id), (i + 1) as u64, kind, &name) {
                break;
            }
        }
        reply.ok();
    }
}

/// One line per error: control characters (a newline in a file name) would forge lines.
fn clean(x: &str) -> String {
    x.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn chrono_now() -> String {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("@{s}")
}

/// Mount at `mountpoint` and serve until unmounted (reading and writing).
pub fn mount(api: Api, mountpoint: &str, ttl: Duration) -> std::io::Result<()> {
    let mut cfg = fuser::Config::default();
    cfg.mount_options =
        vec![fuser::MountOption::FSName("i3cm".into()), fuser::MountOption::Subtype("i3cm".into()), fuser::MountOption::NoExec];
    cfg.n_threads = Some(4);
    fuser::mount(Fs::new(api, ttl), mountpoint, &cfg)
}

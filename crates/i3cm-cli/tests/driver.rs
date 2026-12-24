//! The FUSE driver's logic without the kernel: what lookup, getattr, readdir and read answer is
//! compared with the API, and the requests of a recursive walk are counted. (The same checks
//! through a real mount are in `fuse.rs`.)

mod common;
use common::*;
use i3cm_cli::api::Api;
use i3cm_cli::config::Config;
use i3cm_cli::fuse::Fs;
use i3cm_tools::{Named, Slot, project};
use std::time::Duration;

fn driver(env: &Env) -> Fs {
    Fs::new(
        Api::new(&Config { server: env.url.clone(), tenant: "t".into(), token: env.token.clone(), lang: "de-DE".into() }),
        Duration::from_secs(600),
    )
}

fn requests(env: &Env) -> u64 {
    rt().block_on(env.admin.metrics()).unwrap()["requests"].as_u64().unwrap()
}

/// Walk like `find` (readdir, then lookup and stat of every entry); with `read` also read every
/// file like `cat`. Returns (directories, files).
fn walk(fs: &Fs, dir: u64, read: bool, counts: &mut (u64, u64)) {
    for (name, _) in fs.entries(dir).unwrap() {
        let a = fs.lookup_name(dir, &name).unwrap();
        if a.kind == fuser::FileType::Directory {
            counts.0 += 1;
            walk(fs, a.ino.0, read, counts);
        } else {
            counts.1 += 1;
            if read {
                assert_eq!(fs.content(a.ino.0).unwrap().len() as u64, a.size);
            }
        }
    }
}

#[test]
fn requests_grow_with_directories_not_files() {
    let env = env(3, 10);
    let mut report = vec![];
    for read in [false, true] {
        let fs = driver(&env);
        let before = requests(&env);
        let top = fs.lookup_name(1, "sample:mailbox").unwrap();
        let mut counts = (1, 0);
        walk(&fs, top.ino.0, read, &mut counts);
        let cost = requests(&env) - before;
        report.push(format!("{}: {} directories, {} files, {cost} requests", if read { "find + cat" } else { "find" }, counts.0, counts.1));
        assert!(cost <= 2 * counts.0 + 2, "{cost} requests for {} directories", counts.0);
    }
    println!("{}", report.join("\n"));
}

fn compare(env: &Env, fs: &Fs, dir: u64, aspect: &str, node: &str, depth: u32, seen: &mut u64) {
    let children = rt().block_on(env.admin.aspect_children(aspect, node)).unwrap();
    let named: Vec<Named> =
        children.iter().map(|c| Named { name: &c.name, file: c.file, fallback: c.fallback_name.as_deref(), key: &c.node }).collect();
    let expected = project(&named);
    let got: Vec<String> = fs.entries(dir).unwrap().into_iter().map(|e| e.0).collect();
    assert_eq!(got, expected.iter().map(|e| e.0.clone()).collect::<Vec<_>>(), "listing of {aspect} {node}");
    for (name, slot) in &expected {
        let a = fs.lookup_name(dir, name).unwrap();
        *seen += 1;
        match *slot {
            Slot::Dir(i) => {
                assert_eq!(a.kind, fuser::FileType::Directory);
                if depth > 0 {
                    compare(env, fs, a.ino.0, aspect, &children[i].node, depth - 1, seen);
                }
            }
            Slot::Index(i) | Slot::File(i) => {
                let c = &children[i];
                let api = match slot {
                    Slot::Index(i) => {
                        rt().block_on(env.admin.aspect_index(aspect, &c.node, i3cm_tools::dir_name(&expected, *i))).unwrap().into_bytes()
                    }
                    _ => rt().block_on(env.admin.aspect_file(aspect, &c.node, &c.display_name)).unwrap(),
                };
                let bytes = fs.content(a.ino.0).unwrap();
                assert_eq!(*bytes, api, "bytes of {name}");
                assert_eq!(a.size, api.len() as u64, "size of {name}");
                // an index under another name than the listing assumed (collision) has its own inode
                let want = match slot {
                    Slot::Index(i) if i3cm_tools::dir_name(&expected, *i) != Some(c.name.as_str()) => {
                        Some(i3cm_tools::ino(&["i", aspect, &c.node, i3cm_tools::dir_name(&expected, *i).unwrap()]))
                    }
                    _ => c.ino,
                };
                assert_eq!(Some(a.ino.0), want, "inode of {name}");
                let object = c.id.is_some() && (c.file || c.node.starts_with("o:"));
                assert_eq!(a.nlink, if object { 2 } else { 1 }, "nlink of {name}");
                assert_eq!(a.perm, 0o644);
            }
        }
    }
}

#[test]
fn the_driver_reproduces_the_api() {
    let env = env(2, 3);
    let fs = driver(&env);
    let root: Vec<String> = fs.entries(1).unwrap().into_iter().map(|e| e.0).collect();
    for a in ["_id", "_type", "sample:mailbox", "sample:recipients"] {
        assert!(root.contains(&a.to_string()) && root.contains(&format!("{a}.md")), "{root:?}");
    }
    let mut seen = 0;
    for (a, depth) in [("sample:mailbox", 10), ("sample:recipients", 10), ("_type", 3)] {
        let top = fs.lookup_name(1, a).unwrap();
        compare(&env, &fs, top.ino.0, a, "", depth, &mut seen);
        let idx = fs.lookup_name(1, &format!("{a}.md")).unwrap();
        assert_eq!(*fs.content(idx.ino.0).unwrap(), rt().block_on(env.admin.aspect_index(a, "", None)).unwrap().into_bytes());
    }
    println!("compared {seen} entries");

    // the same text in two views: same inode
    let mb = fs.lookup_name(1, "sample:mailbox").unwrap().ino.0;
    let day = fs.lookup_name(mb, "2026-11-20").unwrap().ino.0;
    let (mail_name, _) = fs.entries(day).unwrap().into_iter().find(|e| !e.0.ends_with(".md")).unwrap();
    let mail = fs.lookup_name(day, &mail_name).unwrap().ino.0;
    let md = fs.lookup_name(mail, "mail.md").unwrap();
    let rc = fs.lookup_name(1, "sample:recipients").unwrap().ino.0;
    let same = fs.entries(rc).unwrap().into_iter().filter(|e| !e.0.ends_with(".md")).find_map(|(g, _)| {
        let gi = fs.lookup_name(rc, &g).unwrap().ino.0;
        let m = fs.lookup_name(gi, &mail_name).ok()?;
        fs.lookup_name(m.ino.0, "mail.md").ok()
    });
    assert_eq!(same.unwrap().ino, md.ino);

    // `_id` lists nothing but reaches every object
    let idr = fs.lookup_name(1, "_id").unwrap().ino.0;
    assert!(fs.entries(idr).unwrap().is_empty());
    let id =
        rt().block_on(env.admin.aspect_entry("sample:mailbox", &format!("o:{}", uuid_of(&env, &mail_name)), None)).unwrap().id.unwrap();
    let obj = fs.lookup_name(idr, &id.to_string()).unwrap();
    let text = fs.lookup_name(obj.ino.0, "mail.md").unwrap();
    assert_eq!(text.ino, md.ino);
    let index = fs.lookup_name(idr, &format!("{id}.md")).unwrap();
    assert!(String::from_utf8_lossy(&fs.content(index.ino.0).unwrap()).contains(&format!("_id: \"{id}\"")));
    assert!(fs.lookup_name(idr, "not-an-id").is_err());
}

/// Id of the mail with this display name (via the tool API).
fn uuid_of(env: &Env, mail_name: &str) -> uuid::Uuid {
    let v = rt().block_on(env.admin.tool_exec("/sample:mailbox/2026-11-20", &["head", "-n", "2", &format!("{mail_name}.md")])).unwrap();
    let line = v["stdout"].as_str().unwrap().lines().nth(1).unwrap().to_string();
    uuid::Uuid::parse_str(line.trim_start_matches("_id: \"").trim_end_matches('"')).unwrap()
}

/// A request with the given bearer token; the answer as JSON.
fn call(env: &Env, method: reqwest::Method, path: &str, body: serde_json::Value, bearer: &str) -> serde_json::Value {
    let r = reqwest::blocking::Client::new().request(method, format!("{}{path}", env.url)).bearer_auth(bearer).json(&body).send().unwrap();
    assert!(r.status().is_success(), "{path}: {}", r.status());
    r.json().unwrap()
}

/// The mount: `ls /_registry` shows what is offered; `mv _registry/<m> _installed/<m>` creates the same
/// install as the API; `rm _installed/<m>` takes back a requested install and fails for an active
/// one with a line in `/.i3cm-errors`.
#[test]
fn installs_through_the_mount() {
    use reqwest::Method;
    use serde_json::json;
    let env = env(0, 0);
    let ops = rt().block_on(env.store.init_operator_tenant("ops", "alice", None)).unwrap();
    let h = call(&env, Method::POST, "/v1/operator/hosts", json!({"name": "h1"}), &ops.token);
    let host = h["token"]["token"].as_str().unwrap().to_string();
    let sha: String = std::iter::repeat_n('a', 64).collect();
    let pkg = |n: &str| json!({"kind": "package", "name": n, "version": "1.0.0", "sha256": sha, "length": 10, "roles": ["module"]});
    call(
        &env,
        Method::PUT,
        "/v1/operator/registry/main",
        json!({"listVersion": 1, "entries": [pkg("newmod"), pkg("sample"), pkg("hidden")]}),
        &host,
    );
    for n in ["newmod", "sample"] {
        call(&env, Method::PATCH, &format!("/v1/operator/registry/main/{n}/1.0.0"), json!({"offered": true}), &ops.token);
    }
    let fs = driver(&env);
    let reg = fs.lookup_name(1, "_registry").unwrap().ino.0;
    let names: Vec<String> = fs.entries(reg).unwrap().into_iter().map(|e| e.0).collect();
    assert_eq!(names, ["newmod", "sample"]);
    let nm = fs.lookup_name(reg, "newmod").unwrap().ino.0;
    let versions: Vec<String> = fs.entries(nm).unwrap().into_iter().map(|e| e.0).collect();
    assert_eq!(versions, ["latest", "1.0.0"]);
    let inst = fs.lookup_name(1, "_installed").unwrap().ino.0;
    assert!(fs.entries(inst).unwrap().is_empty());

    // the target is named after the module
    assert!(fs.rename_entry(reg, "newmod", inst, "other").is_err());
    assert!(fs.entries(inst).unwrap().is_empty());
    // mv: the same object as through the API
    fs.rename_entry(reg, "newmod", inst, "newmod").unwrap();
    fs.rename_entry(reg, "sample", inst, "sample").unwrap();
    let api = call(&env, Method::GET, "/v1/installs", json!(null), &env.token);
    let list = api.as_array().unwrap();
    assert_eq!(list.len(), 2, "{api}");
    let newmod = list.iter().find(|x| x["name"] == "newmod").unwrap();
    assert_eq!(
        (newmod["version"].as_str(), newmod["state"].as_str(), newmod["source"].as_str()),
        (Some("1.0.0"), Some("requested"), Some("main")),
        "{api}"
    );
    let file = fs.lookup_name(inst, "newmod").unwrap().ino.0;
    let shown: serde_json::Value = serde_json::from_slice(&fs.content(file).unwrap()).unwrap();
    assert_eq!(shown["id"], newmod["id"]);

    // rm: a requested install goes, an active one stays with a line in /.i3cm-errors
    fs.unlink_entry(inst, "newmod").unwrap();
    assert!(fs.unlink_entry(inst, "sample").is_err());
    let names: Vec<String> = fs.entries(inst).unwrap().into_iter().map(|e| e.0).collect();
    assert_eq!(names, ["sample"]);
    let err = fs.lookup_name(1, ".i3cm-errors").unwrap().ino.0;
    let text = String::from_utf8(fs.content(err).unwrap().to_vec()).unwrap();
    assert!(text.contains("_installed/sample") && text.contains("install."), "{text}");
    // a module that is not offered cannot be moved in: there is no such entry
    assert!(fs.lookup_name(reg, "hidden").is_err());
}

/// The folder of a mail that takes new files (its attachments), and the mail's id.
fn drop_folder(env: &Env, fs: &Fs, mail_name: &str) -> (u64, uuid::Uuid) {
    let mb = fs.lookup_name(1, "sample:mailbox").unwrap().ino.0;
    let day = fs.lookup_name(mb, "2026-11-20").unwrap().ino.0;
    let mail = fs.lookup_name(day, mail_name).unwrap().ino.0;
    let folder = fs
        .entries(mail)
        .unwrap()
        .into_iter()
        .map(|(n, _)| fs.lookup_name(mail, &n).unwrap())
        .find(|a| a.kind == fuser::FileType::Directory)
        .unwrap();
    (folder.ino.0, uuid_of(env, mail_name))
}

fn attachment_ids(env: &Env, mail: uuid::Uuid) -> Vec<uuid::Uuid> {
    rt().block_on(env.admin.ends(mail, "attachments", 100, 0)).unwrap().into_iter().map(|e| e.id).collect()
}

/// A shell's `echo hallo > f` opens `f`, duplicates the descriptor onto its standard output and
/// closes the original (a flush) before it writes; the write and the last close follow. Nothing
/// is sent on a flush: a new file in a folder with `dropType` stays until its last release and
/// arrives with its bytes, and an existing text is not stored empty in between.
#[test]
fn a_written_file_is_sent_at_its_last_release() {
    let env = env(1, 2);
    let fs = driver(&env);
    let mb = fs.lookup_name(1, "sample:mailbox").unwrap().ino.0;
    let day = fs.lookup_name(mb, "2026-11-20").unwrap().ino.0;
    let mails: Vec<String> = fs.entries(day).unwrap().into_iter().map(|e| e.0).filter(|n| !n.ends_with(".md")).collect();
    let (folder, mail) = drop_folder(&env, &fs, &mails[0]);
    let before = attachment_ids(&env, mail);
    assert_eq!(before.len(), 2);

    // a new file: open with O_CREAT|O_TRUNC, dup2, close the original, write, close
    let (a, fh) = fs.create_file(folder, "sh.txt").unwrap();
    let ino = a.ino.0;
    fs.flush_file(ino, fh).unwrap();
    assert_eq!(attachment_ids(&env, mail).len(), 2, "sent on flush");
    assert_eq!(fs.lookup_name(folder, "sh.txt").unwrap().ino.0, ino, "the new file is still there after a flush");
    assert_eq!(fs.write_at(ino, 0, b"hallo\n").unwrap(), 6);
    fs.flush_file(ino, fh).unwrap();
    assert_eq!(attachment_ids(&env, mail).len(), 2, "sent on flush");
    assert_eq!(fs.getattr_of(ino).unwrap().size, 6);
    assert_eq!(*fs.content(ino).unwrap(), b"hallo\n");
    fs.release_file(ino, fh).unwrap();
    let after = attachment_ids(&env, mail);
    assert_eq!(after.len(), 3, "one object per new file");
    let new = after.iter().find(|i| !before.contains(i)).unwrap();
    assert_eq!(rt().block_on(env.admin.get_content(*new)).unwrap(), b"hallo\n");
    // the folder lists the object; the inode the kernel may still cache reads the stored file
    assert!(fs.entries(folder).unwrap().iter().any(|e| e.0.starts_with("sh.txt")), "{:?}", fs.entries(folder));
    assert_eq!(*fs.content(ino).unwrap(), b"hallo\n");
    assert_eq!(fs.getattr_of(ino).unwrap().size, 6);
    // writing needs a write handle
    assert!(fs.write_at(ino, 0, b"x").is_err());
    // once the kernel forgets the new file's own inode, it goes; the listing's entry stays
    fs.forget_ino(ino);
    assert!(fs.content(ino).is_err());
    assert!(fs.lookup_name(folder, "sh.txt").is_ok());

    // an existing text: open with O_TRUNC (one request with atomic O_TRUNC), dup2, close, write, close
    let m = fs.lookup_name(day, &mails[0]).unwrap().ino.0;
    let md = fs.lookup_name(m, "mail.md").unwrap().ino.0;
    let old = rt().block_on(env.admin.get_text(mail, "sample:mail.md")).unwrap();
    let fh = fs.open_write(md, true).unwrap();
    assert!(fs.read_at(md, 0, 100).unwrap().is_empty());
    fs.flush_file(md, fh).unwrap();
    assert_eq!(rt().block_on(env.admin.get_text(mail, "sample:mail.md")).unwrap(), old, "stored empty on flush");
    fs.write_at(md, 0, b"# Neu\n").unwrap();
    fs.flush_file(md, fh).unwrap();
    fs.release_file(md, fh).unwrap();
    assert_eq!(rt().block_on(env.admin.get_text(mail, "sample:mail.md")).unwrap(), "# Neu\n");
    assert_eq!(*fs.content(md).unwrap(), b"# Neu\n");

    // two handles on one text (a second open for writing): sent once the last one is released
    let fh1 = fs.open_write(md, false).unwrap();
    let fh2 = fs.open_write(md, false).unwrap();
    fs.set_size(md, 0, true).unwrap();
    fs.write_at(md, 0, b"# Zwei\n").unwrap();
    fs.release_file(md, fh1).unwrap();
    assert_eq!(rt().block_on(env.admin.get_text(mail, "sample:mail.md")).unwrap(), "# Neu\n");
    fs.release_file(md, fh2).unwrap();
    assert_eq!(rt().block_on(env.admin.get_text(mail, "sample:mail.md")).unwrap(), "# Zwei\n");

    // fsync of a new file, then more writes: the object made by the first send is written again,
    // no second object
    let before = attachment_ids(&env, mail);
    let (a, fh) = fs.create_file(folder, "spaet.txt").unwrap();
    let ino = a.ino.0;
    fs.fsync_file(ino).unwrap();
    let after = attachment_ids(&env, mail);
    assert_eq!(after.len(), before.len() + 1);
    let new = *after.iter().find(|i| !before.contains(i)).unwrap();
    assert_eq!(rt().block_on(env.admin.get_content(new)).unwrap(), b"");
    assert_eq!(fs.lookup_name(folder, "spaet.txt").unwrap().ino.0, ino, "still the open file");
    fs.write_at(ino, 0, b"jetzt\n").unwrap();
    fs.release_file(ino, fh).unwrap();
    assert_eq!(attachment_ids(&env, mail).len(), before.len() + 1, "a second object");
    assert_eq!(rt().block_on(env.admin.get_content(new)).unwrap(), b"jetzt\n");

    // `echo eins > u.txt; echo zwei > u.txt; echo drei >> u.txt` right after another: the name
    // still leads to the new object, and the later sends write its content
    let before = attachment_ids(&env, mail);
    let (a, fh) = fs.create_file(folder, "u.txt").unwrap();
    let ino = a.ino.0;
    fs.write_at(ino, 0, b"eins\n").unwrap();
    fs.release_file(ino, fh).unwrap();
    let after = attachment_ids(&env, mail);
    let new = *after.iter().find(|i| !before.contains(i)).unwrap();
    assert_eq!(fs.lookup_name(folder, "u.txt").unwrap().ino.0, ino);
    let fh = fs.open_write(ino, true).unwrap();
    fs.write_at(ino, 0, b"zwei\n").unwrap();
    fs.release_file(ino, fh).unwrap();
    assert_eq!(rt().block_on(env.admin.get_content(new)).unwrap(), b"zwei\n");
    let fh = fs.open_write(ino, false).unwrap();
    let end = fs.getattr_of(ino).unwrap().size;
    assert_eq!(end, 5);
    fs.write_at(ino, end, b"drei\n").unwrap();
    fs.release_file(ino, fh).unwrap();
    assert_eq!(rt().block_on(env.admin.get_content(new)).unwrap(), b"zwei\ndrei\n");
    assert_eq!(attachment_ids(&env, mail).len(), after.len(), "one object");
    let obj = rt().block_on(env.admin.get_object(new, None)).unwrap();
    assert_eq!(obj.content.as_ref().unwrap()["mediaType"], "text/plain", "{:?}", obj.content);

    // at unmount, buffers still held are sent
    let fh = fs.open_write(md, true).unwrap();
    fs.write_at(md, 0, b"# Ende\n").unwrap();
    assert_eq!(fs.send_all(), 0);
    assert_eq!(rt().block_on(env.admin.get_text(mail, "sample:mail.md")).unwrap(), "# Ende\n");
    fs.release_file(md, fh).unwrap();
}

/// A refused send: `fsync` and `release` return the error, the server's message is a line in
/// `/.i3cm-errors`, and the new file's node goes at its last release. A file of an object cannot be
/// removed through the mount, so `rm` followed by a refused create cannot lose the object.
#[test]
fn a_refused_send_is_reported() {
    let env = env(1, 2);
    let fs = driver(&env);
    let mb = fs.lookup_name(1, "sample:mailbox").unwrap().ino.0;
    let day = fs.lookup_name(mb, "2026-11-20").unwrap().ino.0;
    let mails: Vec<String> = fs.entries(day).unwrap().into_iter().map(|e| e.0).filter(|n| !n.ends_with(".md")).collect();
    let (folder, mail) = drop_folder(&env, &fs, &mails[1]);

    // unlink of an object's file is refused; the object stays
    let (first, _) = fs.entries(folder).unwrap().into_iter().next().unwrap();
    assert!(fs.unlink_entry(folder, &first).is_err());
    assert_eq!(attachment_ids(&env, mail).len(), 2);

    let (a, fha) = fs.create_file(folder, "a.txt").unwrap();
    let (b, fhb) = fs.create_file(folder, "b.txt").unwrap();
    fs.write_at(a.ino.0, 0, b"eins\n").unwrap();
    fs.write_at(b.ino.0, 0, b"zwei\n").unwrap();
    fs.flush_file(a.ino.0, fha).unwrap();
    // the folder's mail goes before the files are sent: the server refuses them
    let mut o = i3cm_client::Order::new();
    o.delete(mail);
    rt().block_on(env.admin.order(&o)).unwrap();
    assert!(fs.fsync_file(b.ino.0).is_err());
    assert!(fs.release_file(a.ino.0, fha).is_err());
    // the last release tries a file refused on fsync once more
    assert!(fs.release_file(b.ino.0, fhb).is_err());
    let err = fs.lookup_name(1, ".i3cm-errors").unwrap().ino.0;
    let text = String::from_utf8(fs.content(err).unwrap().to_vec()).unwrap();
    assert_eq!((text.matches(" a.txt: ").count(), text.matches(" b.txt: ").count()), (1, 2), "{text}");
    for n in ["a.txt", "b.txt"] {
        assert!(fs.lookup_name(folder, n).is_err(), "{n} still there");
    }
}

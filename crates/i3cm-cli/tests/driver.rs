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
        Api::new(&Config {
            server: env.url.clone(),
            tenant: "t".into(),
            token: env.token.clone(),
            lang: "de-DE".into(),
        }),
        Duration::from_secs(600),
    )
}

fn requests(env: &Env) -> u64 {
    rt().block_on(env.admin.metrics()).unwrap()["requests"]
        .as_u64()
        .unwrap()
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
        report.push(format!(
            "{}: {} directories, {} files, {cost} requests",
            if read { "find + cat" } else { "find" },
            counts.0,
            counts.1
        ));
        assert!(
            cost <= 2 * counts.0 + 2,
            "{cost} requests for {} directories",
            counts.0
        );
    }
    println!("{}", report.join("\n"));
}

fn compare(env: &Env, fs: &Fs, dir: u64, aspect: &str, node: &str, depth: u32, seen: &mut u64) {
    let children = rt()
        .block_on(env.admin.aspect_children(aspect, node))
        .unwrap();
    let named: Vec<Named> = children
        .iter()
        .map(|c| Named {
            name: &c.name,
            file: c.file,
            fallback: c.fallback_name.as_deref(),
            key: &c.node,
        })
        .collect();
    let expected = project(&named);
    let got: Vec<String> = fs.entries(dir).unwrap().into_iter().map(|e| e.0).collect();
    assert_eq!(
        got,
        expected.iter().map(|e| e.0.clone()).collect::<Vec<_>>(),
        "listing of {aspect} {node}"
    );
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
                    Slot::Index(i) => rt()
                        .block_on(env.admin.aspect_index(
                            aspect,
                            &c.node,
                            i3cm_tools::dir_name(&expected, *i),
                        ))
                        .unwrap()
                        .into_bytes(),
                    _ => rt()
                        .block_on(env.admin.aspect_file(aspect, &c.node, &c.display_name))
                        .unwrap(),
                };
                let bytes = fs.content(a.ino.0).unwrap();
                assert_eq!(*bytes, api, "bytes of {name}");
                assert_eq!(a.size, api.len() as u64, "size of {name}");
                // an index under another name than the listing assumed (collision) has its own inode
                let want = match slot {
                    Slot::Index(i)
                        if i3cm_tools::dir_name(&expected, *i) != Some(c.name.as_str()) =>
                    {
                        Some(i3cm_tools::ino(&[
                            "i",
                            aspect,
                            &c.node,
                            i3cm_tools::dir_name(&expected, *i).unwrap(),
                        ]))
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
        assert!(
            root.contains(&a.to_string()) && root.contains(&format!("{a}.md")),
            "{root:?}"
        );
    }
    let mut seen = 0;
    for (a, depth) in [
        ("sample:mailbox", 10),
        ("sample:recipients", 10),
        ("_type", 3),
    ] {
        let top = fs.lookup_name(1, a).unwrap();
        compare(&env, &fs, top.ino.0, a, "", depth, &mut seen);
        let idx = fs.lookup_name(1, &format!("{a}.md")).unwrap();
        assert_eq!(
            *fs.content(idx.ino.0).unwrap(),
            rt().block_on(env.admin.aspect_index(a, "", None))
                .unwrap()
                .into_bytes()
        );
    }
    println!("compared {seen} entries");

    // the same text in two views: same inode
    let mb = fs.lookup_name(1, "sample:mailbox").unwrap().ino.0;
    let day = fs.lookup_name(mb, "2026-11-20").unwrap().ino.0;
    let (mail_name, _) = fs
        .entries(day)
        .unwrap()
        .into_iter()
        .find(|e| !e.0.ends_with(".md"))
        .unwrap();
    let mail = fs.lookup_name(day, &mail_name).unwrap().ino.0;
    let md = fs.lookup_name(mail, "mail.md").unwrap();
    let rc = fs.lookup_name(1, "sample:recipients").unwrap().ino.0;
    let same = fs
        .entries(rc)
        .unwrap()
        .into_iter()
        .filter(|e| !e.0.ends_with(".md"))
        .find_map(|(g, _)| {
            let gi = fs.lookup_name(rc, &g).unwrap().ino.0;
            let m = fs.lookup_name(gi, &mail_name).ok()?;
            fs.lookup_name(m.ino.0, "mail.md").ok()
        });
    assert_eq!(same.unwrap().ino, md.ino);

    // `_id` lists nothing but reaches every object
    let idr = fs.lookup_name(1, "_id").unwrap().ino.0;
    assert!(fs.entries(idr).unwrap().is_empty());
    let id = rt()
        .block_on(env.admin.aspect_entry(
            "sample:mailbox",
            &format!("o:{}", uuid_of(&env, &mail_name)),
            None,
        ))
        .unwrap()
        .id
        .unwrap();
    let obj = fs.lookup_name(idr, &id.to_string()).unwrap();
    let text = fs.lookup_name(obj.ino.0, "mail.md").unwrap();
    assert_eq!(text.ino, md.ino);
    let index = fs.lookup_name(idr, &format!("{id}.md")).unwrap();
    assert!(
        String::from_utf8_lossy(&fs.content(index.ino.0).unwrap())
            .contains(&format!("_id: \"{id}\""))
    );
    assert!(fs.lookup_name(idr, "not-an-id").is_err());
}

/// Id of the mail with this display name (via the tool API).
fn uuid_of(env: &Env, mail_name: &str) -> uuid::Uuid {
    let v = rt()
        .block_on(env.admin.tool_exec(
            "/sample:mailbox/2026-11-20",
            &["head", "-n", "2", &format!("{mail_name}.md")],
        ))
        .unwrap();
    let line = v["stdout"]
        .as_str()
        .unwrap()
        .lines()
        .nth(1)
        .unwrap()
        .to_string();
    uuid::Uuid::parse_str(line.trim_start_matches("_id: \"").trim_end_matches('"')).unwrap()
}

/// A request with the given bearer token; the answer as JSON.
fn call(
    env: &Env,
    method: reqwest::Method,
    path: &str,
    body: serde_json::Value,
    bearer: &str,
) -> serde_json::Value {
    let r = reqwest::blocking::Client::new()
        .request(method, format!("{}{path}", env.url))
        .bearer_auth(bearer)
        .json(&body)
        .send()
        .unwrap();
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
    let ops = rt()
        .block_on(env.store.init_operator_tenant("ops", "alice", None))
        .unwrap();
    let h = call(
        &env,
        Method::POST,
        "/v1/operator/hosts",
        json!({"name": "h1"}),
        &ops.token,
    );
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
        call(
            &env,
            Method::PATCH,
            &format!("/v1/operator/registry/main/{n}/1.0.0"),
            json!({"offered": true}),
            &ops.token,
        );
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
        (
            newmod["version"].as_str(),
            newmod["state"].as_str(),
            newmod["source"].as_str()
        ),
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
    assert!(
        text.contains("_installed/sample") && text.contains("install."),
        "{text}"
    );
    // a module that is not offered cannot be moved in: there is no such entry
    assert!(fs.lookup_name(reg, "hidden").is_err());
}

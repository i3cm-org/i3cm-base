//! The `rooms` profile: one tenant of three sizes with cases, their rooms and members, read and
//! written by an administrator and by members of 3 and of 200 cases.
//!
//! The profile is built against the tree it is compiled in: with kernel 0.11 the members' rights
//! come from a condition over the room (`_room.roomCase.members = %me`), from 0.12 on from
//! assignments at the case rooms. The data (rooms, cases, items, parts, members) is the same.
//!
//! Three steps, each a separate run on its own database:
//!
//! * `--rooms catalog --catalog FILE`: the kernel types with the gauge module `bench` and 19 filler
//!   modules (20 active modules), built with the tree's typecat;
//! * `--rooms build --database-url URL --size small|medium|large --state FILE`: a new tenant with the
//!   data, `VACUUM ANALYZE`, the readers' tokens and the ids the measurement needs in FILE; the
//!   database is then dumped once and every measurement starts from a copy;
//! * `--rooms measure --database-url URL --state FILE --out FILE`: the read cases (3 readers x 10
//!   queries), the parts cases, `GET /v1/ui/pages` (0.12 on), the write cases with the split of
//!   the time per order into the database and the rest; one JSON line appended to `--out`.

use anyhow::{Context, Result, bail};
use i3cm_client::{Client, Order};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The kernel this binary is built against: 0.11 decides rights by conditions.
pub fn legacy() -> bool {
    env!("CARGO_PKG_VERSION").starts_with("0.11.")
}

/// Rooms, cases, objects and users of one tenant size.
#[derive(Clone, Copy, Debug)]
pub struct Size {
    pub name: &'static str,
    pub cases: usize,
    pub objects: usize,
    pub users: usize,
}

pub const SIZES: [Size; 3] = [
    Size { name: "small", cases: 50, objects: 20_000, users: 10 },
    Size { name: "medium", cases: 2_000, objects: 500_000, users: 50 },
    Size { name: "large", cases: 5_000, objects: 2_000_000, users: 200 },
];

/// Every case has its own room and three sub rooms.
const ROOMS_PER_CASE: usize = 4;
/// Every tenth item has a part (`bench:Note`).
const NOTE_EVERY: usize = 10;
const FILLERS: usize = 19;

impl Size {
    pub fn by_name(n: &str) -> Result<Size> {
        SIZES.iter().copied().find(|s| s.name == n).with_context(|| format!("unknown size {n} (small, medium, large)"))
    }
    fn rooms(&self) -> usize {
        self.cases * ROOMS_PER_CASE
    }
    /// Items so that rooms, cases, items and their parts make `objects`.
    fn items(&self) -> usize {
        ((self.objects - self.rooms() - self.cases) as f64 / (1.0 + 1.0 / NOTE_EVERY as f64)).round() as usize
    }
    /// The cases of a reader: 3, or 200 spread over the tenant (all of them in the small one).
    fn reader_cases(&self, n: usize) -> Vec<usize> {
        let n = n.min(self.cases);
        (0..n).map(|i| i * self.cases / n).collect()
    }
}

// ---------------------------------------------------------------------------------------------
// catalog

const TYPES_TS: &str = r#"import { ns, indexed, partOf, inheritsRights, Ref, Enum, Int } from "@i3cm/lib";
import { Carrier, Room } from "@i3cm/base";

/** A case: its own room and three sub rooms, and the people working on it. */
@ns("bench")
export class Case {
  @indexed name!: string;
  rooms!: Ref<Room, "roomCase">[];
  members!: Ref<Carrier, "memberOf">[];
}

/** The bulk of the data: items lying in the rooms of a case. */
@ns("bench")
export class Item {
  @indexed title!: string;
  @indexed status!: Enum<"open" | "done">;
  n?: Int;
  case?: Ref<Case, "items">;
  related!: Ref<Item, "relatedBy">[];
}

/** A part of an item, read with the rights on its item. */
@ns("bench")
export class Note {
  text?: string;
  @partOf @inheritsRights item!: Ref<Item, "notes">;
}
"#;

const ASPECT_TS: &str = r#"import { aspect } from "@i3cm/lib";

/** All items, without grouping: the entry lists them, paged by key. */
export const items = aspect("items", {
  entry: { type: "bench:Item" },
  nodes: { "bench:Item": { attributes: { title: "title", status: "status" } } },
});
"#;

fn bench_module_ts() -> String {
    let head = "import type { ProfileDef } from \"@i3cm/lib\";\n\n/** The gauge module of i3cm-loadtest (profile `rooms`). */\nexport const module = { name: \"bench\", requires: [\"base\"], mandatory: true };\nexport const rooms: string[] = [\"bench\"];\n";
    if legacy() {
        format!(
            "{head}export const profiles: ProfileDef[] = [\n  {{ name: \"member\", rights: [\n    {{ sign: \"+\", art: [\"read\", \"write\", \"create\", \"place\", \"delete\"], types: [\"bench:Item\"], room: \"root\", when: \"_room.roomCase.members = %me\" }},\n    {{ sign: \"+\", art: [\"read\"], types: [\"bench:Case\"], room: \"root\", when: \"_room.roomCase.members = %me\" }},\n    {{ sign: \"+\", art: [\"read\"], types: [\"base:Room\"], room: \"root\", when: \"roomCase.members = %me\" }} ] }},\n];\n"
        )
    } else {
        format!(
            "{head}export const profiles: ProfileDef[] = [\n  {{ name: \"member\", rights: [\n    {{ sign: \"+\", art: [\"read\", \"write\", \"create\", \"place\", \"remove\", \"delete\"], types: [\"bench:Item\"] }},\n    {{ sign: \"+\", art: [\"read\"], types: [\"bench:Case\", \"base:Room\"] }} ] }},\n];\nexport const pages = [\n  {{ name: \"main\", level: \"work\", title: \"Bench\" }},\n  {{ name: \"cases\", level: \"useradmin\", title: \"Cases\", requires: {{ profiles: [\"member\"] }} }},\n  {{ name: \"setup\", level: \"moduleadmin\", title: \"Setup\", requires: {{ may: {{ art: \"write\", type: \"bench:Case\", room: \"root\" }} }} }},\n];\n"
        )
    }
}

fn filler_module_ts(name: &str) -> String {
    let pages = if legacy() {
        String::new()
    } else {
        "export const pages = [\n  { name: \"main\", level: \"work\", title: \"Filler\" },\n  { name: \"setup\", level: \"moduleadmin\", title: \"Setup\", requires: { profiles: [\"user\"] } },\n];\n".to_string()
    };
    format!(
        "import type {{ ProfileDef }} from \"@i3cm/lib\";\n\n/** A filler module of i3cm-loadtest: 20 active modules in all. */\nexport const module = {{ name: \"{name}\", requires: [\"base\"], mandatory: true }};\nexport const rooms: string[] = [];\nexport const profiles: ProfileDef[] = [\n  {{ name: \"user\", rights: [ {{ sign: \"+\", art: [\"read\"], types: [\"{name}:Thing\"], room: \"root\" }} ] }},\n];\n{pages}"
    )
}

fn filler_types_ts(name: &str) -> String {
    format!("import {{ ns, indexed }} from \"@i3cm/lib\";\n\n@ns(\"{name}\")\nexport class Thing {{\n  @indexed name!: string;\n}}\n")
}

fn templates(ns: &str, names: &[&str]) -> String {
    names.iter().map(|n| format!("<template data-page=\"{ns}\" data-name=\"{n}\"><p>{n}</p></template>\n")).collect()
}

fn fillers() -> Vec<String> {
    (1..=FILLERS).map(|i| format!("benchf{i:02}")).collect()
}

/// Writes the modules into `dir` and builds the catalog with the tree's typecat.
pub fn catalog(out: &std::path::Path, dir: &std::path::Path) -> Result<()> {
    let root = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let write = |p: std::path::PathBuf, s: &str| -> Result<()> {
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(&p, s).with_context(|| p.display().to_string())
    };
    let mut modules = vec![];
    let b = dir.join("bench");
    write(b.join("i3cm/module.ts"), &bench_module_ts())?;
    write(b.join("i3cm/types/bench.ts"), TYPES_TS)?;
    write(b.join("i3cm/aspects/items.ts"), ASPECT_TS)?;
    if !legacy() {
        write(b.join("i3cm/ui/bench.html"), &templates("bench", &["main", "cases", "setup"]))?;
    }
    modules.push(b);
    for f in fillers() {
        let d = dir.join(&f);
        write(d.join("i3cm/module.ts"), &filler_module_ts(&f))?;
        write(d.join("i3cm/types/thing.ts"), &filler_types_ts(&f))?;
        if !legacy() {
            write(d.join(format!("i3cm/ui/{f}.html")), &templates(&f, &["main", "setup"]))?;
        }
        modules.push(d);
    }
    let mut cmd = std::process::Command::new("node");
    cmd.arg(root.join("tools/typecat/typecat.mjs")).arg(root.join("types"));
    for m in &modules {
        cmd.arg("--module").arg(m);
    }
    cmd.arg("--out").arg(out);
    let st = cmd.status().context("node typecat")?;
    if !st.success() {
        bail!("typecat failed: {st}");
    }
    println!("catalog {} ({} modules of the gauge, kernel {})", out.display(), modules.len(), env!("CARGO_PKG_VERSION"));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// building the data

/// One reader with the ids its cases need: everything here is per state (ids are new in each).
#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct Reader {
    pub token: String,
    pub account: Uuid,
    /// Indexes of the reader's cases (all of them for the administrator: none listed).
    pub cases: Vec<usize>,
    pub home_case: Uuid,
    /// The rooms of the reader's first three cases: case room, then its sub rooms.
    pub rooms: Vec<Uuid>,
    /// Items of the first cases with the index of their room in `rooms`.
    pub items: Vec<(Uuid, usize)>,
    pub notes: Vec<Uuid>,
    /// `after` for list pages 10 and 100 and aspect page 10 (the last id of the page before);
    /// a list shorter than that keeps its last id, so the page reads empty.
    pub list_after: BTreeMap<String, Option<String>>,
    /// Rows per page, as the reader saw them when the state was built.
    pub rows: BTreeMap<String, usize>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct State {
    pub kernel: String,
    pub size: String,
    pub tenant: String,
    pub aspect: String,
    pub counts: BTreeMap<String, usize>,
    pub readers: BTreeMap<String, Reader>,
    pub build_seconds: f64,
}

/// Runs `make(i)` for `i` in `0..n` with `conc` workers, each order retried on a conflict.
async fn parallel<F, Fut>(n: usize, conc: usize, make: F) -> Result<()>
where
    F: Fn(usize) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let make = Arc::new(make);
    let next = Arc::new(AtomicUsize::new(0));
    let mut tasks = vec![];
    for _ in 0..conc {
        let (make, next) = (make.clone(), next.clone());
        tasks.push(tokio::spawn(async move {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    return Ok::<_, anyhow::Error>(());
                }
                make(i).await?;
            }
        }));
    }
    for t in tasks {
        t.await??;
    }
    Ok(())
}

/// An order, tried again a few times when it collides with another one (`order.retry`, 409).
async fn order(c: &Client, o: &Order) -> Result<i3cm_client::OrderResult> {
    let mut wait = Duration::from_millis(20);
    for attempt in 1.. {
        match c.order(o).await {
            Ok(r) => return Ok(r),
            Err(e) if attempt < 8 && (e.status() == Some(409) || e.status() == Some(503)) && e.error_id() != Some("assurance.violated") => {
                tokio::time::sleep(wait).await;
                wait *= 2;
            }
            Err(e) => return Err(anyhow::anyhow!("{e}")),
        }
    }
    unreachable!()
}

fn id(v: &Value) -> Option<String> {
    v.get("node").or(v.get("id")).and_then(|x| x.as_str()).map(str::to_string)
}

/// Walks a keyset-paged list to page `pages.max()`, noting the `after` of each wanted page.
async fn cursors(
    c: &Client,
    path: &str,
    extra: &[(&str, &str)],
    pages: &[usize],
) -> Result<(BTreeMap<usize, Option<String>>, BTreeMap<usize, usize>)> {
    let mut out = BTreeMap::new();
    let mut rows = BTreeMap::new();
    let mut after: Option<String> = None;
    let last = *pages.iter().max().unwrap();
    for page in 1..=last {
        if pages.contains(&page) {
            out.insert(page, after.clone());
        }
        let mut q: Vec<(&str, &str)> = extra.to_vec();
        q.push(("limit", "100"));
        let a = after.clone().unwrap_or_default();
        if after.is_some() {
            q.push(("after", &a));
        }
        let v = c.get_q_value(path, &q).await.with_context(|| format!("{path} page {page}"))?;
        let arr = v.as_array().cloned().unwrap_or_default();
        if pages.contains(&page) {
            rows.insert(page, arr.len());
        }
        if let Some(l) = arr.last().and_then(id) {
            after = Some(l);
        }
    }
    Ok((out, rows))
}

pub async fn build(admin: &Client, store: &i3cm_server::i3cm_store::Store, size: Size, tenant: &str, seed: u64) -> Result<State> {
    let t_all = Instant::now();
    let _ = seed; // the data is fixed by the size; the seed is kept for later variants
    let rooms = admin.rooms().await?;
    let bench = *rooms.get("bench").context("module room bench missing (is the gauge catalog loaded?)")?;
    let items_total = size.items();
    let per_case = move |c: usize| items_total / size.cases + usize::from(c < items_total % size.cases);
    // one note on every NOTE_EVERY-th item of each case
    let notes_total: usize = (0..size.cases).map(|c| per_case(c).div_ceil(NOTE_EVERY)).sum();
    println!(
        "building {} ({} cases, {} rooms, {items_total} items, {notes_total} notes, {} users), kernel {}",
        size.name,
        size.cases,
        size.rooms(),
        size.users,
        env!("CARGO_PKG_VERSION")
    );

    // users: 0 is the member of 3 cases, 1 the member of 200, the others share the cases
    let t = Instant::now();
    let mut users: Vec<Uuid> = vec![];
    for chunk in (0..size.users).collect::<Vec<_>>().chunks(25) {
        let mut o = Order::new();
        for i in chunk {
            o.create(&format!("p{i}"), None, json!({"base:Person": {"firstName": "User", "lastName": format!("No. {i}")}, "base:PersonAccount": {"login": format!("user{i:03}-{}", &Uuid::new_v4().simple().to_string()[..6])}}));
        }
        let r = order(admin, &o).await?;
        users.extend(chunk.iter().map(|i| r.created[&format!("p{i}")]));
    }
    // every user holds the filler modules' profile, so 20 modules are in use
    for u in &users {
        for f in fillers() {
            admin.assign(&format!("{f}:user"), *u).await.with_context(|| format!("assign {f}:user"))?;
        }
        if legacy() {
            admin.assign("bench:member", *u).await.context("assign bench:member")?;
        }
    }
    println!("  {} users in {:.1} s", users.len(), t.elapsed().as_secs_f64());

    // rooms: per case its room under `bench` and three sub rooms
    let t = Instant::now();
    let case_rooms: Arc<Mutex<Vec<[Uuid; ROOMS_PER_CASE]>>> = Arc::new(Mutex::new(vec![[Uuid::nil(); ROOMS_PER_CASE]; size.cases]));
    {
        let (a, cr) = (admin.clone(), case_rooms.clone());
        let per = 10usize;
        parallel(size.cases.div_ceil(per), 8, move |k| {
            let (a, cr) = (a.clone(), cr.clone());
            async move {
                let mut o = Order::new();
                let range = (k * per)..((k + 1) * per).min(size.cases);
                for c in range.clone() {
                    let r = format!("r{c}");
                    o.create(&r, None, json!({"base:Room": {"name": format!("case-{c:05}")}}));
                    o.link("base:Room.parent", r.as_str(), bench);
                    for s in 1..ROOMS_PER_CASE {
                        let sr = format!("r{c}s{s}");
                        o.create(&sr, None, json!({"base:Room": {"name": format!("case-{c:05}-{}", ["", "a", "b", "c"][s])}}));
                        o.link("base:Room.parent", sr.as_str(), r.as_str());
                    }
                }
                let res = order(&a, &o).await?;
                let mut cr = cr.lock().unwrap();
                for c in range {
                    cr[c][0] = res.created[&format!("r{c}")];
                    for s in 1..ROOMS_PER_CASE {
                        cr[c][s] = res.created[&format!("r{c}s{s}")];
                    }
                }
                Ok(())
            }
        })
        .await?;
    }
    let case_rooms: Vec<[Uuid; ROOMS_PER_CASE]> = case_rooms.lock().unwrap().clone();
    println!("  {} rooms in {:.1} s", size.rooms(), t.elapsed().as_secs_f64());

    // cases, each in its own room, linked to its four rooms
    let t = Instant::now();
    let cases: Arc<Mutex<Vec<Uuid>>> = Arc::new(Mutex::new(vec![Uuid::nil(); size.cases]));
    {
        let (a, cs, cr) = (admin.clone(), cases.clone(), Arc::new(case_rooms.clone()));
        parallel(size.cases, 8, move |c| {
            let (a, cs, cr) = (a.clone(), cs.clone(), cr.clone());
            async move {
                let mut o = Order::new();
                o.create("c", Some(cr[c][0]), json!({"bench:Case": {"name": format!("Case {c:05}")}}));
                for r in cr[c] {
                    o.link("bench:Case.rooms", "c", r);
                }
                let res = order(&a, &o).await?;
                cs.lock().unwrap()[c] = res.created["c"];
                Ok(())
            }
        })
        .await?;
    }
    let cases: Vec<Uuid> = cases.lock().unwrap().clone();
    println!("  {} cases in {:.1} s", cases.len(), t.elapsed().as_secs_f64());

    // members: two of the other users per case, and the two readers
    let t = Instant::now();
    let mut members: Vec<Vec<usize>> = vec![vec![]; size.cases];
    let others = size.users.saturating_sub(2).max(1);
    for (c, m) in members.iter_mut().enumerate() {
        m.push(2 + (2 * c) % others);
        m.push(2 + (2 * c + 1) % others);
    }
    let r3 = size.reader_cases(3);
    let r200 = size.reader_cases(200);
    for c in &r3 {
        members[*c].push(0);
    }
    for c in &r200 {
        members[*c].push(1);
    }
    for m in members.iter_mut() {
        m.sort();
        m.dedup();
    }
    // links one after the other (with 0.11 each link gives the person a version)
    let pairs: Vec<(usize, usize)> = members.iter().enumerate().flat_map(|(c, m)| m.iter().map(move |u| (c, *u))).collect();
    for chunk in pairs.chunks(200) {
        let mut o = Order::new();
        for (c, u) in chunk {
            o.link("bench:Case.members", cases[*c], users[*u]);
        }
        order(admin, &o).await?;
    }
    if !legacy() {
        // from 0.12 on the right comes from an assignment at the case room
        let a = admin.clone();
        let (pairs, users, cr) = (Arc::new(pairs.clone()), Arc::new(users.clone()), Arc::new(case_rooms.clone()));
        parallel(pairs.len(), 8, move |k| {
            let (a, pairs, users, cr) = (a.clone(), pairs.clone(), users.clone(), cr.clone());
            async move {
                let (c, u) = pairs[k];
                let mut wait = Duration::from_millis(20);
                for attempt in 1.. {
                    match a.post_value("/assignments", &json!({"profile": "bench:member", "carrier": users[u], "room": cr[c][0]})).await {
                        Ok(_) => break,
                        Err(e) if attempt < 8 && e.status() == Some(409) => {
                            tokio::time::sleep(wait).await;
                            wait *= 2;
                        }
                        Err(e) => bail!("assignment: {e}"),
                    }
                }
                Ok(())
            }
        })
        .await?;
    }
    println!("  {} memberships in {:.1} s", pairs.len(), t.elapsed().as_secs_f64());

    // items: per case, spread over its four rooms, every tenth with a note; one worker per case
    // at a time, so two orders never link the same case
    let t = Instant::now();
    let wanted: std::collections::BTreeSet<usize> = r3.iter().chain(r200.iter().take(3)).copied().chain(0..3.min(size.cases)).collect();
    let kept: Arc<Mutex<BTreeMap<usize, Kept>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let done = Arc::new(AtomicUsize::new(0));
    {
        let (a, cs, cr, kept, wanted, done) =
            (admin.clone(), Arc::new(cases.clone()), Arc::new(case_rooms.clone()), kept.clone(), Arc::new(wanted), done.clone());
        parallel(size.cases, 16, move |c| {
            let (a, cs, cr, kept, wanted, done) = (a.clone(), cs.clone(), cr.clone(), kept.clone(), wanted.clone(), done.clone());
            async move {
                let n = per_case(c);
                let mut items = vec![];
                let mut notes = vec![];
                for start in (0..n).step_by(100) {
                    let mut o = Order::new();
                    let end = (start + 100).min(n);
                    for k in start..end {
                        let l = format!("i{k}");
                        let room = k % ROOMS_PER_CASE;
                        o.create(&l, Some(cr[c][room]), json!({"bench:Item": {"title": format!("item {c:05}-{k:05}"), "status": if k % 3 == 0 { "open" } else { "done" }, "n": k}}));
                        o.link("bench:Item.case", l.as_str(), cs[c]);
                        if k % NOTE_EVERY == 0 {
                            let nl = format!("n{k}");
                            o.create(&nl, None, json!({"bench:Note": {"text": format!("note on item {c:05}-{k:05}")}}));
                            o.link("bench:Note.item", nl.as_str(), l.as_str());
                        }
                    }
                    let res = order(&a, &o).await.with_context(|| format!("items of case {c}"))?;
                    if wanted.contains(&c) {
                        for k in start..end {
                            items.push((res.created[&format!("i{k}")], k % ROOMS_PER_CASE));
                            if let Some(n) = res.created.get(&format!("n{k}")) {
                                notes.push(*n);
                            }
                        }
                    }
                    let d = done.fetch_add(end - start, Ordering::Relaxed) + end - start;
                    if d / 100_000 != (d - (end - start)) / 100_000 {
                        println!("    ... {d} items");
                    }
                }
                if wanted.contains(&c) {
                    kept.lock().unwrap().insert(c, (items, notes));
                }
                Ok(())
            }
        })
        .await?;
    }
    println!("  {items_total} items in {:.1} s ({:.0}/s)", t.elapsed().as_secs_f64(), items_total as f64 / t.elapsed().as_secs_f64());

    let t = Instant::now();
    let db = store.client().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    db.batch_execute("VACUUM ANALYZE").await?;
    println!("  VACUUM ANALYZE in {:.1} s", t.elapsed().as_secs_f64());

    // the readers
    let kept = kept.lock().unwrap().clone();
    let aspects = admin.get_q_value("/aspects", &[]).await?;
    let aspect = aspects
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("name").and_then(|n| n.as_str()).or(a.as_str()))
        .find(|n| n.ends_with("items"))
        .context("aspect bench:items missing")?
        .to_string();
    let me: Value = admin.get_q_value("/me", &[]).await?;
    let admin_id: Uuid = me.get("id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()).unwrap_or_default();
    let mut readers = BTreeMap::new();
    for (name, account, rcases, token) in [
        ("admin", admin_id, (0..3.min(size.cases)).collect::<Vec<usize>>(), admin.token().to_string()),
        ("member3", users[0], r3.clone(), admin.create_token(users[0]).await?),
        ("member200", users[1], r200.clone(), admin.create_token(users[1]).await?),
    ] {
        let mut r = Reader {
            token,
            account,
            cases: if name == "admin" { vec![] } else { rcases.clone() },
            home_case: cases[rcases[0]],
            ..Default::default()
        };
        for c in rcases.iter().take(3) {
            r.rooms.extend(case_rooms[*c]);
            let base = r.rooms.len() - ROOMS_PER_CASE;
            if let Some((items, notes)) = kept.get(c) {
                r.items.extend(items.iter().map(|(i, k)| (*i, base + k)));
                r.notes.extend(notes.iter().copied());
            }
        }
        let c = admin.with_token(&r.token);
        let (cur, rows) = cursors(&c, "/types/bench:Item/objects", &[], &[1, 10, 100]).await?;
        for p in [1, 10, 100] {
            r.list_after.insert(format!("list_p{p}"), cur[&p].clone());
            r.rows.insert(format!("list_p{p}"), rows[&p]);
        }
        let (cur, rows) = cursors(&c, &format!("/aspects/{aspect}/children"), &[("node", "")], &[1, 10]).await?;
        for p in [1, 10] {
            r.list_after.insert(format!("aspect_p{p}"), cur[&p].clone());
            r.rows.insert(format!("aspect_p{p}"), rows[&p]);
        }
        println!(
            "  reader {name}: {} cases, {} items and {} notes kept, list rows {:?}",
            r.cases.len(),
            r.items.len(),
            r.notes.len(),
            r.rows
        );
        readers.insert(name.to_string(), r);
    }
    let mut counts = BTreeMap::new();
    counts.insert("cases".into(), size.cases);
    counts.insert("rooms".into(), size.rooms());
    counts.insert("items".into(), items_total);
    counts.insert("notes".into(), notes_total);
    counts.insert("users".into(), size.users);
    counts.insert("memberships".into(), pairs.len());
    Ok(State {
        kernel: env!("CARGO_PKG_VERSION").into(),
        size: size.name.into(),
        tenant: tenant.into(),
        aspect,
        counts,
        readers,
        build_seconds: t_all.elapsed().as_secs_f64(),
    })
}

// ---------------------------------------------------------------------------------------------
// measuring

/// What one read or write case does once.
/// What the build keeps of a case: its items with their room, and its notes.
type Kept = (Vec<(Uuid, usize)>, Vec<Uuid>);

type Op = Arc<dyn Fn(usize) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<usize>> + Send>> + Send + Sync>;

fn op<F, Fut>(f: F) -> Op
where
    F: Fn(usize) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<usize>> + Send + 'static,
{
    Arc::new(move |i| Box::pin(f(i)))
}

pub struct Opts {
    pub requests: usize,
    pub warmup: usize,
    pub conc: usize,
    /// Only cases whose key contains one of these.
    pub only: Vec<String>,
    /// `case=ms`: a `pg_sleep` of that length in the database before each request of the case
    /// (the probe of the threshold logic).
    pub probe: Vec<(String, f64)>,
    /// Report parts cases in every size, not only the medium one.
    pub parts_everywhere: bool,
    /// Seconds after which a slow case stops early (with at least `min_requests` measured; the
    /// warm-up gets a fifth of it): a case of several seconds per request cannot run 2,000 times.
    pub budget: Duration,
    pub min_requests: usize,
}

fn pct(v: &mut [Duration], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort();
    v[((v.len() as f64 - 1.0) * p).round() as usize].as_secs_f64() * 1e3
}

/// Statements of the database since the last reset: total execution time (ms), calls, and the
/// statement with the most time.
async fn db_time(store: &i3cm_server::i3cm_store::Store) -> Result<(f64, i64, String)> {
    let db = store.client().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    let filter = "dbid = (SELECT oid FROM pg_database WHERE datname = current_database()) AND query NOT LIKE '%pg_stat_statements%' AND query NOT LIKE '%pg_sleep%'";
    let row = db
        .query_one(
            &format!(
                "SELECT COALESCE(sum(total_exec_time), 0)::float8, COALESCE(sum(calls), 0)::int8 FROM pg_stat_statements WHERE {filter}"
            ),
            &[],
        )
        .await?;
    let (ms, calls): (f64, i64) = (row.get(0), row.get(1));
    let top = db
        .query(&format!("SELECT left(regexp_replace(query, '\\s+', ' ', 'g'), 300), round(total_exec_time::numeric / greatest(calls, 1), 3)::float8, calls FROM pg_stat_statements WHERE {filter} ORDER BY total_exec_time DESC LIMIT 1"), &[])
        .await?;
    let top =
        top.first().map(|r| format!("{} ms x {}: {}", r.get::<_, f64>(1), r.get::<_, i64>(2), r.get::<_, String>(0))).unwrap_or_default();
    Ok((ms, calls, top))
}

async fn db_reset(store: &i3cm_server::i3cm_store::Store) -> Result<()> {
    store.client().await.map_err(|e| anyhow::anyhow!("{e}"))?.batch_execute("SELECT pg_stat_statements_reset()").await?;
    Ok(())
}

/// Runs one case: warm-up, then `requests` timed runs with `conc` clients. Returns the
/// percentiles, the mean, the database time per run and the most expensive statement.
async fn run_case(key: &str, f: Op, o: &Opts, store: &i3cm_server::i3cm_store::Store) -> Result<Value> {
    let sleep = o.probe.iter().find(|(k, _)| k == key).map(|(_, ms)| *ms);
    let f = match sleep {
        Some(ms) => {
            let (inner, store) = (f.clone(), store.clone());
            op(move |i| {
                let (inner, store) = (inner.clone(), store.clone());
                async move {
                    store
                        .client()
                        .await
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                        .batch_execute(&format!("SELECT pg_sleep({})", ms / 1000.0))
                        .await?;
                    inner(i).await
                }
            })
        }
        None => f,
    };
    let rows = Arc::new(AtomicUsize::new(0));
    let mut out = json!({});
    let mut offset = 0;
    for (phase, count) in [("warm", o.warmup), ("measure", o.requests)] {
        if phase == "measure" {
            // without pg_stat_statements the database times stay 0
            let _ = db_reset(store).await;
        }
        let next = Arc::new(AtomicUsize::new(0));
        let errors = Arc::new(AtomicUsize::new(0));
        let lat = Arc::new(Mutex::new(Vec::with_capacity(count)));
        let t0 = Instant::now();
        let budget = if phase == "warm" { o.budget / 5 } else { o.budget };
        let min = if phase == "warm" { o.conc } else { o.min_requests };
        let mut tasks = vec![];
        for _ in 0..o.conc {
            let (next, errors, lat, f, rows) = (next.clone(), errors.clone(), lat.clone(), f.clone(), rows.clone());
            let key = key.to_string();
            tasks.push(tokio::spawn(async move {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count || (i >= min && t0.elapsed() > budget) {
                        break;
                    }
                    let t = Instant::now();
                    match f(offset + i).await {
                        Ok(n) => {
                            lat.lock().unwrap().push(t.elapsed());
                            rows.store(n, Ordering::Relaxed);
                        }
                        Err(e) => {
                            if errors.fetch_add(1, Ordering::Relaxed) < 3 {
                                eprintln!("{key}: {e:#}");
                            }
                        }
                    }
                }
            }));
        }
        for t in tasks {
            t.await?;
        }
        offset += count;
        let secs = t0.elapsed().as_secs_f64();
        let errors = errors.load(Ordering::Relaxed);
        // requests that ran: workers that stopped on the budget drew a number without running it
        let ran = lat.lock().unwrap().len() + errors;
        // more than 1 % errors fails the case, but its numbers are kept, so that one hot case
        // does not cost the measurements of the whole run
        let failed = errors * 100 > ran.max(1);
        if failed {
            eprintln!("{key}: {errors} of {ran} requests failed");
        }
        if phase == "measure" {
            let (db_ms, calls, top) = db_time(store).await.unwrap_or((0.0, 0, String::new()));
            let mut v = lat.lock().unwrap().clone();
            let n = v.len().max(1);
            let mean = v.iter().map(|d| d.as_secs_f64() * 1e3).sum::<f64>() / n as f64;
            let (p50, p95, p99) = (pct(&mut v, 0.5), pct(&mut v, 0.95), pct(&mut v, 0.99));
            println!(
                "  {key:<34} p50 {p50:>8.2}  p95 {p95:>8.2}  p99 {p99:>8.2} ms  rows {:>4}  db {:>6.2} ms/req  err {errors}",
                rows.load(Ordering::Relaxed),
                db_ms / n as f64
            );
            out = json!({"p50_ms": p50, "p95_ms": p95, "p99_ms": p99, "mean_ms": mean, "per_s": n as f64 / secs, "n": n, "cut_by_budget": n + errors < count, "errors": errors,
                "rows": rows.load(Ordering::Relaxed), "db_ms_per_req": db_ms / n as f64, "db_calls_per_req": calls as f64 / n as f64, "top_statement": top});
            if let Some(ms) = sleep {
                out["probe_sleep_ms"] = json!(ms);
            }
            if failed {
                out["failed"] = json!(true);
            }
        }
    }
    Ok(out)
}

fn len(v: &Value) -> usize {
    v.as_array().map(|a| a.len()).or_else(|| v.get("objects").and_then(|o| o.as_array()).map(|a| a.len())).unwrap_or(1)
}

fn get_op(c: &Client, path: String, q: Vec<(String, String)>) -> Op {
    let c = c.clone();
    op(move |_| {
        let (c, path, q) = (c.clone(), path.clone(), q.clone());
        async move {
            let q: Vec<(&str, &str)> = q.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            Ok(len(&c.get_q_value(&path, &q).await?))
        }
    })
}

fn paged(limit: &str, after: &Option<String>) -> Vec<(String, String)> {
    let mut q = vec![("limit".to_string(), limit.to_string())];
    if let Some(a) = after {
        q.push(("after".to_string(), a.clone()));
    }
    q
}

pub async fn measure(base: &str, store: &i3cm_server::i3cm_store::Store, st: &State, o: &Opts) -> Result<Value> {
    let size = Size::by_name(&st.size)?;
    let wanted = |k: &str| o.only.is_empty() || o.only.iter().any(|w| k.contains(w.as_str()));
    let mut read = serde_json::Map::new();
    let mut write = serde_json::Map::new();
    let mut pages = serde_json::Map::new();
    let reader = |n: &str| -> Result<(Client, Reader)> {
        let r = st.readers.get(n).with_context(|| format!("reader {n} missing in the state"))?.clone();
        Ok((Client::new(base, &r.token), r))
    };
    println!(
        "measuring {} on kernel {} (state built with {}), {} requests after {} with {} clients",
        st.size,
        env!("CARGO_PKG_VERSION"),
        st.kernel,
        o.requests,
        o.warmup,
        o.conc
    );
    for name in ["admin", "member3", "member200"] {
        let (c, r) = reader(name)?;
        let item = r.items.first().context("reader without items")?.0;
        let room = *r.rooms.get(1).context("reader without rooms")?;
        let ids: Vec<Uuid> = r.items.iter().map(|(i, _)| *i).take(200).collect();
        let a = st.aspect.clone();
        let cases: Vec<(&str, Op)> = vec![
            ("get_object", get_op(&c, format!("/objects/{item}"), vec![])),
            ("batch", {
                let (c, body) = (c.clone(), json!({"ids": ids}));
                op(move |_| {
                    let (c, body) = (c.clone(), body.clone());
                    async move { Ok(len(&c.post_value("/objects/batch", &body).await?)) }
                })
            }),
            ("list_p1", get_op(&c, "/types/bench:Item/objects".into(), paged("100", &r.list_after["list_p1"]))),
            ("list_p10", get_op(&c, "/types/bench:Item/objects".into(), paged("100", &r.list_after["list_p10"]))),
            ("list_p100", get_op(&c, "/types/bench:Item/objects".into(), paged("100", &r.list_after["list_p100"]))),
            (
                "list_where",
                get_op(
                    &c,
                    "/types/bench:Item/objects".into(),
                    vec![("where".into(), "status = 'open'".into()), ("limit".into(), "100".into())],
                ),
            ),
            (
                "aspect_p1",
                get_op(
                    &c,
                    format!("/aspects/{a}/children"),
                    [vec![("node".to_string(), String::new())], paged("100", &r.list_after["aspect_p1"])].concat(),
                ),
            ),
            (
                "aspect_p10",
                get_op(
                    &c,
                    format!("/aspects/{a}/children"),
                    [vec![("node".to_string(), String::new())], paged("100", &r.list_after["aspect_p10"])].concat(),
                ),
            ),
            ("room_objects", get_op(&c, format!("/rooms/{room}/objects"), vec![("limit".into(), "100".into())])),
            ("ends", get_op(&c, format!("/objects/{}/ends/items", r.home_case), vec![("limit".into(), "100".into())])),
        ];
        for (q, f) in cases {
            let key = format!("{}.{name}.{q}", st.size);
            if wanted(&key) {
                read.insert(key.clone(), run_case(&key, f, o, store).await?);
            }
        }
    }
    // parts: a reader of the whole only, in the medium tenant
    if size.name == "medium" || o.parts_everywhere {
        let (c, r) = reader("member200")?;
        let notes: Vec<Uuid> = r.notes.iter().copied().take(200).collect();
        if notes.len() < 200 {
            eprintln!("parts: only {} notes kept for member200", notes.len());
        }
        let parts: Vec<(&str, Op)> = vec![
            ("parts_list", get_op(&c, "/types/bench:Note/objects".into(), vec![("limit".into(), "100".into())])),
            ("parts_batch", {
                let (c, body) = (c.clone(), json!({"ids": notes}));
                op(move |_| {
                    let (c, body) = (c.clone(), body.clone());
                    async move { Ok(len(&c.post_value("/objects/batch", &body).await?)) }
                })
            }),
        ];
        for (q, f) in parts {
            let key = format!("{}.member200.{q}", st.size);
            if wanted(&key) {
                read.insert(key.clone(), run_case(&key, f, o, store).await?);
            }
        }
    }
    // the pages of the user interface: a fixed cap instead of a ratio (no such route in 0.11)
    if !legacy() {
        for name in ["member200", "admin"] {
            let (c, _) = reader(name)?;
            let key = format!("{}.{name}.ui_pages", st.size);
            if wanted(&key) {
                pages.insert(key.clone(), run_case(&key, get_op(&c, "/ui/pages".into(), vec![]), o, store).await?);
            }
        }
    }
    // writes: create in a room and link two items, as the administrator and as a member of 3
    // cases; `place` (no counterpart in 0.11) is reported without a gate
    for (shift, name) in ["admin", "member3"].into_iter().enumerate() {
        // the readers share the items of case 0; a shift per reader keeps member3 from
        // repeating the pairs admin has just written
        let shift = shift * 5;
        let (c, r) = reader(name)?;
        if r.items.len() < 2 || r.rooms.len() < 2 {
            bail!("{name}: too few items or rooms for the write cases");
        }
        let r = Arc::new(r);
        let home_room = r.rooms[0];
        let mut cases: Vec<(&str, Op)> = vec![
            ("create", {
                let c = c.clone();
                op(move |i| {
                    let c = c.clone();
                    async move {
                        let mut o = Order::new();
                        o.create(
                            "x",
                            Some(home_room),
                            json!({"bench:Item": {"title": format!("written {i}"), "status": "open", "n": i as i64}}),
                        );
                        order_once(&c, &o).await
                    }
                })
            }),
            ("link", {
                let (c, r) = (c.clone(), r.clone());
                op(move |i| {
                    let (c, r) = (c.clone(), r.clone());
                    async move {
                        let n = r.items.len();
                        let b = (i + 1 + shift + i / n) % n;
                        let b = if b == i % n { (b + 1) % n } else { b };
                        let (a, b) = (r.items[i % n].0, r.items[b].0);
                        let mut o = Order::new();
                        o.link("bench:Item.related", a, b);
                        order_once(&c, &o).await
                    }
                })
            }),
        ];
        if !legacy() {
            cases.push(("place", {
                let (c, r) = (c.clone(), r.clone());
                op(move |i| {
                    let (c, r) = (c.clone(), r.clone());
                    async move {
                        let n = r.items.len();
                        let (item, own) = r.items[i % n];
                        let rooms = r.rooms.len();
                        let target = r.rooms[(own + 1 + (shift + i / n) % (rooms - 1)) % rooms];
                        let mut o = Order::new();
                        // `Order::place` is not in the 0.11 client this file also builds against
                        o.ops.push(json!({"op": "place", "id": item, "room": target}));
                        order_once(&c, &o).await
                    }
                })
            }));
        }
        for (w, f) in cases {
            let key = format!("{}.{name}.{w}", st.size);
            if wanted(&key) {
                let mut v = run_case(&key, f, o, store).await?;
                // the time of an order: database statements, module hooks (the gauge module has
                // none), the rest (kernel, HTTP, waiting for a connection)
                let mean = v["mean_ms"].as_f64().unwrap_or(0.0);
                let db = v["db_ms_per_req"].as_f64().unwrap_or(0.0);
                v["split"] = json!({"db_ms": db, "hooks_ms": 0.0, "kernel_ms": (mean - db).max(0.0)});
                write.insert(key, v);
            }
        }
    }
    Ok(json!({"read": read, "write": write, "pages": pages}))
}

/// One order of a write case: counts as an error when it fails, with no retry.
async fn order_once(c: &Client, o: &Order) -> Result<usize> {
    c.order(o).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(1)
}

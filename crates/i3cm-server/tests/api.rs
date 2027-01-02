//! Integration tests: real PostgreSQL (embedded), real HTTP server, Rust client.
//! The acceptance criteria of milestone 0.2 are covered here.

use i3cm_client::{Client, ListQuery, Order};
use i3cm_core::Model;
use i3cm_core::catalog::Catalog;
use i3cm_server::{EmbeddedDb, serve};
use i3cm_store::Store;
use i3cm_store::tenant::TenantInit;
use serde_json::{Value, json};
use std::sync::OnceLock;
use uuid::Uuid;

static DB_URL: OnceLock<String> = OnceLock::new();
static PG_STOP: std::sync::Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>> = std::sync::Mutex::new(None);

unsafe extern "C" {
    fn atexit(cb: extern "C" fn()) -> i32;
}

/// Stop the embedded PostgreSQL when the test binary exits.
extern "C" fn stop_pg() {
    if let Some((pg_ctl, data)) = PG_STOP.lock().ok().and_then(|g| g.clone()) {
        let _ = std::process::Command::new(&pg_ctl).args(["stop", "-m", "immediate", "-D"]).arg(&data).output();
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// One embedded PostgreSQL for the whole test binary, started on a dedicated runtime.
fn db_url() -> String {
    DB_URL
        .get_or_init(|| {
            std::thread::spawn(|| {
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(async {
                    let db = EmbeddedDb::start(None).await.expect("embedded postgres");
                    let url = db.database("base_test").await.unwrap();
                    let st = db.pg.settings();
                    *PG_STOP.lock().unwrap() = Some((st.binary_dir().join("pg_ctl"), st.data_dir.clone()));
                    unsafe { atexit(stop_pg) };
                    Box::leak(Box::new(db));
                    url
                })
            })
            .join()
            .unwrap()
        })
        .clone()
}

/// The shipped catalog plus a test module with a sub room and minus/block profiles.
fn test_model() -> Model {
    Model::new(test_cat()).unwrap()
}

/// The catalog of [`test_model`].
fn test_cat() -> Catalog {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).expect("run typecat first: catalog.json missing");
    let mut c: Catalog = serde_json::from_str(&json).unwrap();
    // rights paths: team leaders read and write the leave requests of their team members
    let ty = |name: &str, attrs: serde_json::Value, requires: &[&str]| {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::from_value(json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null, "attributes": attrs,
            "requires": {"mode": "any", "types": requires}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}))
        .unwrap()
    };
    let at =
        |n: &str, kind: &str| json!({"name": n, "vt": {"kind": kind}, "required": false, "list": false, "indexed": false, "unique": false});
    c.types.push(ty("t:Team", json!([at("name", "string")]), &[]));
    c.types.push(ty("t:Staff", json!([]), &["base:Person"]));
    c.types.push(ty("t:LeaveRequest", json!([at("days", "int"), at("status", "string")]), &[]));
    // a subtype (rights on the supertype cover its supertype part) and an attachable type (filters on the host read it)
    let mut special: serde_json::Value =
        serde_json::to_value(ty("t:SpecialLeave", json!([at("reason", "string")]), &[]) as i3cm_core::catalog::TypeDef).unwrap();
    special["extends"] = json!("t:LeaveRequest");
    c.types.push(serde_json::from_value(special).unwrap());
    c.types.push(ty("t:LeaveNote", json!([at("mark", "string")]), &["t:LeaveRequest"]));
    // content on a supertype: a reader of the subtype only must not learn about it in queries
    let mut scan: serde_json::Value =
        serde_json::to_value(ty("t:Scan", json!([at("label", "string")]), &[]) as i3cm_core::catalog::TypeDef).unwrap();
    scan["content"] = json!({"mediaType": null});
    c.types.push(serde_json::from_value(scan).unwrap());
    let mut receipt: serde_json::Value =
        serde_json::to_value(ty("t:Receipt", json!([at("amount", "int")]), &[]) as i3cm_core::catalog::TypeDef).unwrap();
    receipt["extends"] = json!("t:Scan");
    c.types.push(serde_json::from_value(receipt).unwrap());
    c.types.push(ty("t:Stamp", json!([at("ink", "string")]), &["t:Scan"]));
    c.types.push(ty("t:Page", json!([at("n", "int")]), &[]));
    // a binder holds at most one sheet as its part
    c.types.push(ty("t:Binder", json!([at("label", "string")]), &[]));
    c.types.push(ty("t:Sheet", json!([at("n", "int")]), &[]));
    // a type that brings an assignment along: attaching it must not make an object one
    let mut granting: serde_json::Value =
        serde_json::to_value(ty("t:Granting", json!([at("note", "string")]), &[]) as i3cm_core::catalog::TypeDef).unwrap();
    granting["brings"] = json!(["base:Assignment"]);
    c.types.push(serde_json::from_value(granting).unwrap());
    // deleting a whole: a case (its original type), a tag and a to-do (open work, `@noFreeze`)
    // attached later, a facet on the case
    c.types.push(ty("t:Case", json!([at("title", "string")]), &[]));
    c.types.push(ty("t:Tag", json!([at("word", "string")]), &[]));
    let mut todo: serde_json::Value =
        serde_json::to_value(ty("t:Todo", json!([at("what", "string")]), &[]) as i3cm_core::catalog::TypeDef).unwrap();
    todo["noFreeze"] = json!(true);
    c.types.push(serde_json::from_value(todo).unwrap());
    c.types.push(ty("t:CaseMark", json!([at("mark", "string")]), &["t:Case"]));
    // a kit that brings a case along (implied)
    let mut kit: serde_json::Value =
        serde_json::to_value(ty("t:CaseKit", json!([at("kit", "string")]), &[]) as i3cm_core::catalog::TypeDef).unwrap();
    kit["brings"] = json!(["t:Case"]);
    c.types.push(serde_json::from_value(kit).unwrap());
    // a project with a room of its own and members; deadlines with a due date (today())
    c.types.push(ty("t:Project", json!([at("name", "string")]), &[]));
    c.types.push(ty("t:Deadline", json!([at("label", "string"), at("due", "date"), at("at", "datetime")]), &[]));
    let rf = |name: &str, h: &str, he: &str, t: &str, te: &str| {
        serde_json::from_value(json!({"name": name, "holder": {"type": h, "end": he, "min": 0, "max": 1}, "target": {"type": t, "end": te, "min": 0, "max": null},
            "partOf": false, "ordered": false, "rightsRelevant": true})).unwrap()
    };
    c.references.push(rf("t:Staff.team", "t:Staff", "team", "t:Team", "members"));
    c.references.push(rf("t:Team.leader", "t:Team", "leader", "base:Person", "leads"));
    c.references.push(rf("t:LeaveRequest.applicant", "t:LeaveRequest", "applicant", "base:Person", "leaveRequests"));
    // not used by any rights path: an ordinary reference, a datum of both ends (`@mutual`)
    c.references.push({
        let mut r: i3cm_core::catalog::RefDef = rf("t:Team.mascot", "t:Team", "mascot", "base:Person", "mascotOf");
        r.mutual = true;
        r
    });
    // pages are parts of a scan (deleted and moved with it)
    c.references.push(serde_json::from_value(json!({"name": "t:Page.scan", "holder": {"type": "t:Page", "end": "scan", "min": 0, "max": 1}, "target": {"type": "t:Scan", "end": "pages", "min": 0, "max": null},
        "partOf": true, "ordered": false, "rightsRelevant": false})).unwrap());
    c.references.push(serde_json::from_value(json!({"name": "t:Sheet.binder", "holder": {"type": "t:Sheet", "end": "binder", "min": 0, "max": 1}, "target": {"type": "t:Binder", "end": "sheets", "min": 0, "max": 1},
        "partOf": true, "ordered": false, "rightsRelevant": false})).unwrap());
    // a scan attached to another scan as its part (both with content: the part is guarded by an
    // office lock of the whole, but holds no lock of its own)
    c.references.push(serde_json::from_value(json!({"name": "t:Scan.attachedTo", "holder": {"type": "t:Scan", "end": "attachedTo", "min": 0, "max": 1}, "target": {"type": "t:Scan", "end": "attachments", "min": 0, "max": null},
        "partOf": true, "ordered": false, "rightsRelevant": false})).unwrap());
    // a scan filed into a team (part of it: linking moves the scan into the team's room)
    c.references.push(serde_json::from_value(json!({"name": "t:Scan.team", "holder": {"type": "t:Scan", "end": "filedIn", "min": 0, "max": 1}, "target": {"type": "t:Team", "end": "scans", "min": 0, "max": null},
        "partOf": true, "ordered": false, "rightsRelevant": false})).unwrap());
    c.references.push(serde_json::from_value(json!({"name": "t:Project.room", "holder": {"type": "t:Project", "end": "room", "min": 0, "max": 1}, "target": {"type": "base:Room", "end": "roomProject", "min": 0, "max": 1},
        "partOf": false, "ordered": false, "rightsRelevant": true})).unwrap());
    c.references.push(serde_json::from_value(json!({"name": "t:Project.members", "holder": {"type": "t:Project", "end": "projectMembers", "min": 0, "max": null}, "target": {"type": "base:Person", "end": "memberOfProjects", "min": 0, "max": null},
        "partOf": false, "ordered": false, "rightsRelevant": true})).unwrap());
    // a reference to any object, with a back end usable in `%me` terms
    c.references.push(rf("t:Watch.on", "base:Person", "watches", "*", "watchers"));
    c.modules.push(
        serde_json::from_value(json!({
            "name": "t", "requires": ["base"], "rooms": ["tsub", "park/drafts"], "park": {"types": ["t:LeaveRequest"]}, "i18n": {"de": "t-mail-nomd--label-attachments = Anhänge\nt-names--sample-Document-name = Dok { $title }\n    .fallback = Dok { $title } - { $label }\n",
                     "en": "t-LeaveNote-name = { $mark } { $days }\nt-names--sample-Document-name = { $title }\n    .fallback = { $title } - { $label }\n"},
            "filters": [{"name": "t:big", "type": "t:LeaveRequest", "where": "days > 5"},
                        {"name": "t:open", "type": "t:LeaveRequest", "where": "status in ('submitted', 'checked')"},
                        {"name": "t:team-a", "type": "t:LeaveRequest", "where": "applicant.team.name = 'a'"},
                        // the first two pending requests per applicant, longest first; one per room
                        {"name": "t:pending", "type": "t:LeaveRequest", "where": "status = 'submitted'"},
                        {"name": "t:window", "type": "t:LeaveRequest", "where": "@pending", "first": {"n": 2, "per": ["applicant"], "order": ["days desc"]}},
                        {"name": "t:top-of-window", "type": "t:LeaveRequest", "where": "@window", "first": {"n": 1, "per": ["applicant"], "order": ["days desc"]}},
                        {"name": "t:one-per-room", "type": "t:LeaveRequest", "where": "@pending", "first": {"n": 1, "per": ["_room"]}}],
            "aspects": [{"name": "t:names", "entry": {"type": "sample:Document", "groupBy": []},
                "nodes": {"sample:Document": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:mail-drop", "entry": {"type": "sample:Mail", "groupBy": []},
                "nodes": {"sample:Mail": {"attributes": [], "subNodes": [{"label": "attachments", "path": "attachments", "folder": true, "dropType": "sample:MailAttachment"}],
                    "files": [{"name": "mail.md", "path": "_texts.`mail.md`"}, {"name": "mail.eml", "path": "_content"}], "tabs": [], "functions": [], "filesFirst": false}}},
                {"name": "t:big-leaves", "entry": {"type": "t:LeaveRequest", "groupBy": [], "where": "@big and @t:open"},
                "nodes": {"t:LeaveRequest": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:leave-window", "entry": {"type": "t:LeaveRequest", "groupBy": [], "where": "@window"},
                "nodes": {"t:LeaveRequest": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:unmarked", "entry": {"type": "t:LeaveRequest", "groupBy": [], "where": "mark.empty()"},
                "nodes": {"t:LeaveRequest": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:not-ok", "entry": {"type": "t:LeaveRequest", "groupBy": [], "where": "not(mark = 'ok')"},
                "nodes": {"t:LeaveRequest": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:team-leaves", "entry": {"type": "t:LeaveRequest", "groupBy": [], "where": "applicant.team.name = 'a'"},
                "nodes": {"t:LeaveRequest": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:mail-nomd", "entry": {"type": "sample:Mail", "groupBy": [], "where": "_texts.`mail.md`.empty() and _content.mediaType in ('message/rfc822') and _content.size > 3"},
                "nodes": {"sample:Mail": {"attributes": [], "subNodes": [{"label": "attachments", "path": "attachments", "folder": true}],
                    "files": [{"name": "mail.md", "path": "_texts.`mail.md`", "fallback": ["_texts.`body.html`"]},
                              {"name": "mail.eml", "path": "_content", "fallback": ["_texts.`body.html`"]}], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:by-sender", "entry": {"type": "sample:Mail", "groupBy": ["sender", "receivedAt.toString().substring(0, 10)"], "where": "subject != 'Spam'",
                    "groupTabs": [[{"label": "all", "columns": [{"label": "subject", "path": "subject"}, {"label": "day", "path": "receivedAt.toString().substring(0, 10)"}]}],
                                  [{"label": "mails", "columns": [{"label": "subject", "path": "subject"}]}, {"label": "list", "columns": []}]]},
                "nodes": {"sample:Mail": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:by-recipient-day", "entry": {"type": "sample:Mail", "groupBy": ["recipients", "receivedAt.toString().substring(0, 10)"],
                    "groupTabs": [[{"label": "all", "columns": [{"label": "subject", "path": "subject"}]}], [{"label": "mails", "columns": []}]]},
                "nodes": {"sample:Mail": {"attributes": [], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}},
                {"name": "t:due-mine", "entry": {"type": "sample:Task", "groupBy": [], "where": "due <= now() and status != 'done' and assignees = %me"},
                "nodes": {"sample:Task": {"attributes": [{"label": "subject", "path": "subject"}], "subNodes": [], "files": [], "tabs": [], "functions": [], "filesFirst": true}}}],
            "profiles": [
                {"name": "t:block-person", "rights": [{"sign": "block", "art": ["read"], "types": ["base:Person"], "room": "root"}]},
                {"name": "t:read-leave", "rights": [{"sign": "+", "art": ["read"], "types": ["t:LeaveRequest"], "room": "root"}]},
                {"name": "t:delete-leave", "rights": [{"sign": "+", "art": ["read", "delete"], "types": ["t:LeaveRequest"], "room": "root"}]},
                {"name": "t:team-mover", "rights": [{"sign": "+", "art": ["read", "remove", "place"], "types": ["t:Team"], "room": "root"}]},
                {"name": "t:leave-mover", "rights": [{"sign": "+", "art": ["read", "remove", "place"], "types": ["t:LeaveRequest"], "room": "root"}]},
                {"name": "t:special-mover", "rights": [{"sign": "+", "art": ["read", "remove", "place"], "types": ["t:SpecialLeave"], "room": "root"}]},
                {"name": "t:read-special", "rights": [{"sign": "+", "art": ["read"], "types": ["t:SpecialLeave"], "room": "root"}]},
                {"name": "t:read-receipt", "rights": [{"sign": "+", "art": ["read"], "types": ["t:Receipt"], "room": "root"}]},
                {"name": "t:read-stamp", "rights": [{"sign": "+", "art": ["read"], "types": ["t:Stamp", "t:Scan"], "room": "root"}]},
                {"name": "t:read-stamp-scan-tsub", "rights": [{"sign": "+", "art": ["read"], "types": ["t:Stamp"], "room": "root"}, {"sign": "+", "art": ["read"], "types": ["t:Scan"], "room": "tsub"}]},
                {"name": "t:read-stamp-only", "rights": [{"sign": "+", "art": ["read"], "types": ["t:Stamp"], "room": "root"}]},
                {"name": "t:scan-editor", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["t:Scan"], "room": "root"}]},
                {"name": "t:scan-not-pages", "rights": [{"sign": "+", "art": ["read"], "types": ["t:Scan"], "room": "root"}, {"sign": "block", "art": ["read"], "types": ["t:Page"], "room": "root"}]},
                {"name": "t:attach-sub", "rights": [{"sign": "+", "art": ["create", "write", "read"], "types": ["sample:MailAttachment"], "room": "tsub"},
                    {"sign": "+", "art": ["read", "write"], "types": ["sample:MailAttachment"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["sample:Mail"], "room": "root"}]},
                {"name": "t:write-mail", "rights": [{"sign": "+", "art": ["read", "write"], "types": ["sample:Mail"], "room": "root"}]},
                {"name": "t:read-docs", "rights": [{"sign": "+", "art": ["read"], "types": ["sample:Document"], "room": "root"}]},
                {"name": "t:read-mail", "rights": [{"sign": "+", "art": ["read"], "types": ["sample:Mail", "sample:MailAttachment"], "room": "root"}]},
                {"name": "t:read-notes", "rights": [{"sign": "+", "art": ["read", "history"], "types": ["t:LeaveNote"], "room": "root"}]},
                {"name": "t:read-persons", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Person"], "room": "root"}]},
                {"name": "t:team-writer", "rights": [{"sign": "+", "art": ["create", "write"], "types": ["t:Team"], "room": "root"}]},
                {"name": "t:team-granter", "rights": [{"sign": "+", "art": ["write", "grant"], "types": ["t:Team"], "room": "root"}]},
                {"name": "t:member-writer", "rights": [{"sign": "+", "art": ["create", "write"], "types": ["base:GroupMembership"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["base:Group", "base:Person"], "room": "root"}]},
                {"name": "t:deadline-reader", "rights": [{"sign": "+", "art": ["read"], "types": ["t:Deadline"], "room": "root"}]},
                {"name": "t:person-creator", "rights": [{"sign": "+", "art": ["create", "read"], "types": ["base:Person"], "room": "root"}]},
                {"name": "t:person-writer", "rights": [{"sign": "+", "art": ["write"], "types": ["base:Person"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Team"], "room": "root"}]}
            ]
        }))
        .unwrap(),
    );
    // moving and linking rooms (`place` and `remove` on rooms), and a carrier that writes rooms
    // below `tsub` (and so may move them there)
    let t = c.modules.last_mut().unwrap();
    t.profiles.extend(serde_json::from_value::<Vec<i3cm_core::catalog::ProfileDef>>(json!([
                {"name": "t:project-editor", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["t:Project"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["base:Room"], "room": "root"}]},
                {"name": "t:project-room-editor", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["t:Project", "base:Room"], "room": "root"}]},
                {"name": "t:room-mover", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["t:Project"], "room": "root"},
                    {"sign": "+", "art": ["read", "remove", "place"], "types": ["base:Room"], "room": "root"}]},
                {"name": "t:room-handler", "rights": [{"sign": "+", "art": ["read"], "types": ["t:Project"], "room": "root"},
                    {"sign": "+", "art": ["read", "remove", "place"], "types": ["base:Room"], "room": "root"}]},
                {"name": "t:room-placer-tsub", "rights": [{"sign": "+", "art": ["read", "remove"], "types": ["base:Room"], "room": "root"},
                    {"sign": "+", "art": ["place"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:room-remover-tsub", "rights": [{"sign": "+", "art": ["read", "place"], "types": ["base:Room"], "room": "root"},
                    {"sign": "+", "art": ["remove"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:room-creator-tsub", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Room"], "room": "root"},
                    {"sign": "+", "art": ["create"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:room-keeper", "rights": [{"sign": "+", "art": ["read", "write", "create", "place", "remove"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:room-place-only", "rights": [{"sign": "+", "art": ["read"], "types": ["base:Room"], "room": "root"},
                    {"sign": "+", "art": ["place"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:room-remover-only", "rights": [{"sign": "+", "art": ["read", "remove"], "types": ["base:Room"], "room": "root"}]},
                {"name": "t:room-remove-blocked-tsub", "rights": [{"sign": "+", "art": ["read", "create", "remove", "place"], "types": ["base:Room"], "room": "root"},
                    {"sign": "block", "art": ["remove"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:room-place-blocked-tsub", "rights": [{"sign": "+", "art": ["read", "create", "remove", "place"], "types": ["base:Room"], "room": "root"},
                    {"sign": "block", "art": ["place"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:page-place-blocked-tsub", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["t:Page", "t:Scan"], "room": "root"},
                    {"sign": "block", "art": ["place"], "types": ["t:Page"], "room": "tsub"}]},
                {"name": "t:project-deleter", "rights": [{"sign": "+", "art": ["read", "delete"], "types": ["t:Project"], "room": "root"}]},
                // granting: a person who assigns in `tsub`, a carrier that does, everything but grant
                {"name": "t:tsub-granter", "rights": [{"sign": "+", "art": ["grant"], "types": ["base:Assignment"], "room": "tsub"},
                    {"sign": "+", "art": ["read", "remove", "place"], "types": ["t:LeaveRequest"], "room": "tsub"},
                    {"sign": "+", "art": ["read", "delete", "create"], "types": ["base:Room"], "room": "tsub"}]},
                {"name": "t:carrier-granter", "rights": [{"sign": "+", "art": ["grant"], "types": ["base:Assignment"], "room": "tsub"},
                    {"sign": "+", "art": ["read", "remove", "place"], "types": ["t:LeaveRequest"], "room": "tsub"}]},
                {"name": "t:member-granter", "rights": [{"sign": "+", "art": ["grant"], "types": ["base:Group", "base:GroupMembership"], "room": "tsub"},
                    {"sign": "+", "art": ["read"], "types": ["base:Group"], "room": "tsub"}]},
                {"name": "t:all-but-grant", "rights": [{"sign": "+", "art": ["read", "write", "create", "delete"], "types": ["*"], "room": "root"}]},
                // no fixed room: acts only where it is assigned
                {"name": "t:roomless-reader", "rights": [{"sign": "+", "art": ["read"], "types": ["t:LeaveRequest"]}]},
                // makes scans and pages where it is assigned (create with sameRoomsAs, sameWholeAs)
                {"name": "t:page-maker", "rights": [{"sign": "+", "art": ["read", "write", "create"], "types": ["t:Page", "t:Scan"]}]},
                // the module's own work in its park room, and a block at the root
                {"name": "t:park-keeper", "rights": [{"sign": "+", "art": ["read", "write", "create", "delete", "place", "remove"], "types": ["t:LeaveRequest", "base:Room", "base:Group", "base:GroupMembership"], "room": "park"},
                    {"sign": "+", "art": ["grant"], "types": ["base:Group", "base:GroupMembership"], "room": "park"}]},
                {"name": "t:block-leave-root", "rights": [{"sign": "block", "art": ["read"], "types": ["t:LeaveRequest"], "room": "root"}]},
                // deleting and freezing a whole through one of its types
                {"name": "t:case-ender", "rights": [{"sign": "+", "art": ["read", "write", "delete", "freeze"], "types": ["t:Case"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Tag", "t:Todo", "t:CaseMark"], "room": "root"}]},
                {"name": "t:tag-ender", "rights": [{"sign": "+", "art": ["read", "delete", "freeze"], "types": ["t:Tag", "t:Todo"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Case"], "room": "root"}]},
                {"name": "t:mark-ender", "rights": [{"sign": "+", "art": ["read", "delete", "freeze"], "types": ["t:CaseMark"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Case"], "room": "root"}]},
                {"name": "t:case-ender-blind", "rights": [{"sign": "+", "art": ["delete"], "types": ["t:Case"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Tag"], "room": "root"}]},
                // deletes scans, may not read their pages
                {"name": "t:scan-ender", "rights": [{"sign": "+", "art": ["read", "delete"], "types": ["t:Scan"], "room": "root"},
                    {"sign": "block", "art": ["read"], "types": ["t:Page"], "room": "root"}]},
                // creates, deletes and freezes cases (not `*`)
                {"name": "t:case-maker", "rights": [{"sign": "+", "art": ["create", "read", "write", "delete", "freeze"], "types": ["t:Case"], "room": "root"}]},
                // creates cases with tags, reads only the tags
                {"name": "t:case-maker-blind", "rights": [{"sign": "+", "art": ["create"], "types": ["t:Case", "t:Tag"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Tag"], "room": "root"}]},
                // places, removes and moves cases (creates them), reads tags and rooms; tags only;
                // cases without reading them (reads only tags and rooms)
                {"name": "t:case-mover", "rights": [{"sign": "+", "art": ["create", "read", "place", "remove"], "types": ["t:Case"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Tag", "base:Room"], "room": "root"}]},
                {"name": "t:tag-mover", "rights": [{"sign": "+", "art": ["read", "place", "remove"], "types": ["t:Tag"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Case", "base:Room"], "room": "root"}]},
                {"name": "t:case-mover-blind", "rights": [{"sign": "+", "art": ["place", "remove"], "types": ["t:Case"], "room": "root"},
                    {"sign": "+", "art": ["read"], "types": ["t:Tag", "base:Room"], "room": "root"}]},
                // deletes pages where it is assigned (a page may lie there only through its scan)
                {"name": "t:page-ender", "rights": [{"sign": "+", "art": ["read", "delete"], "types": ["t:Page"]}]},
    ])).unwrap());
    t.carriers.push(serde_json::from_value(json!({"name": "t:granter", "profiles": ["t:carrier-granter"]})).unwrap());
    t.carriers.push(serde_json::from_value(json!({"name": "t:parker", "profiles": ["t:park-keeper"]})).unwrap());
    t.carriers.push(serde_json::from_value(json!({"name": "t:keeper", "profiles": ["t:room-keeper"]})).unwrap());
    // a carrier with no profile of its own (gets rights through a group)
    t.carriers.push(serde_json::from_value(json!({"name": "t:helper", "profiles": []})).unwrap());
    // pages of every level; titles of the module and of one page in two languages
    t.pages = serde_json::from_value(json!([
        {"name": "main", "level": "work", "title": "Leaves", "icon": "leave.svg"},
        {"name": "prefs", "level": "self", "title": "Prefs", "titleKey": "t-page-prefs", "icon": "unchecked.svg"},
        {"name": "people", "level": "useradmin", "title": "People", "requires": {"profiles": ["t:read-leave"]}},
        {"name": "setup", "level": "moduleadmin", "title": "Setup", "requires": {"may": {"art": "write", "type": "t:Team", "room": "tsub"}}},
        {"name": "tenant", "level": "tenantadmin", "title": "Tenant"},
        {"name": "health", "level": "operator", "title": "Health"}
    ]))
    .unwrap();
    // the icon of the work page (a page naming a file the module does not carry lists none)
    t.icons.insert(
        "leave.svg".into(),
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor"><path d="M1 1h2"/></svg>"#.into(),
    );
    t.i18n.get_mut("en").unwrap().push_str("t-page-prefs = Preferences\nt-module-title = Test module\n");
    t.i18n.get_mut("de").unwrap().push_str("t-page-prefs = Einstellungen\n");
    // a carrier of another module
    if let Some(f) = c.modules.iter_mut().find(|m| m.name == "fibu") {
        f.carriers.push(serde_json::from_value(json!({"name": "fibu:other", "profiles": []})).unwrap());
    }
    // all modules active from the start, as before activation existed (0.6)
    for m in &mut c.modules {
        m.mandatory = i3cm_core::catalog::Mandatory::Yes;
    }
    c
}

struct Env {
    store: Store,
    admin: Client,
    init: TenantInit,
    rooms: std::collections::BTreeMap<String, Uuid>,
}

async fn env() -> Env {
    env_with(Store::connect(&db_url(), test_model(), 16).await.unwrap().with_files(&data_dir()).unwrap()).await
}

/// A fresh data directory for one test.
fn data_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("test-data-{}", Uuid::new_v4()))
}

async fn env_with(store: Store) -> Env {
    let init = store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let (addr, _task) = serve(store.clone(), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let admin = Client::new(&format!("http://{addr}"), &init.token);
    let rooms = admin.rooms().await.unwrap();
    Env { store, admin, init, rooms }
}

impl Env {
    /// Person with login, optionally member of groups; returns (id, client for that person).
    async fn person(&self, login: &str, groups: &[Uuid]) -> (Uuid, Client) {
        let mut o = Order::new();
        o.create("p", None, json!({"base:Person": {"firstName": "Lea", "lastName": login}, "base:PersonAccount": {"login": login}}));
        for (i, g) in groups.iter().enumerate() {
            let m = format!("m{i}");
            o.create(&m, None, json!({"base:GroupMembership": {}}));
            o.link("base:GroupMembership.group", m.as_str(), *g).link("base:GroupMembership.member", m.as_str(), "p");
        }
        let id = self.admin.order(&o).await.unwrap().created["p"];
        let token = self.admin.create_token(id).await.unwrap();
        (id, self.admin.with_token(&token))
    }

    async fn group(&self, name: &str, parent: Option<Uuid>) -> Uuid {
        let mut o = Order::new();
        o.create("g", None, json!({"base:Group": {"name": name}}));
        if let Some(p) = parent {
            o.create("m", None, json!({"base:GroupMembership": {}}));
            o.link("base:GroupMembership.group", "m", p).link("base:GroupMembership.member", "m", "g");
        }
        self.admin.order(&o).await.unwrap().created["g"]
    }

    async fn add_member(&self, group: Uuid, member: Uuid) {
        let mut o = Order::new();
        o.create("m", None, json!({"base:GroupMembership": {}}));
        o.link("base:GroupMembership.group", "m", group).link("base:GroupMembership.member", "m", member);
        self.admin.order(&o).await.unwrap();
    }

    fn journal(&self, o: &mut Order, n: usize, date: &str, accounts: (Uuid, Uuid)) {
        let room = Some(self.rooms["fibu"]);
        let e = format!("e{n}");
        o.create(&e, room, json!({"fibu:JournalEntry": {"documentDate": date, "postingDate": date, "documentNumber": format!("D-{n}"), "fiscalYear": 2026}}));
        for (side, acc) in [("debit", accounts.0), ("credit", accounts.1)] {
            let l = format!("{e}-{side}");
            o.create(&l, room, json!({"fibu:JournalLine": {"side": side, "amount": {"amount": "10.00", "currency": "EUR"}}}));
            o.link("fibu:JournalLine.entry", l.as_str(), e.as_str()).link("fibu:JournalLine.account", l.as_str(), acc);
        }
    }

    async fn accounts(&self) -> (Uuid, Uuid) {
        let room = Some(self.rooms["fibu"]);
        let mut o = Order::new();
        o.create("a", room, json!({"fibu:LedgerAccount": {"number": "1200", "name": "Bank", "kind": "asset"}}));
        o.create("b", room, json!({"fibu:LedgerAccount": {"number": "8400", "name": "Revenue", "kind": "revenue"}}));
        let r = self.admin.order(&o).await.unwrap();
        (r.created["a"], r.created["b"])
    }
}

#[test]
fn catalog_checker_rejects_cycles() {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).unwrap();
    assert!(Model::from_json(&json).is_ok());
    let mut c: serde_json::Value = serde_json::from_str(&json).unwrap();
    for t in c["types"].as_array_mut().unwrap() {
        if t["name"] == "base:Person" {
            t["brings"] = json!(["base:Company"]);
        }
        if t["name"] == "base:Company" {
            t["brings"] = json!(["base:Person"]);
        }
    }
    let e = Model::from_json(&c.to_string()).unwrap_err();
    assert_eq!(e.error_id, "type.implication_cycle");
}

#[test]
fn catalog_checker_rejects_inherited_rights_without_a_whole() {
    let json = std::fs::read_to_string(i3cm_server::test_catalog()).unwrap();
    let base: serde_json::Value = serde_json::from_str(&json).unwrap();
    let r = base["references"]
        .as_array()
        .unwrap()
        .iter()
        .position(|r| r["partOf"] == json!(true) && r["target"]["type"] != json!("*"))
        .expect("a part-of reference");
    let mut c = base.clone();
    c["references"][r]["inheritRights"] = json!(true);
    assert!(Model::from_json(&c.to_string()).is_ok(), "on a part-of reference it is fine");
    c["references"][r]["partOf"] = json!(false);
    assert_eq!(Model::from_json(&c.to_string()).unwrap_err().error_id, "reference.inherits_without_part");
    let mut c = base.clone();
    c["references"][r]["inheritRights"] = json!(true);
    c["references"][r]["target"]["type"] = json!("*");
    assert_eq!(Model::from_json(&c.to_string()).unwrap_err().error_id, "reference.inherits_any");
}

#[tokio::test]
async fn person_with_account_is_me() {
    let env = env().await;
    let (id, lea) = env.person("lea", &[]).await;
    let me = lea.me().await.unwrap();
    assert_eq!(me.id, id);
    assert!(me.has_type("base:PersonAccount"));
    assert_eq!(me.display_name("base:PersonAccount"), Some("Login lea"));
    assert!(me.display_name("base:Person").is_none(), "person data needs a right");
    // without a profile Lea sees nothing else
    assert_eq!(lea.get_object(env.init.admin_account, None).await.unwrap_err().status(), Some(404));
}

#[tokio::test]
async fn groups_in_groups_resolve() {
    let env = env().await;
    let a = env.group("A", None).await;
    let b = env.group("B", Some(a)).await;
    let (lea_id, lea) = env.person("lea", &[b]).await;
    let mine: Vec<Uuid> = lea.my_groups().await.unwrap().iter().map(|s| s.id).collect();
    assert!(mine.contains(&a) && mine.contains(&b), "{mine:?}");
    let direct: Vec<Uuid> = env.admin.members(a, false).await.unwrap().iter().map(|s| s.id).collect();
    assert_eq!(direct, vec![b]);
    let all: Vec<Uuid> = env.admin.members(a, true).await.unwrap().iter().map(|s| s.id).collect();
    assert!(all.contains(&lea_id) && all.contains(&b));
}

#[tokio::test]
async fn versions_only_for_changed_parts() {
    let env = env().await;
    let (id, _) = env.person("vera", &[]).await;
    let before = env.admin.versions(id).await.unwrap();
    let v1 = before.last().unwrap().version;
    let mut o = Order::new();
    o.update(id, json!({"base:Person": {"lastName": "vera-neu"}}));
    env.admin.order(&o).await.unwrap();
    let after = env.admin.versions(id).await.unwrap();
    assert_eq!(after.len(), before.len() + 1);
    let old = env.admin.get_object(id, Some(v1)).await.unwrap();
    assert_eq!(old.attr("lastName"), Some(&json!("vera")));
    let cur = env.admin.get_object(id, None).await.unwrap();
    assert_eq!(cur.attr("lastName"), Some(&json!("vera-neu")));
    let c = env.store.client().await.unwrap();
    let n = |t: &'static str| {
        let c = &c;
        async move { c.query_one(&format!("SELECT count(*) FROM {t} WHERE object_id=$1"), &[&id]).await.unwrap().get::<_, i64>(0) }
    };
    assert_eq!(n("t_base_person").await, 2, "person part versioned");
    assert_eq!(n("t_base_account").await, 1, "account part untouched");
}

/// Every order that raised `_version` is in the history, also a link; a change the reader may
/// not see in detail is listed as `hidden`, without account.
#[tokio::test]
async fn versions_list_every_change_and_hide_unreadable_ones() {
    let env = env().await;
    let (id, vera) = env.person("vera", &[]).await;
    // a reference that is a datum of the person too (`@mutual`), from a team vera cannot read
    let mut o = Order::new();
    o.create("team", None, json!({"t:Team": {"name": "v"}}));
    let team = env.admin.order(&o).await.unwrap().created["team"];
    let mut o = Order::new();
    o.link("t:Team.mascot", team, id);
    env.admin.order(&o).await.unwrap();
    let cur = env.admin.get_object(id, None).await.unwrap().version;
    let all = env.admin.versions(id).await.unwrap();
    let last = all.last().unwrap();
    assert_eq!(last.version, cur, "the list ends at the object's _version");
    assert!(last.kinds.iter().any(|k| k == "reference"), "the link is named: {:?}", last.kinds);
    assert_eq!(last.account, Some(env.init.admin_account));
    // vera reads herself but not the membership that points at her
    let own = vera.versions(id).await.unwrap();
    let last = own.last().unwrap();
    assert_eq!(last.version, cur, "the reader's list ends at _version too");
    assert_eq!(last.kinds, vec!["hidden".to_string()]);
    assert_eq!(last.account, None, "no account for a hidden change");
    assert_eq!(own.len(), all.len(), "the same versions, only less detail");
    // vera reads her account, not her person data (that needs a right): who created the object
    // is not hers to see
    assert!(!own[0].kinds.iter().any(|k| k == "created"), "{:?}", own[0]);
    assert_eq!(own[0].account, None, "{:?}", own[0]);
    // pages: oldest first after a version, or newest first; `next` until the end
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let (p1, next) = env.store.versions_page(&ctx, id, None, 1, false).await.unwrap();
    assert_eq!((p1.len(), p1[0]["version"].as_i64()), (1, Some(all[0].version)));
    assert_eq!(next, Some(all[0].version));
    let (rest, end) = env.store.versions_page(&ctx, id, next, 1000, false).await.unwrap();
    assert_eq!((rest.len() + 1, end), (all.len(), None));
    let (newest, _) = env.store.versions_page(&ctx, id, None, 1, true).await.unwrap();
    assert_eq!(newest[0]["version"].as_i64(), Some(cur));
}

/// A caller who reads only a part of an object sees no account on its first version: who created
/// it is a detail of the whole object, also when the creation shows through a readable part.
#[tokio::test]
async fn versions_hide_the_creator_from_a_partial_reader() {
    let env = env().await;
    // a leave request with a note: pia reads the note part, not the request
    let mut o = Order::new();
    o.create("r", None, json!({"t:LeaveRequest": {"days": 2}, "t:LeaveNote": {"mark": "x"}}));
    let id = env.admin.order(&o).await.unwrap().created["r"];
    let (pia, pc) = env.person("pia", &[]).await;
    env.admin.assign("t:read-notes", pia).await.unwrap();
    let all = env.admin.versions(id).await.unwrap();
    assert_eq!(all[0].account, Some(env.init.admin_account));
    let part = pc.versions(id).await.unwrap();
    assert_eq!(part[0].version, all[0].version);
    assert!(part[0].kinds.iter().any(|k| k == "attributes"), "the note part shows: {:?}", part[0]);
    assert!(!part[0].kinds.iter().any(|k| k == "created"), "{:?}", part[0]);
    assert_eq!(part[0].account, None, "no account for a partial reader");
}

#[tokio::test]
async fn integrity_rejects_and_dry_run_reports() {
    let env = env().await;
    let g = env.group("G", None).await;
    let (lea_id, _) = env.person("lea", &[g]).await;
    // detaching the account while the membership needs a carrier
    let mut o = Order::new().dry_run();
    o.detach(lea_id, "base:PersonAccount");
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("integrity.violated"));
    assert!(e.to_string().contains("reference.type_lost"), "{e}");
    // journal entry without lines
    let mut o = Order::new();
    o.create("e", Some(env.rooms["fibu"]), json!({"fibu:JournalEntry": {"documentDate": "2026-01-01", "postingDate": "2026-01-01", "documentNumber": "X", "fiscalYear": 2026}}));
    let e = env.admin.order(&o).await.unwrap_err();
    assert!(e.to_string().contains("cardinality.violated"), "{e}");
    // a successful dry run leaves nothing behind
    let mut o = Order::new().dry_run();
    o.create("p", None, json!({"base:Person": {"lastName": "ghost"}}));
    let r = env.admin.order(&o).await.unwrap();
    assert!(r.dry_run);
    assert_eq!(env.admin.get_object(r.created["p"], None).await.unwrap_err().status(), Some(404));
    // values are type checked
    let mut o = Order::new();
    o.create("p", None, json!({"base:Person": {"lastName": "x", "birthDate": "31.12.2000"}}));
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("value.invalid"));
}

#[tokio::test]
async fn parts_follow_the_whole() {
    let env = env().await;
    let acc = env.accounts().await;
    let mut o = Order::new();
    env.journal(&mut o, 1, "2026-02-03", acc);
    let r = env.admin.order(&o).await.unwrap();
    let (e, line) = (r.created["e1"], r.created["e1-debit"]);
    let lines = env.admin.ends(e, "lines", 10, 0).await.unwrap();
    assert_eq!(lines.len(), 2);
    let acc_of_line = env.admin.ends(line, "account", 10, 0).await.unwrap();
    assert_eq!(acc_of_line[0].id, acc.0);
    let mut o = Order::new();
    o.move_to(e, env.rooms["root"]);
    env.admin.order(&o).await.unwrap();
    // the part lies where its whole lies now (it keeps the placement it was created with)
    assert!(env.admin.get_object(line, None).await.unwrap().rooms.contains(&env.rooms["root"]));
    let mut o = Order::new();
    o.delete(e);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(line, None).await.unwrap_err().status(), Some(404));
    assert!(env.admin.ends(acc.0, "lines", 10, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn mail_with_attachments_content_and_texts() {
    let env = env().await;
    let mut o = Order::new();
    o.create(
        "m",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00+01:00", "sender": "anna@example.org", "subject": "Angebot"}}),
    );
    for i in 0..2 {
        let a = format!("a{i}");
        o.create(&a, None, json!({"sample:MailAttachment": {"filename": format!("file{i}.pdf")}}));
        o.link("sample:MailAttachment.mail", a.as_str(), "m");
    }
    let r = env.admin.order(&o).await.unwrap();
    let m = r.created["m"];
    env.admin.put_content(m, b"From: anna@example.org\r\n\r\nHallo".to_vec(), "message/rfc822", Some("mail.eml")).await.unwrap();
    assert_eq!(env.admin.ends(m, "attachments", 10, 0).await.unwrap().len(), 2);
    assert!(env.admin.get_content(m).await.unwrap().ends_with(b"Hallo"));
    env.admin.put_text(m, "sample:mail.md", "Hallo").await.unwrap();
    assert_eq!(env.admin.get_text(m, "sample:mail.md").await.unwrap(), "Hallo");
    let view = env.admin.get_object(m, None).await.unwrap();
    assert_eq!(view.texts, vec!["sample:mail.md".to_string()]);
    assert_eq!(view.display_name("sample:Mail"), Some("anna@example.org - Angebot"));
    let en = env.admin.clone().with_lang("en").get_object(m, None).await.unwrap();
    let de = env.admin.clone().with_lang("de-DE").get_object(m, None).await.unwrap();
    assert!(en.types[0].display_description.starts_with("Mail received"));
    assert!(de.types[0].display_description.starts_with("Mail vom"));
    assert!(env.admin.put_text(m, "sample:body.html", "<p>x</p>").await.unwrap() > 0);
    assert_eq!(env.admin.put_text(m, "base:nope", "x").await.unwrap_err().error_id(), Some("text.unknown_type"));
}

#[tokio::test]
async fn date_navigation() {
    let env = env().await;
    let acc = env.accounts().await;
    let mut o = Order::new();
    for (i, d) in ["2025-12-30", "2026-01-05", "2026-01-20", "2026-02-01"].iter().enumerate() {
        env.journal(&mut o, i, d, acc);
    }
    env.admin.order(&o).await.unwrap();
    let years = env.admin.group_counts("fibu:JournalEntry", "postingDate", "year", None, None).await.unwrap();
    assert_eq!(years.iter().map(|g| (g.key.as_str(), g.count)).collect::<Vec<_>>(), vec![("2025", 1), ("2026", 3)]);
    let months = env.admin.group_counts("fibu:JournalEntry", "postingDate", "month", Some("2026-01-01"), Some("2026-12-31")).await.unwrap();
    assert_eq!(months.iter().map(|g| (g.key.as_str(), g.count)).collect::<Vec<_>>(), vec![("2026-01", 2), ("2026-02", 1)]);
    let q = ListQuery {
        attr: Some("postingDate".into()),
        from: Some("2026-01-01".into()),
        to: Some("2026-01-31".into()),
        ..Default::default()
    };
    let jan = env.admin.list("fibu:JournalEntry", &q).await.unwrap();
    assert_eq!(jan.iter().map(|s| s.value.clone().unwrap()).collect::<Vec<_>>(), vec![json!("2026-01-05"), json!("2026-01-20")]);
    assert!(jan[0].display_name.contains("D-1"));
}

#[tokio::test]
async fn accountant_role_and_created_by() {
    let env = env().await;
    let acc = env.accounts().await;
    let g = env.group("accountants", None).await;
    env.admin.assign("fibu:accountant", g).await.unwrap();
    let (kai_id, kai) = env.person("kai", &[g]).await;
    let mut o = Order::new();
    env.journal(&mut o, 7, "2026-03-01", acc);
    let r = kai.order(&o).await.unwrap();
    let e = kai.get_object(r.created["e7"], None).await.unwrap();
    assert_eq!(e.created_by, Some(kai_id));
    // accountants cannot create ledger accounts
    let mut o = Order::new();
    o.create("a", Some(env.rooms["fibu"]), json!({"fibu:LedgerAccount": {"number": "9", "name": "x", "kind": "asset"}}));
    assert_eq!(kai.order(&o).await.unwrap_err().status(), Some(404));
    // nor journal entries outside the module room
    let mut o = Order::new();
    o.create("e", None, json!({"fibu:JournalEntry": {"documentDate": "2026-01-01", "postingDate": "2026-01-01", "documentNumber": "X", "fiscalYear": 2026}}));
    assert_eq!(kai.order(&o).await.unwrap_err().status(), Some(404));
}

#[tokio::test]
async fn tenants_are_isolated() {
    let env1 = env().await;
    let env2 = env().await;
    let mut o = Order::new();
    o.create("p", None, json!({"base:Person": {"lastName": "Secret"}}));
    let p = env1.admin.order(&o).await.unwrap().created["p"];
    assert_eq!(env2.admin.get_object(p, None).await.unwrap_err().status(), Some(404));
    let q = ListQuery { attr: Some("lastName".into()), eq: Some("Secret".into()), ..Default::default() };
    assert!(env2.admin.list("base:Person", &q).await.unwrap().is_empty());
    assert_eq!(env1.admin.list("base:Person", &q).await.unwrap().len(), 1);
    // unique values are per tenant
    let mut o = Order::new();
    o.create("g", None, json!({"base:Group": {"name": "admins"}}));
    assert_eq!(env1.admin.order(&o).await.unwrap_err().error_id(), Some("value.not_unique"));
}

/// `POST /v1/qr`: any signed-in caller gets SVG for a text or a transfer (GiroCode); bad input
/// answers 400 with the field's error id; no token, no code; nothing is written.
#[tokio::test]
async fn qr_codes_as_svg() {
    let env = env().await;
    let (_, lea) = env.person("qrlea", &[]).await;
    let url = format!("{}/v1/qr", env.admin.base_url());
    let token = lea.token().to_string();
    let post = |body: Value, token: Option<String>| {
        let url = url.clone();
        async move {
            let mut r = reqwest::Client::new().post(url).json(&body);
            if let Some(t) = token {
                r = r.bearer_auth(t);
            }
            let r = r.send().await.unwrap();
            let status = r.status().as_u16();
            let headers = r.headers().clone();
            (status, headers, r.text().await.unwrap())
        }
    };
    let before = env.admin.list("base:Person", &ListQuery::default()).await.unwrap().len();
    let giro = json!({"girocode": {"bic": "BHBLDEHHXXX", "name": "Franz Mustermänn", "iban": "DE71 1102 2033 0123 4567 89", "amount": "12.30", "purpose": "GDDS", "reference": "RF18539007547034"}});
    let (code, h, body) = post(giro.clone(), Some(token.clone())).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(h["content-type"], "image/svg+xml; charset=utf-8");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["content-security-policy"], "sandbox");
    assert!(body.contains("<svg") && body.ends_with("</svg>"), "{body}");
    assert_eq!(body, i3cm_core::qr::render(&serde_json::from_value(giro.clone()).unwrap()).unwrap().svg, "the kernel's encoder");
    let (code, _, again) = post(giro.clone(), Some(token.clone())).await;
    assert_eq!((code, again), (200, body), "the same request, the same code");
    let (code, _, text) = post(json!({"text": "https://example.org/invoice/4711", "ecLevel": "Q"}), Some(token.clone())).await;
    assert_eq!(code, 200, "{text}");
    for (req, id) in [
        (json!({"girocode": {"name": "Franz", "iban": "DE71110220330123456788"}}), "qr.bad_iban"),
        (json!({"girocode": {"name": "Franz", "iban": "DE71110220330123456789", "amount": "0.001"}}), "qr.bad_amount"),
        (json!({"girocode": {"name": "Franz", "iban": "DE71110220330123456789", "reference": "RF19539007547034"}}), "qr.bad_reference"),
        (json!({"girocode": {"name": "", "iban": "DE71110220330123456789"}}), "qr.bad_name"),
        (json!({"text": "a", "girocode": {"name": "Franz", "iban": "DE71110220330123456789"}}), "qr.bad_request"),
        (json!({"text": "x".repeat(i3cm_core::qr::MAX_QR_TEXT_BYTES + 1)}), "qr.too_large"),
        (json!({"text": "x".repeat(1300), "ecLevel": "H"}), "qr.too_large"),
        (json!({"girocode": {"name": "Franz\u{202E}", "iban": "DE71110220330123456789"}}), "qr.bad_name"),
    ] {
        let (code, _, body) = post(req.clone(), Some(token.clone())).await;
        assert_eq!(code, 400, "{req}: {body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["error_id"], id, "{req}: {v}");
        assert!(v["hint"].as_str().is_some_and(|h| !h.is_empty()), "{v}");
    }
    let (code, _, body) = post(giro, None).await;
    assert_eq!(code, 401, "{body}");
    // a body over the request limit is refused before it is read
    let huge = json!({"text": "x".repeat(i3cm_core::qr::MAX_QR_REQUEST_BYTES)});
    let (code, _, body) = post(huge, Some(token.clone())).await;
    assert_eq!(code, 413, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error_id"], "request.too_large", "{body}");
    assert_eq!(env.admin.list("base:Person", &ListQuery::default()).await.unwrap().len(), before, "nothing written");
}

/// `GET /v1/ui/pages` as one caller in one language: status, ETag and the list.
async fn ui_pages(env: &Env, token: &str, lang: &str, etag: Option<&str>) -> (u16, String, Value) {
    let mut r =
        reqwest::Client::new().get(format!("{}/v1/ui/pages", env.admin.base_url())).bearer_auth(token).header("accept-language", lang);
    if let Some(t) = etag {
        r = r.header("if-none-match", t);
    }
    let r = r.send().await.unwrap();
    let status = r.status().as_u16();
    let tag = r.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    if status == 200 {
        assert_eq!(r.headers()["cache-control"], "private, no-cache");
    }
    let v = if status == 200 { r.json().await.unwrap() } else { Value::Null };
    (status, tag, v)
}

fn page_names(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|p| format!("{}/{}", p["module"].as_str().unwrap_or("_"), p["name"].as_str().unwrap())).collect()
}

#[tokio::test]
async fn ui_pages_follow_level_requires_and_language() {
    let env = env().await;
    // the tenant administrator (a guardian): the frame's pages and every module page, also one
    // asking for a profile it does not hold
    let (st, tag, v) = ui_pages(&env, &env.init.token, "en", None).await;
    assert_eq!(st, 200);
    assert_eq!(
        page_names(&v),
        ["t/main", "_/devices", "_/save-conflicts", "t/prefs", "t/people", "t/setup", "_/modules", "_/drones", "t/tenant"],
        "{v}"
    );
    assert!(!v.to_string().contains("health"), "never an operator page: {v}");
    let prefs = v.as_array().unwrap().iter().find(|p| p["name"] == "prefs").unwrap();
    assert_eq!(
        prefs,
        &json!({"module": "t", "moduleTitle": "Test module", "name": "prefs", "level": "self", "title": "Preferences", "titleKey": "t-page-prefs"})
    );
    let devices = v.as_array().unwrap().iter().find(|p| p["name"] == "devices").unwrap();
    assert_eq!(devices, &json!({"frame": true, "name": "devices", "level": "self", "title": "Devices"}));
    // the icon of a page: the address it is served at
    let main = v.as_array().unwrap().iter().find(|p| p["name"] == "main").unwrap();
    assert_eq!(main["icon"], "/v1/ui/modules/t/icons/leave.svg", "{main}");
    // the same list again: 304 without a body; another language is another list
    let (st, tag2, _) = ui_pages(&env, &env.init.token, "en", Some(&tag)).await;
    assert_eq!((st, tag2.as_str()), (304, tag.as_str()));
    let (st, tag_de, v) = ui_pages(&env, &env.init.token, "de", Some(&tag)).await;
    assert_eq!(st, 200);
    assert_ne!(tag_de, tag);
    let titles: Vec<&str> = v.as_array().unwrap().iter().map(|p| p["title"].as_str().unwrap()).collect();
    assert!(titles.contains(&"Einstellungen") && titles.contains(&"Geräte") && titles.contains(&"Drohnen"), "{v}");
    // English where a language lacks the text: the module's title
    assert!(v.as_array().unwrap().iter().all(|p| p.get("module").is_none() || p["moduleTitle"] == "Test module"), "{v}");
    // a person without profiles sees only the frame's page for everyone
    let (_, nobody) = env.person("nobody", &[]).await;
    let (st, _, v) = ui_pages(&env, nobody.token(), "en", None).await;
    assert_eq!(st, 200);
    assert_eq!(page_names(&v), ["_/devices", "_/save-conflicts"], "{v}");
    // a profile of the module shows its pages without requires and those asking for that profile
    let (rid, reader) = env.person("leavereader", &[]).await;
    env.admin.assign("t:read-leave", rid).await.unwrap();
    let (_, _, v) = ui_pages(&env, reader.token(), "en", None).await;
    assert_eq!(page_names(&v), ["t/main", "_/devices", "_/save-conflicts", "t/prefs", "t/people"], "{v}");
    // a right at the root reaches the room the page names; tenant administration stays closed
    let (wid, writer) = env.person("teamwriter", &[]).await;
    env.admin.assign("t:team-writer", wid).await.unwrap();
    let (_, _, v) = ui_pages(&env, writer.token(), "en", None).await;
    assert_eq!(page_names(&v), ["t/main", "_/devices", "_/save-conflicts", "t/prefs", "t/setup"], "{v}");
    // without sign-in: 401
    let r = reqwest::Client::new().get(format!("{}/v1/ui/pages", env.admin.base_url())).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 401);
}

/// The test model with more pages: a module that is not active, a module without declared pages
/// whose template file brings its tool page, and pages of `t` asking for several conditions.
fn pages_model() -> Model {
    let mut c = test_cat();
    let t = c.modules.iter_mut().find(|m| m.name == "t").unwrap();
    // a profile that gives nothing of its own, only what it includes
    t.profiles.push(serde_json::from_value(json!({"name": "t:leave-lead", "includes": ["t:read-leave"], "rights": []})).unwrap());
    t.pages.extend(
        serde_json::from_value::<Vec<i3cm_core::pages::PageDef>>(json!([
            {"name": "both", "level": "useradmin", "title": "Both", "requires": {"profiles": ["t:read-leave"], "may": {"art": "write", "type": "t:Team", "room": "tsub"}}},
            {"name": "admins", "level": "useradmin", "title": "Admins", "requires": {"tenantAdmin": true}},
            {"name": "sub", "level": "moduleadmin", "title": "Sub", "requires": {"may": {"art": "read", "type": "t:LeaveRequest", "room": "tsub"}}}
        ]))
        .unwrap(),
    );
    c.modules.push(
        serde_json::from_value(json!({"name": "zzoff", "requires": ["base"], "rooms": [], "i18n": {},
            "profiles": [{"name": "zzoff:user", "rights": []}],
            "pages": [{"name": "main", "level": "work", "title": "Off"}]}))
        .unwrap(),
    );
    // tenant administration without being a guardian (grant on every type at the root, nothing
    // else), from a module other than `t`
    c.modules.push(
        serde_json::from_value(
            json!({"name": "zzpages", "requires": ["base"], "rooms": [], "i18n": {}, "mandatory": true, "ui": "zzpages.js",
            "profiles": [{"name": "zzpages:tenant-granter", "rights": [{"sign": "+", "art": ["grant"], "types": ["*"], "room": "root"}]}]}),
        )
        .unwrap(),
    );
    Model::new(c).unwrap()
}

#[tokio::test]
async fn ui_pages_by_activity_room_includes_and_combined_requires() {
    // the tool page of a module without declared pages comes from its template file, read once
    // for the loaded catalog: written before the first request
    let ui = i3cm_api::dev::modules_dir().join("ui");
    std::fs::create_dir_all(&ui).unwrap();
    // removed again whatever happens, also when the test fails before
    struct Removed(std::path::PathBuf);
    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let template = Removed(ui.join("zzpages.html"));
    std::fs::write(&template.0, "<template data-page=\"zzpages\" data-title=\"Legacy\">x</template>\n").unwrap();
    let env = env_with(Store::connect(&db_url(), pages_model(), 16).await.unwrap()).await;
    let (st, admin_tag, v) = ui_pages(&env, &env.init.token, "en", None).await;
    drop(template);
    assert_eq!(st, 200);
    // the tenant administrator (a guardian): no page of the inactive module, the tool page of the
    // module without declared pages, a module's pages in the order it declares them, pages asking
    // for a profile it does not hold (alone or with a right it has), tenantAdmin pages
    assert_eq!(
        page_names(&v),
        [
            "t/main",
            "zzpages/main",
            "_/devices",
            "_/save-conflicts",
            "t/prefs",
            "t/people",
            "t/both",
            "t/admins",
            "t/setup",
            "t/sub",
            "_/modules",
            "_/drones",
            "t/tenant"
        ],
        "{v}"
    );
    let legacy = v.as_array().unwrap().iter().find(|p| p["module"] == "zzpages").unwrap();
    assert_eq!(legacy["title"], "Legacy", "{legacy}");
    // the template file is gone, the list stays as read with the catalog
    let (st, again, _) = ui_pages(&env, &env.init.token, "en", None).await;
    assert_eq!((st, again.as_str()), (200, admin_tag.as_str()));

    // without any profile: the frame's page for everyone and the tool page (listed as before)
    let (_, nobody) = env.person("nobody", &[]).await;
    let (_, nobody_tag, v) = ui_pages(&env, nobody.token(), "en", None).await;
    assert_eq!(page_names(&v), ["zzpages/main", "_/devices", "_/save-conflicts"], "{v}");

    // a profile reached only through includes counts as held
    let (lid, lead) = env.person("lead", &[]).await;
    env.admin.assign("t:leave-lead", lid).await.unwrap();
    let (_, lead_tag, v) = ui_pages(&env, lead.token(), "en", None).await;
    assert_eq!(page_names(&v), ["t/main", "zzpages/main", "_/devices", "_/save-conflicts", "t/prefs", "t/people", "t/sub"], "{v}");
    // two callers with different lists: different tags, and the other's tag is no match
    assert_ne!(lead_tag, nobody_tag);
    let (st, _, _) = ui_pages(&env, lead.token(), "en", Some(&nobody_tag)).await;
    assert_eq!(st, 200);

    // a profile held at another room: `profiles` holds at any room, a right at a room does not
    let (eid, elsewhere) = env.person("elsewhere", &[]).await;
    env.admin.assign_in("t:read-leave", eid, env.rooms["fibu"]).await.unwrap();
    let (_, _, v) = ui_pages(&env, elsewhere.token(), "en", None).await;
    assert_eq!(page_names(&v), ["t/main", "zzpages/main", "_/devices", "_/save-conflicts", "t/prefs", "t/people"], "{v}");

    // profiles and may together: both must hold
    let (wid, writer) = env.person("writer", &[]).await;
    env.admin.assign("t:team-writer", wid).await.unwrap();
    let (_, _, v) = ui_pages(&env, writer.token(), "en", None).await;
    assert!(!page_names(&v).contains(&"t/both".to_string()), "the right alone: {v}");
    env.admin.assign("t:read-leave", wid).await.unwrap();
    let (_, _, v) = ui_pages(&env, writer.token(), "en", None).await;
    assert_eq!(
        page_names(&v),
        ["t/main", "zzpages/main", "_/devices", "_/save-conflicts", "t/prefs", "t/people", "t/both", "t/setup", "t/sub"],
        "{v}"
    );

    // a tenant administrator who is no guardian and does not use the module: the frame's and
    // the module's tenant administration pages and the page asking only for a profile it does not
    // hold; `may` still holds for it: not the pages asking for a right it lacks (`both` with the
    // profile, `setup`, `sub`), nor the module's pages without `requires`
    let (aid, admin) = env.person("plainadmin", &[]).await;
    env.admin.assign("zzpages:tenant-granter", aid).await.unwrap();
    let (_, _, v) = ui_pages(&env, admin.token(), "en", None).await;
    assert_eq!(
        page_names(&v),
        ["zzpages/main", "_/devices", "_/save-conflicts", "t/people", "t/admins", "_/modules", "_/drones", "t/tenant"],
        "{v}"
    );

    // a guardian who is a person of its own, without the module's profiles: the pages asking for a
    // profile; an agent it invites gets none of them (no guardian role, no administration)
    let (gid, guard) = env.person("guard", &[]).await;
    env.admin.assign("base:admin", gid).await.unwrap();
    env.admin.assign("base:agentInviter", gid).await.unwrap();
    let (_, _, v) = ui_pages(&env, guard.token(), "en", None).await;
    assert!(page_names(&v).contains(&"t/people".to_string()) && page_names(&v).contains(&"t/both".to_string()), "{v}");
    let http = reqwest::Client::new();
    let r = http
        .post(format!("{}/v1/agent-invitations", env.admin.base_url()))
        .bearer_auth(guard.token())
        .json(&json!({"label": "pages agent", "mode": "own"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let inv: Value = r.json().await.unwrap();
    let r = http
        .post(format!("{}/v1/invitations/redeem", env.admin.base_url()))
        .header("x-i3cm-request", "1")
        .header("x-real-ip", "10.9.77.7")
        .json(&json!({"secret": inv["secret"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let agent: Value = r.json().await.unwrap();
    let (st, _, v) = ui_pages(&env, agent["token"].as_str().unwrap(), "en", None).await;
    assert_eq!(st, 200);
    assert!(!page_names(&v).iter().any(|p| p == "t/people" || p == "t/both" || p == "t/admins"), "{v}");

    // a drone without the profile does not see a page asking for it
    let r = http
        .post(format!("{}/v1/drones", env.admin.base_url()))
        .bearer_auth(&env.init.token)
        .json(&json!({"name": "pages-drone-writer", "profiles": ["t:team-writer"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let d: Value = r.json().await.unwrap();
    let (_, _, v) = ui_pages(&env, d["token"]["token"].as_str().unwrap(), "en", None).await;
    assert!(page_names(&v).contains(&"t/setup".to_string()) && !page_names(&v).contains(&"t/people".to_string()), "{v}");

    // a drone with a profile of the module: the module's pages its profile opens and the tool
    // page, not the frame's devices page, never tenant administration
    let r = reqwest::Client::new()
        .post(format!("{}/v1/drones", env.admin.base_url()))
        .bearer_auth(&env.init.token)
        .json(&json!({"name": "pages-drone", "profiles": ["t:read-leave"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let d: Value = r.json().await.unwrap();
    let (_, _, v) = ui_pages(&env, d["token"]["token"].as_str().unwrap(), "en", None).await;
    assert_eq!(page_names(&v), ["t/main", "zzpages/main", "t/prefs", "t/people", "t/sub"], "{v}");
}

#[tokio::test]
async fn operator_lists_the_operator_pages() {
    let env = env().await;
    let op = i3cm_server::Operator {
        token: "o".repeat(40),
        db_url: db_url(),
        catalog: i3cm_server::test_catalog(),
        modules_dir: data_dir(),
        registry: None,
        trust: i3cm_server::install::Trust::keys(&[]),
        reload_trust: false,
    };
    let (addr, _t) = i3cm_server::serve_full(env.store.clone(), None, Some(op), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let http = reqwest::Client::new();
    let r = http.get(format!("http://{addr}/v1/operator/ui/pages")).bearer_auth("wrong").send().await.unwrap();
    assert_eq!(r.status().as_u16(), 401);
    // a token of a tenant that is not the operator tenant opens no operator route
    let r = http.get(format!("http://{addr}/v1/operator/ui/pages")).bearer_auth(&env.init.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
    let r = http.get(format!("http://{addr}/v1/operator/ui/pages")).bearer_auth("o".repeat(40)).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!([{"module": "t", "moduleTitle": "Test module", "name": "health", "title": "Health"}]));
}

/// An unknown path answers `request.unknown_path` with a hint also on a server with the operator
/// routes merged in (their default fallback once replaced the API's and answered an empty 404),
/// under `/v1` and elsewhere, with and without a token; known paths keep working.
#[tokio::test]
async fn unknown_paths_are_json_with_operator_routes() {
    let env = env().await;
    let op = i3cm_server::Operator {
        token: "o".repeat(40),
        db_url: db_url(),
        catalog: i3cm_server::test_catalog(),
        modules_dir: data_dir(),
        registry: None,
        trust: i3cm_server::install::Trust::keys(&[]),
        reload_trust: false,
    };
    let (addr, _t) = i3cm_server::serve_full(env.store.clone(), None, Some(op), "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let http = reqwest::Client::new();
    let upload = format!("/v1/uploads/{}", Uuid::new_v4());
    let cases: [(reqwest::Method, &str, bool); 5] = [
        (reqwest::Method::GET, "/v1/nonexistent", false),
        (reqwest::Method::GET, "/v1/nonexistent", true),
        (reqwest::Method::DELETE, &upload, true),
        (reqwest::Method::GET, "/nonexistent", false),
        (reqwest::Method::GET, "/nonexistent", true),
    ];
    for (method, path, auth) in cases {
        let mut req = http.request(method.clone(), format!("http://{addr}{path}"));
        if auth {
            req = req.bearer_auth(&env.init.token);
        }
        let r = req.send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "{method} {path} (token: {auth})");
        assert!(
            r.headers().get("content-type").is_some_and(|c| c.to_str().unwrap().starts_with("application/json")),
            "{method} {path}: {:?}",
            r.headers()
        );
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error_id"], json!("request.unknown_path"), "{method} {path} (token: {auth}): {v}");
        assert!(v["hint"].as_str().is_some_and(|h| !h.is_empty()), "{method} {path}: {v}");
    }
    // known paths are untouched
    assert_eq!(http.get(format!("http://{addr}/health")).send().await.unwrap().status().as_u16(), 200);
    let api: Value = http.get(format!("http://{addr}/openapi.json")).send().await.unwrap().json().await.unwrap();
    assert!(api["paths"].is_object());
    let r = http.get(format!("http://{addr}/v1/operator/packages")).bearer_auth("o".repeat(40)).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "operator route merged in");
    // 405 on a known path keeps its Allow header
    let r = http.delete(format!("http://{addr}/v1/rooms")).bearer_auth(&env.init.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 405);
    assert!(r.headers().get("allow").is_some_and(|a| a.to_str().unwrap().contains("GET")), "{:?}", r.headers());
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], json!("request.method_not_allowed"));
}

#[tokio::test]
async fn unauthenticated_is_rejected() {
    let env = env().await;
    let bad = env.admin.with_token("bt_invalid");
    assert_eq!(bad.me().await.unwrap_err().status(), Some(401));
}

#[tokio::test]
async fn mailbox_aspect() {
    let env = env().await;
    let mut o = Order::new();
    for (i, (at, sender, subject)) in [
        ("2026-11-24T08:15:00+01:00", "anna@example.org", "Angebot"),
        ("2026-11-24T17:00:00+01:00", "ben@example.org", "Rechnung"),
        ("2026-11-25T09:00:00+01:00", "carla@example.org", "Termin"),
    ]
    .iter()
    .enumerate()
    {
        let m = format!("m{i}");
        o.create(&m, None, json!({"sample:Mail": {"receivedAt": at, "sender": sender, "subject": subject}}));
        if i == 0 {
            for j in 0..2 {
                let a = format!("a{j}");
                o.create(&a, None, json!({"sample:MailAttachment": {"filename": format!("file{j}.pdf")}}));
                o.link("sample:MailAttachment.mail", a.as_str(), m.as_str());
            }
        }
    }
    let r = env.admin.order(&o).await.unwrap();
    let m0 = r.created["m0"];
    env.admin.put_content(m0, b"From: anna\r\n\r\nHallo".to_vec(), "message/rfc822", None).await.unwrap();
    env.admin.put_content(r.created["a0"], b"%PDF-1".to_vec(), "application/pdf", Some("file0.pdf")).await.unwrap();
    env.admin.put_text(m0, "sample:mail.md", "# Hallo").await.unwrap();

    let de = env.admin.clone().with_lang("de");
    let days = de.aspect_children("sample:mailbox", "").await.unwrap();
    assert_eq!(
        days.iter().map(|d| (d.display_name.as_str(), d.count)).collect::<Vec<_>>(),
        vec![("2026-11-24", Some(2)), ("2026-11-25", Some(1))]
    );
    let mut mails = de.aspect_children("sample:mailbox", &days[0].node).await.unwrap();
    mails.sort_by(|a, b| a.display_name.cmp(&b.display_name)); // compared as a set
    assert_eq!(
        mails.iter().map(|m| m.display_name.as_str()).collect::<Vec<_>>(),
        vec!["anna@example.org - Angebot", "ben@example.org - Rechnung"]
    );
    let inside = de.aspect_children("sample:mailbox", &mails[0].node).await.unwrap();
    // order of the definition: the sub-node block comes before the files block in sample:mailbox
    let names: Vec<(bool, &str)> = inside.iter().map(|n| (n.file, n.display_name.as_str())).collect();
    assert_eq!(names, vec![(false, "Anhänge"), (true, "mail.eml"), (true, "mail.md")]);
    let atts = de.aspect_children("sample:mailbox", &inside[0].node).await.unwrap();
    assert_eq!(atts.len(), 2);
    let att_files = de.aspect_children("sample:mailbox", &atts.iter().find(|a| a.display_name == "file0.pdf").unwrap().node).await.unwrap();
    assert_eq!(att_files[0].display_name, "file0.pdf");
    assert_eq!(de.aspect_file("sample:mailbox", &mails[0].node, "mail.md").await.unwrap(), b"# Hallo");
    assert!(de.aspect_file("sample:mailbox", &mails[0].node, "mail.eml").await.unwrap().ends_with(b"Hallo"));
    // stored bytes are never run as a page of the server's origin: no type sniffing, sandboxed
    for name in ["mail.md", "mail.eml"] {
        let resp = reqwest::Client::new()
            .get(format!("{}/v1/aspects/sample:mailbox/file", env.admin.base_url()))
            .query(&[("node", mails[0].node.as_str()), ("name", name)])
            .bearer_auth(env.admin.token())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{name}");
        assert_eq!(resp.headers().get("x-content-type-options").and_then(|v| v.to_str().ok()), Some("nosniff"), "{name}");
        assert_eq!(resp.headers().get("content-security-policy").and_then(|v| v.to_str().ok()), Some("sandbox"), "{name}");
    }
    for path in [format!("/v1/objects/{m0}/texts/sample:mail.md"), format!("/v1/aspects/sample:mailbox/index?node={}", mails[0].node)] {
        let resp =
            reqwest::Client::new().get(format!("{}{path}", env.admin.base_url())).bearer_auth(env.admin.token()).send().await.unwrap();
        assert_eq!(resp.status(), 200, "{path}");
        assert_eq!(resp.headers().get("x-content-type-options").and_then(|v| v.to_str().ok()), Some("nosniff"), "{path}");
        assert_eq!(resp.headers().get("content-security-policy").and_then(|v| v.to_str().ok()), Some("sandbox"), "{path}");
    }
    let resp = reqwest::Client::new()
        .get(format!("{}/v1/objects/{m0}/content", env.admin.base_url()))
        .bearer_auth(env.admin.token())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.headers().get("x-content-type-options").and_then(|v| v.to_str().ok()), Some("nosniff"));
    assert_eq!(resp.headers().get("content-security-policy").and_then(|v| v.to_str().ok()), Some("sandbox"));

    let detail = de.aspect_node("sample:mailbox", &mails[0].node).await.unwrap();
    assert_eq!(
        detail["node"]["displayDescription"].as_str().unwrap(),
        "Eingegangen am 2026-11-24T07:15:00+00:00",
        "aspect text overrides the global one"
    );
    let labels: Vec<&str> = detail["attributes"].as_array().unwrap().iter().map(|a| a["label"].as_str().unwrap()).collect();
    assert_eq!(labels, vec!["Absender", "Betreff", "Empfangen", "Anzahl Anhänge"]);
    assert_eq!(detail["attributes"][3]["values"], json!([2]));
    assert_eq!(detail["tabs"][0]["label"], json!("Anhänge"));
    assert_eq!(detail["tabs"][0]["columns"], json!(["Datei", "Hinzugefügt"]));
    assert_eq!(detail["tabs"][0]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(detail["functions"][0]["label"], json!("Antworten"));

    assert_eq!(env.admin.eval(m0, "attachments.filename").await.unwrap(), vec![json!("file0.pdf"), json!("file1.pdf")]);
    assert_eq!(env.admin.eval(m0, "attachments.where(filename = 'file1.pdf').count()").await.unwrap(), vec![json!(1)]);
    // the stored upload file name (0.6): `_content.filename`
    assert_eq!(env.admin.eval(r.created["a0"], "_content.filename").await.unwrap(), vec![json!("file0.pdf")]);
    assert_eq!(env.admin.eval(m0, "attachments._content.mediaType").await.unwrap(), vec![json!("application/pdf")], "only a0 has content");
    assert_eq!(env.admin.eval(m0, "_createdBy = %x").await.unwrap_err().error_id(), Some("path.syntax"));
    assert_eq!(env.admin.eval(m0, "_createdBy._id").await.unwrap(), vec![json!(env.init.admin_account.to_string())]);
    assert_eq!(env.admin.eval(m0, "_changedBy._id").await.unwrap(), vec![json!(env.init.admin_account.to_string())]);
    let created = env.admin.eval(m0, "_createdAt").await.unwrap();
    let changed = env.admin.eval(m0, "_changedAt").await.unwrap();
    assert_eq!(changed.len(), 1);
    assert!(changed[0].as_str().unwrap() >= created[0].as_str().unwrap(), "{changed:?} >= {created:?}");

    // without read rights the mailbox is empty
    let (_, lea) = env.person("lea", &[]).await;
    assert!(lea.aspect_children("sample:mailbox", "").await.unwrap().is_empty());
}

#[tokio::test]
async fn builtin_views() {
    let env = env().await;
    let mut o = Order::new();
    o.create(
        "m",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00+01:00", "sender": "anna@example.org", "subject": "Angebot"}}),
    );
    for j in 0..2 {
        let a = format!("a{j}");
        o.create(&a, None, json!({"sample:MailAttachment": {"filename": format!("file{j}.pdf")}}));
        o.link("sample:MailAttachment.mail", a.as_str(), "m");
    }
    let r = env.admin.order(&o).await.unwrap();
    let m = r.created["m"];
    env.admin.put_content(m, b"From: anna\r\n\r\nHallo".to_vec(), "message/rfc822", None).await.unwrap();
    env.admin.put_text(m, "sample:mail.md", "# Hallo").await.unwrap();

    let de = env.admin.clone().with_lang("de");
    let list = de.aspects().await.unwrap();
    assert_eq!(list[0]["name"], json!("_id"));
    assert_eq!(list[1]["displayName"], json!("Nach Typ"));

    // _type: types with counts, then objects, then files and filled ends
    let types = de.aspect_children("_type", "").await.unwrap();
    let mail = types.iter().find(|t| t.display_name == "sample:Mail").expect("type folder");
    assert_eq!(mail.count, Some(1));
    assert_eq!(types.iter().find(|t| t.display_name == "sample:MailAttachment").unwrap().count, Some(2));
    let mails = de.aspect_children("_type", &mail.node).await.unwrap();
    assert_eq!(mails.len(), 1);
    let inside = de.aspect_children("_type", &mails[0].node).await.unwrap();
    let names: Vec<(bool, &str)> = inside.iter().map(|n| (n.file, n.display_name.as_str())).collect();
    assert_eq!(names, vec![(true, "content"), (true, "mail.md"), (false, "attachments")]);
    assert_eq!(de.aspect_children("_type", &inside[2].node).await.unwrap().len(), 2);
    let page = de.aspect_children_page("_type", &inside[2].node, 1, 1).await.unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].display_name, "file1.pdf");
    assert_eq!(de.aspect_file("_type", &mails[0].node, "mail.md").await.unwrap(), b"# Hallo");

    // _id: the root lists nothing, every object is reachable by its id
    assert!(de.aspect_children("_id", "").await.unwrap().is_empty());
    let node = format!("o:{m}");
    assert_eq!(de.aspect_children("_id", &node).await.unwrap().len(), 3);
    let detail = de.aspect_node("_id", &node).await.unwrap();
    assert_eq!(detail["attributes"][0]["values"], json!([m.to_string()]));
    assert!(detail["attributes"].as_array().unwrap().iter().any(|a| a["key"] == json!("subject")));

    // without read rights nothing is visible
    let (_, lea) = env.person("lea", &[]).await;
    assert!(lea.aspect_children("_type", "").await.unwrap().iter().all(|t| t.display_name != "sample:Mail"));
    assert!(lea.aspect_node("_id", &node).await.is_err());
}

#[tokio::test]
async fn multi_valued_group_by() {
    let env = env().await;
    let mut o = Order::new();
    o.create("m1", None, json!({"sample:Mail": {"receivedAt": "2026-11-24T08:00:00Z", "sender": "anna@example.org", "subject": "Angebot", "recipients": ["ben@example.org", "carla@example.org", "ben@example.org"]}}));
    o.create("m2", None, json!({"sample:Mail": {"receivedAt": "2026-11-24T09:00:00Z", "sender": "ben@example.org", "subject": "Frage", "recipients": ["carla@example.org"]}}));
    o.create("m3", None, json!({"sample:Mail": {"receivedAt": "2026-11-24T10:00:00Z", "sender": "carla@example.org", "subject": "Ohne"}}));
    env.admin.order(&o).await.unwrap();

    let de = env.admin.clone().with_lang("de");
    let groups = de.aspect_children("sample:recipients", "").await.unwrap();
    // the mail exists once but appears under each of its (distinct) recipients; counts are occurrences
    // the mail without recipients forms one group with the empty key, labelled "—" (0.6)
    assert_eq!(
        groups.iter().map(|g| (g.display_name.as_str(), g.count)).collect::<Vec<_>>(),
        vec![("—", Some(1)), ("ben@example.org", Some(1)), ("carla@example.org", Some(2))]
    );
    let none = de.aspect_children("sample:recipients", &groups[0].node).await.unwrap();
    assert_eq!(none.iter().map(|m| m.display_name.as_str()).collect::<Vec<_>>(), vec!["carla@example.org - Ohne"]);
    // grouping is paged like every listing
    let second = de.aspect_children_page("sample:recipients", "", 2, 1).await.unwrap();
    assert_eq!(second.iter().map(|g| g.display_name.as_str()).collect::<Vec<_>>(), vec!["carla@example.org"]);
    let groups: Vec<_> = groups.into_iter().skip(1).collect();
    let mut carla = de.aspect_children("sample:recipients", &groups[1].node).await.unwrap();
    carla.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    assert_eq!(
        carla.iter().map(|m| m.display_name.as_str()).collect::<Vec<_>>(),
        vec!["anna@example.org - Angebot", "ben@example.org - Frage"]
    );
    let ben = de.aspect_children("sample:recipients", &groups[0].node).await.unwrap();
    assert_eq!(ben[0].id, carla[0].id, "same object under both groups");
}

#[tokio::test]
async fn tokens_expire_and_are_revoked() {
    let env = env().await;
    let (lea_id, lea) = env.person("lea", &[]).await;
    let t = lea.issue_token(None, Some("agent"), Some(7)).await.unwrap();
    let agent = lea.with_token(&t.token);
    assert_eq!(agent.me().await.unwrap().id, lea_id);
    let list = lea.tokens().await.unwrap();
    assert!(list.iter().any(|x| x.id == t.id && x.label.as_deref() == Some("agent")));
    assert!(list.iter().all(|x| x.account == lea_id), "without grant only own tokens");
    assert!(env.admin.tokens().await.unwrap().iter().any(|x| x.account == lea_id), "with grant all tokens");
    assert_eq!(lea.issue_token(Some(env.init.admin_account), None, None).await.unwrap_err().status(), Some(404));
    assert_eq!(lea.issue_token(None, None, Some(400)).await.unwrap_err().error_id(), Some("token.bad_ttl"));
    // a self-issued token never outlives the token it was issued with (lea's: 90 days)
    let long = lea.issue_token(None, None, Some(365)).await.unwrap();
    let exp = chrono::DateTime::parse_from_rfc3339(long.expires_at.as_deref().unwrap()).unwrap();
    assert!(exp < chrono::Utc::now() + chrono::Duration::days(91));

    env.store
        .client()
        .await
        .unwrap()
        .execute("UPDATE t_base_token SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=$1 AND valid_to IS NULL", &[&t.id])
        .await
        .unwrap();
    let e = agent.me().await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(401), Some("auth.expired_token")));

    let t2 = lea.issue_token(None, None, None).await.unwrap();
    let a2 = lea.with_token(&t2.token);
    a2.me().await.unwrap();
    a2.revoke_token(t2.id).await.unwrap();
    let e = a2.me().await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(401), Some("auth.revoked_token")));
    assert!(lea.tokens().await.unwrap().iter().any(|x| x.id == t2.id && x.revoked_at.is_some()));
    assert_eq!(
        lea.revoke_token(env.admin.tokens().await.unwrap().iter().find(|x| x.account == env.init.admin_account).unwrap().id)
            .await
            .unwrap_err()
            .status(),
        Some(404)
    );
}

#[tokio::test]
async fn command_line_tokens_expire() {
    let env = env().await;
    let days = |exp: chrono::DateTime<chrono::Utc>| (exp - chrono::Utc::now()).num_hours() as f64 / 24.0;
    // the first token of a tenant is a start key for one day
    let first = env.admin.tokens().await.unwrap().into_iter().find(|x| x.account == env.init.admin_account).unwrap();
    let exp = chrono::DateTime::parse_from_rfc3339(first.expires_at.as_deref().unwrap()).unwrap().with_timezone(&chrono::Utc);
    assert!((0.9..=1.0).contains(&days(exp)), "start key: {exp}");
    let t = env.store.create_token_unchecked(env.init.tenant, env.init.admin_account, None).await.unwrap();
    assert!((89.9..=90.0).contains(&days(t.expires_at.unwrap())));
    let t = env.store.create_token_unchecked(env.init.tenant, env.init.admin_account, Some(365)).await.unwrap();
    assert!((364.9..=365.0).contains(&days(t.expires_at.unwrap())));
    for bad in [0, 366] {
        assert_eq!(
            env.store.create_token_unchecked(env.init.tenant, env.init.admin_account, Some(bad)).await.unwrap_err().error_id,
            "token.bad_ttl"
        );
    }
}

/// Mail with two attachments, content and a text (as in the mailbox test).
async fn mail_fixture(env: &Env) -> Uuid {
    let mut o = Order::new();
    o.create(
        "m",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00+01:00", "sender": "anna@example.org", "subject": "Angebot"}}),
    );
    o.create(
        "n",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-25T09:00:00+01:00", "sender": "carla@example.org", "subject": "Termin"}}),
    );
    for j in 0..2 {
        let a = format!("a{j}");
        o.create(&a, None, json!({"sample:MailAttachment": {"filename": format!("file{j}.pdf")}}));
        o.link("sample:MailAttachment.mail", a.as_str(), "m");
    }
    let r = env.admin.order(&o).await.unwrap();
    let m = r.created["m"];
    env.admin.put_content(m, b"From: anna\r\n\r\nHallo".to_vec(), "message/rfc822", None).await.unwrap();
    env.admin.put_content(r.created["a0"], b"%PDF-1".to_vec(), "application/pdf", Some("file0.pdf")).await.unwrap();
    env.admin.put_text(m, "sample:mail.md", "# Hallo").await.unwrap();
    m
}

#[tokio::test]
async fn index_and_file_metadata() {
    let env = env().await;
    let m = mail_fixture(&env).await;
    let de = env.admin.clone().with_lang("de");
    let days = de.aspect_children("sample:mailbox", "").await.unwrap();
    assert_eq!(days[0].name, "2026-11-24");
    assert_eq!(days[0].size, Some("# 2026-11-24\n".len() as u64));
    let mail = de.aspect_children("sample:mailbox", &days[0].node).await.unwrap().remove(0);
    let idx = de.aspect_index("sample:mailbox", &mail.node, None).await.unwrap();
    assert!(idx.starts_with(&format!("---\n_id: \"{m}\"\n_type: [\"sample:Mail\"]\n")), "{idx}");
    assert!(idx.contains("sender: \"anna@example.org\"\n"), "{idx}");
    assert!(idx.contains("---\n# anna@example.org - Angebot\n"), "{idx}");
    assert!(idx.contains("## Anhänge\n\n- [[anna@example.org - Angebot/attachments/file0.pdf|file0.pdf]]\n"), "{idx}");
    assert_eq!(mail.size, Some(idx.len() as u64), "a node's size is the size of its index");
    let entry = de.aspect_entry("sample:mailbox", &mail.node, None).await.unwrap();
    assert_eq!((entry.size, entry.ino, entry.name.as_str()), (mail.size, mail.ino, "anna@example.org - Angebot"));
    assert!(mail.changed_at.is_some());

    let inside = de.aspect_children("sample:mailbox", &mail.node).await.unwrap();
    let md = inside.iter().find(|n| n.name == "mail.md").unwrap();
    assert_eq!(md.size, Some(7));
    assert_eq!(inside.iter().find(|n| n.name == "mail.eml").unwrap().size, Some(19));
    // the same text has the same inode in every view
    let by_id = de.aspect_children("_id", &format!("o:{m}")).await.unwrap();
    assert_eq!(by_id.iter().find(|n| n.name == "mail.md").unwrap().ino, md.ino);
    // in the built-in views the index links the filled ends below the object's own directory
    let idx = de.aspect_index("_id", &format!("o:{m}"), Some(&m.to_string())).await.unwrap();
    assert!(idx.contains(&format!("## attachments\n\n- [[{m}/attachments/")), "{idx}");
}

#[tokio::test]
async fn tools_over_the_api() {
    let env = env().await;
    let m = mail_fixture(&env).await;
    let de = env.admin.clone().with_lang("de");
    let sh = |cwd: &'static str, argv: Vec<&'static str>| {
        let de = de.clone();
        async move {
            let v = de.tool_exec(cwd, &argv).await.unwrap();
            (v["stdout"].as_str().unwrap().to_string(), v["stderr"].as_str().unwrap().to_string(), v["status"].as_i64().unwrap())
        }
    };
    let mail = "/sample:mailbox/2026-11-24/anna@example.org - Angebot";
    let root = sh("/", vec!["ls", "/"]).await.0;
    assert!(root.contains("_id\n_id.md\n_type\n_type.md\n") && root.contains("sample:mailbox\nsample:mailbox.md\n"), "{root}");
    assert_eq!(sh("/", vec!["ls", "/sample:mailbox"]).await.0, "2026-11-24\n2026-11-24.md\n2026-11-25\n2026-11-25.md\n");
    assert_eq!(sh("/sample:mailbox/2026-11-24", vec!["cat", "anna@example.org - Angebot/mail.md"]).await.0, "# Hallo");
    // grep -r searches texts and indexes, not binary content (mail.eml also contains "Hallo")
    assert_eq!(sh("/", vec!["grep", "-r", "Hallo", "/sample:mailbox"]).await.0, format!("{mail}/mail.md:# Hallo\n"));
    assert_eq!(sh("/", vec!["grep", "-rlF", "subject: \"Angebot", "/sample:mailbox"]).await.0, format!("{mail}.md\n"));
    // attachments link back to their mail by id
    assert_eq!(sh("/", vec!["grep", "-rlF", "Angebot]]", "/sample:mailbox"]).await.0.lines().count(), 2);
    assert_eq!(
        sh("/", vec!["grep", "-c", "Hallo", &*Box::leak(format!("{mail}/mail.eml").into_boxed_str())]).await.0,
        "1\n",
        "named files are searched"
    );
    let pdfs = sh("/sample:mailbox", vec!["find", ".", "-name", "*.pdf", "-type", "f"]).await.0;
    assert_eq!(pdfs, "./2026-11-24/anna@example.org - Angebot/attachments/file0.pdf/file0.pdf\n");
    assert_eq!(
        sh("/sample:mailbox", vec!["find", ".", "-name", "mail.md", "-exec", "grep", "-l", "Hallo", "{}", "+"]).await.0,
        "./2026-11-24/anna@example.org - Angebot/mail.md\n"
    );
    assert_eq!(sh(mail_static(), vec!["wc", "-c", "mail.md"]).await.0, "7 mail.md\n");
    assert_eq!(sh(mail_static(), vec!["head", "-n", "1", "../anna@example.org - Angebot.md"]).await.0, "---\n");
    assert!(sh(mail_static(), vec!["stat", "mail.md"]).await.0.contains("Links: 2"));
    assert!(sh(mail_static(), vec!["ls", "-l"]).await.0.contains("-r--r--r-- 2 base base"));
    assert_eq!(sh("/", vec!["cat", &*Box::leak(format!("/_id/{m}/mail.md").into_boxed_str())]).await.0, "# Hallo");
    assert_eq!(sh("/", vec!["cat", "/nope"]).await, (String::new(), "cat: /nope: No such file or directory\n".into(), 1));

    let e = de.tool_exec("/", &["grep", "-P", "x", "/"]).await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(400), Some("tool.unknown_option")));
    assert!(e.to_string().contains("\"-r\""), "the error lists the supported options: {e}");

    let v = de
        .tool(
            "grep",
            &json!({"cwd": "/sample:mailbox", "paths": ["."], "options": {"recursive": true, "patterns": ["Hallo"], "lineNumber": true}}),
        )
        .await
        .unwrap();
    assert_eq!(
        v["records"],
        json!([{"kind": "match", "path": "./2026-11-24/anna@example.org - Angebot/mail.md", "line": 1, "text": "# Hallo"}])
    );
    assert_eq!(
        de.tool("grep", &json!({"paths": ["/"], "options": {"long": true, "patterns": ["x"]}})).await.unwrap_err().error_id(),
        Some("tool.unknown_option")
    );

    // every request counts once
    let before = env.admin.metrics().await.unwrap()["requests"].as_u64().unwrap();
    de.tool_exec("/", &["ls", "/"]).await.unwrap();
    assert_eq!(env.admin.metrics().await.unwrap()["requests"].as_u64().unwrap(), before + 1);

    // without read rights there is nothing to find
    let (_, lea) = env.person("lea", &[]).await;
    let v = lea.tool_exec("/", &["grep", "-r", "Hallo", "/sample:mailbox"]).await.unwrap();
    assert_eq!((v["stdout"].as_str().unwrap(), v["status"].as_i64().unwrap()), ("", 1));
}

#[tokio::test]
async fn equal_names_use_the_fallback_then_the_id() {
    let env = env().await;
    let de = env.admin.clone().with_lang("de");
    let mut o = Order::new();
    // two mails with equal sender and subject at different times, two more at the same time
    for (k, at) in [("a", "08:15"), ("b", "09:30"), ("c", "10:00"), ("d", "10:00")] {
        o.create(
            k,
            None,
            json!({"sample:Mail": {"receivedAt": format!("2026-11-24T{at}:00+01:00"), "sender": "anna@example.org", "subject": "Angebot"}}),
        );
    }
    o.create("x", None, json!({"sample:MailAttachment": {"filename": "file.pdf"}}));
    o.link("sample:MailAttachment.mail", "x", "d");
    let r = env.admin.order(&o).await.unwrap();
    let ls = |cwd: &'static str| {
        let de = de.clone();
        async move { de.tool_exec(cwd, &["ls", "."]).await.unwrap()["stdout"].as_str().unwrap().to_string() }
    };
    let day = ls("/sample:mailbox/2026-11-24").await;
    let dirs: Vec<&str> = day.lines().filter(|l| !l.ends_with(".md")).collect();
    assert_eq!(dirs.len(), 4, "{day}");
    assert!(dirs.iter().any(|d| d.starts_with("anna@example.org - Angebot (07:15)")), "fallback with the time: {day}");
    let at10: Vec<&&str> = dirs.iter().filter(|d| d.contains("(09:00)")).collect();
    assert_eq!(at10.len(), 2, "{day}");
    assert!(at10.iter().any(|d| d.ends_with(" ~2")), "same time: numbered: {day}");
    // the numbering follows the id, so a name always means the same mail
    let (c, d) = (r.created["c"], r.created["d"]);
    let (first, second) = if c < d { (c, d) } else { (d, c) };
    let plain = at10.iter().find(|x| !x.ends_with(" ~2")).unwrap().to_string();
    let numbered = format!("{plain} ~2");
    let id_of = |name: String| {
        let de = de.clone();
        async move {
            let p = format!("/sample:mailbox/2026-11-24/{name}.md");
            let v = de.tool_exec("/", &["head", "-n", "2", &p]).await.unwrap();
            v["stdout"].as_str().unwrap().lines().nth(1).unwrap().trim_start_matches("_id: ").trim_matches('"').parse::<Uuid>().unwrap()
        }
    };
    assert_eq!(id_of(plain.clone()).await, first);
    assert_eq!(id_of(numbered.clone()).await, second);
    // the index of the attachment links to exactly its mail's entry
    let att = de.aspect_children("sample:mailbox", &format!("f:{d}:attachments")).await.unwrap();
    let idx = de.aspect_index("sample:mailbox", &att[0].node, Some("file.pdf")).await.unwrap();
    let mail_name = if d == first { &plain } else { &numbered };
    assert!(!idx.is_empty());
    let mail_idx = de.aspect_index("sample:mailbox", &format!("o:{d}"), Some(mail_name)).await.unwrap();
    assert!(mail_idx.contains(&format!("[[{mail_name}/attachments/file.pdf|")), "{mail_idx}");
    // without a collision the plain name stays
    assert!(ls("/sample:mailbox").await.contains("2026-11-24\n"));
}

fn mail_static() -> &'static str {
    "/sample:mailbox/2026-11-24/anna@example.org - Angebot"
}

#[tokio::test]
async fn tab_paging_sorting_and_export() {
    let env = env().await;
    let mut o = Order::new();
    o.create(
        "m",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00+01:00", "sender": "anna@example.org", "subject": "Angebot"}}),
    );
    for (j, f) in ["b.pdf", "a, \"quoted\".pdf", "c.pdf"].iter().enumerate() {
        let a = format!("a{j}");
        o.create(&a, None, json!({"sample:MailAttachment": {"filename": f}}));
        o.link("sample:MailAttachment.mail", a.as_str(), "m");
    }
    let m = env.admin.order(&o).await.unwrap().created["m"];
    let node = format!("o:{m}");
    let page = env.admin.aspect_tab("sample:mailbox", &node, "attachments", &[("sort", "0"), ("limit", "2")]).await.unwrap();
    assert_eq!(page["total"], 3);
    let names: Vec<_> = page["rows"].as_array().unwrap().iter().map(|r| r["cells"][0][0].as_str().unwrap().to_string()).collect();
    assert_eq!(names, vec!["a, \"quoted\".pdf", "b.pdf"]);
    assert_eq!(page["rows"][0]["type"], "sample:MailAttachment");
    let last =
        env.admin.aspect_tab("sample:mailbox", &node, "attachments", &[("sort", "0"), ("desc", "true"), ("offset", "2")]).await.unwrap();
    assert_eq!(last["rows"][0]["cells"][0][0], "a, \"quoted\".pdf");
    // export: every row, not only a page
    let (csv, ct, cd) = env.admin.aspect_tab_export("sample:mailbox", &node, "attachments", "csv").await.unwrap();
    assert!(ct.starts_with("text/csv") && cd.contains(".csv"));
    let csv = String::from_utf8(csv).unwrap();
    let lines: Vec<_> = csv.trim_start_matches('\u{feff}').lines().collect();
    assert_eq!(lines.len(), 4, "{csv}");
    assert_eq!(lines[0], "File,Added");
    assert!(lines.iter().any(|l| l.starts_with("\"a, \"\"quoted\"\".pdf\",")), "{csv}");
    let (xlsx, ct, _) = env.admin.aspect_tab_export("sample:mailbox", &node, "attachments", "xlsx").await.unwrap();
    assert!(ct.contains("spreadsheetml") && xlsx.starts_with(b"PK"));
    assert_eq!(env.admin.aspect_tab_export("sample:mailbox", &node, "attachments", "pdf").await.unwrap_err().status(), Some(400));
    assert_eq!(env.admin.aspect_tab("sample:mailbox", &node, "nope", &[]).await.unwrap_err().status(), Some(404));
}

#[tokio::test]
async fn group_tab_sort_in_memory_has_a_limit() {
    let env = env().await;
    let mut o = Order::new();
    for i in 0..=i3cm_store::aspect::MAX_GROUP_TAB_SORT {
        o.create(
            &format!("m{i}"),
            None,
            json!({"sample:Mail": {"receivedAt": "2026-11-24T08:00:00+01:00", "sender": "bulk@example.org", "subject": format!("s{i}")}}),
        );
    }
    env.admin.order(&o).await.unwrap();
    // a plain attribute still sorts in SQL, a computed column refuses beyond the limit
    assert_eq!(
        env.admin.aspect_tab("sample:mailbox", "g:2026-11-24", "mails", &[("sort", "1"), ("limit", "1")]).await.unwrap()["rows"][0]["cells"]
            [1][0],
        "s0"
    );
    let e = env.admin.aspect_tab("sample:mailbox", "g:2026-11-24", "mails", &[("sort", "3")]).await.unwrap_err();
    assert_eq!(e.error_id(), Some("aspect.sort_too_large"));
    assert_eq!(e.status(), Some(400));
}

/// Exporting a group tab has a limit (`MAX_GROUP_TAB_ROWS`): beyond it `aspect.tab_too_large`,
/// while pages still answer with the total. The rows are copies of one mail made in SQL.
#[tokio::test]
async fn group_tab_export_has_a_limit() {
    let env = env().await;
    let mut o = Order::new();
    o.create(
        "m",
        None,
        json!({"sample:Mail": {"receivedAt": "2031-03-03T08:00:00+01:00", "sender": "bulk@example.org", "subject": "copy"}}),
    );
    let m = env.admin.order(&o).await.unwrap().created["m"];
    let c = env.store.client().await.unwrap();
    let copies = i3cm_store::aspect::MAX_GROUP_TAB_ROWS;
    c.execute("CREATE TEMP TABLE copies AS SELECT gen_random_uuid() AS nid FROM generate_series(1, $1::bigint)", &[&copies]).await.unwrap();
    c.execute("INSERT INTO object SELECT o.tenant_id, n.nid, o.created_by, o.created_at, o.created_txn FROM object o, copies n WHERE o.tenant_id=$1 AND o.id=$2", &[&env.init.tenant, &m]).await.unwrap();
    // every row of the mail keyed by object_id (state, types, change, the type's own table)
    let tables: Vec<String> = c
        .query("SELECT table_name FROM information_schema.columns WHERE table_schema = current_schema() AND column_name = 'object_id' AND table_name NOT IN ('lease', 'wopi_session', 'wopi_buffer', 'filter_event')", &[])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    for t in tables {
        let cols: Vec<String> = c.query("SELECT column_name FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1 ORDER BY ordinal_position", &[&t]).await.unwrap().iter().map(|r| r.get(0)).collect();
        let sel: Vec<String> = cols.iter().map(|k| if k == "object_id" { "n.nid".to_string() } else { format!("x.\"{k}\"") }).collect();
        let list: Vec<String> = cols.iter().map(|k| format!("\"{k}\"")).collect();
        c.execute(
            &format!(
                "INSERT INTO \"{t}\" ({}) SELECT {} FROM \"{t}\" x, copies n WHERE x.tenant_id=$1 AND x.object_id=$2",
                list.join(", "),
                sel.join(", ")
            ),
            &[&env.init.tenant, &m],
        )
        .await
        .unwrap();
    }
    let page = env.admin.aspect_tab("sample:mailbox", "g:2031-03-03", "mails", &[("limit", "5")]).await.unwrap();
    assert_eq!(page["total"].as_i64(), Some(copies + 1), "{}", page["total"]);
    let e = env.admin.aspect_tab_export("sample:mailbox", "g:2031-03-03", "mails", "csv").await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(400), Some("aspect.tab_too_large")), "{e:?}");
}

#[tokio::test]
async fn rights_relevant_links_need_only_write_at_the_datum_end() {
    let env = env().await;
    let mut o = Order::new();
    o.create("team", None, json!({"t:Team": {"name": "x"}}));
    let team = env.admin.order(&o).await.unwrap().created["team"];
    // t:Team.leader is rights-relevant (the path applicant.team.leader runs over it). Writing data
    // never grants rights: write on the team and read on the person suffice to set the leader,
    // and to remove it again
    let (w, cw) = env.person("writer", &[]).await;
    env.admin.assign("t:team-writer", w).await.unwrap();
    env.admin.assign("t:read-persons", w).await.unwrap();
    let mut o = Order::new();
    o.link("t:Team.leader", team, w);
    let link = cw.order(&o).await.expect("write on the team is enough").links[0];
    let mut o = Order::new();
    o.unlink("t:Team.leader", link);
    assert!(cw.order(&o).await.is_ok());
    // without write on the team it is refused (read on the person alone is not enough)
    let (n, cn) = env.person("none", &[]).await;
    env.admin.assign("t:read-persons", n).await.unwrap();
    let mut o = Order::new();
    o.link("t:Team.leader", team, n);
    assert!(cn.order(&o).await.is_err(), "read on both sides is not enough");
    // a reference that is a datum of both ends (`@mutual`): write on both objects
    let (pw, cpw) = env.person("pw", &[]).await;
    env.admin.assign("t:person-writer", pw).await.unwrap();
    let mut o = Order::new();
    o.link("t:Team.mascot", team, pw);
    assert!(cpw.order(&o).await.is_err(), "write on the person alone is not enough for a mutual reference");
    assert!(cw.order(&o).await.is_err(), "write on the team alone is not enough for a mutual reference");
    let link = env.admin.order(&o).await.unwrap().links[0];
    let mut o = Order::new();
    o.unlink("t:Team.mascot", link);
    assert!(cpw.order(&o).await.is_err(), "unlinking a mutual reference needs write on both ends");
    assert!(env.admin.order(&o).await.is_ok());
    // the person is a lookup end of the leader: write on the person does not set the leader
    let mut o = Order::new();
    o.link("t:Team.leader", team, pw);
    assert!(cpw.order(&o).await.is_err(), "write on the lookup end is not enough");
    // group memberships still need the right to grant rights
    let g = env.group("club", None).await;
    let (mw, cmw) = env.person("mw", &[]).await;
    env.admin.assign("t:member-writer", mw).await.unwrap();
    let mut o = Order::new();
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", g).link("base:GroupMembership.member", "m", mw);
    let e = cmw.order(&o).await.unwrap_err();
    assert!(format!("{e}").contains("grant"), "{e}");
}

#[tokio::test]
async fn deleting_keeps_references_and_takes_parts_along() {
    let env = env().await;
    let acc = env.accounts().await;
    let mut o = Order::new();
    env.journal(&mut o, 7, "2026-02-03", acc);
    let r = env.admin.order(&o).await.unwrap();
    let (e, line) = (r.created["e7"], r.created["e7-debit"]);
    // deleting an account that a line still points at is refused
    let mut o = Order::new();
    o.delete(acc.0);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("object.referenced"));
    // deleting the whole deletes its parts; their references stay
    let mut o = Order::new();
    o.delete(e);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(line, None).await.unwrap_err().status(), Some(404));
    let open: i64 = {
        let c = env.store.client().await.unwrap();
        let t = env.store.model.ref_def("fibu:JournalLine.account").unwrap().clone();
        c.query_one(&format!("SELECT count(*) FROM {} WHERE a_id=$1 AND valid_to IS NULL", i3cm_store::schema::ref_table(&t)), &[&line])
            .await
            .unwrap()
            .get(0)
    };
    assert_eq!(open, 1, "references of deleted objects stay");
    // a reference held by a deleted object does not protect its target: the account can go
    let mut o = Order::new();
    o.delete(acc.0);
    env.admin.order(&o).await.unwrap();
}

/// Rights act only from rooms: a profile right with a condition (`when`, also one starting with
/// `_room`) or a minus sign refuses the package (`module.conditions_unsupported`).
#[test]
fn conditions_and_minus_rights_are_refused() {
    let with = |when: Option<&str>, sign: &str| {
        let mut m = test_model().catalog.clone();
        let mut r = json!({"sign": sign, "art": ["read"], "types": ["t:LeaveRequest"], "room": "root"});
        if let Some(w) = when {
            r["when"] = json!(w);
        }
        m.modules.last_mut().unwrap().profiles.push(serde_json::from_value(json!({"name": "t:x", "rights": [r]})).unwrap());
        Model::new(m).err().map(|e| e.error_id)
    };
    assert_eq!(with(None, "+"), None);
    assert_eq!(with(None, "block"), None);
    assert_eq!(with(Some("applicant.team.leader = %me"), "+").as_deref(), Some("module.conditions_unsupported"));
    assert_eq!(with(Some("_room.roomProject.projectMembers = %me"), "+").as_deref(), Some("module.conditions_unsupported"));
    assert_eq!(with(Some("status = 'done'"), "block").as_deref(), Some("module.conditions_unsupported"));
    assert_eq!(with(None, "-").as_deref(), Some("module.conditions_unsupported"));
}

#[tokio::test]
async fn view_filter_due_and_mine() {
    let env = env().await;
    let (me, cme) = env.person("worker", &[]).await;
    let team = env.group("team", None).await;
    env.add_member(team, me).await;
    let mut o = Order::new();
    let tasks = [
        ("past-mine", "2020-01-01T00:00:00Z", "open", true),
        ("future-mine", "2099-01-01T00:00:00Z", "open", true),
        ("past-done", "2020-01-01T00:00:00Z", "done", true),
        ("past-other", "2020-01-01T00:00:00Z", "open", false),
    ];
    for (k, due, st, mine) in tasks {
        o.create(k, None, json!({"sample:Task": {"subject": k, "due": due, "status": st}}));
        if mine {
            o.link("sample:Task.assignees", k, me);
        }
    }
    o.create("via-group", None, json!({"sample:Task": {"subject": "via-group", "due": "2020-01-02T00:00:00Z", "status": "open"}}));
    o.link("sample:Task.assignees", "via-group", team);
    env.admin.order(&o).await.unwrap();
    env.admin.assign("base:reader", me).await.unwrap();
    let kids = cme.aspect_children("t:due-mine", "").await.unwrap();
    let mut names: Vec<String> = kids.iter().map(|n| n.display_name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["past-mine".to_string(), "via-group".to_string()]);
    // bad filters are rejected when the catalog is loaded
    let mut c = test_model().catalog.clone();
    c.modules.last_mut().unwrap().aspects[1].entry.filter = Some("subject.length() > 3".into());
    assert_eq!(Model::new(c).err().map(|e| e.error_id).as_deref(), Some("path.bad_filter"));
}

#[tokio::test]
async fn write_through_views() {
    let env = env().await;
    let mut o = Order::new();
    o.create("m", None, json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00Z", "sender": "anna@example.org", "subject": "Angebot"}}));
    let m = env.admin.order(&o).await.unwrap().created["m"];
    env.admin.put_text(m, "sample:mail.md", "# Hallo").await.unwrap();
    env.admin.put_content(m, b"From: anna".to_vec(), "message/rfc822", None).await.unwrap();
    let node = format!("o:{m}");
    // text and content
    env.admin.put_aspect_file("t:mail-drop", &node, "mail.md", b"# Neu".to_vec()).await.unwrap();
    assert_eq!(env.admin.aspect_file("t:mail-drop", &node, "mail.md").await.unwrap(), b"# Neu");
    env.admin.put_aspect_file("t:mail-drop", &node, "mail.eml", b"From: ben".to_vec()).await.unwrap();
    assert_eq!(env.admin.get_content(m).await.unwrap(), b"From: ben");
    // attributes in the front matter of the index
    let idx = env.admin.aspect_index("t:mail-drop", &node, None).await.unwrap();
    let changed = idx.replace("\"subject\": \"Angebot\"", "x").replace("subject: \"Angebot\"", "subject: \"Auftrag\"");
    assert_ne!(idx, changed);
    env.admin.put_aspect_index("t:mail-drop", &node, &changed).await.unwrap();
    assert_eq!(
        env.admin.get_object(m, None).await.unwrap().parts.iter().find(|t| t.type_name == "sample:Mail").unwrap().attributes["subject"],
        json!("Auftrag")
    );
    // an invalid value fails as a whole, nothing is stored
    let bad = changed.replace("receivedAt: \"", "receivedAt: \"x");
    assert!(env.admin.put_aspect_index("t:mail-drop", &node, &bad).await.is_err());
    // the body (references) is not writable
    assert_eq!(
        env.admin.put_aspect_index("t:mail-drop", &node, &format!("{changed}\n- [[/x|y]]\n")).await.unwrap_err().error_id(),
        Some("index.body_readonly")
    );
    // a new file in the folder becomes an attachment
    env.admin.drop_file("t:mail-drop", &format!("f:{m}:attachments"), "neu.pdf", b"%PDF-9".to_vec()).await.unwrap();
    let atts = env.admin.aspect_children("t:mail-drop", &format!("f:{m}:attachments")).await.unwrap();
    assert_eq!(atts.len(), 1);
    // without write right: denied
    let (_p, cp) = env.person("reader", &[]).await;
    env.admin.assign("base:reader", _p).await.unwrap();
    assert!(cp.put_aspect_file("t:mail-drop", &node, "mail.md", b"x".to_vec()).await.is_err());
}

#[tokio::test]
async fn sed_in_place_is_one_order() {
    let env = env().await;
    let mut o = Order::new();
    o.create(
        "m1",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00Z", "sender": "anna@example.org", "subject": "Angebot"}}),
    );
    o.create(
        "m2",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-24T09:15:00Z", "sender": "ben@example.org", "subject": "Hi there"}}),
    );
    let r = env.admin.order(&o).await.unwrap();
    let (m1, m2) = (r.created["m1"], r.created["m2"]);
    for m in [m1, m2] {
        env.admin.put_text(m, "sample:mail.md", "# Hallo Welt").await.unwrap();
    }
    let ls = env.admin.tool_exec("/", &["ls", &format!("/_id/{m1}")]).await.unwrap();
    assert!(ls["stdout"].as_str().unwrap().contains("mail.md"), "{ls}");
    // two text files: one order, both changed
    let res = env
        .admin
        .tool_exec("/", &["sed", "-i", "s/Hallo/Hi/", &format!("/_id/{m1}/mail.md"), &format!("/_id/{m2}/mail.md")])
        .await
        .unwrap();
    assert_eq!(res["status"], json!(0), "{res}");
    for m in [m1, m2] {
        assert_eq!(env.admin.get_text(m, "sample:mail.md").await.unwrap(), "# Hi Welt");
    }
    // a text plus an index whose body would change: rejected as a whole, nothing written
    let res = env.admin.tool_exec("/", &["sed", "-i", "s/Hi/Ho/", &format!("/_id/{m1}/mail.md"), &format!("/_id/{m2}.md")]).await.unwrap();
    assert_ne!(res["status"], json!(0), "{res}");
    assert_eq!(env.admin.get_text(m1, "sample:mail.md").await.unwrap(), "# Hi Welt");
    // without -i: output only
    let res = env.admin.tool_exec("/", &["sed", "s/Hi/Ho/", &format!("/_id/{m1}/mail.md")]).await.unwrap();
    assert_eq!(res["stdout"], json!("# Ho Welt"));
}

#[tokio::test]
async fn self_description_version_and_paths() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    for p in ["/", "/guide/agents", "/openapi.json", "/skill.zip", "/v1/version"] {
        let r = http.get(format!("{base}{p}")).send().await.unwrap();
        assert!(r.status().is_success(), "{p}: {}", r.status());
    }
    let api: Value = http.get(format!("{base}/openapi.json")).send().await.unwrap().json().await.unwrap();
    assert!(api["paths"]["/v1/aspects/{a}/path"]["get"].is_object());
    // path of a mail in the mailbox: day group, then the mail
    let mut o = Order::new();
    o.create("m", None, json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00Z", "sender": "anna@example.org", "subject": "Angebot"}}));
    let m = env.admin.order(&o).await.unwrap().created["m"];
    let chain: Value = env.admin.get_q_value("/aspects/sample:mailbox/path", &[("node", &format!("o:{m}"))]).await.unwrap();
    let nodes: Vec<&str> = chain.as_array().unwrap().iter().map(|n| n["node"].as_str().unwrap()).collect();
    assert_eq!(nodes, vec!["g:2026-11-24".to_string(), format!("o:{m}")]);
}

/// Requests refused before an endpoint answer in the error format with an id and a hint; the
/// type listing names the types of the active modules.
#[tokio::test]
async fn refused_requests_are_json_and_types_are_listed() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    for (path, status, id) in [("/v1/objects/xyz", 400, "request.invalid"), ("/v1/nothing-here", 404, "request.unknown_path")] {
        let r = http.get(format!("{base}{path}")).bearer_auth(&env.init.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), status, "{path}");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error_id"], json!(id), "{path}: {v}");
        assert!(v["hint"].as_str().is_some_and(|h| !h.is_empty()), "{path}: {v}");
    }
    let r = http.delete(format!("{base}/v1/rooms")).bearer_auth(&env.init.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 405);
    assert!(r.headers().get("allow").is_some_and(|a| a.to_str().unwrap().contains("GET")), "405 keeps its Allow header: {:?}", r.headers());
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], json!("request.method_not_allowed"));
    // a body that is not the expected JSON
    let r = http
        .post(format!("{base}/v1/objects"))
        .bearer_auth(&env.init.token)
        .header("Content-Type", "application/json")
        .body("{\"types\": 3}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], json!("request.invalid"));
    let types: Value = http.get(format!("{base}/v1/types")).bearer_auth(&env.init.token).send().await.unwrap().json().await.unwrap();
    let person = types.as_array().unwrap().iter().find(|t| t["type"] == json!("base:Person")).expect("base:Person listed");
    assert!(person["attributes"].is_object());
    let one: Value =
        http.get(format!("{base}/v1/types/base:Person")).bearer_auth(&env.init.token).send().await.unwrap().json().await.unwrap();
    assert_eq!(one["type"]["name"], json!("base:Person"));
    // references only of active modules, ending at types of active modules
    let listed: std::collections::BTreeSet<&str> = types.as_array().unwrap().iter().filter_map(|t| t["type"].as_str()).collect();
    let ns = |n: &str| n.split(':').next().unwrap().to_string();
    let active: std::collections::BTreeSet<String> = listed.iter().map(|t| ns(t)).collect();
    for r in one["references"].as_array().unwrap() {
        for end in [r["name"].as_str().unwrap(), r["holder"]["type"].as_str().unwrap(), r["target"]["type"].as_str().unwrap()] {
            assert!(end == "*" || active.contains(&ns(end)), "reference of an inactive module listed: {r}");
        }
    }
    let r = http.get(format!("{base}/v1/types/x:Nothing")).bearer_auth(&env.init.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], json!("type.unknown"));
    let locks: Value = http.get(format!("{base}/v1/locks")).bearer_auth(&env.init.token).send().await.unwrap().json().await.unwrap();
    assert!(locks["locks"].is_array(), "{locks}");
}

#[tokio::test]
async fn unused_tokens_lapse() {
    let env = env().await;
    let (p, cp) = env.person("idle", &[]).await;
    assert!(cp.me().await.is_ok());
    let c = env.store.client().await.unwrap();
    c.execute(
        "INSERT INTO token_use (tenant_id, object_id, last_used) SELECT tenant_id, object_id, now() - interval '91 days' FROM token_hash WHERE account=$1 AND kind='token' \
         ON CONFLICT (tenant_id, object_id) DO UPDATE SET last_used=EXCLUDED.last_used",
        &[&p],
    ).await.unwrap();
    assert_eq!(cp.me().await.unwrap_err().error_id(), Some("auth.unused_token"));
}

#[tokio::test]
async fn structure_content_and_texts_in_one_order() {
    let env = env().await;
    let mut o = Order::new();
    o.create("d", None, json!({"sample:Document": {"title": "Notes"}}));
    o.content("d", b"hello world", "text/plain", Some("notes.txt"));
    o.text("d", "sample:plain", "hello world");
    let d = env.admin.order(&o).await.unwrap().created["d"];
    assert_eq!(env.admin.get_content(d).await.unwrap(), b"hello world".to_vec());
    assert_eq!(env.admin.get_text(d, "sample:plain").await.unwrap(), "hello world");

    // all or nothing: a bad text type rolls back the object and its content
    let before = env.admin.list("sample:Document", &ListQuery::default()).await.unwrap().len();
    let mut o = Order::new();
    o.create("e", None, json!({"sample:Document": {"title": "Broken"}}));
    o.content("e", b"x", "text/plain", None);
    o.text("e", "sample:nope", "x");
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("text.unknown_type"));
    assert_eq!(env.admin.list("sample:Document", &ListQuery::default()).await.unwrap().len(), before);

    let mut o = Order::new();
    o.ops.push(json!({"op": "content", "id": d.to_string(), "mediaType": "text/plain", "base64": "%%%"}));
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("content.bad_base64"));
}

#[tokio::test]
async fn deactivated_accounts_cannot_act() {
    let env = env().await;
    let (lea_id, lea) = env.person("lea-off", &[]).await;
    lea.me().await.unwrap();
    let mut o = Order::new();
    o.update(lea_id, json!({"base:PersonAccount": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    let e = lea.me().await.unwrap_err();
    assert_eq!((e.status(), e.error_id()), (Some(401), Some("auth.account_inactive")));
    let mut o = Order::new();
    o.update(lea_id, json!({"base:PersonAccount": {"deactivated": false}}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(lea.me().await.unwrap().id, lea_id, "reactivated: the same token works again");
}

#[tokio::test]
async fn the_last_admin_is_protected() {
    let env = env().await;
    let admin = env.init.admin_account;
    let admins = env.init.admin_group;
    let last = |e: i3cm_client::ClientError| assert_eq!(e.error_id(), Some("tenant.last_admin"), "{e:?}");
    // deactivating, deleting the account, deleting the group, ending the membership: all refused
    let mut o = Order::new();
    o.update(admin, json!({"base:PersonAccount": {"deactivated": true}}));
    last(env.admin.order(&o).await.unwrap_err());
    let mut o = Order::new();
    o.delete(admin);
    last(env.admin.order(&o).await.unwrap_err());
    let mut o = Order::new();
    o.delete(admins);
    last(env.admin.order(&o).await.unwrap_err());
    let membership = env
        .store
        .client()
        .await
        .unwrap()
        .query_one(
            "SELECT m.a_id FROM r_base_groupmembership_member m WHERE m.tenant_id=$1 AND m.b_id=$2 AND m.valid_to IS NULL",
            &[&env.init.tenant, &admin],
        )
        .await
        .unwrap()
        .get::<_, Uuid>(0);
    let mut o = Order::new();
    o.delete(membership);
    last(env.admin.order(&o).await.unwrap_err());
    // removing the guardian profile of the group: refused
    let a = env.admin.assignments(Some(admins)).await.unwrap();
    let id: Uuid = serde_json::from_value(a.iter().find(|x| x["profile"] == "base:admin").unwrap()["id"].clone()).unwrap();
    last(env.admin.unassign(id).await.unwrap_err());
    env.admin.me().await.unwrap();
    // with a second administrator the first may step down
    let (bob_id, bob) = env.person("bob-admin", &[admins]).await;
    let mut o = Order::new();
    o.update(admin, json!({"base:PersonAccount": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.me().await.unwrap_err().error_id(), Some("auth.account_inactive"));
    // now bob is the last one: he cannot deactivate himself
    let mut o = Order::new();
    o.update(bob_id, json!({"base:PersonAccount": {"deactivated": true}}));
    last(bob.order(&o).await.unwrap_err());
    // an order on other objects is not affected
    let g = bob.order(Order::new().create("g", None, json!({"base:Group": {"name": "plain"}}))).await.unwrap().created["g"];
    bob.order(Order::new().delete(g)).await.unwrap();
}

#[tokio::test]
async fn concurrent_orders_cannot_remove_both_last_admins() {
    let env = env().await;
    let admins = env.init.admin_group;
    let (bob_id, _bob) = env.person("bob-race", &[admins]).await;
    let off = |id: Uuid| {
        let mut o = Order::new();
        o.update(id, json!({"base:PersonAccount": {"deactivated": true}}));
        o
    };
    let (o1, o2) = (off(env.init.admin_account), off(bob_id));
    let (a, b) = tokio::join!(env.admin.order(&o1), env.admin.order(&o2));
    let ok = [a.is_ok(), b.is_ok()].iter().filter(|x| **x).count();
    assert_eq!(ok, 1, "exactly one of two concurrent removals may commit: {a:?} {b:?}");
    let err = if a.is_err() { a.unwrap_err() } else { b.unwrap_err() };
    assert!(matches!(err.error_id(), Some("tenant.last_admin") | Some("auth.account_inactive")), "{err:?}");
}

#[tokio::test]
async fn attaching_an_account_type_cannot_deactivate_the_last_admin() {
    let env = env().await;
    let mut o = Order::new();
    o.attach(env.init.admin_account, "base:AgentAccount", json!({"deactivated": true}));
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("tenant.last_admin"), "{e:?}");
    env.admin.me().await.unwrap();
}

// ---- uploads, file store, idempotency ----

fn sha_hex(b: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(b))
}

async fn http_get(env: &Env, path: &str, range: Option<&str>) -> (u16, reqwest::header::HeaderMap, Vec<u8>) {
    let mut r = reqwest::Client::new().get(format!("{}/v1{}", env.admin.base_url(), path)).bearer_auth(&env.init.token);
    if let Some(x) = range {
        r = r.header("range", x);
    }
    let resp = r.send().await.unwrap();
    let st = resp.status().as_u16();
    let h = resp.headers().clone();
    (st, h, resp.bytes().await.unwrap().to_vec())
}

/// An upload token of a client: (url, token).
async fn up_token(c: &Client) -> (String, String) {
    let t = c.upload_token().await.unwrap();
    (t["url"].as_str().unwrap().to_string(), t["token"].as_str().unwrap().to_string())
}

/// A request to the upload endpoint with a token: status and JSON body.
async fn up_req(m: reqwest::Method, url: &str, token: &str, body: Option<Vec<u8>>, json_body: Option<Value>) -> (u16, Value) {
    let mut r = reqwest::Client::new().request(m, url).header("authorization", format!("Upload {token}"));
    if let Some(b) = body {
        r = r.body(b);
    }
    if let Some(j) = json_body {
        r = r.json(&j);
    }
    let resp = r.send().await.unwrap();
    let st = resp.status().as_u16();
    (st, resp.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn upload_in_parts_with_a_repeated_part_and_range_download() {
    let env = env().await;
    // 3 parts, the last one shorter: 1 MiB + 1 MiB + 12345 bytes
    let data: Vec<u8> = (0..(2 * (1 << 20) + 12345)).map(|i: usize| (i * 31 % 251) as u8).collect();
    let sha = sha_hex(&data);
    let (url, tok) = up_token(&env.admin).await;
    let (st, s) = up_req(reqwest::Method::POST, &format!("{url}/sessions"), &tok, None, None).await;
    assert_eq!(st, 200, "{s}");
    let sid = s["id"].as_str().unwrap().to_string();
    let part = |n: usize| format!("{url}/sessions/{sid}/parts/{n}");
    let parts: Vec<&[u8]> = data.chunks(1 << 20).collect();
    assert_eq!(up_req(reqwest::Method::PUT, &part(2), &tok, Some(parts[1].to_vec()), None).await.0, 200);
    assert_eq!(up_req(reqwest::Method::PUT, &part(1), &tok, Some(parts[0].to_vec()), None).await.0, 200);
    // sending a part again with the same bytes changes nothing; other bytes are refused
    assert_eq!(up_req(reqwest::Method::PUT, &part(1), &tok, Some(parts[0].to_vec()), None).await.0, 200);
    let (st, e) = up_req(reqwest::Method::PUT, &part(1), &tok, Some(b"wrong".to_vec()), None).await;
    assert_eq!((st, e["error_id"].as_str()), (409, Some("upload.part_conflict")), "{e}");
    let (_, info) = up_req(reqwest::Method::GET, &format!("{url}/sessions/{sid}"), &tok, None, None).await;
    assert_eq!(info["parts"].as_array().unwrap().len(), 2, "{info}");
    assert_eq!(info["bytes"], 2 << 20, "{info}");
    // completing with the number of parts names the missing one
    let (st, e) = up_req(reqwest::Method::POST, &format!("{url}/sessions/{sid}/complete"), &tok, None, Some(json!({"parts": 3}))).await;
    assert_eq!((st, e["error_id"].as_str()), (400, Some("upload.incomplete")), "{e}");
    // a checksum catches the missing last part, and the session stays open
    let (_, e) = up_req(reqwest::Method::POST, &format!("{url}/sessions/{sid}/complete"), &tok, None, Some(json!({"sha256": sha}))).await;
    assert_eq!(e["error_id"].as_str(), Some("upload.checksum_mismatch"), "{e}");
    assert_eq!(up_req(reqwest::Method::PUT, &part(3), &tok, Some(parts[2].to_vec()), None).await.0, 200);
    let (st, done) =
        up_req(reqwest::Method::POST, &format!("{url}/sessions/{sid}/complete"), &tok, None, Some(json!({"parts": 3, "sha256": sha})))
            .await;
    assert_eq!(st, 200, "{done}");
    assert_eq!(done["sha256"], sha);
    assert_eq!(done["size"], data.len());
    let ticket = done["ticket"].as_str().unwrap().to_string();
    assert!(ticket.starts_with("tk_"));
    // the session is gone once completed
    let (st, _) = up_req(reqwest::Method::GET, &format!("{url}/sessions/{sid}"), &tok, None, None).await;
    assert_eq!(st, 404);

    let mut o = Order::new();
    o.create("d", None, json!({"sample:Document": {"title": "Big"}}));
    o.content_ticket("d", &ticket, "application/octet-stream", Some("big.bin"));
    let r = env.admin.order(&o).await.unwrap();
    assert!(r.warnings.is_empty());
    let d = r.created["d"];
    let back = env.admin.get_content(d).await.unwrap();
    assert_eq!(sha_hex(&back), sha);
    // stored as a file of the tenant in the file store, not in the database
    let f = env.store.blob_file(env.init.tenant, &sha, data.len() as i64).unwrap();
    assert!(f.starts_with(env.store.files().unwrap().root().join("blobs").join(env.init.tenant.to_string())), "{f:?}");
    let c = env.store.client().await.unwrap();
    let in_db: i64 = c.query_one("SELECT count(*) FROM blob WHERE sha256=$1", &[&sha]).await.unwrap().get(0);
    assert_eq!(in_db, 0);

    // ranges
    let (st, h, body) = http_get(&env, &format!("/objects/{d}/content"), Some("bytes=10-19")).await;
    assert_eq!(st, 206);
    assert_eq!(body, data[10..20].to_vec());
    assert_eq!(h["content-range"], format!("bytes 10-19/{}", data.len()));
    assert_eq!(h["accept-ranges"], "bytes");
    let (st, _, body) = http_get(&env, &format!("/objects/{d}/content"), Some("bytes=-100")).await;
    assert_eq!(st, 206);
    assert_eq!(body, data[data.len() - 100..].to_vec());
    let (st, _, body) = http_get(&env, &format!("/objects/{d}/content"), Some(&format!("bytes={}-", (1 << 20) - 5))).await;
    assert_eq!(st, 206);
    assert_eq!(body, data[(1 << 20) - 5..].to_vec());
    let (st, _, _) = http_get(&env, &format!("/objects/{d}/content"), Some(&format!("bytes={}-", data.len() + 5))).await;
    assert_eq!(st, 416);

    // the ticket is used up
    let mut o = Order::new();
    o.content_ticket(d, &ticket, "application/octet-stream", None);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("ticket.invalid"));
}

#[tokio::test]
async fn upload_rules_foreign_expired_checksum_and_sweep() {
    let store = Store::connect(&db_url(), test_model(), 16).await.unwrap().with_files(&data_dir()).unwrap().with_upload_ttl(1).unwrap();
    let env = env_with(store).await;
    let (_, lea) = env.person("lea-up", &[]).await;
    let mut o = Order::new();
    o.create("d", None, json!({"sample:Document": {"title": "Doc"}}));
    let d = env.admin.order(&o).await.unwrap().created["d"];

    // a ticket is attached by whoever holds it: another account's works, the rights on the object decide
    let theirs = lea.upload(b"from lea").await.unwrap();
    let mut o = Order::new();
    o.content_ticket(d, &theirs, "text/plain", None);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_content(d).await.unwrap(), b"from lea");

    // a wrong checksum fails the upload
    let (url, tok) = up_token(&env.admin).await;
    let (st, e) = up_req(
        reqwest::Method::POST,
        &format!("{url}?single=1&sha256={}", sha_hex(b"expected")),
        &tok,
        Some(b"something else".to_vec()),
        None,
    )
    .await;
    assert_eq!((st, e["error_id"].as_str()), (400, Some("upload.checksum_mismatch")), "{e}");

    // a session is not a ticket; a made up ticket is not one either
    let mut o = Order::new();
    o.content_ticket(d, "tk_made-up", "text/plain", None);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("ticket.invalid"));

    // expiry: after the time to live a ticket is refused, and the sweep removes it
    let late = env.admin.upload(b"too late").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let mut o = Order::new();
    o.content_ticket(d, &late, "text/plain", None);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("ticket.invalid"));
    env.store.sweep().await.unwrap();
    let c = env.store.client().await.unwrap();
    let n: i64 =
        c.query_one("SELECT count(*) FROM pickup WHERE tenant_id=$1 AND expires_at <= now()", &[&env.init.tenant]).await.unwrap().get(0);
    assert_eq!(n, 0, "expired tickets are swept");
}

/// Hints name the rule the code checks (numbers and fields), not a different one.
#[tokio::test]
async fn hints_agree_with_the_rules() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let hint = |v: &Value| v["hint"].as_str().unwrap_or_default().to_string();
    // a key of 256 characters is too long: the hint states the range the check uses
    let r = http
        .post(format!("{base}/v1/orders"))
        .bearer_auth(&env.init.token)
        .header("idempotency-key", "k".repeat(256))
        .json(&json!({"ops": []}))
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error_id"], json!("idempotency.bad_key"), "{v}");
    assert!(hint(&v).contains("1 to 255"), "{v}");
    // only visible ASCII: a space inside the key is refused as well
    let r = http
        .post(format!("{base}/v1/orders"))
        .bearer_auth(&env.init.token)
        .header("idempotency-key", "two words")
        .json(&json!({"ops": []}))
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error_id"], json!("idempotency.bad_key"), "{v}");
    // unlink without reference and end: the hint names the two forms with their fields
    let r = http
        .post(format!("{base}/v1/orders"))
        .bearer_auth(&env.init.token)
        .json(&json!({"ops": [{"op": "unlink", "id": Uuid::new_v4().to_string()}]}))
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error_id"], json!("order.unlink_form"), "{v}");
    assert!(hint(&v).contains("`end`") && hint(&v).contains("`reference`") && !hint(&v).contains(" to"), "{v}");
    // a broken open request: the hint names the fields the body takes, not a size
    let tk = env.admin.upload_token().await.unwrap();
    let r = http
        .post(format!("{}/sessions/x/complete", tk["url"].as_str().unwrap()))
        .header("authorization", format!("Upload {}", tk["token"].as_str().unwrap()))
        .header("Content-Type", "application/json")
        .body("{broken")
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error_id"], json!("upload.bad_request"), "{v}");
    assert!(hint(&v).contains("sha256") && !hint(&v).contains("size"), "{v}");
}

#[tokio::test]
async fn idempotent_orders_write_once() {
    let env = env().await;
    let before = env.admin.list("sample:Document", &ListQuery::default()).await.unwrap().len();
    let mut o = Order::new();
    o.create("d", None, json!({"sample:Document": {"title": "Once"}}));
    let key = Uuid::new_v4().to_string();
    let a = env.admin.order_with_key(&o, &key).await.unwrap();
    let b = env.admin.order_with_key(&o, &key).await.unwrap();
    assert_eq!(a.txn, b.txn);
    assert_eq!(a.created, b.created);
    assert_eq!(env.admin.list("sample:Document", &ListQuery::default()).await.unwrap().len(), before + 1);
    // the repeat is marked
    let resp = reqwest::Client::new()
        .post(format!("{}/v1/orders", env.admin.base_url()))
        .bearer_auth(&env.init.token)
        .header("idempotency-key", &key)
        .json(&serde_json::to_value(&o).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.headers()["idempotent-replay"], "true");
    // same key, other body
    let mut o2 = Order::new();
    o2.create("d", None, json!({"sample:Document": {"title": "Other"}}));
    let e = env.admin.order_with_key(&o2, &key).await.unwrap_err();
    assert_eq!(e.status(), Some(409));
    assert_eq!(e.error_id(), Some("idempotency.conflict"));
    // a failed order does not keep its key: fixing the order and retrying with the key works
    let mut bad = Order::new();
    bad.create("x", None, json!({"sample:Document": {"title": "X"}})).text("x", "sample:nope", "x");
    let k2 = Uuid::new_v4().to_string();
    assert!(env.admin.order_with_key(&bad, &k2).await.is_err());
    assert!(env.admin.order_with_key(&bad, &k2).await.is_err());
}

#[tokio::test]
async fn inline_content_is_limited_and_marked_deprecated() {
    let env = env().await;
    let mut o = Order::new();
    o.create("d", None, json!({"sample:Document": {"title": "Small"}}));
    o.content("d", b"small", "text/plain", None);
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!(r.warnings[0]["warning"], "content.inline_deprecated");
    let big = vec![7u8; (1 << 20) + 1];
    let mut o = Order::new();
    o.content(r.created["d"], &big, "application/octet-stream", None);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("content.inline_too_large"));
}

#[tokio::test]
async fn migrate_blobs_moves_database_content_to_files() {
    // content written by a server without a data directory stays in the database
    let plain = env_with(Store::connect(&db_url(), test_model(), 4).await.unwrap()).await;
    let mut o = Order::new();
    o.create("d", None, json!({"sample:Document": {"title": "Old"}}));
    o.content("d", b"old bytes in the database", "text/plain", None);
    let d = plain.admin.order(&o).await.unwrap().created["d"];
    let sha = sha_hex(b"old bytes in the database");
    let c = plain.store.client().await.unwrap();
    let n: i64 = c.query_one("SELECT count(*) FROM blob WHERE sha256=$1", &[&sha]).await.unwrap().get(0);
    assert_eq!(n, 1);
    // a server with a data directory still reads it from the database
    let dir = data_dir();
    let with = plain.store.clone().with_files(&dir).unwrap();
    let ctx = with.ctx(plain.init.tenant, plain.init.admin_account).await.unwrap();
    assert_eq!(with.get_content(&ctx, d).await.unwrap().0, b"old bytes in the database");
    // after the migration it reads the file, and the database holds no blob any more
    assert!(with.migrate_blobs().await.unwrap() >= 1);
    let n: i64 = c.query_one("SELECT count(*) FROM blob", &[]).await.unwrap().get(0);
    assert_eq!(n, 0);
    assert!(with.files().unwrap().has(&sha));
    assert_eq!(with.get_content(&ctx, d).await.unwrap().0, b"old bytes in the database");
}

#[tokio::test]
async fn upload_limits_hold_under_concurrent_requests() {
    let env = env().await;
    let (_, lea) = env.person("lea-many", &[]).await;
    // 12 sessions at once with one token: exactly the uploads a token may run succeed
    let (url, tok) = up_token(&lea).await;
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let (url, tok) = (url.clone(), tok.clone());
            tokio::spawn(async move { up_req(reqwest::Method::POST, &format!("{url}/sessions"), &tok, None, None).await })
        })
        .collect();
    let (mut ok, mut refused) = (0, 0);
    for t in tasks {
        let (st, v) = t.await.unwrap();
        if st == 200 {
            ok += 1;
        } else {
            assert_eq!((st, v["error_id"].as_str()), (409, Some("upload.too_many")), "{v}");
            refused += 1;
        }
    }
    assert_eq!((ok, refused), (8, 4));
    // another token of the same account is not held back by them
    let (url2, tok2) = up_token(&lea).await;
    assert_eq!(up_req(reqwest::Method::POST, &format!("{url2}/sessions"), &tok2, None, None).await.0, 200);
}

#[tokio::test]
async fn upload_assignment_needs_rights_and_a_commit() {
    let env = env().await;
    let mut o = Order::new();
    o.create("d", None, json!({"sample:Document": {"title": "Theirs"}}));
    let d = env.admin.order(&o).await.unwrap().created["d"];
    let data = b"assigned only by a committed order that may write".to_vec();

    // a dry run takes nothing: the ticket stays usable
    let id = env.admin.upload(&data).await.unwrap();
    let mut o = Order::new().dry_run();
    o.content_ticket(d, &id, "text/plain", None);
    env.admin.order(&o).await.unwrap();

    // an account without write right on the object cannot use a ticket there, and the ticket stays
    // (it cannot read the object either: the object does not exist for it)
    let (_, lea) = env.person("lea-norights", &[]).await;
    let mut o = Order::new();
    o.content_ticket(d, &id, "text/plain", None);
    assert_eq!(lea.order(&o).await.unwrap_err().error_id(), Some("object.not_found"));

    // the real order commits
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_content(d).await.unwrap(), data);

    // bad completions
    let (url, tok) = up_token(&env.admin).await;
    let (_, s) = up_req(reqwest::Method::POST, &format!("{url}/sessions"), &tok, None, None).await;
    let sid = s["id"].as_str().unwrap();
    up_req(reqwest::Method::PUT, &format!("{url}/sessions/{sid}/parts/1"), &tok, Some(b"a".to_vec()), None).await;
    let (_, e) =
        up_req(reqwest::Method::POST, &format!("{url}/sessions/{sid}/complete"), &tok, None, Some(json!({"parts": i32::MAX}))).await;
    assert_eq!(e["error_id"].as_str(), Some("upload.bad_part"), "{e}");
    let (_, e) = up_req(reqwest::Method::PUT, &format!("{url}/sessions/{sid}/parts/0"), &tok, Some(b"a".to_vec()), None).await;
    assert_eq!(e["error_id"].as_str(), Some("upload.bad_part"), "{e}");
    let (st, v) = up_req(reqwest::Method::POST, &format!("{url}/sessions/{sid}/complete"), &tok, None, Some(json!({"parts": 1}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["sha256"], sha_hex(b"a"));
}

/// A failed statement leaves the order's database transaction aborted. When the error was caught
/// and the order went on (module code that catches it), the end does not report success, as the
/// database's silent rollback on COMMIT would: it answers `order.aborted` (400) and nothing of the
/// order stays, with or without a write before, and for a dry run too.
#[tokio::test]
async fn an_order_the_database_aborted_does_not_commit() {
    let env = env().await;
    let (id, _) = env.person("abby", &[]).await;
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let upd: i3cm_store::Op =
        serde_json::from_value(json!({"op": "update", "id": id.to_string(), "types": {"base:Person": {"lastName": "aborted"}}})).unwrap();
    for (write, commit) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut c = ctx.clone();
        let mut s = env.store.begin(&c, &i3cm_store::session::Audit::default()).await.unwrap();
        if write {
            s.apply(&env.store, &mut c, &upd).await.unwrap();
        }
        assert!(s.client().batch_execute("SELECT 1/0").await.is_err());
        let e = s.finish(&env.store, &mut c, commit).await.unwrap_err();
        assert_eq!(
            (e.error_id.as_str(), e.kind),
            ("order.aborted", i3cm_core::ErrorKind::Invalid),
            "write {write}, commit {commit}: {e:?}"
        );
    }
    let cur = env.admin.get_object(id, None).await.unwrap();
    assert_ne!(cur.attr("lastName"), Some(&json!("aborted")));
    // an order without a failed statement commits as before
    let mut c = ctx.clone();
    let mut s = env.store.begin(&c, &i3cm_store::session::Audit::default()).await.unwrap();
    s.apply(&env.store, &mut c, &upd).await.unwrap();
    s.finish(&env.store, &mut c, true).await.unwrap();
    let cur = env.admin.get_object(id, None).await.unwrap();
    assert_eq!(cur.attr("lastName"), Some(&json!("aborted")));
}

/// Versions stay consistent when orders overlap: an order that began earlier but writes later must
/// not close a version that a later order already committed (no row with `valid_to < valid_from`,
/// exactly one open row per part); it is told to repeat instead (`order.retry`).
#[tokio::test]
async fn overlapping_orders_keep_versions_consistent() {
    let env = env().await;
    let (id, _) = env.person("olga", &[]).await;
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let audit = i3cm_store::session::Audit::default();
    let upd = |name: &str| -> i3cm_store::Op {
        serde_json::from_value(json!({"op": "update", "id": id.to_string(), "types": {"base:Person": {"lastName": name}}})).unwrap()
    };
    // A begins first (smaller transaction number) ...
    let mut a = env.store.begin(&ctx, &audit).await.unwrap();
    // ... B begins later, writes and commits while A is still open; it does not wait for A
    let (store, ctx_b, upd_b) = (env.store.clone(), ctx.clone(), upd("from-b"));
    let b = tokio::spawn(async move {
        let mut ctx_b = ctx_b;
        let mut s = store.begin(&ctx_b, &i3cm_store::session::Audit::default()).await.unwrap();
        s.apply(&store, &mut ctx_b, &upd_b).await.unwrap();
        s.finish(&store, &mut ctx_b, true).await.unwrap();
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), b)
        .await
        .expect("B does not wait for an open order that has not touched the object")
        .unwrap();
    // ... then A writes the same object: having written nothing yet, it takes a newer number and
    // goes on; its value is the current one
    let mut ctx_a = ctx.clone();
    a.apply(&env.store, &mut ctx_a, &upd("from-a")).await.unwrap();
    a.finish(&env.store, &mut ctx_a, true).await.unwrap();
    let cur = env.admin.get_object(id, None).await.unwrap();
    assert_eq!(cur.attr("lastName"), Some(&json!("from-a")));
    // an order that already wrote something cannot change its number: it must repeat
    // (a business object: writes to accounts also take the last-admin guard)
    let mut o = Order::new();
    o.create("x", None, json!({"t:LeaveRequest": {"days": 1, "status": "submitted"}}));
    let other = env.admin.order(&o).await.unwrap().created["x"];
    let upd_o: i3cm_store::Op =
        serde_json::from_value(json!({"op": "update", "id": other.to_string(), "types": {"t:LeaveRequest": {"status": "o"}}})).unwrap();
    let mut a2 = env.store.begin(&ctx, &audit).await.unwrap();
    let mut ctx_a2 = ctx.clone();
    a2.apply(&env.store, &mut ctx_a2, &upd_o).await.unwrap();
    let (store, ctx_b, upd_b) = (env.store.clone(), ctx.clone(), upd("from-b2"));
    tokio::spawn(async move {
        let mut ctx_b = ctx_b;
        let mut s = store.begin(&ctx_b, &i3cm_store::session::Audit::default()).await.unwrap();
        s.apply(&store, &mut ctx_b, &upd_b).await.unwrap();
        s.finish(&store, &mut ctx_b, true).await.unwrap();
    })
    .await
    .unwrap();
    let err = a2.apply(&env.store, &mut ctx_a2, &upd("late")).await.unwrap_err();
    assert_eq!(err.error_id, "order.retry");
    a2.abort().await;
    let cur = env.admin.get_object(id, None).await.unwrap();
    assert_eq!(cur.attr("lastName"), Some(&json!("from-b2")));
    let c = env.store.client().await.unwrap();
    for t in ["t_base_person", "object_state", "object_type"] {
        let broken: i64 = c
            .query_one(&format!("SELECT count(*) FROM {t} WHERE object_id=$1 AND valid_to IS NOT NULL AND valid_to < valid_from"), &[&id])
            .await
            .unwrap()
            .get(0);
        assert_eq!(broken, 0, "{t}: a version closed before it began");
    }
    let open: i64 = c.query_one("SELECT count(*) FROM t_base_person WHERE object_id=$1 AND valid_to IS NULL", &[&id]).await.unwrap().get(0);
    assert_eq!(open, 1, "exactly one open person row");
    let dup: i64 = c
        .query_one("SELECT count(*) FROM (SELECT type_name FROM object_type WHERE object_id=$1 AND valid_to IS NULL GROUP BY type_name HAVING count(*) > 1) d", &[&id])
        .await
        .unwrap()
        .get(0);
    assert_eq!(dup, 0, "at most one open entry per type");
    // the version history is ordered: each closed row ends where a later one begins
    let rows = c.query("SELECT valid_from, valid_to FROM t_base_person WHERE object_id=$1 ORDER BY valid_from", &[&id]).await.unwrap();
    for w in rows.windows(2) {
        assert_eq!(w[0].get::<_, Option<i64>>(1), Some(w[1].get::<_, i64>(0)), "person versions form a chain");
    }
}

/// Each tenant counts its committed writing transactions without gaps, in commit order; refused
/// orders and dry runs leave no number behind.
#[tokio::test]
async fn tenant_sequence_is_gap_free_in_commit_order() {
    let env = env().await;
    let (id, _) = env.person("sam", &[]).await;
    let mut dry = Order::new();
    dry.update(id, json!({"base:Person": {"lastName": "dry"}}));
    dry.dry_run = true;
    env.admin.order(&dry).await.unwrap();
    let mut bad = Order::new();
    bad.update(id, json!({"base:Person": {"noSuchAttribute": 1}}));
    assert!(env.admin.order(&bad).await.is_err());
    let mut o = Order::new();
    o.update(id, json!({"base:Person": {"lastName": "sam-2"}}));
    let (r1, r2) = tokio::join!(env.admin.order(&o), env.admin.order(&o));
    r1.unwrap();
    r2.unwrap();
    let c = env.store.client().await.unwrap();
    let missing: i64 =
        c.query_one("SELECT count(*) FROM txn WHERE tenant_id=$1 AND seq IS NULL", &[&env.init.tenant]).await.unwrap().get(0);
    assert_eq!(missing, 0, "every writing transaction of a new tenant has a sequence number");
    let rows = c.query("SELECT seq, id FROM txn WHERE tenant_id=$1 ORDER BY seq", &[&env.init.tenant]).await.unwrap();
    assert!(rows.len() >= 3);
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.get::<_, i64>(0), i as i64 + 1, "gap-free sequence");
    }
    for w in rows.windows(2) {
        assert!(w[0].get::<_, i64>(1) < w[1].get::<_, i64>(1), "transaction numbers follow the sequence");
    }
}

/// An open writing order of one tenant does not hold up writers of another tenant.
#[tokio::test]
async fn write_turns_are_per_tenant() {
    let env = env().await;
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let held = env.store.begin(&ctx, &i3cm_store::session::Audit::default()).await.unwrap();
    let other = env.store.init_tenant(&format!("t-{}", Uuid::new_v4()), "admin").await.unwrap();
    let octx = env.store.ctx(other.tenant, other.admin_account).await.unwrap();
    let mut o = Order::new();
    o.create("g", None, json!({"base:Group": {"name": "elsewhere"}}));
    let mut octx2 = octx.clone();
    let order: i3cm_store::Order = serde_json::from_value(serde_json::to_value(&o).unwrap()).unwrap();
    let done = tokio::time::timeout(std::time::Duration::from_secs(5), env.store.execute(&mut octx2, &order)).await;
    assert!(matches!(done, Ok(Ok(_))), "another tenant writes while the first tenant's turn is held");
    held.abort().await;
}

/// Filters that do not translate or are too complex are rejected when the catalog is loaded; a
/// free query may not follow references beyond one step to %me.
#[test]
fn filter_language_limits() {
    let m = test_model();
    use i3cm_core::paths::{Origin, filter, view_filter};
    assert!(view_filter(&m, "t:LeaveRequest", "applicant.team.leader.lastName = 'x'").is_ok(), "three steps to an attribute");
    assert_eq!(view_filter(&m, "t:LeaveRequest", "applicant.team.leader.leads.name = 'x'").unwrap_err().error_id, "path.too_long");
    let many = (0..33).map(|i| format!("days != {i}")).collect::<Vec<_>>().join(" and ");
    assert_eq!(view_filter(&m, "t:LeaveRequest", &many).unwrap_err().error_id, "filter.too_complex");
    assert_eq!(view_filter(&m, "t:LeaveRequest", "@nope").unwrap_err().error_id, "filter.unknown");
    assert_eq!(view_filter(&m, "t:Team", "@big").unwrap_err().error_id, "filter.wrong_type");
    assert!(view_filter(&m, "t:LeaveRequest", "status in ('a', 'b', 'c')").unwrap().terms() == 1, "`in` is one term");
    assert_eq!(filter(&m, "t:LeaveRequest", "applicant.team.name = 'a'", Origin::Query).unwrap_err().error_id, "query.path_not_allowed");
    assert!(filter(&m, "t:LeaveRequest", "@big", Origin::Query).is_ok(), "a named filter without paths in a query");
    assert_eq!(
        filter(&m, "t:LeaveRequest", "@team-a", Origin::Query).unwrap_err().error_id,
        "query.path_not_allowed",
        "a named filter with a path in a query"
    );
    assert!(view_filter(&m, "t:LeaveRequest", "@team-a").is_ok());
    // a subtype inherits the named filters of its supertype
    assert!(view_filter(&m, "t:SpecialLeave", "@big and reason.exists()").is_ok());
    // joins over all paths together
    let joins = (0..4).map(|i| format!("applicant.team.name = '{i}'")).collect::<Vec<_>>().join(" or ");
    assert_eq!(
        view_filter(&m, "t:LeaveRequest", &joins).unwrap_err().error_id,
        "filter.too_complex",
        "four paths of two steps exceed six joins"
    );
    // a named filter of another module is found by its qualified name only
    assert!(i3cm_core::paths::filter_in(&m, "t:LeaveRequest", "@big", Origin::Catalog, "base", &Default::default()).is_err());
    assert!(i3cm_core::paths::filter_in(&m, "t:LeaveRequest", "@t:big", Origin::Catalog, "base", &Default::default()).is_ok());
    // named filters of inactive modules and their attachable types do not exist
    let off: std::collections::BTreeSet<String> = ["t".to_string()].into();
    assert_eq!(
        i3cm_core::paths::filter_in(&m, "t:LeaveRequest", "@t:big", Origin::Catalog, "t", &off).unwrap_err().error_id,
        "filter.unknown"
    );
}

/// Texts and content in filters, and a file with a fallback: read from the first source present,
/// written always to the first.
#[tokio::test]
async fn texts_content_filters_and_file_fallback() {
    let env = env().await;
    let mut o = Order::new();
    o.create("a", None, json!({"sample:Mail": {"receivedAt": "2026-11-28T10:00:00Z", "sender": "x@example.org", "subject": "a"}}));
    o.create("b", None, json!({"sample:Mail": {"receivedAt": "2026-11-28T10:00:00Z", "sender": "x@example.org", "subject": "b"}}));
    o.content("a", b"From: x\r\n\r\nhi", "message/rfc822", Some("a.eml")).content(
        "b",
        b"From: x\r\n\r\nhi",
        "message/rfc822",
        Some("b.eml"),
    );
    o.text("a", "sample:body.html", "<p>hi</p>").text("b", "sample:mail.md", "# hi");
    let r = env.admin.order(&o).await.unwrap();
    let ids: Vec<Uuid> = env.admin.aspect_children("t:mail-nomd", "").await.unwrap().iter().filter_map(|n| n.id).collect();
    assert_eq!(ids, vec![r.created["a"]], "only the mail without mail.md");
    let node = format!("o:{}", r.created["a"]);
    assert_eq!(env.admin.aspect_file("t:mail-nomd", &node, "mail.md").await.unwrap(), b"<p>hi</p>", "fallback read");
    env.admin.put_aspect_file("t:mail-nomd", &node, "mail.md", b"# written".to_vec()).await.unwrap();
    assert_eq!(env.admin.get_text(r.created["a"], "sample:mail.md").await.unwrap(), "# written", "written to the first source");
    assert_eq!(env.admin.get_text(r.created["a"], "sample:body.html").await.unwrap(), "<p>hi</p>", "fallback unchanged");
    // first source `_content` not there yet: read from the fallback, writing creates the content
    let mut o = Order::new();
    o.create("c", None, json!({"sample:Mail": {"receivedAt": "2026-11-28T10:00:00Z", "sender": "x@example.org", "subject": "c"}}));
    o.text("c", "sample:body.html", "<p>c</p>");
    let c = env.admin.order(&o).await.unwrap().created["c"];
    let cnode = format!("o:{c}");
    assert_eq!(env.admin.aspect_file("t:mail-nomd", &cnode, "mail.eml").await.unwrap(), b"<p>c</p>");
    env.admin.put_aspect_file("t:mail-nomd", &cnode, "mail.eml", b"From: c\r\n\r\nc".to_vec()).await.unwrap();
    assert_eq!(env.admin.get_content(c).await.unwrap(), b"From: c\r\n\r\nc");
    assert_eq!(env.admin.get_text(c, "sample:body.html").await.unwrap(), "<p>c</p>", "fallback unchanged");
    assert_eq!(env.admin.get_object(c, None).await.unwrap().content.unwrap()["mediaType"], "message/rfc822");
    // folders keep their technical name in paths, whatever the language
    let de = env.admin.clone().with_lang("de");
    let kids = de.aspect_children("t:mail-nomd", &format!("o:{}", r.created["a"])).await.unwrap();
    let folder = kids.iter().find(|n| !n.file).expect("attachments folder");
    assert_eq!((folder.name.as_str(), folder.display_name.as_str()), ("attachments", "Anhänge"));
}

/// A right on a supertype covers the supertype part of subtype objects, not the subtype's own
/// part; moving checks remove and place per type of the object.
#[tokio::test]
async fn subtype_rights_and_move_per_type() {
    let env = env().await;
    let mut o = Order::new();
    o.create("s", None, json!({"t:SpecialLeave": {"days": 2, "reason": "x"}}));
    o.create("team", None, json!({"t:Team": {"name": "a"}}));
    o.create("p", None, json!({"base:Person": {"firstName": "P", "lastName": "p"}}));
    o.create("tp", None, json!({"t:Team": {"name": "b"}, "base:Person": {"firstName": "T", "lastName": "p"}}));
    let r = env.admin.order(&o).await.unwrap();
    let (u, cu) = env.person("reader", &[]).await;
    assert!(cu.get_object(r.created["s"], None).await.is_err());
    // a right on the supertype reads the object and its supertype part, not the subtype's own part
    env.admin.assign("t:read-leave", u).await.unwrap();
    let v = cu.get_object(r.created["s"], None).await.unwrap();
    assert_eq!(v.attr("days"), Some(&json!(2)));
    assert!(v.attr("reason").is_none(), "the subtype's own attribute stays hidden");
    assert!(v.has_type("t:SpecialLeave"), "the object shows as of its type");
    let sub = env.rooms["tsub"];
    // move: remove and place per type of the object; a right on the supertype does not move a subtype object
    let (lm, clm) = env.person("leave-mover", &[]).await;
    env.admin.assign("t:leave-mover", lm).await.unwrap();
    let mut o = Order::new();
    o.move_to(r.created["s"], sub);
    assert!(clm.order(&o).await.is_err(), "remove/place on the supertype do not move a subtype object");
    let (sm, csm) = env.person("special-mover", &[]).await;
    env.admin.assign("t:special-mover", sm).await.unwrap();
    csm.order(&o).await.unwrap();
    // a room the reader may not read is not named, not even as `room`
    let v = cu.get_object(r.created["s"], None).await.unwrap();
    assert_eq!((v.room, v.rooms.len()), (None, 0), "the reader reads the object below its room, not the room");
    env.admin.assign("t:team-mover", u).await.unwrap();
    let mut o = Order::new();
    o.move_to(r.created["team"], sub);
    cu.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(r.created["team"], None).await.unwrap().room, Some(sub), "moved");
    assert_eq!(cu.get_object(r.created["team"], None).await.unwrap().room, None, "the mover may not read the room it moved into");
    let mut o = Order::new();
    o.move_to(r.created["p"], sub);
    assert!(cu.order(&o).await.is_err(), "no remove/place on base:Person");
    // the right on one of two types the object has carried since its creation moves it (the
    // transition rule of deleting a whole)
    let mut o = Order::new();
    o.move_to(r.created["tp"], sub);
    cu.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(r.created["tp"], None).await.unwrap().room, Some(sub), "moved");
}

/// Linking a part to a whole in another room moves the part: it needs remove (existing part)
/// and place like a move; a part created in the same order needs create, and write on the whole.
#[tokio::test]
async fn part_of_link_needs_move_rights() {
    let env = env().await;
    let sub = env.rooms["tsub"];
    let mut o = Order::new();
    o.create("m", None, json!({"sample:Mail": {"receivedAt": "2026-11-28T10:00:00Z", "sender": "x@example.org", "subject": "m"}}));
    o.create("m2", Some(sub), json!({"sample:Mail": {"receivedAt": "2026-11-28T10:00:00Z", "sender": "x@example.org", "subject": "m2"}}));
    o.create("a", Some(sub), json!({"sample:MailAttachment": {"filename": "a.pdf"}}));
    o.link("sample:MailAttachment.mail", "a", "m2");
    let r = env.admin.order(&o).await.unwrap();
    let link = r.links[0];
    let (u, cu) = env.person("attacher", &[]).await;
    env.admin.assign("t:attach-sub", u).await.unwrap();
    // an existing part in tsub, linked over to a whole in root: no remove there, no place in root
    let mut o = Order::new();
    o.unlink("sample:MailAttachment.mail", link);
    o.link("sample:MailAttachment.mail", r.created["a"], r.created["m"]);
    assert!(cu.order(&o).await.is_err(), "linking an existing part moves it: remove and place needed");
    // a new part created in tsub: both ends of `@partOf` are data, so linking it needs write on
    // the whole; no place in the whole's rooms, the part comes along into them. Dry runs, so the
    // rest of the test sees the old state
    let mut o = Order::new().dry_run();
    o.create("n", Some(sub), json!({"sample:MailAttachment": {"filename": "n.pdf"}}));
    o.link("sample:MailAttachment.mail", "n", r.created["m"]);
    assert!(cu.order(&o).await.is_err(), "a new part needs write on the whole");
    env.admin.assign("t:write-mail", u).await.unwrap();
    cu.order(&o).await.expect("a part created in the same order needs create and write on the whole, no place");
    // the admin may: the part and its whole share the room afterwards
    let mut o = Order::new();
    o.unlink("sample:MailAttachment.mail", link);
    o.link("sample:MailAttachment.mail", r.created["a"], r.created["m"]);
    env.admin.order(&o).await.unwrap();
    let whole = env.admin.get_object(r.created["m"], None).await.unwrap().room.unwrap();
    assert!(env.admin.get_object(r.created["a"], None).await.unwrap().rooms.contains(&whole));
}

/// Performance of a rights condition with `or`, `not()` and a path of three steps over 100,000
/// requests (1,000 teams of 10 staff): list pages of 50, p95. Run with `--ignored`.
#[tokio::test]
#[ignore]
async fn perf_filter_rights_list() {
    let env = env().await;
    let n_req: i64 = std::env::var("PERF_N").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
    let (lead, cl) = env.person("perf-lead", &[]).await;
    env.admin.assign("t:perf-lead", lead).await.unwrap();
    let m = &env.store.model;
    let tt = |n: &str| i3cm_store::schema::type_table(m.require_type(n).unwrap());
    let rt = |n: &str| i3cm_store::schema::ref_table(m.ref_def(n).unwrap());
    let c = env.store.client().await.unwrap();
    let tenant = env.init.tenant;
    let root: Uuid = c.query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant]).await.unwrap().get(0);
    let txn: i64 = c.query_one("SELECT max(id) FROM txn WHERE tenant_id=$1", &[&tenant]).await.unwrap().get(0);
    // 1,000 teams (team 0 led by the lead), 10,000 staff, 100,000 requests, all in one statement each
    let sql = format!(
        "WITH teams AS (SELECT gen_random_uuid() id, g FROM generate_series(0, 999) g),
              staff AS (SELECT gen_random_uuid() id, g, g % 1000 team FROM generate_series(0, 9999) g),
              reqs AS (SELECT gen_random_uuid() id, g, g % 10000 st FROM generate_series(0, $3::bigint - 1) g),
              objs AS (SELECT id, 'team' k FROM teams UNION ALL SELECT id, 'staff' FROM staff UNION ALL SELECT id, 'req' FROM reqs),
              o AS (INSERT INTO object (tenant_id, id, created_txn) SELECT $1, id, $4 FROM objs RETURNING id),
              s AS (INSERT INTO object_state (tenant_id, object_id, room_id, valid_from) SELECT $1, id, $2, $4 FROM objs RETURNING object_id),
              ty AS (INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from)
                     SELECT $1, id, CASE k WHEN 'team' THEN 't:Team' WHEN 'staff' THEN 't:Staff' ELSE 't:LeaveRequest' END, false, $4 FROM objs
                     UNION ALL SELECT $1, id, 'base:Person', false, $4 FROM staff RETURNING object_id),
              tm AS (INSERT INTO {team} (tenant_id, object_id, valid_from, \"name\") SELECT $1, id, $4, 't' || g FROM teams RETURNING object_id),
              ps AS (INSERT INTO {person} (tenant_id, object_id, valid_from, \"firstName\", \"lastName\") SELECT $1, id, $4, 'S', 's' || g FROM staff RETURNING object_id),
              sf AS (INSERT INTO {staff_t} (tenant_id, object_id, valid_from) SELECT $1, id, $4 FROM staff RETURNING object_id),
              lr AS (INSERT INTO {leave} (tenant_id, object_id, valid_from, days, status) SELECT $1, id, $4, g % 12, CASE WHEN g % 3 = 0 THEN 'done' ELSE 'open' END FROM reqs RETURNING object_id),
              r1 AS (INSERT INTO {r_team} (tenant_id, id, a_id, b_id, valid_from) SELECT $1, gen_random_uuid(), s.id, t.id, $4 FROM staff s JOIN teams t ON t.g = s.team RETURNING id),
              r2 AS (INSERT INTO {r_app} (tenant_id, id, a_id, b_id, valid_from) SELECT $1, gen_random_uuid(), r.id, s.id, $4 FROM reqs r JOIN staff s ON s.g = r.st RETURNING id),
              r3 AS (INSERT INTO {r_lead} (tenant_id, id, a_id, b_id, valid_from) SELECT $1, gen_random_uuid(), t.id, $5, $4 FROM teams t WHERE t.g = 0 RETURNING id)
         SELECT (SELECT count(*) FROM o), (SELECT count(*) FROM r2)",
        team = tt("t:Team"), person = tt("base:Person"), staff_t = tt("t:Staff"), leave = tt("t:LeaveRequest"),
        r_team = rt("t:Staff.team"), r_app = rt("t:LeaveRequest.applicant"), r_lead = rt("t:Team.leader")
    );
    let t0 = std::time::Instant::now();
    c.query_one(&sql, &[&tenant, &root, &n_req, &txn, &lead]).await.unwrap();
    c.batch_execute("ANALYZE").await.unwrap();
    eprintln!("seeded {n_req} requests in {:.1} s", t0.elapsed().as_secs_f64());
    let q = i3cm_client::ListQuery { limit: Some(50), ..Default::default() };
    let mut lat = vec![];
    let mut n = 0;
    for i in 0..60 {
        let t = std::time::Instant::now();
        let page = cl.list("t:LeaveRequest", &q).await.unwrap();
        if i >= 10 {
            lat.push(t.elapsed());
        }
        n = page.len();
    }
    lat.sort();
    let p95 = lat[(lat.len() as f64 * 0.95) as usize - 1];
    eprintln!("list p95 {:.1} ms (page of {n}, p50 {:.1} ms)", p95.as_secs_f64() * 1000.0, lat[lat.len() / 2].as_secs_f64() * 1000.0);
    assert!(n > 0);
    assert!(p95.as_millis() <= 30, "list p95 <= 30 ms, got {p95:?}");
    // worst case: the profile without any team led, nothing matches (the whole set is examined)
    let (other, co) = env.person("perf-none", &[]).await;
    env.admin.assign("t:perf-lead", other).await.unwrap();
    let mut lat = vec![];
    for i in 0..30 {
        let t = std::time::Instant::now();
        assert!(co.list("t:LeaveRequest", &q).await.unwrap().is_empty());
        if i >= 5 {
            lat.push(t.elapsed());
        }
    }
    lat.sort();
    let p95 = lat[(lat.len() as f64 * 0.95) as usize - 1];
    eprintln!("empty result p95 {:.1} ms", p95.as_secs_f64() * 1000.0);
    assert!(p95.as_millis() <= 30, "empty result p95 <= 30 ms, got {p95:?}");
}

/// A query with a room (the filter key `room` of module code) finds only the objects placed in
/// that room: the assignments at a room, paged and filtered like any query; an unknown room or
/// one the caller cannot read finds nothing.
#[tokio::test]
async fn a_query_by_room_finds_the_assignments_at_the_room() {
    let env = env().await;
    let mut rooms = vec![];
    for name in ["here", "there"] {
        let mut o = Order::new();
        o.create("r", None, json!({"base:Room": {"name": name}}));
        rooms.push(env.admin.order(&o).await.unwrap().created["r"]);
    }
    let (here, there) = (rooms[0], rooms[1]);
    let (a, _) = env.person(&format!("qa-{}", Uuid::new_v4().simple()), &[]).await;
    let (b, reader) = env.person(&format!("qb-{}", Uuid::new_v4().simple()), &[]).await;
    let stamp = env.admin.assign_in("t:read-stamp", b, here).await.unwrap();
    let mut at_here = vec![env.admin.assign_in("t:read-receipt", a, here).await.unwrap(), stamp];
    at_here.sort();
    env.admin.assign_in("t:read-receipt", a, there).await.unwrap();
    let c = env.store.client().await.unwrap();
    let admin_ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let q = |room: Uuid, w: &'static str, after: Option<Uuid>, limit: i64| {
        let (c, store, ctx) = (&c, &env.store, admin_ctx.clone());
        async move { store.query_in_room(c, &ctx, "base:Assignment", w, room, after, limit, "en").await.unwrap() }
    };
    let (items, next) = q(here, "", None, 50).await;
    assert_eq!(items.iter().map(|v| v.id).collect::<Vec<_>>(), at_here);
    assert_eq!(next, None);
    let holder = items[0].parts.iter().find(|p| p.type_name == "base:Assignment").map(|p| p.attributes["profile"].clone());
    assert!(holder.is_some(), "the profile is read with the assignment");
    // paged by key
    let (first, next) = q(here, "", None, 1).await;
    assert_eq!((first.len(), next), (1, Some(at_here[0])));
    let (second, _) = q(here, "", next, 1).await;
    assert_eq!(second.iter().map(|v| v.id).collect::<Vec<_>>(), vec![at_here[1]]);
    // with a filter expression
    let (items, _) = q(here, "profile = 't:read-stamp'", None, 50).await;
    assert_eq!(items.iter().map(|v| v.id).collect::<Vec<_>>(), vec![stamp]);
    // an unknown room finds nothing
    let (items, _) = q(Uuid::new_v4(), "", None, 50).await;
    assert!(items.is_empty());
    // a caller who cannot read the room finds nothing there, as for an unknown room
    let _ = reader;
    let bctx = env.store.ctx(env.init.tenant, b).await.unwrap();
    let (items, _) = env.store.query_in_room(&c, &bctx, "base:Assignment", "", there, None, 50, "en").await.unwrap();
    assert!(items.is_empty());
}

/// Free queries see content metadata only where the type part carrying the content is readable;
/// a refused part link writes nothing even if the order goes on; point-in-time literals are
/// checked and read as UTC.
#[tokio::test]
async fn query_content_guard_part_link_before_write_and_time_literals() {
    let env = env().await;
    let mut o = Order::new();
    o.create("r", None, json!({"t:Receipt": {"amount": 3}, "t:Scan": {"label": "x"}}));
    o.content("r", b"%PDF-1", "application/pdf", Some("r.pdf"));
    let r = env.admin.order(&o).await.unwrap();
    let (u, _) = env.person("receipt-reader", &[]).await;
    env.admin.assign("t:read-receipt", u).await.unwrap();
    let c = env.store.client().await.unwrap();
    let ctx = env.store.ctx(env.init.tenant, u).await.unwrap();
    let admin_ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let q = |ctx: i3cm_store::Ctx, e: &'static str| {
        let (c, store) = (&c, &env.store);
        async move { store.query_in(c, &ctx, "t:Receipt", e, None, 50, "en").await.unwrap().0.len() }
    };
    assert_eq!(q(admin_ctx.clone(), "_content.mediaType = 'application/pdf'").await, 1);
    assert_eq!(q(ctx.clone(), "_content.mediaType = 'application/pdf'").await, 0, "no oracle on content of an unreadable supertype part");
    assert_eq!(q(ctx.clone(), "_content.exists()").await, 0);
    assert_eq!(q(ctx.clone(), "_content.size > 0").await, 0);
    assert_eq!(q(ctx.clone(), "amount = 3").await, 1, "the readable part still filters");
    // content carried by a required host: readable there, so it counts
    let mut o = Order::new();
    o.create("s", None, json!({"t:Scan": {"label": "s"}, "t:Stamp": {"ink": "red"}}));
    o.content("s", b"%PDF-2", "application/pdf", Some("s.pdf"));
    env.admin.order(&o).await.unwrap();
    let (st, _) = env.person("stamp-reader", &[]).await;
    env.admin.assign("t:read-stamp", st).await.unwrap();
    let sctx = env.store.ctx(env.init.tenant, st).await.unwrap();
    assert_eq!(
        env.store.query_in(&c, &sctx, "t:Stamp", "_content.exists()", None, 50, "en").await.unwrap().0.len(),
        1,
        "content of the required host"
    );
    // a `%me` term over a reference to any object: guarded by the entry type itself
    assert_eq!(q(ctx.clone(), "watchers = %me").await, 0);
    assert_eq!(q(admin_ctx.clone(), "watchers = %me").await, 0, "a right on any type guards nothing more");
    // PUT content refused for want of write: no bytes stored
    let (_, cu) = env.person("no-writer", &[]).await;
    let bytes = b"never stored 0.9.0-c".to_vec();
    assert!(cu.put_content(r.created["r"], bytes.clone(), "text/plain", None).await.is_err());
    let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes));
    assert!(!env.store.files().unwrap().blob_path(&sha).exists(), "refused content leaves no blob");
    let n: i64 = c.query_one("SELECT count(*) FROM blob WHERE sha256=$1", &[&sha]).await.unwrap().get(0);
    assert_eq!(n, 0);
    // a part link refused for want of move rights leaves no row behind, even if the order goes on
    let sub = env.rooms["tsub"];
    let mut o = Order::new();
    o.create("m", None, json!({"sample:Mail": {"receivedAt": "2026-11-28T10:00:00Z", "sender": "x@example.org", "subject": "m"}}));
    o.create("m2", Some(sub), json!({"sample:Mail": {"receivedAt": "2026-11-28T10:00:00Z", "sender": "x@example.org", "subject": "m2"}}));
    o.create("a", Some(sub), json!({"sample:MailAttachment": {"filename": "a.pdf"}}));
    o.link("sample:MailAttachment.mail", "a", "m2");
    let m = env.admin.order(&o).await.unwrap();
    let (att, _) = env.person("attacher2", &[]).await;
    env.admin.assign("t:attach-sub", att).await.unwrap();
    let actx = env.store.ctx(env.init.tenant, att).await.unwrap();
    let mut sess = env.store.begin(&actx, &i3cm_store::session::Audit::default()).await.unwrap();
    let mut wctx = actx.clone();
    let op: i3cm_store::Op = serde_json::from_value(json!({"op": "link", "reference": "sample:MailAttachment.mail", "from": m.created["a"].to_string(), "to": m.created["m"].to_string()})).unwrap();
    assert!(sess.apply(&env.store, &mut wctx, &op).await.is_err(), "no remove/place: refused");
    sess.finish(&env.store, &mut wctx, true).await.unwrap();
    let tb = i3cm_store::schema::ref_table(env.store.model.ref_def("sample:MailAttachment.mail").unwrap());
    let n: i64 = c
        .query_one(&format!("SELECT count(*) FROM {tb} WHERE tenant_id=$1 AND a_id=$2"), &[&env.init.tenant, &m.created["a"]])
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 1, "the refused link was not written (only the one to m2)");
    // literals compared with a point in time: a date or an RFC 3339 date-time, nothing else
    assert_eq!(
        env.store.query_in(&c, &admin_ctx, "sample:Mail", "receivedAt + 1 days > '2026-11-28'", None, 50, "en").await.unwrap().0.len(),
        2
    );
    assert_eq!(
        env.store
            .query_in(&c, &admin_ctx, "sample:Mail", "receivedAt + 1 days > '2026-11-29T12:00:00+02:00'", None, 50, "en")
            .await
            .unwrap()
            .0
            .len(),
        0
    );
    let bad = env.store.query_in(&c, &admin_ctx, "sample:Mail", "receivedAt + 1 days > 'tomorrow'", None, 50, "en").await.unwrap_err();
    assert_eq!(bad.error_id, "path.bad_filter", "{bad:?}");
}

/// The hash of an object's current content: `content.sha256` of the object (the SHA-256 of the
/// bytes in lowercase hex), the `ETag` of the content, and `_content.sha256` in filters, with
/// `=` and `in`, upper case accepted. An earlier version's hash no longer finds the object.
/// Finding the duplicates of a content looks the hash up instead of testing every object of
/// the type, and content of an unreadable type part stays hidden.
#[tokio::test]
async fn content_hash_is_read_and_filtered() {
    let env = env().await;
    let c = env.store.client().await.unwrap();
    let tenant = env.init.tenant;
    let m = &env.store.model;
    let scan = i3cm_store::schema::type_table(m.require_type("t:Scan").unwrap());
    let sub = env.rooms["tsub"];
    // many scans with contents of their own, so a walk over the type would show
    let n: i64 = 4000;
    let txn: i64 = c.query_one("SELECT max(id) FROM txn WHERE tenant_id=$1", &[&tenant]).await.unwrap().get(0);
    let sql = format!(
        "WITH objs AS (SELECT gen_random_uuid() id, g FROM generate_series(0, $3::bigint - 1) g),
              o AS (INSERT INTO object (tenant_id, id, created_txn) SELECT $1, id, $4 FROM objs RETURNING id),
              s AS (INSERT INTO object_state (tenant_id, object_id, room_id, valid_from) SELECT $1, id, $2, $4 FROM objs RETURNING object_id),
              p AS (INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from) SELECT $1, id, $2, '', $4 FROM objs RETURNING object_id),
              ty AS (INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) SELECT $1, id, 't:Scan', false, $4 FROM objs RETURNING object_id),
              sc AS (INSERT INTO {scan} (tenant_id, object_id, valid_from, label) SELECT $1, id, $4, 'bulk' FROM objs RETURNING object_id),
              cn AS (INSERT INTO content (tenant_id, object_id, sha256, media_type, size, valid_from)
                     SELECT $1, id, encode(sha256(('bulk ' || g)::bytea), 'hex'), 'text/plain', 8, $4 FROM objs RETURNING object_id)
         SELECT (SELECT count(*) FROM o), (SELECT count(*) FROM cn)"
    );
    c.query_one(&sql, &[&tenant, &sub, &n, &txn]).await.unwrap();
    let same = b"the same scan, twice".to_vec();
    let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&same));
    let other = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"another scan"));
    let mut o = Order::new();
    for (r, bytes) in [("a", &same[..]), ("b", &same[..]), ("c", &b"another scan"[..]), ("d", &same[..])] {
        o.create(r, Some(sub), json!({"t:Scan": {"label": r}}));
        o.content(r, bytes, "text/plain", Some("scan.txt"));
    }
    o.create("r", Some(sub), json!({"t:Receipt": {"amount": 1}}));
    o.content("r", &same, "text/plain", None);
    let made = env.admin.order(&o).await.unwrap();
    let id = |r: &str| made.created[r];
    // d gets another content: its earlier hash no longer finds it
    env.admin.put_content(id("d"), b"d changed".to_vec(), "text/plain", None).await.unwrap();
    c.batch_execute("ANALYZE").await.unwrap();
    // read: the object's content and the ETag of the bytes
    let v = env.admin.get_q_value(&format!("/objects/{}", id("a")), &[]).await.unwrap();
    assert_eq!(v["content"]["sha256"].as_str(), Some(hash.as_str()), "{v}");
    assert_eq!(v["content"]["size"].as_i64(), Some(same.len() as i64), "{v}");
    let admin_ctx = env.store.ctx(tenant, env.init.admin_account).await.unwrap();
    let q = |ctx: i3cm_store::Ctx, t: &'static str, e: String| {
        let (c, store) = (&c, &env.store);
        async move {
            let mut ids: Vec<Uuid> = store.query_in(c, &ctx, t, &e, None, 50, "en").await.unwrap().0.iter().map(|v| v.id).collect();
            ids.sort();
            ids
        }
    };
    let sorted = |mut v: Vec<Uuid>| {
        v.sort();
        v
    };
    let dupes = sorted(vec![id("a"), id("b"), id("r")]);
    assert_eq!(q(admin_ctx.clone(), "t:Scan", format!("_content.sha256 = '{hash}'")).await, dupes, "a subtype's object counts");
    assert_eq!(q(admin_ctx.clone(), "t:Scan", format!("'{hash}' = _content.sha256")).await, dupes);
    assert_eq!(q(admin_ctx.clone(), "t:Scan", format!("_content.sha256 = '{}'", hash.to_uppercase())).await, dupes, "upper case");
    assert_eq!(
        q(admin_ctx.clone(), "t:Scan", format!("_content.sha256 in ('{hash}', '{other}')")).await,
        sorted(vec![id("a"), id("b"), id("c"), id("r")])
    );
    assert_eq!(
        q(admin_ctx.clone(), "t:Scan", format!("_content.sha256 = '{hash}' and label = 'a'")).await,
        vec![id("a")],
        "with other conditions"
    );
    assert_eq!(
        q(admin_ctx.clone(), "t:Scan", format!("not(_content.sha256 = '{hash}') and label in ('a', 'c', 'd')")).await,
        sorted(vec![id("c"), id("d")])
    );
    assert_eq!(q(admin_ctx.clone(), "t:Scan", format!("_content.sha256 = '{}'", "0".repeat(64))).await, Vec::<Uuid>::new());
    // over the list endpoint as well
    let list = env
        .admin
        .get_q_value("/types/t:Scan/objects", &[("where", &format!("_content.sha256 = '{hash}'")), ("limit", "10")])
        .await
        .unwrap();
    assert_eq!(list.as_array().map(Vec::len), Some(3), "{list}");
    // the content of the supertype part is not the receipt reader's to see
    let (u, _) = env.person("hash-receipt-reader", &[]).await;
    env.admin.assign("t:read-receipt", u).await.unwrap();
    let ctx = env.store.ctx(tenant, u).await.unwrap();
    assert_eq!(q(ctx.clone(), "t:Receipt", format!("_content.sha256 = '{hash}'")).await, Vec::<Uuid>::new(), "no oracle");
    assert_eq!(q(admin_ctx.clone(), "t:Receipt", format!("_content.sha256 = '{hash}'")).await, vec![id("r")]);
    // the hash is looked up: few scans read, however many there are
    let (sql, params) = env.store.query_sql(&admin_ctx, "t:Scan", &format!("_content.sha256 = '{hash}'"), None, 50).unwrap().unwrap();
    let (text, _, rows) = explain(&c, &sql, &params, &[&scan, "content"]).await;
    eprintln!("duplicates of a content, {n} scans:\n{text}\nrows read: {scan} {}, content {}", rows[0], rows[1]);
    assert!(rows[0] < 100.0, "the scans are not walked: {} rows of {n}\n{text}", rows[0]);
    assert!(rows[1] < 100.0, "the contents are looked up by hash: {} rows of {n}\n{text}", rows[1]);
}

/// Rows visited over the plan nodes that read `table` (an `EXPLAIN (ANALYZE, FORMAT JSON)`
/// plan): rows returned plus rows removed by the node's filter, times its loops.
fn rows_read(plan: &Value, table: &str) -> f64 {
    let mut n = 0.0;
    if plan.get("Relation Name").and_then(Value::as_str) == Some(table) {
        let f = |k: &str| plan[k].as_f64().unwrap_or(0.0);
        n += (f("Actual Rows") + f("Rows Removed by Filter")) * plan["Actual Loops"].as_f64().unwrap_or(1.0);
    }
    for p in plan.get("Plans").and_then(Value::as_array).into_iter().flatten() {
        n += rows_read(p, table);
    }
    n
}

/// `EXPLAIN (ANALYZE, BUFFERS)` of a statement as text, and from its JSON plan the root node's
/// type and the rows read of each table in `tables`.
async fn explain(c: &tokio_postgres::Client, sql: &str, params: &[i3cm_store::sql::Param], tables: &[&str]) -> (String, String, Vec<f64>) {
    let p = i3cm_store::sql::refs(params);
    let text: Vec<String> = c.query(&format!("EXPLAIN (ANALYZE, BUFFERS) {sql}"), &p).await.unwrap().iter().map(|r| r.get(0)).collect();
    let plan: Value = c.query_one(&format!("EXPLAIN (ANALYZE, FORMAT JSON) {sql}"), &p).await.unwrap().get(0);
    let root = &plan[0]["Plan"];
    (text.join("\n"), root["Node Type"].as_str().unwrap_or_default().to_string(), tables.iter().map(|t| rows_read(root, t)).collect())
}

/// A free query with a limit whose condition reads an attribute of another type part of the
/// same object stops at its limit: the other part's readability is tested per row, not built
/// as the set of all its readable objects first. So does `find` (the guard as a top-level
/// condition), also in a tenant with hidden objects. Results stay the same, an unreadable part
/// still counts as absent.
#[tokio::test]
async fn query_on_another_type_part_stops_at_its_limit() {
    let env = env().await;
    let n: i64 = 4000;
    let m = &env.store.model;
    let stamp = i3cm_store::schema::type_table(m.require_type("t:Stamp").unwrap());
    let scan = i3cm_store::schema::type_table(m.require_type("t:Scan").unwrap());
    let c = env.store.client().await.unwrap();
    let tenant = env.init.tenant;
    let sub = env.rooms["tsub"];
    let txn: i64 = c.query_one("SELECT max(id) FROM txn WHERE tenant_id=$1", &[&tenant]).await.unwrap().get(0);
    // n objects in `tsub`, each a stamp and a scan; every other scan is labelled `hit`
    let sql = format!(
        "WITH objs AS (SELECT gen_random_uuid() id, g FROM generate_series(0, $3::bigint - 1) g),
              o AS (INSERT INTO object (tenant_id, id, created_txn) SELECT $1, id, $4 FROM objs RETURNING id),
              s AS (INSERT INTO object_state (tenant_id, object_id, room_id, valid_from) SELECT $1, id, $2, $4 FROM objs RETURNING object_id),
              p AS (INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from) SELECT $1, id, $2, '', $4 FROM objs RETURNING object_id),
              ty AS (INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from)
                     SELECT $1, id, 't:Stamp', false, $4 FROM objs UNION ALL SELECT $1, id, 't:Scan', false, $4 FROM objs RETURNING object_id),
              st AS (INSERT INTO {stamp} (tenant_id, object_id, valid_from, ink) SELECT $1, id, $4, 'red' FROM objs RETURNING object_id),
              sc AS (INSERT INTO {scan} (tenant_id, object_id, valid_from, label) SELECT $1, id, $4, CASE WHEN g % 2 = 0 THEN 'hit' ELSE 'miss' END FROM objs RETURNING object_id)
         SELECT (SELECT count(*) FROM o), (SELECT count(*) FROM sc)"
    );
    c.query_one(&sql, &[&tenant, &sub, &n, &txn]).await.unwrap();
    c.batch_execute("ANALYZE").await.unwrap();
    // the caller reads the stamps everywhere, the scans only in `tsub`: the scan part's rights
    // are tested over the object's placements
    let (u, _) = env.person("stamp-tsub", &[]).await;
    env.admin.assign("t:read-stamp-scan-tsub", u).await.unwrap();
    let ctx = env.store.ctx(tenant, u).await.unwrap();
    let expr = "label = 'hit' and ink.exists()";
    let eq: serde_json::Map<String, Value> = serde_json::from_value(json!({"label": "hit"})).unwrap();
    // the expected hits in id order, read from the scans directly (all objects are current
    // stamps and scans, none deleted)
    let hits = |after: Option<Uuid>| {
        let (c, scan) = (&c, &scan);
        async move {
            let r = c
                .query_one(
                    &format!("SELECT x.object_id FROM {scan} x WHERE x.tenant_id=$1 AND x.label='hit' AND x.valid_to IS NULL AND ($2::uuid IS NULL OR x.object_id > $2) ORDER BY x.object_id LIMIT 1"),
                    &[&tenant, &after],
                )
                .await
                .unwrap();
            r.get::<_, Uuid>(0)
        }
    };
    // the plans of `query` (guard inside the attribute's CASE) and `find` (guard as a top-level
    // condition): a limit at the root, far fewer rows read of either table than there are objects
    let check = |ctx: i3cm_store::Ctx, label: &'static str| {
        let (c, store, stamp, scan, eq, hits) = (&c, &env.store, &stamp, &scan, &eq, &hits);
        async move {
            let first = hits(None).await;
            let t0 = std::time::Instant::now();
            let (items, next) = store.query_in(c, &ctx, "t:Stamp", expr, None, 1, "en").await.unwrap();
            eprintln!("{label}: query with limit 1 took {:?}", t0.elapsed());
            assert_eq!(items.iter().map(|v| v.id).collect::<Vec<_>>(), vec![first], "{label}");
            assert_eq!(next, Some(first), "{label}");
            let (items, _) = store.query_in(c, &ctx, "t:Stamp", expr, Some(first), 1, "en").await.unwrap();
            assert_eq!(items.iter().map(|v| v.id).collect::<Vec<_>>(), vec![hits(Some(first)).await], "{label}: paging on");
            assert_eq!(
                store.find_in(c, &ctx, "t:Stamp", eq, 1, "en").await.unwrap().iter().map(|v| v.id).collect::<Vec<_>>(),
                vec![first],
                "{label}: find"
            );
            let stmts = [
                ("query", store.query_sql(&ctx, "t:Stamp", expr, None, 1).unwrap().unwrap()),
                ("find", store.find_sql(&ctx, "t:Stamp", eq, 1).unwrap().unwrap()),
            ];
            for (what, (sql, params)) in stmts {
                let (text, root, rows) = explain(c, &sql, &params, &[stamp, scan, "object_hidden"]).await;
                eprintln!(
                    "{label}, {what}: EXPLAIN (ANALYZE, BUFFERS), {n} objects, limit 1:\n{text}\nrows read: {stamp} {}, {scan} {}, object_hidden {}",
                    rows[0], rows[1], rows[2]
                );
                assert_eq!(root, "Limit", "{label}, {what}:\n{text}");
                // every other object is a hit: the walk ends after a few rows
                assert!(rows[0] < 50.0, "{label}, {what}: the walk over the stamps stops at the limit: {} rows of {n}\n{text}", rows[0]);
                assert!(
                    rows[1] < 100.0,
                    "{label}, {what}: the scans are looked up per row, not read as a set: {} rows of {n}\n{text}",
                    rows[1]
                );
                // the set of hidden objects is hashed once per use, not rebuilt for each row
                assert!(rows[2] < 3000.0, "{label}, {what}: the hidden objects are read once: {} rows of 1000\n{text}", rows[2]);
            }
        }
    };
    assert!(!ctx.hides);
    check(ctx.clone(), "no hidden objects").await;
    // a tenant with hidden objects: a thousand of the misses
    let admin = env.init.admin_account;
    c.execute(
        &format!("INSERT INTO object_hidden (tenant_id, object_id, by_account) SELECT $1, x.object_id, $2 FROM {scan} x WHERE x.tenant_id=$1 AND x.label='miss' ORDER BY x.object_id LIMIT 1000"),
        &[&tenant, &admin],
    )
    .await
    .unwrap();
    c.batch_execute("ANALYZE object_hidden").await.unwrap();
    let hctx = env.store.ctx(tenant, u).await.unwrap();
    assert!(hctx.hides);
    check(hctx, "hidden objects").await;
    // semantics: a reader of the stamps only sees no labels (absent, not false)
    let (o, _) = env.person("stamp-only-tsub", &[]).await;
    env.admin.assign("t:read-stamp-only", o).await.unwrap();
    let octx = env.store.ctx(tenant, o).await.unwrap();
    assert!(
        env.store.query_in(&c, &octx, "t:Stamp", expr, None, 5, "en").await.unwrap().0.is_empty(),
        "no oracle on the unreadable scan part"
    );
    assert!(env.store.find_in(&c, &octx, "t:Stamp", &eq, 5, "en").await.unwrap().is_empty(), "no oracle in find either");
    assert_eq!(
        env.store.query_in(&c, &octx, "t:Stamp", "label.empty()", None, 5, "en").await.unwrap().0.len(),
        5,
        "an unreadable label is absent"
    );
    assert_eq!(env.store.query_in(&c, &octx, "t:Stamp", "not(label = 'miss')", None, 5, "en").await.unwrap().0.len(), 5);
    assert_eq!(
        env.store.query_in(&c, &ctx, "t:Stamp", "label.empty()", None, 5, "en").await.unwrap().0.len(),
        0,
        "a readable label exists"
    );
    assert_eq!(env.store.query_in(&c, &ctx, "t:Stamp", "label.exists() and not(label = 'hit')", None, 1, "en").await.unwrap().0.len(), 1);
}

/// Writers of different objects of one tenant do not wait for each other; writers of the same
/// object queue behind the open order that holds it.
#[tokio::test]
async fn object_locks_let_other_objects_go() {
    let env = env().await;
    // plain business objects (writes to accounts and groups also take the last-admin guard)
    let mut o = Order::new();
    o.create("x", None, json!({"t:LeaveRequest": {"days": 1, "status": "submitted"}}));
    o.create("y", None, json!({"t:LeaveRequest": {"days": 2, "status": "submitted"}}));
    let r = env.admin.order(&o).await.unwrap();
    let (x, y) = (r.created["x"], r.created["y"]);
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let upd = |id: Uuid, name: &str| -> i3cm_store::Order {
        serde_json::from_value(json!({"ops": [{"op": "update", "id": id.to_string(), "types": {"t:LeaveRequest": {"status": name}}}]}))
            .unwrap()
    };
    let mut held = env.store.begin(&ctx, &i3cm_store::session::Audit::default()).await.unwrap();
    let mut hctx = ctx.clone();
    held.apply(&env.store, &mut hctx, &upd(x, "held").ops[0]).await.unwrap();
    // another object: done at once
    let mut c2 = ctx.clone();
    let other = tokio::time::timeout(std::time::Duration::from_secs(3), env.store.execute(&mut c2, &upd(y, "free"))).await;
    assert!(matches!(other, Ok(Ok(_))), "an order on another object does not wait");
    // the same object: waits until the holder commits
    let (store, c3, o3) = (env.store.clone(), ctx.clone(), upd(x, "after"));
    let same = tokio::spawn(async move {
        let mut c3 = c3;
        store.execute(&mut c3, &o3).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert!(!same.is_finished(), "an order on the same object waits");
    held.finish(&env.store, &mut hctx, true).await.unwrap();
    same.await.unwrap().unwrap();
    assert_eq!(env.admin.get_object(x, None).await.unwrap().attr("status"), Some(&json!("after")));
}

/// Many writers on few objects at random: no deadlock is left hanging, every order ends (a
/// repeated one at the latest on its repeat), versions form chains, and the tenant's commit
/// numbers have no gaps.
#[tokio::test]
async fn random_concurrent_writes_stay_consistent() {
    let env = env().await;
    let mut ids = vec![];
    for i in 0..4 {
        ids.push(env.person(&format!("r{i}"), &[]).await.0);
    }
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let mut tasks = vec![];
    for t in 0..12u64 {
        let (store, ctx, ids) = (env.store.clone(), ctx.clone(), ids.clone());
        tasks.push(tokio::spawn(async move {
            let mut seed = t * 7919 + 13;
            let mut next = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (seed >> 33) as usize
            };
            for round in 0..5 {
                // two objects in random order, so that orders cross each other
                let (a, b) = (ids[next() % ids.len()], ids[next() % ids.len()]);
                let o: i3cm_store::Order = serde_json::from_value(json!({"ops": [
                    {"op": "update", "id": a.to_string(), "types": {"base:Person": {"firstName": format!("t{t}r{round}")}}},
                    {"op": "update", "id": b.to_string(), "types": {"base:Person": {"firstName": format!("t{t}r{round}b")}}}
                ]}))
                .unwrap();
                let mut done = false;
                for attempt in 0..20u64 {
                    let mut c = ctx.clone();
                    match tokio::time::timeout(std::time::Duration::from_secs(20), store.execute(&mut c, &o))
                        .await
                        .expect("no hanging order")
                    {
                        Ok(_) => {
                            done = true;
                            break;
                        }
                        // back off with jitter, so that crossing orders on a slow machine do
                        // not meet again on every repeat
                        Err(e) if e.error_id == "order.retry" => {
                            let wait = 10 * (attempt + 1) + (next() % 40) as u64;
                            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                        }
                        Err(e) => panic!("unexpected error {e:?}"),
                    }
                }
                assert!(done, "order finished after repeats");
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let c = env.store.client().await.unwrap();
    for id in &ids {
        let broken: i64 = c
            .query_one("SELECT count(*) FROM t_base_person WHERE object_id=$1 AND valid_to IS NOT NULL AND valid_to < valid_from", &[id])
            .await
            .unwrap()
            .get(0);
        assert_eq!(broken, 0);
        let rows = c.query("SELECT valid_from, valid_to FROM t_base_person WHERE object_id=$1 ORDER BY valid_from", &[id]).await.unwrap();
        for w in rows.windows(2) {
            assert_eq!(w[0].get::<_, Option<i64>>(1), Some(w[1].get::<_, i64>(0)), "versions form a chain");
        }
    }
    let rows = c.query("SELECT seq FROM txn WHERE tenant_id=$1 AND seq IS NOT NULL ORDER BY seq", &[&env.init.tenant]).await.unwrap();
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.get::<_, i64>(0), i as i64 + 1, "gap-free sequence");
    }
}

/// Optimistic writes: an object carries its version; an order that expects an older version is
/// refused with `version.changed`, one that expects the current version goes through.
#[tokio::test]
async fn expected_versions_refuse_stale_writes() {
    let env = env().await;
    let (id, _) = env.person("vera", &[]).await;
    let v1 =
        env.store.get_object(&env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap(), id, None, "en").await.unwrap().version;
    let mut o = Order::new();
    o.update(id, json!({"base:Person": {"lastName": "v2"}}));
    env.admin.order(&o).await.unwrap();
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let stale: i3cm_store::Order = serde_json::from_value(json!({"ops": [{"op": "update", "id": id.to_string(), "types": {"base:Person": {"lastName": "late"}}}], "expectVersions": {id.to_string(): v1}})).unwrap();
    let mut c = ctx.clone();
    assert_eq!(env.store.execute(&mut c, &stale).await.unwrap_err().error_id, "version.changed");
    let v2 = env.store.get_object(&ctx, id, None, "en").await.unwrap().version;
    assert!(v2 > v1);
    let fresh: i3cm_store::Order = serde_json::from_value(json!({"ops": [{"op": "update", "id": id.to_string(), "types": {"base:Person": {"lastName": "ok"}}}], "expectVersions": {id.to_string(): v2}})).unwrap();
    let mut c = ctx.clone();
    env.store.execute(&mut c, &fresh).await.unwrap();
}

/// A read takes the version before the state: an order committed between the two shows in the
/// attributes read, never as older attributes under the newer version, so a write expecting the
/// version read is refused instead of overwriting the change (the single read and the batch read).
#[tokio::test]
async fn a_change_between_version_and_state_is_not_lost() {
    let env = env().await;
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    for batch in [false, true] {
        let (id, _) = env.person(if batch { "bert" } else { "berta" }, &[]).await;
        let v1 = env.store.get_object(&ctx, id, None, "en").await.unwrap().version;
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let (store, rctx, b) = (env.store.clone(), ctx.clone(), barrier.clone());
        let reader = tokio::spawn(i3cm_store::read::pause_after_version(b, async move {
            if batch {
                store.get_objects(&rctx, &[id], "en").await.unwrap().0.remove(0)
            } else {
                store.get_object(&rctx, id, None, "en").await.unwrap()
            }
        }));
        // the reader holds right after taking the version: another order commits now
        barrier.wait().await;
        let mut o = Order::new();
        o.update(id, json!({"base:Person": {"lastName": "between"}}));
        env.admin.order(&o).await.unwrap();
        barrier.wait().await;
        let read = reader.await.unwrap();
        assert_eq!(read.version, v1, "the version taken before the change (batch: {batch})");
        let last = read.parts.iter().find_map(|p| p.attributes.get("lastName")).cloned();
        assert_eq!(last, Some(json!("between")), "the state read after the change (batch: {batch})");
        // a write on what was read expects the older version: refused, the change stays
        let stale: i3cm_store::Order = serde_json::from_value(json!({"ops": [{"op": "update", "id": id.to_string(), "types": {"base:Person": {"lastName": "late"}}}], "expectVersions": {id.to_string(): read.version}})).unwrap();
        let mut c = ctx.clone();
        assert_eq!(env.store.execute(&mut c, &stale).await.unwrap_err().error_id, "version.changed");
    }
}

/// A lock on a whole covers its parts: writing a part without the lock names the whole (its id
/// and `part`), every time, never the part's own lock row.
#[tokio::test]
async fn lock_held_names_the_whole() {
    let env = env().await;
    let mut o = Order::new();
    o.create("d", None, json!({"t:Scan": {"label": "whole"}}));
    for n in 0..8 {
        o.create(&format!("p{n}"), None, json!({"t:Page": {"n": n}}));
        o.link("t:Page.scan", format!("p{n}").as_str(), "d");
    }
    let made = env.admin.order(&o).await.unwrap().created;
    let whole = made["d"];
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let req: i3cm_store::leases::LockRequest = serde_json::from_value(json!({"objects": [whole], "ttl": 60})).unwrap();
    env.store.lock_objects(&ctx, &req).await.unwrap();
    for n in 0..8 {
        let page = made[format!("p{n}").as_str()];
        let upd: i3cm_store::Order =
            serde_json::from_value(json!({"ops": [{"op": "update", "id": page.to_string(), "types": {"t:Page": {"n": 100 + n}}}]}))
                .unwrap();
        let mut c = ctx.clone();
        let e = env.store.execute(&mut c, &upd).await.unwrap_err();
        assert_eq!(e.error_id, "lock.held", "{e:?}");
        assert_eq!(e.params.get("id"), Some(&json!(whole.to_string())), "{e:?}");
        assert_eq!(e.params.get("part"), Some(&json!(page.to_string())), "{e:?}");
    }
}

/// A lock by filter on a filter whose type the caller may read nowhere answers like an unknown
/// filter: 404 `filter.unknown`, as its events do. Both routes name the filter `ns:name` (as
/// `GET /v1/filters` lists it) and give the same hint; a name without its module is 400 with a
/// hint on spelling on both.
#[tokio::test]
async fn lock_by_filter_without_read_is_unknown() {
    let env = env().await;
    let (_, nobody) = env.person("nora", &[]).await;
    let base = env.admin.base_url().to_string();
    let token = nobody.token().to_string();
    let answer = |r: reqwest::RequestBuilder| {
        let token = token.clone();
        async move {
            let r = r.bearer_auth(token).send().await.unwrap();
            let code = r.status().as_u16();
            (code, r.json::<Value>().await.unwrap())
        }
    };
    let lock = |f: &str| answer(reqwest::Client::new().post(format!("{base}/v1/locks")).json(&json!({"filter": f})));
    let events = |f: &str| answer(reqwest::Client::new().get(format!("{base}/v1/filters/{f}/events")));
    let mut hints = vec![];
    for (f, n) in [("@t:big", "t:big"), ("@t:nope", "t:nope"), ("t:nope", "t:nope")] {
        for (code, v) in [lock(f).await, events(n).await] {
            assert_eq!((code, v["error_id"].as_str()), (404, Some("filter.unknown")), "{f}: {v}");
            assert_eq!(v["params"]["filter"], json!(n), "{f}: {v}");
            hints.push(v["hint"].clone());
        }
    }
    assert!(hints[0].as_str().is_some_and(|h| !h.is_empty()), "{hints:?}");
    assert!(hints.iter().all(|h| *h == hints[0]), "unknown and unreadable read alike: {hints:?}");
    // a name without its module: 400 on both routes, the same name and a hint on spelling
    let (l, e) = (lock("@nope").await, events("nope").await);
    for (code, v) in [&l, &e] {
        assert_eq!((*code, v["error_id"].as_str()), (400, Some("filter.unknown")), "{v}");
        assert_eq!(v["params"]["filter"], json!("nope"), "{v}");
    }
    assert_eq!(l.1["hint"], e.1["hint"], "{l:?} {e:?}");
    assert_ne!(l.1["hint"], hints[0], "{l:?}");
    // who may read the type locks by it
    let v = env.admin.post_value("/locks", &json!({"filter": "@t:big"})).await.unwrap();
    assert!(v.get("objects").is_some(), "{v}");
}

/// Locks: a write lock refuses every order that does not present it, also its holder's; presenting
/// it writes; read locks share; a lock over a named filter takes objects nobody else holds; an
/// expired lock no longer counts; breaking someone else's lock needs `grant`.
#[tokio::test]
async fn locks_hold_objects() {
    let env = env().await;
    let (x, _) = env.person("lotte", &[]).await;
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let req = |v: Value| -> i3cm_store::leases::LockRequest { serde_json::from_value(v).unwrap() };
    let g = env.store.lock_objects(&ctx, &req(json!({"objects": [x], "ttl": 60}))).await.unwrap();
    assert!(g.lock.clone().unwrap().starts_with("lk_"));
    let upd = |locks: Vec<String>, release: bool| -> i3cm_store::Order {
        serde_json::from_value(json!({"ops": [{"op": "update", "id": x.to_string(), "types": {"base:Person": {"lastName": "l"}}}], "locks": locks, "release": release})).unwrap()
    };
    let mut c = ctx.clone();
    assert_eq!(env.store.execute(&mut c, &upd(vec![], false)).await.unwrap_err().error_id, "lock.held");
    // a second write lock or a read lock on the same object is refused
    assert_eq!(env.store.lock_objects(&ctx, &req(json!({"objects": [x], "mode": "read"}))).await.unwrap_err().error_id, "lock.held");
    let mut c = ctx.clone();
    env.store.execute(&mut c, &upd(vec![g.lock.clone().unwrap()], true)).await.unwrap();
    // released with the commit
    let mut c = ctx.clone();
    env.store.execute(&mut c, &upd(vec![], false)).await.unwrap();
    // read locks share, and block writers who do not present one
    let r1 = env.store.lock_objects(&ctx, &req(json!({"objects": [x], "mode": "read"}))).await.unwrap();
    let r2 = env.store.lock_objects(&ctx, &req(json!({"objects": [x], "mode": "read"}))).await.unwrap();
    let mut c = ctx.clone();
    assert_eq!(env.store.execute(&mut c, &upd(vec![], false)).await.unwrap_err().error_id, "lock.held");
    env.store.release_lock(&ctx, &r1.lock.clone().unwrap(), false).await.unwrap();
    env.store.release_lock(&ctx, &r2.lock.clone().unwrap(), false).await.unwrap();
    // refresh and expiry
    let g2 = env.store.lock_objects(&ctx, &req(json!({"objects": [x]}))).await.unwrap();
    env.store.refresh_lock(&ctx, &g2.lock.clone().unwrap(), Some(120)).await.unwrap();
    assert_eq!(env.store.refresh_lock(&ctx, &g2.lock.clone().unwrap(), Some(5)).await.unwrap_err().error_id, "lock.bad_ttl");
    let c0 = env.store.client().await.unwrap();
    c0.execute("UPDATE lease SET expires_at = now() - interval '1 second' WHERE id=$1", &[&g2.lock.clone().unwrap()]).await.unwrap();
    let mut c = ctx.clone();
    env.store.execute(&mut c, &upd(vec![], false)).await.unwrap();
    // a named filter: only matching objects, each at most once
    let mut o = Order::new();
    o.create("a", None, json!({"t:LeaveRequest": {"days": 8, "status": "submitted"}}));
    o.create("b", None, json!({"t:LeaveRequest": {"days": 9, "status": "submitted"}}));
    o.create("s", None, json!({"t:LeaveRequest": {"days": 2, "status": "submitted"}}));
    let r = env.admin.order(&o).await.unwrap();
    let f1 = env.store.lock_objects(&ctx, &req(json!({"filter": "@t:big", "limit": 1}))).await.unwrap();
    let f2 = env.store.lock_objects(&ctx, &req(json!({"filter": "@t:big", "limit": 5}))).await.unwrap();
    assert_eq!(f1.objects.len(), 1);
    assert!(!f2.objects.contains(&f1.objects[0]), "a locked object is not handed out again");
    assert!(!f1.objects.contains(&r.created["s"]) && !f2.objects.contains(&r.created["s"]));
    // nothing left to lock: no lock comes into being, and the answer says so
    let f3 = env.store.lock_objects(&ctx, &req(json!({"filter": "@t:big", "limit": 5}))).await.unwrap();
    assert!(f3.lock.is_none() && f3.expires.is_none() && f3.objects.is_empty(), "{f3:?}");
    // the caller's locks are listed
    let held: Vec<String> = env.store.held_locks(&ctx).await.unwrap().into_iter().map(|h| h.lock).collect();
    assert!(held.contains(&f1.lock.clone().unwrap()) && held.contains(&f2.lock.clone().unwrap()), "{held:?}");
    // breaking someone else's lock: a person without grant may not
    let (p, pc) = env.person("pia", &[]).await;
    let _ = (p, pc);
    let pctx = env.store.ctx(env.init.tenant, p).await.unwrap();
    assert!(env.store.release_lock(&pctx, &f1.lock.clone().unwrap(), true).await.is_err());
    env.store.release_lock(&ctx, &f2.lock.clone().unwrap(), false).await.unwrap();
    let pg = env.store.lock_objects(&ctx, &req(json!({"objects": [x]}))).await.unwrap();
    // the admin breaks a lock held under another name: recorded
    c0.execute("UPDATE lease SET holder=$2 WHERE id=$1", &[&pg.lock.clone().unwrap(), &p]).await.unwrap();
    env.store.release_lock(&ctx, &pg.lock.clone().unwrap(), true).await.unwrap();
    let target = format!("{} {}", pg.lock.clone().unwrap(), p);
    let n: i64 = c0
        .query_one("SELECT count(*) FROM txn_audit a JOIN txn t ON t.tenant_id=a.tenant_id AND t.id=a.txn WHERE a.action='break' AND a.target=$1 AND t.function='break' AND t.seq IS NOT NULL", &[&target])
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 1);
}

/// A presented lock counts only if the caller holds it as a write lock; a caller who may not read
/// an object learns nothing about its locks or versions; locking needs the object readable.
#[tokio::test]
async fn presented_locks_belong_to_their_holder() {
    let env = env().await;
    let (x, _) = env.person("lena", &[]).await;
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let req = |v: Value| -> i3cm_store::leases::LockRequest { serde_json::from_value(v).unwrap() };
    let upd = |locks: Vec<String>, expect: Option<i64>| -> i3cm_store::Order {
        let mut o = json!({"ops": [{"op": "update", "id": x.to_string(), "types": {"base:Person": {"lastName": "l"}}}], "locks": locks});
        if let Some(v) = expect {
            o["expectVersions"] = json!({x.to_string(): v});
        }
        serde_json::from_value(o).unwrap()
    };
    // a reader with write on persons, and a nobody
    let (w, _) = env.person("wanda", &[]).await;
    for p in ["base:person-clerk", "base:reader"] {
        env.store.assign(&ctx, p, w).await.unwrap();
    }
    let wctx = env.store.ctx(env.init.tenant, w).await.unwrap();
    let (n, _) = env.person("nobody", &[]).await;
    let nctx = env.store.ctx(env.init.tenant, n).await.unwrap();
    let g = env.store.lock_objects(&ctx, &req(json!({"objects": [x], "ttl": 60}))).await.unwrap();
    // someone else's lock id does not open the object
    let mut c = wctx.clone();
    assert_eq!(env.store.execute(&mut c, &upd(vec![g.lock.clone().unwrap()], None)).await.unwrap_err().error_id, "lock.held");
    // a caller without read learns neither lock nor version: the object does not exist for it
    let mut c = nctx.clone();
    assert_eq!(env.store.execute(&mut c, &upd(vec![], None)).await.unwrap_err().error_id, "object.not_found");
    let mut c = nctx.clone();
    assert_eq!(env.store.execute(&mut c, &upd(vec![], Some(1))).await.unwrap_err().error_id, "object.not_found");
    assert_eq!(env.store.lock_objects(&nctx, &req(json!({"objects": [x]}))).await.unwrap_err().error_id, "rights.denied");
    env.store.release_lock(&ctx, &g.lock.clone().unwrap(), false).await.unwrap();
    // an own read lock does not allow writing
    let r = env.store.lock_objects(&ctx, &req(json!({"objects": [x], "mode": "read"}))).await.unwrap();
    let mut c = ctx.clone();
    assert_eq!(env.store.execute(&mut c, &upd(vec![r.lock.clone().unwrap()], None)).await.unwrap_err().error_id, "lock.held");
    env.store.release_lock(&ctx, &r.lock.clone().unwrap(), false).await.unwrap();
    let mut c = ctx.clone();
    env.store.execute(&mut c, &upd(vec![], None)).await.unwrap();
}

/// `content: null` ends a text: no current text afterwards, the history keeps it; content given as
/// base64 by an order that fails leaves no blob behind.
#[tokio::test]
async fn texts_end_and_failed_content_leaves_no_blob() {
    let env = env().await;
    let mut o = Order::new();
    o.create("m", None, json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00+01:00", "sender": "a@example.org", "subject": "x"}}));
    let m = env.admin.order(&o).await.unwrap().created["m"];
    env.admin.put_text(m, "sample:mail.md", "Hallo").await.unwrap();
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    env.store.delete_text(&ctx, m, "sample:mail.md").await.unwrap();
    assert!(env.admin.get_text(m, "sample:mail.md").await.is_err());
    assert_eq!(env.store.delete_text(&ctx, m, "sample:mail.md").await.unwrap_err().error_id, "text.none");
    let c = env.store.client().await.unwrap();
    let kept: i64 = c.query_one("SELECT count(*) FROM text_part WHERE object_id=$1", &[&m]).await.unwrap().get(0);
    assert_eq!(kept, 1, "history kept");
    // base64 content in an order that then fails: the bytes never become a blob
    use base64::Engine as _;
    let data = format!("orphan-{}", Uuid::new_v4());
    let sha = sha_hex(data.as_bytes());
    let bad: i3cm_store::Order = serde_json::from_value(json!({"ops": [
        {"op": "content", "id": m.to_string(), "mediaType": "message/rfc822", "base64": base64::engine::general_purpose::STANDARD.encode(&data)},
        {"op": "update", "id": m.to_string(), "types": {"sample:Mail": {"noSuchAttribute": 1}}}
    ]}))
    .unwrap();
    let mut c2 = ctx.clone();
    assert!(env.store.execute(&mut c2, &bad).await.is_err());
    assert!(!env.store.files().unwrap().has(&sha), "no blob from a failed order");
}

#[tokio::test]
async fn delete_with_rights_on_each_type() {
    let env = env().await;
    // delete on t:LeaveRequest only (not on all types) suffices for an object of that type alone
    let (acc, cl) = env.person("dora", &[]).await;
    let mut o = Order::new();
    o.create("x", None, json!({"t:LeaveRequest": {"days": 1, "status": "submitted"}}));
    let x = env.admin.order(&o).await.unwrap().created["x"];
    let mut del = Order::new();
    del.delete(x);
    assert!(cl.order(&del).await.is_err());
    env.admin.assign("t:read-leave", acc).await.unwrap();
    assert!(cl.order(&del).await.is_err());
    env.admin.assign("t:delete-leave", acc).await.unwrap();
    cl.order(&del).await.unwrap();
}

/// A case created as `t:Case` with a tag or a to-do attached later, as the admin makes them.
async fn case_with(env: &Env, later: &[(&str, Value)]) -> Uuid {
    let mut o = Order::new();
    o.create("c", None, json!({"t:Case": {"title": "case"}}));
    let id = env.admin.order(&o).await.unwrap().created["c"];
    for (t, v) in later {
        let mut o = Order::new();
        o.attach(id, t, v.clone());
        env.admin.order(&o).await.unwrap();
    }
    id
}

async fn end_whole(cl: &Client, id: Uuid, op: &str) -> std::result::Result<(), Option<String>> {
    let mut o = Order::new();
    if op == "freeze" {
        o.freeze(id);
    } else {
        o.delete(id);
    }
    cl.order(&o).await.map(|_| ()).map_err(|e| e.error_id().map(str::to_string))
}

/// Deleting or freezing a whole (transition rule): the right in one of its rooms on `*` or on
/// a type the object has carried since its creation suffices; types attached later need no
/// right and give none for the whole (only for detaching themselves). `_may` and the blockers
/// of a delete follow the same rule.
#[tokio::test]
async fn delete_and_freeze_a_whole_by_its_original_type() {
    let env = env().await;
    let (a, case_ender) = env.person("case-ender", &[]).await;
    env.admin.assign("t:case-ender", a).await.unwrap();
    let (b, tag_ender) = env.person("tag-ender", &[]).await;
    env.admin.assign("t:tag-ender", b).await.unwrap();
    let may = |o: i3cm_client::ObjectView| o.may.unwrap();
    // a) a foreign type attached later does not stop the delete or the freeze of the whole
    let x = case_with(&env, &[("t:Tag", json!({"word": "w"}))]).await;
    let m = may(case_ender.get_object(x, None).await.unwrap());
    assert!(m.delete && m.freeze && !m.write, "{m:?}");
    // g) per type: the case may be written, the tag not
    assert_eq!(m.write_types, Some([("t:Case".to_string(), true), ("t:Tag".to_string(), false)].into()), "{m:?}");
    // f) the blockers of a delete: asked with the right on the original type
    case_ender.get_q_value(&format!("/objects/{x}/blockers"), &[]).await.unwrap();
    // b) the right on the later type alone: neither, but it detaches that type
    let m = may(tag_ender.get_object(x, None).await.unwrap());
    assert!(!m.delete && !m.freeze, "{m:?}");
    assert_eq!(m.write_types, Some([("t:Case".to_string(), false), ("t:Tag".to_string(), false)].into()), "{m:?}");
    assert_eq!(end_whole(&tag_ender, x, "delete").await, Err(Some("rights.denied".into())));
    assert_eq!(end_whole(&tag_ender, x, "freeze").await, Err(Some("rights.denied".into())));
    let e = tag_ender.get_q_value(&format!("/objects/{x}/blockers"), &[]).await.unwrap_err();
    assert_eq!(e.error_id(), Some("rights.denied"), "{e:?}");
    end_whole(&case_ender, x, "freeze").await.unwrap();
    assert_eq!(
        may(case_ender.get_object(x, None).await.unwrap()).write_types,
        Some([("t:Case".to_string(), false), ("t:Tag".to_string(), false)].into())
    );
    end_whole(&case_ender, x, "delete").await.unwrap();
    let y = case_with(&env, &[("t:Tag", json!({"word": "w"}))]).await;
    let mut o = Order::new();
    o.detach(y, "t:Tag");
    tag_ender.order(&o).await.unwrap();
    end_whole(&case_ender, y, "delete").await.unwrap();
    // a type the object carries since its creation counts; detached and attached again, it is a
    // later type
    let mut o = Order::new();
    o.create("c", None, json!({"t:Case": {"title": "both"}, "t:Tag": {"word": "w"}}));
    let z = env.admin.order(&o).await.unwrap().created["c"];
    assert!(may(tag_ender.get_object(z, None).await.unwrap()).delete);
    let mut o = Order::new();
    o.detach(z, "t:Tag");
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.attach(z, "t:Tag", json!({"word": "again"}));
    env.admin.order(&o).await.unwrap();
    assert!(!may(tag_ender.get_object(z, None).await.unwrap()).delete);
    assert_eq!(end_whole(&tag_ender, z, "delete").await, Err(Some("rights.denied".into())));
    end_whole(&case_ender, z, "delete").await.unwrap();
    // e) open work attached later (a to-do of another module): the right on the case deletes the
    // whole; d) `@noFreeze` wins over the right: no freeze
    let w = case_with(&env, &[("t:Todo", json!({"what": "call back"}))]).await;
    let m = may(case_ender.get_object(w, None).await.unwrap());
    assert!(m.delete && !m.freeze, "{m:?}");
    assert_eq!(end_whole(&case_ender, w, "freeze").await, Err(Some("object.no_freeze".into())));
    end_whole(&case_ender, w, "delete").await.unwrap();
    // a type the caller may not read does not count, even with the right to delete it
    let (c, blind) = env.person("case-ender-blind", &[]).await;
    env.admin.assign("t:case-ender-blind", c).await.unwrap();
    let v = case_with(&env, &[("t:Tag", json!({"word": "w"}))]).await;
    assert_eq!(end_whole(&blind, v, "delete").await, Err(Some("rights.denied".into())));
    assert!(!may(blind.get_object(v, None).await.unwrap()).delete);
    // the refusal names no type the caller cannot read: not the case, the tag it reads
    let e = blind.post_value("/orders", &json!({"ops": [{"op": "delete", "id": v.to_string()}]})).await.unwrap_err();
    let i3cm_client::ClientError::Api { params, .. } = &e else { panic!("{e:?}") };
    assert_eq!(params["type"], json!("t:Tag"), "{e:?}");
    // also for an object created in the same order
    let (d, maker) = env.person("case-maker-blind", &[]).await;
    env.admin.assign("t:case-maker-blind", d).await.unwrap();
    let ops = json!([{"op": "create", "ref": "c", "types": {"t:Case": {"title": "new"}, "t:Tag": {"word": "w"}}},
        {"op": "delete", "id": "c"}]);
    let e = maker.post_value("/orders", &json!({"ops": ops})).await.unwrap_err();
    let i3cm_client::ClientError::Api { params, .. } = &e else { panic!("{e:?}") };
    assert_eq!(params["type"], json!("t:Tag"), "{e:?}");
}

/// Placing, removing and moving an object follow the transition rule of deleting a whole:
/// `place` (`remove`) in the room on `*` or on one original type the caller reads suffices; a
/// type another account attached later goes along without a right of its own, and attaching it
/// gives nobody the right to move the object.
#[tokio::test]
async fn place_remove_and_move_by_the_original_type() {
    let env = env().await;
    let root = env.rooms["root"];
    let (a, owner) = env.person("case-mover", &[]).await;
    env.admin.assign("t:case-mover", a).await.unwrap();
    let (b, tag_mover) = env.person("tag-mover", &[]).await;
    env.admin.assign("t:tag-mover", b).await.unwrap();
    let (c, blind) = env.person("case-mover-blind", &[]).await;
    env.admin.assign("t:case-mover-blind", c).await.unwrap();
    let r = rooms_under(&env, root, &["one", "two"]).await;
    // the owner creates the case, another account attaches a tag later
    let mut o = Order::new();
    o.create("c", Some(root), json!({"t:Case": {"title": "mine"}}));
    let x = owner.order(&o).await.unwrap().created["c"];
    let mut o = Order::new();
    o.attach(x, "t:Tag", json!({"word": "w"}));
    env.admin.order(&o).await.unwrap();
    let op = |kind: &str, room: Uuid| json!({"ops": [{"op": kind, "id": x.to_string(), "room": room.to_string()}]});
    let refusal = |e: i3cm_client::ClientError| {
        let i3cm_client::ClientError::Api { ref params, .. } = e else { panic!("{e:?}") };
        assert_eq!(e.error_id(), Some("rights.denied"), "{e:?}");
        params["type"].clone()
    };
    // attaching the tag gave its account no right to move the case
    let e = tag_mover.post_value("/orders", &op("place", r[0])).await.unwrap_err();
    assert_eq!(refusal(e), json!("t:Case"));
    // the owner, with `place` and `remove` on the case only: place, remove and move
    owner.post_value("/orders", &op("place", r[0])).await.unwrap();
    owner.post_value("/orders", &op("remove", root)).await.unwrap();
    assert_eq!(env.admin.get_object(x, None).await.unwrap().rooms, vec![r[0]]);
    let e = tag_mover.post_value("/orders", &op("move", r[1])).await.unwrap_err();
    assert_eq!(refusal(e), json!("t:Case"));
    owner.post_value("/orders", &op("move", r[1])).await.unwrap();
    assert_eq!(env.admin.get_object(x, None).await.unwrap().rooms, vec![r[1]]);
    // the right on a type the caller may not read does not count; the refusal names only the
    // type it reads
    let e = blind.post_value("/orders", &op("place", r[0])).await.unwrap_err();
    assert_eq!(refusal(e), json!("t:Tag"));
    let e = blind.post_value("/orders", &op("move", root)).await.unwrap_err();
    assert_eq!(refusal(e), json!("t:Tag"));
}

/// An object created in an explicit transaction moves in a later request of the same
/// transaction by the right on the type it was created with: every type it carries there counts
/// as original. In the order that creates an object, `create` in the target room serves as
/// `place`.
#[tokio::test]
async fn an_object_created_in_a_transaction_moves_by_its_type() {
    let env = env().await;
    let root = env.rooms["root"];
    let (a, mover) = env.person("case-mover", &[]).await;
    env.admin.assign("t:case-mover", a).await.unwrap();
    let r = rooms_under(&env, root, &["one", "two"]).await;
    let v = mover.post_value("/transactions", &json!({})).await.unwrap();
    let t = v["id"].as_str().unwrap().to_string();
    let ops = json!([{"op": "create", "ref": "c", "types": {"t:Case": {"title": "in a transaction"}}}]);
    let v = mover.post_value("/orders", &json!({"ops": ops, "transaction": t})).await.unwrap();
    let x = v["created"]["c"].as_str().unwrap().to_string();
    let ops = json!([{"op": "place", "id": x, "room": r[0].to_string()}, {"op": "remove", "id": x, "room": root.to_string()}]);
    mover.post_value("/orders", &json!({"ops": ops, "transaction": t})).await.unwrap();
    let ops = json!([{"op": "move", "id": x, "room": r[1].to_string()}]);
    mover.post_value("/orders", &json!({"ops": ops, "transaction": t})).await.unwrap();
    mover.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
    assert_eq!(env.admin.get_object(x.parse().unwrap(), None).await.unwrap().rooms, vec![r[1]]);
    // created and moved in one order with `create` and no `place`
    let (b, maker) = env.person("case-maker", &[]).await;
    env.admin.assign("t:case-maker", b).await.unwrap();
    let ops = json!([{"op": "create", "ref": "c", "types": {"t:Case": {"title": "moved at once"}}},
        {"op": "move", "id": "c", "room": r[0].to_string()}]);
    let v = maker.post_value("/orders", &json!({"ops": ops})).await.unwrap();
    let y: Uuid = v["created"]["c"].as_str().unwrap().parse().unwrap();
    assert_eq!(env.admin.get_object(y, None).await.unwrap().rooms, vec![r[0]]);
}

/// An object created in an explicit transaction of several requests gets its first version at
/// the end of the transaction: the types it is created with there are its original types, and
/// the right on one of them deletes or freezes it (also `_may`).
#[tokio::test]
async fn a_whole_created_in_a_transaction_keeps_its_original_types() {
    let env = env().await;
    let (a, case_ender) = env.person("case-ender", &[]).await;
    env.admin.assign("t:case-ender", a).await.unwrap();
    let mut ids = vec![];
    for title in ["deleted", "frozen"] {
        let v = env.admin.post_value("/transactions", &json!({})).await.unwrap();
        let t = v["id"].as_str().unwrap().to_string();
        let ops = json!([{"op": "create", "ref": "c", "types": {"t:Case": {"title": title}}}]);
        let v = env.admin.post_value("/orders", &json!({"ops": ops, "transaction": t})).await.unwrap();
        let id: Uuid = v["created"]["c"].as_str().unwrap().parse().unwrap();
        let ops = json!([{"op": "update", "id": id, "types": {"t:Case": {"title": format!("{title}!")}}}]);
        env.admin.post_value("/orders", &json!({"ops": ops, "transaction": t})).await.unwrap();
        env.admin.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
        let m = case_ender.get_object(id, None).await.unwrap().may.unwrap();
        assert!(m.delete && m.freeze, "{m:?}");
        ids.push(id);
    }
    end_whole(&case_ender, ids[0], "delete").await.unwrap();
    end_whole(&case_ender, ids[1], "freeze").await.unwrap();
    // in a later request of the same transaction, before its end
    let (b, maker) = env.person("case-maker", &[]).await;
    env.admin.assign("t:case-maker", b).await.unwrap();
    let v = maker.post_value("/transactions", &json!({})).await.unwrap();
    let t = v["id"].as_str().unwrap().to_string();
    let ops = json!([{"op": "create", "ref": "a", "types": {"t:Case": {"title": "a"}}},
        {"op": "create", "ref": "b", "types": {"t:Case": {"title": "b"}}}]);
    let v = maker.post_value("/orders", &json!({"ops": ops, "transaction": t})).await.unwrap();
    let (x, y) = (v["created"]["a"].as_str().unwrap().to_string(), v["created"]["b"].as_str().unwrap().to_string());
    let ops = json!([{"op": "delete", "id": x}, {"op": "freeze", "id": y}]);
    maker.post_value("/orders", &json!({"ops": ops, "transaction": t})).await.unwrap();
    maker.post_value(&format!("/transactions/{t}/end"), &json!({})).await.unwrap();
}

/// A type implied at creation (brought by another) is carried since the creation: attached
/// explicitly later, without a break, it counts as an original type. Gone with the type that
/// brought it and attached again, it is a later type; so is one whose rows have a gap.
#[tokio::test]
async fn an_implied_type_counts_only_while_carried_without_a_break() {
    let env = env().await;
    let (a, case_ender) = env.person("case-ender", &[]).await;
    env.admin.assign("t:case-ender", a).await.unwrap();
    let admin = &env.admin;
    let may_delete = async |id: Uuid| case_ender.get_object(id, None).await.unwrap().may.unwrap().delete;
    let create = async |types: Value| {
        let mut o = Order::new();
        o.create("s", None, types);
        admin.order(&o).await.unwrap().created["s"]
    };
    let attach_case = async |id: Uuid| {
        let mut o = Order::new();
        o.attach(id, "t:Case", json!({"title": "c"}));
        admin.order(&o).await.unwrap();
    };
    // implied at creation, explicit later: carried since the creation
    let x = create(json!({"t:CaseKit": {"kit": "k"}})).await;
    assert!(!may_delete(x).await, "the right on an implied type alone does not count");
    attach_case(x).await;
    assert!(may_delete(x).await);
    end_whole(&case_ender, x, "delete").await.unwrap();
    // gone with the kit, attached again: a later type
    let y = create(json!({"t:CaseKit": {"kit": "k"}, "t:Tag": {"word": "w"}})).await;
    let mut o = Order::new();
    o.detach(y, "t:CaseKit");
    admin.order(&o).await.unwrap();
    attach_case(y).await;
    assert!(!may_delete(y).await);
    assert_eq!(end_whole(&case_ender, y, "delete").await, Err(Some("rights.denied".into())));
    // rows with a gap (no detach recorded): a later type as well
    let z = create(json!({"t:Case": {"title": "c"}})).await;
    assert!(may_delete(z).await);
    let c = env.store.client().await.unwrap();
    c.batch_execute(&format!(
        "UPDATE object_type SET valid_to = valid_from + 1 WHERE object_id = '{z}' AND type_name = 't:Case'; \
         INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) SELECT tenant_id, object_id, type_name, false, \
         valid_from + 2 FROM object_type WHERE object_id = '{z}' AND type_name = 't:Case'"
    ))
    .await
    .unwrap();
    assert!(!may_delete(z).await);
}

/// A part the caller cannot read, locked by someone else (an open transaction that wrote it, a
/// lock), stops the delete of its whole with 409 `lock.held`, naming neither the part nor the
/// holder; not with `rights.denied` as if the whole were unknown.
#[tokio::test]
async fn a_locked_part_the_caller_cannot_read_stops_the_delete_as_a_lock() {
    let env = env().await;
    let ops = json!([
        {"op": "create", "ref": "s", "types": {"t:Scan": {"label": "whole"}}},
        {"op": "create", "ref": "p", "types": {"t:Page": {"n": 1}}},
        {"op": "link", "reference": "t:Page.scan", "from": "p", "to": "s"}
    ]);
    let v = env.admin.post_value("/orders", &json!({"ops": ops})).await.unwrap();
    let (scan, page) = (v["created"]["s"].as_str().unwrap().to_string(), v["created"]["p"].as_str().unwrap().to_string());
    env.admin.post_value("/locks", &json!({"objects": [page], "mode": "write", "ttl": 60})).await.unwrap();
    let (a, ender) = env.person("scan-ender", &[]).await;
    env.admin.assign("t:scan-ender", a).await.unwrap();
    let e = ender.post_value("/orders", &json!({"ops": [{"op": "delete", "id": scan}]})).await.unwrap_err();
    let i3cm_client::ClientError::Api { status, params, .. } = &e else { panic!("{e:?}") };
    assert_eq!((*status, e.error_id()), (409, Some("lock.held")), "{e:?}");
    assert!(params.get("id").is_none() && params.get("holder").is_none(), "{e:?}");
}

/// The rooms that count for deleting a whole are all of its live placements, as before the
/// transition rule: a page that lies in a room only through its scan is deleted by who may delete
/// pages there.
#[tokio::test]
async fn delete_a_whole_in_a_room_it_lies_in_through_its_whole() {
    let env = env().await;
    let root = env.rooms["root"];
    let ops = json!([
        {"op": "create", "ref": "a", "room": root, "types": {"base:Room": {"name": "ra"}}},
        {"op": "create", "ref": "b", "room": root, "types": {"base:Room": {"name": "rb"}}},
        {"op": "create", "ref": "s", "room": "a", "types": {"t:Scan": {"label": "whole"}}},
        {"op": "create", "ref": "p", "room": "b", "types": {"t:Page": {"n": 1}}},
        {"op": "link", "reference": "t:Page.scan", "from": "p", "to": "s"}
    ]);
    let v = env.admin.post_value("/orders", &json!({"ops": ops})).await.unwrap();
    let uuid = |k: &str| -> Uuid { v["created"][k].as_str().unwrap().parse().unwrap() };
    let (ra, page) = (uuid("a"), uuid("p"));
    let view = env.admin.get_q_value(&format!("/objects/{page}"), &[]).await.unwrap();
    assert!(view["placements"].as_array().unwrap().contains(&json!({"room": ra.to_string(), "origin": "whole"})), "{view}");
    let (u, uc) = env.person("page-ender", &[]).await;
    env.admin.assign_in("t:page-ender", u, ra).await.unwrap();
    assert!(uc.get_object(page, None).await.unwrap().may.unwrap().delete);
    end_whole(&uc, page, "delete").await.unwrap();
}

/// c) A facet never counts for the whole: the right on it, attached later or from the start,
/// detaches it, and deletes or freezes nothing else.
#[tokio::test]
async fn a_facet_right_never_ends_the_whole() {
    let env = env().await;
    let (a, marker) = env.person("mark-ender", &[]).await;
    env.admin.assign("t:mark-ender", a).await.unwrap();
    let later = case_with(&env, &[("t:CaseMark", json!({"mark": "m"}))]).await;
    let mut o = Order::new();
    o.create("c", None, json!({"t:Case": {"title": "marked"}, "t:CaseMark": {"mark": "m"}}));
    let born = env.admin.order(&o).await.unwrap().created["c"];
    for x in [later, born] {
        let m = marker.get_object(x, None).await.unwrap().may.unwrap();
        assert!(!m.delete && !m.freeze, "{m:?}");
        assert_eq!(end_whole(&marker, x, "delete").await, Err(Some("rights.denied".into())));
        assert_eq!(end_whole(&marker, x, "freeze").await, Err(Some("rights.denied".into())));
        let mut o = Order::new();
        o.detach(x, "t:CaseMark");
        marker.order(&o).await.unwrap();
    }
}

#[tokio::test]
async fn client_save_returns_a_conflict_as_a_result_with_the_current_state() {
    let env = env().await;
    let (id, _) = env.person("sara", &[]).await;
    let read = env.admin.get_versioned(id).await.unwrap();
    // someone else writes first
    let mut o = Order::new();
    o.update(id, json!({"base:Person": {"lastName": "sara-a"}}));
    env.admin.order(&o).await.unwrap();
    let r = env.admin.save(&read, json!({"base:Person": {"lastName": "sara-b"}})).await.unwrap();
    let i3cm_sdk::Saved::Conflict(c) = r else { panic!("expected a conflict, got {r:?}") };
    let cur = c.current(&id.to_string()).expect("current state");
    assert!(cur.version > read.version);
    assert!(cur.value.to_string().contains("sara-a"), "current state: {}", cur.value);
    // decide on the current state and write again: saved
    let r = env.admin.save(&cur, json!({"base:Person": {"lastName": "sara-b"}})).await.unwrap();
    assert!(matches!(r, i3cm_sdk::Saved::Saved(v) if v > cur.version), "{r:?}");
    assert_eq!(env.admin.get_object(id, None).await.unwrap().attr("lastName"), Some(&json!("sara-b")));
}

/// Hints (and translated descriptions) in the caller's language; English where a language is
/// not offered, and the code's own hints stay as written.
#[tokio::test]
async fn hints_follow_accept_language() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let get = |lang: &'static str| {
        let (http, base, token) = (http.clone(), base.clone(), env.init.token.clone());
        async move {
            let r = http
                .get(format!("{base}/v1/objects/{}", Uuid::new_v4()))
                .bearer_auth(token)
                .header("accept-language", lang)
                .send()
                .await
                .unwrap();
            let cl = r.headers().get("content-language").map(|v| v.to_str().unwrap().to_string());
            (r.status().as_u16(), cl, r.json::<Value>().await.unwrap())
        }
    };
    let (code, cl, v) = get("de-DE,de;q=0.9").await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");
    assert_eq!(v["hint"], json!("prüfe die Kennung; vielleicht fehlt dir das Leserecht am Objekt"), "{v}");
    assert_eq!(v["description"], json!("das Objekt gibt es nicht, oder du darfst es nicht sehen"), "{v}");
    assert_eq!(cl.as_deref(), Some("de"));
    let (_, cl, v) = get("fr").await;
    assert_eq!(v["hint"].as_str(), i3cm_core::hints::hint_for("object.not_found"), "{v}");
    assert_eq!(cl, None);
    // errors refused before an endpoint are translated too
    let r = http.get(format!("{base}/v1/objects/xyz")).bearer_auth(&env.init.token).header("accept-language", "de").send().await.unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["hint"], json!("prüfe die Kennung (eine UUID) und den JSON-Körper an der API-Referenz"), "{v}");
}

/// A list of objects whose display name uses attributes of a host type asks the database a fixed
/// number of times per page, and attributes of a host part the caller may not read stay out.
#[tokio::test]
async fn list_display_names_from_hosts_without_a_query_per_object() {
    let env = env().await;
    let mut o = Order::new();
    for i in 0..100 {
        o.create(&format!("n{i}"), None, json!({"t:LeaveRequest": {"days": 5 + i}, "t:LeaveNote": {"mark": "m"}}));
    }
    env.admin.order(&o).await.unwrap();
    let q = i3cm_store::read::ListQuery { limit: Some(100), ..Default::default() };
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let (list, trips) = i3cm_store::read::count_trips(env.store.list(&ctx, "t:LeaveNote", &q, "en")).await;
    let list = list.unwrap();
    assert_eq!(list.len(), 100);
    assert!(
        list.iter().all(|s| s.display_name.starts_with("m ") && s.display_name.len() > 2),
        "host attribute in the name: {:?}",
        list[0].display_name
    );
    assert!(trips <= 3, "a page of 100 asked the database {trips} times");
    // a reader of the notes only: the request's days never appear in the name
    let (pid, _) = env.person("notes-only", &[]).await;
    env.admin.assign("t:read-notes", pid).await.unwrap();
    let ctx = env.store.ctx(env.init.tenant, pid).await.unwrap();
    let list = env.store.list(&ctx, "t:LeaveNote", &q, "en").await.unwrap();
    assert_eq!(list.len(), 100);
    assert!(list.iter().all(|s| s.display_name.trim() == "m"), "attributes of an unreadable host leaked: {:?}", list[0].display_name);
}

// ---- sign-in through invitations, devices, the last administrator --------------------------

/// A raw request: bearer token and/or device cookie, `X-I3cm-Request` on demand, a source
/// address of its own (the redeem limit counts per address).
#[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
async fn raw(
    env: &Env,
    method: &str,
    path: &str,
    body: Option<Value>,
    bearer: Option<&str>,
    cookie: Option<&str>,
    header: bool,
    ip: &str,
) -> (u16, reqwest::header::HeaderMap, Value) {
    // the test client stands for a proxy on the loopback address that names the source address
    static PROXY: std::sync::Once = std::sync::Once::new();
    PROXY.call_once(|| unsafe { std::env::set_var("I3CM_TRUSTED_PROXIES", "127.0.0.1") });
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let mut r = reqwest::Client::new().request(m, format!("{}{}", env.admin.base_url(), path)).header("x-real-ip", ip);
    if let Some(b) = body {
        r = r.json(&b);
    }
    if let Some(t) = bearer {
        r = r.bearer_auth(t);
    }
    if let Some(c) = cookie {
        r = r.header("cookie", format!("i3cm_device={c}"));
    }
    if header {
        r = r.header("x-i3cm-request", "1");
    }
    let resp = r.send().await.unwrap();
    let st = resp.status().as_u16();
    let h = resp.headers().clone();
    let text = resp.text().await.unwrap();
    (st, h, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

/// The device token from a `Set-Cookie` header.
fn set_cookie_token(h: &reqwest::header::HeaderMap) -> String {
    let c = h.get("set-cookie").unwrap().to_str().unwrap();
    c.split(';').next().unwrap().trim().strip_prefix("i3cm_device=").unwrap().to_string()
}

fn some_ip() -> String {
    let b = Uuid::new_v4().into_bytes();
    format!("10.{}.{}.{}", b[0], b[1], b[2])
}

async fn invite(env: &Env, bearer: &str, account: Option<Uuid>) -> (u16, Value) {
    let body = match account {
        Some(a) => json!({"account": a}),
        None => json!({}),
    };
    let (st, _, v) = raw(env, "POST", "/v1/invitations", Some(body), Some(bearer), None, false, "127.0.0.1").await;
    (st, v)
}

async fn redeem(env: &Env, secret: &str, ip: &str) -> (u16, reqwest::header::HeaderMap, Value) {
    raw(env, "POST", "/v1/invitations/redeem", Some(json!({"secret": secret, "deviceName": "laptop"})), None, None, true, ip).await
}

#[tokio::test]
async fn invitations_are_redeemed_once() {
    let env = env().await;
    let ip = some_ip();
    let (lea_id, lea) = env.person("lea-inv", &[]).await;
    let lea_token = lea.issue_token(None, None, None).await.unwrap().token;
    let err = |v: &Value| v["error_id"].as_str().unwrap_or("").to_string();
    // the administrator invites a person; the link carries the secret in the fragment
    let (st, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    assert_eq!(st, 200, "{inv}");
    let secret = inv["secret"].as_str().unwrap().to_string();
    assert!(secret.len() >= 46, "256 bits base64url: {secret}");
    assert!(inv["link"].as_str().unwrap().ends_with(&format!("/#invite={secret}")));
    // without the request header: refused, the invitation stays open
    let (st, _, v) = raw(&env, "POST", "/v1/invitations/redeem", Some(json!({"secret": secret})), None, None, false, &ip).await;
    assert_eq!((st, err(&v).as_str()), (400, "auth.request_header_missing"));
    let (st, h, v) = redeem(&env, &secret, &ip).await;
    assert_eq!(st, 200, "{v}");
    assert!(!v.to_string().contains("bt_"), "no token in the body: {v}");
    let device = set_cookie_token(&h);
    let (st, _, me) = raw(&env, "GET", "/v1/me", None, None, Some(&device), false, &ip).await;
    assert_eq!((st, me["id"].as_str().map(str::to_string)), (200, Some(lea_id.to_string())));
    // once only
    let (st, _, v) = redeem(&env, &secret, &ip).await;
    assert_eq!((st, err(&v).as_str()), (401, "invitation.used"));
    // expired and revoked
    let (_, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    env.store
        .client()
        .await
        .unwrap()
        .execute(
            "UPDATE t_base_invitation SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=$1 AND valid_to IS NULL",
            &[&Uuid::parse_str(inv["id"].as_str().unwrap()).unwrap()],
        )
        .await
        .unwrap();
    assert_eq!(err(&redeem(&env, inv["secret"].as_str().unwrap(), &ip).await.2), "invitation.expired");
    let (_, inv) = invite(&env, &lea_token, None).await;
    let (st, _, _) =
        raw(&env, "DELETE", &format!("/v1/invitations/{}", inv["id"].as_str().unwrap()), None, Some(&lea_token), None, false, &ip).await;
    assert_eq!(st, 200);
    assert_eq!(err(&redeem(&env, inv["secret"].as_str().unwrap(), &ip).await.2), "invitation.revoked");
    assert_eq!(err(&redeem(&env, "inv_nothing", &ip).await.2), "invitation.unknown");
    // two concurrent redemptions: exactly one device
    let (_, inv) = invite(&env, &lea_token, None).await;
    let s = inv["secret"].as_str().unwrap().to_string();
    let tries = futures_util::future::join_all((0..6).map(|i| {
        let (env, s) = (&env, s.clone());
        async move { redeem(env, &s, &format!("10.200.0.{i}")).await.0 }
    }))
    .await;
    assert_eq!(tries.iter().filter(|c| **c == 200).count(), 1, "{tries:?}");
    assert!(tries.iter().all(|c| *c == 200 || *c == 401), "{tries:?}");
    // not for agents or drones; another account only by an administrator
    let agent = env
        .admin
        .order(Order::new().create("a", None, json!({"base:AgentAccount": {"login": "bot-inv", "purpose": "test"}})))
        .await
        .unwrap()
        .created["a"];
    let (st, v) = invite(&env, &env.init.token, Some(agent)).await;
    assert_eq!((st, err(&v).as_str()), (400, "invitation.not_human"));
    let (st, v) = invite(&env, &lea_token, Some(env.init.admin_account)).await;
    assert_eq!((st, err(&v).as_str()), (404, "rights.denied"));
    let (st, _, v) = raw(&env, "POST", "/v1/invitations", Some(json!({"ttl": 721})), Some(&lea_token), None, false, &ip).await;
    assert_eq!((st, err(&v).as_str()), (400, "invitation.bad_ttl"));
    // the list carries no secrets; a person sees only invitations for herself
    let (_, _, mine) = raw(&env, "GET", "/v1/invitations", None, Some(&lea_token), None, false, &ip).await;
    assert!(mine.as_array().unwrap().iter().all(|i| i["account"] == json!(lea_id) && i.get("secret").is_none()), "{mine}");
    assert!(
        mine.as_array().unwrap().iter().any(|i| i["state"] == "revoked") && mine.as_array().unwrap().iter().any(|i| i["state"] == "used")
    );
    // a signed-in browser is not switched without being asked
    let (_, inv) = invite(&env, &lea_token, None).await;
    let body = json!({"secret": inv["secret"], "deviceName": "phone"});
    let (st, _, v) = raw(&env, "POST", "/v1/invitations/redeem", Some(body.clone()), None, Some(&device), true, &ip).await;
    assert_eq!((st, err(&v).as_str()), (409, "invitation.session_active"));
    let mut b = body;
    b["replace"] = json!(true);
    let (st, _, v) = raw(&env, "POST", "/v1/invitations/redeem", Some(b), None, Some(&device), true, &ip).await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn the_device_cookie_is_safe() {
    let env = env().await;
    let ip = some_ip();
    let (lea_id, _) = env.person("lea-cookie", &[]).await;
    let (_, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    let (_, h, _) = redeem(&env, inv["secret"].as_str().unwrap(), &ip).await;
    let c = h.get("set-cookie").unwrap().to_str().unwrap().to_string();
    for part in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/v1"] {
        assert!(c.split(';').any(|p| p.trim() == part), "{part} missing: {c}");
    }
    assert_eq!(h.get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
    let device = set_cookie_token(&h);
    let create = json!({"types": {"base:Group": {"name": "via cookie"}}});
    // reading needs no header; changing does, with the cookie only
    assert_eq!(raw(&env, "GET", "/v1/me", None, None, Some(&device), false, &ip).await.0, 200);
    let (st, _, v) = raw(&env, "POST", "/v1/objects", Some(create.clone()), None, Some(&device), false, &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (400, Some("auth.request_header_missing")));
    let (st, _, v) = raw(&env, "POST", "/v1/objects", Some(create.clone()), None, Some(&device), true, &ip).await;
    assert_ne!(v["error_id"].as_str(), Some("auth.request_header_missing"), "{st} {v}");
    // a bearer request needs no header
    let (st, _, v) = raw(&env, "POST", "/v1/objects", Some(create), Some(&env.init.token), None, false, &ip).await;
    assert_eq!(st, 200, "{v}");
    // no CORS with credentials, also not for a preflight from another origin
    let resp = reqwest::Client::new()
        .request(reqwest::Method::OPTIONS, format!("{}/v1/me", env.admin.base_url()))
        .header("origin", "https://elsewhere.example")
        .header("access-control-request-method", "POST")
        .send()
        .await
        .unwrap();
    assert!(resp.headers().get("access-control-allow-credentials").is_none());
    assert!(resp.headers().get("access-control-allow-origin").is_none());
    let (_, h, _) = raw(&env, "GET", "/v1/me", None, None, Some(&device), false, &ip).await;
    assert!(h.get("access-control-allow-credentials").is_none());
}

#[tokio::test]
async fn devices_are_listed_and_revoked() {
    let env = env().await;
    let ip = some_ip();
    let (lea_id, lea) = env.person("lea-dev", &[]).await;
    let lea_token = lea.issue_token(None, None, None).await.unwrap().token;
    let (_, inv) = invite(&env, &lea_token, None).await;
    let (_, h, v) = redeem(&env, inv["secret"].as_str().unwrap(), &ip).await;
    let lea_device = set_cookie_token(&h);
    let lea_device_id = v["device"].as_str().unwrap().to_string();
    let (_, _, list) = raw(&env, "GET", "/v1/devices", None, None, Some(&lea_device), false, &ip).await;
    let list = list.as_array().unwrap().clone();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0]["name"].as_str(), list[0]["current"].as_bool()), (Some("laptop"), Some(true)));
    // the administrator's device: lea cannot revoke it
    let (_, inv) = invite(&env, &env.init.token, None).await;
    let (_, _, v) = redeem(&env, inv["secret"].as_str().unwrap(), &ip).await;
    let admin_device = v["device"].as_str().unwrap().to_string();
    let (st, _, v) = raw(&env, "DELETE", &format!("/v1/devices/{admin_device}"), None, None, Some(&lea_device), true, &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("device.not_found")));
    let (st, _, v) =
        raw(&env, "GET", &format!("/v1/devices?account={}", env.init.admin_account), None, None, Some(&lea_device), false, &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("rights.denied")), "no silent fallback to one's own devices");
    // an administrator revokes lea's device: it gets 401 from then on
    let (st, _, v) = raw(&env, "DELETE", &format!("/v1/devices/{lea_device_id}"), None, Some(&env.init.token), None, false, &ip).await;
    assert_eq!(st, 200, "{v}");
    let (st, _, v) = raw(&env, "GET", "/v1/me", None, None, Some(&lea_device), false, &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (401, Some("auth.revoked_token")));
    // a device unused for longer than 90 days lapses
    let (_, inv) = invite(&env, &lea_token, None).await;
    let (_, h, v) = redeem(&env, inv["secret"].as_str().unwrap(), &ip).await;
    let d2 = set_cookie_token(&h);
    env.store.client().await.unwrap()
        .batch_execute(&format!(
            "INSERT INTO token_use (tenant_id, object_id, last_used) SELECT tenant_id, id, now() - interval '91 days' FROM object WHERE id='{0}' \
             ON CONFLICT (tenant_id, object_id) DO UPDATE SET last_used=EXCLUDED.last_used; \
             UPDATE object SET created_at = now() - interval '100 days' WHERE id='{0}'",
            Uuid::parse_str(v["device"].as_str().unwrap()).unwrap()
        ))
        .await.unwrap();
    let (st, _, v) = raw(&env, "GET", "/v1/me", None, None, Some(&d2), false, &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (401, Some("auth.unused_token")));
    let _ = lea_id;
}

#[tokio::test]
async fn the_last_admin_keeps_a_way_in() {
    let env = env().await;
    let ip = some_ip();
    let last = |v: &Value| assert_eq!(v["error_id"].as_str(), Some("tenant.last_admin"), "{v}");
    // a second administrator, deactivated, with a token that is still valid
    let (bob_id, bob) = env.person("bob-last", &[env.init.admin_group]).await;
    let bob_token = bob.issue_token(None, None, None).await.unwrap().token;
    let mut o = Order::new();
    o.update(bob_id, json!({"base:PersonAccount": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    // the administrator signs in on a device, then gives up the start token
    let (_, inv) = invite(&env, &env.init.token, None).await;
    let (_, h, v) = redeem(&env, inv["secret"].as_str().unwrap(), &ip).await;
    let device = set_cookie_token(&h);
    let device_id = v["device"].as_str().unwrap().to_string();
    // a device from a self-invitation never outlives the token it was made with (a one-day start key)
    let exp = chrono::DateTime::parse_from_rfc3339(v["expiresAt"].as_str().unwrap()).unwrap();
    assert!(exp < chrono::Utc::now() + chrono::Duration::days(2), "capped by the start key: {exp}");
    let max_age: i64 =
        h.get("set-cookie").unwrap().to_str().unwrap().split(';').find_map(|p| p.trim().strip_prefix("Max-Age=")).unwrap().parse().unwrap();
    assert!(max_age <= 86_400 + 60, "cookie lifetime follows the device: {max_age}");
    let start = env.admin.tokens().await.unwrap().into_iter().find(|t| t.account == env.init.admin_account).unwrap().id;
    let (st, _, v) = raw(&env, "DELETE", &format!("/v1/tokens/{start}"), None, None, Some(&device), true, &ip).await;
    assert_eq!(st, 200, "{v}");
    // the device is the last way in: refused, for devices and for tokens alike
    let (st, _, v) = raw(&env, "DELETE", &format!("/v1/devices/{device_id}"), None, None, Some(&device), true, &ip).await;
    assert_eq!(st, 409);
    last(&v);
    let (_, _, v) = raw(&env, "DELETE", &format!("/v1/tokens/{device_id}"), None, None, Some(&device), true, &ip).await;
    last(&v);
    // an expired token of the administrator does not count
    let (st, _, t) = raw(&env, "POST", "/v1/tokens", Some(json!({"label": "old"})), None, Some(&device), true, &ip).await;
    assert_eq!(st, 200, "{t}");
    env.store
        .client()
        .await
        .unwrap()
        .execute(
            "UPDATE t_base_token SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=$1 AND valid_to IS NULL",
            &[&Uuid::parse_str(t["id"].as_str().unwrap()).unwrap()],
        )
        .await
        .unwrap();
    last(&raw(&env, "DELETE", &format!("/v1/devices/{device_id}"), None, None, Some(&device), true, &ip).await.2);
    // nor the valid token of the deactivated administrator (bob, see above)
    // signing out needs the request header too (it revokes the device)
    let (st, _, v) = raw(&env, "POST", "/v1/session/signout", None, None, Some(&device), false, &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (400, Some("auth.request_header_missing")));
    // signing out removes the cookie, the device stays valid and the answer says why
    let (st, h, v) = raw(&env, "POST", "/v1/session/signout", None, None, Some(&device), true, &ip).await;
    assert_eq!((st, v["revoked"].as_bool(), v["reason"].as_str()), (200, Some(false), Some("tenant.last_admin")), "{v}");
    let c = h.get("set-cookie").unwrap().to_str().unwrap();
    assert!(c.starts_with("i3cm_device=;") && c.contains("Max-Age=0"), "{c}");
    assert_eq!(raw(&env, "GET", "/v1/me", None, None, Some(&device), false, &ip).await.0, 200);
    // with an active second administrator holding a valid token, the device may go
    let (st, _, v) = raw(
        &env,
        "PATCH",
        &format!("/v1/objects/{bob_id}"),
        Some(json!({"types": {"base:PersonAccount": {"deactivated": false}}})),
        None,
        Some(&device),
        true,
        &ip,
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let (st, h, v) = raw(&env, "POST", "/v1/session/signout", None, None, Some(&device), true, &ip).await;
    assert_eq!((st, v["revoked"].as_bool()), (200, Some(true)), "{v}");
    assert!(h.get("set-cookie").unwrap().to_str().unwrap().contains("Max-Age=0"));
    assert_eq!(raw(&env, "GET", "/v1/me", None, None, Some(&device), false, &ip).await.0, 401);
    let _ = bob_token;
}

#[tokio::test]
async fn redeem_attempts_are_limited() {
    let env = env().await;
    let ip = some_ip();
    for _ in 0..10 {
        let (st, _, v) = redeem(&env, "inv_wrong", &ip).await;
        assert_eq!((st, v["error_id"].as_str()), (401, Some("invitation.unknown")));
    }
    let (st, h, v) = redeem(&env, "inv_wrong", &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (429, Some("invitation.rate_limited")), "{v}");
    assert!(h.get("retry-after").is_some() && v["hint"].as_str().is_some());
    // another address is not affected; after a while the address may try again
    assert_eq!(redeem(&env, "inv_wrong", &some_ip()).await.0, 401);
    tokio::time::sleep(std::time::Duration::from_millis(6500)).await;
    assert_eq!(redeem(&env, "inv_wrong", &ip).await.0, 401);
}

async fn peek(env: &Env, secret: &str, ip: &str) -> (u16, Value) {
    let (st, _, v) = raw(env, "POST", "/v1/invitations/peek", Some(json!({"secret": secret})), None, None, true, ip).await;
    (st, v)
}

#[tokio::test]
async fn an_invitation_is_looked_up_without_redeeming_it() {
    let env = env().await;
    let ip = some_ip();
    let (lea_id, lea) = env.person("lea-peek", &[]).await;
    let lea_token = lea.issue_token(None, None, None).await.unwrap().token;
    let (_, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    let secret = inv["secret"].as_str().unwrap().to_string();
    // without the request header: refused
    let (st, _, v) = raw(&env, "POST", "/v1/invitations/peek", Some(json!({"secret": secret})), None, None, false, &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (400, Some("auth.request_header_missing")));
    // whom it signs in, twice: nothing is used up, no cookie is set
    for _ in 0..2 {
        let (st, h, v) = raw(&env, "POST", "/v1/invitations/peek", Some(json!({"secret": secret})), None, None, true, &ip).await;
        assert_eq!(st, 200, "{v}");
        assert!(h.get("set-cookie").is_none(), "no cookie");
        assert_eq!(v["account"], json!(lea_id), "{v}");
        assert_eq!(v["displayName"], json!("Lea lea-peek"), "{v}");
        assert_eq!(v["tenant"]["id"], json!(env.init.tenant), "{v}");
        assert!(v["tenant"]["name"].as_str().is_some_and(|n| !n.is_empty()), "{v}");
        assert!(!v.to_string().contains("bt_") && v.get("device").is_none(), "{v}");
    }
    // the invitation still redeems once
    let (st, h, v) = redeem(&env, &secret, &ip).await;
    assert_eq!(st, 200, "{v}");
    // a browser whose device was revoked still looks a new invitation up (and redeems it)
    let device = set_cookie_token(&h);
    let (_, _, devs) = raw(&env, "GET", &format!("/v1/devices?account={lea_id}"), None, Some(&env.init.token), None, false, &ip).await;
    let dev = devs.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    let (st, _, v) = raw(&env, "DELETE", &format!("/v1/devices/{dev}"), None, Some(&env.init.token), None, false, &ip).await;
    assert_eq!(st, 200, "{v}");
    let (_, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    let (st, _, v) =
        raw(&env, "POST", "/v1/invitations/peek", Some(json!({"secret": inv["secret"]})), None, Some(&device), true, &ip).await;
    assert_eq!((st, v["account"].clone()), (200, json!(lea_id)), "{v}");
    // used, expired, revoked, unknown, a claim and an agent's invitation answer alike
    let mut gone = vec![secret.clone(), "inv_nothing".to_string(), "clm_nothing".to_string()];
    let (_, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    env.store
        .client()
        .await
        .unwrap()
        .execute(
            "UPDATE t_base_invitation SET \"expiresAt\" = now() - interval '1 second' WHERE object_id=$1 AND valid_to IS NULL",
            &[&Uuid::parse_str(inv["id"].as_str().unwrap()).unwrap()],
        )
        .await
        .unwrap();
    gone.push(inv["secret"].as_str().unwrap().to_string());
    let (_, inv) = invite(&env, &lea_token, None).await;
    let (st, _, _) =
        raw(&env, "DELETE", &format!("/v1/invitations/{}", inv["id"].as_str().unwrap()), None, Some(&lea_token), None, false, &ip).await;
    assert_eq!(st, 200);
    gone.push(inv["secret"].as_str().unwrap().to_string());
    env.admin.assign("base:agentInviter", lea_id).await.unwrap();
    let (st, _, agent) =
        raw(&env, "POST", "/v1/agent-invitations", Some(json!({"label": "peek agent", "mode": "own"})), Some(&lea_token), None, false, &ip)
            .await;
    assert_eq!(st, 200, "{agent}");
    gone.push(agent["secret"].as_str().unwrap().to_string());
    // an open invitation of an account deactivated afterwards
    let (bo_id, _) = env.person("bo-peek", &[]).await;
    let (_, inv) = invite(&env, &env.init.token, Some(bo_id)).await;
    env.admin.order(Order::new().update(bo_id, json!({"base:PersonAccount": {"deactivated": true}}))).await.unwrap();
    gone.push(inv["secret"].as_str().unwrap().to_string());
    let mut bodies = Vec::new();
    for g in &gone {
        let (st, v) = peek(&env, g, &some_ip()).await;
        assert_eq!((st, v["error_id"].as_str()), (404, Some("invitation.unknown")), "{g}: {v}");
        assert_eq!(v.as_object().map(|o| o.contains_key("account")), Some(false), "{v}");
        bodies.push(v);
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "alike: {bodies:?}");
    // peek and redeem count against one limit per address
    let ip = some_ip();
    for _ in 0..5 {
        assert_eq!(peek(&env, "inv_wrong", &ip).await.0, 404);
        assert_eq!(redeem(&env, "inv_wrong", &ip).await.0, 401);
    }
    let (st, v) = peek(&env, "inv_wrong", &ip).await;
    assert_eq!((st, v["error_id"].as_str()), (429, Some("invitation.rate_limited")), "{v}");
}

#[tokio::test]
async fn device_names_and_numbers_are_limited() {
    let env = env().await;
    let (lea_id, _) = env.person("lea-many", &[]).await;
    let (_, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    let long = "x".repeat(101);
    let (st, _, v) = raw(
        &env,
        "POST",
        "/v1/invitations/redeem",
        Some(json!({"secret": inv["secret"], "deviceName": long})),
        None,
        None,
        true,
        &some_ip(),
    )
    .await;
    assert_eq!((st, v["error_id"].as_str()), (400, Some("device.bad_name")));
    // up to 20 devices, redeemed concurrently: never more
    let mut secrets = vec![inv["secret"].as_str().unwrap().to_string()];
    for _ in 0..21 {
        secrets.push(invite(&env, &env.init.token, Some(lea_id)).await.1["secret"].as_str().unwrap().to_string());
    }
    let codes = futures_util::future::join_all(secrets.iter().map(|s| {
        let env = &env;
        async move { redeem(env, s, &some_ip()).await }
    }))
    .await;
    let ok = codes.iter().filter(|c| c.0 == 200).count();
    assert_eq!(ok, 20, "{:?}", codes.iter().map(|c| (c.0, c.2["error_id"].clone())).collect::<Vec<_>>());
    assert!(codes.iter().filter(|c| c.0 != 200).all(|c| c.2["error_id"] == "device.too_many"));
    // a refused redemption leaves the invitation open: after freeing a place it works
    let refused = secrets.iter().zip(&codes).find(|(_, c)| c.0 != 200).map(|(s, _)| s.clone()).unwrap();
    let one = codes.iter().find(|c| c.0 == 200).unwrap().2["device"].as_str().unwrap().to_string();
    assert_eq!(raw(&env, "DELETE", &format!("/v1/devices/{one}"), None, Some(&env.init.token), None, false, "127.0.0.1").await.0, 200);
    let (st, _, v) = redeem(&env, &refused, &some_ip()).await;
    assert_eq!(st, 200, "the refused invitation is still open: {v}");
}

// ---- WOPI (online office) -------------------------------------------------------------------

/// The office side of the WOPI tests: signs calls with its proof key like Collabora does.
struct Office {
    http: reqwest::Client,
    base: String,
    key: ring::signature::RsaKeyPair,
}

fn proof_key(k: &ring::signature::RsaKeyPair) -> i3cm_api::wopi::ProofKey {
    use ring::signature::KeyPair;
    let p = k.public_key();
    let der = p.as_ref();
    // RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER }
    fn read(d: &[u8], at: &mut usize) -> Vec<u8> {
        assert_eq!(d[*at], 0x02);
        *at += 1;
        let mut len = d[*at] as usize;
        *at += 1;
        if len & 0x80 != 0 {
            let n = len & 0x7f;
            len = 0;
            for _ in 0..n {
                len = (len << 8) | d[*at] as usize;
                *at += 1;
            }
        }
        let mut v = d[*at..*at + len].to_vec();
        *at += len;
        while v.len() > 1 && v[0] == 0 {
            v.remove(0);
        }
        v
    }
    let mut at = 1;
    if der[at] & 0x80 != 0 {
        at += 1 + (der[at] & 0x7f) as usize;
    } else {
        at += 1;
    }
    let modulus = read(der, &mut at);
    let exponent = read(der, &mut at);
    i3cm_api::wopi::ProofKey { modulus, exponent }
}

fn office_keys() -> (ring::signature::RsaKeyPair, ring::signature::RsaKeyPair) {
    (
        ring::signature::RsaKeyPair::from_der(include_bytes!("fixtures/wopi-test-key.der")).unwrap(),
        ring::signature::RsaKeyPair::from_der(include_bytes!("fixtures/wopi-test-key-old.der")).unwrap(),
    )
}

/// The external base URL the office signs (behind a proxy, like a real instance).
const PUBLIC: &str = "https://erp.example.test";
/// The WOPI settings are per instance: the WOPI tests take turns.
static WOPI_TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Switch the WOPI host on for a test server (all WOPI tests use the same keys and mode).
fn wopi_on(base: &str) -> Office {
    let (cur, old) = office_keys();
    i3cm_api::wopi::configure(i3cm_api::wopi::WopiConfig {
        public_url: PUBLIC.to_string(),
        mode: i3cm_api::wopi::ProofMode::Enforce,
        current: Some(proof_key(&cur)),
        old: Some(proof_key(&old)),
        actions: vec![i3cm_api::wopi::Action {
            ext: "docx".into(),
            name: "edit".into(),
            urlsrc: "https://office.test/browser/x/cool.html?<ui=UI_LLCC&>".into(),
        }],
    });
    // just read: a refused proof does not wait for another read (tests of that say so)
    i3cm_api::wopi::discovery_read();
    Office { http: reqwest::Client::new(), base: base.trim_end_matches('/').to_string(), key: cur }
}

fn ticks_now(offset_secs: i64) -> i64 {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + offset_secs;
    621_355_968_000_000_000 + s * 10_000_000
}

impl Office {
    fn sign_with(&self, key: &ring::signature::RsaKeyPair, token: &str, url: &str, ticks: i64) -> String {
        use base64::Engine as _;
        let msg = i3cm_api::wopi::proof_input(token, url, ticks);
        let mut sig = vec![0u8; key.public().modulus_len()];
        key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), &msg, &mut sig).unwrap();
        base64::engine::general_purpose::STANDARD.encode(sig)
    }

    /// A WOPI call on `/wopi/files/{id}{suffix}` with proof (`proof: None` = sign correctly).
    #[allow(clippy::too_many_arguments)] // one struct for them would touch every caller
    async fn call(
        &self,
        method: reqwest::Method,
        id: Uuid,
        suffix: &str,
        token: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
        proof: Option<(String, i64)>,
    ) -> reqwest::Response {
        let url = format!("{}/wopi/files/{id}{suffix}?access_token={token}", self.base);
        let signed = format!("{PUBLIC}/wopi/files/{id}{suffix}?access_token={token}");
        let (sig, ticks) = proof.unwrap_or_else(|| {
            let t = ticks_now(0);
            (self.sign_with(&self.key, token, &signed, t), t)
        });
        let mut rb = self.http.request(method, &url).header("X-WOPI-Proof", sig).header("X-WOPI-TimeStamp", ticks.to_string());
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        rb.body(body).send().await.unwrap()
    }

    async fn post(&self, id: Uuid, token: &str, ov: &str, lock: &str, extra: &[(&str, &str)]) -> reqwest::Response {
        let mut h = vec![("X-WOPI-Override", ov), ("X-WOPI-Lock", lock)];
        h.extend_from_slice(extra);
        self.call(reqwest::Method::POST, id, "", token, &h, vec![], None).await
    }

    async fn put(&self, id: Uuid, token: &str, lock: &str, body: &[u8], extra: &[(&str, &str)]) -> reqwest::Response {
        let mut h = vec![("X-WOPI-Override", "PUT"), ("X-WOPI-Lock", lock)];
        h.extend_from_slice(extra);
        self.call(reqwest::Method::POST, id, "/contents", token, &h, body.to_vec(), None).await
    }
}

async fn session(c: &Client, id: Uuid, mode: &str) -> (u16, Value) {
    let r = reqwest::Client::new()
        .post(format!("{}/v1/objects/{id}/wopi-session", c.base_url()))
        .bearer_auth(c.token())
        .json(&json!({"mode": mode}))
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

async fn token(c: &Client, id: Uuid, mode: &str) -> String {
    let (code, v) = session(c, id, mode).await;
    assert_eq!(code, 200, "{v}");
    v["access_token"].as_str().unwrap().to_string()
}

async fn scan(env: &Env, data: &[u8]) -> Uuid {
    let mut o = Order::new();
    o.create("d", None, json!({"t:Scan": {"label": "doc"}}));
    o.content("d", data, "application/vnd.openxmlformats-officedocument.wordprocessingml.document", Some("brief.docx"));
    env.admin.order(&o).await.unwrap().created["d"]
}

/// Acceptance 42: the pass has no rights of its own.
#[tokio::test]
async fn wopi_pass_carries_no_rights() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let other = scan(&env, b"other").await;
    let (pid, person) = env.person("wopi-ed", &[]).await;
    let asg = env.admin.assign("t:scan-editor", pid).await.unwrap();
    let t = token(&person, doc, "edit").await;
    // CheckFileInfo works and tells the office it may write
    let r = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await;
    assert_eq!(r.status().as_u16(), 200);
    let info: Value = r.json().await.unwrap();
    assert_eq!(info["UserCanWrite"], true, "{info}");
    assert_eq!(info["BaseFileName"], "brief.docx");
    // a pass for A on B: 401
    assert_eq!(office.call(reqwest::Method::GET, other, "", &t, &[], vec![], None).await.status().as_u16(), 401);
    // the right withdrawn: the same pass can no longer lock or save
    let lock = office.post(doc, &t, "LOCK", "L1", &[]).await;
    assert_eq!(lock.status().as_u16(), 200);
    env.admin.unassign(asg).await.unwrap();
    let r = office.put(doc, &t, "L1", b"v2", &[]).await;
    assert!(matches!(r.status().as_u16(), 401 | 404), "{}", r.status());
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
    // view passes refuse every writing call, also with the right to write (the admin may write)
    let v = token(&env.admin, other, "view").await;
    assert_eq!(office.post(other, &v, "LOCK", "L2", &[]).await.status().as_u16(), 401);
    assert_eq!(office.put(other, &v, "", b"x", &[]).await.status().as_u16(), 401);
    // a person without read right gets no pass
    let (_, stranger) = env.person("wopi-none", &[]).await;
    assert_eq!(session(&stranger, doc, "view").await.0, 404);
    // an expired pass: wopi.session_expired
    let t2 = token(&env.admin, other, "edit").await;
    let c = env.store.client().await.unwrap();
    c.execute("UPDATE wopi_session SET expires_at = now() - interval '1 second' WHERE hash=$1", &[&i3cm_store::wopi::token_hash(&t2)])
        .await
        .unwrap();
    let r = office.call(reqwest::Method::GET, other, "", &t2, &[], vec![], None).await;
    assert_eq!(r.status().as_u16(), 401);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "wopi.session_expired");
}

/// Only a person's own account holds an office session: an agent and a module's carrier get
/// 403 `wopi.person_only`, a pass of an agent that exists from before is refused as unknown and
/// ended by the start, a person's pass stays.
#[tokio::test]
async fn wopi_is_for_persons_only() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let agent = env
        .admin
        .order(Order::new().create("a", None, json!({"base:AgentAccount": {"login": "wopi-bot", "purpose": "test"}})))
        .await
        .unwrap()
        .created["a"];
    let bot = env.admin.with_token(&env.admin.create_token(agent).await.unwrap());
    for mode in ["view", "edit"] {
        let (code, v) = session(&bot, doc, mode).await;
        assert_eq!((code, v["error_id"].as_str()), (403, Some("wopi.person_only")), "{v}");
    }
    // a module's carrier (a token only tests can make for it)
    let keeper = env.store.module_carrier(env.init.tenant, "t", "t:keeper").await.unwrap();
    let as_keeper = env.admin.with_token(&env.store.test_token_unguarded(env.init.tenant, keeper, Some(1)).await.unwrap().token);
    let (code, v) = session(&as_keeper, doc, "view").await;
    assert_eq!((code, v["error_id"].as_str()), (403, Some("wopi.person_only")), "{v}");
    // a person still opens the office
    let mine = token(&env.admin, doc, "edit").await;
    assert_eq!(office.call(reqwest::Method::GET, doc, "", &mine, &[], vec![], None).await.status().as_u16(), 200);
    // a pass of the agent from before this rule: refused at once, ended by the start
    let old = format!("{:064x}", Uuid::new_v4().as_u128());
    let c = env.store.client().await.unwrap();
    c.execute(
        "INSERT INTO wopi_session (tenant_id, hash, account, object_id, mode, expires_at) VALUES ($1, $2, $3, $4, 'edit', now() + interval '1 hour')",
        &[&env.init.tenant, &i3cm_store::wopi::token_hash(&old), &agent, &doc],
    )
    .await
    .unwrap();
    let r = office.call(reqwest::Method::GET, doc, "", &old, &[], vec![], None).await;
    assert_eq!(r.status().as_u16(), 401);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "wopi.bad_token");
    env.store.end_wopi_sessions_of_non_persons().await.unwrap();
    let left = |account: Uuid| {
        let c = &c;
        let tenant = env.init.tenant;
        async move {
            c.query_one("SELECT count(*) FROM wopi_session WHERE tenant_id=$1 AND account=$2", &[&tenant, &account])
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    assert_eq!(left(agent).await, 0, "the agent's pass ended");
    assert_eq!(left(env.init.admin_account).await, 1, "the person's pass stays");
    assert_eq!(office.call(reqwest::Method::GET, doc, "", &mine, &[], vec![], None).await.status().as_u16(), 200);
}

// ---- save conflicts (refused saves of the office kept apart) -------------------------------

/// A request of `c` on the API with an optional JSON body and extra headers: status and body.
async fn sc_call(c: &Client, method: reqwest::Method, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (u16, Value) {
    let mut r = reqwest::Client::new().request(method, format!("{}/v1{path}", c.base_url())).bearer_auth(c.token());
    for (k, v) in headers {
        r = r.header(*k, *v);
    }
    if let Some(b) = body {
        r = r.json(&b);
    }
    let resp = r.send().await.unwrap();
    (resp.status().as_u16(), resp.json().await.unwrap_or_default())
}

/// The caller's open save conflicts (`query`: `?original=…` and so on).
async fn open_cases(c: &Client, query: &str) -> Vec<Value> {
    let (code, v) = sc_call(c, reqwest::Method::GET, &format!("/save-conflicts{query}"), None, &[]).await;
    assert_eq!(code, 200, "{v}");
    v["cases"].as_array().cloned().unwrap_or_default()
}

/// The case the office's answer names (`X-I3cm-Save-Conflict`).
fn case_of(r: &reqwest::Response) -> Option<Uuid> {
    r.headers().get("x-i3cm-save-conflict").map(|v| Uuid::parse_str(v.to_str().unwrap()).unwrap())
}

/// The one open case of `c` with id `id`.
async fn case_by_id(c: &Client, id: Uuid) -> Value {
    open_cases(c, "").await.into_iter().find(|x| x["id"] == json!(id)).unwrap_or_else(|| panic!("case {id} is open"))
}

/// The person's own room, if the kernel made it.
async fn own_room(env: &Env, account: Uuid) -> Option<Uuid> {
    let c = env.store.client().await.unwrap();
    c.query_opt("SELECT room_id FROM person_room WHERE tenant_id=$1 AND account=$2", &[&env.init.tenant, &account])
        .await
        .unwrap()
        .map(|r| r.get(0))
}

/// A person who may read and write scans (and, with `reader`, read them through a second
/// assignment): (id, client, the assignments).
async fn scan_editor(env: &Env, login: &str, reader: bool) -> (Uuid, Client, Vec<Uuid>) {
    let (pid, person) = env.person(login, &[]).await;
    let mut asg = vec![env.admin.assign("t:scan-editor", pid).await.unwrap()];
    if reader {
        asg.push(env.admin.assign("t:scan-not-pages", pid).await.unwrap());
    }
    (pid, person, asg)
}

/// Decision 0049, tests 1 to 3: a regular save the kernel refuses becomes an open case in the
/// person's own room (made for it), with the answer the office knows and `X-I3cm-Save-Conflict`:
/// frozen, another lock id, an API lock, the right withdrawn (the body is read), outdated (with the
/// version the pass's earlier saves moved to), deleted and unreadable (the name and file name the
/// person saw, no version).
#[tokio::test]
async fn refused_office_saves_are_kept_as_save_conflicts() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let (pid, person, asg) = scan_editor(&env, "sc-keep", true).await;
    // frozen: the pass was issued before the freeze; the person has no own room yet
    let doc = scan(&env, b"v1").await;
    let t = token(&person, doc, "edit").await;
    env.admin.post_value("/orders", &json!({"ops": [{"op": "freeze", "id": doc}]})).await.unwrap();
    assert_eq!(own_room(&env, pid).await, None);
    let r = office.put(doc, &t, "", b"frozen edit", &[]).await;
    assert_eq!(r.status().as_u16(), 401);
    let frozen = case_of(&r).expect("kept apart");
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "wopi.view_only");
    assert!(own_room(&env, pid).await.is_some(), "the kernel made the person's own room");
    let c = case_by_id(&person, frozen).await;
    assert_eq!(
        (c["reason"].as_str(), c["original"].as_str(), c["source"].as_str()),
        (Some("frozen"), Some(doc.to_string().as_str()), Some("wopi"))
    );
    assert_eq!(c["filename"], "brief.docx");
    assert!(c["versionAtOpen"].is_i64() && c["versionAtSave"].is_i64(), "{c}");
    assert_eq!(person.get_content(frozen).await.unwrap(), b"frozen edit");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
    // lock lost: another lock id answers 409 with the current lock
    let doc2 = scan(&env, b"v1").await;
    let t2 = token(&person, doc2, "edit").await;
    assert_eq!(office.post(doc2, &t2, "LOCK", "L1", &[]).await.status().as_u16(), 200);
    let r = office.put(doc2, &t2, "L2", b"other lock", &[]).await;
    assert_eq!(r.status().as_u16(), 409);
    assert_eq!(r.headers()["x-wopi-lock"], "L1");
    let lost = case_of(&r).expect("kept apart");
    assert_eq!(case_by_id(&person, lost).await["reason"], "lock_lost");
    // an API lock of someone else: lock lost too
    let doc3 = scan(&env, b"v1").await;
    let t3 = token(&person, doc3, "edit").await;
    let (code, v) =
        sc_call(&env.admin, reqwest::Method::POST, "/locks", Some(json!({"objects": [doc3.to_string()], "ttl": 60})), &[]).await;
    assert_eq!(code, 200, "{v}");
    // an autosave is answered as before save conflicts and keeps nothing
    let r = office.put(doc3, &t3, "", b"api lock", &[("X-COOL-WOPI-IsAutosave", "true")]).await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (409, None));
    assert_eq!(r.headers()["x-wopi-lockfailurereason"], "the file is not locked");
    let r = office.put(doc3, &t3, "", b"api lock", &[]).await;
    assert_eq!(r.status().as_u16(), 409);
    let api = case_of(&r).expect("kept apart");
    assert_eq!(case_by_id(&person, api).await["reason"], "lock_lost");
    // the right to write withdrawn (the person still reads): 404, the body is read and kept
    let doc4 = scan(&env, b"v1").await;
    let t4 = token(&person, doc4, "edit").await;
    assert_eq!(office.post(doc4, &t4, "LOCK", "D", &[]).await.status().as_u16(), 200);
    env.admin.unassign(asg[0]).await.unwrap();
    let r = office.put(doc4, &t4, "D", b"no right", &[]).await;
    assert_eq!(r.status().as_u16(), 404);
    let denied = case_of(&r).expect("kept apart");
    assert_eq!(case_by_id(&person, denied).await["reason"], "denied");
    assert_eq!(person.get_content(denied).await.unwrap(), b"no right");
    assert_eq!(env.admin.get_content(doc4).await.unwrap(), b"v1");
    let editor = env.admin.assign("t:scan-editor", pid).await.unwrap();
    // outdated: the pass's earlier saves moved its version; then the office saw an old state
    let doc5 = scan(&env, b"v1").await;
    let t5 = token(&person, doc5, "edit").await;
    assert_eq!(office.post(doc5, &t5, "LOCK", "O", &[]).await.status().as_u16(), 200);
    let r = office.put(doc5, &t5, "O", b"s1", &[]).await;
    assert_eq!(r.status().as_u16(), 200);
    let saved: i64 = r.headers()["x-wopi-itemversion"].to_str().unwrap().parse().unwrap();
    let r = office.put(doc5, &t5, "O", b"s2", &[("X-COOL-WOPI-Timestamp", "2001-01-01T00:00:00.000000Z")]).await;
    assert_eq!(r.status().as_u16(), 409);
    let out = case_of(&r).expect("kept apart");
    assert_eq!(r.json::<Value>().await.unwrap()["COOLStatusCode"], 1010);
    let c = case_by_id(&person, out).await;
    assert_eq!(
        (c["reason"].as_str(), c["versionAtOpen"].as_i64(), c["versionAtSave"].as_i64()),
        (Some("outdated"), Some(saved), Some(saved))
    );
    // deleted, after a rename and a save by someone else: 404, unreadable, the old file name, no
    // version of the original
    let doc6 = scan(&env, b"v1").await;
    let t6 = token(&person, doc6, "edit").await;
    let mut o = Order::new();
    o.update(doc6, json!({"t:Scan": {"label": "renamed"}}));
    o.content(doc6, b"theirs", "text/plain", Some("renamed.txt"));
    env.admin.order(&o).await.unwrap();
    env.admin.post_value("/orders", &json!({"ops": [{"op": "delete", "id": doc6}]})).await.unwrap();
    let r = office.put(doc6, &t6, "", b"mine", &[]).await;
    assert_eq!(r.status().as_u16(), 404);
    let gone = case_of(&r).expect("kept apart");
    let c = case_by_id(&person, gone).await;
    assert_eq!((c["reason"].as_str(), c["filename"].as_str()), (Some("unreadable"), Some("brief.docx")));
    assert!(c["versionAtSave"].is_null(), "{c}");
    assert!(c["originalName"].as_str().is_some_and(|n| !n.is_empty() && !n.contains("renamed")), "the name the person saw: {c}");
    assert_eq!(c["mediaType"], "application/vnd.openxmlformats-officedocument.wordprocessingml.document");
    // the read right withdrawn: indistinguishable from deleted
    let doc7 = scan(&env, b"v1").await;
    let t7 = token(&person, doc7, "edit").await;
    env.admin.unassign(editor).await.unwrap();
    env.admin.unassign(asg[1]).await.unwrap();
    let r = office.put(doc7, &t7, "", b"mine too", &[]).await;
    assert_eq!(r.status().as_u16(), 404);
    let hidden = case_of(&r).expect("kept apart");
    let c = case_by_id(&person, hidden).await;
    assert_eq!(c["reason"], "unreadable");
    assert!(c["versionAtSave"].is_null(), "{c}");
    // the list: newest first, one original, paging
    assert_eq!(open_cases(&person, "").await.len(), 7);
    assert_eq!(open_cases(&person, &format!("?original={doc2}")).await.len(), 1);
    let first = open_cases(&person, "?limit=2").await;
    assert_eq!(first[0]["id"], json!(hidden), "newest first");
    let (_, page) = sc_call(&person, reqwest::Method::GET, "/save-conflicts?limit=2", None, &[]).await;
    let next = page["next"].as_str().unwrap().to_string();
    let rest = open_cases(&person, &format!("?limit=10&after={next}")).await;
    assert_eq!(rest.len(), 5);
    let far = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    assert!(open_cases(&person, &format!("?since={far}")).await.is_empty());
    // nobody else sees them, nor pages after one of them (as after an unknown id)
    assert!(open_cases(&env.admin, "").await.is_empty());
    let (oid, other) = env.person("sc-keep-other", &[]).await;
    keep_case(&env, oid, doc, b"theirs").await;
    for a in [hidden, Uuid::new_v4()] {
        let (code, v) = sc_call(&other, reqwest::Method::GET, &format!("/save-conflicts?after={a}"), None, &[]).await;
        assert_eq!((code, v["error_id"].as_str()), (400, Some("saveconflict.bad_after")), "{v}");
    }
}

/// Decision 0049, tests 4 to 7: an expired pass still keeps a regular save apart (401, lock lost,
/// nothing written); a pass long gone, an unknown token, a deactivated account, a bad proof, a
/// refused autosave and a view pass keep nothing. The same save again is the same case without a
/// new version (also twice at once); new bytes in the same pass are versions of it; a new pass
/// makes a second case. A later save of the pass with exactly the case's bytes ends the case.
#[tokio::test]
async fn one_case_per_pass_and_what_keeps_nothing() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let (pid, person, _) = scan_editor(&env, "sc-pass", false).await;
    let c = env.store.client().await.unwrap();
    let expire = async |t: &str, ago: &str| {
        let h = i3cm_store::wopi::token_hash(t);
        c.execute(&format!("UPDATE wopi_session SET expires_at = now() - interval '{ago}' WHERE hash=$1"), &[&h]).await.unwrap();
    };
    // expired an hour ago: 401 as before, lock lost, the original untouched
    let doc = scan(&env, b"v1").await;
    let t = token(&person, doc, "edit").await;
    expire(&t, "1 hour").await;
    let r = office.put(doc, &t, "", b"late", &[]).await;
    assert_eq!(r.status().as_u16(), 401);
    let late = case_of(&r).expect("kept apart");
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "wopi.session_expired");
    assert_eq!(case_by_id(&person, late).await["reason"], "lock_lost");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
    // ended more than a day ago, an unknown token: nothing
    let t = token(&person, doc, "edit").await;
    expire(&t, "2 days").await;
    let r = office.put(doc, &t, "", b"too late", &[]).await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (401, None));
    let r = office.put(doc, "0000", "", b"who", &[]).await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (401, None));
    // a bad proof: nothing
    let t = token(&person, doc, "edit").await;
    let r = office
        .call(
            reqwest::Method::POST,
            doc,
            "/contents",
            &t,
            &[("X-WOPI-Override", "PUT")],
            b"forged".to_vec(),
            Some(("AAAA".into(), ticks_now(0))),
        )
        .await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (500, None));
    // a refused autosave: nothing; a view pass: nothing
    assert_eq!(office.post(doc, &t, "LOCK", "A", &[]).await.status().as_u16(), 200);
    let r = office.put(doc, &t, "B", b"auto", &[("X-COOL-WOPI-IsAutosave", "true")]).await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (409, None));
    let v = token(&person, doc, "view").await;
    let r = office.put(doc, &v, "A", b"viewer", &[]).await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (401, None));
    assert_eq!(open_cases(&person, "").await.len(), 1);
    // the same refused save three times, and twice at once: one case, one version
    let r = office.put(doc, &t, "B", b"same", &[]).await;
    let one = case_of(&r).expect("kept apart");
    let versions = async |id: Uuid| person.versions(id).await.unwrap().len();
    let n = versions(one).await;
    for _ in 0..2 {
        assert_eq!(case_of(&office.put(doc, &t, "B", b"same", &[]).await), Some(one));
    }
    let (a, b) = tokio::join!(office.put(doc, &t, "B", b"same", &[]), office.put(doc, &t, "B", b"same", &[]));
    assert_eq!((case_of(&a), case_of(&b)), (Some(one), Some(one)));
    assert_eq!(versions(one).await, n, "the same bytes write nothing");
    // new bytes in the same pass: versions of the case, the earlier ones in its history
    assert_eq!(case_of(&office.put(doc, &t, "B", b"second", &[]).await), Some(one));
    assert_eq!(case_of(&office.put(doc, &t, "B", b"third", &[]).await), Some(one));
    assert_eq!(versions(one).await, n + 2);
    assert_eq!(person.get_content(one).await.unwrap(), b"third");
    let first_version = person.versions(one).await.unwrap()[0].version;
    assert_eq!(person.get_content_at(one, first_version).await.unwrap(), b"same", "the person reads earlier versions");
    // twice at once with new bytes: still one case
    let (a, b) = tokio::join!(office.put(doc, &t, "B", b"fourth", &[]), office.put(doc, &t, "B", b"fifth", &[]));
    assert_eq!((case_of(&a), case_of(&b)), (Some(one), Some(one)));
    // a new pass: a second case
    let t2 = token(&person, doc, "edit").await;
    let two = case_of(&office.put(doc, &t2, "B", b"other pass", &[]).await).expect("kept apart");
    assert_ne!(one, two);
    // overwrite with earlier bytes of the case, or with other bytes: the case stays
    let r = office.put(doc, &t, "A", b"second", &[]).await;
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(open_cases(&person, "").await.iter().filter(|x| x["id"] == json!(one)).count(), 1);
    // overwrite with exactly the case's bytes: the case ends without a second write
    let current = person.get_content(one).await.unwrap();
    let before = env.admin.versions(doc).await.unwrap().len();
    let r = office.put(doc, &t, "A", &current, &[]).await;
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(env.admin.versions(doc).await.unwrap().len(), before + 1);
    let left: Vec<Value> = open_cases(&person, "").await;
    assert!(left.iter().all(|x| x["id"] != json!(one)), "the case ended: {left:?}");
    assert!(left.iter().any(|x| x["id"] == json!(two)), "the other pass's case stays");
    let ended: Option<String> = c
        .query_one(
            "SELECT t.function FROM object o JOIN txn t ON t.tenant_id=o.tenant_id AND t.id=o.last_txn WHERE o.tenant_id=$1 AND o.id=$2",
            &[&env.init.tenant, &one],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(ended.as_deref(), Some("accept"));
    // a deactivated account: nothing
    let t3 = token(&person, doc, "edit").await;
    let mut o = Order::new();
    o.update(pid, json!({"base:PersonAccount": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    let r = office.put(doc, &t3, "A", b"inactive", &[]).await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (401, None));
}

/// Decision 0049, tests 10 to 13: `accept` writes the case as the original's new version and
/// ends it (refused while an office lock runs or with another version, `expectVersion` required);
/// `keep` makes a new object with the case's bytes by their hash under the person's `create`
/// right (refused into a personal room, without a content type, with a kernel type); `discard`
/// ends it. The person reads the case and its versions and changes nothing of it; nobody else
/// reads it. A redaction leaves the case alone; after the original is purged `accept` finds
/// nothing, `keep` still works.
#[tokio::test]
async fn cases_end_by_accept_keep_or_discard_and_stay_read_only() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let (pid, person, _) = scan_editor(&env, "sc-end", false).await;
    // a case by a lost lock
    let make = async |bytes: &[u8]| {
        let doc = scan(&env, b"v1").await;
        let t = token(&person, doc, "edit").await;
        assert_eq!(office.post(doc, &t, "LOCK", "K1", &[]).await.status().as_u16(), 200);
        let r = office.put(doc, &t, "K2", bytes, &[]).await;
        (doc, t, case_of(&r).expect("kept apart"))
    };
    let (doc, t, case) = make(b"accept me").await;
    // accept: expectVersion is required; refused while the office lock runs; then it writes
    let (code, v) = sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/accept"), Some(json!({})), &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("saveconflict.expect_version_required")), "{v}");
    let ver = env.admin.get_object(doc, None).await.unwrap().version;
    let (code, v) =
        sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/accept"), Some(json!({"expectVersion": ver})), &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("lock.held")), "{v}");
    assert_eq!(office.post(doc, &t, "UNLOCK", "K1", &[]).await.status().as_u16(), 200);
    let (code, v) =
        sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/accept"), Some(json!({"expectVersion": ver - 1})), &[])
            .await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("version.changed")), "{v}");
    assert_eq!(open_cases(&person, "").await.len(), 1, "a refusal leaves the case open");
    let (code, v) =
        sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/accept"), Some(json!({"expectVersion": ver})), &[]).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"accept me");
    let last = env.admin.versions(doc).await.unwrap().last().cloned().unwrap();
    assert_eq!(last.account, Some(pid), "the person's version: {last:?}");
    assert!(open_cases(&person, "").await.is_empty());
    // keep: into a room with create; refused into the personal room, without content, with a kernel type
    let (_, _, case) = make(b"keep me").await;
    let keep = async |case: Uuid, body: Value| {
        sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/keep"), Some(body), &[]).await
    };
    let room = own_room(&env, pid).await.unwrap();
    let (code, v) = keep(case, json!({"room": room, "types": ["t:Scan"]})).await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("personal.type_not_allowed")), "{v}");
    let (code, v) = keep(case, json!({"room": env.init.root_room, "types": ["t:Page"]})).await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("saveconflict.no_content_type")), "{v}");
    let (code, v) = keep(case, json!({"room": env.init.root_room, "types": ["t:Scan", "base:SaveConflict"]})).await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("saveconflict.kernel_only")), "{v}");
    let (_, v) = keep(case, json!({"room": env.init.root_room, "types": {"t:Scan": {"label": "kept"}}})).await;
    assert_eq!(v["error_id"], "rights.denied", "no create: {v}");
    assert_eq!(open_cases(&person, "").await.len(), 1);
    env.admin.assign("t:page-place-blocked-tsub", pid).await.unwrap();
    let (code, v) = keep(case, json!({"room": env.init.root_room, "types": {"t:Scan": {"label": "kept"}}})).await;
    assert_eq!(code, 200, "{v}");
    let kept = Uuid::parse_str(v["created"].as_str().unwrap()).unwrap();
    assert_eq!(person.get_content(kept).await.unwrap(), b"keep me");
    assert!(open_cases(&person, "").await.is_empty());
    // discard
    let (_, _, case) = make(b"drop me").await;
    let (code, v) = sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/discard"), None, &[]).await;
    assert_eq!(code, 200, "{v}");
    assert!(open_cases(&person, "").await.is_empty());
    let (code, _) = sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/discard"), None, &[]).await;
    assert_eq!(code, 404);
    // read-only: the person reads, writes nothing; a pass for edit is a view pass
    let (_, t, case) = make(b"read only").await;
    let _ = t;
    assert_eq!(person.get_content(case).await.unwrap(), b"read only");
    let mut o = Order::new();
    o.update(case, json!({"base:SaveConflict": {"text": "mine"}}));
    assert_eq!(person.order(&o).await.unwrap_err().error_id(), Some("rights.denied"));
    let (code, v) = content_call(&person, reqwest::Method::PUT, &format!("/v1/objects/{case}/content"), None).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    assert_eq!(session(&person, case, "edit").await.1["mode"], "view");
    let (code, v) = sc_call(&person, reqwest::Method::DELETE, &format!("/objects/{case}"), None, &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("saveconflict.use_discard")), "{v}");
    // nobody else reads it, the administrator neither
    let (_, other) = env.person("sc-other", &[]).await;
    assert_eq!(other.get_object(case, None).await.unwrap_err().status(), Some(404));
    assert_eq!(env.admin.get_object(case, None).await.unwrap_err().status(), Some(404));
    let (code, v) = sc_call(&env.admin, reqwest::Method::POST, &format!("/save-conflicts/{case}/discard"), None, &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("saveconflict.not_found")), "{v}");
    // only the kernel attaches the types of a case, whatever a profile grants
    let mut o = Order::new();
    o.create("x", None, json!({"base:SavedDocument": {}}));
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("saveconflict.kernel_only"));
    let plain = scan(&env, b"plain").await;
    let mut o = Order::new();
    o.attach(plain, "base:SaveConflict", json!({}));
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("saveconflict.kernel_only"));
    // a redaction of the original (it freezes it) leaves the case as it is
    let (doc, t, case) = make(b"after redaction").await;
    assert_eq!(office.post(doc, &t, "UNLOCK", "K1", &[]).await.status().as_u16(), 200);
    let r = i3cm_store::redact::Redaction::parse(&json!({"object": doc, "reason": "test", "attributes": {"t:Scan.label": "redacted"}}))
        .unwrap();
    env.store.redact(env.init.tenant, &r, false, "test").await.unwrap();
    assert_eq!(person.get_content(case).await.unwrap(), b"after redaction");
    assert_eq!(case_by_id(&person, case).await["reason"], "lock_lost");
    // after a purge of the original accept finds nothing, keep still works
    let (doc, t, case) = make(b"after purge").await;
    assert_eq!(office.post(doc, &t, "UNLOCK", "K1", &[]).await.status().as_u16(), 200);
    let name = env.store.tenant_name(env.init.tenant).await.unwrap();
    env.store.purge_object(&name, doc, Some(&name), "test").await.unwrap();
    let (code, v) =
        sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/accept"), Some(json!({"expectVersion": 1})), &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");
    let (code, v) = keep(case, json!({"room": env.init.root_room, "types": {"t:Scan": {"label": "rescued"}}})).await;
    assert_eq!(code, 200, "{v}");
}

/// Decision 0049, tests 15 and 18: deleting an account with open cases is refused once and goes
/// through confirmed (order and header); the limits of open cases and their bytes keep nothing
/// more (the office gets its answer without the header, the body unread before the count).
#[tokio::test]
async fn account_delete_and_limits_of_save_conflicts() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let (pid, person, _) = scan_editor(&env, "sc-limit", false).await;
    let doc = scan(&env, b"v1").await;
    let lost = async |t: &str, bytes: &[u8]| office.put(doc, t, "nolock", bytes, &[]).await;
    let t = token(&person, doc, "edit").await;
    assert_eq!(office.post(doc, &t, "LOCK", "Z", &[]).await.status().as_u16(), 200);
    let first = case_of(&lost(&t, b"one").await).expect("kept apart");
    // more bytes than allowed in all versions: nothing more kept
    let c = env.store.client().await.unwrap();
    c.execute(
        "UPDATE content SET size = $2 WHERE tenant_id=$1 AND object_id=$3",
        &[&env.init.tenant, &(i3cm_store::save_conflicts::MAX_SAVE_CONFLICT_BYTES - 2), &first],
    )
    .await
    .unwrap();
    let r = lost(&t, b"too big").await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (409, None));
    c.execute("UPDATE content SET size = 3 WHERE tenant_id=$1 AND object_id=$2", &[&env.init.tenant, &first]).await.unwrap();
    // up to the number of open cases (each pass its own)
    let ctx = env.store.ctx(env.init.tenant, pid).await.unwrap();
    for i in 1..i3cm_store::save_conflicts::MAX_SAVE_CONFLICTS {
        let src = i3cm_store::save_conflicts::SaveSource {
            source: "wopi",
            session: Uuid::new_v4(),
            original: doc,
            version_at_open: None,
            name: None,
            filename: None,
            media_type: None,
        };
        let refusal = i3cm_store::save_conflicts::Refusal {
            reason: i3cm_store::save_conflicts::Reason::Denied,
            text: "test".into(),
            version_at_save: None,
        };
        let k = env.store.keep_refused_save(&ctx, &src, &refusal, format!("case {i}").as_bytes()).await.unwrap();
        assert!(matches!(k, i3cm_store::save_conflicts::Kept::Case(_)), "{i}: {k:?}");
    }
    assert_eq!(open_cases(&person, "?limit=500").await.len() as i64, i3cm_store::save_conflicts::MAX_SAVE_CONFLICTS);
    // the 101st: the usual answer without the header (after the body, and before it when the
    // save is refused before)
    let t2 = token(&person, doc, "edit").await;
    let r = lost(&t2, b"one more").await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (409, None));
    let frozen = scan(&env, b"v1").await;
    let tf = token(&person, frozen, "edit").await;
    env.admin.post_value("/orders", &json!({"ops": [{"op": "freeze", "id": frozen}]})).await.unwrap();
    let r = office.put(frozen, &tf, "", b"frozen", &[]).await;
    assert_eq!((r.status().as_u16(), case_of(&r)), (401, None));
    // a new version of an existing case still goes
    assert_eq!(case_of(&lost(&t, b"two").await), Some(first));
    // account delete: refused once, listing the cases; a dry run says the same
    let (code, v) = sc_call(&env.admin, reqwest::Method::DELETE, &format!("/objects/{pid}"), None, &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("account.open_save_conflicts")), "{v}");
    assert_eq!(v["params"]["total"], json!(i3cm_store::save_conflicts::MAX_SAVE_CONFLICTS));
    assert_eq!(v["params"]["cases"].as_array().unwrap().len(), 100);
    let one = &v["params"]["cases"][0];
    assert_eq!(one["account"], json!(pid), "{one}");
    assert!(one.get("text").is_none() && one.get("originalName").is_none(), "{one}");
    // confirmed by the header
    let (code, v) =
        sc_call(&env.admin, reqwest::Method::DELETE, &format!("/objects/{pid}"), None, &[("I3cm-Confirm", "save-conflicts")]).await;
    assert!(matches!(code, 200 | 204), "{code} {v}");
    let n: i64 = c
        .query_one(
            &format!(
                "SELECT count(*) FROM {} WHERE tenant_id=$1 AND valid_to IS NULL AND deleted_at IS NULL",
                i3cm_store::schema::type_table(env.store.model.require_type(i3cm_core::catalog::SAVE_CONFLICT).unwrap())
            ),
            &[&env.init.tenant],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0, "the cases ended with the account");
    // confirmed in the order, and purging the account removes them with its room
    let (qid, q, _) = scan_editor(&env, "sc-limit-2", false).await;
    let doc2 = scan(&env, b"v1").await;
    let tq = token(&q, doc2, "edit").await;
    assert_eq!(office.post(doc2, &tq, "LOCK", "Q", &[]).await.status().as_u16(), 200);
    assert!(case_of(&office.put(doc2, &tq, "R", b"q", &[]).await).is_some());
    let (code, v) = sc_call(
        &env.admin,
        reqwest::Method::POST,
        "/orders",
        Some(json!({"ops": [{"op": "delete", "id": qid}], "confirm": ["save-conflicts"]})),
        &[],
    )
    .await;
    assert_eq!(code, 200, "{v}");
    let (rid, r_person, _) = scan_editor(&env, "sc-limit-3", false).await;
    let tr = token(&r_person, doc2, "edit").await;
    let case = case_of(&office.put(doc2, &tr, "R", b"r", &[]).await).expect("kept apart");
    let name = env.store.tenant_name(env.init.tenant).await.unwrap();
    env.store.purge_object(&name, rid, Some(&name), "test").await.unwrap();
    let left: i64 =
        c.query_one("SELECT count(*) FROM object WHERE tenant_id=$1 AND id=$2", &[&env.init.tenant, &case]).await.unwrap().get(0);
    assert_eq!(left, 0, "purged with the account's room");
}

/// Keep `bytes` as a save conflict of the person `pid` on `original` (the kernel's call the
/// office makes), answering the case.
async fn keep_case(env: &Env, pid: Uuid, original: Uuid, bytes: &[u8]) -> Uuid {
    use i3cm_store::save_conflicts::{Kept, Reason, Refusal, SaveSource};
    let ctx = env.store.ctx(env.init.tenant, pid).await.unwrap();
    let src = SaveSource {
        source: "wopi",
        session: Uuid::new_v4(),
        original,
        version_at_open: None,
        name: None,
        filename: None,
        media_type: None,
    };
    let refusal = Refusal { reason: Reason::Denied, text: "test".into(), version_at_save: None };
    match env.store.keep_refused_save(&ctx, &src, &refusal, bytes).await.unwrap() {
        Kept::Case(id) => id,
        k => panic!("not kept: {k:?}"),
    }
}

/// A case kept from a pass made before the upgrade knows no media type and file name: accept
/// writes its bytes and leaves the original's media type and file name.
#[tokio::test]
async fn accept_keeps_the_media_type_and_file_name_a_case_lacks() {
    let env = env().await;
    let (pid, person, _) = scan_editor(&env, "sc-old-pass", false).await;
    let doc = scan(&env, b"v1").await;
    let case = keep_case(&env, pid, doc, b"from an old pass").await;
    let c = env.store.client().await.unwrap();
    let meta = async |id: Uuid| -> (String, Option<String>) {
        let r = c
            .query_one(
                "SELECT media_type, filename FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&env.init.tenant, &id],
            )
            .await
            .unwrap();
        (r.get(0), r.get(1))
    };
    let before = meta(doc).await;
    assert_eq!(before.1.as_deref(), Some("brief.docx"));
    assert_eq!(meta(case).await, ("application/octet-stream".to_string(), None));
    let ver = env.admin.get_object(doc, None).await.unwrap().version;
    let (code, v) =
        sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/accept"), Some(json!({"expectVersion": ver})), &[]).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"from an old pass");
    assert_eq!(meta(doc).await, before);
}

/// A person who holds their own lock on the original accepts with it (`I3cm-Lock`); without it
/// the lock refuses the accept and the case stays open.
#[tokio::test]
async fn accept_under_the_persons_own_lock() {
    let env = env().await;
    let (pid, person, _) = scan_editor(&env, "sc-own-lock", false).await;
    let doc = scan(&env, b"v1").await;
    let case = keep_case(&env, pid, doc, b"mine under my lock").await;
    let (code, v) = sc_call(&person, reqwest::Method::POST, "/locks", Some(json!({"objects": [doc.to_string()], "ttl": 60})), &[]).await;
    assert_eq!(code, 200, "{v}");
    let lock = v["lock"].as_str().unwrap().to_string();
    let ver = env.admin.get_object(doc, None).await.unwrap().version;
    let accept = async |headers: &[(&str, &str)]| {
        sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{case}/accept"), Some(json!({"expectVersion": ver})), headers)
            .await
    };
    let (code, v) = accept(&[]).await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("lock.held")), "{v}");
    assert_eq!(open_cases(&person, "").await.len(), 1);
    let (code, v) = accept(&[("I3cm-Lock", lock.as_str())]).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"mine under my lock");
    assert!(open_cases(&person, "").await.is_empty());
}

/// The limits of a person hold for refused saves of several passes at once: with room for one
/// more save, two at the same time keep one case and nothing of the other.
#[tokio::test]
async fn save_conflict_limits_hold_for_saves_at_once() {
    use i3cm_store::save_conflicts::{Kept, MAX_SAVE_CONFLICT_BYTES, Reason, Refusal, SaveSource};
    let env = env().await;
    let (pid, person, _) = scan_editor(&env, "sc-race", false).await;
    let doc = scan(&env, b"v1").await;
    let first = keep_case(&env, pid, doc, b"first").await;
    // room for 6 more bytes
    let c = env.store.client().await.unwrap();
    c.execute(
        "UPDATE content SET size = $2 WHERE tenant_id=$1 AND object_id=$3",
        &[&env.init.tenant, &(MAX_SAVE_CONFLICT_BYTES - 6), &first],
    )
    .await
    .unwrap();
    let ctx = env.store.ctx(env.init.tenant, pid).await.unwrap();
    let refusal = Refusal { reason: Reason::Denied, text: "test".into(), version_at_save: None };
    for round in 0..3 {
        let src = || SaveSource {
            source: "wopi",
            session: Uuid::new_v4(),
            original: doc,
            version_at_open: None,
            name: None,
            filename: None,
            media_type: None,
        };
        let (a, b) = (src(), src());
        let (ka, kb) = tokio::join!(
            env.store.keep_refused_save(&ctx, &a, &refusal, b"aaaaaa"),
            env.store.keep_refused_save(&ctx, &b, &refusal, b"bbbbbb")
        );
        let kept: Vec<Kept> = vec![ka.unwrap(), kb.unwrap()];
        let cases: Vec<Uuid> = kept.iter().filter_map(|k| if let Kept::Case(id) = k { Some(*id) } else { None }).collect();
        assert_eq!(cases.len(), 1, "round {round}: {kept:?}");
        assert!(kept.contains(&Kept::TooMany), "round {round}: {kept:?}");
        // end the new case again for the next round
        let (code, v) = sc_call(&person, reqwest::Method::POST, &format!("/save-conflicts/{}/discard", cases[0]), None, &[]).await;
        assert_eq!(code, 200, "{v}");
    }
}

/// The refusal `account.open_save_conflicts` comes after every right and block of the delete: a
/// caller who reads the account but may not delete it is refused for the right, and learns
/// nothing of the cases, in the order, its dry run and the blockers.
#[tokio::test]
async fn open_save_conflicts_are_named_only_to_who_may_delete_the_account() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let (pid, _person, _) = scan_editor(&env, "sc-leak", false).await;
    let doc = scan(&env, b"v1").await;
    let case = keep_case(&env, pid, doc, b"mine").await;
    let (rid, reader) = env.person("sc-leak-reader", &[]).await;
    env.admin.assign("t:read-persons", rid).await.unwrap();
    reader.get_object(pid, None).await.expect("the reader reads the account");
    let quiet = |v: &Value| {
        let s = v.to_string();
        assert!(!s.contains(&case.to_string()) && v["params"].get("cases").is_none() && v["params"].get("total").is_none(), "{v}");
    };
    let (code, v) = sc_call(&reader, reqwest::Method::DELETE, &format!("/objects/{pid}"), None, &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    quiet(&v);
    let (code, v) =
        sc_call(&reader, reqwest::Method::POST, "/orders", Some(json!({"dry_run": true, "ops": [{"op": "delete", "id": pid}]})), &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    quiet(&v);
    let (code, v) = sc_call(&reader, reqwest::Method::GET, &format!("/objects/{pid}/blockers"), None, &[]).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    quiet(&v);
    // the administrator, who may delete the account, is told
    let (code, v) =
        sc_call(&env.admin, reqwest::Method::POST, "/orders", Some(json!({"dry_run": true, "ops": [{"op": "delete", "id": pid}]})), &[])
            .await;
    assert_eq!((code, v["error_id"].as_str()), (409, Some("account.open_save_conflicts")), "{v}");
    assert_eq!(v["params"]["cases"][0]["id"], json!(case), "{v}");
    // the blockers of the account's delete are listed, not hidden by its open cases
    let (code, v) = sc_call(&env.admin, reqwest::Method::GET, &format!("/objects/{pid}/blockers"), None, &[]).await;
    assert_eq!(code, 200, "{v}");
    assert!(!v.to_string().contains(&case.to_string()), "{v}");
}

/// A save with an old timestamp whose lock is lost as well is kept as `lock_lost` (the first of
/// the reasons), answered 409 with the current lock, not as `outdated`.
#[tokio::test]
async fn a_lost_lock_comes_before_an_outdated_state() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let (_pid, person, _) = scan_editor(&env, "sc-order", false).await;
    let doc = scan(&env, b"v1").await;
    let t = token(&person, doc, "edit").await;
    assert_eq!(office.post(doc, &t, "LOCK", "A", &[]).await.status().as_u16(), 200);
    let r = office.put(doc, &t, "B", b"late", &[("X-COOL-WOPI-Timestamp", "2001-01-01T00:00:00.000000Z")]).await;
    assert_eq!(r.status().as_u16(), 409);
    assert_eq!(r.headers()["x-wopi-lock"], "A");
    let case = case_of(&r).expect("kept apart");
    assert_eq!(case_by_id(&person, case).await["reason"], "lock_lost");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
}

/// A request on a content route of the API: status and error body.
async fn content_call(c: &Client, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut r = reqwest::Client::new().request(method, format!("{}{path}", c.base_url())).bearer_auth(c.token());
    r = match body {
        Some(b) => r.json(&b),
        None => r.header("content-type", "text/plain").body("x"),
    };
    let resp = r.send().await.unwrap();
    (resp.status().as_u16(), resp.json().await.unwrap_or_default())
}

/// What a caller is told about object `id` on the content routes, with the id written as `ID`
/// (to compare the answers for different objects).
async fn content_answers(c: &Client, id: Uuid) -> Vec<(u16, String)> {
    use reqwest::Method;
    let mut out = vec![];
    for (m, path, body) in [
        (Method::PUT, format!("/v1/objects/{id}/content"), None),
        (Method::GET, format!("/v1/objects/{id}/content"), None),
        (Method::PUT, format!("/v1/objects/{id}/texts/sample:mail.md"), None),
        (Method::GET, format!("/v1/objects/{id}/texts/sample:mail.md"), None),
        (Method::DELETE, format!("/v1/objects/{id}/texts/sample:mail.md"), None),
        (Method::POST, format!("/v1/objects/{id}/wopi-session"), Some(json!({"mode": "view"}))),
        (Method::POST, format!("/v1/objects/{id}/wopi-session"), Some(json!({"mode": "edit"}))),
    ] {
        let (code, v) = content_call(c, m, &path, body).await;
        out.push((code, v.to_string().replace(&id.to_string(), "ID")));
    }
    out
}

/// Read first on the content routes: to a caller who cannot read an object it does not exist.
/// Writing or reading its content or a text and opening an office session answer
/// `object.not_found` exactly as for an unknown id, whether the object has such a part or not;
/// neither its existence nor its part types leak. A reader who may not write is refused
/// (`rights.denied`), a readable object without the part says so (`type.no_such_part`).
#[tokio::test]
async fn content_routes_read_first() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let _office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let mut o = Order::new();
    o.create(
        "m",
        None,
        json!({"sample:Mail": {"receivedAt": "2026-11-24T08:15:00+01:00", "sender": "anna@example.org", "subject": "Angebot"}}),
    );
    o.create("l", None, json!({"t:LeaveRequest": {"days": 2}}));
    let r = env.admin.order(&o).await.unwrap();
    let (mail, leave) = (r.created["m"], r.created["l"]);
    env.admin.put_content(mail, b"From: anna@example.org\r\n\r\nHallo".to_vec(), "message/rfc822", Some("mail.eml")).await.unwrap();
    env.admin.put_text(mail, "sample:mail.md", "Hallo").await.unwrap();

    // a caller who reads none of them: every answer as for an unknown id
    let (_, stranger) = env.person("rf-none", &[]).await;
    let unknown = content_answers(&stranger, Uuid::new_v4()).await;
    for (code, body) in &unknown {
        assert_eq!(*code, 404, "{body}");
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["error_id"], "object.not_found", "{body}");
        assert_eq!(v["params"]["id"], "ID", "{body}");
    }
    for id in [doc, mail, leave] {
        assert_eq!(content_answers(&stranger, id).await, unknown, "{id}");
    }

    // a reader of scans who may not write them
    let (pid, reader) = env.person("rf-reader", &[]).await;
    env.admin.assign("t:read-stamp", pid).await.unwrap();
    let put = |c: &Client, id: Uuid, path: &str| {
        let (c, path) = (c.clone(), format!("/v1/objects/{id}{path}"));
        async move { content_call(&c, reqwest::Method::PUT, &path, None).await }
    };
    let (code, v) = put(&reader, doc, "/content").await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    // a scan has no mail text: readable, so the missing part is told
    let (code, v) = put(&reader, doc, "/texts/sample:mail.md").await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("type.no_such_part")), "{v}");
    let (code, v) = content_call(&reader, reqwest::Method::DELETE, &format!("/v1/objects/{doc}/texts/sample:mail.md"), None).await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("type.no_such_part")), "{v}");
    // the reader opens a view session, an edit session falls back to view
    let (code, v) = session(&reader, doc, "edit").await;
    assert_eq!((code, v["mode"].as_str()), (200, Some("view")), "{v}");
    // the mail and the leave request stay unknown to the scan reader
    assert_eq!(content_answers(&reader, mail).await, unknown);
    assert_eq!(content_answers(&reader, leave).await, unknown);

    // a reader of mails who may not write them: refused, not unknown
    let (mid, mreader) = env.person("rf-mail", &[]).await;
    env.admin.assign("t:read-mail", mid).await.unwrap();
    for path in ["/content", "/texts/sample:mail.md"] {
        let (code, v) = put(&mreader, mail, path).await;
        assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{path}: {v}");
    }
    let (code, v) = content_call(&mreader, reqwest::Method::DELETE, &format!("/v1/objects/{mail}/texts/sample:mail.md"), None).await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("rights.denied")), "{v}");
    assert_eq!(mreader.get_text(mail, "sample:mail.md").await.unwrap(), "Hallo");

    // a reader of leave requests: the request has no content, and that is told
    let (lid, lreader) = env.person("rf-leave", &[]).await;
    env.admin.assign("t:read-leave", lid).await.unwrap();
    let (code, v) = put(&lreader, leave, "/content").await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("type.no_such_part")), "{v}");
    let (code, v) = session(&lreader, leave, "view").await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("type.no_such_part")), "{v}");
    let (code, v) = content_call(&lreader, reqwest::Method::GET, &format!("/v1/objects/{leave}/content"), None).await;
    assert_eq!((code, v["error_id"].as_str()), (400, Some("type.no_such_part")), "{v}");

    // nothing was written
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
    assert_eq!(env.admin.get_text(mail, "sample:mail.md").await.unwrap(), "Hallo");
}

/// A frozen document opens for viewing only: asking for `edit` gives a view pass, CheckFileInfo
/// tells the office it may not write, and the office cannot lock or save (no text typed into an
/// office that can never be stored).
#[tokio::test]
async fn wopi_frozen_document_opens_read_only() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    env.admin.post_value("/orders", &json!({"ops": [{"op": "freeze", "id": doc}]})).await.unwrap();
    let (code, v) = session(&env.admin, doc, "edit").await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["mode"], "view", "{v}");
    let t = v["access_token"].as_str().unwrap().to_string();
    let r = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await;
    assert_eq!(r.status().as_u16(), 200);
    let info: Value = r.json().await.unwrap();
    assert_eq!(info["UserCanWrite"], false, "{info}");
    assert_eq!(info["ReadOnly"], true, "{info}");
    assert_eq!(office.post(doc, &t, "LOCK", "F1", &[]).await.status().as_u16(), 401);
    assert_eq!(office.put(doc, &t, "", b"v2", &[]).await.status().as_u16(), 401);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
    // an open document still gets an edit pass
    let other = scan(&env, b"o1").await;
    assert_eq!(session(&env.admin, other, "edit").await.1["mode"], "edit");
}

/// A save into a room protected after the office opened the document is refused as a withdrawn
/// right to write is: 404 `rights.denied` to the office, the body kept as a save conflict with the
/// reason `denied`; the document stays as it was, and lifting the protection lets saves through
/// again.
#[tokio::test]
async fn wopi_save_in_a_protected_room_becomes_a_save_conflict() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let (_, person, _) = scan_editor(&env, "sc-protect", true).await;
    let mut o = Order::new();
    o.create("r", None, json!({"base:Room": {"name": "archive"}}));
    let room = env.admin.order(&o).await.unwrap().created["r"];
    let mut o = Order::new();
    o.create("d", Some(room), json!({"t:Scan": {"label": "doc"}}));
    o.content("d", b"v1", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", Some("brief.docx"));
    let doc = env.admin.order(&o).await.unwrap().created["d"];
    let t = token(&person, doc, "edit").await;
    assert_eq!(office.post(doc, &t, "LOCK", "P", &[]).await.status().as_u16(), 200);
    env.admin.post_value(&format!("/rooms/{room}/protect"), &json!({})).await.unwrap();
    let r = office.put(doc, &t, "P", b"protected", &[]).await;
    assert_eq!(r.status().as_u16(), 404);
    let case = case_of(&r).expect("kept apart");
    assert_eq!(case_by_id(&person, case).await["reason"], "denied");
    assert_eq!(person.get_content(case).await.unwrap(), b"protected");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
    // a new pass opens for viewing only
    assert_eq!(session(&person, doc, "edit").await.1["mode"], "view");
    // lifted: the office's next save under its lock goes through
    env.admin.post_value(&format!("/rooms/{room}/unprotect"), &json!({})).await.unwrap();
    assert_eq!(office.put(doc, &t, "P", b"v2", &[]).await.status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v2");
}

/// A reader who may not write gets a view pass when asking for `edit` (not 404), a writer an
/// edit pass; `_may` of the object tells each of them what they may do now, and a frozen object
/// answers false for everything but `delete`, which follows the rights as for any whole.
#[tokio::test]
async fn wopi_reader_gets_view_pass_and_may_tells() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let (rid, reader) = env.person("wopi-reader", &[]).await;
    env.admin.assign("t:scan-not-pages", rid).await.unwrap();
    let (wid, writer) = env.person("wopi-writer", &[]).await;
    env.admin.assign("t:scan-editor", wid).await.unwrap();
    // reader: edit asked, view given; the office may not write
    let (code, v) = session(&reader, doc, "edit").await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["mode"], "view", "{v}");
    let t = v["access_token"].as_str().unwrap().to_string();
    let info: Value = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await.json().await.unwrap();
    assert_eq!(info["UserCanWrite"], false, "{info}");
    assert_eq!(office.put(doc, &t, "", b"v2", &[]).await.status().as_u16(), 401);
    // writer: edit
    assert_eq!(session(&writer, doc, "edit").await.1["mode"], "edit");
    // nobody without read: still 404
    let (_, stranger) = env.person("wopi-nobody", &[]).await;
    assert_eq!(session(&stranger, doc, "edit").await.0, 404);
    // _may on an open object
    // `writeTypes` is looked at on its own below
    let may =
        |w, d, f, k| Some(i3cm_client::May { write: w, delete: d, freeze: f, content: Some(k), clone: Some(true), write_types: None });
    let may_of = |o: i3cm_client::ObjectView| o.may.map(|m| i3cm_client::May { write_types: None, ..m });
    assert_eq!(may_of(reader.get_object(doc, None).await.unwrap()), may(false, false, false, false));
    assert_eq!(may_of(writer.get_object(doc, None).await.unwrap()), may(true, false, false, true));
    assert_eq!(may_of(env.admin.get_object(doc, None).await.unwrap()), may(true, true, true, true));
    // a second explicit type the writer may not write: no `write` (as PATCH needs it), but the
    // content (as the office and a content write need it), and an edit pass
    let mut o = Order::new();
    o.create("s", None, json!({"t:Scan": {"label": "stamped"}, "t:Stamp": {"ink": "red"}}));
    o.content("s", b"v1", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", Some("stamped.docx"));
    let stamped = env.admin.order(&o).await.unwrap().created["s"];
    assert_eq!(may_of(writer.get_object(stamped, None).await.unwrap()), may(false, false, false, true));
    assert_eq!(session(&writer, stamped, "edit").await.1["mode"], "edit");
    // not on an earlier version
    let ver = env.admin.get_object(doc, None).await.unwrap().version;
    assert_eq!(env.admin.get_object(doc, Some(ver)).await.unwrap().may, None);
    // frozen: no write, freeze or content for anyone; a frozen object may still be deleted as a
    // whole, so the admin keeps `delete`; the writer gets a view pass too
    env.admin.post_value("/orders", &json!({"ops": [{"op": "freeze", "id": doc}]})).await.unwrap();
    for c in [&reader, &writer] {
        assert_eq!(may_of(c.get_object(doc, None).await.unwrap()), may(false, false, false, false));
    }
    assert_eq!(may_of(env.admin.get_object(doc, None).await.unwrap()), may(false, true, false, false));
    assert_eq!(session(&writer, doc, "edit").await.1["mode"], "view");
}

/// An edit pass issued before the object was frozen can no longer lock or save, and freezing waits
/// while an office lock runs.
#[tokio::test]
async fn wopi_edit_pass_meets_freezing() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let t = token(&env.admin, doc, "edit").await;
    // the office holds its lock: freezing is refused
    assert_eq!(office.post(doc, &t, "LOCK", "E1", &[]).await.status().as_u16(), 200);
    let e = env.admin.post_value("/orders", &json!({"ops": [{"op": "freeze", "id": doc}]})).await.unwrap_err();
    assert_eq!(e.error_id(), Some("object.office_session"), "{e:?}");
    // the session ends without a save: freezing goes through
    assert_eq!(office.post(doc, &t, "UNLOCK", "E1", &[]).await.status().as_u16(), 200);
    env.admin.post_value("/orders", &json!({"ops": [{"op": "freeze", "id": doc}]})).await.unwrap();
    // the old edit pass: read-only now, no lock, no save
    let r = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await;
    let info: Value = r.json().await.unwrap();
    assert_eq!(info["UserCanWrite"], false, "{info}");
    assert_eq!(info["ReadOnly"], true, "{info}");
    assert_eq!(office.post(doc, &t, "LOCK", "E2", &[]).await.status().as_u16(), 401);
    assert_eq!(office.put(doc, &t, "E2", b"v2", &[]).await.status().as_u16(), 401);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
}

/// A delete lock of someone else keeps others only from deleting: the office locks and saves.
#[tokio::test]
async fn wopi_ignores_delete_locks() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let (rid, reader) = env.person("wopi-keeper", &[]).await;
    env.admin.assign("t:scan-not-pages", rid).await.unwrap();
    reader.post_value("/locks", &json!({"objects": [doc], "mode": "delete", "ttl": 60})).await.unwrap();
    let t = token(&env.admin, doc, "edit").await;
    assert_eq!(office.post(doc, &t, "LOCK", "D1", &[]).await.status().as_u16(), 200);
    assert_eq!(office.put(doc, &t, "D1", b"v2", &[]).await.status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v2");
}

/// The office signs with a key the server has not read yet (rotated, a new container): the call
/// refused for its proof makes the server read the discovery at once and passes on the first try.
/// A second refusal within the minute waits for nothing; without an answer of the reader the call
/// is refused after the wait, and the next one within the minute at once.
#[tokio::test]
async fn a_refused_proof_reads_the_discovery_again() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let t = token(&env.admin, doc, "edit").await;
    let (cur, old) = office_keys();
    let announce = |k: &ring::signature::RsaKeyPair| {
        i3cm_api::wopi::configure(i3cm_api::wopi::WopiConfig {
            public_url: PUBLIC.to_string(),
            mode: i3cm_api::wopi::ProofMode::Enforce,
            current: Some(proof_key(k)),
            old: None,
            actions: vec![i3cm_api::wopi::Action {
                ext: "docx".into(),
                name: "edit".into(),
                urlsrc: "https://office.test/browser/x/cool.html?<ui=UI_LLCC&>".into(),
            }],
        })
    };
    // the server still knows only the old key; the office signs with the new one (`cur`)
    announce(&old);
    i3cm_api::wopi::forget_discovery_read();
    // a wake-up left by earlier refusals goes first
    let _ = tokio::time::timeout(std::time::Duration::ZERO, i3cm_api::wopi::REFRESH.notified()).await;
    // a reader like the server's: it reads when woken and finds the new key
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let n = reads.clone();
    let reader = tokio::spawn(async move {
        loop {
            i3cm_api::wopi::REFRESH.notified().await;
            let (cur, _) = office_keys();
            announce(&cur);
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            i3cm_api::wopi::discovery_read();
        }
    });
    let r = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await;
    assert_eq!(r.status().as_u16(), 200, "the first call passes");
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    // keys change again within the minute: refused at once, no second read
    announce(&old);
    let at = std::time::Instant::now();
    let r = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await;
    assert_eq!(r.status().as_u16(), 500);
    assert!(at.elapsed() < std::time::Duration::from_secs(3), "no wait within the minute");
    tokio::task::yield_now().await;
    // a caller without a valid pass reads nothing either
    assert_eq!(office.call(reqwest::Method::GET, doc, "", "nopass", &[], vec![], None).await.status().as_u16(), 401);
    // the reader does not answer: refused after the wait
    reader.abort();
    let _ = reader.await;
    // (the refusal within the minute still woke the reader for a read after the minute)
    announce(&old);
    i3cm_api::wopi::forget_discovery_read();
    let at = std::time::Instant::now();
    let r = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await;
    assert_eq!(r.status().as_u16(), 500);
    assert!(at.elapsed() >= i3cm_api::wopi::REREAD_WAIT - std::time::Duration::from_millis(200), "waited for the read");
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "wopi.bad_proof");
    // having waited in vain, the next refusal within the minute does not wait again
    let at = std::time::Instant::now();
    assert_eq!(office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await.status().as_u16(), 500);
    assert!(at.elapsed() < std::time::Duration::from_secs(3));
    let _ = tokio::time::timeout(std::time::Duration::ZERO, i3cm_api::wopi::REFRESH.notified()).await;
    let _ = cur;
}

/// An autosave that lands between reading the buffer and writing it at Unlock makes the first
/// try give way; the second try takes what the buffer holds now.
#[tokio::test]
async fn unlock_tries_the_buffer_once_more_when_overtaken() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    // content stored elsewhere in the tenant: the bytes the "later autosave" brings
    let other = scan(&env, b"later autosave").await;
    let t = token(&env.admin, doc, "edit").await;
    let auto = [("X-COOL-WOPI-IsAutosave", "true")];
    assert_eq!(office.post(doc, &t, "LOCK", "R", &[]).await.status().as_u16(), 200);
    assert_eq!(office.put(doc, &t, "R", b"first autosave", &auto).await.status().as_u16(), 200);
    // hold the object's row: the unlock reads the buffer, then waits to write it
    let mut cl = env.store.client().await.unwrap();
    let tx = cl.transaction().await.unwrap();
    tx.query_one("SELECT 1 FROM object WHERE id=$1 FOR UPDATE", &[&doc]).await.unwrap();
    let unlock = {
        let (office, t) = (wopi_on(env.admin.base_url()), t.clone());
        tokio::spawn(async move { office.post(doc, &t, "UNLOCK", "R", &[]).await.status().as_u16() })
    };
    let watch = env.store.client().await.unwrap();
    let mut waited = 0;
    let mine: i32 = tx.query_one("SELECT pg_backend_pid()", &[]).await.unwrap().get(0);
    // the unlock's write of the buffer waits for the object's row (its first FOR UPDATE)
    let waiting =
        "SELECT count(*) FROM pg_stat_activity WHERE pid <> $1 AND wait_event_type = 'Lock' AND query ILIKE '%FROM object%FOR UPDATE%'";
    while watch.query_one(waiting, &[&mine]).await.unwrap().get::<_, i64>(0) == 0 {
        waited += 1;
        assert!(waited < 200, "the unlock never waited for the row");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // meanwhile the office autosaves again (the buffer now holds other bytes)
    tx.execute(
        "UPDATE wopi_buffer b SET sha256=c.sha256, size=c.size, updated_at=now() FROM content c WHERE b.object_id=$1 AND c.object_id=$2 AND c.valid_to IS NULL",
        &[&doc, &other],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(unlock.await.unwrap(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"later autosave", "the second try took the newer buffer");
    let left: i64 = watch.query_one("SELECT count(*) FROM wopi_buffer WHERE object_id=$1", &[&doc]).await.unwrap().get(0);
    assert_eq!(left, 0);
}

/// Under load, API locks (over several documents and their parts) and the office's locks and
/// saves on the same documents never wait for each other forever: every call ends within the
/// time limit, with success or a conflict, never with an internal error.
#[tokio::test]
async fn api_locks_and_office_locks_do_not_deadlock() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let _ = wopi_on(env.admin.base_url());
    let mut docs = vec![];
    for i in 0..3 {
        let mut o = Order::new();
        o.create("d", None, json!({"t:Scan": {"label": format!("load {i}")}}));
        o.content("d", b"v1", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", Some("load.docx"));
        o.create("p", None, json!({"t:Page": {"n": 1}}));
        o.link("t:Page.scan", "p", "d");
        docs.push(env.admin.order(&o).await.unwrap().created["d"]);
    }
    let mut tasks = vec![];
    // the office: lock, save, unlock, per document, two sessions each
    for (k, doc) in docs.iter().copied().enumerate() {
        for s in 0..2 {
            let office = wopi_on(env.admin.base_url());
            let t = token(&env.admin, doc, "edit").await;
            tasks.push(tokio::spawn(async move {
                let mut seen = vec![];
                for i in 0..15 {
                    let lock = format!("L{k}-{s}-{i}");
                    seen.push(office.post(doc, &t, "LOCK", &lock, &[]).await.status().as_u16());
                    seen.push(office.put(doc, &t, &lock, format!("text {k} {s} {i}").as_bytes(), &[]).await.status().as_u16());
                    seen.push(office.post(doc, &t, "UNLOCK", &lock, &[]).await.status().as_u16());
                }
                seen
            }));
        }
    }
    // the API: lock all documents at once (forward and backward), release
    for dir in 0..2 {
        let (base, tok) = (env.admin.base_url().to_string(), env.admin.token().to_string());
        let mut ids: Vec<String> = docs.iter().map(|d| d.to_string()).collect();
        if dir == 1 {
            ids.reverse();
        }
        tasks.push(tokio::spawn(async move {
            let http = reqwest::Client::new();
            let mut seen = vec![];
            for _ in 0..20 {
                let r =
                    http.post(format!("{base}/v1/locks")).bearer_auth(&tok).json(&json!({"objects": ids, "ttl": 30})).send().await.unwrap();
                let code = r.status().as_u16();
                seen.push(code);
                if code == 200 {
                    let v: Value = r.json().await.unwrap();
                    let id = v["lock"].as_str().unwrap().to_string();
                    seen.push(http.delete(format!("{base}/v1/locks/{id}")).bearer_auth(&tok).send().await.unwrap().status().as_u16());
                }
            }
            seen
        }));
    }
    let all = tokio::time::timeout(std::time::Duration::from_secs(120), futures_util::future::join_all(tasks))
        .await
        .expect("no call waits forever");
    let codes: Vec<u16> = all.into_iter().flat_map(|r| r.unwrap()).collect();
    assert!(codes.iter().all(|c| matches!(c, 200 | 204 | 409 | 503)), "only success or conflicts: {codes:?}");
    assert!(codes.contains(&200), "work got done: {codes:?}");
}

/// The limit of locked objects per account counts the objects asked for, not their parts: an
/// account near the limit still locks a document with several pages.
#[tokio::test]
async fn parts_do_not_count_against_the_lock_limit() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let tok = env.init.token.clone();
    let http = reqwest::Client::new();
    let mut o = Order::new();
    o.create("d", None, json!({"t:Scan": {"label": "many pages"}}));
    for n in 0..3 {
        let p = format!("p{n}");
        o.create(&p, None, json!({"t:Page": {"n": n}}));
        o.link("t:Page.scan", p.as_str(), "d");
    }
    let doc = env.admin.order(&o).await.unwrap().created["d"];
    // the account already holds 998 locked objects (one each)
    let me: Value = http.get(format!("{base}/v1/me")).bearer_auth(&tok).send().await.unwrap().json().await.unwrap();
    let account = Uuid::parse_str(me["account"].as_str().or(me["id"].as_str()).unwrap()).unwrap();
    let c = env.store.client().await.unwrap();
    c.execute(
        "INSERT INTO lease (tenant_id, id, object_id, mode, holder, expires_at) SELECT $1, 'lk_many', gen_random_uuid(), 'write', $2, now() + interval '10 minutes' FROM generate_series(1, 998)",
        &[&env.init.tenant, &account],
    )
    .await
    .unwrap();
    let lock = |ids: Vec<String>| http.post(format!("{base}/v1/locks")).bearer_auth(&tok).json(&json!({"objects": ids, "ttl": 30})).send();
    let r = lock(vec![doc.to_string()]).await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "the document counts once, its pages not: {}", r.text().await.unwrap());
    // the parts are locked all the same, and only the document counts
    let counted: i64 =
        c.query_one("SELECT count(*) FROM lease WHERE holder=$1 AND NOT part AND id <> 'lk_many'", &[&account]).await.unwrap().get(0);
    let parts: i64 = c.query_one("SELECT count(*) FROM lease WHERE holder=$1 AND part", &[&account]).await.unwrap().get(0);
    assert_eq!((counted, parts), (1, 3));
    // the next object goes over the limit
    let mut o = Order::new();
    o.create("x", None, json!({"t:Scan": {"label": "one more"}}));
    o.create("y", None, json!({"t:Scan": {"label": "and another"}}));
    let cr = env.admin.order(&o).await.unwrap().created;
    let r = lock(vec![cr["x"].to_string()]).await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let r = lock(vec![cr["y"].to_string()]).await.unwrap();
    assert_eq!(r.status().as_u16(), 409);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "lock.too_many");
    // releasing the document out of its lock takes its pages along
    let lid: String = c.query_one("SELECT id FROM lease WHERE holder=$1 AND object_id=$2", &[&account, &doc]).await.unwrap().get(0);
    let r = http.post(format!("{base}/v1/locks/{lid}/release")).bearer_auth(&tok).json(&json!({"ids": [doc]})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
    let parts: i64 = c.query_one("SELECT count(*) FROM lease WHERE holder=$1 AND part", &[&account]).await.unwrap().get(0);
    assert_eq!(parts, 0, "the pages went with their document");
}

/// Acceptance 43 (without hooks; see the module tests): one version per save, none for an
/// autosave or unchanged bytes; the buffer after the lock ended.
#[tokio::test]
async fn wopi_versions_and_autosave_buffer() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let t = token(&env.admin, doc, "edit").await;
    let versions = || async { env.admin.versions(doc).await.unwrap().len() };
    let before = versions().await;
    assert_eq!(office.post(doc, &t, "LOCK", "L", &[]).await.status().as_u16(), 200);
    // autosave: no version, the buffer holds it
    let r = office.put(doc, &t, "L", b"draft", &[("X-COOL-WOPI-IsAutosave", "true")]).await;
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(versions().await, before, "autosave writes no version");
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1");
    // save: exactly one version, the buffer is gone
    let r = office.put(doc, &t, "L", b"v2", &[]).await;
    assert_eq!(r.status().as_u16(), 200);
    assert!(r.headers().get("x-wopi-itemversion").is_some());
    assert_eq!(versions().await, before + 1);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v2");
    let http = reqwest::Client::new();
    let buf = |m: reqwest::Method, suffix: &str| {
        http.request(m, format!("{}/v1/objects/{doc}/wopi-buffer{suffix}", env.admin.base_url())).bearer_auth(env.admin.token()).send()
    };
    assert_eq!(buf(reqwest::Method::GET, "").await.unwrap().status().as_u16(), 404, "a save drops the buffer");
    // unchanged bytes: no version
    office.put(doc, &t, "L", b"v2", &[]).await;
    assert_eq!(versions().await, before + 1, "unchanged content writes no version");
    // an exit save is a save even when flagged as autosave
    office.put(doc, &t, "L", b"v3", &[("X-COOL-WOPI-IsAutosave", "true"), ("X-COOL-WOPI-IsExitSave", "true")]).await;
    assert_eq!(versions().await, before + 2);
    // autosave, then the lock ends without a save: the autosave becomes the version at Unlock
    office.put(doc, &t, "L", b"unsaved", &[("X-COOL-WOPI-IsAutosave", "true")]).await;
    assert_eq!(office.post(doc, &t, "UNLOCK", "L", &[]).await.status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"unsaved");
    assert_eq!(versions().await, before + 3);
    assert_eq!(buf(reqwest::Method::GET, "").await.unwrap().status().as_u16(), 404, "taken, the buffer is gone");
    // a buffer whose lock is long gone (its lease removed, nothing took it) stays and can be taken
    let c = env.store.client().await.unwrap();
    office.post(doc, &t, "LOCK", "K", &[]).await;
    office.put(doc, &t, "K", b"orphan", &[("X-COOL-WOPI-IsAutosave", "true")]).await;
    c.execute("DELETE FROM lease WHERE object_id=$1", &[&doc]).await.unwrap();
    let r = buf(reqwest::Method::GET, "").await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()["x-i3cm-buffer-locked"], "false");
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"orphan");
    // the blob collector keeps a live buffer
    let mut l = env.store.blob_limits();
    l.gc_grace = 1;
    env.store.set_blob_limits(l);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    env.store.gc_blobs(None, false).await.unwrap();
    assert_eq!(buf(reqwest::Method::GET, "").await.unwrap().bytes().await.unwrap().as_ref(), b"orphan");
    assert_eq!(buf(reqwest::Method::POST, "/adopt").await.unwrap().status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"orphan");
    assert_eq!(versions().await, before + 4);
    // a buffer older than seven days after its lock is gone
    office.post(doc, &t, "LOCK", "M", &[]).await;
    office.put(doc, &t, "M", b"old draft", &[("X-COOL-WOPI-IsAutosave", "true")]).await;
    c.execute("DELETE FROM lease WHERE object_id=$1", &[&doc]).await.unwrap();
    c.execute("UPDATE wopi_buffer SET updated_at = now() - interval '8 days' WHERE object_id=$1", &[&doc]).await.unwrap();
    assert_eq!(buf(reqwest::Method::GET, "").await.unwrap().status().as_u16(), 404);
}

/// The end of a lock takes the autosave written under it as a version (Collabora saves an idle
/// document by autosave and sends nothing at close): at Unlock and when the lease expires; a
/// regular save before the end leaves exactly its own version; a buffer of an older lock is not
/// taken by a later one.
#[tokio::test]
async fn wopi_lock_end_takes_the_autosave() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let t = token(&env.admin, doc, "edit").await;
    let versions = || async { env.admin.versions(doc).await.unwrap().len() };
    let auto = [("X-COOL-WOPI-IsAutosave", "true")];
    let c = env.store.client().await.unwrap();
    let before = versions().await;
    // lock, autosave, unlock without a regular save: a version with the buffered content
    assert_eq!(office.post(doc, &t, "LOCK", "A", &[]).await.status().as_u16(), 200);
    assert_eq!(office.put(doc, &t, "A", b"idle save", &auto).await.status().as_u16(), 200);
    assert_eq!(office.post(doc, &t, "UNLOCK", "A", &[]).await.status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"idle save");
    assert_eq!(versions().await, before + 1, "the autosave became the version");
    // lock, autosave, regular (exit) save, unlock: exactly one version, the save's
    office.post(doc, &t, "LOCK", "B", &[]).await;
    office.put(doc, &t, "B", b"draft", &auto).await;
    assert_eq!(office.put(doc, &t, "B", b"exit save", &[]).await.status().as_u16(), 200);
    office.post(doc, &t, "UNLOCK", "B", &[]).await;
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"exit save");
    assert_eq!(versions().await, before + 2, "one version for the save, none for the superseded buffer");
    // an autosave of the same bytes as the stored content: no version
    office.post(doc, &t, "LOCK", "B2", &[]).await;
    office.put(doc, &t, "B2", b"exit save", &auto).await;
    office.post(doc, &t, "UNLOCK", "B2", &[]).await;
    assert_eq!(versions().await, before + 2);
    // the lease expires with a buffer (the office went away): the sweep takes it, once
    office.post(doc, &t, "LOCK", "C", &[]).await;
    office.put(doc, &t, "C", b"left open", &auto).await;
    c.execute("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1 AND scope='content'", &[&doc]).await.unwrap();
    assert!(env.store.wopi_adopt_expired().await.unwrap() >= 1);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"left open");
    assert_eq!(versions().await, before + 3);
    env.store.wopi_adopt_expired().await.unwrap();
    assert_eq!(versions().await, before + 3, "taken once");
    // a buffer of an older lock (its lease gone) is not taken when a later lock ends
    office.post(doc, &t, "LOCK", "D", &[]).await;
    office.put(doc, &t, "D", b"older lock", &auto).await;
    c.execute("DELETE FROM lease WHERE object_id=$1", &[&doc]).await.unwrap();
    assert_eq!(office.post(doc, &t, "LOCK", "E", &[]).await.status().as_u16(), 200);
    assert_eq!(office.post(doc, &t, "UNLOCK", "E", &[]).await.status().as_u16(), 200);
    env.store.wopi_adopt_expired().await.unwrap();
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"left open");
    assert_eq!(versions().await, before + 3, "the older buffer is not taken");
}

/// Wait until a statement of another connection waits for a row lock on objects.
async fn waits_for_object_lock(env: &Env) {
    let c = env.store.client().await.unwrap();
    for _ in 0..200 {
        let n: i64 = c
            .query_one("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query ILIKE '%FROM object WHERE tenant_id%FOR UPDATE%'", &[])
            .await
            .unwrap()
            .get(0);
        if n > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("no statement waits for the object's row lock");
}

/// Taking the buffer at the end of a lock races neither a save nor a new lock: forced
/// interleavings, the other side holding the object's row lock while the adoption waits for it.
/// A save that commits first (it drops the buffer) leaves nothing to take; a lock taken first
/// keeps the buffer for its own session.
#[tokio::test]
async fn wopi_buffer_adoption_loses_to_a_save_or_a_lock() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let t = token(&env.admin, doc, "edit").await;
    let auto = [("X-COOL-WOPI-IsAutosave", "true")];
    let versions = || async { env.admin.versions(doc).await.unwrap().len() };
    let before = versions().await;
    // Unlock takes the buffer while a regular save holds the row lock and then drops the buffer
    office.post(doc, &t, "LOCK", "R", &[]).await;
    office.put(doc, &t, "R", b"race draft", &auto).await;
    let mut save = env.store.client().await.unwrap();
    let tx = save.transaction().await.unwrap();
    tx.query_one("SELECT 1 FROM object WHERE id=$1 FOR UPDATE", &[&doc]).await.unwrap();
    let unlock = {
        let (office, t) = (wopi_on(env.admin.base_url()), t.clone());
        tokio::spawn(async move { office.post(doc, &t, "UNLOCK", "R", &[]).await.status().as_u16() })
    };
    waits_for_object_lock(&env).await;
    // what the save does last, under the row lock: the buffer before it goes
    tx.execute("DELETE FROM wopi_buffer WHERE object_id=$1", &[&doc]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(unlock.await.unwrap(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1", "the dropped buffer is not taken");
    assert_eq!(versions().await, before);
    // the sweep takes an expired lock's buffer while a new Lock holds the row lock
    office.post(doc, &t, "LOCK", "X", &[]).await;
    office.put(doc, &t, "X", b"expired draft", &auto).await;
    let c = env.store.client().await.unwrap();
    c.execute("UPDATE lease SET expires_at = now() - interval '1 second' WHERE object_id=$1 AND scope='content'", &[&doc]).await.unwrap();
    let mut lock = env.store.client().await.unwrap();
    let tx = lock.transaction().await.unwrap();
    tx.query_one("SELECT 1 FROM object WHERE id=$1 FOR UPDATE", &[&doc]).await.unwrap();
    let sweep = {
        let store = env.store.clone();
        tokio::spawn(async move { store.wopi_adopt_expired().await })
    };
    waits_for_object_lock(&env).await;
    let tenant: Uuid = tx.query_one("SELECT tenant_id FROM object WHERE id=$1", &[&doc]).await.unwrap().get(0);
    let holder: Uuid = tx.query_one("SELECT holder FROM lease WHERE object_id=$1 LIMIT 1", &[&doc]).await.unwrap().get(0);
    tx.execute(
        "INSERT INTO lease (tenant_id, id, object_id, mode, holder, expires_at, scope, wopi_lock_id) VALUES ($1, 'wopi-new', $2, 'write', $3, now() + interval '30 minutes', 'content', 'Y')",
        &[&tenant, &doc, &holder],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sweep.await.unwrap().unwrap();
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"v1", "the new lock keeps the buffer");
    assert_eq!(versions().await, before);
    let left: i64 = c.query_one("SELECT count(*) FROM wopi_buffer WHERE object_id=$1", &[&doc]).await.unwrap().get(0);
    assert_eq!(left, 1, "the buffer stays for the manual adopt");
}

/// The version taken from a buffer is by the account that wrote the buffer, also when another
/// session ends the lock; without the writer's right it is the unlocking caller's.
#[tokio::test]
async fn wopi_buffer_version_is_by_its_writer() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let (pid, person) = env.person("wopi-writer", &[]).await;
    let asg = env.admin.assign("t:scan-editor", pid).await.unwrap();
    let a = token(&person, doc, "edit").await;
    let b = token(&env.admin, doc, "edit").await;
    let auto = [("X-COOL-WOPI-IsAutosave", "true")];
    let last_by = || async { env.admin.versions(doc).await.unwrap().into_iter().max_by_key(|v| v.version).unwrap().account };
    // A writes the buffer, B (co-editing with the lock id) unlocks: the version is A's
    office.post(doc, &a, "LOCK", "W", &[]).await;
    assert_eq!(office.put(doc, &a, "W", b"by a", &auto).await.status().as_u16(), 200);
    assert_eq!(office.post(doc, &b, "UNLOCK", "W", &[]).await.status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"by a");
    assert_eq!(last_by().await, Some(pid), "by the buffer's writer");
    // A lost the right to write: the unlocking B's
    office.post(doc, &a, "LOCK", "W2", &[]).await;
    office.put(doc, &a, "W2", b"by a, later", &auto).await;
    env.admin.unassign(asg).await.unwrap();
    assert_eq!(office.post(doc, &b, "UNLOCK", "W2", &[]).await.status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"by a, later");
    assert_ne!(last_by().await, Some(pid), "the writer may no longer write: the unlocking caller's");
}

/// Acceptance 44: the lock works in both directions; co-editing by lock id.
#[tokio::test]
async fn wopi_lock_both_ways_and_co_editing() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let a = token(&env.admin, doc, "edit").await;
    assert_eq!(office.post(doc, &a, "LOCK", "LOCK-A", &[]).await.status().as_u16(), 200);
    // content over the API: lock.held; attributes stay writable; delete refused
    let err = env.admin.put_content(doc, b"api".to_vec(), "text/plain", None).await.unwrap_err();
    assert_eq!(err.error_id(), Some("lock.held"), "{err:?}");
    let mut o = Order::new();
    o.update(doc, json!({"t:Scan": {"label": "renamed"}}));
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.delete(doc);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("lock.held"));
    // another lock id: 409 with the current one
    let r = office.post(doc, &a, "LOCK", "LOCK-B", &[]).await;
    assert_eq!(r.status().as_u16(), 409);
    assert_eq!(r.headers()["x-wopi-lock"], "LOCK-A");
    let r = office.put(doc, &a, "LOCK-B", b"x", &[]).await;
    assert_eq!(r.status().as_u16(), 409);
    assert_eq!(r.headers()["x-wopi-lock"], "LOCK-A");
    // a second person with an edit pass and the lock id writes and unlocks
    let (pid, person) = env.person("wopi-co", &[]).await;
    env.admin.assign("t:scan-editor", pid).await.unwrap();
    let b = token(&person, doc, "edit").await;
    assert_eq!(office.put(doc, &b, "LOCK-A", b"by b", &[]).await.status().as_u16(), 200);
    assert_eq!(env.admin.get_content(doc).await.unwrap(), b"by b");
    // GetLock and UnlockAndRelock (atomic: the old id must match)
    let r = office.post(doc, &b, "GET_LOCK", "", &[]).await;
    assert_eq!(r.headers()["x-wopi-lock"], "LOCK-A");
    let r = office.post(doc, &b, "LOCK", "LOCK-C", &[("X-WOPI-OldLock", "WRONG")]).await;
    assert_eq!(r.status().as_u16(), 409);
    assert_eq!(office.post(doc, &b, "LOCK", "LOCK-C", &[("X-WOPI-OldLock", "LOCK-A")]).await.status().as_u16(), 200);
    assert_eq!(office.post(doc, &b, "GET_LOCK", "", &[]).await.headers()["x-wopi-lock"], "LOCK-C");
    assert_eq!(office.post(doc, &b, "REFRESH_LOCK", "LOCK-C", &[]).await.status().as_u16(), 200);
    assert_eq!(office.post(doc, &b, "UNLOCK", "LOCK-C", &[]).await.status().as_u16(), 200);
    // unlocked, not empty: PutFile 409 with an empty lock header
    let r = office.put(doc, &a, "", b"nolock", &[]).await;
    assert_eq!(r.status().as_u16(), 409);
    assert_eq!(r.headers()["x-wopi-lock"], "");
    // a lock of the API (scope all) refuses the office
    let lock: Value = env.admin.post_value("/locks", &json!({"objects": [doc], "ttl": 60})).await.unwrap();
    let r = office.post(doc, &a, "LOCK", "LOCK-D", &[]).await;
    assert_eq!(r.status().as_u16(), 409, "{lock}");
    // the office's lock shows its scope in GET /v1/locks
    let locks = env.admin.get_q_value("/locks", &[]).await.unwrap();
    assert!(locks.to_string().contains("\"scope\":\"all\""), "{locks}");
}

/// Acceptance 45 and 57: stale timestamps, sizes, lock ids, tokens out of logs.
#[tokio::test]
async fn wopi_conflict_limits_and_lock_ids() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let t = token(&env.admin, doc, "edit").await;
    let info: Value = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await.json().await.unwrap();
    let ts = info["LastModifiedTime"].as_str().unwrap().to_string();
    assert!(!ts.is_empty());
    let long = "x".repeat(1024);
    assert_eq!(office.post(doc, &t, "LOCK", &long, &[]).await.status().as_u16(), 200, "1024 characters go");
    let longer = "x".repeat(1025);
    let r = office.post(doc, &t, "REFRESH_LOCK", &longer, &[]).await;
    assert_eq!(r.status().as_u16(), 400);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "wopi.bad_lock");
    for h in ["X-COOL-WOPI-Timestamp", "X-LOOL-WOPI-Timestamp"] {
        let r = office.put(doc, &t, &long, b"v2", &[(h, "2001-01-01T00:00:00.000000Z")]).await;
        assert_eq!(r.status().as_u16(), 409, "{h}");
        assert_eq!(r.json::<Value>().await.unwrap()["COOLStatusCode"], 1010);
    }
    assert_eq!(
        office.put(doc, &t, &long, b"v2", &[("X-COOL-WOPI-Timestamp", ts.as_str())]).await.status().as_u16(),
        200,
        "matching timestamp saves"
    );
    // over the byte limit: 413 before the body is read
    let big = vec![0u8; (i3cm_store::wopi::MAX_FILE_BYTES + 1) as usize];
    let r = office.put(doc, &t, &long, &big, &[]).await;
    assert_eq!(r.status().as_u16(), 413);
    assert_eq!(r.json::<Value>().await.unwrap()["error_id"], "wopi.file_too_large");
    // PutRelativeFile is not offered
    assert_eq!(office.post(doc, &t, "PUT_RELATIVE", "", &[]).await.status().as_u16(), 501);
    // the token is stored only as a hash
    let c = env.store.client().await.unwrap();
    let n: i64 = c.query_one("SELECT count(*) FROM wopi_session WHERE hash=$1", &[&t]).await.unwrap().get(0);
    assert_eq!(n, 0);
}

/// Acceptance 46: proof keys.
#[tokio::test]
async fn wopi_proof_keys() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let t = token(&env.admin, doc, "view").await;
    let url = format!("{PUBLIC}/wopi/files/{doc}?access_token={t}");
    let (cur, old) = office_keys();
    let get = |proof: Option<(String, i64)>| office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], proof);
    assert_eq!(get(None).await.status().as_u16(), 200);
    // forged: signed with another key, or for another URL
    let (_, stranger) = office_keys();
    let _ = stranger;
    let now = ticks_now(0);
    let forged = office.sign_with(&old, &t, &format!("{url}&x=1"), now);
    assert_eq!(get(Some((forged, now))).await.status().as_u16(), 500);
    // the old key is accepted (keys rotate)
    let by_old = office.sign_with(&old, &t, &url, now);
    assert_eq!(get(Some((by_old, now))).await.status().as_u16(), 200);
    // older than 20 minutes: refused
    let then = ticks_now(-21 * 60);
    let late = office.sign_with(&cur, &t, &url, then);
    assert_eq!(get(Some((late, then))).await.status().as_u16(), 500);
    // and not from the future either
    let ahead = ticks_now(21 * 60);
    let early = office.sign_with(&cur, &t, &url, ahead);
    assert_eq!(get(Some((early, ahead))).await.status().as_u16(), 500);
    // `log` lets bad proofs through only in development tenants (this tenant is not one)
    i3cm_api::wopi::configure(i3cm_api::wopi::WopiConfig {
        public_url: PUBLIC.to_string(),
        mode: i3cm_api::wopi::ProofMode::Log,
        current: Some(proof_key(&cur)),
        old: Some(proof_key(&old)),
        actions: vec![i3cm_api::wopi::Action {
            ext: "docx".into(),
            name: "edit".into(),
            urlsrc: "https://office.test/browser/x/cool.html?<ui=UI_LLCC&>".into(),
        }],
    });
    let bad = office.sign_with(&old, &t, "https://elsewhere", now);
    let r = get(Some((bad, now))).await.status().as_u16();
    wopi_on(env.admin.base_url());
    assert_eq!(r, 500, "log mode outside development tenants enforces");
    // without the public URL `enforce` does not start
    assert!(i3cm_api::wopi::check_mode(i3cm_api::wopi::ProofMode::Enforce, None).is_err());
}

/// Review of the WOPI layer: the office's lock covers the parts of the file, a part cannot be
/// moved in by linking, the buffer stays while the lock runs and follows a relock, odd proof
/// timestamps do not crash the server, the session names the office page, the account's name
/// reaches the office.
#[tokio::test]
async fn wopi_lock_covers_parts_and_guards_the_buffer() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let doc = scan(&env, b"v1").await;
    let mut o = Order::new();
    o.create("p", None, json!({"t:Page": {"n": 1}}));
    o.link("t:Page.scan", "p", doc);
    o.create("r", None, json!({"base:Room": {"name": "elsewhere"}}));
    let made = env.admin.order(&o).await.unwrap().created;
    let (page, room) = (made["p"], made["r"]);
    let mut o = Order::new();
    o.create("s", Some(room), json!({"t:Scan": {"label": "elsewhere"}}));
    o.content("s", b"w1", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", Some("w.docx"));
    o.create("team", None, json!({"t:Team": {"name": "filing"}}));
    let made = env.admin.order(&o).await.unwrap().created;
    let (away, team) = (made["s"], made["team"]);
    let ta = token(&env.admin, away, "edit").await;
    assert_eq!(office.post(away, &ta, "LOCK", "LA", &[]).await.status().as_u16(), 200);
    let t = token(&env.admin, doc, "edit").await;
    assert_eq!(office.post(doc, &t, "LOCK", "L", &[]).await.status().as_u16(), 200);
    // a part of the locked file cannot be deleted on its own
    let mut o = Order::new();
    o.delete(page);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("lock.held"), "{e:?}");
    // linking the locked file as a part of a whole in another room would move it: refused
    let mut o = Order::new();
    o.link("t:Scan.team", away, team);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("lock.held"), "{e:?}");
    // the buffer: written under the lock, kept across UnlockAndRelock, not discarded while locked
    assert_eq!(office.put(doc, &t, "L", b"draft", &[("X-COOL-WOPI-IsAutosave", "true")]).await.status().as_u16(), 200);
    assert_eq!(office.post(doc, &t, "LOCK", "L2", &[("X-WOPI-OldLock", "L")]).await.status().as_u16(), 200);
    let http = reqwest::Client::new();
    let r = http.get(format!("{}/v1/objects/{doc}/wopi-buffer", env.admin.base_url())).bearer_auth(env.admin.token()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()["x-i3cm-buffer-locked"], "true", "the buffer follows the relocked lease");
    let r =
        http.delete(format!("{}/v1/objects/{doc}/wopi-buffer", env.admin.base_url())).bearer_auth(env.admin.token()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 409, "no discarding while the office holds the lock");
    // an autosave with the replaced lock id is refused
    assert_eq!(office.put(doc, &t, "L", b"late", &[("X-COOL-WOPI-IsAutosave", "true")]).await.status().as_u16(), 409);
    // PutFile takes only X-WOPI-Override: PUT
    let r = office
        .call(reqwest::Method::POST, doc, "/contents", &t, &[("X-WOPI-Override", "LOCK"), ("X-WOPI-Lock", "L2")], b"x".to_vec(), None)
        .await;
    assert_eq!(r.status().as_u16(), 400);
    // a timestamp far out of range is refused, not a crash
    let signed = format!("{PUBLIC}/wopi/files/{doc}?access_token={t}");
    let sig = office.sign_with(&office.key, &t, &signed, i64::MIN);
    let r = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], Some((sig, i64::MIN))).await;
    assert_eq!(r.status().as_u16(), 500);
    // CheckFileInfo names the user
    let info: Value = office.call(reqwest::Method::GET, doc, "", &t, &[], vec![], None).await.json().await.unwrap();
    assert!(!info["UserFriendlyName"].as_str().unwrap_or("").is_empty(), "{info}");
    // the session names the office page for the file
    let (code, v) = session(&env.admin, doc, "edit").await;
    assert_eq!(code, 200);
    let url = v["actionUrl"].as_str().unwrap_or_default();
    assert!(url.starts_with("https://office.test/browser/x/cool.html?WOPISrc=https%3A%2F%2F"), "{v}");
    assert!(!url.contains('<'), "{url}");
    let r: Value =
        http.get(format!("{}/v1/office", env.admin.base_url())).bearer_auth(env.admin.token()).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["configured"], true, "{r}");
    assert_eq!(r["origin"], "https://office.test");
    assert!(r["extensions"]["docx"].as_array().unwrap().iter().any(|a| a == "edit"));
}

/// A part of an office-locked file is guarded, but holds no lock: it can neither read, break nor
/// take over the lock of its whole. View falls back to the edit page; no page, no pass.
#[tokio::test]
async fn wopi_parts_hold_no_lock_and_view_falls_back() {
    let _turn = WOPI_TURN.lock().await;
    let env = env().await;
    let office = wopi_on(env.admin.base_url());
    let whole = scan(&env, b"w").await;
    let part = scan(&env, b"p").await;
    let mut o = Order::new();
    o.link("t:Scan.attachedTo", part, whole);
    env.admin.order(&o).await.unwrap();
    let tw = token(&env.admin, whole, "edit").await;
    assert_eq!(office.post(whole, &tw, "LOCK", "W", &[]).await.status().as_u16(), 200);
    let tp = token(&env.admin, part, "edit").await;
    // the part does not show the whole's lock id
    let r = office.call(reqwest::Method::POST, part, "", &tp, &[("X-WOPI-Override", "GET_LOCK")], vec![], None).await;
    assert_eq!(
        r.headers().get("x-wopi-lock").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default(),
        "",
        "no lock id through the part"
    );
    // unlocking, relocking or saving through the part with the whole's id: refused
    assert_eq!(office.post(part, &tp, "UNLOCK", "W", &[]).await.status().as_u16(), 409);
    assert_eq!(office.post(part, &tp, "LOCK", "X", &[("X-WOPI-OldLock", "W")]).await.status().as_u16(), 409);
    assert_eq!(office.put(part, &tp, "W", b"take", &[]).await.status().as_u16(), 409);
    // a lock of its own on the part is refused while the whole is locked
    assert_eq!(office.post(part, &tp, "LOCK", "P", &[]).await.status().as_u16(), 409);
    // the whole keeps its lock
    let r = office.call(reqwest::Method::POST, whole, "", &tw, &[("X-WOPI-Override", "GET_LOCK")], vec![], None).await;
    assert_eq!(r.headers()["x-wopi-lock"], "W");
    // the lock list of the object: scope, no lock ids; nothing for a reader without rights
    let http = reqwest::Client::new();
    let r = http.get(format!("{}/v1/objects/{whole}/locks", env.admin.base_url())).bearer_auth(env.admin.token()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("\"content\"") && !body.contains("\"W\""), "{body}");
    let (_, stranger) = env.person("lock-stranger", &[]).await;
    let r = http.get(format!("{}/v1/objects/{whole}/locks", env.admin.base_url())).bearer_auth(stranger.token()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
    // unchanged bytes with a lock that ended: refused, not saved
    assert_eq!(office.post(whole, &tw, "UNLOCK", "W", &[]).await.status().as_u16(), 200);
    assert_eq!(office.put(whole, &tw, "W", b"w", &[]).await.status().as_u16(), 409, "unchanged bytes still need the running lock");
    // detaching the content type of a locked file: refused
    let mut o = Order::new();
    o.create("x", None, json!({"t:Scan": {"label": "x"}, "t:Team": {"name": "x"}}));
    o.content("x", b"x", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", Some("x.docx"));
    let x = env.admin.order(&o).await.unwrap().created["x"];
    let tx = token(&env.admin, x, "edit").await;
    assert_eq!(office.post(x, &tx, "LOCK", "X", &[]).await.status().as_u16(), 200);
    let mut o = Order::new();
    o.detach(x, "t:Scan");
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("lock.held"));
    // view on an office that only names an edit page for docx: the edit page, opened read-only
    let (code, v) = session(&env.admin, whole, "view").await;
    assert_eq!(code, 200, "{v}");
    assert!(v["actionUrl"].as_str().is_some_and(|u| u.starts_with("https://office.test/")), "{v}");
    let tv = v["access_token"].as_str().unwrap().to_string();
    assert_eq!(office.post(whole, &tv, "LOCK", "V", &[]).await.status().as_u16(), 401, "a view pass writes nothing");
    // a file type the office does not open: no pass at all
    let mut o = Order::new();
    o.create("z", None, json!({"t:Scan": {"label": "z"}}));
    o.content("z", b"z", "application/zip", Some("z.zip"));
    let z = env.admin.order(&o).await.unwrap().created["z"];
    let before: i64 = env.store.client().await.unwrap().query_one("SELECT count(*) FROM wopi_session", &[]).await.unwrap().get(0);
    let (code, v) = session(&env.admin, z, "view").await;
    assert_eq!((code, v["error_id"].as_str()), (404, Some("wopi.no_action")), "{v}");
    assert!(v["hint"].as_str().is_some());
    let after: i64 = env.store.client().await.unwrap().query_one("SELECT count(*) FROM wopi_session", &[]).await.unwrap().get(0);
    assert_eq!(before, after, "no pass without an office page");
}

/// The last administrator counts only administrators who can get in (valid token or device),
/// for deactivation as for revoking; inactive accounts are not invited; the token list names kinds.
#[tokio::test]
async fn the_last_admin_needs_a_way_in_and_inactive_accounts_are_not_invited() {
    let env = env().await;
    let admin = env.init.admin_account;
    let admins = env.init.admin_group;
    // a second administrator without any token or device yet
    let mut o = Order::new();
    o.create("p", None, json!({"base:Person": {"lastName": "Nowayin"}, "base:PersonAccount": {"login": "nowayin"}}));
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", admins).link("base:GroupMembership.member", "m", "p");
    let second = env.admin.order(&o).await.unwrap().created["p"];
    let mut o = Order::new();
    o.update(admin, json!({"base:PersonAccount": {"deactivated": true}}));
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("tenant.last_admin"), "the second administrator cannot sign in yet: {e:?}");
    // inviting a deactivated person: its own error
    let mut o = Order::new();
    o.create("q", None, json!({"base:Person": {"lastName": "Off"}, "base:PersonAccount": {"login": "off", "deactivated": true}}));
    let off = env.admin.order(&o).await.unwrap().created["q"];
    let (st, v) = invite(&env, &env.init.token, Some(off)).await;
    assert_eq!((st, v["error_id"].as_str()), (400, Some("invitation.inactive")), "{v}");
    assert!(v["hint"].as_str().is_some_and(|h| h.contains("deactivated")), "{v}");
    // a group is no person account, an unknown id no object
    let (st, v) = invite(&env, &env.init.token, Some(admins)).await;
    assert_eq!((st, v["error_id"].as_str()), (400, Some("invitation.not_human")), "{v}");
    let (st, v) = invite(&env, &env.init.token, Some(Uuid::new_v4())).await;
    assert_eq!((st, v["error_id"].as_str()), (404, Some("object.not_found")), "{v}");
    // once the second administrator holds a valid token, the first may step down
    let t = env.admin.create_token(second).await.unwrap();
    let kinds: Vec<String> = env.admin.tokens().await.unwrap().into_iter().map(|t| t.kind).collect();
    assert!(kinds.iter().all(|k| k == "bearer" || k == "device") && !kinds.is_empty(), "{kinds:?}");
    let mut o = Order::new();
    o.update(admin, json!({"base:PersonAccount": {"deactivated": true}}));
    env.admin.order(&o).await.unwrap();
    let _ = t;
}

/// Runs an order as `account` through the store, so the error keeps its hint.
async fn order_as(env: &Env, account: Uuid, o: &Order) -> Result<i3cm_store::OrderResult, i3cm_core::BaseError> {
    let mut ctx = env.store.ctx(env.init.tenant, account).await.unwrap();
    let order: i3cm_store::Order = serde_json::from_value(serde_json::to_value(o).unwrap()).unwrap();
    env.store.execute(&mut ctx, &order).await
}

/// A refused right: `rights.denied` for `art` on rooms, with a hint naming that right.
fn refused(r: Result<i3cm_store::OrderResult, i3cm_core::BaseError>, art: &str, what: &str) -> i3cm_core::BaseError {
    let e = r.err().unwrap_or_else(|| panic!("{what}: refused"));
    assert_eq!(e.error_id, "rights.denied", "{what}: {e:?}");
    assert_eq!(e.params.get("art").and_then(Value::as_str), Some(art), "{what}: {e:?}");
    assert!(e.hint.as_deref().is_some_and(|h| h.contains(&format!("`{art}`"))), "{what}: the hint names `{art}`: {e:?}");
    e
}

/// Rooms below `parent` (and lying in it), created by the administrator.
async fn rooms_under(env: &Env, parent: Uuid, names: &[&str]) -> Vec<Uuid> {
    let mut o = Order::new();
    for n in names {
        o.create(n, Some(parent), json!({"base:Room": {"name": format!("{n}-{}", Uuid::new_v4().simple())}}));
        o.link("base:Room.parent", *n, parent);
    }
    let r = env.admin.order(&o).await.unwrap();
    names.iter().map(|n| r.created[*n]).collect()
}

/// A person holding `profile`.
async fn holder(env: &Env, profile: &str) -> Uuid {
    let (id, _) = env.person(&format!("holder{}", Uuid::new_v4().simple()), &[]).await;
    env.admin.assign(profile, id).await.unwrap();
    id
}

/// Moving a room: unlink its parent, link the new one, in one order.
fn reparent(child: Uuid, parent: impl i3cm_client::IdRef) -> Order {
    let mut o = Order::new();
    o.ops.push(json!({"op": "unlink", "id": child.to_string(), "end": "parent"}));
    o.link("base:Room.parent", child, parent);
    o
}

/// Changing the parent of a room needs `remove` on rooms in the old parent and `place` in the new
/// one; write on the room no longer does. A room of the same order needs `create` on rooms in the
/// new parent. Cycles stay refused.
#[tokio::test]
async fn moving_a_room_needs_remove_in_the_old_parent_and_place_in_the_new() {
    let env = env().await;
    let (root, tsub) = (env.rooms["root"], env.rooms["tsub"]);
    let v = rooms_under(&env, root, &["x", "y"]).await;
    let (x, y) = (v[0], v[1]);
    // write on rooms (enough before 0.11.2) moves nothing
    let editor = holder(&env, "t:project-room-editor").await;
    refused(order_as(&env, editor, &reparent(x, y)).await, "remove", "write on rooms only");
    // remove at root, place only in tsub: into tsub yes, from there into y no
    let placer = holder(&env, "t:room-placer-tsub").await;
    order_as(&env, placer, &reparent(x, tsub)).await.expect("remove in root, place in tsub");
    let e = refused(order_as(&env, placer, &reparent(x, y)).await, "place", "no place in y");
    assert_eq!(e.params.get("room").and_then(Value::as_str), Some(y.to_string().as_str()), "names the new parent: {e:?}");
    // place everywhere, remove only in tsub: out of tsub yes, out of root no
    let remover = holder(&env, "t:room-remover-tsub").await;
    refused(order_as(&env, remover, &reparent(y, tsub)).await, "remove", "no remove in root");
    order_as(&env, remover, &reparent(x, root)).await.expect("remove in tsub, place in root");
    // only taking a room out needs remove as well
    let mut o = Order::new();
    o.ops.push(json!({"op": "unlink", "id": x.to_string(), "end": "parent"}));
    refused(order_as(&env, editor, &o).await, "remove", "unlink only");
    // a room of the same order: create on rooms in the new parent
    let mut o = Order::new();
    o.create("n", None, json!({"base:Room": {"name": format!("n-{}", Uuid::new_v4().simple())}}));
    o.link("base:Room.parent", "n", y);
    order_as(&env, editor, &o).await.expect("create on rooms at root covers y");
    let creator = holder(&env, "t:room-creator-tsub").await;
    let mut o = Order::new();
    o.create("n", Some(tsub), json!({"base:Room": {"name": format!("n-{}", Uuid::new_v4().simple())}}));
    o.link("base:Room.parent", "n", tsub);
    order_as(&env, creator, &o).await.expect("create on rooms in tsub, hung into tsub");
    let mut o = Order::new();
    o.create("n", Some(tsub), json!({"base:Room": {"name": format!("n-{}", Uuid::new_v4().simple())}}));
    o.link("base:Room.parent", "n", y);
    refused(order_as(&env, creator, &o).await, "create", "created in tsub, hung under y");
    // cycles: a room under its own child, a room under itself
    let v = rooms_under(&env, root, &["p"]).await;
    let p = v[0];
    let c = rooms_under(&env, p, &["c"]).await[0];
    let e = env.admin.order(&reparent(p, c)).await.unwrap_err();
    assert_eq!(e.error_id(), Some("room.cycle"), "under its own child: {e:?}");
    let e = env.admin.order(&reparent(p, p)).await.unwrap_err();
    assert_eq!(e.error_id(), Some("room.cycle"), "under itself: {e:?}");
    let g = rooms_under(&env, c, &["g"]).await[0];
    let e = env.admin.order(&reparent(p, g)).await.unwrap_err();
    assert_eq!(e.error_id(), Some("room.cycle"), "under its grandchild: {e:?}");
    env.admin.order(&reparent(g, p)).await.expect("the administrator moves a grandchild up");
}

/// A module's carrier that writes rooms keeps moving them where it writes them: until modules
/// name `place` and `remove` themselves, a carrier's unconditional write on rooms brings both in
/// the same room. A person holding the same profile gets nothing of it.
#[tokio::test]
async fn a_module_carrier_moves_rooms_where_it_writes_them() {
    let env = env().await;
    let (root, tsub) = (env.rooms["root"], env.rooms["tsub"]);
    let v = rooms_under(&env, tsub, &["s1", "s2"]).await;
    let keeper = env.store.module_carrier(env.init.tenant, "t", "t:keeper").await.unwrap();
    order_as(&env, keeper, &reparent(v[0], v[1])).await.expect("the carrier moves a room within tsub");
    refused(order_as(&env, keeper, &reparent(v[1], root)).await, "place", "the carrier has no rights at root");
    let person = holder(&env, "t:room-keeper").await;
    // a person with the same profile has the same rights in tsub, but tsub itself lies in the
    // root, where the profile gives no read: to that person tsub is an unknown room
    let e = order_as(&env, person, &reparent(v[0], tsub)).await.unwrap_err();
    let room = tsub.to_string();
    assert_eq!((e.error_id.as_str(), e.params.get("room").and_then(Value::as_str)), ("room.unknown", Some(room.as_str())), "{e:?}");
    let mut o = Order::new();
    o.create("n", Some(tsub), json!({"base:Room": {"name": format!("n-{}", Uuid::new_v4().simple())}}));
    o.link("base:Room.parent", "n", v[1]);
    order_as(&env, keeper, &o).await.expect("the carrier creates a room and hangs it in");
}

/// The current parent of a room, read fresh.
async fn parent_of(env: &Env, room: Uuid) -> Option<Uuid> {
    let c = env.store.client().await.unwrap();
    c.query_opt("SELECT anc_id FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND depth=1", &[&env.init.tenant, &room])
        .await
        .unwrap()
        .map(|r| r.get(0))
}

/// Every room lies in its parent (one created without a room lies in the root): moving it needs
/// `remove` on rooms in the current parent and `place` in the new one; the root never gets a parent.
#[tokio::test]
async fn rooms_without_parent_and_the_root() {
    let env = env().await;
    let (root, tsub) = (env.rooms["root"], env.rooms["tsub"]);
    let mut o = Order::new();
    o.create("o", None, json!({"base:Room": {"name": format!("orphan-{}", Uuid::new_v4().simple())}}));
    let orphan = env.admin.order(&o).await.unwrap().created["o"];
    let mut o = Order::new();
    o.link("base:Room.parent", orphan, tsub);
    let only = holder(&env, "t:room-place-only").await;
    refused(order_as(&env, only, &o).await, "remove", "place alone moves nothing out of the root");
    let placer = holder(&env, "t:room-placer-tsub").await;
    order_as(&env, placer, &o).await.expect("remove at the root, place in tsub");
    assert_eq!(parent_of(&env, orphan).await, Some(tsub));
    let mut o = Order::new();
    o.link("base:Room.parent", root, tsub);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("room.root_fixed"));
}

/// Refused for a block: `rights.denied` for `art` on `type`.
fn blocked(r: Result<i3cm_store::OrderResult, i3cm_core::BaseError>, art: &str, t: &str, what: &str) {
    let e = r.err().unwrap_or_else(|| panic!("{what}: refused"));
    assert_eq!(e.error_id, "rights.denied", "{what}: {e:?}");
    assert_eq!(
        (e.params.get("art").and_then(Value::as_str), e.params.get("type").and_then(Value::as_str)),
        (Some(art), Some(t)),
        "{what}: {e:?}"
    );
}

/// A room of the same order needs no `remove` where it lies, and `create` on rooms in the new
/// parent serves as `place`, but blocks on either still count: moving it out of a room where a
/// block on `remove` covers rooms, or into one where a block on `place` does, is refused. A new
/// object attached as a part follows its whole into its rooms without `place`, but not past a
/// block on `place` on its type there.
#[tokio::test]
async fn blocks_stop_moving_what_the_same_order_created() {
    let env = env().await;
    let (root, tsub) = (env.rooms["root"], env.rooms["tsub"]);
    let room = |o: &mut Order, at: Uuid| {
        o.create("n", Some(at), json!({"base:Room": {"name": format!("n-{}", Uuid::new_v4().simple())}}));
    };
    let mv = |o: &mut Order, to: Uuid| o.ops.push(json!({"op": "move", "id": "n", "room": to}));
    // a block on `remove` in tsub: created there, the room does not leave
    let who = holder(&env, "t:room-remove-blocked-tsub").await;
    let mut o = Order::new();
    room(&mut o, tsub);
    mv(&mut o, root);
    blocked(order_as(&env, who, &o).await, "remove", "base:Room", "out of tsub");
    let mut o = Order::new();
    room(&mut o, root);
    mv(&mut o, tsub);
    order_as(&env, who, &o).await.expect("out of the root into tsub");
    // a block on `place` in tsub: `create` there does not serve
    let who = holder(&env, "t:room-place-blocked-tsub").await;
    let mut o = Order::new();
    room(&mut o, root);
    mv(&mut o, tsub);
    blocked(order_as(&env, who, &o).await, "place", "base:Room", "into tsub");
    let mut o = Order::new();
    room(&mut o, tsub);
    mv(&mut o, root);
    order_as(&env, who, &o).await.expect("out of tsub into the root");
    // a new page attached to a scan in tsub, where a block on `place` covers pages
    let mut o = Order::new();
    o.create("s", Some(tsub), json!({"t:Scan": {"label": "scan"}}));
    let scan = env.admin.order(&o).await.unwrap().created["s"];
    let who = holder(&env, "t:page-place-blocked-tsub").await;
    let mut o = Order::new();
    o.create("p", None, json!({"t:Page": {"n": 1}}));
    o.link("t:Page.scan", "p", scan);
    blocked(order_as(&env, who, &o).await, "place", "t:Page", "a new part into tsub");
}

/// The parent link names rooms at both ends: linking it from or to anything else is refused (it
/// would move the object); an object becomes or stops being a room only by create and delete.
#[tokio::test]
async fn the_parent_link_joins_rooms_only() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let (person, _) = env.person(&format!("p{}", Uuid::new_v4().simple()), &[]).await;
    let mut o = Order::new();
    o.link("base:Room.parent", person, tsub);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("reference.wrong_type"));
    let mut o = Order::new();
    o.ops.push(json!({"op": "attach", "id": person.to_string(), "type": "base:Room", "values": {"name": "no"}}));
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("object.fixed_room"));
    let mut o = Order::new();
    o.ops.push(json!({"op": "detach", "id": tsub.to_string(), "type": "base:Room"}));
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("object.fixed_room"));
}

/// A profile assigned in a room acts from that room down, and the assignment lists its room.
#[tokio::test]
async fn an_assignment_acts_from_its_room() {
    let env = env().await;
    let (root, tsub) = (env.rooms["root"], env.rooms["tsub"]);
    let (id, lea) = env.person(&format!("lea{}", Uuid::new_v4().simple()), &[]).await;
    let a = env.admin.assign_in("t:read-persons", id, tsub).await.unwrap();
    let listed = env.admin.assignments(Some(id)).await.unwrap();
    let row = listed.iter().find(|v| v["id"] == json!(a)).expect("listed");
    assert_eq!(row["room"], json!(tsub));
    let mut o = Order::new();
    o.create("in", Some(tsub), json!({"base:Person": {"firstName": "In", "lastName": "Sub"}}));
    o.create("out", Some(root), json!({"base:Person": {"firstName": "Out", "lastName": "Root"}}));
    let r = env.admin.order(&o).await.unwrap();
    assert!(lea.get_object(r.created["in"], None).await.is_ok(), "readable in the assignment's room");
    assert_eq!(lea.get_object(r.created["out"], None).await.unwrap_err().status(), Some(404), "not above it");
    let unknown = env.admin.assign_in("t:read-persons", id, Uuid::new_v4()).await.unwrap_err();
    assert_eq!(unknown.error_id(), Some("room.unknown"));
}

/// Two orders that would close a cycle crosswise: the room tree is changed one order at a time
/// and read again inside the transaction, so one of them fails.
#[tokio::test]
async fn crosswise_moves_do_not_close_a_cycle() {
    let env = env().await;
    let root = env.rooms["root"];
    for _ in 0..5 {
        let v = rooms_under(&env, root, &["a", "b"]).await;
        let (a, b) = (v[0], v[1]);
        let (ab, ba) = (reparent(a, b), reparent(b, a));
        let (x, y) = tokio::join!(env.admin.order(&ab), env.admin.order(&ba));
        assert!(x.is_ok() != y.is_ok(), "exactly one goes through: {x:?} {y:?}");
        let e = x.err().or(y.err()).unwrap();
        assert_eq!(e.error_id(), Some("room.cycle"), "{e:?}");
    }
}

/// A carrier that writes rooms only through a group it is a member of moves them all the same;
/// a person in the same group does not.
#[tokio::test]
async fn a_carrier_moves_rooms_with_the_rights_of_its_groups() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let v = rooms_under(&env, tsub, &["s1", "s2", "s3"]).await;
    let g = env.group(&format!("keepers-{}", Uuid::new_v4().simple()), None).await;
    env.admin.assign("t:room-keeper", g).await.unwrap();
    let helper = env.store.module_carrier(env.init.tenant, "t", "t:helper").await.unwrap();
    env.add_member(g, helper).await;
    let (p, _) = env.person(&format!("member{}", Uuid::new_v4().simple()), &[g]).await;
    // rights come from profiles alone: the carrier and a person in the group move alike
    order_as(&env, helper, &reparent(v[0], v[1])).await.expect("the carrier through its group");
    order_as(&env, p, &reparent(v[0], v[2])).await.expect("a person in the group");
}

/// A day (`today()`, a date, a day plus days) compared with a point in time is read in the
/// tenant's zone, whatever zone the database session has.
#[tokio::test]
async fn days_against_points_in_time_use_the_tenant_zone_not_the_session_zone() {
    let sep = if db_url().contains('?') { '&' } else { '?' };
    let url = format!("{}{sep}options=-c%20TimeZone%3DPacific%2FPago_Pago", db_url());
    let env = env_with(Store::connect(&url, test_model(), 4).await.unwrap().with_files(&data_dir()).unwrap()).await;
    let set = reqwest::Client::new()
        .put(format!("{}/v1/tenant/time-zone", env.admin.base_url()))
        .bearer_auth(env.admin.token())
        .json(&json!({"timeZone": "Europe/Berlin"}))
        .send()
        .await
        .unwrap();
    assert_eq!(set.status().as_u16(), 200);
    let mut o = Order::new();
    // Berlin midnight of the 16th is 23:00 UTC on the 15th
    o.create("after", None, json!({"t:Deadline": {"label": "after", "at": "2026-01-15T23:10:00Z"}}));
    o.create("before", None, json!({"t:Deadline": {"label": "before", "at": "2026-01-15T22:50:00Z"}}));
    let r = env.admin.order(&o).await.unwrap();
    let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc);
    env.store.set_test_clock(Some(at("2026-01-15T23:30:00Z")));
    let q = |w: &'static str| {
        let c = env.admin.clone();
        async move {
            let v = c.get_q_value("/types/t:Deadline/objects", &[("where", w)]).await.unwrap();
            let mut ids: Vec<String> = v.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect();
            ids.sort();
            ids
        }
    };
    assert_eq!(q("at >= today()").await, vec![r.created["after"].to_string()], "from Berlin midnight of the 16th");
    let mut both = vec![r.created["after"].to_string(), r.created["before"].to_string()];
    both.sort();
    assert_eq!(q("at >= today() - 1 days").await, both, "from Berlin midnight of the 15th");
    assert_eq!(q("_createdAt >= today() - 1 days").await, both, "creation time against a shifted day");
    env.store.set_test_clock(None);
    // a tenant created with its zone; /v1/me reports the setting and the zone in force
    let init = env.store.init_tenant_zoned(&format!("z-{}", Uuid::new_v4()), "admin", false, Some("America/New_York")).await.unwrap();
    let me: Value = reqwest::Client::new()
        .get(format!("{}/v1/me", env.admin.base_url()))
        .bearer_auth(&init.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (me["_tenant"]["timeZone"].as_str(), me["_tenant"]["effectiveTimeZone"].as_str()),
        (Some("America/New_York"), Some("America/New_York")),
        "{me}"
    );
    let me: Value = reqwest::Client::new()
        .get(format!("{}/v1/me", env.admin.base_url()))
        .bearer_auth(env.admin.token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["_tenant"]["effectiveTimeZone"].as_str(), Some("Europe/Berlin"), "{me}");
    // an unknown or PostgreSQL-only name is refused, at creation as when set
    for bad in ["Europe/Berlinn", "posix/Europe/Berlin"] {
        let e = env.store.init_tenant_zoned(&format!("z-{}", Uuid::new_v4()), "admin", false, Some(bad)).await.unwrap_err();
        assert_eq!(e.error_id, "tenant.bad_time_zone", "{bad}");
    }
}

/// Orders name what they wrote (`_written`); `objects/batch` brings references on request; a
/// period on an attribute combines with `where`; an end pages with `I3cm-Next`.
#[tokio::test]
async fn written_batch_references_combined_filters_and_end_paging() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let root = env.rooms["root"];
    let tok = env.init.token.clone();
    let post = |path: &str, body: Value| http.post(format!("{base}{path}")).bearer_auth(&tok).json(&body).send();
    let mut ops = vec![json!({"op": "create", "ref": "s", "room": root, "types": {"t:Scan": {"label": "scan"}}})];
    for n in 1..=3 {
        ops.push(json!({"op": "create", "ref": format!("p{n}"), "room": root, "types": {"t:Page": {"n": n}}}));
        ops.push(json!({"op": "link", "reference": "t:Page.scan", "from": format!("p{n}"), "to": "s"}));
    }
    let r = post("/v1/orders", json!({"ops": ops})).await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: Value = r.json().await.unwrap();
    let w = &v["_written"];
    assert_eq!(w["created"].as_array().map(Vec::len), Some(4), "{v}");
    assert_eq!(w["linked"].as_array().map(Vec::len), Some(3), "{v}");
    assert!(w["txn"].as_i64().is_some_and(|t| t > 0), "{v}");
    let scan = v["created"]["s"].as_str().unwrap().to_string();
    // the links with their ends: reference, holder (from) and target (to)
    let ends = w["linkEnds"].as_array().unwrap();
    assert_eq!(ends.len(), 3, "{v}");
    for n in 1..=3 {
        let p = v["created"][format!("p{n}")].as_str().unwrap();
        assert!(
            ends.iter().any(|l| l["reference"] == "t:Page.scan" && l["from"] == p && l["to"] == scan.as_str() && l.get("ended").is_none()),
            "{v}"
        );
    }
    let p1 = v["created"]["p1"].as_str().unwrap().to_string();
    // a dry run names what it would write
    let r = post("/v1/orders?dryRun=true", json!({"ops": [{"op": "update", "id": p1, "types": {"t:Page": {"n": 7}}}]})).await.unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["_written"]["updated"], json!([p1]), "{v}");
    // batch with references
    let r = post("/v1/objects/batch", json!({"ids": [p1, scan], "references": true})).await.unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["objects"][0]["references"]["scan"], json!([scan]), "{v}");
    assert_eq!(v["objects"][1]["references"]["pages"].as_array().map(Vec::len), Some(3), "{v}");
    let r = post("/v1/objects/batch", json!({"ids": [p1]})).await.unwrap();
    let v: Value = r.json().await.unwrap();
    assert!(v["objects"][0].get("references").is_none(), "only on request: {v}");
    // a period on an attribute together with a filter
    let r =
        http.get(format!("{base}/v1/types/t:Page/objects?attr=n&from=2&to=3&where=n%20%3E%3D%201")).bearer_auth(&tok).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(2), "n in 2..=3 and n >= 1: {v}");
    // the literal follows the value type: no NaN, inf or exponent read as a name or a number
    for bad in ["NaN", "inf", "1e3", "2.5", "n"] {
        let r = http
            .get(format!("{base}/v1/types/t:Page/objects?attr=n&eq={bad}&where=n%20%3E%3D%201"))
            .bearer_auth(&tok)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 400, "{bad} is no integer");
    }
    // an end is cut only when readable ends are cut: 101 pages the reader cannot read are not
    let mut ops = vec![json!({"op": "create", "ref": "big", "room": root, "types": {"t:Scan": {"label": "big"}}})];
    for n in 0..101 {
        ops.push(json!({"op": "create", "ref": format!("q{n}"), "room": root, "types": {"t:Page": {"n": n}}}));
        ops.push(json!({"op": "link", "reference": "t:Page.scan", "from": format!("q{n}"), "to": "big"}));
    }
    let v: Value = post("/v1/orders", json!({"ops": ops})).await.unwrap().json().await.unwrap();
    let big = v["created"]["big"].as_str().unwrap().to_string();
    let v: Value = post("/v1/objects/batch", json!({"ids": [big], "references": true})).await.unwrap().json().await.unwrap();
    assert_eq!(v["objects"][0]["referencesTruncated"], json!(["pages"]), "the admin reads all 101: {v}");
    // (pages are parts of the scan: a block keeps them from the reader)
    let (rid, reader) = env.person("scanreader", &[]).await;
    env.admin.assign("t:scan-not-pages", rid).await.unwrap();
    let r = http
        .post(format!("{base}/v1/objects/batch"))
        .bearer_auth(reader.token())
        .json(&json!({"ids": [big], "references": true}))
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert!(v["objects"][0].get("referencesTruncated").is_none(), "nothing readable was cut: {v}");
    // with references a batch takes at most 50 ids
    let many: Vec<String> = (0..51).map(|_| p1.clone()).collect();
    let r = post("/v1/objects/batch", json!({"ids": many, "references": true})).await.unwrap();
    assert_eq!(r.status().as_u16(), 400);
    let r = http.get(format!("{base}/v1/types/t:Page/objects?offset=1&where=n%20%3E%3D%201")).bearer_auth(&tok).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 400, "offset still does not combine with where");
    // an end in pages: the next offset in I3cm-Next, none at the real end
    let r = http.get(format!("{base}/v1/objects/{scan}/ends/pages?limit=2")).bearer_auth(&tok).send().await.unwrap();
    assert_eq!(r.headers().get("i3cm-next").and_then(|h| h.to_str().ok()), Some("2"));
    let v: Value = r.json().await.unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(2), "{v}");
    let r = http.get(format!("{base}/v1/objects/{scan}/ends/pages?limit=2&offset=2")).bearer_auth(&tok).send().await.unwrap();
    assert!(r.headers().get("i3cm-next").is_none(), "the real end");
    let v: Value = r.json().await.unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(1), "{v}");
}

/// Reads of many objects (a batch, a page of an end, of a room, of a list with `where`, an end at
/// a version) read the placements of the whole page in one query, and show each object exactly as
/// a read of it alone does: rooms in the same order, origins, no room the caller may not read,
/// deleted and hidden objects left out as before.
#[tokio::test]
async fn pages_of_objects_read_their_placements_at_once() {
    use i3cm_store::read::{ListQuery as StoreQuery, Shown, count_trips};
    let env = env().await;
    let rooms = rooms_under(&env, env.rooms["root"], &["ra", "rb", "rc"]).await;
    let (ra, rb, rc) = (rooms[0], rooms[1], rooms[2]);
    // a scan in ra; its pages lie in rb (own), in ra (through the scan), every third also in rc
    let mut o = Order::new();
    o.create("s", Some(ra), json!({"t:Scan": {"label": "many"}}));
    let scan = env.admin.order(&o).await.unwrap().created["s"];
    let mut pages = vec![];
    let mut v0 = 0;
    for chunk in 0..3 {
        let mut o = Order::new();
        for i in 0..100 {
            let n = chunk * 100 + i;
            let p = format!("p{n}");
            o.create(&p, Some(rb), json!({"t:Page": {"n": n}}));
            o.link("t:Page.scan", p.as_str(), scan);
            if n % 3 == 0 {
                o.place(p.as_str(), rc);
            }
        }
        let r = env.admin.order(&o).await.unwrap();
        pages.extend((0..100).map(|i| r.created[&format!("p{}", chunk * 100 + i)]));
        if chunk == 0 {
            // the version of the scan with the first hundred pages
            v0 = r.txn;
        }
    }
    // after that version some of the first pages move on (the end at the version shows the
    // placements of now to a reader with `history`, rights where they lie now)
    let mut o = Order::new();
    for p in &pages[1..20] {
        o.place(*p, rc);
    }
    env.admin.order(&o).await.unwrap();
    // a deleted and a hidden page at the end and in rc
    let mut o = Order::new();
    for (k, n) in [("gone", 1000), ("veiled", 1001)] {
        o.create(k, Some(rb), json!({"t:Page": {"n": n}}));
        o.link("t:Page.scan", k, scan);
        o.place(k, rc);
    }
    let r = env.admin.order(&o).await.unwrap();
    let (gone, veiled) = (r.created["gone"], r.created["veiled"]);
    env.admin.order(Order::new().delete(gone)).await.unwrap();
    let mut all = pages.clone();
    all.extend([gone, veiled]);
    // a member who makes pages in ra only: reads every page, but only the room ra
    let (member_id, _) = env.person(&format!("pager{}", Uuid::new_v4().simple()), &[]).await;
    env.admin.assign_in("t:page-maker", member_id, ra).await.unwrap();
    // a summary as a list shows it, from an object read alone (`at`: of an end at a version)
    let summary = |v: &Value, at: Option<i64>| {
        let types: Vec<Shown> = serde_json::from_value(v["types"].clone()).unwrap();
        let mut s = json!({"id": v["id"], "displayName": env.store.main_type(&types).map(|t| t.display_name.clone()).unwrap_or_default(), "types": types.iter().map(|t| t.type_name.clone()).collect::<Vec<_>>()});
        if let Some(a) = at {
            s["at"] = json!(a);
        }
        s
    };
    // the entries of a page without their link, by id
    let entries = |l: &[i3cm_store::read::Summary], linked: bool| -> std::collections::BTreeMap<Uuid, Value> {
        l.iter()
            .map(|s| {
                assert_eq!(s.link.is_some(), linked, "{s:?}");
                let mut v = serde_json::to_value(s).unwrap();
                v.as_object_mut().unwrap().remove("link");
                (s.id, v)
            })
            .collect()
    };
    // first without hidden objects (no read asks for them then), then with the page `veiled`
    // hidden, which every view asks about on its own
    for hiding in [false, true] {
        if hiding {
            env.admin.order(Order::new().hide(veiled, Some("test"))).await.unwrap();
        }
        let admin = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
        let member = env.store.ctx(env.init.tenant, member_id).await.unwrap();
        // no round trip per object for the placements: a fixed number per page (with hidden objects
        // one more per object, the hidden state)
        let bound = |n: usize| if hiding { n as u64 + 10 } else { 10 };
        for (who, ctx) in [("admin", &admin), ("member", &member)] {
            let who = format!("{who}{}", if hiding { " (hiding)" } else { "" });
            let who = who.as_str();
            // each object read alone: its view, or none where it is not found
            let mut alone: std::collections::BTreeMap<Uuid, Option<Value>> = Default::default();
            for id in &all {
                alone.insert(
                    *id,
                    match env.store.get_object(ctx, *id, None, "en").await {
                        Ok(v) => Some(serde_json::to_value(v).unwrap()),
                        Err(e) if e.kind == i3cm_core::ErrorKind::NotFound => None,
                        Err(e) => panic!("{who}: {e:?}"),
                    },
                );
            }
            assert!(alone[&gone].is_none(), "{who}: the deleted page is not found");
            // in a list: neither deleted nor hidden
            let listed = |id: &Uuid| {
                alone[id].as_ref().filter(|v| !v["deleted"].as_bool().unwrap() && v["hidden"].is_null()).map(|v| summary(v, None))
            };
            let rooms_of =
                |v: &Value| v["rooms"].as_array().unwrap().iter().map(|r| r.as_str().unwrap().parse::<Uuid>().unwrap()).collect::<Vec<_>>();
            for (n, id) in pages.iter().enumerate() {
                let v = alone[id].as_ref().unwrap_or_else(|| panic!("{who}: page {n} readable"));
                let want = if who.starts_with("member") {
                    1
                } else if n % 3 == 0 || (1..20).contains(&n) {
                    3
                } else {
                    2
                };
                assert_eq!(rooms_of(v).len(), want, "{who}: page {n}: {v}");
                if who.starts_with("member") {
                    assert_eq!(rooms_of(v), vec![ra], "{who}: only the room it may read: {v}");
                }
            }
            // a batch with the deleted, the hidden, an unknown and a repeated id
            let mut ids: Vec<Uuid> = pages[..196].to_vec();
            ids.extend([gone, veiled, Uuid::new_v4(), pages[0]]);
            let (got, trips) = count_trips(env.store.get_objects(ctx, &ids, "en")).await;
            let (found, missing) = got.unwrap();
            let want_found: Vec<&Value> = ids[..198].iter().filter_map(|id| alone[id].as_ref()).collect();
            let want_missing: Vec<Uuid> = ids[..199].iter().filter(|id| alone.get(*id).is_none_or(|v| v.is_none())).copied().collect();
            assert_eq!(
                found.iter().map(|f| serde_json::to_value(f).unwrap()).collect::<Vec<_>>(),
                want_found.into_iter().cloned().collect::<Vec<_>>(),
                "{who}: the batch shows each object as a read of it alone"
            );
            assert_eq!(missing, want_missing, "{who}");
            assert!(trips <= bound(200), "{who}: a batch of 200 asked the database {trips} times");
            // the end of the scan, a page of a room and a list with `where`: the entries of objects
            // read alone, none else
            let want_end: std::collections::BTreeMap<Uuid, Value> = all.iter().filter_map(|id| listed(id).map(|s| (*id, s))).collect();
            let (r, trips) = count_trips(env.store.ends_page(ctx, scan, "pages", 1000, 0, "en")).await;
            assert_eq!(entries(&r.unwrap().0, true), want_end, "{who}: the end");
            assert!(
                trips <= bound(want_end.len() + 1),
                "{who}: a page of {} entries of an end asked the database {trips} times",
                want_end.len()
            );
            let in_rc: Vec<Uuid> =
                all.iter().enumerate().filter(|(n, _)| n % 3 == 0 || (1..20).contains(n) || *n >= 300).map(|(_, id)| *id).collect();
            let want_rc: std::collections::BTreeMap<Uuid, Value> = in_rc.iter().filter_map(|id| listed(id).map(|s| (*id, s))).collect();
            let (r, trips) = count_trips(env.store.room_objects_page(ctx, rc, 1000, 0, "en")).await;
            assert_eq!(entries(&r.unwrap().0, false), want_rc, "{who}: the room");
            assert!(
                trips <= bound(want_rc.len() + 1),
                "{who}: a page of {} objects of a room asked the database {trips} times",
                want_rc.len()
            );
            let q = StoreQuery { where_: Some("n >= 0".into()), limit: Some(500), ..Default::default() };
            let (r, trips) = count_trips(env.store.list(ctx, "t:Page", &q, "en")).await;
            assert_eq!(entries(&r.unwrap(), false), want_end, "{who}: the list with `where`");
            assert!(trips <= bound(want_end.len() + 1), "{who}: a list page with `where` asked the database {trips} times");
            // the end at the version with the first hundred pages: each entry in its state then, as
            // read alone through the scan at that version
            let (r, trips) = count_trips(env.store.ends_page_at(ctx, scan, "pages", Some(v0), 1000, 0, "en")).await;
            let mut want_at = std::collections::BTreeMap::new();
            let mut denied = None;
            for id in &pages[..100] {
                match env.store.get_object_at(ctx, *id, Some(v0), Some((scan, "pages")), "en").await {
                    Ok(v) => {
                        want_at.insert(*id, summary(&serde_json::to_value(v).unwrap(), Some(v0)));
                    }
                    Err(e) if e.kind == i3cm_core::ErrorKind::NotFound => denied = Some(e.error_id),
                    Err(e) => panic!("{who}: {e:?}"),
                }
            }
            match r {
                Ok((l, _)) => {
                    assert_eq!(entries(&l, true), want_at, "{who}: the end at a version");
                    // the state at the version is read per entry; the placements of now once
                    assert!(trips <= bound(100) + 100, "{who}: the end at a version asked the database {trips} times");
                }
                // without `history` on the scan: refused as reading each entry through it is
                Err(e) => assert_eq!((Some(e.error_id.clone()), want_at.len()), (denied, 0), "{who}: {e:?}"),
            }
            if who.starts_with("admin") {
                assert_eq!(want_at.len(), 100, "the administrator reads the end at the version");
            }
        }
    }
}

/// `GET /v1/rooms/{id}/objects` pages with `I3cm-Next` like the other lists.
#[tokio::test]
async fn room_objects_page_with_next() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let tok = env.init.token.clone();
    let root = env.rooms["root"];
    let mut ops = vec![json!({"op": "create", "ref": "r", "room": root, "types": {"base:Room": {"name": "paged"}}})];
    for n in 0..3 {
        ops.push(json!({"op": "create", "ref": format!("p{n}"), "room": "r", "types": {"t:Page": {"n": n}}}));
    }
    let v: Value =
        http.post(format!("{base}/v1/orders")).bearer_auth(&tok).json(&json!({"ops": ops})).send().await.unwrap().json().await.unwrap();
    let room = v["created"]["r"].as_str().unwrap().to_string();
    let r = http.get(format!("{base}/v1/rooms/{room}/objects?limit=2")).bearer_auth(&tok).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers().get("i3cm-next").and_then(|h| h.to_str().ok()), Some("2"));
    let v: Value = r.json().await.unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(2), "{v}");
    let r = http.get(format!("{base}/v1/rooms/{room}/objects?limit=2&offset=2")).bearer_auth(&tok).send().await.unwrap();
    assert!(r.headers().get("i3cm-next").is_none(), "the real end");
    let v: Value = r.json().await.unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(1), "{v}");
    let r = http.get(format!("{base}/v1/rooms/{room}/objects?limit=3")).bearer_auth(&tok).send().await.unwrap();
    assert!(r.headers().get("i3cm-next").is_none(), "exactly one page");
}

/// `pathName` in the aspect API: the name in paths with collisions resolved exactly as the file
/// system shows it, for children (also page by page), one entry and an index.
#[tokio::test]
async fn path_names_match_the_file_system() {
    let env = env().await;
    let de = env.admin.clone().with_lang("de");
    let mut o = Order::new();
    for k in ["a", "b", "c"] {
        o.create(
            k,
            None,
            json!({"sample:Mail": {"receivedAt": "2026-11-25T10:00:00+01:00", "sender": "bob@example.org", "subject": "Plan"}}),
        );
    }
    env.admin.order(&o).await.unwrap();
    let out = de.tool_exec("/sample:mailbox/2026-11-25", &["ls", "."]).await.unwrap();
    let mut listed: Vec<String> = out["stdout"].as_str().unwrap().lines().filter(|l| !l.ends_with(".md")).map(String::from).collect();
    listed.sort();
    assert_eq!(listed.len(), 3, "{out}");
    assert!(listed.iter().any(|d| d.ends_with(" ~2")) && listed.iter().any(|d| d.ends_with(" ~3")), "{listed:?}");
    let day = de.aspect_children("sample:mailbox", "").await.unwrap().into_iter().find(|n| n.name == "2026-11-25").unwrap();
    assert_eq!(day.path_name.as_deref(), Some("2026-11-25"));
    let kids = de.aspect_children("sample:mailbox", &day.node).await.unwrap();
    let mut names: Vec<String> = kids.iter().map(|k| k.path_name.clone().expect("pathName")).collect();
    names.sort();
    assert_eq!(names, listed, "the names the file system shows");
    assert!(kids.iter().all(|k| k.name == kids[0].name), "the plain names collide");
    for (i, k) in kids.iter().enumerate() {
        let page = de.aspect_children_page("sample:mailbox", &day.node, i as i64, 1).await.unwrap();
        assert_eq!(page[0].path_name, k.path_name, "page {i}");
        let e = de.aspect_entry("sample:mailbox", &k.node, None).await.unwrap();
        assert_eq!(e.path_name, k.path_name, "entry");
        let name = k.path_name.clone().unwrap();
        let idx = de.aspect_index("sample:mailbox", &k.node, None).await.unwrap();
        assert!(idx.contains(&format!("_pathName: \"{name}\"\n")), "{idx}");
        assert_eq!(idx, de.aspect_index("sample:mailbox", &k.node, Some(&name)).await.unwrap(), "as the file system reads it");
        assert_eq!(e.size, Some(idx.len() as u64), "the size of that index");
    }
}

/// A page of children with `pathName` asks the database a number of times that does not grow
/// with the listing: the names of the whole listing come from a set-based read, not from one
/// object read per child, and they are the names the complete listing gives.
#[tokio::test]
async fn aspect_pages_do_not_read_every_child() {
    let env = env().await;
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let mut trips = vec![];
    let mut made = 0;
    for total in [40usize, 240] {
        let mut o = Order::new();
        for i in made..total {
            // seven subjects only: the plain names collide and take ` ~2`, ` ~3`, …
            o.create(&format!("m{i}"), None, json!({"sample:Mail": {"receivedAt": "2026-10-03T10:00:00+01:00", "sender": "bob@example.org", "subject": format!("Plan {}", i % 7)}}));
        }
        env.admin.order(&o).await.unwrap();
        made = total;
        let day = env
            .store
            .aspect_children(&ctx, "sample:mailbox", "", "en")
            .await
            .unwrap()
            .into_iter()
            .find(|n| n.name == "2026-10-03")
            .expect("the day");
        let all = env.store.aspect_children(&ctx, "sample:mailbox", &day.node, "en").await.unwrap();
        assert_eq!(all.len(), total);
        assert!(all.iter().any(|n| n.path_name.as_deref().is_some_and(|p| p.contains(" ~"))), "names collide");
        for offset in [10, 35] {
            let page = i3cm_store::aspect::Page { offset, limit: Some(5), after: None };
            let (kids, t) =
                i3cm_store::read::count_trips(env.store.aspect_children_paged(&ctx, "sample:mailbox", &day.node, "en", page)).await;
            let kids = kids.unwrap();
            assert_eq!(kids.len(), 5);
            for k in &kids {
                let whole = all.iter().find(|x| x.node == k.node).expect("in the complete listing");
                assert!(k.path_name.is_some(), "{k:?}");
                assert_eq!(k.path_name, whole.path_name, "the name of the complete listing");
            }
            trips.push(t);
        }
        // an empty page reads nothing for names
        let page = i3cm_store::aspect::Page { offset: total as i64, limit: Some(5), after: None };
        let (kids, t) = i3cm_store::read::count_trips(env.store.aspect_children_paged(&ctx, "sample:mailbox", &day.node, "en", page)).await;
        assert!(kids.unwrap().is_empty());
        assert!(t < 10, "an empty page asked the database {t} times");
    }
    println!("trips per page of 5: 40 children {:?}, 240 children {:?}", &trips[..2], &trips[2..]);
    assert!(trips[2] <= trips[0] + 10 && trips[3] <= trips[1] + 10, "six times the children must not cost a read per child: {trips:?}");
}

/// The set-based names of a listing are the names the view of each object gives, for every
/// reader and language: a member who cannot read a second part type, a hidden object (left out,
/// or listed with `show_hidden`), uploads with a file name, objects without a name, names that
/// take their fallback and names that still collide (` ~2`). Each page, read through the
/// set-based names, carries the names of the complete listing, read object by object.
#[tokio::test]
async fn aspect_page_names_match_the_listing_for_every_reader() {
    let env = env().await;
    let mut o = Order::new();
    for i in 0..60 {
        let r = format!("d{i}");
        // six titles, a third of them empty; every second one also a scan (a second part type)
        let title = if i % 3 == 0 { String::new() } else { format!("Report {}", i % 6) };
        let mut types = json!({"sample:Document": {"title": title}});
        if i % 2 == 0 {
            types["t:Scan"] = json!({"label": format!("L{}", i % 4)});
        }
        o.create(&r, None, types);
        if i % 10 == 1 {
            o.content(r.as_str(), b"some bytes", "text/plain", Some(format!("upload {i}.txt").as_str()));
        }
    }
    let created = env.admin.order(&o).await.unwrap().created;
    let mut h = Order::new();
    h.hide(created["d7"], None);
    env.admin.order(&h).await.unwrap();
    let (pid, _) = env.person("docreader", &[]).await;
    env.admin.assign("t:read-docs", pid).await.unwrap();

    let admin = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let shown = i3cm_store::context::Ctx { show_hidden: true, ..admin.clone() };
    let member = env.store.ctx(env.init.tenant, pid).await.unwrap();
    let mut lens = vec![];
    for (who, ctx, lang) in
        [("admin", &admin, "en"), ("admin", &admin, "de"), ("admin with hidden", &shown, "en"), ("member", &member, "en")]
    {
        let all = env.store.aspect_children(ctx, "t:names", "", lang).await.unwrap();
        lens.push(all.len());
        let names: Vec<String> =
            all.iter().map(|n| n.path_name.clone().unwrap_or_else(|| panic!("{who}/{lang}: pathName of {n:?}"))).collect();
        assert!(names.iter().any(|n| n.contains(" ~")), "{who}/{lang}: names still collide: {names:?}");
        let mut paged = vec![];
        for offset in (0..all.len()).step_by(7) {
            let page = i3cm_store::aspect::Page { offset: offset as i64, limit: Some(7), after: None };
            for k in env.store.aspect_children_paged(ctx, "t:names", "", lang, page).await.unwrap() {
                let whole = all.iter().find(|x| x.node == k.node).unwrap_or_else(|| panic!("{who}/{lang}: {} not in the listing", k.node));
                assert_eq!((&k.name, &k.path_name), (&whole.name, &whole.path_name), "{who}/{lang}: {}", k.node);
                paged.push(k.path_name.clone().unwrap());
            }
        }
        let mut a = names.clone();
        a.sort();
        paged.sort();
        assert_eq!(paged, a, "{who}/{lang}: the pages together give the listing");
        match (who, lang) {
            ("admin", "en") => assert!(names.iter().any(|n| n.contains(" - L")), "fallback names from the second part: {names:?}"),
            ("admin", "de") => assert!(names.iter().all(|n| n.starts_with("Dok")), "{names:?}"),
            ("member", _) => assert!(!names.iter().any(|n| n.contains(" - L")), "the member reads no scan part: {names:?}"),
            _ => {}
        }
    }
    assert_eq!(lens, vec![59, 59, 60, 59], "the hidden object only with show_hidden, never for the member");
    // the same over HTTP with Accept-Language
    let de = env.admin.clone().with_lang("de");
    let all = de.aspect_children("t:names", "").await.unwrap();
    for offset in (0..all.len()).step_by(9) {
        for k in de.aspect_children_page("t:names", "", offset as i64, 9).await.unwrap() {
            let whole = all.iter().find(|x| x.node == k.node).expect("in the listing");
            assert_eq!(k.path_name, whole.path_name, "over HTTP: {}", k.node);
            assert!(k.path_name.as_deref().is_some_and(|p| p.starts_with("Dok")), "{k:?}");
        }
    }
}

/// Parts of the same type nest at most four levels below the topmost whole of that type.
#[tokio::test]
async fn parts_of_the_same_type_nest_four_levels() {
    let env = env().await;
    let root = env.rooms["root"];
    let mut o = Order::new();
    for n in 0..5 {
        o.create(&format!("s{n}"), Some(root), json!({"t:Scan": {"label": format!("s{n}")}}));
    }
    for n in 1..5 {
        o.link("t:Scan.attachedTo", format!("s{n}").as_str(), format!("s{}", n - 1).as_str());
    }
    let r = env.admin.order(&o).await.unwrap();
    let s4 = r.created["s4"];
    // a fifth level is refused
    let mut o = Order::new();
    o.create("s5", Some(root), json!({"t:Scan": {"label": "s5"}}));
    o.link("t:Scan.attachedTo", "s5", s4);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!((e.error_id(), e.status()), (Some("partOf.too_deep"), Some(409)), "{e:?}");
    // so is a chain that would reach below the fourth level as a whole
    let mut o = Order::new();
    for n in 0..3 {
        o.create(&format!("x{n}"), Some(root), json!({"t:Scan": {"label": format!("x{n}")}}));
    }
    o.link("t:Scan.attachedTo", "x1", "x0").link("t:Scan.attachedTo", "x2", "x1");
    let x = env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.link("t:Scan.attachedTo", x.created["x0"], r.created["s2"]);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("partOf.too_deep"), "levels 3 to 5");
    let mut o = Order::new();
    o.link("t:Scan.attachedTo", x.created["x0"], r.created["s1"]);
    env.admin.order(&o).await.expect("levels 2 to 4");
    // parts of another type do not count: a page of the deepest scan is fine
    let mut o = Order::new();
    o.create("p", Some(root), json!({"t:Page": {"n": 1}}));
    o.link("t:Page.scan", "p", s4);
    env.admin.order(&o).await.expect("a page in a scan at the fourth level");
}

/// Named filters of the catalog may follow references also when module code queries with them;
/// free expressions keep the restriction.
#[tokio::test]
async fn named_filters_with_paths_in_module_queries() {
    let env = env().await;
    let mut o = Order::new();
    o.create("t", None, json!({"t:Team": {"name": "a"}}));
    o.create("p", None, json!({"base:Person": {"firstName": "Tea", "lastName": "Team"}, "t:Staff": {}}));
    o.link("t:Staff.team", "p", "t");
    o.create("l", None, json!({"t:LeaveRequest": {"days": 3}}));
    o.link("t:LeaveRequest.applicant", "l", "p");
    o.create("other", None, json!({"t:LeaveRequest": {"days": 4}}));
    env.admin.order(&o).await.unwrap();
    let c = env.store.client().await.unwrap();
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    for named in ["@team-a", "@t:team-a", " @team-a "] {
        let (items, _) = env.store.query_in(&c, &ctx, "t:LeaveRequest", named, None, 50, "en").await.unwrap();
        assert_eq!(items.len(), 1, "{named}");
    }
    for free in ["applicant.team.name = 'a'", "@team-a and days > 1", "not(@team-a)"] {
        let e = env.store.query_in(&c, &ctx, "t:LeaveRequest", free, None, 50, "en").await.unwrap_err();
        assert_eq!(e.error_id, "query.path_not_allowed", "{free}");
    }
}

/// A named filter with `first`: the window is formed over all objects matching its `where`, per
/// group and in order; lists, module queries and locks by filter see its readable members only, so
/// `n` bounds a group for every caller; it carries no events.
#[tokio::test]
async fn first_n_per_group() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let mut o = Order::new();
    o.create("p1", None, json!({"base:Person": {"firstName": "A", "lastName": "One"}}));
    o.create("p2", None, json!({"base:Person": {"firstName": "B", "lastName": "Two"}}));
    let rows = [
        ("a", 1, "submitted", Some("p1"), Some(tsub)),
        ("b", 5, "submitted", Some("p1"), Some(tsub)),
        ("c", 3, "submitted", Some("p1"), None),
        ("d", 9, "done", Some("p1"), None),
        ("e", 2, "submitted", Some("p2"), None),
        ("f", 4, "submitted", None, None),
    ];
    for (r, days, status, who, room) in rows {
        o.create(r, room, json!({"t:LeaveRequest": {"days": days, "status": status}}));
        if let Some(w) = who {
            o.link("t:LeaveRequest.applicant", r, w);
        }
    }
    let created = env.admin.order(&o).await.unwrap().created;
    let ids = |keys: &[&str]| -> std::collections::BTreeSet<Uuid> { keys.iter().map(|k| created[*k]).collect() };
    let c = env.store.client().await.unwrap();
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let query = |ctx: i3cm_store::Ctx, w: &'static str| {
        let (store, c) = (env.store.clone(), &c);
        async move {
            let (items, _) = store.query_in(c, &ctx, "t:LeaveRequest", w, None, 50, "en").await.unwrap();
            items.into_iter().map(|x| x.id).collect::<std::collections::BTreeSet<Uuid>>()
        }
    };
    // p1: b and c (a is third, d not pending); p2: e; without applicant: f
    assert_eq!(query(ctx.clone(), "@t:window").await, ids(&["b", "c", "e", "f"]));
    assert_eq!(query(ctx.clone(), "@t:window and days > 2").await, ids(&["b", "c", "f"]), "combined in a free query");
    assert_eq!(query(ctx.clone(), "not(@t:window) and status = 'submitted'").await, ids(&["a"]));
    assert_eq!(query(ctx.clone(), "not(@t:window)").await, ids(&["a", "d"]), "first under not");
    // a window over a window: the longest of each applicant's first two
    assert_eq!(query(ctx.clone(), "@t:top-of-window").await, ids(&["b", "e", "f"]));
    // one per room: the earliest, ties (one order) by id
    let in_tsub = ids(&["a", "b"]).into_iter().min().unwrap();
    let in_root = ids(&["c", "e", "f"]).into_iter().min().unwrap();
    assert_eq!(query(ctx.clone(), "@t:one-per-room").await, [in_tsub, in_root].into());
    // the list of an aspect
    let listed: std::collections::BTreeSet<Uuid> =
        env.admin.aspect_children("t:leave-window", "").await.unwrap().into_iter().filter_map(|n| n.id).collect();
    assert_eq!(listed, ids(&["b", "c", "e", "f"]));
    // a reader of tsub only: a and b are readable, but a is not among the first two of p1
    let (u, uc) = env.person("windowreader", &[]).await;
    env.admin.assign_in("t:roomless-reader", u, tsub).await.unwrap();
    let uctx = env.store.ctx(env.init.tenant, u).await.unwrap();
    assert_eq!(query(uctx.clone(), "@t:window").await, ids(&["b"]), "n bounds the group whatever the caller reads");
    let listed: Vec<Uuid> = uc.aspect_children("t:leave-window", "").await.unwrap().into_iter().filter_map(|n| n.id).collect();
    assert_eq!(listed, vec![created["b"]]);
    // a lock by filter takes members of the window only; one moves up when another leaves it
    let req = |v: Value| -> i3cm_store::leases::LockRequest { serde_json::from_value(v).unwrap() };
    let g = env.store.lock_objects(&ctx, &req(json!({"filter": "@t:window", "limit": 10, "ttl": 60}))).await.unwrap();
    assert_eq!(g.objects.iter().copied().collect::<std::collections::BTreeSet<_>>(), ids(&["b", "c", "e", "f"]));
    let b = created["b"];
    let mut o = Order::new();
    o.update(b, json!({"t:LeaveRequest": {"status": "done"}}));
    let mut c2 = ctx.clone();
    let mut order: i3cm_store::Order = serde_json::from_value(serde_json::to_value(&o).unwrap()).unwrap();
    order.locks = g.lock.clone().into_iter().collect();
    env.store.execute(&mut c2, &order).await.unwrap();
    assert_eq!(query(ctx.clone(), "@t:window").await, ids(&["a", "c", "e", "f"]), "a moves up as b leaves");
    // no events and no hooks on a window
    let e = env.store.event_filter("t:window").unwrap_err();
    assert_eq!((e.error_id.as_str(), e.params["reason"].as_str()), ("filter.not_bindable", Some("first")));
    assert!(env.store.event_filter("t:pending").is_ok(), "its base condition carries events");
    // the events of the window: who may read its type learns that it carries none, who may
    // not learns nothing of the filter, as of one that does not exist
    use i3cm_core::error::ErrorKind;
    let e = env.store.event_filter_for(&uctx, "t:window").unwrap_err();
    assert_eq!((e.kind, e.error_id.as_str()), (ErrorKind::Invalid, "filter.not_bindable"));
    let (blind, _) = env.person("windowblind", &[]).await;
    let bctx = env.store.ctx(env.init.tenant, blind).await.unwrap();
    let e = env.store.event_filter_for(&bctx, "t:window").unwrap_err();
    assert_eq!((e.kind, e.error_id.as_str(), e.params.get("reason")), (ErrorKind::NotFound, "filter.unknown", None));
    let e = env.store.event_filter_for(&bctx, "t:nope").unwrap_err();
    assert_eq!((e.kind, e.error_id.as_str()), (ErrorKind::NotFound, "filter.unknown"));
    let listed = env.store.named_filters_for(&ctx);
    let w = listed.iter().find(|f| f["name"] == "t:window").unwrap();
    assert_eq!((w["events"].clone(), w["first"]["n"].clone()), (json!(false), json!(2)), "{w}");
}

/// A window's keys and limits are checked when the catalog is loaded.
#[test]
fn first_is_checked_with_the_catalog() {
    let with = |first: Value, filter_where: &str| {
        let mut c = test_cat();
        let t = c.modules.iter_mut().find(|m| m.name == "t").unwrap();
        t.filters
            .push(serde_json::from_value(json!({"name": "t:w", "type": "t:LeaveRequest", "where": filter_where, "first": first})).unwrap());
        Model::new(c).map(|_| ()).map_err(|e| e.error_id)
    };
    assert_eq!(with(json!({"n": 3, "per": ["applicant", "_room"], "order": ["days desc", "_createdAt"]}), "days > 0"), Ok(()));
    // an attribute of an attached type is a key, too
    assert_eq!(with(json!({"n": 3, "per": ["mark"]}), "days > 0"), Ok(()));
    for (first, why) in [
        (json!({"n": 0}), "n of 0"),
        (json!({"n": 1001}), "n above 1000"),
        (json!({"n": 1, "per": ["nope"]}), "unknown name"),
        (json!({"n": 1, "per": ["days desc"]}), "direction in a group key"),
        (json!({"n": 1, "order": ["days up"]}), "unknown direction"),
        (json!({"n": 1, "per": ["a", "b", "c", "d"]}), "four keys"),
        (json!({"n": 1, "per": ["applicant.team"]}), "a path"),
        (json!({"n": 1, "per": ["_id"]}), "a reserved name"),
        (json!({"n": 1, "order": ["applicant"]}), "a reference end has no meaningful order"),
        (json!({"n": 1, "order": ["_room"]}), "nor has a room"),
    ] {
        assert_eq!(with(first, "days > 0"), Err("filter.bad_first".to_string()), "{why}");
    }
    // a reference end that reaches several objects (leaveRequests of a person) is no key
    let mut c = test_cat();
    let t = c.modules.iter_mut().find(|m| m.name == "t").unwrap();
    t.filters.push(
        serde_json::from_value(
            json!({"name": "t:wp", "type": "base:Person", "where": "lastName != 'x'", "first": {"n": 1, "per": ["leaveRequests"]}}),
        )
        .unwrap(),
    );
    assert_eq!(Model::new(c).map(|_| ()).unwrap_err().error_id, "filter.bad_first");
    // the window is the same for every caller: no %me in its condition
    assert_eq!(with(json!({"n": 1}), "applicant = %me"), Err("filter.bad_first".to_string()));
    // nor `_hidden`, which depends on the caller's rights (refused in every catalog filter)
    assert!(with(json!({"n": 1}), "_hidden = false").is_err());
    // a reference end and `_room` group, `_createdAt` orders
    assert_eq!(with(json!({"n": 1, "per": ["applicant", "_room"], "order": ["_createdAt desc"]}), "days > 0"), Ok(()));
}

/// The view names the origin of each readable placement beside `rooms`.
#[tokio::test]
async fn placements_name_their_origin() {
    let env = env().await;
    let root = env.rooms["root"];
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let tok = env.init.token.clone();
    let ops = json!([
        {"op": "create", "ref": "a", "room": root, "types": {"base:Room": {"name": "ra"}}},
        {"op": "create", "ref": "b", "room": root, "types": {"base:Room": {"name": "rb"}}},
        {"op": "create", "ref": "s", "room": "a", "types": {"t:Scan": {"label": "whole"}}},
        {"op": "create", "ref": "p", "room": "b", "types": {"t:Page": {"n": 1}}},
        {"op": "link", "reference": "t:Page.scan", "from": "p", "to": "s"},
        {"op": "place", "id": "p", "room": "a"}
    ]);
    let v: Value =
        http.post(format!("{base}/v1/orders")).bearer_auth(&tok).json(&json!({"ops": ops})).send().await.unwrap().json().await.unwrap();
    let (a, b, p) = (v["created"]["a"].as_str().unwrap(), v["created"]["b"].as_str().unwrap(), v["created"]["p"].as_str().unwrap());
    let view: Value = http.get(format!("{base}/v1/objects/{p}")).bearer_auth(&tok).send().await.unwrap().json().await.unwrap();
    let placements = view["placements"].as_array().unwrap();
    assert!(placements.contains(&json!({"room": b, "origin": "own"})), "{view}");
    assert!(placements.contains(&json!({"room": a, "origin": "own"})), "{view}");
    assert!(placements.contains(&json!({"room": a, "origin": "whole"})), "{view}");
    assert_eq!(placements.len(), 3, "{view}");
    let rooms: Vec<&str> = view["rooms"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert_eq!(rooms.len(), 2, "rooms stays, each room once: {view}");
    // a reader who cannot read the rooms sees none of them
    let (u, uc) = env.person("pageonly", &[]).await;
    env.admin.assign("t:all-but-grant", u).await.unwrap();
    let mine = uc.get_object(p.parse().unwrap(), None).await.unwrap();
    assert_eq!(mine.placements.len(), 3, "a reader of rooms sees them all");
    let (w, wc) = env.person("noroom", &[]).await;
    env.admin.assign("t:scan-editor", w).await.unwrap();
    let s = v["created"]["s"].as_str().unwrap().parse().unwrap();
    let theirs = wc.get_object(s, None).await.unwrap();
    assert!(theirs.rooms.is_empty() && theirs.placements.is_empty(), "no room readable: {:?}", theirs.placements);
}

/// `create` with `sameRoomsAs` and `sameWholeAs`: the rooms of its own and the whole of a model
/// object, checked with the caller's rights and never named; `may` answers the same.
#[tokio::test]
async fn create_like_a_model_object() {
    use i3cm_core::catalog::Art;
    let env = env().await;
    let root = env.rooms["root"];
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let ops = json!([
        {"op": "create", "ref": "a", "room": root, "types": {"base:Room": {"name": "whole-room"}}},
        {"op": "create", "ref": "b", "room": root, "types": {"base:Room": {"name": "work"}}},
        {"op": "create", "ref": "c", "room": root, "types": {"base:Room": {"name": "other"}}},
        {"op": "create", "ref": "d", "room": "b", "types": {"base:Room": {"name": "below-work"}}},
        {"op": "create", "ref": "s", "room": "a", "types": {"t:Scan": {"label": "whole"}}},
        {"op": "create", "ref": "m", "room": "b", "types": {"t:Page": {"n": 1}}},
        {"op": "link", "reference": "t:Page.scan", "from": "m", "to": "s"},
        {"op": "create", "ref": "m2", "room": "b", "types": {"t:Page": {"n": 2}}},
        {"op": "place", "id": "m2", "room": "c"},
        {"op": "create", "ref": "lone", "room": "b", "types": {"t:Page": {"n": 3}}},
        {"op": "link", "reference": "t:Page.scan", "from": "lone", "to": "s"},
        {"op": "remove", "id": "lone", "room": "b"}
    ]);
    let order = |tok: String, ops: Value| {
        let (http, base) = (http.clone(), base.clone());
        async move {
            let r = http.post(format!("{base}/v1/orders")).bearer_auth(&tok).json(&json!({"ops": ops})).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let (code, v) = order(env.init.token.clone(), ops).await;
    assert_eq!(code, 200, "{v}");
    let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
    let (a, b, c, d, s, m, m2, lone) = (id("a"), id("b"), id("c"), id("d"), id("s"), id("m"), id("m2"), id("lone"));
    let view = |x: &str| {
        let (http, base, tok) = (http.clone(), base.clone(), env.init.token.clone());
        let x = x.to_string();
        async move { http.get(format!("{base}/v1/objects/{x}")).bearer_auth(&tok).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    // the rooms of its own of the model, not those through its whole
    let (code, r) =
        order(env.init.token.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": m, "types": {"t:Page": {"n": 10}}}])).await;
    assert_eq!(code, 200, "{r}");
    let n = view(r["created"]["n"].as_str().unwrap()).await;
    assert_eq!(n["placements"], json!([{"room": b, "origin": "own"}]), "{n}");
    // and the whole: the new page lies in the whole's room through it
    let (code, r) = order(
        env.init.token.clone(),
        json!([{"op": "create", "ref": "n", "sameRoomsAs": {"of": m}, "sameWholeAs": m, "types": {"t:Page": {"n": 11}}}]),
    )
    .await;
    assert_eq!(code, 200, "{r}");
    let n2 = r["created"]["n"].as_str().unwrap().to_string();
    let nv = view(&n2).await;
    let pl = nv["placements"].as_array().unwrap();
    assert!(pl.contains(&json!({"room": b, "origin": "own"})) && pl.contains(&json!({"room": a, "origin": "whole"})), "{nv}");
    let pages: Value =
        http.get(format!("{base}/v1/objects/{s}/ends/pages")).bearer_auth(&env.init.token).send().await.unwrap().json().await.unwrap();
    assert!(pages.as_array().unwrap().iter().any(|p| p["id"] == n2.as_str()), "{pages}");
    // several rooms of its own: all of them
    let (code, r) =
        order(env.init.token.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": m2, "types": {"t:Page": {"n": 12}}}])).await;
    assert_eq!(code, 200, "{r}");
    assert_eq!(view(r["created"]["n"].as_str().unwrap()).await["rooms"].as_array().map(Vec::len), Some(2));
    // a model with no whole: no whole for the new object
    let (code, r) = order(
        env.init.token.clone(),
        json!([{"op": "create", "ref": "n", "room": root, "sameWholeAs": m2, "types": {"t:Page": {"n": 13}}}]),
    )
    .await;
    assert_eq!(code, 200, "{r}");
    // no room of its own: the fallback, else create.no_rooms
    let (code, r) =
        order(env.init.token.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": lone, "types": {"t:Page": {"n": 14}}}])).await;
    assert_eq!((code, r["error_id"].as_str()), (409, Some("create.no_rooms")), "{r}");
    let (code, r) = order(
        env.init.token.clone(),
        json!([{"op": "create", "ref": "n", "sameRoomsAs": {"of": lone, "fallback": c}, "types": {"t:Page": {"n": 14}}}]),
    )
    .await;
    assert_eq!(code, 200, "{r}");
    assert_eq!(view(r["created"]["n"].as_str().unwrap()).await["rooms"], json!([c]));
    let (code, r) = order(
        env.init.token.clone(),
        json!([{"op": "create", "ref": "n", "room": root, "sameRoomsAs": m, "types": {"t:Page": {"n": 15}}}]),
    )
    .await;
    assert_eq!((code, r["error_id"].as_str()), (400, Some("create.room_and_same_rooms")), "{r}");
    // POST /v1/objects takes them as well
    let r = http
        .post(format!("{base}/v1/objects"))
        .bearer_auth(&env.init.token)
        .json(&json!({"sameRoomsAs": m, "sameWholeAs": m, "types": {"t:Page": {"n": 16}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);

    // a maker of pages and scans in `work` only
    let (u, uc) = env.person("pagemaker", &[]).await;
    env.admin.assign_in("t:page-maker", u, b.parse().unwrap()).await.unwrap();
    let ut = uc.token().to_string();
    let (code, r) = order(ut.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": m, "types": {"t:Page": {"n": 20}}}])).await;
    assert_eq!(code, 200, "in work: {r}");
    // a room of the model where it may not create: refused, the room not named
    let (code, r) = order(ut.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": m2, "types": {"t:Page": {"n": 21}}}])).await;
    assert_eq!((code, r["error_id"].as_str()), (404, Some("rights.denied")), "{r}");
    assert!(!r.to_string().contains(&c), "the room is not named: {r}");
    // the whole it may not write: refused, the whole not named
    let (code, r) =
        order(ut.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": m, "sameWholeAs": m, "types": {"t:Page": {"n": 22}}}])).await;
    assert_eq!(code, 404, "an unreadable whole is not found: {r}");
    assert!(!r.to_string().contains(&s), "the whole is not named: {r}");
    // a model it cannot read
    let (code, r) = order(ut.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": lone, "types": {"t:Page": {"n": 23}}}])).await;
    assert_eq!((code, r["error_id"].as_str()), (404, Some("object.not_found")), "{r}");

    // may(model, "create@T"[, fallback]) answers as such an order would
    let cl = env.store.client().await.unwrap();
    let uctx = env.store.ctx(env.init.tenant, u).await.unwrap();
    let actx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let may = |ctx: &i3cm_store::Ctx, x: &str, fallback: Option<&str>| {
        let (store, cl, ctx) = (&env.store, &cl, ctx.clone());
        let x: Uuid = x.parse().unwrap();
        let fallback: Option<Uuid> = fallback.map(|f| f.parse().unwrap());
        async move { store.may_on_with(&***cl, &ctx, x, Art::Create, Some("t:Page"), i3cm_store::CreateOn::Like(fallback)).await.unwrap() }
    };
    assert!(!may(&uctx, &m2, None).await, "no create in the model's other room");
    assert!(may(&actx, &m, None).await, "the admin");
    assert!(!may(&actx, &lone, None).await, "no room of its own, no fallback");
    assert!(may(&actx, &lone, Some(&c)).await, "the fallback");
    assert!(!may(&uctx, &m, None).await, "the whole is not writable for the maker");
    // a model it cannot read: false; a room it cannot read: as the order would (create below work)
    assert!(!may(&uctx, &lone, Some(&b)).await, "an unreadable model");
    assert!(may(&uctx, &d, None).await, "a room below work, unreadable but writable");
    assert!(!may(&uctx, &a, None).await, "a room without the right");
    let (code, r) = order(ut.clone(), json!([{"op": "create", "ref": "n", "room": d, "types": {"t:Page": {"n": 24}}}])).await;
    assert_eq!(code, 200, "the order agrees: {r}");
    // a scan of its own in work as a model with a whole it may write
    let (code, r) = order(
        ut.clone(),
        json!([
        {"op": "create", "ref": "w", "room": b, "types": {"t:Scan": {"label": "mine"}}},
        {"op": "create", "ref": "q", "room": b, "types": {"t:Page": {"n": 30}}},
        {"op": "link", "reference": "t:Page.scan", "from": "q", "to": "w"}]),
    )
    .await;
    assert_eq!(code, 200, "{r}");
    let q = r["created"]["q"].as_str().unwrap().to_string();
    assert!(may(&uctx, &q, None).await, "rooms and whole of its own");
    let (code, r) =
        order(ut.clone(), json!([{"op": "create", "ref": "n", "sameRoomsAs": q, "sameWholeAs": q, "types": {"t:Page": {"n": 31}}}])).await;
    assert_eq!(code, 200, "the order agrees: {r}");
    // a deleted fallback room: the order says room.unknown, so may says false
    let (code, r) =
        order(env.init.token.clone(), json!([{"op": "create", "ref": "g", "room": root, "types": {"base:Room": {"name": "gone"}}}])).await;
    assert_eq!(code, 200, "{r}");
    let gone = r["created"]["g"].as_str().unwrap().to_string();
    let (code, r) = order(env.init.token.clone(), json!([{"op": "delete", "id": gone}])).await;
    assert_eq!(code, 200, "{r}");
    assert!(!may(&actx, &lone, Some(&gone)).await, "a deleted fallback room");
    let (code, r) = order(
        env.init.token.clone(),
        json!([{"op": "create", "ref": "n", "sameRoomsAs": {"of": lone, "fallback": gone}, "types": {"t:Page": {"n": 32}}}]),
    )
    .await;
    assert_eq!((code, r["error_id"].as_str()), (404, Some("room.unknown")), "the order agrees: {r}");
    // other keys beside `of` and `fallback` are refused
    let (code, r) = order(
        env.init.token.clone(),
        json!([{"op": "create", "ref": "n", "sameRoomsAs": {"of": m, "fallbak": c}, "types": {"t:Page": {"n": 33}}}]),
    )
    .await;
    assert_eq!(code, 400, "{r}");
    // create@A+B beside an object means the same as for one type
    let both = |ctx: &i3cm_store::Ctx, x: &str, on: i3cm_store::CreateOn| {
        let (store, cl, ctx) = (&env.store, &cl, ctx.clone());
        let x: Uuid = x.parse().unwrap();
        async move { store.may_on_with(&***cl, &ctx, x, Art::Create, Some("t:Scan+t:Stamp"), on).await.unwrap() }
    };
    assert!(both(&actx, &m, i3cm_store::CreateOn::Like(None)).await, "rooms and whole of the model");
    assert!(!both(&actx, &lone, i3cm_store::CreateOn::Like(None)).await, "no room of its own");
    assert!(both(&actx, &lone, i3cm_store::CreateOn::Like(Some(c.parse().unwrap()))).await, "the fallback");
    // components built against WIT 0.9.0 and older keep the old meaning: the rooms the object
    // lies in, those through its whole included; a room only when it is readable
    let old = |ctx: &i3cm_store::Ctx, x: &str| {
        let (store, cl, ctx) = (&env.store, &cl, ctx.clone());
        let x: Uuid = x.parse().unwrap();
        async move { store.may_on(&***cl, &ctx, x, Art::Create, Some("t:Page")).await.unwrap() }
    };
    assert!(old(&actx, &lone).await, "in the whole's room, as before");
    assert!(!old(&uctx, &d).await, "an unreadable room, as before");
    assert!(old(&uctx, &m).await, "beside the model in work, no whole asked for");
    assert!(both(&actx, &lone, i3cm_store::CreateOn::Places).await, "create@A+B as before");
}

/// An end that takes one link at most is checked at the link itself: a second link to it is
/// refused at once, even when a later operation of the order would end the first; ending the
/// first link before making the new one replaces it.
#[tokio::test]
async fn a_full_end_refuses_a_second_link_at_once() {
    let env = env().await;
    let root = env.rooms["root"];
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let tok = env.init.token.clone();
    let post = |ops: Value| {
        let (http, base, tok) = (http.clone(), base.clone(), tok.clone());
        async move {
            let r = http.post(format!("{base}/v1/orders")).bearer_auth(&tok).json(&json!({"ops": ops})).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let (code, v) = post(json!([
        {"op": "create", "ref": "b", "room": root, "types": {"t:Binder": {"label": "one"}}},
        {"op": "create", "ref": "s1", "room": root, "types": {"t:Sheet": {"n": 1}}},
        {"op": "create", "ref": "s2", "room": root, "types": {"t:Sheet": {"n": 2}}},
        {"op": "link", "reference": "t:Sheet.binder", "from": "s1", "to": "b"}
    ]))
    .await;
    assert_eq!(code, 200, "{v}");
    let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
    let (b, s1, s2) = (id("b"), id("s1"), id("s2"));
    // link first, unlink after: refused at the link, though the end state would hold
    let (code, e) = post(json!([
        {"op": "link", "reference": "t:Sheet.binder", "from": s2, "to": b},
        {"op": "unlink", "reference": "t:Sheet.binder", "id": s1, "end": "binder"}
    ]))
    .await;
    assert_eq!((code, e["error_id"].as_str()), (409, Some("integrity.violated")), "{e}");
    let viol = &e["params"]["violations"][0];
    assert_eq!(viol["error_id"], json!("cardinality.violated"), "{e}");
    assert_eq!((viol["object"].as_str(), viol["end"].as_str(), viol["count"].as_i64()), (Some(b.as_str()), Some("sheets"), Some(2)), "{e}");
    // the sheet side too: a sheet already in a binder takes no second binder
    let (code, v) = post(json!([{"op": "create", "ref": "b2", "room": root, "types": {"t:Binder": {"label": "two"}}}])).await;
    assert_eq!(code, 200, "{v}");
    let b2 = v["created"]["b2"].as_str().unwrap().to_string();
    let (code, e) = post(json!([{"op": "link", "reference": "t:Sheet.binder", "from": s1, "to": b2}])).await;
    assert_eq!((code, e["params"]["violations"][0]["end"].as_str()), (409, Some("binder")), "{e}");
    // unlink first, then link: the replacement goes through
    let (code, v) = post(json!([
        {"op": "unlink", "reference": "t:Sheet.binder", "id": s1, "end": "binder"},
        {"op": "link", "reference": "t:Sheet.binder", "from": s2, "to": b}
    ]))
    .await;
    assert_eq!(code, 200, "{v}");
}

/// `link` with `replace: true` at a full end of the target side: the link there ends (as an
/// `unlink` would end it) and the new one is made, in one step; where no end is full it is a
/// plain link.
#[tokio::test]
async fn a_replacing_link_ends_the_link_at_a_full_end() {
    let env = env().await;
    let root = env.rooms["root"];
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let tok = env.init.token.clone();
    let post = |ops: Value| {
        let (http, base, tok) = (http.clone(), base.clone(), tok.clone());
        async move {
            let r = http.post(format!("{base}/v1/orders")).bearer_auth(&tok).json(&json!({"ops": ops})).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let ends = |x: String, end: &'static str| {
        let (http, base, tok) = (http.clone(), base.clone(), tok.clone());
        async move {
            let v: Value =
                http.get(format!("{base}/v1/objects/{x}/ends/{end}")).bearer_auth(&tok).send().await.unwrap().json().await.unwrap();
            v.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        }
    };
    let (code, v) = post(json!([
        {"op": "create", "ref": "b", "room": root, "types": {"t:Binder": {"label": "one"}}},
        {"op": "create", "ref": "b2", "room": root, "types": {"t:Binder": {"label": "two"}}},
        {"op": "create", "ref": "s1", "room": root, "types": {"t:Sheet": {"n": 1}}},
        {"op": "create", "ref": "s2", "room": root, "types": {"t:Sheet": {"n": 2}}},
        {"op": "link", "reference": "t:Sheet.binder", "from": "s1", "to": "b"}
    ]))
    .await;
    assert_eq!(code, 200, "{v}");
    let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
    let (b, b2, s1, s2) = (id("b"), id("b2"), id("s1"), id("s2"));
    // the binder takes one sheet: the plain link is refused at once
    let (code, e) = post(json!([{"op": "link", "reference": "t:Sheet.binder", "from": s2, "to": b}])).await;
    assert_eq!((code, e["params"]["violations"][0]["error_id"].as_str()), (409, Some("cardinality.violated")), "{e}");
    // with `replace` the sheet in it lets go and the new one goes in
    let (code, v) = post(json!([{"op": "link", "reference": "t:Sheet.binder", "from": s2, "to": b, "replace": true}])).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["_written"]["unlinked"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(v["_written"]["linked"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(ends(b.clone(), "sheets").await, vec![s2.clone()]);
    assert!(ends(s1.clone(), "binder").await.is_empty());
    // no end full: a plain link
    let (code, v) = post(json!([{"op": "link", "reference": "t:Sheet.binder", "from": s1, "to": b2, "replace": true}])).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["_written"]["unlinked"].as_array().map(Vec::len).unwrap_or(0), 0, "{v}");
    assert_eq!(ends(b2.clone(), "sheets").await, vec![s1.clone()]);
    // both ends full: s2 leaves b and s1 leaves b2, over the route as well
    let r = http
        .post(format!("{base}/v1/references"))
        .bearer_auth(&tok)
        .json(&json!({"reference": "t:Sheet.binder", "from": s2, "to": b2, "replace": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
    assert_eq!(ends(b2.clone(), "sheets").await, vec![s2.clone()]);
    assert!(ends(b.clone(), "sheets").await.is_empty());
    assert!(ends(s1.clone(), "binder").await.is_empty());
}

/// A part that lies only through its whole (no room of its own) moves to another whole with one
/// `link` `replace: true`: the plain link is refused at the full end, and ending the old link
/// first leaves the part in no room. A caller who may make the new link but not end the old one
/// is refused.
#[tokio::test]
async fn a_replacing_link_moves_a_part_that_lies_only_through_its_whole() {
    let env = env().await;
    let root = env.rooms["root"];
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let order = |tok: String, ops: Value| {
        let (http, base) = (http.clone(), base.clone());
        async move {
            let r = http.post(format!("{base}/v1/orders")).bearer_auth(&tok).json(&json!({"ops": ops})).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let tok = env.init.token.clone();
    let view = |x: String| {
        let (http, base, tok) = (http.clone(), base.clone(), tok.clone());
        async move { http.get(format!("{base}/v1/objects/{x}")).bearer_auth(&tok).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let (code, v) = order(
        tok.clone(),
        json!([
            {"op": "create", "ref": "ra", "room": root, "types": {"base:Room": {"name": "replace-a"}}},
            {"op": "create", "ref": "rb", "room": root, "types": {"base:Room": {"name": "replace-b"}}},
            {"op": "create", "ref": "s1", "room": "ra", "types": {"t:Scan": {"label": "first"}}},
            {"op": "create", "ref": "s2", "room": "rb", "types": {"t:Scan": {"label": "second"}}},
            {"op": "create", "ref": "p", "room": root, "types": {"t:Page": {"n": 1}}},
            {"op": "link", "reference": "t:Page.scan", "from": "p", "to": "s1"},
            {"op": "remove", "id": "p", "room": root}
        ]),
    )
    .await;
    assert_eq!(code, 200, "{v}");
    let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
    let (ra, rb, s1, s2, p) = (id("ra"), id("rb"), id("s1"), id("s2"), id("p"));
    assert_eq!(view(p.clone()).await["placements"], json!([{"room": ra, "origin": "whole"}]));
    // the page has one scan: a second is refused at once
    let (code, e) = order(tok.clone(), json!([{"op": "link", "reference": "t:Page.scan", "from": p, "to": s2}])).await;
    assert_eq!((code, e["params"]["violations"][0]["error_id"].as_str()), (409, Some("cardinality.violated")), "{e}");
    // ending the link first leaves the page in no room
    let (code, e) = order(
        tok.clone(),
        json!([
            {"op": "unlink", "reference": "t:Page.scan", "id": p, "end": "scan"},
            {"op": "link", "reference": "t:Page.scan", "from": p, "to": s2}
        ]),
    )
    .await;
    assert_eq!((code, e["error_id"].as_str()), (409, Some("object.last_room")), "{e}");
    // with `replace` the page moves to the other scan and lies where it lies, not in the old room
    let (code, v) = order(tok.clone(), json!([{"op": "link", "reference": "t:Page.scan", "from": p, "to": s2, "replace": true}])).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["_written"]["unlinked"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(view(p.clone()).await["placements"], json!([{"room": rb, "origin": "whole"}]));
    let pages: Value = http.get(format!("{base}/v1/objects/{s1}/ends/pages")).bearer_auth(&tok).send().await.unwrap().json().await.unwrap();
    assert_eq!(pages, json!([]), "{pages}");
    // a maker of pages and scans in rb only: may link the page to a scan in rb, but may not end
    // its link to the scan in ra (the scan's end is a datum: write on it)
    let (code, v) = order(tok.clone(), json!([{"op": "create", "ref": "s3", "room": rb, "types": {"t:Scan": {"label": "third"}}}])).await;
    assert_eq!(code, 200, "{v}");
    let s3 = v["created"]["s3"].as_str().unwrap().to_string();
    // back to the first scan, and a room of its own in rb, where the maker writes the page
    let (code, v) = order(
        tok.clone(),
        json!([
            {"op": "link", "reference": "t:Page.scan", "from": p, "to": s1, "replace": true},
            {"op": "place", "id": p, "room": rb}
        ]),
    )
    .await;
    assert_eq!(code, 200, "{v}");
    let s1_link = v["links"][0].as_str().unwrap().to_string();
    let (u, _) = env.person(&format!("replacer{}", Uuid::new_v4().simple()), &[]).await;
    env.admin.assign_in("t:page-maker", u, rb.parse().unwrap()).await.unwrap();
    let utok = env.admin.create_token(u).await.unwrap();
    // the old scan is one it cannot read: the refusal is generic and names nothing of it
    let (code, e) = order(utok.clone(), json!([{"op": "link", "reference": "t:Page.scan", "from": p, "to": s3, "replace": true}])).await;
    assert_eq!((code, e["error_id"].as_str()), (409, Some("link.replace_refused")), "{e}");
    assert!(!e.to_string().contains(&s1) && !e.to_string().contains(&ra), "the old scan is not named: {e}");
    let pl = view(p.clone()).await["placements"].clone();
    assert!(pl.as_array().unwrap().contains(&json!({"room": ra, "origin": "whole"})), "{pl}");
    // nor may it end that link at the page's end, and that refusal names nothing of it either
    let (code, e) = order(utok.clone(), json!([{"op": "unlink", "reference": "t:Page.scan", "id": p, "end": "scan"}])).await;
    assert_eq!((code, e["error_id"].as_str()), (409, Some("unlink.refused")), "{e}");
    assert!(!e.to_string().contains(&s1), "the old scan is not named: {e}");
    // naming the unreadable scan as the target: answered as a target not linked, whether the link
    // exists (s1) or not (the room ra, unreadable as well), and as for a readable scan not linked
    let unlink_target =
        |t: String| order(utok.clone(), json!([{"op": "unlink", "reference": "t:Page.scan", "id": p, "end": "scan", "target": t}]));
    let linked = unlink_target(s1.clone()).await;
    let unlinked = unlink_target(ra.clone()).await;
    let readable = unlink_target(s3.clone()).await;
    assert_eq!((linked.0, linked.1["error_id"].as_str()), (404, Some("reference.not_found")), "{linked:?}");
    assert_eq!((linked.0, &linked.1["error_id"], &linked.1["params"]), (unlinked.0, &unlinked.1["error_id"], &unlinked.1["params"]));
    assert_eq!((linked.0, &linked.1["error_id"], &linked.1["params"]), (readable.0, &readable.1["error_id"], &readable.1["params"]));
    assert!(!linked.1.to_string().contains(&s1), "the scan is not named: {linked:?}");
    // by link id: a refusal at the unreadable scan answers as an unknown link id
    let (code, e) = order(utok.clone(), json!([{"op": "unlink", "reference": "t:Page.scan", "id": s1_link}])).await;
    let unknown = Uuid::new_v4().to_string();
    let (code2, e2) = order(utok.clone(), json!([{"op": "unlink", "reference": "t:Page.scan", "id": unknown}])).await;
    assert_eq!((code, e["error_id"].as_str()), (404, Some("reference.not_found")), "{e}");
    assert_eq!((code, &e["error_id"]), (code2, &e2["error_id"]), "{e} {e2}");
    assert_eq!(e["params"]["id"].as_str(), Some(s1_link.as_str()), "{e}");
    assert!(!e.to_string().contains(&s1), "the scan is not named: {e}");
    let pages: Value = http.get(format!("{base}/v1/objects/{s1}/ends/pages")).bearer_auth(&tok).send().await.unwrap().json().await.unwrap();
    assert_eq!(pages.as_array().map(Vec::len), Some(1), "the link stays: {pages}");
    // the new link alone it may make (no end full once the old link is gone)
    let (code, v) = order(tok.clone(), json!([{"op": "unlink", "reference": "t:Page.scan", "id": p, "end": "scan"}])).await;
    assert_eq!(code, 200, "{v}");
    let (code, v) = order(utok.clone(), json!([{"op": "link", "reference": "t:Page.scan", "from": p, "to": s3, "replace": true}])).await;
    assert_eq!(code, 200, "{v}");
}

/// `sameWholeAs` alone creates where a create without `room` does; a violation the whole takes
/// at the end of the order is reported without naming it.
#[tokio::test]
async fn create_like_a_model_object_keeps_the_whole_unnamed() {
    let env = env().await;
    let root = env.rooms["root"];
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let tok = env.init.token.clone();
    let post = |ops: Value| {
        let (http, base, tok) = (http.clone(), base.clone(), tok.clone());
        async move {
            let r = http.post(format!("{base}/v1/orders")).bearer_auth(&tok).json(&json!({"ops": ops})).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let (code, v) = post(json!([
        {"op": "create", "ref": "r", "room": root, "types": {"base:Room": {"name": "binders"}}},
        {"op": "create", "ref": "b", "room": "r", "types": {"t:Binder": {"label": "one"}}},
        {"op": "create", "ref": "s", "room": "r", "types": {"t:Sheet": {"n": 1}}},
        {"op": "link", "reference": "t:Sheet.binder", "from": "s", "to": "b"},
        {"op": "create", "ref": "w", "room": "r", "types": {"t:Scan": {"label": "whole"}}},
        {"op": "create", "ref": "m", "room": "r", "types": {"t:Page": {"n": 1}}},
        {"op": "link", "reference": "t:Page.scan", "from": "m", "to": "w"}
    ]))
    .await;
    assert_eq!(code, 200, "{v}");
    let id = |k: &str| v["created"][k].as_str().unwrap().to_string();
    let (r, b, s, m) = (id("r"), id("b"), id("s"), id("m"));
    // the binder holds one sheet: a second one through sameWholeAs breaks its end
    let (code, e) = post(json!([{"op": "create", "ref": "n", "sameRoomsAs": s, "sameWholeAs": s, "types": {"t:Sheet": {"n": 2}}}])).await;
    assert_eq!((code, e["error_id"].as_str()), (409, Some("integrity.violated")), "{e}");
    let text = e.to_string();
    assert!(!text.contains(&b) && !text.contains(&r), "neither the whole nor the room is named: {e}");
    assert_eq!(e["params"]["unnamed"], json!("1"), "{e}");
    // sameWholeAs alone: created where a create without `room` is (the root room), in the
    // whole's rooms through it
    let (code, c) = post(json!([{"op": "create", "ref": "n", "sameWholeAs": m, "types": {"t:Page": {"n": 2}}}])).await;
    assert_eq!(code, 200, "{c}");
    let n = c["created"]["n"].as_str().unwrap();
    let view: Value = http.get(format!("{base}/v1/objects/{n}")).bearer_auth(&tok).send().await.unwrap().json().await.unwrap();
    let pl = view["placements"].as_array().unwrap();
    assert!(
        pl.contains(&json!({"room": root.to_string(), "origin": "own"})) && pl.contains(&json!({"room": r, "origin": "whole"})),
        "{view}"
    );
}

/// `room_grant` agrees with a recomputation from the assignment objects.
async fn grants_consistent(env: &Env, step: &str) {
    let m = env.store.room_grant_mismatches(env.init.tenant).await.unwrap();
    assert!(m.is_empty(), "room_grant after {step}: {m:?}");
}

/// Assignments are objects: `POST /v1/assignments` and an order creating a `base:Assignment` give
/// the same; the derived rights stay in step on every way an assignment starts or ends (deleting
/// it, its room, its group, its account; purging).
#[tokio::test]
async fn assignments_are_objects_and_room_grant_follows_every_write_path() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let (lea, _) = env.person("lea-asg", &[]).await;
    // the shorthand and the order
    let a1 = env.admin.assign_in("t:read-persons", lea, tsub).await.unwrap();
    let mut o = Order::new();
    o.create("a", Some(tsub), json!({"base:Assignment": {"profile": "t:read-leave"}}));
    o.link("base:Assignment.holder", "a", lea);
    let a2 = env.admin.order(&o).await.unwrap().created["a"];
    let listed = env.admin.assignments(Some(lea)).await.unwrap();
    for (id, profile) in [(a1, "t:read-persons"), (a2, "t:read-leave")] {
        let e = listed.iter().find(|x| x["id"] == json!(id)).unwrap_or_else(|| panic!("{listed:?}"));
        assert_eq!(
            (e["profile"].as_str(), e["room"].clone(), e["profileRooms"].clone()),
            (Some(profile), json!(tsub), json!(false)),
            "{e}"
        );
    }
    // the assignment is an object in its room
    let v = env.admin.get_q_value(&format!("/objects/{a1}"), &[]).await.unwrap();
    assert!(v.to_string().contains("base:Assignment"), "{v}");
    grants_consistent(&env, "assign").await;
    env.admin.unassign(a1).await.unwrap();
    grants_consistent(&env, "unassign").await;
    // a room ends with its assignments
    let room =
        env.admin.order(Order::new().create("r", Some(tsub), json!({"base:Room": {"name": "asg-room"}}))).await.unwrap().created["r"];
    let a3 = env.admin.assign_in("t:read-persons", lea, room).await.unwrap();
    grants_consistent(&env, "assign in a room").await;
    env.admin.order(Order::new().delete(room)).await.unwrap();
    assert!(!env.admin.assignments(Some(lea)).await.unwrap().iter().any(|x| x["id"] == json!(a3)), "ended with its room");
    grants_consistent(&env, "room deleted").await;
    // a group ends with its memberships and assignments
    let g = env.group("asg-group", None).await;
    env.add_member(g, lea).await;
    env.admin.assign("t:read-notes", g).await.unwrap();
    env.admin.order(Order::new().delete(g)).await.unwrap();
    assert!(env.admin.assignments(Some(g)).await.unwrap().is_empty());
    grants_consistent(&env, "group deleted").await;
    // an account ends with its assignments; purging leaves nothing behind
    env.admin.order(Order::new().delete(lea)).await.unwrap();
    assert!(env.admin.assignments(Some(lea)).await.unwrap().is_empty());
    grants_consistent(&env, "account deleted").await;
    let name = env.store.tenant_name(env.init.tenant).await.unwrap();
    env.store.purge_object(&name, lea, Some(&name), "test").await.unwrap();
    grants_consistent(&env, "purge").await;
    // a rebuild gives the same
    env.store.rebuild_room_grant(env.init.tenant).await.unwrap();
    grants_consistent(&env, "rebuild").await;
}

/// The limit for granting: only rights one holds oneself, reserved profiles only by an
/// administrator or the module's carrier in the module's rooms, nothing changes an assignment,
/// and write or delete never stand in for `grant`.
#[tokio::test]
async fn granting_is_limited_to_own_rights_and_reserved_profiles() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let root = env.init.root_room;
    let (target, _) = env.person("tom-target", &[]).await;
    let (gid, granter) = env.person("gina-granter", &[]).await;
    env.admin.assign("t:tsub-granter", gid).await.unwrap();
    let code = |e: i3cm_client::ClientError| e.error_id().unwrap_or_default().to_string();
    // a right the granter lacks at the room: beyond its own
    assert_eq!(code(granter.assign_in("t:read-persons", target, tsub).await.unwrap_err()), "grant.beyond_own");
    // a profile with place: reserved, even where the granter holds every right of it
    assert_eq!(code(granter.assign_in("t:leave-mover", target, tsub).await.unwrap_err()), "grant.reserved");
    // installing for the whole tenant: only an administrator assigns it, and only at the root
    assert_eq!(code(granter.assign_in("base:installer", gid, tsub).await.unwrap_err()), "grant.reserved");
    assert_eq!(code(granter.assign_in("base:installer", target, tsub).await.unwrap_err()), "grant.reserved");
    assert_eq!(code(env.admin.assign_in("base:installer", target, tsub).await.unwrap_err()), "grant.reserved");
    // a profile without a fixed room, with rights the granter has there: allowed
    let ok = granter.assign_in("t:roomless-reader", target, tsub).await.unwrap();
    granter.unassign(ok).await.unwrap();
    // outside the room it holds grant in: not allowed
    assert_eq!(code(granter.assign_in("t:roomless-reader", target, root).await.unwrap_err()), "rights.denied");
    // the module's carrier: the reserved profile in the module's room, never beyond its own
    let carrier = env.store.module_carrier(env.init.tenant, "t", "t:granter").await.unwrap();
    let tok = env.store.test_token_unguarded(env.init.tenant, carrier, Some(1)).await.unwrap().token;
    let as_carrier = env.admin.with_token(&tok);
    let mut o = Order::new();
    o.create("a", Some(tsub), json!({"base:Assignment": {"profile": "t:leave-mover"}}));
    o.link("base:Assignment.holder", "a", target);
    let moved = as_carrier.order(&o).await.unwrap().created["a"];
    assert_eq!(code(as_carrier.assign_in("t:read-persons", target, tsub).await.unwrap_err()), "grant.beyond_own", "also for a carrier");
    // profileRooms and the guardian profile only in the root
    let mut o = Order::new();
    o.create("a", Some(tsub), json!({"base:Assignment": {"profile": "t:read-leave", "profileRooms": true}}));
    o.link("base:Assignment.holder", "a", target);
    assert_eq!(code(env.admin.order(&o).await.unwrap_err()), "grant.reserved");
    assert_eq!(code(env.admin.assign_in("base:admin", target, tsub).await.unwrap_err()), "grant.reserved");
    // nothing of an assignment changes
    assert_eq!(
        code(env.admin.order(Order::new().update(moved, json!({"base:Assignment": {"profile": "t:read-leave"}}))).await.unwrap_err()),
        "assignment.fixed"
    );
    assert_eq!(
        code(env.admin.order(Order::new().update(moved, json!({"base:Assignment": {"profileRooms": true}}))).await.unwrap_err()),
        "assignment.fixed"
    );
    let (other, _) = env.person("otto-other", &[]).await;
    assert_eq!(code(env.admin.order(Order::new().link("base:Assignment.holder", moved, other)).await.unwrap_err()), "assignment.fixed");
    let mut o = Order::new();
    o.ops.push(json!({"op": "unlink", "id": moved.to_string(), "end": "holder"}));
    assert_eq!(code(env.admin.order(&o).await.unwrap_err()), "assignment.fixed");
    // write and delete on everything, but no grant: no assignment, membership or group changes
    let (wid, writer) = env.person("walt-writer", &[]).await;
    env.admin.assign("t:all-but-grant", wid).await.unwrap();
    let g = env.group("no-grant-group", None).await;
    env.add_member(g, target).await;
    let membership = env
        .store
        .client()
        .await
        .unwrap()
        .query_one(
            "SELECT m.a_id FROM r_base_groupmembership_member m WHERE m.tenant_id=$1 AND m.b_id=$2 AND m.valid_to IS NULL",
            &[&env.init.tenant, &target],
        )
        .await
        .unwrap()
        .get::<_, Uuid>(0);
    for id in [moved, membership, g] {
        assert_eq!(code(writer.order(Order::new().delete(id)).await.unwrap_err()), "rights.denied", "{id}");
    }
    assert_eq!(code(writer.order(Order::new().update(g, json!({"base:Group": {"name": "renamed"}}))).await.unwrap_err()), "rights.denied");
    assert_eq!(
        code(writer.order(Order::new().create("g", None, json!({"base:Group": {"name": "new"}}))).await.unwrap_err()),
        "rights.denied"
    );
    // deleting a room ends its assignments with the same limits: a block there stops the granter
    let room =
        granter.order(Order::new().create("r", Some(tsub), json!({"base:Room": {"name": "blocked-room"}}))).await.unwrap().created["r"];
    env.admin.assign_in("t:block-person", target, room).await.unwrap();
    assert_eq!(code(granter.order(Order::new().delete(room)).await.unwrap_err()), "grant.reserved");
    granter.order(Order::new().delete(moved)).await.unwrap_err();
    env.admin.order(Order::new().delete(room)).await.unwrap();
    grants_consistent(&env, "limits").await;
}

/// An order as code of module `t` running as its carrier `t:granter`.
async fn as_t_carrier(env: &Env, o: &Order) -> Result<i3cm_store::order::OrderResult, String> {
    let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": o.ops})).unwrap();
    env.store.execute_as_carrier(env.init.tenant, "t", "t:granter", &order).await.map_err(|e| e.error_id)
}

/// A module's carrier moves an assignment of its module's own profile beyond its own rights: in
/// the module's rooms, for the same holder, when the same order ends one of the same profile (one
/// for one, either way round); the new one names the old room in `movedFrom`. Without that, in a
/// room outside the module's, for another module's profile, another holder, a second new one,
/// for a person and for a carrier's token: `grant.beyond_own` as before.
#[tokio::test]
async fn a_carrier_moves_assignments_of_its_modules_profiles() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let root = env.init.root_room;
    let (anna, _) = env.person("anna-moved", &[]).await;
    let (bert, _) = env.person("bert-moved", &[]).await;
    let mut rooms = vec![];
    for (name, parent) in [("move-old", tsub), ("move-new", tsub), ("move-third", tsub), ("move-out", root)] {
        let mut o = Order::new();
        o.create("r", Some(parent), json!({"base:Room": {"name": name}}));
        rooms.push(env.admin.order(&o).await.unwrap().created["r"]);
    }
    let (r1, r2, r3, out) = (rooms[0], rooms[1], rooms[2], rooms[3]);
    let live = |list: &[Value], id: Uuid| list.iter().find(|x| x["id"] == json!(id)).cloned();
    let create = |o: &mut Order, local: &str, room: Uuid, profile: &str, holder: Uuid| {
        o.create(local, Some(room), json!({"base:Assignment": {"profile": profile}}));
        o.link("base:Assignment.holder", local, holder);
    };
    // the carrier lacks the profile's rights: on its own it does not assign it
    let old = env.admin.assign_in("t:read-persons", anna, r1).await.unwrap();
    let mut o = Order::new();
    create(&mut o, "a", r2, "t:read-persons", anna);
    assert_eq!(as_t_carrier(&env, &o).await.unwrap_err(), "grant.beyond_own", "nothing ends");
    // end the old one and create the new one: moved
    let mut o = Order::new();
    o.delete(old);
    create(&mut o, "a", r2, "t:read-persons", anna);
    let moved = as_t_carrier(&env, &o).await.unwrap().created["a"];
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    assert!(live(&list, old).is_none(), "the old one ended: {list:?}");
    let e = live(&list, moved).unwrap_or_else(|| panic!("{list:?}"));
    assert_eq!((e["room"].clone(), e["movedFrom"].clone()), (json!(r2), json!(r1.to_string())), "{e}");
    assert_eq!(e["origin"], "module:t");
    let v = env.admin.get_q_value(&format!("/objects/{moved}"), &[]).await.unwrap();
    assert!(v.to_string().contains(&format!("\"movedFrom\":\"{r1}\"")), "{v}");
    grants_consistent(&env, "moved").await;
    // the other way round: create first, end afterwards
    let mut o = Order::new();
    create(&mut o, "a", r3, "t:read-persons", anna);
    o.delete(moved);
    let again = as_t_carrier(&env, &o).await.unwrap().created["a"];
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    assert!(live(&list, moved).is_none(), "{list:?}");
    assert_eq!(live(&list, again).map(|e| e["movedFrom"].clone()), Some(json!(r2.to_string())));
    // one ended allows one new one
    let mut o = Order::new();
    o.delete(again);
    create(&mut o, "a", r1, "t:read-persons", anna);
    create(&mut o, "b", r2, "t:read-persons", anna);
    assert_eq!(as_t_carrier(&env, &o).await.unwrap_err(), "grant.beyond_own", "two for one");
    // for another holder
    let mut o = Order::new();
    o.delete(again);
    create(&mut o, "a", r1, "t:read-persons", bert);
    assert_eq!(as_t_carrier(&env, &o).await.unwrap_err(), "grant.beyond_own", "another holder");
    // outside the module's rooms, even where the carrier may grant
    let carrier = env.store.module_carrier(env.init.tenant, "t", "t:granter").await.unwrap();
    env.admin.assign_in("t:carrier-granter", carrier, out).await.unwrap();
    let mut o = Order::new();
    o.delete(again);
    create(&mut o, "a", out, "t:read-persons", anna);
    assert_eq!(as_t_carrier(&env, &o).await.unwrap_err(), "grant.beyond_own", "outside the module's rooms");
    // nothing of it stayed
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    assert!(live(&list, again).is_some(), "{list:?}");
    assert_eq!(list.iter().filter(|x| x["profile"] == "t:read-persons").count(), 1, "{list:?}");
    assert!(env.admin.assignments(Some(bert)).await.unwrap().is_empty());
    // a profile of another module
    let other = env.admin.assign_in("base:reader", anna, r1).await.unwrap();
    let mut o = Order::new();
    o.delete(other);
    create(&mut o, "a", r2, "base:reader", anna);
    assert_eq!(as_t_carrier(&env, &o).await.unwrap_err(), "grant.beyond_own", "another module's profile");
    // the carrier's account with a token, outside the module's code
    let tok = env.store.test_token_unguarded(env.init.tenant, carrier, Some(1)).await.unwrap().token;
    let mut o = Order::new();
    o.delete(again);
    create(&mut o, "a", r1, "t:read-persons", anna);
    let code = |e: i3cm_client::ClientError| e.error_id().unwrap_or_default().to_string();
    assert_eq!(code(env.admin.with_token(&tok).order(&o).await.unwrap_err()), "grant.beyond_own", "a carrier's token");
    // a person who may grant there
    let (gid, gina) = env.person("gina-mover", &[]).await;
    env.admin.assign("t:tsub-granter", gid).await.unwrap();
    assert_eq!(code(gina.order(&o).await.unwrap_err()), "grant.beyond_own", "a person");
    // only the kernel sets `movedFrom`
    let mut o = Order::new();
    o.create("a", Some(r1), json!({"base:Assignment": {"profile": "t:read-persons", "movedFrom": r2.to_string()}}));
    o.link("base:Assignment.holder", "a", bert);
    assert_eq!(code(env.admin.order(&o).await.unwrap_err()), "base.managed");
    grants_consistent(&env, "refused moves").await;
}

/// An assignment the administrator creates: `assignment` the values of `base:Assignment`.
async fn admin_assigns(env: &Env, room: Uuid, assignment: Value, holder: Uuid) -> Uuid {
    let mut o = Order::new();
    o.create("a", Some(room), json!({"base:Assignment": assignment}));
    o.link("base:Assignment.holder", "a", holder);
    env.admin.order(&o).await.unwrap().created["a"]
}

/// Why a move of `t`'s carrier was refused: the error and its `reason` ("" without one).
async fn t_carrier_refused(env: &Env, o: &Order) -> (String, String) {
    let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": o.ops})).unwrap();
    let e = env.store.execute_as_carrier(env.init.tenant, "t", "t:granter", &order).await.map(|_| ()).unwrap_err();
    (e.error_id, e.params.get("reason").and_then(Value::as_str).unwrap_or_default().to_string())
}

/// The limits of a carrier's move: a new assignment that the order ends again (its rights were
/// there for part of the order), that changed its holder, whose old one lay outside the module's
/// rooms (where an assignment with `profileRooms` always lies: at the root) or had a narrower
/// mask, or whose holder is a group the order added a
/// member to (directly or through a group below it) is refused; a group keeps its assignment
/// when nothing joins it, and the pairing finds the partners the masks allow.
#[tokio::test]
async fn carrier_moves_are_held_to_their_limits() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let root = env.init.root_room;
    let (anna, _) = env.person("anna-limits", &[]).await;
    let (bert, _) = env.person("bert-limits", &[]).await;
    let mut rooms = vec![];
    for (name, parent) in [("lim-1", tsub), ("lim-2", tsub), ("lim-3", tsub), ("lim-out", root)] {
        let mut o = Order::new();
        o.create("r", Some(parent), json!({"base:Room": {"name": name}}));
        rooms.push(env.admin.order(&o).await.unwrap().created["r"]);
    }
    let (r1, r2, r3, out) = (rooms[0], rooms[1], rooms[2], rooms[3]);
    let carrier = env.store.module_carrier(env.init.tenant, "t", "t:granter").await.unwrap();
    // the carrier may grant everywhere and add members in the module's rooms, but holds no
    // right of `t:read-persons`
    admin_assigns(&env, root, json!({"profile": "t:carrier-granter"}), carrier).await;
    env.admin.assign("t:member-granter", carrier).await.unwrap();
    let create = |o: &mut Order, local: &str, room: Uuid, assignment: Value, holder: Uuid| {
        o.create(local, Some(room), json!({"base:Assignment": assignment}));
        o.link("base:Assignment.holder", local, holder);
    };
    let plain = json!({"profile": "t:read-persons"});
    let read = json!({"profile": "t:read-persons", "mask": "read"});
    let refused = |reason: &str| ("grant.beyond_own".to_string(), reason.to_string());
    // created for the carrier itself, used in the order and ended again: no gap stays open
    let mut o = Order::new();
    create(&mut o, "a", r2, plain.clone(), carrier);
    o.delete("a");
    assert_eq!(t_carrier_refused(&env, &o).await, refused("ended"), "created and ended again");
    // also with an ended partner
    let old = admin_assigns(&env, r1, plain.clone(), anna).await;
    let mut o = Order::new();
    o.delete(old);
    create(&mut o, "a", r2, plain.clone(), anna);
    o.delete("a");
    assert_eq!(t_carrier_refused(&env, &o).await, refused("ended"), "moved and ended again");
    // a new one that held another holder first
    let mut o = Order::new();
    o.delete(old);
    create(&mut o, "a", r2, plain.clone(), carrier);
    o.link_replace("base:Assignment.holder", "a", anna);
    assert_eq!(t_carrier_refused(&env, &o).await, refused("holder"), "the holder changed");
    // the old one outside the module's rooms (the carrier reads it there)
    env.admin.assign_in("base:reader", carrier, out).await.unwrap();
    let outside = admin_assigns(&env, out, plain.clone(), anna).await;
    let mut o = Order::new();
    o.delete(outside);
    create(&mut o, "a", r2, plain.clone(), anna);
    assert_eq!(t_carrier_refused(&env, &o).await, refused("partner"), "the old room outside the module's rooms");
    // a mask made wider
    let masked = admin_assigns(&env, r3, read.clone(), anna).await;
    let mut o = Order::new();
    o.delete(masked);
    create(&mut o, "a", r2, plain.clone(), anna);
    assert_eq!(t_carrier_refused(&env, &o).await, refused("partner"), "the mask widened");
    // two for two: the one without a mask takes the old one without, whatever the order of ids
    let mut o = Order::new();
    o.delete(old).delete(masked);
    create(&mut o, "a", r2, read.clone(), anna);
    create(&mut o, "b", r2, plain.clone(), anna);
    let both = as_t_carrier(&env, &o).await.unwrap().created;
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    let entry = |id: Uuid| list.iter().find(|x| x["id"] == json!(id)).cloned().unwrap_or_else(|| panic!("{list:?}"));
    assert_eq!(entry(both["b"])["movedFrom"], json!(r1.to_string()), "{list:?}");
    assert_eq!(entry(both["a"])["movedFrom"], json!(r3.to_string()), "{list:?}");
    assert_eq!(entry(both["a"])["mask"], "read");
    grants_consistent(&env, "two for two").await;
    // a group keeps its assignment when nobody joins it
    let mut o = Order::new();
    o.create("g", Some(r1), json!({"base:Group": {"name": "movers"}}));
    o.create("s", Some(r1), json!({"base:Group": {"name": "movers-below"}}));
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", "g").link("base:GroupMembership.member", "m", "s");
    let made = env.admin.order(&o).await.unwrap().created;
    let (group, below) = (made["g"], made["s"]);
    let held = admin_assigns(&env, r1, plain.clone(), group).await;
    let mut o = Order::new();
    o.delete(held);
    create(&mut o, "a", r2, plain.clone(), group);
    let held = as_t_carrier(&env, &o).await.unwrap().created["a"];
    // a member added to the group, or to a group below it, in the same order: here the carrier
    // itself
    for to in [group, below] {
        let mut o = Order::new();
        o.delete(held);
        o.create("m", Some(r1), json!({"base:GroupMembership": {}}));
        o.link("base:GroupMembership.group", "m", to).link("base:GroupMembership.member", "m", carrier);
        create(&mut o, "a", r1, plain.clone(), group);
        assert_eq!(t_carrier_refused(&env, &o).await, refused("groupMembers"), "a member joins {to}");
    }
    assert!(env.admin.assignments(Some(bert)).await.unwrap().is_empty());
    assert!(!env.admin.assignments(Some(carrier)).await.unwrap().iter().any(|x| x["profile"] == "t:read-persons"));
    assert!(env.admin.assignments(Some(group)).await.unwrap().iter().any(|x| x["id"] == json!(held)));
    grants_consistent(&env, "limits of moves").await;
}

/// An order of `t`'s carrier on `store`: its result, or the error and its `reason` ("" without
/// one).
async fn t_carrier_on(store: &Store, tenant: Uuid, o: &Order) -> Result<i3cm_store::order::OrderResult, (String, String)> {
    let order: i3cm_store::order::Order = serde_json::from_value(json!({"ops": o.ops})).unwrap();
    store
        .execute_as_carrier(tenant, "t", "t:granter", &order)
        .await
        .map_err(|e| (e.error_id, e.params.get("reason").and_then(Value::as_str).unwrap_or_default().to_string()))
}

/// The test catalog with a room `tformer` that module `t` declares besides `tsub`, as an earlier
/// version of the module might.
fn former_room_model() -> Model {
    let mut c = test_cat();
    c.modules.iter_mut().find(|m| m.name == "t").unwrap().rooms.push("tformer".into());
    Model::new(c).unwrap()
}

/// The rooms of a carrier's move: the old assignment may lie in a room an earlier version of the
/// module declared (the tenant keeps the room when a later version no longer declares it) or in a
/// room the order deletes; the new one lies in a room the catalog declares, also at the end of
/// the order (a room the order moves out of the tree: `room`). A new one left without a holder:
/// `holder`.
#[tokio::test]
async fn carrier_moves_take_former_and_deleted_rooms() {
    let env = env_with(Store::connect(&db_url(), former_room_model(), 4).await.unwrap().with_files(&data_dir()).unwrap()).await;
    let tenant = env.init.tenant;
    let (root, tsub, former) = (env.init.root_room, env.rooms["tsub"], env.rooms["tformer"]);
    let c = env.store.client().await.unwrap();
    assert_eq!(records_of(&c, tenant, "t_base_registered", "key").await.get("t:tformer"), Some(&former), "the room is t's");
    // the next version of the module no longer declares it
    let current = Store::connect(&db_url(), test_model(), 4).await.unwrap();
    let carrier = current.module_carrier(tenant, "t", "t:granter").await.unwrap();
    admin_assigns(&env, root, json!({"profile": "t:carrier-granter"}), carrier).await;
    let (anna, _) = env.person("anna-former", &[]).await;
    let v = rooms_under(&env, tsub, &["a", "b"]).await;
    let (r1, r2) = (v[0], v[1]);
    let plain = json!({"profile": "t:read-persons"});
    let create = |o: &mut Order, room: Uuid| {
        o.create("a", Some(room), json!({"base:Assignment": {"profile": "t:read-persons"}}));
        o.link("base:Assignment.holder", "a", anna);
    };
    let refused = |reason: &str| ("grant.beyond_own".to_string(), reason.to_string());
    let moved_from = |list: &[Value], id: Uuid| list.iter().find(|x| x["id"] == json!(id)).map(|x| x["movedFrom"].clone());
    // the old one in the former room: moved
    let old = admin_assigns(&env, former, plain.clone(), anna).await;
    let mut o = Order::new();
    o.delete(old);
    create(&mut o, r1);
    let moved = t_carrier_on(&current, tenant, &o).await.unwrap().created["a"];
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    assert_eq!(moved_from(&list, moved), Some(json!(former.to_string())), "{list:?}");
    // the new one there: no room of the module any more
    let mut o = Order::new();
    o.delete(moved);
    create(&mut o, former);
    assert_eq!(t_carrier_on(&current, tenant, &o).await.unwrap_err(), refused(""), "into the former room");
    // the old one ends with its room
    env.admin.assign_in("t:tsub-granter", carrier, root).await.unwrap();
    let doomed = rooms_under(&env, tsub, &["d"]).await[0];
    let old = admin_assigns(&env, doomed, plain.clone(), anna).await;
    let mut o = Order::new();
    o.delete(doomed);
    create(&mut o, r2);
    let again = t_carrier_on(&current, tenant, &o).await.unwrap().created["a"];
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    assert!(!list.iter().any(|x| x["id"] == json!(old)), "{list:?}");
    assert_eq!(moved_from(&list, again), Some(json!(doomed.to_string())), "{list:?}");
    grants_consistent(&env, "former and deleted rooms").await;
    // the new one's room leaves the tree in the same order
    env.admin.assign_in("t:room-handler", carrier, root).await.unwrap();
    let away = rooms_under(&env, tsub, &["w"]).await[0];
    let out = rooms_under(&env, root, &["out"]).await[0];
    let mut o = Order::new();
    create(&mut o, away);
    o.ops.extend(reparent(away, out).ops);
    o.delete(again);
    assert_eq!(t_carrier_on(&current, tenant, &o).await.unwrap_err(), refused("room"), "the room moved out");
    // a new one without a holder
    let mut o = Order::new();
    o.delete(again);
    o.create("a", Some(r1), json!({"base:Assignment": plain.clone()}));
    assert_eq!(t_carrier_on(&current, tenant, &o).await.unwrap_err(), refused("holder"), "no holder");
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    assert_eq!(list.iter().filter(|x| x["profile"] == "t:read-persons").count(), 2, "{list:?}");
    grants_consistent(&env, "refused moves of rooms").await;
}

/// A carrier's move widens no rights of the carrier itself: its own assignment, or one of a group
/// it belongs to (here through a group below), does not move to a broader room (`widening`);
/// below its old room the carrier holds the rights already. Another holder's assignment moves to
/// the module's top room.
#[tokio::test]
async fn carrier_moves_widen_no_rights_of_the_carrier() {
    let env = env().await;
    let (root, tsub) = (env.init.root_room, env.rooms["tsub"]);
    let r1 = rooms_under(&env, tsub, &["a"]).await[0];
    let below = rooms_under(&env, r1, &["b"]).await[0];
    let carrier = env.store.module_carrier(env.init.tenant, "t", "t:granter").await.unwrap();
    admin_assigns(&env, root, json!({"profile": "t:carrier-granter"}), carrier).await;
    let plain = json!({"profile": "t:read-persons"});
    let create = |o: &mut Order, room: Uuid, holder: Uuid| {
        o.create("a", Some(room), json!({"base:Assignment": {"profile": "t:read-persons"}}));
        o.link("base:Assignment.holder", "a", holder);
    };
    let refused = |reason: &str| ("grant.beyond_own".to_string(), reason.to_string());
    // its own assignment: not to the module's top room, but below its old room
    let own = admin_assigns(&env, r1, plain.clone(), carrier).await;
    let mut o = Order::new();
    o.delete(own);
    create(&mut o, tsub, carrier);
    assert_eq!(t_carrier_refused(&env, &o).await, refused("widening"), "its own, to the top room");
    let mut o = Order::new();
    o.delete(own);
    create(&mut o, below, carrier);
    as_t_carrier(&env, &o).await.expect("its own, below the old room");
    // a group it belongs to through a group below
    let top = env.group("wideners", None).await;
    let sub = env.group("wideners-below", Some(top)).await;
    env.add_member(sub, carrier).await;
    let held = admin_assigns(&env, r1, plain.clone(), top).await;
    let mut o = Order::new();
    o.delete(held);
    create(&mut o, tsub, top);
    assert_eq!(t_carrier_refused(&env, &o).await, refused("widening"), "its group's, to the top room");
    // another holder's: to the top room
    let (anna, _) = env.person("anna-wide", &[]).await;
    let hers = admin_assigns(&env, r1, plain.clone(), anna).await;
    let mut o = Order::new();
    o.delete(hers);
    create(&mut o, tsub, anna);
    let moved = as_t_carrier(&env, &o).await.unwrap().created["a"];
    let list = env.admin.assignments(Some(anna)).await.unwrap();
    let e = list.iter().find(|x| x["id"] == json!(moved)).unwrap_or_else(|| panic!("{list:?}"));
    assert_eq!((e["room"].clone(), e["movedFrom"].clone()), (json!(tsub), json!(r1.to_string())), "{e}");
    assert!(env.admin.assignments(Some(top)).await.unwrap().iter().any(|x| x["id"] == json!(held)));
    grants_consistent(&env, "no widening").await;
}

/// A membership gives its member what its group holds: adding one or taking one out is held to
/// the limits of granting for every assignment of the group and of the groups above it, also when
/// a deleted group ends it; group and member of a membership never change.
#[tokio::test]
async fn memberships_are_limited_like_assignments() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let code = |e: i3cm_client::ClientError| e.error_id().unwrap_or_default().to_string();
    let (mia, as_mia) = env.person("mia-member", &[]).await;
    env.admin.assign("t:member-granter", mia).await.unwrap();
    let group = |name: &'static str| {
        let env = &env;
        async move { env.admin.order(Order::new().create("g", Some(tsub), json!({"base:Group": {"name": name}}))).await.unwrap().created["g"] }
    };
    // a membership in the room of its group
    let join = |cl: &Client, g: Uuid, member: Uuid| {
        let mut o = Order::new();
        o.create("m", Some(tsub), json!({"base:GroupMembership": {}}));
        o.link("base:GroupMembership.group", "m", g).link("base:GroupMembership.member", "m", member);
        let cl = cl.clone();
        async move { cl.order(&o).await.map(|r| r.created["m"]) }
    };
    let (plain, strong, upper, lower, blocked, sub) = (
        group("plain").await,
        group("strong").await,
        group("upper").await,
        group("lower").await,
        group("blocked").await,
        group("sub").await,
    );
    env.admin.assign_in("t:delete-leave", strong, tsub).await.unwrap();
    env.admin.assign_in("t:delete-leave", upper, tsub).await.unwrap();
    env.admin.assign_in("t:block-person", blocked, tsub).await.unwrap();
    join(&env.admin, upper, lower).await.unwrap();
    join(&env.admin, upper, sub).await.unwrap();
    // a group that gives nothing: in
    let m = join(&as_mia, plain, mia).await.unwrap();
    // a group whose assignment holds rights mia lacks, directly or through the group above it
    assert_eq!(code(join(&as_mia, strong, mia).await.unwrap_err()), "grant.beyond_own");
    assert_eq!(code(join(&as_mia, lower, mia).await.unwrap_err()), "grant.beyond_own");
    // leaving a group with a block: reserved, like ending the block itself
    let held = join(&env.admin, blocked, mia).await.unwrap();
    assert_eq!(code(as_mia.order(Order::new().delete(held)).await.unwrap_err()), "grant.reserved");
    // deleting a group ends its membership in the group above it: the same limits
    assert_eq!(code(as_mia.order(Order::new().delete(sub)).await.unwrap_err()), "grant.beyond_own");
    // group and member never change, not even for the administrator
    assert_eq!(code(env.admin.order(Order::new().link("base:GroupMembership.group", m, strong)).await.unwrap_err()), "membership.fixed");
    for end in ["group", "member"] {
        let mut o = Order::new();
        o.ops.push(json!({"op": "unlink", "id": m.to_string(), "end": end}));
        assert_eq!(code(env.admin.order(&o).await.unwrap_err()), "membership.fixed", "{end}");
    }
    // the administrator does all of it
    join(&env.admin, strong, mia).await.unwrap();
    env.admin.order(Order::new().delete(held)).await.unwrap();
    env.admin.order(Order::new().delete(sub)).await.unwrap();
    as_mia.order(Order::new().delete(m)).await.unwrap();
    grants_consistent(&env, "memberships").await;
}

/// The limits of granting hold whatever way an object becomes an assignment: a type that brings
/// one along neither creates nor attaches one, a new assignment does not change in its own order,
/// and a second holder link is refused cleanly.
#[tokio::test]
async fn an_assignment_has_one_way_in() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let code = |e: i3cm_client::ClientError| e.error_id().unwrap_or_default().to_string();
    let (target, _) = env.person("tim-target", &[]).await;
    let (other, _) = env.person("olga-other", &[]).await;
    let (gid, granter) = env.person("gus-granter", &[]).await;
    env.admin.assign("t:tsub-granter", gid).await.unwrap();
    // created with an allowed profile, changed in the same order to one beyond the granter's own
    let mut o = Order::new();
    o.create("a", Some(tsub), json!({"base:Assignment": {"profile": "t:roomless-reader"}}));
    o.update("a", json!({"base:Assignment": {"profile": "t:read-persons"}}));
    o.link("base:Assignment.holder", "a", target);
    assert_eq!(code(granter.order(&o).await.unwrap_err()), "assignment.fixed");
    // a type that brings an assignment: not created, not attached
    let e = env.admin.order(Order::new().create("x", Some(tsub), json!({"t:Granting": {"note": "x"}}))).await.unwrap_err();
    assert_eq!(code(e), "assignment.alone");
    let lr = env.admin.order(Order::new().create("l", Some(tsub), json!({"t:LeaveRequest": {"days": 1}}))).await.unwrap().created["l"];
    assert_eq!(code(env.admin.order(Order::new().attach(lr, "t:Granting", json!({"note": "x"}))).await.unwrap_err()), "assignment.fixed");
    let mut o = Order::new();
    o.create("l", Some(tsub), json!({"t:LeaveRequest": {"days": 1}}));
    o.attach("l", "t:Granting", json!({"note": "x"}));
    o.update("l", json!({"base:Assignment": {"profile": "base:admin"}}));
    o.link("base:Assignment.holder", "l", target);
    assert_eq!(code(env.admin.order(&o).await.unwrap_err()), "assignment.fixed");
    // one holder
    let mut o = Order::new();
    o.create("a", Some(tsub), json!({"base:Assignment": {"profile": "t:read-persons"}}));
    o.link("base:Assignment.holder", "a", target).link("base:Assignment.holder", "a", other);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(code(e), "integrity.violated");
    assert!(!env.admin.assignments(Some(target)).await.unwrap().iter().any(|x| x["profile"] == json!("t:read-persons")));
    grants_consistent(&env, "one way in").await;
}

/// An assignment row of an earlier version becomes a base:Assignment object with the same id at
/// the next start, and its rights act through room_grant.
#[tokio::test]
async fn assignments_of_an_earlier_version_become_objects() {
    let env = env().await;
    let tsub = env.rooms["tsub"];
    let (lea, _) = env.person("lea-old", &[]).await;
    let (old_at, old_root) = (Uuid::new_v4(), Uuid::new_v4());
    let c = env.store.client().await.unwrap();
    let txn: i64 = c.query_one("SELECT max(valid_from) FROM object_state WHERE tenant_id=$1", &[&env.init.tenant]).await.unwrap().get(0);
    c.execute(
        "INSERT INTO assignment (tenant_id, id, profile, carrier, room_id, valid_from) VALUES ($1,$2,'t:read-persons',$3,$4,$5), ($1,$6,'t:read-persons',$3,NULL,$5)",
        &[&env.init.tenant, &old_at, &lea, &tsub, &txn, &old_root],
    )
    .await
    .unwrap();
    c.execute("DELETE FROM kern_migration WHERE name='assignment-objects'", &[]).await.unwrap();
    // the next start migrates
    let store = Store::connect(&db_url(), test_model(), 4).await.unwrap();
    let rows = c
        .query(
            "SELECT assignment_id, room_id, profile_rooms FROM room_grant WHERE tenant_id=$1 AND holder=$2 ORDER BY profile_rooms",
            &[&env.init.tenant, &lea],
        )
        .await
        .unwrap();
    let got: Vec<(Uuid, Uuid, bool)> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
    assert_eq!(got, vec![(old_at, tsub, false), (old_root, env.init.root_room, true)]);
    for id in [old_at, old_root] {
        let types: i64 = c
            .query_one(
                "SELECT count(*) FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND type_name='base:Assignment' AND valid_to IS NULL",
                &[&env.init.tenant, &id],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(types, 1);
    }
    assert!(store.room_grant_mismatches(env.init.tenant).await.unwrap().is_empty());
    // and they end like any other assignment
    env.admin.unassign(old_at).await.unwrap();
    grants_consistent(&env, "unassign of a migrated assignment").await;
}

/// Park rooms: only the module's carrier writes there (not the administrator, the guardian role,
/// a carrier of another module or a right at the root), only the declared types, nothing crosses
/// the boundary; assignments there are the module sync's; the administrator reads through
/// `GET /v1/park/…`, recorded once per look and limited per minute.
#[tokio::test]
async fn park_rooms_are_the_modules_own() {
    let env = env().await;
    let code = |e: i3cm_client::ClientError| e.error_id().unwrap_or_default().to_string();
    let tsub = env.rooms["tsub"];
    let c = env.store.client().await.unwrap();
    let key = |k: &'static str| {
        let c = &c;
        let tenant = env.init.tenant;
        async move {
            c.query_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name=$2", &[&tenant, &k]).await.unwrap().get::<_, Uuid>(0)
        }
    };
    let (park, drafts) = (key("t:park").await, key("t:park/drafts").await);
    // a park room lies nowhere: it is not under the root
    let up: i64 =
        c.query_one("SELECT count(*) FROM room_anc WHERE tenant_id=$1 AND room_id=$2", &[&env.init.tenant, &park]).await.unwrap().get(0);
    assert_eq!(up, 1);
    let below: i64 = c
        .query_one("SELECT count(*) FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND anc_id=$3", &[&env.init.tenant, &drafts, &park])
        .await
        .unwrap()
        .get(0);
    assert_eq!(below, 1, "declared park rooms lie below the park room");
    // the module's carrier writes there
    let as_carrier = |name: &'static str, module: &'static str| {
        let env = &env;
        async move {
            let id = env.store.module_carrier(env.init.tenant, module, name).await.unwrap();
            env.admin.with_token(&env.store.test_token_unguarded(env.init.tenant, id, Some(1)).await.unwrap().token)
        }
    };
    let parker = as_carrier("t:parker", "t").await;
    let lr = parker.order(Order::new().create("l", Some(drafts), json!({"t:LeaveRequest": {"days": 3}}))).await.unwrap().created["l"];
    parker.order(Order::new().update(lr, json!({"t:LeaveRequest": {"days": 4}}))).await.unwrap();
    let pg = parker.order(Order::new().create("g", Some(park), json!({"base:Group": {"name": "park-group"}}))).await.unwrap().created["g"];
    parker.order(Order::new().create("r", Some(park), json!({"base:Room": {"name": "more"}}))).await.unwrap();
    // only the declared types (and rooms, groups, memberships, assignments)
    assert_eq!(
        code(parker.order(Order::new().create("p", Some(park), json!({"base:Person": {"lastName": "x"}}))).await.unwrap_err()),
        "park.type_not_allowed"
    );
    // nobody else: the administrator, a right on everything at the root, another module's carrier
    let (wid, writer) = env.person("park-writer", &[]).await;
    env.admin.assign("t:all-but-grant", wid).await.unwrap();
    let other = as_carrier("fibu:other", "fibu").await;
    for (who, cl) in [("admin", &env.admin), ("root writer", &writer), ("other carrier", &other)] {
        for body in [
            json!({"t:LeaveRequest": {"days": 1}}),
            json!({"base:Room": {"name": "x"}}),
            json!({"base:Group": {"name": "x"}}),
            json!({"base:GroupMembership": {}}),
        ] {
            assert_eq!(
                code(cl.order(Order::new().create("x", Some(park), body.clone())).await.unwrap_err()),
                "park.write_reserved",
                "{who} {body}"
            );
        }
    }
    // a membership in the tree for a group in the park room: the administrator does not see it
    let mut o = Order::new();
    o.create("m", None, json!({"base:GroupMembership": {}}));
    o.link("base:GroupMembership.group", "m", pg);
    o.link("base:GroupMembership.member", "m", wid);
    assert_eq!(code(env.admin.order(&o).await.unwrap_err()), "object.not_found");
    // and the group itself is not written by anyone else: to who cannot read it there it does
    // not exist
    assert_eq!(
        code(env.admin.order(Order::new().update(pg, json!({"base:Group": {"name": "renamed"}}))).await.unwrap_err()),
        "object.not_found"
    );
    // neither the guardian role nor a right at the root reads there through the object API
    assert!(env.admin.get_object(lr, None).await.is_err());
    assert!(writer.get_object(lr, None).await.is_err());
    assert!(parker.get_object(lr, None).await.is_ok());
    let found = env.admin.get_q_value("/types/t:LeaveRequest/objects", &[("limit", "1000")]).await.unwrap().to_string();
    assert!(!found.contains(&lr.to_string()), "the guardian's list leaves the park room out");
    // assignments at a park room are the module sync's
    assert_eq!(code(env.admin.assign_in("t:read-leave", wid, park).await.unwrap_err()), "grant.reserved");
    // no crossing of the boundary, either way
    assert_eq!(code(parker.order(Order::new().place(lr, tsub)).await.unwrap_err()), "room.park_boundary");
    assert_eq!(code(parker.order(Order::new().move_to(lr, tsub)).await.unwrap_err()), "room.park_boundary");
    let tree_lr = env.admin.order(Order::new().create("l", Some(tsub), json!({"t:LeaveRequest": {"days": 1}}))).await.unwrap().created["l"];
    assert_eq!(code(env.admin.order(Order::new().place(tree_lr, park)).await.unwrap_err()), "park.write_reserved");
    // a block at the root reaches the park room too
    let carrier = env.store.module_carrier(env.init.tenant, "t", "t:parker").await.unwrap();
    let block = env.admin.assign("t:block-leave-root", carrier).await.unwrap();
    assert!(parker.get_object(lr, None).await.is_err(), "blocked at the root, blocked in the park room");
    env.admin.unassign(block).await.unwrap();
    assert!(parker.get_object(lr, None).await.is_ok());
    // the administrator's look: one audit line per look, further pages of a list count as one
    let looks = || {
        let c = &c;
        let (tenant, admin) = (env.init.tenant, env.init.admin_account);
        async move {
            c.query_one("SELECT count(*) FROM txn_audit WHERE tenant_id=$1 AND identity=$2 AND action='park.read'", &[&tenant, &admin])
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    for i in 0..3 {
        parker.order(Order::new().create("l", Some(park), json!({"t:LeaveRequest": {"days": i}}))).await.unwrap();
    }
    let mut page = env.admin.get_q_value("/park/t/objects", &[("limit", "1")]).await.unwrap();
    let mut calls = 1;
    let mut seen = vec![];
    for _ in 0..4 {
        seen.push(page["objects"][0]["id"].as_str().unwrap().to_string());
        let after = page["next"].as_str().unwrap().to_string();
        page = env.admin.get_q_value("/park/t/objects", &[("limit", "1"), ("after", &after)]).await.unwrap();
        calls += 1;
    }
    assert_eq!(seen.len(), 4);
    assert_eq!(looks().await, 1, "five pages, one look");
    let one = env.admin.get_q_value(&format!("/park/t/objects/{lr}"), &[]).await.unwrap();
    calls += 1;
    assert_eq!(one["id"], json!(lr));
    assert_eq!(looks().await, 2);
    assert_eq!(code(writer.get_q_value("/park/t/objects", &[]).await.unwrap_err()), "rights.denied");
    // at most sixty looks a minute
    while calls < 60 {
        env.admin.get_q_value("/park/t/objects", &[("limit", "1")]).await.unwrap();
        calls += 1;
    }
    assert_eq!(code(env.admin.get_q_value("/park/t/objects", &[("limit", "1")]).await.unwrap_err()), "park.rate");
}

/// The catalog of the test with module `t` activated by hand (not mandatory) in `version`; with
/// `more` its profile `t:read-leave` has a second right.
fn records_model(version: &str, more: bool) -> Model {
    let mut c = test_cat();
    let t = c.modules.iter_mut().find(|m| m.name == "t").unwrap();
    t.mandatory = i3cm_core::catalog::Mandatory::No;
    t.version = Some(version.into());
    if more {
        let p = t.profiles.iter_mut().find(|p| p.name == "t:read-leave").unwrap();
        p.rights.push(serde_json::from_value(json!({"sign": "+", "art": ["read"], "types": ["t:Team"], "room": "tsub"})).unwrap());
    }
    Model::new(c).unwrap()
}

/// Live objects of a record type in a tenant by their key attribute.
async fn records_of(c: &tokio_postgres::Client, tenant: Uuid, table: &str, attr: &str) -> std::collections::BTreeMap<String, Uuid> {
    c.query(
        &format!(
            "SELECT x.\"{attr}\", x.object_id FROM {table} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NULL"
        ),
        &[&tenant],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect()
}

/// The targets of a reference held by `holder`.
async fn targets(c: &tokio_postgres::Client, tenant: Uuid, table: &str, holder: Uuid) -> Vec<Uuid> {
    c.query(&format!("SELECT b_id FROM {table} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL"), &[&tenant, &holder])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

/// Everything as an object, part 1: activating a module writes base:Module, base:Profile and
/// base:Registered (base and the mandatory modules have theirs from the start); only the module
/// sync writes them (`base.managed`); the tenant administrator reads them through the object API;
/// a sync writes what is missing and nothing more; an upgrade brings the same objects to the new
/// package.
#[tokio::test]
async fn modules_profiles_and_registered_rooms_are_objects() {
    let code = |e: i3cm_client::ClientError| e.error_id().unwrap_or_default().to_string();
    let env = env_with(Store::connect(&db_url(), records_model("1.0.0", false), 16).await.unwrap().with_files(&data_dir()).unwrap()).await;
    let tenant = env.init.tenant;
    let name = env.store.tenant_name(tenant).await.unwrap();
    let c = env.store.client().await.unwrap();
    let room = |k: &'static str| {
        let c = &c;
        async move {
            c.query_one("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name=$2", &[&tenant, &k]).await.unwrap().get::<_, Uuid>(0)
        }
    };
    // base and the mandatory modules have their records from the start, in the park room of base
    let modules = records_of(&c, tenant, "t_base_module", "name").await;
    assert!(modules.contains_key("base") && modules.contains_key("fibu"), "{modules:?}");
    assert!(!modules.contains_key("t"), "t is not active yet");
    let base_park = room("base:park").await;
    let lies: Uuid = c
        .query_one("SELECT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&tenant, &modules["base"]])
        .await
        .unwrap()
        .get(0);
    assert_eq!(lies, base_park);
    let profiles = records_of(&c, tenant, "t_base_profile", "name").await;
    assert!(profiles.contains_key("base:admin"));

    // activation writes the module, its profiles and what it registered
    env.admin.post_value("/modules/t/activate", &json!({})).await.unwrap();
    let modules = records_of(&c, tenant, "t_base_module", "name").await;
    let t = modules["t"];
    let v = env.admin.get_object(t, None).await.unwrap();
    assert_eq!(v.attr("name"), Some(&json!("t")));
    assert_eq!(v.attr("version"), Some(&json!("1.0.0")));
    assert_eq!(v.attr("mandatory"), Some(&json!(false)));
    assert!(v.attr("rulesHash").is_none_or(Value::is_null), "no rules, no hash: {v:?}");
    let (t_park, tsub, drafts) = (room("t:park").await, room("tsub").await, room("t:park/drafts").await);
    assert_eq!(targets(&c, tenant, "r_base_module_park", t).await, vec![t_park]);
    let profiles = records_of(&c, tenant, "t_base_profile", "name").await;
    let read_leave = profiles["t:read-leave"];
    assert_eq!(targets(&c, tenant, "r_base_profile_module", read_leave).await, vec![t]);
    let p = env.admin.get_object(read_leave, None).await.unwrap();
    assert_eq!(p.attr("rights"), Some(&json!([{"sign": "+", "arts": "read", "types": "t:LeaveRequest", "room": "root"}])));
    let registered = records_of(&c, tenant, "t_base_registered", "key").await;
    let parker = env.store.module_carrier(tenant, "t", "t:parker").await.unwrap();
    for (key, id) in [("t:tsub", tsub), ("t:park/drafts", drafts), ("t:parker", parker)] {
        assert_eq!(registered.get(key), Some(&id), "{key}: {registered:?}");
        assert_eq!(targets(&c, tenant, "r_base_registered_module", id).await, vec![t], "{key}");
    }
    // a park room carries no mark: base:Module.park names it
    assert!(!registered.contains_key("t:park") && !registered.contains_key("base:park"), "{registered:?}");
    let marked: i64 = c
        .query_one(
            "SELECT count(*) FROM t_base_registered WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL",
            &[&tenant, &vec![t_park, base_park]],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(marked, 0);
    let r = env.admin.get_object(tsub, None).await.unwrap();
    assert!(r.has_type("base:Registered") && r.attr("key") == Some(&json!("t:tsub")), "{r:?}");
    grants_consistent(&env, "activation").await;

    // the administrator lists them through the object API; others do not read them
    let listed: Vec<Uuid> = env
        .admin
        .list("base:Profile", &ListQuery { limit: Some(1000), ..Default::default() })
        .await
        .unwrap()
        .iter()
        .map(|s| s.id)
        .collect();
    assert!(listed.contains(&read_leave) && listed.contains(&profiles["base:admin"]), "{listed:?}");
    let listed: Vec<Uuid> =
        env.admin.list("base:Module", &ListQuery { limit: Some(1000), ..Default::default() }).await.unwrap().iter().map(|s| s.id).collect();
    assert!(listed.contains(&t) && listed.contains(&modules["base"]));
    // base:Registered: on rooms and carriers in the tree through list and read alike; on a room in
    // another module's park room neither, only through the recorded look
    let listed: Vec<Uuid> = env
        .admin
        .list("base:Registered", &ListQuery { limit: Some(1000), ..Default::default() })
        .await
        .unwrap()
        .iter()
        .map(|s| s.id)
        .collect();
    assert!(listed.contains(&tsub) && listed.contains(&parker), "{listed:?}");
    assert!(!listed.contains(&drafts), "{listed:?}");
    assert!(env.admin.get_object(drafts, None).await.is_err());
    let look = env.admin.get_q_value(&format!("/park/t/objects/{drafts}"), &[]).await.unwrap();
    assert!(look.to_string().contains("t:park/drafts"), "{look}");
    let (wid, writer) = env.person("records-writer", &[]).await;
    env.admin.assign("t:all-but-grant", wid).await.unwrap();
    assert!(writer.get_object(t, None).await.is_err(), "a right on everything at the root does not reach the park room of base");
    assert!(!writer.list("base:Module", &ListQuery { limit: Some(1000), ..Default::default() }).await.unwrap().iter().any(|s| s.id == t));

    // only the module sync writes them
    let refused = [
        Order::new().update(read_leave, json!({"base:Profile": {"guardian": true}})).clone(),
        Order::new().update(tsub, json!({"base:Registered": {"key": "t:other"}})).clone(),
        Order::new().create("m", None, json!({"base:Module": {"name": "fake"}})).clone(),
        Order::new().create("r", Some(tsub), json!({"base:Room": {"name": "x"}, "base:Registered": {"key": "t:x"}})).clone(),
        Order::new().detach(tsub, "base:Registered").clone(),
        Order::new().delete(tsub).clone(),
        Order::new().delete(read_leave).clone(),
        Order::new().link("base:Profile.module", read_leave, modules["fibu"]).clone(),
    ];
    for o in &refused {
        assert_eq!(code(env.admin.order(o).await.unwrap_err()), "base.managed", "{o:?}");
    }
    let fresh = env.admin.order(Order::new().create("r", Some(tsub), json!({"base:Room": {"name": "fresh"}}))).await.unwrap().created["r"];
    assert_eq!(
        code(env.admin.order(Order::new().attach(fresh, "base:Registered", json!({"key": "t:fresh"}))).await.unwrap_err()),
        "base.managed"
    );
    assert_eq!(
        code(writer.order(Order::new().update(tsub, json!({"base:Registered": {"key": "t:other"}}))).await.unwrap_err()),
        "base.managed"
    );
    // nor placed, removed or moved: a registered room stays where the module put it
    let (mid, mover) = env.person("records-mover", &[]).await;
    env.admin.assign("base:person-clerk", mid).await.unwrap();
    env.admin.assign("base:reader", mid).await.unwrap();
    let elsewhere =
        env.admin.order(Order::new().create("r", None, json!({"base:Room": {"name": "elsewhere"}}))).await.unwrap().created["r"];
    for (who, cl) in [("mover", &mover), ("admin", &env.admin)] {
        for o in [
            Order::new().move_to(tsub, elsewhere).clone(),
            Order::new().link("base:Room.parent", tsub, elsewhere).clone(),
            Order::new().place(parker, elsewhere).clone(),
        ] {
            assert_eq!(code(cl.order(&o).await.unwrap_err()), "base.managed", "{who} {o:?}");
        }
    }
    assert_eq!(code(env.admin.order(Order::new().place(read_leave, elsewhere)).await.unwrap_err()), "base.managed");
    let parent_link: Uuid = c
        .query_one("SELECT id FROM r_base_room_parent WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", &[&tenant, &tsub])
        .await
        .unwrap()
        .get(0);
    assert_eq!(code(env.admin.order(Order::new().unlink("base:Room.parent", parent_link)).await.unwrap_err()), "base.managed");

    // a sync writes nothing more; what is missing it writes again
    let records_written = |s: &i3cm_store::tenant::ModuleSync| {
        s.changes.iter().filter(|c| c.ends_with("module records written")).cloned().collect::<Vec<_>>()
    };
    let s = env.store.sync_modules_named(&name).await.unwrap();
    assert!(records_written(&s).is_empty(), "{s:?}");
    env.store.purge_object(&name, t, Some(&name), "test").await.unwrap();
    env.store.purge_object(&name, read_leave, Some(&name), "test").await.unwrap();
    let s = env.store.sync_modules_named(&name).await.unwrap();
    assert_eq!(records_written(&s), vec!["t: module records written".to_string()], "{s:?}");
    let t2 = records_of(&c, tenant, "t_base_module", "name").await["t"];
    assert_ne!(t2, t);
    let read_leave2 = records_of(&c, tenant, "t_base_profile", "name").await["t:read-leave"];
    assert_eq!(targets(&c, tenant, "r_base_profile_module", read_leave2).await, vec![t2]);
    assert_eq!(targets(&c, tenant, "r_base_registered_module", tsub).await, vec![t2]);
    assert_eq!(targets(&c, tenant, "r_base_module_park", t2).await, vec![t_park]);
    let s = env.store.sync_modules_named(&name).await.unwrap();
    assert!(records_written(&s).is_empty(), "{s:?}");

    // an upgrade brings the same objects to the new package
    let version_of = |id: Uuid| {
        let c = &c;
        async move {
            c.query_one("SELECT coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id])
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    let before = version_of(read_leave2).await;
    let upgraded = Store::connect(&db_url(), records_model("1.1.0", true), 4).await.unwrap();
    let s = upgraded.sync_modules_named(&name).await.unwrap();
    assert!(records_written(&s).contains(&"t: module records written".to_string()), "{s:?}");
    assert_eq!(records_of(&c, tenant, "t_base_module", "name").await["t"], t2, "the same module object");
    let version: Option<String> = c
        .query_one("SELECT \"version\" FROM t_base_module WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&tenant, &t2])
        .await
        .unwrap()
        .get(0);
    assert_eq!(version.as_deref(), Some("1.1.0"));
    assert_eq!(records_of(&c, tenant, "t_base_profile", "name").await["t:read-leave"], read_leave2, "the same profile object");
    let rights: Value = c
        .query_one("SELECT rights FROM t_base_profile WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&tenant, &read_leave2])
        .await
        .unwrap()
        .get(0);
    assert_eq!(rights.as_array().map(Vec::len), Some(2), "{rights}");
    assert!(version_of(read_leave2).await > before, "a new version of the profile");
    assert_eq!(records_of(&c, tenant, "t_base_registered", "key").await.get("t:tsub"), Some(&tsub), "found again by its key");
    let s = upgraded.sync_modules_named(&name).await.unwrap();
    assert!(records_written(&s).is_empty(), "{s:?}");
}

/// Tokens and invitations are objects in the park room of `base`: an order cannot make or change
/// one, issuing and revoking write versions with a commit number, each version carries the hash of
/// the secret and never the secret, and `token_hash` equals what the objects say.
#[tokio::test]
async fn tokens_and_invitations_are_objects_with_their_hash_not_their_secret() {
    let env = env().await;
    let mut o = Order::new();
    o.create("t", None, json!({"base:Token": {"account": env.init.admin_account.to_string(), "kind": "bearer"}}));
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("base.managed"), "{e:?}");
    let t = env.admin.issue_token(None, Some("objects"), Some(5)).await.unwrap();
    let mut o = Order::new();
    o.update(t.id, json!({"base:Token": {"revokedAt": "2030-01-01T00:00:00Z"}}));
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("base.managed"));
    // the administrator reads it through the object API, with the hash, never the secret
    let hash = i3cm_store::tenant::hash_token(&t.token);
    let r = reqwest::Client::new()
        .get(format!("{}/v1/objects/{}", env.admin.base_url(), t.id))
        .bearer_auth(&env.init.token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let text = r.text().await.unwrap();
    assert!(text.contains("objects") && !text.contains(&t.token) && text.contains(&hash), "{text}");
    env.admin.revoke_token(t.id).await.unwrap();
    let c = env.store.client().await.unwrap();
    type Version = (Option<chrono::DateTime<chrono::Utc>>, Option<i64>, Option<String>);
    let versions: Vec<Version> = c
        .query(
            "SELECT x.\"revokedAt\", t.seq, x.\"hash\" FROM t_base_token x JOIN txn t ON t.tenant_id=x.tenant_id AND t.id=x.valid_from WHERE x.object_id=$1 ORDER BY x.valid_from",
            &[&t.id],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    assert_eq!(versions.len(), 2, "{versions:?}");
    assert!(versions[0].0.is_none() && versions[1].0.is_some());
    assert!(versions.iter().all(|v| v.1.is_some()), "each version has a commit number: {versions:?}");
    assert!(versions.iter().all(|v| v.2.as_deref() == Some(hash.as_str())), "each version carries the hash: {versions:?}");
    for tb in ["t_base_token", "t_base_invitation"] {
        let n: i64 = c
            .query_one(&format!("SELECT count(*) FROM {tb} x WHERE to_jsonb(x)::text LIKE '%' || $1 || '%'"), &[&t.token])
            .await
            .unwrap()
            .get(0);
        assert_eq!(n, 0, "no secret in {tb}");
    }
    let n: i64 = c.query_one("SELECT count(*) FROM token_hash WHERE hash=$1 AND object_id=$2", &[&hash, &t.id]).await.unwrap().get(0);
    assert_eq!(n, 1);
    // token_hash equals a rebuild from the objects
    assert_eq!(env.store.rebuild_token_hash(None).await.unwrap(), (0, 0, 0));
    // the revoked token is still told apart from an unknown one
    let e = Client::new(env.admin.base_url(), &t.token).me().await.unwrap_err();
    assert_eq!(e.error_id(), Some("auth.revoked_token"));
}

/// The objects are what counts: with `token_hash` gone (a restore of the objects), the rebuild
/// brings back every token and invitation, so an old token signs in again, a revoked one is still
/// revoked and an open invitation redeems.
#[tokio::test]
async fn tokens_sign_in_again_after_token_hash_is_rebuilt() {
    let env = env().await;
    let ip = some_ip();
    let (lea_id, _) = env.person("lea-rebuild", &[]).await;
    let keep = env.admin.issue_token(None, Some("keep"), Some(5)).await.unwrap();
    let gone = env.admin.issue_token(None, Some("gone"), Some(5)).await.unwrap();
    env.admin.revoke_token(gone.id).await.unwrap();
    let (st, inv) = invite(&env, &env.init.token, Some(lea_id)).await;
    assert_eq!(st, 200, "{inv}");
    let c = env.store.client().await.unwrap();
    let before: i64 = c.query_one("SELECT count(*) FROM token_hash WHERE tenant_id=$1", &[&env.init.tenant]).await.unwrap().get(0);
    c.execute("DELETE FROM token_hash WHERE tenant_id=$1", &[&env.init.tenant]).await.unwrap();
    assert!(env.store.authenticate(&keep.token).await.is_err(), "without the index nobody signs in");
    let (added, removed, conflicts) = env.store.rebuild_token_hash(Some(env.init.tenant)).await.unwrap();
    assert_eq!((added as i64, removed, conflicts), (before, 0, 0));
    assert_eq!(env.store.rebuild_token_hash(None).await.unwrap(), (0, 0, 0), "a second rebuild changes nothing");
    let a = env.store.authenticate(&keep.token).await.unwrap();
    assert_eq!(a.token, keep.id);
    let e = Client::new(env.admin.base_url(), &gone.token).me().await.unwrap_err();
    assert_eq!(e.error_id(), Some("auth.revoked_token"));
    let (st, _, v) = redeem(&env, inv["secret"].as_str().unwrap(), &ip).await;
    assert_eq!(st, 200, "{v}");
}

/// Wait until another database session is blocked by the session with backend `pid` (a writer or
/// holder queued behind its row lock), at most 20 s.
async fn wait_blocked_by(env: &Env, pid: i32) {
    let c = env.store.client().await.unwrap();
    for _ in 0..400 {
        let n: i64 =
            c.query_one("SELECT count(*) FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))", &[&pid]).await.unwrap().get(0);
        if n > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("no session waited for the held object");
}

/// `hold` locks an object until the order ends without writing it: no version, other orders on
/// the object wait, unreadable and deleted objects do not exist, a reader without write is
/// refused, a lock not presented refuses it, frozen and new objects can be held.
#[tokio::test]
async fn hold_locks_without_a_version() {
    let env = env().await;
    let leave = |days: i64| json!({"t:LeaveRequest": {"days": days, "status": "submitted"}});
    let mut o = Order::new();
    o.create("x", None, leave(1));
    let x = env.admin.order(&o).await.unwrap().created["x"];
    let before = env.admin.get_object(x, None).await.unwrap().version;
    let versions = env.admin.versions(x).await.unwrap().len();

    // no version, no history entry; a dry run alike
    let mut o = Order::new();
    o.hold(x);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new().dry_run();
    o.hold(x);
    assert!(env.admin.order(&o).await.unwrap().dry_run);
    assert_eq!(env.admin.get_object(x, None).await.unwrap().version, before, "hold writes no version");
    assert_eq!(env.admin.versions(x).await.unwrap().len(), versions, "hold adds nothing to the history");

    // held and written later in the same order: one version as usual
    let mut o = Order::new();
    o.hold(x);
    o.update(x, json!({"t:LeaveRequest": {"status": "held-then-written"}}));
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.versions(x).await.unwrap().len(), versions + 1);

    // created earlier in the same order: nothing to do
    let mut o = Order::new();
    o.create("n", None, leave(2));
    o.hold("n");
    env.admin.order(&o).await.unwrap();

    // neither a UUID nor a local name
    let mut o = Order::new();
    o.hold("nope");
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("order.unknown_ref"));

    // held, then deleted in the same order; a deleted object does not exist for holding
    let mut o = Order::new();
    o.create("d", None, leave(3));
    let d = env.admin.order(&o).await.unwrap().created["d"];
    let mut o = Order::new();
    o.hold(d);
    o.delete(d);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.hold(d);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("object.not_found"));

    // a second order writing the held object waits until the first ends
    let ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    let hold: i3cm_store::Op = serde_json::from_value(json!({"op": "hold", "id": x.to_string()})).unwrap();
    let mut held = env.store.begin(&ctx, &i3cm_store::session::Audit::default()).await.unwrap();
    let pid: i32 = held.client().query_one("SELECT pg_backend_pid()", &[]).await.unwrap().get(0);
    let mut hctx = ctx.clone();
    held.apply(&env.store, &mut hctx, &hold).await.unwrap();
    let upd: i3cm_store::Order =
        serde_json::from_value(json!({"ops": [{"op": "update", "id": x.to_string(), "types": {"t:LeaveRequest": {"status": "after"}}}]}))
            .unwrap();
    let (store, c2) = (env.store.clone(), ctx.clone());
    let writer = tokio::spawn(async move {
        let mut c2 = c2;
        store.execute(&mut c2, &upd).await
    });
    wait_blocked_by(&env, pid).await;
    assert!(!writer.is_finished(), "a write of a held object waits");
    let held_version = env.admin.get_object(x, None).await.unwrap().version;
    held.finish(&env.store, &mut hctx, true).await.unwrap();
    writer.await.unwrap().unwrap();
    let after = env.admin.get_object(x, None).await.unwrap();
    assert_eq!(after.attr("status"), Some(&json!("after")));
    assert!(after.version > held_version);

    // a second order holding the same object waits as well
    let mut held = env.store.begin(&ctx, &i3cm_store::session::Audit::default()).await.unwrap();
    let pid: i32 = held.client().query_one("SELECT pg_backend_pid()", &[]).await.unwrap().get(0);
    let mut hctx = ctx.clone();
    held.apply(&env.store, &mut hctx, &hold).await.unwrap();
    let again: i3cm_store::Order = serde_json::from_value(json!({"ops": [{"op": "hold", "id": x.to_string()}]})).unwrap();
    let (store, c3) = (env.store.clone(), ctx.clone());
    let second = tokio::spawn(async move {
        let mut c3 = c3;
        store.execute(&mut c3, &again).await
    });
    wait_blocked_by(&env, pid).await;
    assert!(!second.is_finished(), "a second hold of the same object waits");
    held.finish(&env.store, &mut hctx, true).await.unwrap();
    second.await.unwrap().unwrap();

    // an object the caller cannot read does not exist for it; a reader without write is refused
    let (_, lea) = env.person("lea-hold", &[]).await;
    let mut o = Order::new();
    o.hold(x);
    assert_eq!(lea.order(&o).await.unwrap_err().error_id(), Some("object.not_found"));
    let (rid, reader) = env.person("reader-hold", &[]).await;
    env.admin.assign("t:read-leave", rid).await.unwrap();
    assert_eq!(reader.order(&o).await.unwrap_err().error_id(), Some("rights.denied"), "a reader cannot hold writers off");

    // a lock the order does not present refuses it like a write
    let req: i3cm_store::leases::LockRequest = serde_json::from_value(json!({"objects": [x], "ttl": 60})).unwrap();
    let g = env.store.lock_objects(&ctx, &req).await.unwrap();
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("lock.held"));
    env.store.release_lock(&ctx, &g.lock.clone().unwrap(), false).await.unwrap();

    // a frozen object can be held: holding changes nothing
    let mut o = Order::new();
    o.freeze(x);
    env.admin.order(&o).await.unwrap();
    let frozen = env.admin.get_object(x, None).await.unwrap().version;
    let mut o = Order::new();
    o.hold(x);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(x, None).await.unwrap().version, frozen);
}

/// A change of a part is a change of its whole, over all levels: updating, deleting, moving a
/// part to another whole or creating one gives every whole above it a new version, at most one per
/// order however many parts the order changes.
#[tokio::test]
async fn a_change_of_a_part_versions_every_whole_above_it() {
    let env = env().await;
    let ver = |id: Uuid| {
        let a = &env.admin;
        async move { a.get_object(id, None).await.unwrap().version }
    };
    // a page of a scan that is attached to another scan: page -> scan -> outer scan
    let mut o = Order::new();
    o.create("outer", None, json!({"t:Scan": {"label": "outer"}}));
    o.create("inner", None, json!({"t:Scan": {"label": "inner"}}));
    o.create("other", None, json!({"t:Scan": {"label": "other"}}));
    o.link("t:Scan.attachedTo", "inner", "outer");
    o.create("p", None, json!({"t:Page": {"n": 1}}));
    o.create("q", None, json!({"t:Page": {"n": 2}}));
    o.link("t:Page.scan", "p", "inner");
    o.link("t:Page.scan", "q", "inner");
    let r = env.admin.order(&o).await.unwrap();
    let (outer, inner, other, p, q) = (r.created["outer"], r.created["inner"], r.created["other"], r.created["p"], r.created["q"]);
    // the links in the order they were made: attachedTo, then the pages
    let p_link = r.links[1];
    let (vo, vi, vx) = (ver(outer).await, ver(inner).await, ver(other).await);
    let history = env.admin.versions(outer).await.unwrap().len();

    // two parts changed in one order: one new version of each whole
    let mut o = Order::new();
    o.update(p, json!({"t:Page": {"n": 3}}));
    o.update(q, json!({"t:Page": {"n": 4}}));
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!((ver(inner).await, ver(outer).await), (r.txn, r.txn), "both wholes got the order's version");
    assert!(ver(inner).await > vi && ver(outer).await > vo);
    assert_eq!(ver(other).await, vx, "an unrelated scan keeps its version");
    let versions = env.admin.versions(outer).await.unwrap();
    assert_eq!(versions.len(), history + 1, "one version per order");
    assert_eq!(versions.last().unwrap().kinds, vec!["part".to_string()], "a version made by a part names it");

    // moving a part to another whole: the old and the new whole and everything above them
    let mut o = Order::new();
    o.unlink("t:Page.scan", p_link);
    o.link("t:Page.scan", p, other);
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!((ver(inner).await, ver(outer).await, ver(other).await), (r.txn, r.txn, r.txn));

    // deleting a part
    let mut o = Order::new();
    o.delete(q);
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!((ver(inner).await, ver(outer).await), (r.txn, r.txn));
    assert!(ver(other).await < r.txn, "the scan the deleted page was no part of keeps its version");

    // a new part of the inner scan (created and linked)
    let mut o = Order::new();
    o.create("n", None, json!({"t:Page": {"n": 5}}));
    o.link("t:Page.scan", "n", inner);
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!((ver(inner).await, ver(outer).await), (r.txn, r.txn));

    // a change of the whole alone versions only the whole and what lies above it
    let mut o = Order::new();
    o.update(inner, json!({"t:Scan": {"label": "renamed"}}));
    let r = env.admin.order(&o).await.unwrap();
    assert_eq!((ver(inner).await, ver(outer).await), (r.txn, r.txn));
    assert!(ver(p).await < r.txn, "parts keep their versions when their whole changes");
}

/// Two orders change two parts of one whole: the later-numbered order waits for the whole, finds
/// it versioned by the other and goes on (a whole versioned only through a part never makes an
/// order repeat); the whole takes its version.
#[tokio::test]
async fn parts_of_one_whole_change_in_overlapping_orders() {
    use i3cm_store::order::Op;
    let env = env().await;
    let mut o = Order::new();
    o.create("w", None, json!({"t:Scan": {"label": "whole"}}));
    o.create("p1", None, json!({"t:Page": {"n": 1}}));
    o.create("p2", None, json!({"t:Page": {"n": 2}}));
    o.link("t:Page.scan", "p1", "w");
    o.link("t:Page.scan", "p2", "w");
    let r = env.admin.order(&o).await.unwrap();
    let (w, p1, p2) = (r.created["w"], r.created["p1"], r.created["p2"]);
    let mut ctx = env.store.ctx(env.init.tenant, env.init.admin_account).await.unwrap();
    // order b starts first and writes something, so it keeps its older number
    let mut b = env.store.begin(&ctx, &Default::default()).await.unwrap();
    let op: Op = serde_json::from_value(json!({"op": "create", "ref": "x", "types": {"t:Page": {"n": 9}}})).unwrap();
    b.apply(&env.store, &mut ctx, &op).await.unwrap();
    // order a changes the other part and commits: the whole now has a newer version than b's number
    let mut o = Order::new();
    o.update(p1, json!({"t:Page": {"n": 10}}));
    let a = env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(w, None).await.unwrap().version, a.txn);
    let op: Op = serde_json::from_value(json!({"op": "update", "id": p2.to_string(), "types": {"t:Page": {"n": 20}}})).unwrap();
    b.apply(&env.store, &mut ctx, &op).await.expect("a whole versioned through a part does not make the order repeat");
    let rb = b.finish(&env.store, &mut ctx, true).await.unwrap();
    assert_eq!(env.admin.get_object(w, None).await.unwrap().version, rb.txn, "the whole takes the order's version");
    assert_eq!(env.admin.get_object(p2, None).await.unwrap().attr("n"), Some(&json!(20)));
}

/// The params of an API error (`{}` for others).
fn err_params(e: &i3cm_client::ClientError) -> Value {
    match e {
        i3cm_client::ClientError::Api { params, .. } => params.clone(),
        _ => json!({}),
    }
}

/// Deleting keeps links; a live reference from outside the deleted set protects its target
/// (`object.referenced`, also in a dry run), deleting referrer and target together or unlinking
/// first in the same order goes through, a frozen referrer does not count, and nothing new links
/// to a deleted object (`object.deleted`).
#[tokio::test]
async fn references_protect_their_target() {
    let env = env().await;
    let person = |name: &'static str| {
        let a = env.admin.clone();
        async move {
            let mut o = Order::new();
            o.create("p", None, json!({"base:Person": {"lastName": name}}));
            a.order(&o).await.unwrap().created["p"]
        }
    };
    let team = |name: &'static str, leader: Uuid| {
        let a = env.admin.clone();
        async move {
            let mut o = Order::new();
            o.create("t", None, json!({"t:Team": {"name": name}}));
            o.link("t:Team.leader", "t", leader);
            a.order(&o).await.unwrap().created["t"]
        }
    };
    let p = person("lead").await;
    let t = team("a", p).await;
    // refused, with the reference named; the dry run answers the same
    for dry in [true, false] {
        let mut o = if dry { Order::new().dry_run() } else { Order::new() };
        o.delete(p);
        let e = env.admin.order(&o).await.unwrap_err();
        assert_eq!(e.error_id(), Some("object.referenced"), "{e}");
        assert_eq!(e.status(), Some(409));
        let v = err_params(&e);
        assert_eq!(v["total"], 1, "{v}");
        assert_eq!(v["blockers"], json!([{"object": t, "type": "t:Team", "field": "leader", "target": p}]), "{v}");
        assert_eq!(v["more_hidden"], false, "{v}");
    }
    assert!(env.admin.get_object(p, None).await.is_ok(), "nothing was deleted");
    // unlinking first in the same order lets it go
    let p2 = person("second").await;
    let t2 = team("b", p2).await;
    let mut o = Order::new();
    o.ops.push(json!({"op": "unlink", "id": t2.to_string(), "end": "leader"}));
    o.delete(p2);
    env.admin.order(&o).await.unwrap();
    // the target deleted first, then the live holder lets go of it in the same order
    let p8 = person("released").await;
    let t8 = team("f", p8).await;
    let mut o = Order::new();
    o.delete(p8);
    o.ops.push(json!({"op": "unlink", "id": t8.to_string(), "end": "leader"}));
    env.admin.order(&o).await.unwrap();
    assert!(env.admin.get_object(t8, None).await.is_ok());
    // the same at a datum end of the target (`@mutual`): the deleted person gets no version
    let p9 = person("mascot").await;
    let t9 = team("g", p9).await;
    let mut o = Order::new();
    o.ops.push(json!({"op": "unlink", "id": t9.to_string(), "end": "leader"}));
    o.ops.push(json!({"op": "link", "reference": "t:Team.mascot", "from": t9.to_string(), "to": p9.to_string()}));
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.delete(p9);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_params(&e)["blockers"][0]["field"], "mascot", "{e:?}");
    o.ops.push(json!({"op": "unlink", "id": t9.to_string(), "end": "mascot"}));
    env.admin.order(&o).await.unwrap();
    assert!(env.admin.get_object(t9, None).await.is_ok());
    // and the other way round: the holder deleted, the live target of a `@mutual` reference
    // points back at it and lets go of it, naming the end and the deleted holder
    let p10 = person("keeper").await;
    let t10 = team("h", p10).await;
    let mut o = Order::new();
    o.ops.push(json!({"op": "unlink", "id": t10.to_string(), "end": "leader"}));
    o.ops.push(json!({"op": "link", "reference": "t:Team.mascot", "from": t10.to_string(), "to": p10.to_string()}));
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.delete(t10);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_params(&e)["blockers"], json!([{"object": p10, "type": "base:Person", "field": "mascotOf", "target": t10}]), "{e:?}");
    o.ops.push(json!({"op": "unlink", "id": p10.to_string(), "end": "mascotOf", "target": t10.to_string()}));
    env.admin.order(&o).await.unwrap();
    assert!(env.admin.get_object(p10, None).await.is_ok());
    // referrer and target together
    let mut o = Order::new();
    o.delete(t).delete(p);
    env.admin.order(&o).await.unwrap();
    assert_eq!(env.admin.get_object(p, None).await.unwrap_err().status(), Some(404));
    // the unlinked team stays, without its leader
    assert!(env.admin.ends(t2, "leader", 10, 0).await.unwrap().is_empty());
    // a frozen referrer does not protect its target; its frozen version keeps the link
    let p3 = person("frozen").await;
    let t3 = team("c", p3).await;
    let mut o = Order::new();
    o.freeze(t3);
    env.admin.order(&o).await.unwrap();
    let mut o = Order::new();
    o.delete(p3);
    env.admin.order(&o).await.unwrap();
    assert!(env.admin.get_object(t3, None).await.is_ok());
    // nothing new links to a deleted object
    let t4 = {
        let mut o = Order::new();
        o.create("t", None, json!({"t:Team": {"name": "d"}}));
        env.admin.order(&o).await.unwrap().created["t"]
    };
    let mut o = Order::new();
    o.link("t:Team.leader", t4, p3);
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("object.deleted"), "{e}");
    // nor within the order that deletes it
    let p5 = person("same order").await;
    let mut o = Order::new();
    o.delete(p5).link("t:Team.leader", t4, p5);
    assert_eq!(env.admin.order(&o).await.unwrap_err().error_id(), Some("object.deleted"));
    // a reference held by a hidden object counts; a caller who cannot read it learns only that
    // there is more
    let p6 = person("hidden").await;
    let t6 = team("e", p6).await;
    let mut o = Order::new();
    o.hide(t6, None);
    env.admin.order(&o).await.unwrap();
    let (did, deleter) = env.person("deleter", &[]).await;
    env.admin.assign("t:all-but-grant", did).await.unwrap();
    let mut o = Order::new();
    o.delete(p6);
    let e = deleter.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("object.referenced"), "{e}");
    let v = err_params(&e);
    assert_eq!((v["total"].clone(), v["blockers"].clone(), v["more_hidden"].clone()), (json!(0), json!([]), json!(true)), "{v}");
    // the administrator sees it
    let e = env.admin.order(&o).await.unwrap_err();
    assert_eq!(err_params(&e)["blockers"][0]["object"], json!(t6), "{e}");
    // a caller without the right `history` who could read the object before its delete learns
    // that it is deleted
    let p7 = person("gone").await;
    let mut o = Order::new();
    o.delete(p7);
    deleter.order(&o).await.unwrap();
    let mut o = Order::new();
    o.link("t:Team.leader", t4, p7);
    let e = deleter.order(&o).await.unwrap_err();
    assert_eq!(e.error_id(), Some("object.deleted"), "{e}");
}

/// `GET /v1/objects/{id}/blockers`: every reference in the way, paged with `after` and
/// `I3cm-Next`, for a caller who may delete the object; nothing changes.
#[tokio::test]
async fn blockers_route_pages_and_needs_delete() {
    let env = env().await;
    let base = env.admin.base_url().to_string();
    let http = reqwest::Client::new();
    let mut o = Order::new();
    o.create("p", None, json!({"base:Person": {"lastName": "lead"}}));
    for n in 0..3 {
        let t = format!("t{n}");
        o.create(&t, None, json!({"t:Team": {"name": format!("team {n}")}}));
        o.link("t:Team.leader", t.as_str(), "p");
    }
    let r = env.admin.order(&o).await.unwrap();
    let p = r.created["p"];
    let mut teams: Vec<Uuid> = (0..3).map(|n| r.created[&format!("t{n}")]).collect();
    teams.sort();
    let get = |q: String, tok: String| http.get(format!("{base}/v1/objects/{p}/blockers{q}")).bearer_auth(tok).send();
    let tok = env.init.token.clone();
    let r = get("?limit=2".into(), tok.clone()).await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let next = r.headers().get("i3cm-next").and_then(|h| h.to_str().ok()).map(str::to_string).expect("a next page");
    // the anchor names the holder, never the target (a caller may not read it)
    {
        use base64::Engine as _;
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&next).expect("an anchor");
        let raw = String::from_utf8(raw).unwrap();
        assert!(!raw.contains(&p.to_string()), "{raw}");
        assert!(raw.contains(&teams[1].to_string()), "{raw}");
    }
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["total"], 3, "{v}");
    assert_eq!(v["more_hidden"], false, "{v}");
    let first: Vec<Value> = v["blockers"].as_array().unwrap().iter().map(|e| e["object"].clone()).collect();
    assert_eq!(first, vec![json!(teams[0]), json!(teams[1])], "sorted by field and object: {v}");
    let r = get(format!("?limit=2&after={next}"), tok.clone()).await.unwrap();
    assert!(r.headers().get("i3cm-next").is_none(), "the end");
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["blockers"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(v["blockers"][0]["object"], json!(teams[2]), "{v}");
    assert_eq!(get("?after=nonsense".into(), tok.clone()).await.unwrap().status().as_u16(), 400);
    // the object is still there
    assert!(env.admin.get_object(p, None).await.is_ok());
    // a reader without delete gets the refusal of the delete, no list
    let (rid, reader) = env.person("reader", &[]).await;
    env.admin.assign("t:read-persons", rid).await.unwrap();
    let r = get(String::new(), reader.token().to_string()).await.unwrap();
    assert_ne!(r.status().as_u16(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error_id"], "rights.denied", "{v}");
    // nothing in the way: an empty list
    let mut o = Order::new();
    for t in &teams {
        o.delete(*t);
    }
    env.admin.order(&o).await.unwrap();
    let v: Value = get(String::new(), tok).await.unwrap().json().await.unwrap();
    assert_eq!(v["total"], 0, "{v}");
}

/// The cost of the reference check at the end of an order, measured: a whole with many parts,
/// deleted as one. Prints the times with `--nocapture`; `I3CM_TEST_PARTS` sets the number of
/// parts (default 500). The statements of the check run once more on their own over the same
/// set (with their plans for the reference of the parts).
#[tokio::test]
async fn reference_check_cost_of_a_large_delete() {
    let env = env().await;
    let root = env.rooms["root"];
    let n: usize = std::env::var("I3CM_TEST_PARTS").ok().and_then(|v| v.parse().ok()).unwrap_or(500);
    let mut o = Order::new();
    o.create("s", Some(root), json!({"t:Scan": {"label": "big"}}));
    let s = env.admin.order(&o).await.unwrap().created["s"];
    let mut parts: Vec<Uuid> = vec![s];
    for chunk in (0..n).collect::<Vec<_>>().chunks(1000) {
        let mut o = Order::new();
        for i in chunk {
            o.ops.push(json!({"op": "create", "ref": format!("p{i}"), "room": root, "types": {"t:Page": {"n": i}}}));
            o.ops.push(json!({"op": "link", "reference": "t:Page.scan", "from": format!("p{i}"), "to": s}));
        }
        parts.extend(env.admin.order(&o).await.unwrap().created.values().copied());
    }
    // the check's statements alone, as the end of an order runs them over the whole set, with
    // their plans
    let t0 = std::time::Instant::now();
    let (found, plans) = env.store.reference_check_probe(env.init.tenant, &parts).await.unwrap();
    let check = t0.elapsed();
    assert_eq!(found, 0);
    for (name, plan) in &plans {
        if name == "t:Page.scan" {
            // the lists of ids cut off
            let short: Vec<String> = plan.lines().map(|l| l.chars().take(140).collect()).collect();
            eprintln!("plan of the check for {name}:\n{}", short.join("\n"));
        }
    }
    let mut o = Order::new().dry_run();
    o.delete(s);
    let t0 = std::time::Instant::now();
    env.admin.order(&o).await.unwrap();
    let dry = t0.elapsed();
    let mut o = Order::new();
    o.delete(s);
    let t0 = std::time::Instant::now();
    env.admin.order(&o).await.unwrap();
    eprintln!(
        "delete of a whole with {n} parts ({} references in the catalog): the check's statements {check:?}, dry run {dry:?}, delete {:?}",
        env.store.model.catalog.references.len(),
        t0.elapsed()
    );
}

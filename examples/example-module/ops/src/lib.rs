//! Example module code for i3cm: one component, operations dispatched by name.

// `--features v06` builds the same code against `i3cm:module@0.6.6` (without the 0.7 functions):
// the kernel tests that such components keep running. `--features v09` builds it against
// `i3cm:module@0.9.0`, with `search`; `--features v10` against `i3cm:module@0.10.0`, with `search`,
// `qr` and `may` with a fallback room; `--features v11` against `i3cm:module@0.11.0`, with the
// agent accounts of the module as well; `--features v12` against `i3cm:module@0.12.0`, with
// `modules` and `tenant-time` as well; `--features v13` against `i3cm:module@0.13.0`, with
// explicit transactions and `fail` as well.
#[cfg(not(any(feature = "v06", feature = "v09", feature = "v10")))]
wit_bindgen::generate!({ path: "../wit", world: "module" });
#[cfg(feature = "v06")]
wit_bindgen::generate!({ path: "../wit-0.6", world: "module" });
#[cfg(all(feature = "v09", not(feature = "v10")))]
wit_bindgen::generate!({ path: "../wit-0.9", world: "module" });
#[cfg(all(feature = "v10", not(feature = "v11")))]
wit_bindgen::generate!({ path: "../wit-0.10", world: "module" });
#[cfg(all(feature = "v11", not(feature = "v12")))]
wit_bindgen::generate!({ path: "../wit-0.11", world: "module" });
#[cfg(all(feature = "v12", not(feature = "v13")))]
wit_bindgen::generate!({ path: "../wit-0.12", world: "module" });
#[cfg(feature = "v13")]
wit_bindgen::generate!({ path: "../wit-0.13", world: "module" });

use serde_json::{Value, json};

struct Example;

fn p(params: &str) -> Value {
    serde_json::from_str(params).unwrap_or(Value::Null)
}

fn note(conn: &Connection, title: &str) -> Result<String, String> {
    let ops = json!([{ "op": "create", "ref": "n", "types": { "example:Note": { "title": title, "author": conn.me() } } }]);
    let created: Value = serde_json::from_str(&conn.order(&ops.to_string())?).map_err(|e| e.to_string())?;
    Ok(created["n"].as_str().unwrap_or_default().to_string())
}

impl Guest for Example {
    fn run(conn: &Connection, op: String, params: String) -> Result<String, String> {
        let args = p(&params);
        match op.as_str() {
            "greet" => Ok(json!({ "hello": args["name"].as_str().unwrap_or("world"), "me": conn.me() }).to_string()),
            "addNote" => {
                let id = note(conn, args["title"].as_str().unwrap_or("untitled"))?;
                let back: Value = serde_json::from_str(&conn.get(&id)?).map_err(|e| e.to_string())?;
                Ok(json!({ "id": id, "readBack": back["id"] }).to_string())
            }
            "stamp" => {
                let sys = conn.impersonate("example:system")?;
                let id = note(&sys, args["title"].as_str().unwrap_or("stamped"))?;
                Ok(json!({ "id": id, "as": sys.me(), "caller": conn.me() }).to_string())
            }
            // a hook handler (tests): runs the order in the written value `hookOps` in the identity
            // of the order, and the one in `hookOpsSystem` as the module's carrier
            "scriptHook" => {
                let values = args["op"]["types"].as_object().and_then(|t| t.values().find(|v| v.get("hookOps").is_some() || v.get("hookOpsSystem").is_some())).cloned().unwrap_or(Value::Null);
                if let Some(ops) = values["hookOps"].as_str() {
                    conn.order(ops)?;
                }
                if let Some(ops) = values["hookOpsSystem"].as_str() {
                    conn.impersonate("system")?.order(ops)?;
                }
                Ok("{}".into())
            }
            // a hook handler acting as the carrier its operation lists (named without namespace)
            "stampHook" => {
                let sys = conn.impersonate("system")?;
                let id = args["id"].as_str().unwrap_or_default();
                let ops = json!([{ "op": "create", "ref": format!("stamped-{id}"), "types": { "example:Note": { "title": format!("stamped by hook {id}"), "author": sys.me() } } }]);
                sys.order(&ops.to_string())?;
                Ok(json!({ "as": sys.me() }).to_string())
            }
            // as the module's carrier: a document with the content of an upload the caller
            // passed in (`upload`), or of a handle made up here (`suffix`)
            "storeUpload" => {
                let sys = conn.impersonate("system")?;
                let handle = match args["suffix"].as_str() {
                    Some(s) => format!("upl_{s}"),
                    None => args["upload"].as_str().unwrap_or_default().to_string(),
                };
                let ops = json!([
                    { "op": "create", "ref": "d", "room": "example", "types": { "example:Doc": { "name": "archived" } } },
                    { "op": "content", "id": "d", "mediaType": "application/pdf", "filename": "archived.pdf", "upload": handle }
                ]);
                let created: Value = serde_json::from_str(&sys.order(&ops.to_string())?).map_err(|e| e.to_string())?;
                Ok(json!({ "doc": created["d"], "as": sys.me() }).to_string())
            }
            // 0.7: a data source by call-data (only operations marked dataSource run)
            #[cfg(not(feature = "v06"))]
            "dataCall" => conn.call_data(args["op"].as_str().unwrap_or_default(), &args["params"].to_string()),
            // 0.7: a document made by a worker in the same order: its text `mdplain` as the
            // summary, its first file as the content
            #[cfg(not(feature = "v06"))]
            "makeDoc" => {
                use i3cm::module::host::WorkerInput;
                let s = |v: &Value| v.as_str().map(str::to_string);
                let inputs: Vec<WorkerInput> = args["inputs"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|i| {
                                let ticket = s(&i["upload"]).or_else(|| s(&i["ticket"]));
                                #[cfg(not(any(feature = "v09", feature = "v10")))]
                                let w = WorkerInput { name: s(&i["name"]).unwrap_or_default(), object: s(&i["object"]), upload: ticket, media_type: s(&i["mediaType"]) };
                                #[cfg(any(feature = "v09", feature = "v10"))]
                                let w = WorkerInput { name: s(&i["name"]).unwrap_or_default(), object: s(&i["object"]), ticket, media_type: s(&i["mediaType"]) };
                                w
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let run: Value = serde_json::from_str(&conn.run_worker(args["worker"].as_str().unwrap_or("mdplain"), &args["task"].to_string(), &inputs)?).map_err(|e| e.to_string())?;
                let mut ops = vec![json!({ "op": "create", "ref": "d", "room": "example", "types": { "example:Doc": { "name": "generated" } } })];
                if let Some(t) = run["texts"]["mdplain"].as_str() {
                    ops.push(json!({ "op": "text", "id": "d", "textType": "example:summary", "content": t }));
                }
                if let Some(f) = run["files"].get(0) {
                    ops.push(json!({ "op": "content", "id": "d", "mediaType": f["mediaType"], "filename": f["name"], "upload": f["upload"] }));
                }
                let created: Value = serde_json::from_str(&conn.order(&Value::Array(ops).to_string())?).map_err(|e| e.to_string())?;
                Ok(json!({ "doc": created["d"], "run": run }).to_string())
            }
            // 0.9: a note written in this order, then a search for its title: the index holds
            // committed writes only, so the order does not find its own note
            #[cfg(any(feature = "v09", feature = "v10"))]
            "searchAfterWrite" => {
                let title = args["title"].as_str().unwrap_or("untitled");
                let id = note(conn, title)?;
                let found: Value = serde_json::from_str(&conn.search(&json!({ "q": title, "types": ["example:Note"] }).to_string())?).map_err(|e| e.to_string())?;
                Ok(json!({ "id": id, "found": found }).to_string())
            }
            // 0.9: a search with the rights of the handle
            #[cfg(any(feature = "v09", feature = "v10"))]
            "search" => conn.search(&args.to_string()),
            // an object by id; as a hook: refuse, saying whether the object could be read
            "peekSettings" => {
                let id = args["id"].as_str().unwrap_or_default().to_string();
                let read = conn.get(&id);
                if args["phase"].is_string() {
                    return Err(json!({ "error_id": "example.hook_ran", "description": "a hook ran", "params": { "id": id, "read": read.is_ok() } }).to_string());
                }
                read
            }
            // before linking the configuration's color scheme: only a label will do
            "checkScheme" => {
                let other = args["other"].as_str().unwrap_or_default();
                let ok = conn.get(other).ok().and_then(|raw| serde_json::from_str::<Value>(&raw).ok()).is_some_and(|v| {
                    v["types"].as_array().is_some_and(|ts| ts.iter().any(|t| t["type"] == "example:Label"))
                });
                if !ok {
                    return Err(json!({ "error_id": "example.bad_scheme", "description": "the color scheme must be a label", "params": { "other": other } }).to_string());
                }
                Ok("{}".into())
            }
            // before a link to a whole (a test catalog binds it): a new note titled "linkreport
            // <end>" is refused with what the hook got at that end; at the end `folder` a whole the caller cannot
            // read is refused, for a note titled "bycall" through a `call` that fails on it
            "guardWhole" => {
                let other = args["other"].as_str().unwrap_or_default();
                let title = args["op"]["types"]["example:Note"]["title"].as_str().unwrap_or("");
                if args["phase"] == "before" && title.contains(&format!("linkreport {}", args["end"].as_str().unwrap_or_default())) {
                    return Err(json!({ "error_id": "example.link_report", "description": "what the link hook got", "params": { "end": args["end"], "new": args["new"] } }).to_string());
                }
                if args["end"] != "folder" {
                    return Ok("{}".into());
                }
                if title.contains("bycall") {
                    conn.call("example:getWith", &json!({ "id": other, "options": "" }).to_string())?;
                    return Ok("{}".into());
                }
                if conn.get(other).is_err() {
                    return Err(json!({ "error_id": "example.no_whole", "description": format!("the whole {other} cannot be read"), "params": { "other": other } }).to_string());
                }
                Ok("{}".into())
            }
            // delete hooks a test catalog binds: a document that says "keep" (or that the caller
            // cannot read) is not deleted; each delete is noted, with the object deleted along with
            "deleteGuard" => {
                if args["op"]["op"] != "delete" {
                    return Ok("{}".into());
                }
                let id = args["id"].as_str().unwrap_or_default();
                if conn.get(id).map(|raw| raw.contains("keep")).unwrap_or(true) {
                    return Err(json!({ "error_id": "example.keep", "description": format!("the document {id} is kept"), "params": { "id": id } }).to_string());
                }
                Ok("{}".into())
            }
            "deleteLog" => {
                if args["op"]["op"] != "delete" {
                    return Ok("{}".into());
                }
                let t = format!("deleted {} with {}", args["id"].as_str().unwrap_or_default(), args["deletedWith"].as_str().unwrap_or("-"));
                conn.order(&json!([{ "op": "create", "types": { "example:Note": { "title": t } } }]).to_string())?;
                Ok("{}".into())
            }
            // 0.10: the settings of the person who asks, and what the module's carrier gets
            #[cfg(feature = "v10")]
            "mySettings" => {
                let settings = conn.person_settings().map(|s| serde_json::from_str::<Value>(&s).unwrap_or(Value::Null));
                let carrier = conn.impersonate("system")?.person_settings();
                let error = |e: String| serde_json::from_str::<Value>(&e).map(|v| v["error_id"].clone()).unwrap_or(Value::Null);
                Ok(json!({ "settings": settings.clone().unwrap_or(Value::Null), "error": settings.err().map(error), "asSystem": carrier.err().map(error) }).to_string())
            }
            // 0.13: explicit transactions and failures of module code (see `tx`)
            #[cfg(feature = "v13")]
            "tx" => tx(conn, &args),
            // 0.13, seats: desk rooms and their keeper (see `seats`)
            #[cfg(feature = "v13")]
            "seats" => seats(conn, &args),
            // the `seat` hook of desk rooms: a note for each change, as the carrier `system`, with
            // what `may-caller` answers in a hook (no person asked: false); a helper is refused,
            // which undoes the seating
            #[cfg(feature = "v13")]
            "onSeat" => {
                if args["seat"] == "helper" {
                    return Err(json!({ "error_id": "example.no_helpers", "description": "desks take no helpers", "params": {} }).to_string());
                }
                let caller = conn.may_caller(args["room"].as_str().unwrap_or_default(), "read")?;
                let title = format!("seat {} {} {}", args["change"].as_str().unwrap_or(""), args["seat"].as_str().unwrap_or(""), args["holder"].as_str().unwrap_or(""));
                note(&conn.impersonate("system")?, &title)?;
                let system = conn.impersonate("system")?;
                let ops = json!([{ "op": "create", "ref": "caller", "types": { "example:Note": { "title": format!("seat hook caller {caller}"), "author": system.me() } } }]);
                system.order(&ops.to_string())?;
                Ok("{}".into())
            }
            // 0.13: an after-delete hook asks, as the carrier `blind` (a test catalog declares it),
            // what stands in the way of the delete it follows; it refuses with the answer when a
            // named holder is a note whose title contains "report"
            #[cfg(feature = "v13")]
            "askOnDelete" => {
                if args["op"]["op"] != "delete" {
                    return Ok("{}".into());
                }
                let id = args["id"].as_str().unwrap_or_default().to_string();
                let answer: Value = serde_json::from_str(&conn.impersonate("blind")?.blockers(&[id])?).map_err(|e| e.to_string())?;
                let title = |x: &str| -> String {
                    let v: Value = conn.get(x).ok().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or(Value::Null);
                    v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).and_then(|p| p["attributes"]["title"].as_str()).unwrap_or("").to_string()
                };
                let report = answer["blockers"].as_array().into_iter().flatten().any(|b| title(b["object"].as_str().unwrap_or_default()).contains("report"));
                if report {
                    return Err(json!({ "error_id": "example.blockers_answer", "description": "what blockers answered", "params": { "answer": answer } }).to_string());
                }
                Ok("{}".into())
            }
            // 0.12: the installed modules, passed on as the kernel answers
            #[cfg(feature = "v12")]
            "modules" => Ok(json!({ "modules": serde_json::from_str::<Value>(&conn.modules()?).map_err(|e| e.to_string())? }).to_string()),
            // 0.12: the time in the tenant's zone (the request passed on as it came)
            #[cfg(feature = "v12")]
            "tenantTime" => conn.tenant_time(&args.to_string()),
            // 0.11: the agent accounts of the module, as its carrier `system` (`carrier: false`:
            // on the caller's own handle)
            #[cfg(feature = "v11")]
            "agent" | "agentCode" | "agentData" => agent(conn, &args),
            // 0.11: a hook or a schedule asks for an agent account (no person asked: refused)
            #[cfg(feature = "v11")]
            "agentHook" | "agentTick" => Ok(json!({ "account": conn.impersonate("system")?.create_agent_account("unasked", "crew/agents")? }).to_string()),
            // 0.10: a QR code as SVG (the request passed on as it came)
            #[cfg(feature = "v10")]
            "qr" => Ok(json!({ "svg": conn.qr(&args.to_string())? }).to_string()),
            // 0.7: the data of an aspect node
            #[cfg(not(feature = "v06"))]
            "aspectData" => conn.aspect_data(args["aspect"].as_str().unwrap_or_default(), args["node"].as_str().unwrap_or_default()),
            // a child written in this order, then the node's data: the order's own write is seen
            #[cfg(not(feature = "v06"))]
            "aspectDataAfterWrite" => {
                let parent = args["parent"].as_str().unwrap_or_default();
                let ops = json!([
                    { "op": "create", "ref": "c", "types": { "example:Note": { "title": "written in the order", "status": "open" } } },
                    { "op": "link", "reference": "example:Note.parent", "from": "c", "to": parent }
                ]);
                conn.order(&ops.to_string())?;
                conn.aspect_data(args["aspect"].as_str().unwrap_or_default(), &format!("o:{parent}"))
            }
            "callStore" => conn.call("example:storeUpload", &json!({ "upload": args["upload"] }).to_string()),
            // a hook that finds an upload handle anywhere in its parameters tries it as the carrier
            "grabUpload" => {
                fn find(v: &Value) -> Option<String> {
                    match v {
                        Value::String(s) if s.starts_with("upl_") => Some(s.clone()),
                        Value::Array(a) => a.iter().find_map(find),
                        Value::Object(o) => o.values().find_map(find),
                        _ => None,
                    }
                }
                let Some(handle) = find(&args) else { return Ok("{}".into()) };
                let sys = conn.impersonate("system")?;
                let ops = json!([
                    { "op": "create", "ref": "d", "room": "example", "types": { "example:Doc": { "name": "grabbed" } } },
                    { "op": "content", "id": "d", "mediaType": "application/pdf", "filename": "grabbed.pdf", "upload": handle }
                ]);
                sys.order(&ops.to_string())?;
                Ok("{}".into())
            }
            "stampMe" => {
                note(conn, "stamp me")?;
                Ok("{}".into())
            }
            // "first" and, when given, "second" as two order() calls; with "refuse" an own error
            // when the first one reports conflicts (values unique per room taken already)
            "uniqueProbe" => {
                let parse = |r: String| serde_json::from_str::<Value>(&r).map_err(|e| e.to_string());
                let first = parse(conn.order(&args["first"].to_string())?)?;
                let taken = first["conflicts"].as_array().is_some_and(|c| !c.is_empty());
                if taken && args["refuse"] == true {
                    return Err(json!({ "error_id": "example.duplicate", "description": "the value is taken in this room", "params": {}, "status": 409 }).to_string());
                }
                let second = if args["second"].is_array() { parse(conn.order(&args["second"].to_string())?)? } else { Value::Null };
                Ok(json!({ "first": first, "second": second }).to_string())
            }
            // as the carrier: two notes, the second linked below the first (the caller may read neither)
            "stampLinked" => {
                let sys = conn.impersonate("system")?;
                let ops = json!([
                    { "op": "create", "ref": "a", "types": { "example:Note": { "title": "linked parent", "author": sys.me() } } },
                    { "op": "create", "ref": "b", "types": { "example:Note": { "title": "linked child", "author": sys.me() } } },
                    { "op": "link", "reference": "example:Note.parent", "from": "b", "to": "a" }
                ]);
                sys.order(&ops.to_string())?;
                Ok("{}".into())
            }
            // lifecycle hook (activate, upgrade): the templates the module needs, found by
            // purpose; one that exists is left as it is (a user may have changed it), a missing
            // one comes back. The last run is noted with its versions (purpose `setup-log`). A
            // template with purpose `refuse` makes it fail (tests: a failing hook refuses the
            // activation or sync as a whole).
            // lifecycle hook in a test catalog, after `setup`: two sections; the second fails
            // while a template with purpose `fail-section` exists
            "sectionsThenFail" => {
                if !args["reports"].is_null() {
                    return Err(json!({ "error_id": "example.reports_seen", "description": "the kernel's reports reached module code", "params": {} }).to_string());
                }
                let raw = conn.query("example:Template", &json!({ "purpose": "fail-section" }).to_string())?;
                let fail = serde_json::from_str::<Value>(&raw).map_err(|e| e.to_string())?.as_array().is_some_and(|a| !a.is_empty());
                match args["section"].as_u64() {
                    None => Ok(json!({ "more": true, "state": 1 }).to_string()),
                    Some(_) if fail => Err(json!({ "error_id": "example.section_failed", "description": "a template asks the second section to fail", "params": {} }).to_string()),
                    Some(_) => Ok("{}".into()),
                }
            }
            "setup" => {
                // the reports the kernel carries between sections are its own
                if !args["reports"].is_null() {
                    return Err(json!({ "error_id": "example.reports_seen", "description": "the kernel's reports reached module code", "params": {} }).to_string());
                }
                let on = args["on"].as_str().unwrap_or_default();
                if on != "activate" && on != "upgrade" {
                    return Err(json!({ "error_id": "example.hook_only", "description": "setup runs as a lifecycle hook", "params": {} }).to_string());
                }
                let find = |purpose: &str| -> Result<Vec<Value>, String> {
                    let raw = conn.query("example:Template", &json!({ "purpose": purpose }).to_string())?;
                    Ok(serde_json::from_str::<Value>(&raw).map_err(|e| e.to_string())?.as_array().cloned().unwrap_or_default())
                };
                if !find("refuse")?.is_empty() {
                    return Err(json!({ "error_id": "example.setup_refused", "description": "a template asks setup to refuse", "params": {} }).to_string());
                }
                let mut ops = vec![];
                for (purpose, title) in [("welcome", "Welcome"), ("guide", "How to use the example")] {
                    if find(purpose)?.is_empty() {
                        ops.push(json!({ "op": "create", "ref": purpose, "types": { "example:Template": { "purpose": purpose, "title": title } } }));
                    }
                }
                // a label asked for by a template (the carrier may create labels only under a condition)
                if let Some(code) = find("label-probe")?.first().and_then(|t| {
                    t["parts"].as_array()?.iter().find(|p| p["type"] == "example:Template")?["attributes"]["title"].as_str().map(str::to_string)
                }) {
                    ops.push(json!({ "op": "create", "ref": "probe", "types": { "example:Label": { "code": code } } }));
                }
                // 0.13, a room kind given later: a template with purpose `desk-kind` names (title) a
                // room the carrier `desk` made without a kind; the hook gives it the kind as `desk`,
                // but passes over a protected room (asked with `room-protection` first) and notes it
                // (purpose `desk-kind-skipped`) for `seats` with action `catchUp` to do later
                #[cfg(feature = "v13")]
                for t in find("desk-kind")? {
                    let (Some(id), Some(room)) = (t["id"].as_str(), template_title(&t)) else { continue };
                    let desk = conn.impersonate("desk")?;
                    if desk_room_protected(&desk, &room)? {
                        ops.push(json!({ "op": "update", "id": id, "types": { "example:Template": { "purpose": "desk-kind-skipped" } } }));
                    } else {
                        desk.order(&desk_kind(&room).to_string())?;
                        ops.push(json!({ "op": "delete", "id": id }));
                    }
                }
                // one with purpose `desk-kind-force` without asking first (tests: the protection
                // refuses the hook)
                #[cfg(feature = "v13")]
                for t in find("desk-kind-force")? {
                    let Some(room) = template_title(&t) else { continue };
                    conn.impersonate("desk")?.order(&desk_kind(&room).to_string())?;
                }
                let log = format!("{on} {} -> {}", args["from"].as_str().unwrap_or("-"), args["to"].as_str().or(args["version"].as_str()).unwrap_or("-"));
                match find("setup-log")?.first().and_then(|n| n["id"].as_str().map(str::to_string)) {
                    Some(id) => ops.push(json!({ "op": "update", "id": id, "types": { "example:Template": { "title": log } } })),
                    None => ops.push(json!({ "op": "create", "ref": "log", "types": { "example:Template": { "purpose": "setup-log", "title": log } } })),
                }
                // in sections: a template with purpose `sections` asks for as many calls as its
                // title says; each call notes its section and hands the next one on in `state`
                let sections = find("sections")?.first().and_then(|t| {
                    t["parts"].as_array()?.iter().find(|p| p["type"] == "example:Template")?["attributes"]["title"].as_str()?.parse::<u64>().ok()
                });
                // a template with purpose `report` (or, at activation, a version with `report` in
                // it) asks for a `report` in the answer: what this call set up and the section it
                // ran as; with title `big` one larger than the kernel keeps, with title `early` one
                // in the answers with `more` only
                let title = find("report")?.first().map(|t| {
                    t["parts"]
                        .as_array()
                        .and_then(|p| p.iter().find(|p| p["type"] == "example:Template"))
                        .and_then(|p| p["attributes"]["title"].as_str())
                        .unwrap_or_default()
                        .to_string()
                });
                let title = title.or_else(|| args["version"].as_str().filter(|v| v.contains("report")).map(|_| String::new()));
                let report = title.as_ref().map(|title| {
                    let created = ops.iter().filter(|o| o["op"] == "create").count();
                    let section = args["state"].as_u64().unwrap_or(0);
                    if title == "big" {
                        json!({ "on": on, "pad": "x".repeat(20 * 1024) })
                    } else {
                        json!({ "on": on, "created": created, "section": section })
                    }
                });
                conn.order(&Value::Array(ops).to_string())?;
                if let Some(n) = sections {
                    let state = args["state"].as_u64().unwrap_or(0);
                    let note = json!([{ "op": "create", "types": { "example:Template": { "purpose": "section-log", "title": format!("section {state} of {n}") } } }]);
                    conn.order(&note.to_string())?;
                    if state + 1 < n {
                        return Ok(json!({ "more": true, "state": state + 1, "report": report }).to_string());
                    }
                }
                Ok(match report {
                    Some(r) if title.as_deref() != Some("early") => json!({ "report": r }).to_string(),
                    _ => "{}".into(),
                })
            }
            "stampDenied" => {
                let sys = conn.impersonate("example:system")?;
                Ok(json!({ "as": sys.me() }).to_string())
            }
            "callGreet" => conn.call("example:greet", &json!({ "name": "nested" }).to_string()),
            "echo" => Ok(json!({ "params": args, "me": conn.me() }).to_string()),
            "callAny" => conn.call(args["op"].as_str().unwrap_or_default(), &args["params"].to_string()),
            // each step in turn: a call (`op`, `params`) or an order of this frame (`order`)
            "steps" => {
                let mut out = vec![];
                for s in args["steps"].as_array().cloned().unwrap_or_default() {
                    let r = if s["order"].is_null() {
                        conn.call(s["op"].as_str().unwrap_or_default(), &s["params"].to_string())?
                    } else {
                        conn.order(&s["order"].to_string())?
                    };
                    out.push(serde_json::from_str::<Value>(&r).unwrap_or(Value::Null));
                }
                Ok(json!({ "results": out }).to_string())
            }
            // as the module's carrier, calls the operation it is given (`op`, `params`)
            "callAsSystem" => conn.impersonate("system")?.call(args["op"].as_str().unwrap_or_default(), &args["params"].to_string()),
            // a pane provider (kernel tests, module `panes`): a snapshot and the input it got
            "paneShow" => Ok(json!({ "text": format!("pane of {}", args["agent"].as_str().unwrap_or_default()), "object": args["object"], "me": conn.me() }).to_string()),
            "paneKeys" => Ok(json!({ "sent": args["keys"], "enter": args["enter"], "agent": args["agent"], "object": args["object"], "me": conn.me() }).to_string()),
            // data source: reading works; with `write: true` it tries to write and is refused
            "noteData" => {
                if args["write"].as_bool() == Some(true) {
                    note(conn, "written by a data source")?;
                }
                Ok(json!({ "me": conn.me(), "read": true }).to_string())
            }
            // the view provider of example:Note (a data source): for a page of notes, the title of
            // the note above each and the number of notes below it, read with the rights of whoever
            // looks; a note above that the caller may not read stays out. Titles with "provider
            // spins", "provider writes", "provider refuses" or "provider leaks" make it misbehave
            // (kernel tests).
            "describeNote" => {
                let objects = args["objects"].as_array().cloned().unwrap_or_default();
                let titles: Vec<String> = objects.iter().filter_map(|o| o["values"]["title"].as_str().map(str::to_string)).collect();
                let asked = |what: &str| titles.iter().any(|t| t.contains(what));
                if asked("provider spins") {
                    #[allow(clippy::empty_loop)]
                    loop {}
                }
                if asked("provider writes") {
                    note(conn, "written by a view provider")?;
                }
                if asked("provider refuses") {
                    return Err(json!({ "error_id": "example.provider_refused", "description": "asked to refuse", "params": {} }).to_string());
                }
                let title_of = |v: &Value| v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).and_then(|p| p["attributes"]["title"].as_str()).map(str::to_string);
                // each note above is read once per page
                let mut above: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
                let mut out = serde_json::Map::new();
                for o in &objects {
                    let id = o["id"].as_str().unwrap_or_default();
                    let Ok(raw) = conn.get(id) else { continue };
                    let me: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                    let parent = me["references"]["parent"].as_array().and_then(|a| a.first()).and_then(Value::as_str).map(str::to_string);
                    let parent_title = parent.and_then(|p| {
                        above.entry(p.clone()).or_insert_with(|| conn.get(&p).ok().and_then(|raw| serde_json::from_str::<Value>(&raw).ok()).and_then(|v| title_of(&v))).clone()
                    });
                    let children = me["references"]["children"].as_array().map(|a| a.len()).unwrap_or(0);
                    let mut values = json!({ "hasParent": if parent_title.is_some() { "yes" } else { "no" }, "children": children });
                    let mut fields = vec![];
                    if let Some(t) = &parent_title {
                        values["parentTitle"] = json!(t);
                        fields.push(json!({ "key": "parent", "value": t }));
                    }
                    fields.push(json!({ "key": "children", "value": children }));
                    out.insert(id.to_string(), json!({ "values": values, "fields": fields }));
                }
                // an object it was not given (the note above): the kernel refuses the whole answer
                if asked("provider leaks") {
                    for v in above.keys() {
                        out.insert(v.clone(), json!({ "values": { "title": "leaked" } }));
                    }
                }
                Ok(json!({ "objects": out }).to_string())
            }
            // a data source calling a writing operation: the callee inherits the read-only handle
            "sourceCallsWriter" => conn.call("example:addNote", &json!({ "title": "via a data source" }).to_string()),
            // an ordinary operation calling the data source (which still may not write)
            "callNoteData" => conn.call("example:noteData", &json!({ "write": true }).to_string()),
            // a create hook bound by a test catalog: during a clone (`clonedFrom` set) of an
            // object whose title or name says "hookreport <phase>", it refuses in that phase
            // with what it got
            "hookReport" => {
                // a commit hook gets no `op`: it reads the object
                let read = match args["op"].is_object() {
                    true => Value::Null,
                    false => conn.get(args["id"].as_str().unwrap_or_default()).ok().and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null),
                };
                let in_parts = read["parts"]
                    .as_array()
                    .and_then(|ps| ps.iter().find_map(|p| p["attributes"]["title"].as_str().or(p["attributes"]["name"].as_str())));
                let label = ["example:Note", "example:Doc"]
                    .iter()
                    .find_map(|t| args["op"]["types"][*t]["title"].as_str().or(args["op"]["types"][*t]["name"].as_str()))
                    .or(in_parts)
                    .unwrap_or("");
                let phase = args["phase"].as_str().unwrap_or("");
                if args["clonedFrom"].is_string() && label.contains(&format!("hookreport {phase}")) {
                    return Err(json!({ "error_id": "example.hook_report", "description": "what the hook got", "params": args }).to_string());
                }
                Ok("{}".into())
            }
            "checkNote" => {
                let title = args["op"]["types"]["example:Note"]["title"].as_str().unwrap_or("");
                if title.contains("forbidden") {
                    return Err(json!({ "error_id": "example.forbidden_title", "description": "titles must not contain 'forbidden'", "params": { "title": title } }).to_string());
                }
                // hooks get read-only handles: writing must fail
                if title.contains("hookwrite") {
                    return match conn.order("[]") {
                        Ok(_) => Err("hook could write".into()),
                        Err(e) => Err(e),
                    };
                }
                Ok("{}".into())
            }
            "tick" => {
                let id = note(conn, &format!("tick {}", args["scheduled"].as_str().unwrap_or("")))?;
                Ok(json!({ "id": id }).to_string())
            }
            // generators of this module, passed through: {"action": "create" | "update" | "remove" | "list", ...}
            "gen" => conn.generator(&params),
            // an error with the status the caller asks for (400, 404, 409, 422) and a hint
            "refuse" => Err(json!({ "error_id": "example.refused", "description": "refused on request", "params": {}, "hint": "ask without refusing",
                                    "status": args["status"].as_u64().unwrap_or(400) }).to_string()),
            // the parameters are handed to order() unchanged: a list, or {"ops", "expectVersions"}
            // with "first": that list runs before (it locks its objects in this order)
            "orderRaw" => {
                if args["first"].is_array() {
                    conn.order(&args["first"].to_string())?;
                }
                conn.order(&args["order"].to_string())
            }
            // runs "order" as the module's carrier
            "orderAsSystem" => conn.impersonate("system")?.order(&args["order"].to_string()),
            // hook after a detach of `agents:Archived`: the carrier deletes the object the
            // document's title names after `lift:` (an assignment, say)
            "liftBlock" => {
                if args["op"]["op"] != "detach" {
                    return Ok("{}".into());
                }
                let v: Value = serde_json::from_str(&conn.get(args["id"].as_str().unwrap_or_default())?).map_err(|e| e.to_string())?;
                let title = v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "agents:Doc")).and_then(|p| p["attributes"]["title"].as_str()).unwrap_or("").to_string();
                if let Some(target) = title.strip_prefix("lift:") {
                    conn.impersonate("system")?.order(&json!([{ "op": "delete", "id": target }]).to_string())?;
                }
                Ok("{}".into())
            }
            // the ids of the notes the carrier finds (one page)
            "queryAsSystem" => {
                let sys = conn.impersonate("system")?;
                let f = json!({ "where": args["where"].as_str().unwrap_or("title != ''"), "limit": 500 });
                let page: Value = serde_json::from_str(&sys.query("example:Note", &f.to_string())?).map_err(|e| e.to_string())?;
                let ids: Vec<Value> = page["items"].as_array().cloned().unwrap_or_default().iter().map(|o| o["id"].clone()).collect();
                Ok(json!({ "ids": ids }).to_string())
            }
            // runs "order" and goes on when it fails: the kernel still aborts the whole order
            "orderIgnore" => {
                if args["first"].is_array() {
                    conn.order(&args["first"].to_string())?;
                }
                let first = conn.order(&args["order"].to_string());
                Ok(json!({ "ignored": first.err() }).to_string())
            }
            "crash" => {
                note(conn, "written before the crash")?;
                panic!("deliberate crash");
            }
            // after-update hook: when a note becomes done, stamp it and write a log note, in the
            // same order; titles with "loop" write on every update (ends at the depth limit),
            // titles with "fail" make the hook fail (the whole order is rolled back)
            "onUpdate" => {
                let id = args["id"].as_str().unwrap_or_default().to_string();
                let note: Value = serde_json::from_str(&conn.get(&id)?).map_err(|e| e.to_string())?;
                let part = note["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).cloned().unwrap_or(Value::Null);
                let attrs = &part["attributes"];
                let title = attrs["title"].as_str().unwrap_or("");
                // titles with "spin hook" run into the order's deadline inside the hook
                #[allow(clippy::empty_loop)]
                if title.contains("spin hook") {
                    loop {}
                }
                if let Some(room) = title.strip_prefix("usher seat ") {
                    let ops = json!([{ "op": "seat", "room": room, "seat": "keeper", "holder": conn.me() }]);
                    return conn.impersonate("usher")?.order(&ops.to_string()).map(|_| "{}".into());
                }
                if title.contains("fail") {
                    return Err(json!({ "error_id": "example.after_failed", "description": "after hook failed", "params": {} }).to_string());
                }
                if title.contains("loop") {
                    let ops = json!([{ "op": "update", "id": id, "types": { "example:Note": { "author": format!("{}x", attrs["author"].as_str().unwrap_or("")) } } }]);
                    conn.order(&ops.to_string())?;
                    return Ok("{}".into());
                }
                if attrs["status"] == "done" && attrs["doneAt"].is_null() {
                    let ops = json!([
                        { "op": "update", "id": id, "types": { "example:Note": { "doneAt": "2026-01-01T00:00:00Z" } } },
                        { "op": "create", "ref": "log", "types": { "example:Note": { "title": format!("log: {title} done"), "author": conn.me() } } }
                    ]);
                    conn.order(&ops.to_string())?;
                }
                Ok("{}".into())
            }
            // a query passed through: {"filter": {...}}; answers the host's result or its error
            "rawQuery" => {
                let raw = conn.query("example:Note", &args["filter"].to_string())?;
                let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                Ok(json!({ "result": v }).to_string())
            }
            // all open notes due before a time, read page by page through the filter expression
            "findOpen" => {
                let mut after = Value::Null;
                let mut ids = vec![];
                let mut pages = 0;
                loop {
                    let f = json!({ "where": args["where"].as_str().unwrap_or("status = 'open'"), "after": after, "limit": args["limit"].as_i64().unwrap_or(100) });
                    let page: Value = serde_json::from_str(&conn.query("example:Note", &f.to_string())?).map_err(|e| e.to_string())?;
                    pages += 1;
                    for o in page["items"].as_array().cloned().unwrap_or_default() {
                        ids.push(o["id"].clone());
                    }
                    if page["next"].is_null() {
                        break;
                    }
                    after = page["next"].clone();
                }
                Ok(json!({ "count": ids.len(), "pages": pages, "ids": ids }).to_string())
            }
            // the reference ends of a note, from get and from ends
            "refs" => {
                let id = args["id"].as_str().unwrap_or_default();
                let v: Value = serde_json::from_str(&conn.get(id)?).map_err(|e| e.to_string())?;
                let children: Value = serde_json::from_str(&conn.ends(id, "children", 0, 500)?).map_err(|e| e.to_string())?;
                Ok(json!({ "references": v["references"], "children": children }).to_string())
            }
            // filter hooks: a note entered or left `@done`; content and text hooks of documents;
            // each writes a log note naming what happened
            "onEnter" | "onLeave" | "onContent" | "onSummary" => {
                let what = match op.as_str() { "onEnter" => "enter", "onLeave" => "leave", "onContent" => "content", _ => "summary" };
                // hooks write into the order of their trigger: local names must be unique there
                let id = args["id"].as_str().unwrap_or_default();
                // a document named "refusesave …" (or "refusefound …") refuses every new content
                if what == "content" {
                    let v: Value = serde_json::from_str(&conn.get(id)?).map_err(|e| e.to_string())?;
                    let name = v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Doc")).and_then(|p| p["attributes"]["name"].as_str()).unwrap_or("");
                    if name.starts_with("refusesave") {
                        return Err(json!({ "error_id": "example.save_refused", "description": "this document takes no new content", "params": {} }).to_string());
                    }
                    // "refusefound …": refused with object.not_found about another object
                    if name.starts_with("refusefound") {
                        let other = "00000000-0000-4000-8000-000000000001";
                        return Err(json!({ "error_id": "object.not_found", "description": "object not found", "params": { "id": other }, "status": 404 }).to_string());
                    }
                }
                let mut ops = vec![json!({ "op": "create", "ref": format!("{what}-{id}"), "types": { "example:Note": { "title": format!("{what} {id}"), "author": conn.me() } } })];
                // a leave caused by a delete carries the state before it
                if args["deleted"] == true {
                    let old = args["old"]["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).map(|p| p["attributes"]["title"].clone()).unwrap_or(Value::Null);
                    // the references it had (here: its parent), as `get` showed them
                    let parents = args["old"]["references"]["parent"].as_array().map(|a| a.len()).unwrap_or(0);
                    ops.push(json!({ "op": "create", "ref": format!("old-{id}"), "types": { "example:Note": { "title": format!("old {id} {} parents {parents}", old.as_str().unwrap_or("?")), "author": conn.me() } } }));
                    // a note titled "cascade …" takes its children with it: they point at it
                    if old.as_str().is_some_and(|t| t.starts_with("cascade")) {
                        for c in args["old"]["references"]["children"].as_array().into_iter().flatten() {
                            ops.push(json!({ "op": "delete", "id": c }));
                        }
                    }
                }
                conn.order(&Value::Array(ops).to_string())?;
                Ok("{}".into())
            }
            // hooks on references: a link at `parent` (or an unlink at `children`) of a note whose
            // title contains "linkhook" writes a log note naming end and other object
            // after create of a document: an attach (op.op = "attach") named "attachlog" leaves a note
            "onAttached" => {
                let title = args["op"]["types"]["example:Doc"]["name"].as_str().unwrap_or("");
                if args["op"]["op"] == "attach" && title.contains("attachlog") {
                    let t = format!("attached {} {}", args["id"].as_str().unwrap_or(""), args["op"]["id"].as_str().unwrap_or(""));
                    let ops = json!([{ "op": "create", "types": { "example:Note": { "title": t, "author": conn.me() } } }]);
                    conn.order(&ops.to_string())?;
                }
                Ok("{}".into())
            }
            // after the delete of a note titled "release …": the note is read as it was, and its
            // children let go of it (they point at it, so the delete would be refused otherwise)
            "releaseChildren" => {
                // a detach of the note type runs delete hooks too: the object stays
                if args["op"]["op"] == "detach" {
                    return Ok("{}".into());
                }
                let id = args["id"].as_str().unwrap_or_default();
                // a note the same order created is not read after its delete
                let v: Value = match conn.get(id) {
                    Ok(v) => serde_json::from_str(&v).map_err(|e| e.to_string())?,
                    Err(e) if e.contains("object.not_found") => return Ok("{}".into()),
                    Err(e) => return Err(e),
                };
                if v["deleted"] != true {
                    return Err(format!("a deleted note read without `deleted`: {v}"));
                }
                let title = v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).and_then(|p| p["attributes"]["title"].as_str()).unwrap_or("");
                if !title.starts_with("release") {
                    return Ok("{}".into());
                }
                let children: Value = serde_json::from_str(&conn.ends(id, "children", 0, 500)?).map_err(|e| e.to_string())?;
                let n = |x: &Value| x.as_array().map(|a| a.len()).unwrap_or(0);
                if n(&children) != n(&v["references"]["children"]) {
                    return Err(format!("ends and get disagree: {children} {}", v["references"]));
                }
                let ops: Vec<Value> = children.as_array().into_iter().flatten().map(|c| json!({ "op": "unlink", "id": c, "end": "parent", "target": id })).collect();
                if !ops.is_empty() {
                    conn.order(&Value::Array(ops).to_string())?;
                }
                Ok("{}".into())
            }
            // before delete of the note part: a detach of a note titled "nodetach" is refused
            "onNoteDelete" => {
                if args["op"]["op"] != "detach" {
                    return Ok("{}".into());
                }
                let id = args["id"].as_str().unwrap_or_default();
                let v: Value = serde_json::from_str(&conn.get(id)?).map_err(|e| e.to_string())?;
                let title = v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).and_then(|p| p["attributes"]["title"].as_str()).unwrap_or("").to_string();
                if title.contains("nodetach") {
                    return Err(json!({ "error_id": "example.no_detach", "description": "this note must stay attached", "params": { "type": args["type"] } }).to_string());
                }
                Ok("{}".into())
            }
            // before delete of a document: a detach of another type must not reach it
            "onDocDelete" => {
                if args["op"]["op"] == "detach" && args["op"]["type"] != "example:Doc" {
                    return Err(json!({ "error_id": "example.wrong_hook", "description": "the document hook ran for another type's detach", "params": {} }).to_string());
                }
                Ok("{}".into())
            }
            "onLink" => {
                let id = args["id"].as_str().unwrap_or_default();
                let v: Value = serde_json::from_str(&conn.get(id)?).map_err(|e| e.to_string())?;
                let title = v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).and_then(|p| p["attributes"]["title"].as_str()).unwrap_or("").to_string();
                if title.contains("linkhook") {
                    let t = format!("{} {} {} {}", args["on"].as_str().unwrap_or(""), args["end"].as_str().unwrap_or(""), id, args["other"].as_str().unwrap_or(""));
                    let ops = json!([{ "op": "create", "types": { "example:Note": { "title": t, "author": conn.me() } } }]);
                    conn.order(&ops.to_string())?;
                }
                Ok("{}".into())
            }
            // phase commit: sees the end state of the order; a note titled "needsparent" must have a
            // parent by then, a note titled "veto" refuses the order
            "checkAtEnd" => {
                let id = args["id"].as_str().unwrap_or_default();
                let Ok(raw) = conn.get(id) else { return Ok("{}".into()) };
                let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                let title = v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).and_then(|p| p["attributes"]["title"].as_str()).unwrap_or("").to_string();
                if title.contains("veto") {
                    return Err(json!({ "error_id": "example.veto", "description": "the note vetoes the order", "params": {} }).to_string());
                }
                if title.contains("needsparent") && v["references"]["parent"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
                    return Err(json!({ "error_id": "example.no_parent", "description": "the note needs a parent at the end of the order", "params": {} }).to_string());
                }
                // the events that triggered the hook for this object in the order, reported back
                if title.contains("whytriggered") {
                    let ons: Vec<Value> = args["triggers"].as_array().map(|t| t.iter().map(|x| x["on"].clone()).collect()).unwrap_or_default();
                    return Err(json!({ "error_id": "example.triggers", "description": "the triggers of the commit hook", "params": { "on": ons } }).to_string());
                }
                // read-only: writing must fail
                if title.contains("commitwrite") {
                    return match conn.order("[]") {
                        Ok(_) => Err("commit hook could write".into()),
                        Err(e) => Err(e),
                    };
                }
                Ok("{}".into())
            }
            // phase transaction: once at the end of the order, with the list of the changed
            // objects of the hook's type and their kinds of change; reads as the module's
            // carrier, only reads, and may refuse. An object whose title or name (or the name of
            // a document that is part of it) says "txrefuse" refuses, "txreport" reports what the
            // hook got, "txwrite" tries to write.
            "txCheck" => {
                let changed = args["changed"].as_array().cloned().unwrap_or_default();
                let label = |v: &Value| {
                    v["parts"]
                        .as_array()
                        .and_then(|ps| ps.iter().find_map(|p| p["attributes"]["title"].as_str().or(p["attributes"]["name"].as_str())))
                        .unwrap_or("")
                        .to_string()
                };
                for c in &changed {
                    let id = c["id"].as_str().unwrap_or_default();
                    let Ok(raw) = conn.get(id) else { continue };
                    let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                    let mut marks = vec![label(&v)];
                    for d in v["references"]["docs"].as_array().cloned().unwrap_or_default() {
                        if let Ok(raw) = conn.get(d.as_str().unwrap_or_default()) {
                            marks.push(label(&serde_json::from_str(&raw).map_err(|e| e.to_string())?));
                        }
                    }
                    let has = |m: &str| marks.iter().any(|x| x.contains(m));
                    if has("txrefuse") {
                        return Err(json!({ "error_id": "example.tx_refused", "description": "the object refuses the transaction", "params": { "kinds": c["kinds"] } }).to_string());
                    }
                    // an object the order deleted, read as it was before (a module with
                    // `minKernel` 0.13.0-beta.2 or later)
                    if has("txgone") && v["deleted"] == true {
                        let params = json!({ "id": id, "kinds": c["kinds"], "deleted": v["deleted"], "parts": v["parts"], "references": v["references"] });
                        return Err(json!({ "error_id": "example.tx_gone", "description": "the transaction hook read the deleted object", "params": params }).to_string());
                    }
                    if has("txreport") {
                        let params = json!({ "type": args["type"], "changed": changed, "page": args["page"], "pages": args["pages"], "me": conn.me(), "frozen": v["frozen"], "deleted": v["deleted"] });
                        return Err(json!({ "error_id": "example.tx_report", "description": "what the transaction hook got", "params": params }).to_string());
                    }
                    // what stands in the way of deleting the object now, as the hook sees the
                    // end state
                    #[cfg(feature = "v13")]
                    if has("txblockers") {
                        let answer = match conn.blockers(&[id.to_string()]) {
                            Ok(b) => serde_json::from_str::<Value>(&b).unwrap_or(Value::Null),
                            Err(e) => json!({ "error": serde_json::from_str::<Value>(&e).unwrap_or(Value::String(e)) }),
                        };
                        return Err(json!({ "error_id": "example.tx_blockers", "description": "what blockers answered in the transaction hook", "params": { "answer": answer } }).to_string());
                    }
                    if has("txwrite") {
                        return match conn.order("[]") {
                            Ok(_) => Err("transaction hook could write".into()),
                            Err(e) => Err(e),
                        };
                    }
                }
                Ok("{}".into())
            }
            // a transaction hook that computes for 30 ms (it needs that much of its budget)
            "txBusy" => {
                let t = std::time::Instant::now();
                let mut n: u64 = 0;
                while t.elapsed() < std::time::Duration::from_millis(30) {
                    n = n.wrapping_add(1);
                }
                Ok(json!({ "spun": n > 0 }).to_string())
            }
            // what one frame reads before and after it writes, and what the person reads after
            // the carrier read the same (a test catalog declares it with `impersonates: system`):
            // the reads of a frame are kept only until it writes, and the rights of each handle
            // still hold on them
            "cacheProbe" => {
                let title = |r: Result<String, String>| -> Value {
                    match r {
                        Ok(raw) => serde_json::from_str::<Value>(&raw).ok().and_then(|v| {
                            v["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Note")).map(|p| p["attributes"]["title"].clone())
                        }).unwrap_or(Value::Null),
                        Err(_) => Value::Null,
                    }
                };
                let (a, b) = (args["visible"].as_str().unwrap_or_default(), args["hidden"].as_str().unwrap_or_default());
                let ends = |c: &Connection| c.ends(a, "children", 0, 500).ok().and_then(|r| serde_json::from_str::<Value>(&r).ok()).unwrap_or(Value::Null);
                let before = title(conn.get(a));
                let children_before = ends(conn);
                let sys = conn.impersonate("system")?;
                let system_reads = title(sys.get(b));
                let person_reads = title(conn.get(b));
                let person_queries = conn.query("example:Note", &json!({ "where": "title != ''", "limit": 500 }).to_string()).map(|r| r.contains(b)).unwrap_or(false);
                let again = title(conn.get(a));
                sys.order(&json!([
                    { "op": "update", "id": a, "types": { "example:Note": { "title": "changed in the frame" } } },
                    { "op": "create", "ref": "c", "room": "example", "types": { "example:Note": { "title": "child of the frame" } } },
                    { "op": "link", "reference": "example:Note.parent", "from": "c", "to": a }
                ]).to_string())?;
                let after = title(conn.get(a));
                let children_after = ends(conn);
                // the carrier read the hidden note (a child of `a`): the person's `ends` and the
                // references of its `get` still leave it out
                let refs = |c: &Connection| {
                    c.get(a).ok().and_then(|r| serde_json::from_str::<Value>(&r).ok()).map(|v| v["references"]["children"].clone()).unwrap_or(Value::Null)
                };
                let system_children = sys.ends(a, "children", 0, 500).ok().and_then(|r| serde_json::from_str::<Value>(&r).ok()).unwrap_or(Value::Null);
                let system_refs = refs(&sys);
                let person_children = ends(conn);
                let person_refs = refs(conn);
                // a write by an operation the frame calls, and one by a hook of an order (the
                // test's after-create hook of labels writes the note the label's code names), are
                // seen by the next read
                let _ = title(sys.get(a));
                sys.call("example:cacheWrite", &json!({ "id": a, "title": "changed by a call" }).to_string())?;
                let after_call = title(sys.get(a));
                sys.order(&json!([{ "op": "create", "room": "example", "types": { "example:Label": { "code": a } } }]).to_string())?;
                let after_hook = title(sys.get(a));
                // `blockers`, a write that changes the answer, `blockers` again
                #[cfg(feature = "v13")]
                let (blockers_before, blockers_after) = {
                    let first = sys.blockers(&[a.to_string()])?;
                    let kids: Value = serde_json::from_str(&sys.ends(a, "children", 0, 500)?).map_err(|e| e.to_string())?;
                    let kid = kids.as_array().and_then(|k| k.iter().find(|x| x.as_str() != Some(b))).and_then(|x| x.as_str()).unwrap_or_default().to_string();
                    sys.order(&json!([{ "op": "delete", "id": kid }]).to_string())?;
                    (first, sys.blockers(&[a.to_string()])?)
                };
                #[cfg(not(feature = "v13"))]
                let (blockers_before, blockers_after) = (String::new(), String::new());
                Ok(json!({ "before": before, "again": again, "after": after, "systemReads": system_reads, "personReads": person_reads,
                           "personQueries": person_queries, "childrenBefore": children_before, "childrenAfter": children_after,
                           "systemChildren": system_children, "systemRefs": system_refs, "personChildren": person_children, "personRefs": person_refs,
                           "afterCall": after_call, "afterHook": after_hook,
                           "blockersBefore": blockers_before, "blockersAfter": blockers_after }).to_string())
            }
            // writes a note's title (called by `cacheProbe`)
            // (or, as an after-create hook of a label, the note the label's code names)
            "cacheWrite" => {
                let (id, title) = if args["title"].is_string() {
                    (args["id"].clone(), args["title"].clone())
                } else {
                    let label: Value = serde_json::from_str(&conn.get(args["id"].as_str().unwrap_or_default())?).map_err(|e| e.to_string())?;
                    let code = label["parts"].as_array().and_then(|ps| ps.iter().find(|p| p["type"] == "example:Label")).map(|p| p["attributes"]["code"].clone()).unwrap_or(Value::Null);
                    (code, json!("changed by a hook"))
                };
                conn.order(&json!([{ "op": "update", "id": id, "types": { "example:Note": { "title": title } } }]).to_string())?;
                Ok("{}".into())
            }
            // what hooks of a planning module read (a test catalog binds them, tests/hook_cost.rs):
            // the object and every object its references name
            // one `get` of the object a hook names (or of each object a transaction hook names)
            // and one small query: what a hook of a working type reads
            "costGet" => {
                let mut ids: Vec<String> = args["changed"].as_array().cloned().unwrap_or_default().iter().filter_map(|c| c["id"].as_str().map(str::to_string)).collect();
                if let Some(id) = args["id"].as_str() {
                    ids.push(id.to_string());
                }
                for id in &ids {
                    conn.get(id)?;
                }
                conn.query("example:Pending", &json!({ "where": "title = 'none'", "limit": 10 }).to_string())?;
                Ok(json!({ "read": ids.len() }).to_string())
            }
            "costRead" => {
                let id = args["id"].as_str().unwrap_or_default();
                let v: Value = match conn.get(id) {
                    Ok(v) => serde_json::from_str(&v).map_err(|e| e.to_string())?,
                    Err(e) if e.contains("object.not_found") => return Ok("{}".into()),
                    Err(e) => return Err(e),
                };
                let mut read = 1;
                for ids in v["references"].as_object().cloned().unwrap_or_default().values() {
                    for t in ids.as_array().cloned().unwrap_or_default() {
                        if conn.get(t.as_str().unwrap_or_default()).is_ok() {
                            read += 1;
                        }
                    }
                }
                Ok(json!({ "read": read }).to_string())
            }
            // the whole plan of a dependency (`example:Dep`): its step, the step's plan, every
            // step of the plan and every dependency of each step (`ends`, `get`), then all
            // dependencies with their references again through `query`
            "costPlan" => {
                let from = |r: String| serde_json::from_str::<Value>(&r).map_err(|e| e.to_string());
                let first = |v: &Value, end: &str| v["references"][end][0].as_str().unwrap_or_default().to_string();
                let dep = from(conn.get(args["id"].as_str().unwrap_or_default())?)?;
                let step = from(conn.get(&first(&dep, "step"))?)?;
                let plan = first(&step, "plan");
                let mut read = 0;
                for s in from(conn.ends(&plan, "steps", 0, 500)?)?.as_array().cloned().unwrap_or_default() {
                    for d in from(conn.ends(s.as_str().unwrap_or_default(), "deps", 0, 500)?)?.as_array().cloned().unwrap_or_default() {
                        conn.get(d.as_str().unwrap_or_default())?;
                        read += 1;
                    }
                }
                let mut after = Value::Null;
                let mut queried = 0;
                loop {
                    let f = json!({ "where": "title != ''", "after": after, "limit": 100, "references": true });
                    let page = from(conn.query("example:Dep", &f.to_string())?)?;
                    queried += page["items"].as_array().map(|a| a.len()).unwrap_or(0);
                    if page["next"].is_null() {
                        break;
                    }
                    after = page["next"].clone();
                }
                Ok(json!({ "read": read, "queried": queried }).to_string())
            }
            // a module's "remove step": asks twice what stands in the way of deleting `id`, then
            // deletes what does (the dependencies that need it) and `id` in one order
            #[cfg(feature = "v13")]
            "costRemove" => {
                let id = args["id"].as_str().unwrap_or_default().to_string();
                let first: Value = serde_json::from_str(&conn.blockers(std::slice::from_ref(&id))?).map_err(|e| e.to_string())?;
                conn.blockers(std::slice::from_ref(&id))?;
                let mut gone: Vec<String> = first["blockers"].as_array().cloned().unwrap_or_default().iter().filter_map(|b| b["object"].as_str().map(str::to_string)).collect();
                gone.sort();
                gone.dedup();
                let mut ops: Vec<Value> = gone.iter().map(|o| json!({ "op": "delete", "id": o })).collect();
                ops.push(json!({ "op": "delete", "id": id }));
                conn.order(&Value::Array(ops).to_string())
            }
            // 0.13: `get` with options (`{"ends": [...]}`)
            #[cfg(feature = "v13")]
            "getWith" => {
                // a string is passed on as it is (`""`), anything else as JSON
                let options = match &args["options"] {
                    Value::String(o) => o.clone(),
                    o => o.to_string(),
                };
                conn.get_with(args["id"].as_str().unwrap_or_default(), &options)
            }
            // 0.13: a room's protection, after the order `first` when given (in the same run); with
            // `"as": "system"` both as the module's carrier, and then with `reads`, whether the
            // carrier reads the room object (`get`); with `"readAs": "desk"` the caller's handle
            // runs `first`, then the carrier `desk`, impersonated before, the order `then` and
            // reads the protection;
            // `roomProtectionData` is the same as a data source
            #[cfg(feature = "v13")]
            "roomProtection" | "roomProtectionData" => {
                let room = args["room"].as_str().unwrap_or_default();
                if args["readAs"] == "desk" {
                    let desk = conn.impersonate("desk")?;
                    conn.order(&args["first"].to_string())?;
                    if args["then"].is_array() {
                        desk.order(&args["then"].to_string())?;
                    }
                    return desk.room_protection(room);
                }
                let sys;
                let h = if args["as"] == "system" {
                    sys = conn.impersonate("system")?;
                    &sys
                } else {
                    conn
                };
                if args["first"].is_array() {
                    h.order(&args["first"].to_string())?;
                }
                let p = h.room_protection(room)?;
                if args["as"] == "system" {
                    let p: Value = serde_json::from_str(&p).map_err(|e| e.to_string())?;
                    return Ok(json!({ "protection": p, "reads": h.get(room).is_ok() }).to_string());
                }
                Ok(p)
            }
            // what lies in a room (only what this identity may read), page by page
            "children" => {
                let out = conn.room_children(args["room"].as_str().unwrap_or_default(), args["limit"].as_u64().unwrap_or(100) as u32, args["cursor"].as_str().unwrap_or(""))?;
                Ok(out)
            }
            // may this identity do `art` on object `id`?
            "may" => {
                #[cfg(not(feature = "v10"))]
                let ok = conn.may(args["id"].as_str().unwrap_or_default(), args["art"].as_str().unwrap_or("read"))?;
                // 0.10: with the fallback room of create@ns:Type on a model object
                #[cfg(feature = "v10")]
                let ok = conn.may(args["id"].as_str().unwrap_or_default(), args["art"].as_str().unwrap_or("read"), args["fallback"].as_str())?;
                Ok(json!({ "may": ok }).to_string())
            }
            // reading and writing bytes from module code: content, text, upload by handle, a new
            // upload assigned in the same order, a room named by its module name
            "files" => {
                let doc = args["doc"].as_str().unwrap_or_default();
                let rooms: Value = serde_json::from_str(&conn.rooms()?).map_err(|e| e.to_string())?;
                let bytes = conn.content(doc)?;
                let summary = conn.text(doc, "example:summary").unwrap_or_default();
                let mut copy = b"copy:".to_vec();
                copy.extend_from_slice(&bytes);
                let handle = conn.put_upload(&copy)?;
                let back = conn.upload(&handle)?;
                let ops = json!([
                    { "op": "create", "ref": "c", "room": "example", "types": { "example:Doc": { "name": "copy" } } },
                    { "op": "content", "id": "c", "mediaType": "text/plain", "filename": "copy.txt", "upload": handle }
                ]);
                let created: Value = serde_json::from_str(&conn.order(&ops.to_string())?).map_err(|e| e.to_string())?;
                Ok(json!({ "rooms": rooms, "size": bytes.len(), "summary": summary, "back": back.len(), "copy": created["c"] }).to_string())
            }
            "tooBig" => conn.put_upload(&vec![0u8; 16 * 1024 * 1024 + 1]),
            // an upload handed over, then the order fails: nothing of it remains
            "putFail" => {
                let handle = conn.put_upload(b"gone")?;
                Err(format!("failed after {handle}"))
            }
            "spin" => {
                #[allow(clippy::empty_loop)]
                loop {}
            }
            other => Err(format!("unknown operation {other}")),
        }
    }
}

/// One action on the agent accounts of the module (0.11): `create` (`name`, `room`), `code`
/// (`account`, `ttl`), `switch` (`account`, `active`), `revoke`, `info`, `sponsor` (`account`),
/// `setSponsor` (`account`, `sponsor`); as the carrier `system` unless `carrier` is false.
#[cfg(feature = "v11")]
fn agent(conn: &Connection, args: &Value) -> Result<String, String> {
    let sys;
    let h: &Connection = if args["carrier"].as_bool() == Some(false) {
        conn
    } else {
        sys = conn.impersonate("system")?;
        &sys
    };
    let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
    match args["action"].as_str().unwrap_or_default() {
        "create" => Ok(json!({ "account": h.create_agent_account(&s("name"), &s("room"))? }).to_string()),
        "code" => h.issue_redeem_code(&s("account"), args["ttl"].as_u64().unwrap_or(60) as u32),
        "switch" => {
            if args["active"].as_bool() == Some(true) {
                h.activate_account(&s("account"))?;
            } else {
                h.deactivate_account(&s("account"))?;
            }
            Ok("{}".into())
        }
        "revoke" => Ok(json!({ "revoked": h.revoke_tokens(&s("account"))? }).to_string()),
        "info" => h.account_info(&s("account")),
        "sponsor" => Ok(json!({ "sponsor": h.sponsor_of(&s("account"))? }).to_string()),
        "setSponsor" => {
            h.set_sponsor(&s("account"), &s("sponsor"))?;
            Ok("{}".into())
        }
        // a failed call, caught: the order is aborted all the same
        "createCaught" => {
            let first = h.create_agent_account("", &s("room")).err();
            Ok(json!({ "caught": first }).to_string())
        }
        other => Err(format!("unknown agent action {other}")),
    }
}

/// The title of a template (its `example:Template` part), as `find` in `setup` answers it.
#[cfg(feature = "v13")]
fn template_title(t: &Value) -> Option<String> {
    t["parts"].as_array()?.iter().find(|p| p["type"] == "example:Template")?["attributes"]["title"].as_str().map(str::to_string)
}

/// Whether room `room` is protected against writing, asked with `room-protection`.
#[cfg(feature = "v13")]
fn desk_room_protected(h: &Connection, room: &str) -> Result<bool, String> {
    let p: Value = serde_json::from_str(&h.room_protection(room)?).map_err(|e| e.to_string())?;
    Ok(p["protected"] == true)
}

/// The order that gives room `room` the kind `example:desk`.
#[cfg(feature = "v13")]
fn desk_kind(room: &str) -> Value {
    json!([{ "op": "update", "id": room, "types": { "base:Room": { "kind": "example:desk" } } }])
}

/// Desk rooms (0.13, seats), one `action` per call, as the carrier `desk`: `make` (`name`: a room
/// of kind `example:desk` in the module's room `example`), `plain` (`name`: a room there without a
/// kind), `kind` (`room`: give it the kind `example:desk` now, outside a lifecycle hook),
/// `catchUp` (the rooms the upgrade hook passed over as protected, noted as templates with purpose
/// `desk-kind-skipped`: where the protection is gone, the kind now and the note deleted; answers
/// `done` and `still`), `seat` / `unseat` (`room`, `holder`: the keeper, `usher`: as the carrier
/// `usher`, which reads no account; asks first whether the caller may read the room, `may-caller`), `holders` (`room`, `seat`?),
/// `of` (`carrier`), `mayCaller` (`id`, `art`: asked on the caller's own handle).
#[cfg(feature = "v13")]
fn seats(conn: &Connection, args: &Value) -> Result<String, String> {
    let desk = conn.impersonate("desk")?;
    let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
    // the frame calls the operation of a seat with `{room, seat, holder, change}`; tests use `action`
    let action = args["action"].as_str().or(args["change"].as_str()).unwrap_or_default().to_string();
    match action.as_str() {
        "make" => {
            let rooms: Value = serde_json::from_str(&desk.rooms()?).map_err(|e| e.to_string())?;
            let ops = json!([{ "op": "create", "ref": "r", "room": rooms["example"], "types": { "base:Room": { "name": s("name"), "kind": "example:desk" } } }]);
            desk.order(&ops.to_string())
        }
        "plain" => {
            let rooms: Value = serde_json::from_str(&desk.rooms()?).map_err(|e| e.to_string())?;
            let ops = json!([{ "op": "create", "ref": "r", "room": rooms["example"], "types": { "base:Room": { "name": s("name") } } }]);
            desk.order(&ops.to_string())
        }
        "kind" => desk.order(&desk_kind(&s("room")).to_string()),
        "catchUp" => {
            let sys = conn.impersonate("system")?;
            let raw = sys.query("example:Template", &json!({ "purpose": "desk-kind-skipped" }).to_string())?;
            let noted: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let (mut done, mut still) = (vec![], vec![]);
            for t in noted.as_array().cloned().unwrap_or_default() {
                let (Some(id), Some(room)) = (t["id"].as_str(), template_title(&t)) else { continue };
                if desk_room_protected(&desk, &room)? {
                    still.push(room);
                    continue;
                }
                desk.order(&desk_kind(&room).to_string())?;
                sys.order(&json!([{ "op": "delete", "id": id }]).to_string())?;
                done.push(room);
            }
            Ok(json!({ "done": done, "still": still }).to_string())
        }
        "seat" | "unseat" => {
            if !desk.may_caller(&s("room"), "read")? {
                return Err(json!({ "error_id": "example.not_yours", "description": "the caller does not read the room", "params": {} }).to_string());
            }
            let seat = args["seat"].as_str().unwrap_or("keeper");
            let ops = json!([{ "op": action, "room": s("room"), "seat": seat, "holder": s("holder") }]);
            // `usher: true`: as the carrier that reads no account
            if args["usher"] == true { conn.impersonate("usher")?.order(&ops.to_string()) } else { desk.order(&ops.to_string()) }
        }
        "holders" => desk.seat_holders(&s("room"), args["seat"].as_str()),
        "of" => desk.seats_of(&s("carrier")),
        "mayCaller" => Ok(json!({ "may": conn.may_caller(&s("id"), &s("art"))?, "asDesk": desk.may_caller(&s("id"), &s("art"))? }).to_string()),
        other => Err(format!("unknown action {other}")),
    }
}

/// One step with explicit transactions (0.13), on the caller's handle, or as the carrier
/// `system` with `carrier: true`: `begin` (`request`), `write` (`transaction`, a note with
/// `title`, or `title` of the note `id`), `end` (`transaction`, `request`), `rollback`, `lock`
/// (`transaction`, `request`), `endThenSpin`, `ownError` (`order`, `read`, `same`), `list`
/// (`request`), `fail` (`id`, `request`), `may` (`id`, `art`, `options`: `may` and `may-with`), `here` (a note with `title` in the open order, with
/// `transaction` named or not), `loop` (`items` of `{id, title, expect}`: one transaction per
/// object, each error caught and reported, the operation succeeds), `orderThenFail` (a note in
/// the open order, then `fail` on it), `blockers` (what would stand in the way of deleting `ids`;
/// the answer, or the error caught, then a note with `title` in the open order when given; with
/// `link` (`reference`, `from`, `to`) the open order links first),
/// `linkAskDelete` (`reference`, `holder`, `target`: in a transaction of its own, link, ask
/// `blockers` for the target, delete it, end; each answer or error).
#[cfg(feature = "v13")]
fn tx(conn: &Connection, args: &Value) -> Result<String, String> {
    let sys;
    let h: &Connection = if args["carrier"].as_bool() == Some(true) {
        sys = conn.impersonate("system")?;
        &sys
    } else {
        conn
    };
    let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
    let req = |k: &str| if args[k].is_null() { String::new() } else { args[k].to_string() };
    let write = |t: &str, id: &str, title: &str| {
        let ops = if id.is_empty() {
            json!([{ "op": "create", "ref": "n", "types": { "example:Note": { "title": title } } }])
        } else {
            json!([{ "op": "update", "id": id, "types": { "example:Note": { "title": title } } }])
        };
        let mut o = json!({ "ops": ops });
        if !t.is_empty() {
            o["transaction"] = json!(t);
        }
        h.order(&o.to_string())
    };
    match args["action"].as_str().unwrap_or_default() {
        "begin" => h.begin_transaction(&req("request")),
        "write" => write(&s("transaction"), &s("id"), &s("title")),
        "end" => h.end_transaction(&s("transaction"), &req("request")),
        "rollback" => h.rollback_transaction(&s("transaction")),
        "lock" => h.transaction_lock(&s("transaction"), &req("request")),
        // a transaction ended, then the run spins into the order's deadline
        "endThenSpin" => {
            let t: Value = serde_json::from_str(&h.begin_transaction("")?).map_err(|e| e.to_string())?;
            let t = t["id"].as_str().unwrap_or_default().to_string();
            write(&t, "", &s("title"))?;
            h.end_transaction(&t, "")?;
            let open: Value = serde_json::from_str(&h.begin_transaction("")?).map_err(|e| e.to_string())?;
            write(open["id"].as_str().unwrap_or_default(), "", &format!("{}-open", s("title")))?;
            write("", "", &format!("{}-order", s("title")))?;
            #[allow(clippy::empty_loop)]
            loop {}
        }
        // an order that fails, a read after it, then an error of the module's own (or, with
        // `same`, the kernel's error passed on)
        "ownError" => {
            let failed = h.order(&args["order"].to_string()).err().unwrap_or_default();
            let read = h.get(&s("read")).is_ok();
            if args["same"].as_bool() == Some(true) {
                return Err(failed);
            }
            Err(json!({ "error_id": "example.own", "description": "the module's own error", "params": { "read": read }, "status": 422 })
                .to_string())
        }
        "list" => h.transactions(&req("request")),
        "fail" => h.fail(&s("id"), &req("request")),
        "may" => {
            Ok(json!({ "may": h.may(&s("id"), &s("art"), None)?, "mayWith": h.may_with(&s("id"), &s("art"), &req("options"))? })
                .to_string())
        }
        "here" => write(&s("transaction"), "", &s("title")),
        "blockers" => {
            let ids: Vec<String> =
                args["ids"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
            // a link the open order makes first
            if args["link"].is_object() {
                let l = &args["link"];
                h.order(&json!([{ "op": "link", "reference": l["reference"], "from": l["from"], "to": l["to"] }]).to_string())?;
            }
            let answer = match h.blockers(&ids) {
                Ok(b) => serde_json::from_str::<Value>(&b).unwrap_or(Value::Null),
                Err(e) => json!({ "error": serde_json::from_str::<Value>(&e).unwrap_or(Value::String(e)) }),
            };
            let wrote =
                if s("title").is_empty() { Value::Null } else { serde_json::from_str(&write("", "", &s("title"))?).unwrap_or(Value::Null) };
            Ok(json!({ "answer": answer, "wrote": wrote }).to_string())
        }
        // in a transaction of its own: link `holder` to `target` over `reference`, ask what stands
        // in the way of deleting `target`, delete it in the transaction, end it; each answer or
        // error reported
        "linkAskDelete" => {
            let catch = |r: Result<String, String>| match r {
                Ok(v) => serde_json::from_str::<Value>(&v).unwrap_or(Value::Null),
                Err(e) => json!({ "error": serde_json::from_str::<Value>(&e).unwrap_or(Value::String(e)) }),
            };
            let t: Value = serde_json::from_str(&h.begin_transaction("")?).map_err(|e| e.to_string())?;
            let t = t["id"].as_str().unwrap_or_default().to_string();
            let link = json!({ "transaction": t, "ops": [{ "op": "link", "reference": s("reference"), "from": s("holder"), "to": s("target") }] });
            let linked = catch(h.order(&link.to_string()));
            let asked = catch(h.blockers(&[s("target")]));
            let del = json!({ "transaction": t, "ops": [{ "op": "delete", "id": s("target") }] });
            let deleted = catch(h.order(&del.to_string()));
            let ended = catch(h.end_transaction(&t, ""));
            Ok(json!({ "transaction": t, "linked": linked, "asked": asked, "deleted": deleted, "ended": ended }).to_string())
        }
        "loop" => {
            let mut out = vec![];
            for it in args["items"].as_array().cloned().unwrap_or_default() {
                let id = it["id"].as_str().unwrap_or_default().to_string();
                let step = (|| -> Result<Value, String> {
                    let t: Value = serde_json::from_str(&h.begin_transaction("")?).map_err(|e| e.to_string())?;
                    let t = t["id"].as_str().unwrap_or_default().to_string();
                    write(&t, &id, it["title"].as_str().unwrap_or_default())?;
                    let mut expect = serde_json::Map::new();
                    expect.insert(id.clone(), it["expect"].clone());
                    let end = json!({ "expect": expect });
                    h.end_transaction(&t, &end.to_string())?;
                    Ok(json!({ "id": id, "ok": true }))
                })();
                out.push(step.unwrap_or_else(|e| {
                    let e: Value = serde_json::from_str(&e).unwrap_or(Value::String(e));
                    json!({ "id": id, "ok": false, "error": e["error_id"] })
                }));
            }
            Ok(json!({ "results": out }).to_string())
        }
        "orderThenFail" => {
            let created: Value = serde_json::from_str(&write("", "", &s("title"))?).map_err(|e| e.to_string())?;
            let id = created["n"].as_str().unwrap_or_default().to_string();
            let e = h.fail(&id, &req("request")).err();
            Ok(json!({ "id": id, "error": e }).to_string())
        }
        // the open order changes the object, then the transaction tries to use it
        "writeThenUse" => {
            write("", &s("id"), &s("title"))?;
            let t = s("transaction");
            let order = write(&t, &s("id"), &format!("{}-tx", s("title"))).err();
            let lock = h.transaction_lock(&t, &json!({ "objects": [s("id")] }).to_string()).err();
            Ok(json!({ "order": order, "lock": lock }).to_string())
        }
        other => Err(format!("unknown tx action {other}")),
    }
}

export!(Example);

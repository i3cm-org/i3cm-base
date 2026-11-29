//! The next step for every error the kernel reports. Code that knows a more precise step sets
//! its own `hint`; this table fills every error left without one, so no error leaves the
//! kernel without a next step. A build test checks that every error id in the kernel's source
//! has an entry, that API hints name no shell commands and that operator (command line) hints
//! name no HTTP requests.

/// Errors raised only by the operator's command line (`i3cm-server …`); their hints speak of
/// commands, all others of requests and the user interface.
pub const OPERATOR: &[&str] = &["catalog.duplicate_reference", "catalog.duplicate_type", "catalog.format", "catalog.parse", "config.bad_value", "i18n.duplicate", "i18n.lang", "i18n.parse", "purge.not_confirmed", "purge.room_in_use", "purge.carrier_in_use", "module.not_installed", "module.no_sources", "module.development_only"];

/// The table: error id → next step.
pub const HINTS: &[(&str, &str)] = &[
    ("account.drone_fixed", "a drone account stays a drone; create a new account for a person or agent instead"),
    ("account.not_found", "check the account id; list accounts with GET /v1/types/base:Account/objects"),
    ("aspect.bad_group", "group by one of the aspect's declared groupings"),
    ("aspect.bad_node", "open a node the aspect lists; reload the aspect tree"),
    ("aspect.bad_sort", "sort by one of the columns the aspect declares"),
    ("aspect.no_file", "open a file the aspect lists for this object"),
    ("aspect.no_tab", "open one of the tabs the aspect declares"),
    ("aspect.not_droppable", "drop objects only where the aspect accepts them"),
    ("aspect.not_writable", "this aspect is read-only here; edit the object itself"),
    ("aspect.too_many_files", "write fewer files in one request"),
    ("aspect.unknown", "use an aspect of an active module; GET /v1/catalog lists them"),
    ("assignment.not_a_carrier", "assign profiles to accounts, groups or units only"),
    ("assignment.not_found", "list the assignments with GET /v1/assignments"),
    ("attribute.unknown", "use an attribute of the type or one of its supertypes; GET /v1/catalog lists them"),
    ("auth.account_inactive", "ask a tenant administrator to reactivate the account"),
    ("auth.expired_token", "sign in again or ask for a new token"),
    ("auth.invalid_token", "send a valid token as Authorization: Bearer <token>"),
    ("auth.missing_token", "send a token as Authorization: Bearer <token>"),
    ("auth.revoked_token", "this token was revoked; ask for a new one"),
    ("auth.unused_token", "use the token once before it expires, or ask for a new one"),
    ("catalog.duplicate_reference", "rename one of the references in the module's types and pack the module again"),
    ("catalog.duplicate_type", "rename one of the types in the module and pack it again"),
    ("catalog.format", "build the catalog with typecat and load the file it writes"),
    ("catalog.parse", "build the catalog with typecat; the file must be its JSON output"),
    ("check.bad_module", "send the module's catalog as typecat writes it"),
    ("check.bad_path", "use paths inside the module package"),
    ("check.no_modules", "send at least one module to check"),
    ("check.not_development", "the catalog check runs on development instances only"),
    ("check.too_large", "send a smaller catalog, one module at a time"),
    ("config.bad_value", "correct the setting in the environment and start the server again"),
    ("content.bad_base64", "send the bytes base64-encoded, or upload them and pass the upload id"),
    ("content.inline_too_large", "upload larger files with POST /v1/uploads and pass the upload id"),
    ("content.media_type_missing", "name the media type with the content or when opening the upload"),
    ("content.none", "this object has no content yet; write it first"),
    ("content.source", "take content from an object you may read that has content"),
    ("drone.bad_name", "name the drone with letters, digits and dashes"),
    ("events.gone", "read the current state again (type listing with where=) and subscribe from the newest event"),
    ("events.too_many", "close streams you no longer need before opening another"),
    ("events.wait_too_long", "wait at most the documented time per request and ask again"),
    ("filter.not_bindable", "bind only filters the module declares as bindable"),
    ("filter.too_complex", "split the filter into simpler named filters"),
    ("filter.too_deep", "nest the filter less deeply"),
    ("filter.unknown", "use a named filter of an active module whose type you may read"),
    ("filter.wrong_type", "use the filter on the type it was declared for"),
    ("generator.bad_origin", "use origin user or tenant; module generators come from module code"),
    ("generator.bad_request", "send action create, update, remove or list with its fields"),
    ("generator.bad_rrule", "use FREQ=MINUTELY|HOURLY|DAILY|WEEKLY|MONTHLY with INTERVAL and BY parts"),
    ("generator.bad_rule", "give each rule an ISO duration (P3D) or a text with placeholders"),
    ("generator.bad_target", "target an operation of the module, or {\"clone\": true, \"room\": \"<room id>\"}"),
    ("generator.drone", "create the generator with a person's or the tenant's account"),
    ("generator.exists", "update the existing generator, or choose another name"),
    ("generator.identity", "user generators run as their user; tenant generators name a carrier offered for them"),
    ("generator.identity_inactive", "reactivate the account, or delete the generator"),
    ("generator.no_templates", "add a template with POST /v1/generators/{id}/templates"),
    ("generator.not_found", "list the generators you may change with GET /v1/generators"),
    ("generator.origin", "this generator belongs to its origin (module, tenant or user); only it changes it"),
    ("generator.tenant_limit", "delete a generator the tenant no longer needs, or ask the operator to raise the limit"),
    ("generator.too_frequent", "use FREQ=HOURLY or a coarser rule"),
    ("generator.too_many", "delete a generator you no longer need"),
    ("generator.too_many_templates", "combine templates or create a second generator"),
    ("group.unit", "use a unit as the group's unit"),
    ("group.unsupported_attribute", "group by an attribute the listing supports"),
    ("i18n.duplicate", "remove the duplicate message from the module's translations and pack it again"),
    ("i18n.lang", "name translation files by language code, e.g. de.ftl"),
    ("i18n.parse", "correct the Fluent syntax in the module's translations and pack it again"),
    ("idempotency.bad_key", "send an Idempotency-Key of 1 to 255 visible ASCII characters"),
    ("idempotency.conflict", "use a new Idempotency-Key for a different request"),
    ("idempotency.in_progress", "wait and repeat the same request with the same key"),
    ("index.bad_front_matter", "keep the front matter as YAML between --- lines"),
    ("index.body_readonly", "change only the front matter of this file"),
    ("index.not_utf8", "write the file as UTF-8"),
    ("index.reserved_field", "leave fields starting with _ unchanged"),
    ("integrity.not_unique", "choose a value no other object has"),
    ("integrity.violated", "keep the references the type requires"),
    ("list.unsupported_attribute", "filter or sort by an attribute the listing supports"),
    ("list.where_combined", "use either where= or the simple filters, not both"),
    ("lock.bad_mode", "lock with mode write or read"),
    ("lock.bad_ttl", "choose a ttl within the documented limit"),
    ("lock.held", "wait for the lock to expire or be released, or ask its holder"),
    ("lock.not_in_lock", "release only objects the lock holds"),
    ("lock.objects", "lock between one and the documented number of objects"),
    ("lock.source", "lock objects by ids or by a filter, not both"),
    ("lock.too_many", "release locks you no longer need"),
    ("lock.unknown", "the lock expired or was released; lock the objects again"),
    ("module.active", "deactivate the module in every tenant first"),
    ("module.bad_art", "ask with read, write, remove or delete (write@ns:Type asks for one type)"),
    ("module.bad_op", "call an operation the module declares"),
    ("module.catch_up_value", "give the new required attribute a value for existing objects"),
    ("module.content_too_large", "send large originals as uploads in parts"),
    ("module.depth", "reduce the nesting of module calls"),
    ("module.development_only", "install unsigned packages on development instances only, or sign the package"),
    ("module.error", "the module rejected the request; see its description"),
    ("module.impersonate_denied", "the operation may act only as the carriers it declares"),
    ("module.inactive", "ask a tenant administrator to activate the module"),
    ("module.no_runtime", "the server runs without module code; the operator enables it"),
    ("module.no_sources", "pack the module with its sources and install it again"),
    ("module.not_installed", "install the module package with i3cm-server module install first"),
    ("module.read_only", "write in an operation or an after hook, not in a before hook"),
    ("module.requires_inactive", "activate the modules this one requires first"),
    ("module.too_many_uploads", "split the work into several orders or let a drone upload the files"),
    ("module.trap", "the module code failed; report it to the module's authors"),
    ("module.unknown_carrier", "use a carrier the module declares"),
    ("module.unknown_operation", "call an operation the module declares; GET /v1/catalog lists them"),
    ("object.bad_id", "pass the object's id (a UUID)"),
    ("object.not_found", "check the id; you may lack read access to the object"),
    ("objects.too_many", "ask for fewer objects in one request"),
    ("operator.bad_request", "send the fields the operator request expects"),
    ("order.bad_expect", "use the id and _version of an object read earlier"),
    ("order.bad_ops", "send ops as a list of operations"),
    ("order.duplicate_ref", "give every created object its own ref"),
    ("order.empty", "send at least one operation"),
    ("order.no_types", "create objects with at least one type"),
    ("order.retry", "repeat the request; it collided with a parallel one"),
    ("order.too_many_events", "split the order into smaller ones"),
    ("order.unknown_ref", "refer only to refs created earlier in the same order"),
    ("order.unlink_form", "unlink one link by `reference` and its `id`, or all links at an end by `id` and `end`"),
    ("path.ambiguous", "name the type of the step explicitly"),
    ("path.arguments", "pass the number of arguments the function takes"),
    ("path.bad_filter", "write the filter in the documented filter language"),
    ("path.function_not_allowed", "use only functions allowed in this place"),
    ("path.rights_form", "rights paths take the documented forms only"),
    ("path.syntax", "check the path syntax against the filter language documentation"),
    ("path.too_long", "use a shorter path"),
    ("path.unknown_attribute", "use an attribute of the type at this step"),
    ("path.unknown_function", "use a function of the filter language"),
    ("path.unknown_step", "use a reference end or attribute of the type at this step"),
    ("path.unknown_text", "use a text type the catalog defines"),
    ("precondition.bad_if_match", "send If-Match with the ETag of the object read earlier"),
    ("profile.foreign_room", "name only rooms of modules the module requires"),
    ("profile.unknown", "assign a profile of an active module; GET /v1/catalog lists them"),
    ("purge.not_confirmed", "repeat with --confirm <tenant name> (operator surface: \"confirm\")"),
    ("purge.room_in_use", "purge the objects inside the room, not the root room or a module room"),
    ("purge.carrier_in_use", "carriers belong to their module; remove the module from the tenant instead"),
    ("query.bad_after", "pass the after value the previous page returned"),
    ("query.bad_filter", "write where= in the documented filter language"),
    ("query.path_not_allowed", "filter on attributes of the listed type here"),
    ("query.unknown_attribute", "use an attribute of the listed type"),
    ("reference.bad_id", "pass the link's id (a UUID)"),
    ("reference.not_found", "list the object's links and use one of their ids"),
    ("reference.unknown", "use a reference the catalog defines"),
    ("reference.unknown_end", "use one of the reference's two ends"),
    ("reference.wrong_end", "link from the reference's source end to its target end"),
    ("reference.wrong_type", "link objects of the types the reference connects"),
    ("request.invalid", "check the id (a UUID) and the JSON body against the API reference"),
    ("request.method_not_allowed", "use a method the API reference lists for this path"),
    ("request.too_large", "send large files through uploads"),
    ("request.unknown_path", "use a path from the API reference; GET /openapi.json lists them"),
    ("request.unsupported_media_type", "send the body as JSON with Content-Type: application/json"),
    ("rights.denied", "ask a tenant administrator for the right, or work in a room where you have it"),
    ("room.cycle", "move a room only below a room that is not inside it"),
    ("room.not_empty", "move or delete the room's objects first"),
    ("room.unknown", "use a room you may see; GET /v1/rooms lists them"),
    ("tab.bad_format", "write the tab in the format it declares"),
    ("template.bad", "a template is {\"types\": {...}, \"texts\": {...}, \"content\": {\"from\": id}, \"links\": [...]}"),
    ("template.no_clone", "set the generator's target to {\"clone\": true, \"room\": \"<room id>\"}"),
    ("template.not_found", "list the generator's templates with GET /v1/generators/{id}"),
    ("tenant.busy", "repeat the request in a moment"),
    ("tenant.exists", "choose another tenant name"),
    ("tenant.last_admin", "make another account an administrator first"),
    ("tenant.not_found", "check the tenant name"),
    ("tenant.unknown", "check the tenant name"),
    ("text.none", "write the text first"),
    ("text.not_utf8", "send texts as UTF-8"),
    ("text.unknown_type", "use a text type the catalog defines"),
    ("token.bad_ttl", "choose a lifetime within the documented limit"),
    ("token.not_an_account", "issue tokens for accounts only"),
    ("token.not_found", "list your tokens and use one of their ids"),
    ("tool.unknown", "use one of the tools the documentation lists"),
    ("type.abstract", "attach a concrete subtype"),
    ("type.already_attached", "update the attached type instead"),
    ("type.implied", "detach the type that implies this one"),
    ("type.last", "delete the object instead of detaching its last type"),
    ("type.no_such_part", "the object has no type with this part: content needs a type with content (for example dms:Document), a text a type that declares it; attach such a type first or write to another object"),
    ("type.not_attached", "attach the type first"),
    ("type.unknown", "use a type of an active module; GET /v1/types lists them"),
    ("upload.bad_checksum", "send the sha256 as 64 hexadecimal characters"),
    ("upload.bad_filename", "use a file name without path separators"),
    ("upload.bad_media_type", "send a media type like type/subtype"),
    ("upload.bad_part", "send parts numbered from 1 within the upload's size"),
    ("upload.bad_request", "send a small JSON object, optionally with sha256, mediaType and filename (or ?single=1 with the file as body)"),
    ("upload.checksum_conflict", "complete with the sha256 named when opening, or open a new upload"),
    ("upload.checksum_mismatch", "upload the file again; its bytes differ from the named sha256"),
    ("upload.completing", "wait a moment; the upload is being completed"),
    ("upload.consumed", "each upload is used once; upload the file again"),
    ("upload.expired", "upload the file again"),
    ("upload.incomplete", "send the missing parts, then complete"),
    ("upload.interrupted", "upload the file again"),
    ("upload.no_store", "the server has no file store; the operator configures one"),
    ("upload.not_complete", "complete the upload before using it"),
    ("upload.not_found", "use an upload you opened yourself that has not expired"),
    ("upload.part_conflict", "send each part with the same bytes when repeating it"),
    ("upload.staging_full", "complete or cancel open uploads, or try again later"),
    ("upload.too_large", "send the file in parts within the documented limit"),
    ("upload.too_many_open", "complete or cancel open uploads first"),
    ("value.invalid", "send a value of the attribute's type"),
    ("value.not_unique", "choose a value no other object has"),
    ("value.required", "fill the required attribute"),
    ("version.changed", "read the current state (in this answer), merge your change and send it again"),
    ("write.unchanged", "nothing to write: the values are already set"),
];

/// The table's hint for an error id.
pub fn hint_for(error_id: &str) -> Option<&'static str> {
    HINTS.iter().find(|(id, _)| *id == error_id).map(|(_, h)| *h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == "tests" || n == "target") {
                    continue;
                }
                sources(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    /// Every error id raised in the kernel's crates has a hint; API hints name no shell
    /// commands, command line hints no HTTP requests.
    #[test]
    fn every_error_id_has_a_hint() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = vec![];
        for c in ["i3cm-core", "i3cm-store", "i3cm-api", "i3cm-wasm", "i3cm-server"] {
            sources(&crates.join(c).join("src"), &mut files);
        }
        let re = regex::Regex::new(r#"\b(?:invalid|not_found|conflict|new|unauth)\(\s*(?:(?:i3cm_core::)?ErrorKind::\w+\s*,\s*)?"([a-z][a-z0-9_]*\.[a-z][a-z0-9_]*)""#).unwrap();
        let mut ids = BTreeSet::new();
        for f in files {
            let s = std::fs::read_to_string(&f).unwrap();
            for m in re.captures_iter(&s) {
                // file names (Path::new("module.ts")) are no error ids
                if ![".ts", ".js", ".json", ".rs", ".toml", ".wasm", ".md", ".ftl", ".html"].iter().any(|x| m[1].ends_with(x)) {
                    ids.insert(m[1].to_string());
                }
            }
        }
        // ids built by helpers outside the pattern
        ids.extend(["auth.account_inactive", "tenant.last_admin"].map(String::from));
        assert!(ids.len() > 150, "the scan found too few error ids: {}", ids.len());
        let missing: Vec<_> = ids.iter().filter(|i| hint_for(i).is_none()).collect();
        assert!(missing.is_empty(), "errors without a hint: {missing:?}");
        let mut seen = BTreeSet::new();
        for (id, h) in HINTS {
            assert!(seen.insert(*id), "{id} twice in the table");
            assert!(!h.trim().is_empty(), "{id}: empty hint");
            if OPERATOR.contains(id) {
                assert!(!h.contains("/v1/") && !h.contains("GET ") && !h.contains("POST ") && !h.contains("HTTP"), "{id}: command line hint names an HTTP request: {h}");
            } else {
                let flag = regex::Regex::new(r"(^|\s)--[a-z]").unwrap();
                // purge is answered on the command line and the operator surface alike
                let shell = h.contains("i3cm-server ") || h.contains("sudo ") || h.contains("$ ") || flag.is_match(h);
                assert!(!shell, "{id}: API hint names a shell command: {h}");
            }
        }
    }
}

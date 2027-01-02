//! Self-description: an agent needs only the address and a token. All of
//! this is readable without a token and carries no data of any tenant.
//!
//! The route list below is the source of `/openapi.json`; a test checks that it names every
//! route of the router, so the description cannot fall behind the code.

use serde_json::{Map, Value, json};

/// (method, path, summary) for every route of the API.
pub const ROUTES: &[(&str, &str, &str)] = &[
    (
        "get",
        "/health",
        "Liveness, always 200: the text ok; ?format=json gives {status: ok, failed} (tenants whose last sync failed or held a module) and, while the start syncs the tenants, syncing: {done, waiting, failed}",
    ),
    ("get", "/", "Entry page (Markdown)"),
    ("get", "/guide/agents", "Guide for agents (Markdown)"),
    ("get", "/openapi.json", "This description"),
    ("get", "/skill.zip", "The agent guide as a skill"),
    ("get", "/v1/version", "Version, source revision and features of the server"),
    ("get", "/v1/catalog", "Types, references, aspects, profiles"),
    ("post", "/v1/orders", "Run an order (all operations or none)"),
    ("post", "/v1/objects", "Create an object"),
    ("post", "/v1/objects/batch", "Read several objects with their versions (at most 200)"),
    (
        "post",
        "/v1/objects/default-views",
        "Default views of several objects (at most 200; reads only): {ids, all?, aspect?, views?: declared} -> {objects: [{id, entries}], missing}",
    ),
    (
        "get",
        "/v1/objects/{id}/default-views",
        "Default views of one object: per readable type icon, display name, description (Markdown), the views that show it, and fields and provider state of a view provider; all=true adds the other types, aspect= the texts and icons of a view, views=declared skips view providers",
    ),
    ("get", "/v1/objects/{id}", "Read an object (readable type parts)"),
    ("patch", "/v1/objects/{id}", "Change attributes"),
    ("delete", "/v1/objects/{id}", "Delete an object"),
    ("post", "/v1/objects/{id}/types/{t}", "Attach a type"),
    ("delete", "/v1/objects/{id}/types/{t}", "Detach a type"),
    ("post", "/v1/objects/{id}/move", "Move to another room"),
    ("post", "/v1/objects/{id}/freeze", "Freeze with its parts: the data stay as they are"),
    ("get", "/v1/objects/{id}/versions", "History"),
    ("get", "/v1/objects/{id}/blockers", "References in the way of deleting the object (paged with after; needs delete)"),
    ("get", "/v1/objects/{id}/ends/{end}", "Objects at a reference end (search slot: q, prefix)"),
    ("get", "/v1/objects/{id}/content", "Binary content, streamed, with Range; `at` for an older version, `tenant` for backup readers"),
    ("put", "/v1/objects/{id}/content", "Store binary content directly (deprecated; use uploads)"),
    ("post", "/v1/objects/{id}/content/ticket", "A new pickup ticket for the content of a readable object"),
    (
        "post",
        "/v1/tickets/release",
        "Release a pickup ticket not attached yet (JSON {ticket}; the account it was issued to only); {released}",
    ),
    (
        "post",
        "/v1/objects/{id}/wopi-session",
        "Session pass for an online office (WOPI): {mode: view|edit} -> access_token, access_token_ttl, wopiSrc, actionUrl",
    ),
    ("get", "/v1/office", "Whether an online office is set up, its origin and the extensions it opens per action"),
    ("get", "/v1/objects/{id}/locks", "How an object is locked (mode, scope, holder, expiry; no lock ids)"),
    (
        "get",
        "/v1/objects/{id}/wopi-buffer",
        "Autosave buffer of the online office (kept while its lock runs and 7 days after its last write)",
    ),
    ("delete", "/v1/objects/{id}/wopi-buffer", "Discard the autosave buffer"),
    ("post", "/v1/objects/{id}/wopi-buffer/adopt", "Take the autosave buffer as the new version"),
    ("get", "/wopi/files/{id}", "WOPI CheckFileInfo (the office calls it with access_token and proof)"),
    ("post", "/wopi/files/{id}", "WOPI Lock, Unlock, RefreshLock, UnlockAndRelock, GetLock (X-WOPI-Override)"),
    ("get", "/wopi/files/{id}/contents", "WOPI GetFile"),
    ("post", "/wopi/files/{id}/contents", "WOPI PutFile (save: one version; autosave: buffer)"),
    ("post", "/v1/upload-tokens", "An upload token for the caller's tenant: {url, token, expires}"),
    (
        "post",
        "/upload/{tenant}",
        "With ?single=1&mediaType= and Authorization: Upload <token>: a whole file as the body (name in X-Filename); returns {sha256, size, ticket}",
    ),
    ("post", "/upload/{tenant}/sessions", "Open an upload session for a file in parts (Authorization: Upload <token>)"),
    ("get", "/upload/{tenant}/sessions/{s}", "Parts received by an upload session"),
    ("delete", "/upload/{tenant}/sessions/{s}", "Release an upload session (its opener only): parts go at once; {id, released}"),
    ("put", "/upload/{tenant}/sessions/{s}/parts/{n}", "Send part n (from 1) of a session as the body"),
    (
        "post",
        "/upload/{tenant}/sessions/{s}/complete",
        "Complete a session (JSON {sha256?, parts?, mediaType?}); returns {sha256, size, ticket}",
    ),
    ("get", "/v1/objects/{id}/texts/{tt}", "A text"),
    ("put", "/v1/objects/{id}/texts/{tt}", "Store a text"),
    ("delete", "/v1/objects/{id}/texts/{tt}", "End a text (history kept)"),
    ("post", "/v1/locks", "Lock objects for a while (write, read or delete), or objects a named filter finds"),
    ("delete", "/v1/locks/{id}", "Release a lock (or break someone else's with `?break=true`)"),
    ("get", "/v1/locks", "The caller's locks with their objects and expiry"),
    ("post", "/v1/locks/{id}/refresh", "Set a lock to expire ttl seconds from now"),
    ("post", "/v1/locks/{id}/release", "Release some objects of a lock (`{\"ids\": [...]}`); the others stay locked"),
    ("post", "/v1/transactions", "Open an explicit transaction (`{ttl, expect}`); orders join it with `\"transaction\": id`"),
    ("get", "/v1/transactions", "The caller's transactions (`?state=open`; administrators: `?all=true`)"),
    ("get", "/v1/transactions/{id}", "A transaction: state, deadline, objects, cause, txn, seq"),
    ("delete", "/v1/transactions/{id}", "Administrators: abort a transaction"),
    ("post", "/v1/transactions/{id}/resume", "Check that a transaction is still open and the caller's"),
    ("post", "/v1/transactions/{id}/locks", "Lock objects for a transaction until it ends"),
    ("get", "/v1/transactions/{id}/objects", "The objects a transaction wrote, as it sees them (`?after=`)"),
    (
        "post",
        "/v1/transactions/{id}/end",
        "Make a transaction valid (`{expect, dry_run}`); any failure aborts it, a `dry_run` checks and leaves it open",
    ),
    ("post", "/v1/transactions/{id}/rollback", "Throw a transaction away"),
    ("post", "/v1/objects/{id}/fail", "Report that the work of a processing type failed; counts an attempt"),
    ("get", "/v1/failures", "Open failures of processing work with attempts, message and log"),
    ("post", "/v1/failures/{id}/{t}/retry", "Resolve a failure: the work is done again"),
    ("post", "/v1/failures/{id}/{t}/discard", "Resolve a failure: the work is given up"),
    ("get", "/v1/save-conflicts", "The caller's open save conflicts: refused saves kept apart (original, since, limit, after)"),
    ("post", "/v1/save-conflicts/{id}/accept", "A save conflict's content becomes the original's new version (expectVersion)"),
    ("post", "/v1/save-conflicts/{id}/keep", "A save conflict's content becomes a new object in a room (room, types, name)"),
    ("post", "/v1/save-conflicts/{id}/discard", "A save conflict is discarded"),
    ("get", "/v1/backup/tenants", "Backup readers: the tenants of the scope with their highest transaction number"),
    (
        "get",
        "/v1/backup/tenants/{id}/changes",
        "Backup readers: the rows of the transactions after `after` as NDJSON, whole transactions, with an end line",
    ),
    ("post", "/v1/drones", "Create a drone account with profiles and a token (administrators)"),
    ("get", "/v1/drones", "Control panel: drone accounts with state, contact, locks, queue per filter and errors (administrators)"),
    ("get", "/v1/drones/{id}", "One drone account of the control panel (administrators)"),
    ("post", "/v1/drones/{id}/deactivate", "Switch a drone off: tokens stop, locks go, streams end (administrators)"),
    ("post", "/v1/drones/{id}/activate", "Switch a drone on again (administrators)"),
    ("post", "/v1/drones/{id}/rotate-token", "A new token for a drone, shown once; its other tokens are revoked (administrators)"),
    ("get", "/v1/registry", "What the operator offers for installing (every signed-in caller)"),
    ("get", "/v1/installs", "The tenant's installs of modules (administrators, base:installer)"),
    ("post", "/v1/installs", "Install a module for the tenant from the offered catalog (administrators, base:installer)"),
    ("get", "/v1/installs/{id}", "One install and its state (administrators, base:installer)"),
    ("delete", "/v1/installs/{id}", "Take back an install that is not active (administrators, base:installer)"),
    (
        "get",
        "/v1/workers",
        "Installed workers and workers named in drone configurations, with signature and the drones using them (administrators)",
    ),
    (
        "post",
        "/v1/workers/{name}/preview",
        "Run an installed worker without tools on objects or own uploads; nothing is stored (administrators)",
    ),
    ("get", "/v1/workers/{name}/package", "The installed package of a worker with its signature (drones, administrators)"),
    ("get", "/v1/drones/me", "A drone's own entry: configuration, state, errors, queue (drone token)"),
    ("post", "/v1/generators", "Create a generator: an own routine, or a tenant generator under an offered carrier (administrators)"),
    ("get", "/v1/generators", "Generators the caller may change or resume"),
    ("get", "/v1/generators/notices", "Notices of failed generators addressed to the caller"),
    ("get", "/v1/generators/{id}", "A generator with templates, last runs and notice"),
    ("get", "/v1/generators/{id}/preview", "The next occurrences and, for a clone, the operations of the next run (nothing written)"),
    ("patch", "/v1/generators/{id}", "Change name, rule, target or rules (origin decides who may)"),
    ("delete", "/v1/generators/{id}", "Delete a generator with its templates"),
    ("post", "/v1/generators/{id}/resume", "Resume a resting generator"),
    ("post", "/v1/generators/{id}/templates", "Add a template (no business data: visible only here)"),
    ("put", "/v1/generators/{id}/templates/{tid}", "Replace a template"),
    ("delete", "/v1/generators/{id}/templates/{tid}", "Delete a template"),
    ("get", "/v1/filters", "The named filters the caller can use, with type, filter and whether they serve events"),
    ("get", "/v1/filters/{name}/events", "Enter and leave events of a named filter (long poll, or Server-Sent Events)"),
    ("get", "/v1/objects/{id}/eval", "Evaluate a path expression at an object"),
    ("post", "/v1/references", "Link two objects"),
    ("delete", "/v1/references/{reference}/{id}", "Unlink"),
    ("get", "/v1/me", "The caller"),
    ("put", "/v1/tenant/time-zone", "The tenant's time zone for today() (tenant administrators)"),
    ("put", "/v1/tenant/search-configs", "The tenant's text search configurations; the index is rebuilt (tenant administrators)"),
    (
        "get",
        "/v1/search",
        "Full-text search over the readable objects: q, types, room, where, cfg, prefix, all, limit, after (next page in I3cm-Next); each hit with its defaultViews",
    ),
    ("get", "/v1/me/groups", "The caller's groups"),
    ("get", "/v1/me/seats", "The seats the caller holds"),
    ("get", "/v1/carriers/{id}/seats", "The seats a carrier holds"),
    ("get", "/v1/groups/{id}/members", "Members of a group"),
    ("get", "/v1/rooms", "Rooms"),
    ("get", "/v1/rooms/{id}", "A room's protection: protected, protectedAt, protectedBy, _may.protect"),
    ("post", "/v1/rooms/{id}/protect", "Protect a room against writing (the order operation protect)"),
    ("post", "/v1/rooms/{id}/unprotect", "Lift the protection of a room (the order operation unprotect)"),
    ("get", "/v1/rooms/{id}/children", "Sub rooms"),
    ("get", "/v1/rooms/{id}/objects", "Objects in a room: limit, offset (next page in I3cm-Next); search slot: q, prefix"),
    ("get", "/v1/rooms/{id}/path", "Path of a room"),
    ("get", "/v1/rooms/{id}/seats", "Seats of a room and their holders"),
    ("post", "/v1/rooms/{id}/seats/{seat}/holders", "Seat a holder"),
    ("delete", "/v1/rooms/{id}/seats/{seat}/holders/{holder}", "Take a holder off a seat"),
    ("get", "/v1/folders", "Top folders, or the folders of an object"),
    ("get", "/v1/folders/{id}", "A folder"),
    ("patch", "/v1/folders/{id}", "Rename a folder"),
    ("delete", "/v1/folders/{id}", "Delete a folder"),
    ("get", "/v1/folders/{id}/children", "Sub-folders"),
    ("post", "/v1/folders/{id}/children", "New sub-folder"),
    ("get", "/v1/folders/{id}/items", "What a folder files"),
    ("post", "/v1/folders/{id}/items", "File an object"),
    ("delete", "/v1/folders/{id}/items/{object}", "Take an object out of a folder"),
    ("get", "/v1/park/{module}/objects", "Objects in a module's park room (tenant administrators; recorded, limited per minute)"),
    ("get", "/v1/park/{module}/objects/{id}", "One object in a module's park room (tenant administrators; recorded)"),
    ("get", "/v1/types", "Types of the active modules: required attributes and value kinds"),
    ("get", "/v1/types/{t}", "One type in full with the references that end at it"),
    ("get", "/v1/types/{t}/objects", "List objects of a type (paging: after= or offset=; search slot: q, prefix)"),
    ("get", "/v1/types/{t}/groups", "Counts per year, month or day"),
    ("get", "/v1/profiles", "Profiles (collections of rights)"),
    ("post", "/v1/assignments", "Assign a profile to a group or account"),
    ("get", "/v1/assignments", "Current profile assignments (`carrier` filters)"),
    ("delete", "/v1/assignments/{id}", "End a profile assignment (refused if it removes the last administrator)"),
    ("post", "/v1/tokens", "Issue a token"),
    ("get", "/v1/tokens", "List tokens"),
    ("delete", "/v1/tokens/{id}", "Revoke a token"),
    (
        "post",
        "/v1/agent-invitations",
        "Invite an agent of one's own with a copy of one's rights (base:agentInviter): {label, mode own|read, ttlMinutes? 1-60, tokenDays? 1-365}; answers the secret once",
    ),
    ("get", "/v1/agent-invitations", "The caller's agent invitations and agents: state, token end, copyWider"),
    ("delete", "/v1/agent-invitations/{id}", "Revoke an invited agent in one order (account, tokens, assignments)"),
    ("post", "/v1/agent-invitations/{id}/renew", "Extend the agent's token: {tokenDays? (default 90)}, at most 365 days from now"),
    ("post", "/v1/agent-invitations/{id}/reactivate", "Switch a deactivated invited agent on again"),
    ("get", "/v1/agent-invitations/{id}/assignments", "The invited agent's assignments and those wider than the person's rights"),
    (
        "post",
        "/v1/agent-invitations/{id}/assignments",
        "Add a pair the person holds to the agent's copy: {profile, room?, profileRooms?, mask?}",
    ),
    ("delete", "/v1/agent-invitations/{id}/assignments/{a}", "End an assignment of the invited agent"),
    (
        "post",
        "/v1/invitations",
        "Invite oneself (another device) or, as administrator, a person: {account?, ttl? (hours)}; answers the one-time link",
    ),
    ("get", "/v1/invitations", "Invitations (own, or all for an administrator), without secrets"),
    ("delete", "/v1/invitations/{id}", "Revoke an open invitation"),
    (
        "post",
        "/v1/invitations/redeem",
        "Redeem an invitation (no token; X-I3cm-Request: 1): {secret, deviceName?, replace?}; sets the device cookie",
    ),
    (
        "post",
        "/v1/invitations/peek",
        "Whom an open invitation signs in, without redeeming it (no token; X-I3cm-Request: 1): {secret}; answers account, displayName, tenant",
    ),
    ("get", "/v1/devices", "Devices (own; an administrator: ?account=)"),
    ("delete", "/v1/devices/{id}", "Revoke a device (never the last way in of the last administrator)"),
    ("post", "/v1/session/signout", "Sign out: removes the device cookie, revokes the device where allowed"),
    ("get", "/v1/modules", "Installed modules, whether active in the tenant, their operations"),
    (
        "get",
        "/v1/ui/pages",
        "The pages of the user interface the caller may see, per level, with titles in the caller's language (ETag, If-None-Match)",
    ),
    ("post", "/v1/modules/{m}/activate", "Activate an installed module in the tenant (tenant administrator)"),
    ("post", "/v1/modules/{m}/ops/{op}", "Run an operation of a module as one order"),
    ("get", "/v1/agents/{a}/pane", "A snapshot of an agent's pane from the module that offers it (read on its pane object; audited)"),
    (
        "post",
        "/v1/agents/{a}/pane/keys",
        "Type into an agent's pane: {keys, enter?}, at most 1,024 characters (write on its pane object; a token not made in a browser session; audited word for word)",
    ),
    ("post", "/v1/modules/{m}/schedules/{op}/run", "Run a schedule of a module once now (development tenants, tenant administrators)"),
    ("get", "/v1/modules/{m}/sources", "Sources of an installed module (i3cm/ files), if its package carries them"),
    (
        "get",
        "/v1/modules/{m}/config",
        "The module's configuration in the tenant (its subtype of base:ModuleConfig), if the caller may read it",
    ),
    ("get", "/v1/settings", "The caller's own settings of every active module that declares some (people only)"),
    ("get", "/v1/settings/{m}", "The caller's own settings of one module: id, version (0 before the first write), values"),
    ("put", "/v1/settings/{m}", "Write the caller's own settings of one module: values, expectVersion"),
    (
        "get",
        "/v1/ui/modules/{*path}",
        "Files of the installed modules' UI without a token: templates <ns>.html, browser code <ns>/*.js, icons <ns>/icons/<file>.svg",
    ),
    (
        "post",
        "/v1/catalog/check",
        "Development tenant: check module sources with typecat and the catalog checker; all issues with positions",
    ),
    ("get", "/v1/metrics", "Request counter"),
    ("get", "/v1/aspects", "Aspects (views) and built-in views"),
    ("get", "/v1/aspects/{a}/children", "Children of a node (paging: after= or offset=; search slot: q, prefix)"),
    ("get", "/v1/aspects/{a}/node", "Details of a node"),
    ("get", "/v1/aspects/{a}/data", "Data of an object node as raw values (attributes and tabs by key), rights as the view"),
    ("get", "/v1/aspects/{a}/path", "Chain of nodes from the root to a node"),
    ("post", "/v1/aspects/{a}/locate", "Chains of nodes down to objects (at most 100 ids)"),
    ("post", "/v1/aspects/{a}/function", "Run a user function of a node (?node=&name=; body: parameters, _context set by the kernel)"),
    ("get", "/v1/aspects/{a}/entry", "One entry with size, time and inode"),
    ("get", "/v1/aspects/{a}/index", "Index of a node (Markdown)"),
    ("put", "/v1/aspects/{a}/index", "Write the front matter of an object index"),
    ("get", "/v1/aspects/{a}/file", "A file of a node"),
    ("put", "/v1/aspects/{a}/file", "Write a file of a node (content or text)"),
    ("post", "/v1/aspects/{a}/drop", "New file in a folder with dropType: creates an object"),
    ("post", "/v1/aspects/{a}/files", "Several files at once"),
    ("get", "/v1/aspects/{a}/tab", "A tab of a node (json, csv, xlsx; search slot: q, prefix)"),
    (
        "post",
        "/v1/qr",
        "A QR code as SVG: {text, ecLevel?} or {girocode: {name, iban, bic?, amount?, purpose?, reference?, remittance?, info?}} (SEPA credit transfer, EPC069-12); no side effects",
    ),
    ("post", "/v1/tools/exec", "A tool in shell form (argv)"),
    ("post", "/v1/tools/{tool}", "A tool, typed form"),
];

pub fn openapi() -> Value {
    let mut paths: Map<String, Value> = Map::new();
    for (m, p, summary) in ROUTES {
        let params: Vec<Value> = p
            .split('/')
            .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
            .map(|n| json!({"name": n, "in": "path", "required": true, "schema": {"type": "string"}}))
            .collect();
        let entry = paths.entry(p.to_string()).or_insert_with(|| json!({}));
        let open = matches!(*p, "/" | "/health" | "/guide/agents" | "/openapi.json" | "/skill.zip" | "/v1/version");
        let mut op = json!({"summary": summary, "parameters": params, "responses": {"200": {"description": "OK"}, "default": {"description": "Error: {error_id, description, params}"}}});
        if open {
            op["security"] = json!([]);
        }
        // a POST that only reads (a list of ids in the body): no Idempotency-Key needed
        if matches!((*m, *p), ("post", "/v1/objects/batch") | ("post", "/v1/objects/default-views")) {
            op["x-read-only"] = json!(true);
        }
        entry[*m] = op;
    }
    json!({
        "openapi": "3.1.0",
        "info": {"title": "i3cm base", "version": env!("CARGO_PKG_VERSION"), "x-revision": env!("I3CM_REV")},
        "components": {"securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}}},
        "security": [{"bearer": []}],
        "paths": paths,
    })
}

pub const ENTRY: &str = r#"# i3cm base

This is the API of an i3cm base: business objects with types, rooms and rights, shown in
views (aspects) and as files.

* For agents: [/guide/agents](/guide/agents) explains everything you need with only this
  address and a token; [/skill.zip](/skill.zip) is the same as a skill.
* The API: [/openapi.json](/openapi.json). Errors come as `{error_id, description, params}`.
* Version: [/v1/version](/v1/version).

Every call except these pages needs `Authorization: Bearer <token>`.
"#;

pub const GUIDE: &str = r#"# Working with an i3cm base (for agents)

You need the address of the server and a token. Keep them together; the token goes nowhere
but to this address and never into a file in a repository.

## 0. If you were given an invitation secret instead of a token

Redeem it once, within its lifetime (at most 60 minutes):

    curl -X POST -H "X-I3cm-Request: 1" -H "Content-Type: application/json" \
         -d '{"secret": "..."}' $SERVER/v1/invitations/redeem

The answer `{account, token, expires}` holds your bearer token. Store it in a file only you can
read (`umask 077`), never in a chat or a repository. A second attempt fails and is shown to the
person who invited you. What you may do is a copy of that person's rights at the invitation; some
routes (tokens, devices, invitations, assignments, administration) refuse you whatever they are.

## 1. Check the token

    curl -H "Authorization: Bearer $TOKEN" $SERVER/v1/me

## 2. Look around: views and files

The data is shown in views (aspects). `GET /v1/aspects` lists them; `_id` and `_type` are
built in. A view is a tree: `GET /v1/aspects/{aspect}/children?node=` (empty node = root)
lists nodes and files; long lists are paged with `after=<last node id>` (or `offset=`).
Every node has an index, `GET /v1/aspects/{aspect}/index?node=`: Markdown with a front matter
of attributes and references as `[[links]]`.

## 3. The Unix tools

The same tree is available to Unix tools. Without installing anything, send a shell command:

    curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
      -d '{"cwd": "/", "argv": ["grep", "-rn", "invoice", "/mail:mailbox"]}' $SERVER/v1/tools/exec

The answer carries `stdout`, `stderr` and `status` as the real tool would print them.
Tools: ls, cat, head, tail, wc, stat, grep (-r -i -n -l -c -v -w -F -E -e -A -B -C), find
(-name -iname -path -type -maxdepth -mindepth -exec), tree (-L -d -a), sed (-e -n -E -i).
An option a tool does not know is an error listing the supported ones.

With the program `i3cm` (one binary): `i3cm init --server URL --tenant NAME` (token on
stdin) stores the access; `i3cm links DIR` creates links; with DIR first in PATH, `grep`,
`ls`, … on paths in a mount (`i3cm mount DIR`) go straight to the server, and `i3cm-grep`
etc. work on tree paths without a mount (working path: `i3cm-cd PATH` or `I3CM_PWD`).

To find objects by their words across all views, search the index:

    curl -H "Authorization: Bearer $TOKEN" "$SERVER/v1/search?q=invoice+march&limit=20"

Hits come best first with `id`, `displayName` and a `snippet`; `types=ns:Type`, `room=<id>`
(and rooms below) and `where=<filter>` (with one type) narrow it, `I3cm-Next` carries the next
page (`after=`). `grep -w` with one word uses the same index to choose its files. Only types with
a default view count, unless `all=true`. Each hit has `defaultViews`: per type an icon, a display
name, a description in Markdown and the views to open it in (`aspect`, `node`); the same for any
list of ids with `POST /v1/objects/default-views {"ids": [...]}`.

## 4. Writing

Every write is one order: rights, required attributes and checks apply, all or nothing.

* Orders: `POST /v1/orders` with operations create, update, attach, detach, delete, move,
  link, unlink, content, text, hide and unhide; objects created in the same order are referenced by their
  `ref`. Send a header `Idempotency-Key` (e.g. a UUID) and reuse it when you retry after a
  network error: the order is then written once.
* Files: upload first, attach afterwards. `POST /v1/upload-tokens` gives `url` and `token`;
  `POST <url>?single=1&mediaType=…` with `Authorization: Upload <token>` and the file as body
  returns a ticket `tk_…` (large files: `POST <url>/sessions`, `PUT …/parts/{n}`, `…/complete`);
  the order's `content` operation takes it as `ticket`, once. A ticket not needed (e.g. the
  module answered "duplicate") is released with `POST /v1/tickets/release {"ticket"}`, so it no
  longer counts against the staging limit. Base64 content is deprecated and limited.
* Through views and files (also in a mount):
  - a file of a node (`PUT /v1/aspects/{a}/file?node=&name=`) writes the content or text
    behind it;
  - the index of an object (`PUT /v1/aspects/{a}/index?node=`): change attribute values in
    the front matter (`key: <JSON value>`); the fields `_id`, `_type`, `_room` and the body
    with the references stay as they are (references are changed with orders);
  - a new file in a folder whose view declares `dropType` creates an object
    (`POST /v1/aspects/{a}/drop?node=&name=`);
  - `sed -i` on files of the tree runs on the server as one order over all files.
* In a mount, a rejected write fails with an I/O error; the server's message is in
  `/.i3cm-errors` at the root of the mount.

## 5. Rights

You see and change only what the profiles of your account (and its groups) allow. Objects
you may not read do not exist for you: the answer is `not found`, never `forbidden`.

## 6. Modules

Business types come from modules. `GET /v1/modules` lists the installed ones, whether they are
active in your tenant and their operations; `POST /v1/modules/{name}/ops/{op}` runs an
operation as one order. Types and views of modules not active in your tenant do not exist
for you. In a development tenant, `POST /v1/catalog/check` checks module sources and lists
every issue with file, line and column.
"#;

/// The guide as a skill: a zip with `i3cm/SKILL.md` (stored, no compression).
pub fn skill_zip() -> Vec<u8> {
    let body = format!(
        "---\nname: i3cm\ndescription: Work with an i3cm base through its API, the Unix tools and a FUSE mount (reading and writing).\n---\n\n{GUIDE}"
    );
    zip_one("i3cm/SKILL.md", body.as_bytes())
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c ^= *b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

fn zip_one(name: &str, data: &[u8]) -> Vec<u8> {
    let crc = crc32(data);
    let n = name.as_bytes();
    let size = data.len() as u32;
    let mut out = vec![];
    let le16 = |v: u16| v.to_le_bytes();
    let le32 = |v: u32| v.to_le_bytes();
    // local file header
    out.extend(le32(0x0403_4b50));
    out.extend(le16(20));
    out.extend(le16(0x0800)); // UTF-8 names
    out.extend(le16(0)); // stored
    out.extend(le16(0));
    out.extend(le16(0x21));
    out.extend(le32(crc));
    out.extend(le32(size));
    out.extend(le32(size));
    out.extend(le16(n.len() as u16));
    out.extend(le16(0));
    out.extend(n);
    out.extend(data);
    let cd_start = out.len() as u32;
    // central directory
    out.extend(le32(0x0201_4b50));
    out.extend(le16(20));
    out.extend(le16(20));
    out.extend(le16(0x0800));
    out.extend(le16(0));
    out.extend(le16(0));
    out.extend(le16(0x21));
    out.extend(le32(crc));
    out.extend(le32(size));
    out.extend(le32(size));
    out.extend(le16(n.len() as u16));
    out.extend(le16(0));
    out.extend(le16(0));
    out.extend(le16(0));
    out.extend(le16(0));
    out.extend(le32(0o100644 << 16));
    out.extend(le32(0));
    out.extend(n);
    let cd_size = out.len() as u32 - cd_start;
    out.extend(le32(0x0605_4b50));
    out.extend(le16(0));
    out.extend(le16(0));
    out.extend(le16(1));
    out.extend(le16(1));
    out.extend(le32(cd_size));
    out.extend(le32(cd_start));
    out.extend(le16(0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_route_is_described() {
        let src = include_str!("lib.rs");
        let mut missing = vec![];
        assert!(src.contains("files::upload_single"), "upload routes are listed in lib.rs");
        for line in src.lines().map(str::trim).filter(|l| l.starts_with(".route(\"")) {
            let path = line.trim_start_matches(".route(\"").split('"').next().unwrap();
            let methods: Vec<&str> =
                ["get", "post", "put", "patch", "delete"].into_iter().filter(|m| line.contains(&format!("{m}("))).collect();
            for m in methods {
                if !ROUTES.iter().any(|(rm, rp, _)| *rm == m && *rp == path) {
                    missing.push(format!("{m} {path}"));
                }
            }
        }
        assert!(missing.is_empty(), "routes without description: {missing:?}");
    }

    #[test]
    fn crc_and_zip() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let z = skill_zip();
        assert_eq!(&z[0..4], &[0x50, 0x4b, 0x03, 0x04]);
    }

    #[test]
    fn api_handlers_only_call_the_store() {
        // structural test (proposal one-operation-many-surfaces): no SQL and no database
        // access in the API surface; every action is an operation of the store
        for src in [include_str!("lib.rs"), include_str!("files.rs")] {
            for bad in ["tokio_postgres", "SELECT ", "INSERT ", "UPDATE ", ".query("] {
                assert!(!src.contains(bad), "API surface contains {bad:?}");
            }
        }
    }
}

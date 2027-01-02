//! The next step for every error the kernel reports. Code that knows a more precise step sets
//! its own `hint`; this table fills every error left without one, so no error leaves the
//! kernel without a next step. A build test checks that every error id in the kernel's source
//! has an entry, that API hints name no shell commands and that operator (command line) hints
//! name no HTTP requests.

/// Errors raised only by the operator's command line (`i3cm-server …`); their hints speak of
/// commands, all others of requests and the user interface.
pub const OPERATOR: &[&str] = &[
    "catalog.duplicate_reference",
    "catalog.duplicate_type",
    "catalog.format",
    "catalog.parse",
    "config.bad_value",
    "i18n.duplicate",
    "i18n.lang",
    "i18n.parse",
    "purge.not_confirmed",
    "purge.room_in_use",
    "purge.carrier_in_use",
    "purge.in_transaction",
    "module.not_installed",
    "module.no_sources",
    "module.development_only",
    "repair.not_a_room_end",
    "repair.reason_required",
    "repair.bad_room",
    "operator.exists",
    "upgrade.no_database",
    "upgrade.server_running",
    "upgrade.servers_unknown",
    "upgrade.running",
    "upgrade.not_finished",
    "upgrade.module_unresolved",
    "upgrade.no_data_dir",
    "upgrade.modules_not_ready",
    "restore.bad_input",
    "restore.export_missing",
    "restore.gap",
    "restore.module_missing",
    "restore.module_older",
    "restore.no_data_dir",
    "restore.not_pending",
    "restore.option_invalid",
    "restore.rows_conflict",
    "restore.tenant_exists",
    "restore.tenant_ambiguous",
    "restore.tenant_unknown",
    "restore.unknown_column",
    "restore.unknown_table",
    "restore.until_invalid",
    "redact.bad_input",
    "redact.no_data_dir",
    "redact.reason_required",
    "redact.who_required",
    "redact.required",
    "redact.unknown_attribute",
    "redact.invalid_value",
    "redact.freeze_structure",
];

/// The table: error id → next step.
pub const HINTS: &[(&str, &str)] = &[
    ("account.drone_fixed", "a drone account stays a drone; create a new account for a person or agent instead"),
    ("account.not_found", "check the account id; list accounts with GET /v1/types/base:Account/objects"),
    (
        "account.open_save_conflicts",
        "the person ends the open save conflicts first (GET /v1/save-conflicts), or repeat the delete with \"confirm\": [\"save-conflicts\"] (header I3cm-Confirm: save-conflicts) to delete them with the account",
    ),
    ("agent.bad_label", "give the agent a label of 1 to 100 characters"),
    ("agent.bad_mode", "invite the agent with mode \"own\" or \"read\""),
    ("agent.inactive", "reactivate the agent (POST /v1/agent-invitations/{id}/reactivate) or invite a new one"),
    ("agent.read_only", "this agent was invited read only: assign with \"mask\": \"read\", or invite another agent with mode \"own\""),
    (
        "agent.sponsor_inactive",
        "the person who invited the agent is deactivated or deleted; a tenant administrator reactivates the person first",
    ),
    (
        "agent.limit",
        "a person has at most 20 agents that are not revoked; revoke one you no longer use (DELETE /v1/agent-invitations/{id})",
    ),
    ("agent.token_expired", "the agent's token expired; invite the agent again (POST /v1/agent-invitations)"),
    ("agent.bad_name", "give the agent account a name of 1 to 100 characters"),
    (
        "agent.bad_room",
        "make the agent account in a room of the module's own tree: a declared room that is not a park room, or a room below one",
    ),
    ("agent.bad_sponsor", "name an active person as the new sponsor"),
    ("agent.not_found", "name an agent account this module made, as its carrier, the guardian role or its sponsor"),
    (
        "agent.not_requested",
        "let the person start the module's operation with a request of their own; hooks, schedules and agents cannot ask for an agent account",
    ),
    (
        "agent.not_sponsor",
        "only the agent account's sponsor gets a code or switches it on again; ask that person, or pass the account to another sponsor first",
    ),
    ("agent.token_required", "ask with a token that was not made in a browser session, not with the device cookie"),
    (
        "agent.module_limit",
        "a person sponsors at most 20 agent accounts of one module, switched-off ones included; delete one you no longer use",
    ),
    (
        "agent.deactivated_outside",
        "the account was switched off outside the module; a tenant administrator switches it on again while its sponsor is active",
    ),
    (
        "operation.secret_result",
        "mark secretResult only on an operation a request starts: not on a data source, a hook-only operation or a pane operation",
    ),
    (
        "grant.agent_reserved",
        "only the module's carrier or the account's sponsor assign it (another module only its own profile in its own room, in the sponsor's request), and never a profile that administers, grants, places, removes or blocks",
    ),
    ("module.not_carrier", "call this on a handle of a carrier of the module (impersonate)"),
    ("module.secret_result_needed", "mark the operation the request starts with secretResult: true"),
    ("module.timeout", "make the module code do less per call (smaller pages, cheaper filters) or continue in a further call"),
    ("after.unknown", "page on with the I3cm-Next of the previous page, passed back unchanged; start again without after"),
    ("aspect.bad_group", "group by one of the aspect's declared groupings"),
    ("aspect.bad_group_tabs", "give groupTabs at most one entry per groupBy level, with distinct tab names and columns of the entry type"),
    ("aspect.bad_icons", "map type names to icon files of the module: icons: { \"ns:Type\": \"file.svg\" }"),
    ("aspect.bad_node", "open a node the aspect lists; reload the aspect tree"),
    ("aspect.bad_tab", "give every tab a name and its columns distinct labels"),
    ("aspect.bad_sort", "sort by one of the columns the aspect declares"),
    ("aspect.no_file", "open a file the aspect lists for this object"),
    ("aspect.no_group", "open a group the aspect lists; a group with no object you can read does not exist for you"),
    ("aspect.no_tab", "open one of the tabs the aspect declares"),
    ("aspect.not_droppable", "drop objects only where the aspect accepts them"),
    ("aspect.not_writable", "this aspect is read-only here; edit the object itself"),
    ("aspect.sort_too_large", "sort by a column that is an attribute of the entry type, or open a deeper group"),
    ("aspect.tab_too_large", "export a deeper group, or read the tab page by page with offset and limit"),
    ("aspect.too_many_files", "write fewer files in one request"),
    ("aspect.unknown", "use an aspect of an active module; GET /v1/catalog lists them"),
    ("assignment.bad_mask", "leave \"mask\" out or set it to \"read\""),
    ("assignment.not_a_carrier", "assign profiles to accounts, groups or units only"),
    ("assignment.not_found", "list the assignments with GET /v1/assignments"),
    ("attribute.type_changed", "give the attribute a new name: an earlier version stored it with another type"),
    ("attribute.unknown", "use an attribute of the type or one of its supertypes; GET /v1/catalog lists them"),
    ("auth.account_inactive", "ask a tenant administrator to reactivate the account"),
    ("auth.expired_token", "sign in again or ask for a new token"),
    ("auth.invalid_token", "send a valid token as Authorization: Bearer <token>"),
    ("auth.missing_token", "send a token as Authorization: Bearer <token>"),
    (
        "auth.operator_session",
        "use the operator session only at /v1/operator/session, /v1/operator/tenants and /v1/operator/ui/pages; for anything else send your own token or sign in",
    ),
    ("auth.request_header_missing", "send X-I3cm-Request: 1 with requests that change something when signed in by the device cookie"),
    ("auth.revoked_token", "this token was revoked; ask for a new one"),
    ("auth.unused_token", "use the token once before it expires, or ask for a new one"),
    ("catalog.duplicate_reference", "rename one of the references in the module's types and pack the module again"),
    ("catalog.duplicate_type", "rename one of the types in the module and pack it again"),
    ("catalog.format", "build the catalog with typecat and load the file it writes"),
    ("catalog.parse", "build the catalog with typecat; the file must be its JSON output"),
    ("check.bad_module", "send the module's catalog as typecat writes it"),
    ("check.bad_path", "use paths inside the module package"),
    ("check.no_modules", "send at least one module to check"),
    ("check.busy", "repeat the check in a moment; checks of a tenant and of the instance run a few at a time"),
    ("check.not_development", "the catalog check runs on development instances only"),
    ("check.too_large", "send a smaller catalog, one module at a time"),
    ("config.bad_value", "correct the setting in the environment and start the server again"),
    ("content.bad_base64", "send the bytes base64-encoded, or upload them and pass the ticket"),
    ("content.inline_too_large", "upload larger files (POST /v1/upload-tokens) and pass the ticket"),
    ("content.media_type_missing", "name the media type with the content or with the upload"),
    ("content.none", "this object has no content yet; write it first"),
    ("content.source", "take content from an object you may read that has content"),
    ("create.no_part_reference", "create the object without sameWholeAs and link it to the whole yourself"),
    (
        "create.link_refused",
        "a module refused linking the new object to a whole of the model object: create it without sameWholeAs, or ask whoever may read the whole",
    ),
    ("create.no_rooms", "give a fallback room: \"sameRoomsAs\": {\"of\": \"<id>\", \"fallback\": \"<room>\"}"),
    ("create.one_room", "create a room or an assignment with room, in one room"),
    ("create.room_and_same_rooms", "give either room or sameRoomsAs"),
    ("database.schema_busy", "try again when the servers of the database are idle, or stop them for the upgrade"),
    (
        "defaultView.bad_definition",
        "write @defaultView({ icon: \"file.svg\", iconRule: { attr, map }, views: [\"ns:aspect\"], provider: \"op\" }) with iconRule, views and provider optional",
    ),
    ("defaultView.icon_rule", "name an enumeration of the type or a supertype in iconRule.attr, and only its values as keys of map"),
    ("defaultView.icon_weight", "give @iconWeight a whole number from 0 to 1000"),
    (
        "defaultView.provider_bad_answer",
        "answer {\"objects\": {\"<id>\": {\"values\": {...}, \"fields\": [{\"key\", \"value\"}]}}} with text, numbers or booleans only, within the limits of the view provider",
    ),
    ("defaultView.provider_not_data_source", "mark the operation named in provider with dataSource: true in module.ts"),
    ("defaultView.provider_unknown", "name an operation of the module that declares the type, as provider: \"op\" or \"ns:op\""),
    ("defaultView.text_missing", "add the message <ns>-<Type>--view-description to the module's .ftl file of that language"),
    ("defaultView.view_duplicate", "name each view once in views"),
    ("defaultView.view_type", "name only views whose entry type is the type or a supertype"),
    ("defaultView.view_unknown", "name an aspect of the module or of a module in its requires (module.ts)"),
    ("device.bad_name", "name the device with at most 100 characters, not starting with `personal tool`"),
    ("device.not_found", "list your devices with GET /v1/devices"),
    ("device.too_many", "revoke a device you no longer use (DELETE /v1/devices/{id}), then redeem a new invitation"),
    ("drone.bad_name", "name the drone with letters, digits and dashes"),
    ("drone.not_a_drone", "call GET /v1/drones/me with the token of a drone account; administrators read drones with GET /v1/drones/{id}"),
    ("droneconfig.bad_settings", "write the settings as a JSON object, for example {\"batch\": 10}"),
    ("droneconfig.secret", "keep credentials in the environment of the drone, not in its configuration"),
    (
        "events.gone",
        "read the head (GET without after), then the current state again (type listing with where=), and subscribe from the head",
    ),
    ("events.too_many", "close streams you no longer need before opening another"),
    ("events.wait_too_long", "wait at most the documented time per request and ask again"),
    ("failure.bad_message", "give a short message without content of the object (1 to 1000 characters) and put technical details into log"),
    ("failure.bad_type", "declare @retries on the processing type and let typecat generate its failure type"),
    ("failure.kernel_only", "resolve the failure through the failure list (retry or discard); only the kernel attaches failure types"),
    ("failure.log_too_large", "keep only technical details in the log (step, error code, ids), at most 64 KiB"),
    ("failure.not_attached", "report the failure with a processing type the object carries"),
    ("failure.not_found", "list the open failures with GET /v1/failures"),
    ("failure.not_processing", "report the failure with a type that declares @retries"),
    ("failure.open", "wait until an administrator retries or discards the failure"),
    ("failure.written_in_order", "report the failure before the operation writes the object, or in a later call"),
    (
        "filter.bad_first",
        "give first an n from 1 to 1000 and at most 3 keys each in per and order: attributes or _createdAt, in per also _room or a reference end reaching one object; no %me or _hidden in where",
    ),
    ("filter.not_bindable", "bind only filters the module declares as bindable"),
    (
        "filter.open_work_me",
        "write the filter of open work without %me, also in the named filters it uses: whether work is open does not depend on who asks",
    ),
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
    ("generator.running", "repeat the request when the run is done"),
    ("generator.origin", "this generator belongs to its origin (module, tenant or user); only it changes it"),
    ("generator.tenant_limit", "delete a generator the tenant no longer needs, or ask the operator to raise the limit"),
    ("generator.too_frequent", "use FREQ=HOURLY or a coarser rule"),
    ("generator.too_many", "delete a generator you no longer need"),
    ("generator.too_many_templates", "combine templates or create a second generator"),
    ("group.unit", "use a unit as the group's unit"),
    ("group.unsupported_attribute", "group by an attribute the listing supports"),
    ("hide.inherited", "the object is hidden through its whole: unhide the whole, or take the object out of it"),
    ("hide.structural", "hide the objects that hold the data; rooms, groups, accounts, assignments and module records stay visible"),
    ("i18n.duplicate", "remove the duplicate message from the module's translations and pack it again"),
    ("i18n.lang", "name translation files by language code, e.g. de.ftl"),
    ("i18n.parse", "correct the Fluent syntax in the module's translations and pack it again"),
    ("icon.attribute", "remove the attribute: icons take presentation attributes only, no style and no event handlers"),
    ("icon.color", "colour the icon with currentColor or none; the frame gives the colour"),
    ("icon.element", "keep to the elements of plain vector icons (svg, g, path, circle, rect, …): no script, style, image or text"),
    ("icon.external", "refer only to elements of the same file (#id, url(#id))"),
    ("icon.missing", "put the SVG file into the module's ui/icons/ and name it in icon, iconRule or icons (or in the icon of a page)"),
    ("icon.not_svg", "keep only .svg files in ui/icons/"),
    ("icon.too_large", "simplify the icon to at most 32 KiB"),
    ("idempotency.bad_key", "send an Idempotency-Key of 1 to 255 visible ASCII characters"),
    ("idempotency.conflict", "use a new Idempotency-Key for a different request"),
    ("idempotency.in_progress", "wait and repeat the same request with the same key"),
    ("idempotency.secret_result", "the answer carried a secret that is not kept; ask again with a new Idempotency-Key"),
    ("index.bad_front_matter", "keep the front matter as YAML between --- lines"),
    ("index.body_readonly", "change only the front matter of this file"),
    ("index.not_utf8", "write the file as UTF-8"),
    ("index.reserved_field", "leave fields starting with _ unchanged"),
    ("integrity.not_unique", "choose a value no other object has"),
    ("integrity.violated", "keep the references the type requires"),
    ("invitation.bad_ttl", "give the lifetime in hours, 1 to 720 (default 72)"),
    ("invitation.expired", "ask for a new invitation"),
    (
        "invitation.inactive",
        "activate the account first (attribute `deactivated` false), then invite it; an agent's invitation also needs its person active",
    ),
    ("invitation.not_found", "list the invitations with GET /v1/invitations"),
    ("invitation.not_human", "invite a person account; agents and drones get tokens (POST /v1/tokens, POST /v1/drones)"),
    ("invitation.rate_limited", "wait a minute, then try the link again"),
    ("invitation.revoked", "ask for a new invitation"),
    (
        "invitation.session_active",
        "confirm that this browser switches to the invited account (repeat with \"replace\": true), or sign out first",
    ),
    ("invitation.ttl", "give ttlMinutes 1 to 60 and tokenDays 1 to 365"),
    ("invitation.unknown", "check that the whole link was copied, or ask for a new invitation"),
    ("invitation.used", "an invitation is redeemed once; ask for a new one for this device"),
    ("list.unsupported_attribute", "filter or sort by an attribute the listing supports"),
    ("list.where_combined", "use either where= or the simple filters, not both"),
    ("lock.bad_mode", "lock with mode write, read or delete"),
    ("lock.bad_ttl", "choose a ttl within the documented limit"),
    ("lock.held", "wait for the lock to expire or be released, or ask its holder"),
    ("lock.not_in_lock", "release only objects the lock holds"),
    ("lock.objects", "lock between one and the documented number of objects"),
    ("lock.source", "lock objects by ids or by a filter, not both"),
    ("lock.too_many", "release locks you no longer need"),
    ("lock.unknown", "the lock expired or was released; lock the objects again"),
    ("module.code_changed", "make the modules directory writable only by the server, then restart"),
    (
        "module.code_mismatch",
        "install a version of the module built against the WIT interfaces of this kernel (or run a kernel that offers them), then restart",
    ),
    ("module.code_invalid", "install the module again from a package built for this kernel, then restart"),
    (
        "module.kernel_feature_missing",
        "upgrade the kernel to a version that lists the feature in GET /v1/version, or install a version of the module that does not need it",
    ),
    (
        "operation.grants_without_human",
        "mark the operation humanOnly: true (hookOnly: true when only hooks run it), or let its carrier go without a profile that carries grant",
    ),
    ("tenant.bad_time_zone", "use an IANA name such as Europe/Berlin"),
    ("module.bad_part", "install the module again; a part is <module>.json holding that module only, and base comes with the kernel"),
    ("module.schedule_running", "wait until the running schedule has finished, then ask again"),
    (
        "module.upgrade_pending",
        "the module's last sync failed in this tenant, or its lifecycle hooks did not run for its installed version there; the operator repeats them with POST /v1/operator/modules/sync once the cause is gone",
    ),
    (
        "operation.direct_only",
        "start the operation with a request of your own (POST /v1/modules/<module>/ops/<op>); module code, hooks, schedules and generators cannot run it",
    ),
    (
        "operation.pane_only",
        "look at or type into the agent's pane with GET /v1/agents/<agent>/pane or POST /v1/agents/<agent>/pane/keys; the operations behind a pane run only there",
    ),
    (
        "operation.human_only",
        "a person runs this operation with their own sign-in or token; agent accounts, drones and module carriers cannot",
    ),
    (
        "operator.unknown_job",
        "sync jobs live in the server process that started them (the last 100); ask that container, or start the sync again",
    ),
    ("tenant.syncing", "repeat after Retry-After seconds; the tenant is being brought to the installed module versions"),
    (
        "module_sync.lock_timeout",
        "another container's sync of the tenant held its lock too long (a hanging module hook?); see that container's log, or raise I3CM_MODULE_SYNC_LOCK_TIMEOUT; the sync is tried again",
    ),
    (
        "module.untrusted",
        "install the module's package again, signed by a key the server trusts (built-in, I3CM_TRUSTED_KEYS, I3CM_TRUSTED_KEYS_FILE)",
    ),
    ("module.active", "deactivate the module in every tenant first"),
    (
        "module.bad_art",
        "ask with read, write, remove, delete, freeze, derive, history, hide or create@ns:Type (write@ns:Type asks for one type)",
    ),
    ("module.bad_op", "call an operation the module declares"),
    ("module.catch_up_value", "give the new required attribute a value for existing objects"),
    ("module.content_too_large", "send large originals as uploads in parts"),
    ("module.depth", "reduce the nesting of module calls"),
    ("module.development_only", "install unsigned packages on development instances only, or sign the package"),
    ("module.error", "the module rejected the request; see its description"),
    ("module.impersonate_denied", "the operation may act only as the carriers it declares"),
    ("module.inactive", "ask a tenant administrator to activate the module"),
    ("module.no_carrier", "declare a carrier in the module; schedules run as it"),
    ("module.no_runtime", "the server runs without module code; the operator enables it"),
    ("module.no_sources", "pack the module with its sources and install it again"),
    ("module.not_installed", "install the module package with i3cm-server module install first"),
    ("module.bad_get_options", "send the options of get-with as a JSON object with ends (a list of end names), or an empty string"),
    (
        "module.bad_may_options",
        "send the options of may-with as a JSON object with fallback (a room) and exceptOwn (true or false), or an empty string",
    ),
    ("module.read_only", "write in an operation or an after hook, not in a before hook or an operation marked as a data source"),
    ("module.stale", "nothing to do while the rollout runs; once the containers run the same module state the tenant is synced to it"),
    ("tools.too_large", "narrow the call: -maxdepth N, a deeper working directory or path, or a more specific aspect"),
    ("module.not_data_source", "mark the operation `dataSource: true` in its module, or call it with call()"),
    (
        "aspect.unknown_function",
        "the node declares no function of that name that the kernel runs; see the node's functions (those with an op)",
    ),
    ("aspect.bad_params", "send the parameters of a function as a JSON object"),
    ("aspect.too_many_ids", "locate at most 100 objects per request"),
    ("module.hook_only", "the operation runs only as a hook of its module; call the operation the module offers for this instead"),
    ("instance.no_generation", "start the instance again; if it keeps failing, check the server_generation sequence of the database"),
    ("worker.out_of_memory", "give the worker smaller inputs; work that needs more memory belongs in a drone"),
    ("module.requires_inactive", "activate the modules this one requires first"),
    (
        "module.requirement_held",
        "the module it requires (requires) is held in this tenant; fix the cause of that module's failure, then the operator repeats the sync with POST /v1/operator/modules/sync, which sets up both",
    ),
    ("module.too_many_uploads", "split the work into several orders or let a drone upload the files"),
    ("module.trap", "the module code failed; report it to the module's authors"),
    ("module.unknown_carrier", "use a carrier the module declares"),
    ("module.unknown_schedule", "run a schedule the module declares; GET /v1/catalog lists them"),
    ("module.unknown_operation", "call an operation the module declares; GET /v1/catalog lists them"),
    ("object.bad_id", "pass the object's id (a UUID)"),
    ("object.not_found", "check the id; you may lack read access to the object"),
    ("objects.too_many", "ask for fewer objects in one request"),
    ("operator.bad_request", "send the fields the operator request expects"),
    (
        "operator.exists",
        "the instance has its operator tenant already; give more people base:operator there instead of creating a second one",
    ),
    ("operator.last", "give another active person base:operator in the operator tenant first, then repeat the request"),
    ("operator.no_tenant", "the operator creates the operator tenant of the instance first; until then this part is not available"),
    (
        "operator.session_required",
        "open an operator session with POST /v1/operator/session and your own token, then send it as Authorization: Bearer <session>",
    ),
    ("host.exists", "a host of this name exists already; choose another name or change the existing host"),
    ("host.bad_name", "name the host with 1 to 64 letters, digits, underscores and hyphens"),
    ("host.bad_value", "send the budgets and confirmGeneration as whole numbers of at least 0"),
    ("host.bad_window", "give restartWindow as \"always\", \"HH:MM-HH:MM\" in UTC, or null"),
    ("host.bad_holder", "name the lock holder with at most 200 characters, or leave it out"),
    ("host.changed", "a deployment was moved to the host while it was being replaced; repeat the request"),
    ("host.active", "replace the host's controller account through POST /v1/operator/hosts/{id}/account instead of deleting it"),
    ("host.renew_limit", "the controller renewed its token today already; use the new token, or wait 24 hours"),
    (
        "registry.bad_request",
        "send {\"listVersion\", \"entries\"} with a source of letters, digits, '.', '-', '_' or '+' that starts with a letter or digit",
    ),
    (
        "registry.bad_entry",
        "give each entry kind, name and version; a package sha256 and length, an image digest; a changed artefact needs a new version",
    ),
    ("registry.stale_list", "write the list with a higher listVersion than the one stored; the same version must carry the same entries"),
    ("registry.not_found", "name an entry of the catalog by its source, name and version"),
    ("registry.no_signature", "ask the publisher to add a signature to the registry entry, or install the package from its file"),
    ("registry.unreadable_entry", "ask the publisher to fix the registry entry; name another version to install that one"),
    ("install.not_offered", "ask the operator of the instance to offer the module (GET /v1/registry lists what is offered)"),
    ("install.withdrawn", "install another version that is offered; this one was withdrawn from the catalog"),
    ("install.version_conflict", "install the version that is on the instance, or ask the operator to change the version for all tenants"),
    ("install.not_installable", "the kernel, the database and the controller are renewed by a person, not through installs"),
    ("install.exists", "the tenant has an install of this module already; follow it with GET /v1/installs/{id}"),
    ("install.requires", "install or activate the modules the package requires first"),
    ("install.active", "an active module cannot be taken back yet"),
    ("install.mandatory", "a mandatory module stays in every tenant"),
    (
        "install.supertype_changed",
        "keep the supertypes (extends) of a type that has objects (only base:Folder may be added on top); for data the existing objects need, declare a new type with @requires and attach it in the module's upgrade hook",
    ),
    ("install.no_version", "pack the module again with a version (module.version in module.ts, or the version given to pack)"),
    (
        "install.version_mismatch",
        "name the package file <module>-<version>.tar.gz with the version its module.json declares, or pack it again with that version; for a registry entry, ask the registry's publisher to correct it",
    ),
    ("install.name_mismatch", "ask the registry's publisher to correct the entry: it names another module than its package holds"),
    (
        "install.rate",
        "a tenant requests at most 3 installs of new packages in 24 hours; wait, or install a package that is on the instance",
    ),
    ("install.window_closed", "wait for the host's restart window, or ask the operator to confirm the install (confirmRestart)"),
    ("install.other_host", "another host's controller serves this install; the host that fetched the package carries it out"),
    ("install.not_found", "name an install of your tenant (GET /v1/installs)"),
    ("install.bad_request", "send the fields the install request expects"),
    (
        "install.bad_state",
        "move an install requested, fetching, waiting_restart, syncing in that order, or to failed; active is the kernel's",
    ),
    (
        "host.locked",
        "another controller holds the host's lock; wait until it expires (5 minutes after its last renewal) or stop the other controller",
    ),
    ("report.bad_request", "send the report as a JSON object"),
    ("report.too_large", "keep the report under 256 KiB: leave out logs and long lists"),
    ("report.secret", "remove tokens and other secrets from the report; it is kept and read by the operator"),
    ("deployment.bad_request", "send the fields the deployment request expects: tenant, drone, module, form and optionally host"),
    ("deployment.bad_value", "send state, host, egress and recoverAllowed with the types the API documentation names"),
    (
        "deployment.bad_drone",
        "name an active drone account of the tenant that runs in no other deployment, or, when the login of a drone form is taken by an account the kernel did not make, delete that account",
    ),
    ("deployment.bad_egress", "give outbound targets as host:port with port 443, 465 or 993, at most 30"),
    ("deployment.exists", "the drone account runs in a deployment already; change that one instead"),
    (
        "deployment.bad_state",
        "approve a requested or stopped deployment and stop an approved or running one; running follows the first acknowledged token",
    ),
    ("deployment.no_host", "give the deployment a host (\"host\") in the same request or before approving it"),
    ("deployment.no_drone", "the deployment has no drone account; create one in the tenant and a new deployment for it"),
    (
        "deployment.egress_not_requested",
        "approve only outbound targets the module's drone form asks for, or names within its frame for dynamic targets",
    ),
    ("deployment.not_approved", "the operator approves the deployment first; a stopped deployment gets no token"),
    (
        "deployment.active",
        "the operator stops the deployment of this drone account or tenant first (PATCH /v1/operator/deployments/{id} with state stopped)",
    ),
    ("bridge.bad_reason", "give the reason start, due, replace or recover"),
    ("bridge.bad_note", "keep the note to at most 200 characters, without control characters or secrets"),
    (
        "bridge.reason_mismatch",
        "ask with the reason the desired state implies: start before the first token, due when tokenDue is set, replace after a host change, recover only after the operator allowed it",
    ),
    (
        "bridge.retry_limit",
        "the provisional token was replaced 5 times; let it lapse (10 minutes) and ask again, or find out why the answers are lost",
    ),
    (
        "bridge.cap",
        "the deployment received its tokens for the last 24 hours; wait, or ask the operator to look at why the drone needs so many",
    ),
    (
        "bridge.not_provisional",
        "acknowledge the provisional token the bridge issued last for this deployment; an acknowledged or replaced one needs nothing more",
    ),
    (
        "module.drones_invalid",
        "fix the drone forms of the module (i3cm/drones.json, the drone manifest schema format 2) as the error's path and reason say, and pack the module again",
    ),
    (
        "claim.bad_hash",
        "give the SHA-256 the future administrator's claim command printed: 64 hexadecimal digits, a new one for every tenant",
    ),
    (
        "claim.invalid",
        "make a new secret with the claim command and ask the operator for a new claim of the tenant with its hash (POST /v1/operator/tenants/{id}/claim); a claim is redeemed once within 7 days",
    ),
    ("claim.redeemed", "a claim of this tenant was redeemed already, or it was created without one: its administrators invite people"),
    ("signin.not_local", "open the installation on this machine (http://localhost); people sign in over plain HTTP only from here"),
    ("operator.install_note", "the installation is in force after the next start of the server"),
    ("order.aborted", "let a failed call of module code end the operation instead of catching it and going on"),
    ("order.bad_expect", "use the id and _version of an object read earlier"),
    ("order.bad_local", "give the object another ref; this name is reserved"),
    ("order.bad_ops", "send ops as a list of operations"),
    ("order.duplicate_ref", "give every created object its own ref"),
    ("order.empty", "send at least one operation"),
    ("order.no_types", "create objects with at least one type"),
    ("order.retry", "repeat the request; it collided with a parallel one"),
    ("order.too_many_events", "split the order into smaller ones"),
    ("order.unknown_ref", "refer only to refs created earlier in the same order"),
    ("order.unlink_form", "unlink one link by `reference` and its `id`, or all links at an end by `id` and `end`"),
    (
        "pane.agent_ref",
        "give the pane type exactly one reference to base:AgentAccount (or a subtype): it says which agent an object stands for",
    ),
    ("pane.ambiguous", "keep one pane object per agent: delete or end the others, or ask the module that offers the panes"),
    ("pane.bad_type", "name a type of the module itself in pane.type"),
    ("pane.keys_too_long", "send the input in parts of at most 1,024 characters"),
    (
        "pane.no_provider",
        "check the agent account id; the agent registers its pane itself, and you need read on that object (ask whoever started the agent)",
    ),
    ("pane.token_required", "type into a pane with your own token (i3cm sendkeys), not with the browser sign-in or a token made in it"),
    ("pane.not_direct", "mark the operations behind pane.show and pane.keys directOnly: true (or humanOnly: true)"),
    ("pane.unknown_operation", "name operations the module declares in pane.show and pane.keys"),
    ("page.bad_art", "name a single art in the page's requires.may (read, write, create, ...), not *"),
    ("page.foreign_room", "name root or a room the module declares in the page's requires.may"),
    (
        "page.name",
        "give each page of a module its own name of lowercase letters, digits and dashes, not one the frame keeps for its own pages",
    ),
    ("page.no_icon", "give the work page an icon: an SVG file of the module under ui/icons/"),
    ("page.no_main", "declare a work page named main: the module's link opens it"),
    ("page.no_template", "add <template data-page=\"<module>\" data-name=\"<page>\"> for the page to the module's template file"),
    (
        "page.not_required",
        "add the module of the profile or type to the module's requires, or name a profile or type of this module or of base",
    ),
    ("page.operator_requires", "drop requires from the operator page: only the operator sees it"),
    (
        "page.requires_empty",
        "name at least one profile, a right (may) or tenantAdmin in the page's requires, or drop requires so everyone who sees the module sees the page",
    ),
    ("page.requires_unknown", "name profiles and types the catalog defines in the page's requires"),
    ("page.title_missing", "give the page a title"),
    ("page.undeclared_template", "declare the page in the module's pages or remove its template"),
    ("page.unknown_field", "give a page only name, level, title, titleKey and requires"),
    ("page.unknown_level", "use one of the levels work, self, useradmin, moduleadmin, tenantadmin, operator"),
    (
        "partOf.kernel_object",
        "rooms, groups, memberships, assignments, save conflicts, compartments and objects the kernel manages are never parts over a module's reference: link a module object instead",
    ),
    (
        "delete.part_refused",
        "a module refused deleting a part of the object: ask whoever may read the part, or detach it from the object first",
    ),
    ("delete.parts_changed", "the object got a part while the delete was prepared: send the delete again"),
    (
        "link.replace_refused",
        "a link the replacing link would end cannot be ended: ask whoever may read its other end, or end that link first",
    ),
    ("link.replace_changed", "the links at the full end changed while module code ran: send the order again"),
    ("unlink.refused", "a link at this end cannot be ended: ask whoever may read its other end to end it"),
    ("partOf.too_deep", "attach the part to a whole higher up: parts of the same type nest at most four levels deep"),
    (
        "object.second_whole",
        "an object is a part of one whole only: end its links to its other wholes in the same order (unlink, or link with replace over the same reference); `count` says how many of its wholes you may read",
    ),
    ("partOf.too_many_wholes", "a change of a part versions every whole above it; split the order, or link fewer wholes over @partOf"),
    ("path.ambiguous", "name the type of the step explicitly"),
    ("path.arguments", "pass the number of arguments the function takes"),
    ("path.bad_filter", "write the filter in the documented filter language"),
    ("path.bad_room_step", "continue the path from the room to the people, e.g. _room.roomProject.projectMembers = %me"),
    ("path.hidden_in_catalog", "filter on `_hidden` in a query (where=) with the right `hide`; a catalog filter cannot depend on it"),
    ("path.freezable_in_query", "use `_freezable` in a named filter of the catalog and query with that filter alone (where=@ns:name)"),
    ("path.function_not_allowed", "use only functions allowed in this place"),
    ("path.rights_form", "rights paths take the documented forms only"),
    ("path.syntax", "check the path syntax against the filter language documentation"),
    ("path.too_long", "use a shorter path"),
    ("path.unknown_attribute", "use an attribute of the type at this step"),
    ("path.unknown_function", "use a function of the filter language"),
    ("path.unknown_step", "use a reference end or attribute of the type at this step"),
    ("path.unknown_text", "use a text type the catalog defines"),
    ("precondition.bad_if_match", "send If-Match with the ETag of the object read earlier"),
    (
        "settings.not_requested",
        "module code reads a person's settings in an operation or hook of the person's own request, not in schedules or generators",
    ),
    ("profile.reserved", "base:self is assigned by the kernel at a person's own room only; give the profile the rights it needs instead"),
    ("profile.guardian_not_allowed", "only the module base brings guardian profiles; give the profile the rights it needs instead"),
    ("profile.foreign_room", "name only rooms of modules the module requires"),
    ("assignment.alone", "a base:Assignment carries no other type: create it with only the link of its holder"),
    ("assignment.fixed", "an assignment does not change: delete it and create a new one"),
    ("membership.fixed", "group and member of a membership do not change: delete it and create a new one"),
    ("grant.beyond_own", "assign only profiles whose rights you hold yourself at that room"),
    ("grant.reserved", "this assignment is reserved for a tenant administrator, the module's carrier or the module sync"),
    ("rooms.bad_path", "declare the parent room of a path too (`park` exists without being declared)"),
    ("park.bad_type", "name types of the module itself or of a module in `requires`"),
    (
        "assurance.bad_reference",
        "name a data end of the assurance's type that points at base:Room, and either requires or profile with excludes",
    ),
    (
        "assurance.violated",
        "undo the assignment, membership or room change that breaks the assurance named in params, or ask the module's maintainer",
    ),
    ("module.assurance_failed", "fix the data that breaks the module's assurance in this tenant, then let the module sync run again"),
    ("module.not_found", "use the name of a module installed on this server"),
    ("module.too_many_sections", "let the lifecycle hook do more per section, or fix a hook that never stops answering more"),
    ("placement.bad_name", "give every placement rule a name of its own in its module, without ':'"),
    (
        "placement.bad_target",
        "name a declared room (@path), a data end on base:Room, or one step end.end2 on the same side of the park boundary",
    ),
    ("placement.denied", "the module's carrier profiles need this right; tell the module's maintainer"),
    ("placement.end_reserved", "set this end through the module's own operation; only the module sets the rooms its rules read"),
    ("placement.last_room", "give the object another room first, or let the rule keep holding"),
    ("placement.no_fallback", "give the rule a fallback room (@path), or trigger it by a required reference"),
    ("placement.no_target", "set the room the rule reads (through the module), or let the rule stop holding"),
    ("placement.trigger_not_datum", "trigger the rule by an attribute or a data end of its type"),
    ("repair.not_a_room_end", "name an end a placement rule or assurance reads its rooms from (see the module's declarations)"),
    ("repair.reason_required", "give --who and --reason"),
    ("repair.bad_room", "name a live room other than the root, on the object's side of the park boundary"),
    ("module.section_state_too_large", "hand on a cursor (the last id done), not the data"),
    ("module.section_hook_gone", "keep the hook declared until its sections end, or let the operator run the sync again after a fix"),
    ("park.write_reserved", "a park room is written only by its module (its carrier with impersonate, or the module sync)"),
    ("park.type_not_allowed", "keep only the types the module names in `park.types` in its park room"),
    ("park.rate", "wait a minute before looking again"),
    ("type.moves_with_host_not_facet", "put @movesWithHost only on a type with @requires, @requiresAll or @imprintsOn"),
    ("type.brings_managed", "require the base type with @requires instead of bringing it"),
    ("carrier.name_taken", "rename the carrier or the room: a carrier and a declared room path share the module's names"),
    (
        "base.managed",
        "modules, profiles and registered rooms and carriers come from the module packages: activate the module or install a new version instead",
    ),
    ("module.unknown", "name an active module of the tenant (GET /v1/modules lists them)"),
    ("room.park_boundary", "create a new object from it in the other room"),
    ("settings.no_type", "name an active module that declares a subtype of base:PersonSettings (GET /v1/settings lists them)"),
    ("settings.not_person", "settings belong to people: sign in as a person"),
    ("settings.exists", "update the existing settings object of this module (GET /v1/settings/{module} names it)"),
    ("settings.multiple", "declare one subtype of base:PersonSettings in the module and put every setting there"),
    ("type.settings_implied", "drop the @brings or @imprintsOn that joins settings of a person to another type"),
    (
        "hook.save_conflict",
        "drop the hook: no module code runs on base:SavedDocument or base:SaveConflict; hook the type of the original instead",
    ),
    ("type.imprints_on_save_conflict", "drop the @imprintsOn that names base:SavedDocument or base:SaveConflict"),
    ("settings.not_personal", "settings of a person lie only in the person's own room: write them with PUT /v1/settings/{module}"),
    (
        "personal.type_not_allowed",
        "a person's own room holds only the person's settings (subtypes of base:PersonSettings) and the save conflicts the kernel keeps there; create the object in another room",
    ),
    ("config.no_type", "name an active module that declares a subtype of base:ModuleConfig"),
    ("config.exists", "update the existing configuration object of the module (GET /v1/modules/{module}/config)"),
    ("config.multiple", "declare one subtype of base:ModuleConfig in the module and put every setting there"),
    ("profile.bad_assign", "write assign as person, account or data"),
    ("color.bad_start", "write color as { start: n } with an integer n from 0"),
    ("profile.unknown", "assign a profile of an active module; GET /v1/catalog lists them"),
    ("upgrade.no_database", "point I3CM_DATABASE_URL at the database of the instance to upgrade"),
    (
        "upgrade.server_running",
        "stop every server of the instance, then run upgrade-012 again (a server stopped without shutting down counts until its heartbeat is older than its I3CM_INSTANCE_ALIVE)",
    ),
    (
        "upgrade.servers_unknown",
        "the database records no heartbeats: stop every server of the instance yourself, then repeat with --servers-stopped",
    ),
    ("upgrade.running", "upgrade-012 is writing to this database: wait for it to end, then start the server or the next run"),
    (
        "upgrade.not_finished",
        "run upgrade-012 and read notReady: --apply for pending tenants, --accept-dropped <tenant> for dropped profiles, empty the tables of unmoved rows, find the missing blobs",
    ),
    (
        "upgrade.module_unresolved",
        "install a version of the named module that loads, or deactivate or remove it in the tenant; --accept-dropped does not clear this",
    ),
    ("upgrade.no_data_dir", "set I3CM_DATA_DIR (or --data-dir) to the data directory of the instance"),
    ("upgrade.modules_not_ready", "install a version of the module that loads (see modules.notLoaded), or run with --allow-not-loaded"),
    ("purge.not_confirmed", "repeat with --confirm <tenant name> (operator surface: \"confirm\")"),
    ("purge.room_in_use", "purge the objects inside the room, not the root room or a module room"),
    ("purge.in_transaction", "repeat the purge once the open transaction that wrote the object has ended or was aborted"),
    ("purge.carrier_in_use", "carriers belong to their module; remove the module from the tenant instead"),
    (
        "redact.bad_input",
        "write the redaction as {\"object\", \"reason\", \"attributes\"?, \"texts\"?, \"content\"?: {\"ticket\", \"deleteBlob\"?, \"mediaType\"?, \"filename\"?}}, each attribute once, and name at least one replacement",
    ),
    ("redact.reason_required", "say why the object is redacted in \"reason\" (1 to 2000 characters)"),
    ("redact.who_required", "name who is responsible with --who (1 to 200 characters)"),
    ("redact.required", "give the required attribute a replacement value instead of null"),
    (
        "redact.unknown_attribute",
        "name attributes as ns:Type.attribute of a type, texts by text type and the content only where the object carried them",
    ),
    ("redact.invalid_value", "give a replacement that fits the attribute's value type, or a string or null for a text"),
    (
        "redact.freeze_structure",
        "the object stays unchangeable for good after the redaction; confirm with --freeze-structure (operator surface: \"freezeStructure\": true) or leave it",
    ),
    ("redact.no_data_dir", "give --data-dir (or I3CM_DATA_DIR) so the replaced files can be removed, or leave out deleteBlob"),
    ("qr.bad_amount", "give the amount in euros as a decimal with a point and at most two decimals, 0.01 to 999999999.99"),
    ("qr.bad_bic", "give the BIC with 8 or 11 letters and digits, or leave it out"),
    ("qr.bad_ec_level", "give ecLevel as L, M, Q or H for a text; leave it out for a transfer (girocode)"),
    ("qr.bad_iban", "check the IBAN: country code, check digits and account number as the bank states them"),
    ("qr.bad_info", "give at most 70 characters on one line for info"),
    ("qr.bad_name", "give the beneficiary's name with 1 to 70 characters on one line, without invisible characters"),
    ("qr.bad_purpose", "give a purpose code of four upper case letters, such as GDDS, or leave it out"),
    ("time.bad_request", "send an empty object for now and today in the tenant's zone, or one with the key local and a wall-clock time"),
    ("time.bad_local", "write the wall-clock time as YYYY-MM-DDTHH:MM or YYYY-MM-DDTHH:MM:SS, without zone or offset"),
    (
        "qr.bad_reference",
        "check the RF creditor reference (RF, two check digits, up to 21 letters or digits), or give the text as remittance",
    ),
    ("qr.bad_remittance", "give either reference or remittance, the remittance with at most 140 characters on one line"),
    ("qr.bad_request", "send JSON with exactly one of text and girocode, and optionally ecLevel"),
    ("qr.too_large", "shorten the text or the fields of the transfer; a text fits more at a lower ecLevel (maxBytes names the limit)"),
    ("query.bad_after", "pass the after value the previous page returned"),
    ("query.bad_filter", "write where= in the documented filter language"),
    ("query.path_not_allowed", "filter on attributes of the listed type here"),
    ("query.hidden_needs_right", "only a caller with the right `hide` filters on `_hidden`; leave it out"),
    ("query.unknown_attribute", "use an attribute of the listed type"),
    ("reference.bad_id", "pass the link's id (a UUID)"),
    ("reference.inherits_any", "inherit rights only from a named type: give the reference a target type instead of *"),
    ("reference.inherits_without_part", "mark the reference as part of (@partOf) or drop @inheritsRights"),
    (
        "reference.part_of_list",
        "declare the @partOf reference as a single reference (Ref<T, End>, not Ref<T, End>[]): an object is a part of at most one whole",
    ),
    (
        "reference.weak_not_allowed",
        "drop @weak, or make the reference no part-of and its ends optional (`reason`: `partOf` or `required`): a weak link ends when its target is deleted",
    ),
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
    ("folder.cycle", "place a folder only in a folder that is not inside it"),
    ("folder.two_wholes", "hang a sub-folder only over parent, and a top folder only on its object; unlink the other whole first"),
    (
        "folder.coincident_parent",
        "move the room instead: the kernel keeps the parent folder of a coincident structure equal to its room's parent",
    ),
    ("folder.coincident_items", "place the object in the room of the coincident structure instead of filing it"),
    ("folder.coincident", "place the object in the room or take it out of it; a room kind may offer folder operations"),
    ("folder.compartment_fixed", "a compartment goes with its folder; file into it or create a sub-folder in it"),
    ("folder.type_not_accepted", "file an object of a type the folder type accepts (GET /v1/folders/{id} lists accepts)"),
    (
        "folder.attach_room",
        "create the coincident structure with base:Room and base:Folder in one create; a type whose objects are rooms does not get base:Folder later",
    ),
    (
        "folder.move_blocked",
        "end or let expire the open transactions of the tenant that hold objects of the type; the next module sync moves the objects",
    ),
    ("folder.item_unknown", "list what the folder files with GET /v1/folders/{id}/items"),
    ("folder.not_a_folder_type", "name base:Folder or a module type that derives from it, or leave out type for the parent's folder type"),
    ("folder.bad_cursor", "start the list again without cursor, or pass the next of the previous page"),
    ("folder.coincident_fixed", "delete the coincident structure instead; it stays a room and a folder while it exists"),
    (
        "folderTypes.bad_definition",
        "declare folderTypes as [{ type, compartments?, upload?, accepts?, itemsFrom?, nameFrom?, children? }] with a subtype of base:Folder of the module",
    ),
    (
        "roomKinds.bad_definition",
        "declare roomKinds as [{ name, title, serves?, folder?, folderOperations?, seats: [{ name, title, profiles, single?, fill?, operation? }] }]",
    ),
    ("room.kind_unknown", "name a room kind of an active module as <module>:<kind> (GET /v1/catalog lists roomKinds)"),
    ("room.kind_foreign", "only a carrier of the module that declares a room kind gives a room that kind, not even a guardian"),
    ("install.dry_run_unsupported", "install without dry_run; this server has no store for the dry run of an installation"),
    ("install.bad_dry_run", "give dry_run as true or false, or bare (?dry_run) for true"),
    ("room.kind_retired", "give new rooms a kind that is not retired; rooms of a retired kind keep it"),
    ("room.kind_needs_folder", "create a room of a folder kind with base:Room and base:Folder in one create"),
    (
        "room.kind_fixed",
        "a room keeps its kind; a room without a kind takes one in a lifecycle hook of the kind's module, or from the carrier of that module that created the room",
    ),
    ("seat.unknown", "GET /v1/rooms/{id}/seats lists the seats of the room's kind"),
    ("seat.operation_only", "run the operation the seat names (params.operation); the room kind's module seats it"),
    ("seat.single_taken", "unseat the holder first, in the same order, then seat the new one"),
    (
        "seat.holder_invalid",
        "seat a live account that is not deactivated, or a group; a seat with single takes an account, and seat groups hold no seats",
    ),
    ("seat.not_holder", "GET /v1/rooms/{id}/seats lists the holders of each seat"),
    ("seat.kernel_only", "seat and unseat holders with the seat routes or the order operations seat and unseat"),
    ("seat.retired", "the room kind is retired: its seats take no new holders"),
    (
        "seat.adopt_mismatch",
        "end the group's other assignments and its memberships in other groups first, in the same order; params name what is missing or extra; every member of the group must be visible to the caller",
    ),
    ("seat.adopt_exists", "the seat has its seat group at the room already: seat the members there instead"),
    ("seat.foreign_profile", "a seat names profiles of its own module only"),
    ("seat.profile_fixed_room", "give a seat profiles whose rights name no room of their own and that are not assigned from data"),
    ("seat.profile_broad", "narrow the seat's profile to the types the room kind needs"),
    (
        "seat.bad_derived",
        "put @seat on an optional, not part-of reference of the type the kind serves, to base:Carrier (or an account for a single seat)",
    ),
    ("group.name_reserved", "name the group without the prefix seat:, which the kernel keeps for seat groups"),
    ("attribute.derived", "seat or unseat the holders instead; GET /v1/types/{type} names the seats under derived"),
    ("operation.kernel_only", "the kernel starts this operation through the folder routes of the room kind; call it no other way"),
    ("rights.structure_type", "name base:Room or base:Folder in the right: the part base:Structure follows them"),
    (
        "module.kernel_too_old",
        "upgrade the kernel to the version the module needs, or install a version of the module made for this kernel",
    ),
    (
        "module.conditions_unsupported",
        "drop `when`, `_room` and minus rights from the profile; place the objects in rooms and assign the profile at the room",
    ),
    ("move.from_required", "name the room the object leaves with `from`"),
    ("object.fixed_room", "move a room with `move`; groups and memberships stay in the room they were created in"),
    ("object.last_room", "place the object in another room first, or use `move`"),
    ("object.not_in_room", "read the object's `rooms` and name one of them"),
    (
        "object.frozen",
        "a frozen object keeps its data: write a new object that refers to it; derived texts are written with the right `derive`",
    ),
    (
        "object.referenced",
        "unlink the references named in `blockers` or delete the referencing objects in the same order; a required reference cannot be unlinked, so delete or end the referencing object first, or, where only its module writes it, through an operation of the module the referencing object belongs to",
    ),
    (
        "blockers.unavailable",
        "a delete of these objects would be refused for a reason that concerns objects your identity cannot read; ask with an identity that may read them, or leave the delete out",
    ),
    ("object.deleted", "link to an object that is not deleted; a deleted object takes no new references"),
    ("ends.at_unsupported", "only datum ends keep their state per version; read a lookup end without `at`"),
    ("via.incomplete", "give `at`, `via` and `end` together, as the entry of the frozen object's end names them"),
    ("version.unknown", "take a version from the object's version list or the `at` of an entry of its end"),
    (
        "object.no_freeze",
        "the object or a part (params `id`, `whole`) carries `type`, marked @noFreeze: a facet so marked is work still to do, so finish it and detach the type first; objects of other such types (rooms, accounts, settings) are never frozen, freeze the objects that hold their data instead",
    ),
    (
        "object.no_clone",
        "the object carries a type marked @notClonable or a structural type of the base (params `type` when readable): create a new object instead; `_may.clone` tells beforehand",
    ),
    ("clone.unknown_type", "give values in `types` only for types the clone carries; attach further types in a later operation"),
    ("reference.kernel_managed", "the operation `clone` links a clone to its source; `unlink` ends that link"),
    (
        "reference.reserved_end",
        "name the end differently: `clonedFrom` and `clones` are the ends of base:clonedFrom at every object, names starting with _ are reserved",
    ),
    (
        "clone.link_refused",
        "a module refused linking an object of the clone to a whole of the source: create the object anew, or ask whoever may read the whole",
    ),
    ("clone.room_at_part", "a clone of a part hangs at the same whole and lies in its rooms: leave out `room` and `sameRoomsAs`"),
    (
        "clone.too_many_parts",
        "a clone takes at most `max` parts: clone a smaller whole, or create the new object and link its parts in several orders",
    ),
    (
        "clone.too_many_links",
        "a clone takes over at most `max` links of the object and its parts together: clone a smaller whole, or mark references the copy need not keep @noClone",
    ),
    (
        "object.open_work",
        "finish the work first: the filter named in `filter` still finds the object or its part (`id`); once it no longer does (or the work failed for good), freeze again, also in the same order after the work is done",
    ),
    ("object.office_session", "wait until the office session ends, then take its autosave over or drop it, and freeze again"),
    (
        "placement.owned",
        "the placement comes with the object's whole or with a placement rule (params name it); take the whole out of the room or detach the part, or change what triggers the rule",
    ),
    ("room.not_empty", "move or delete the room's objects first"),
    (
        "room.protected",
        "reading still works; the protection is set on the room itself or on a room above it, and someone who may protect that room can remove it in the room's details",
    ),
    (
        "room.open_processing",
        "wait until the work on the objects in `ids` is done (the filters in `filters` no longer find them) or has failed for good, then protect the room or take the object out again",
    ),
    ("room.root_fixed", "the root room has no parent; move other rooms instead"),
    ("room.unknown", "use a room you may see; GET /v1/rooms lists them"),
    ("saveconflict.bad_after", "pass as after the next marker of the previous page of GET /v1/save-conflicts, or leave it out"),
    ("saveconflict.bad_limit", "ask for 1 to 500 save conflicts per page"),
    ("saveconflict.bad_since", "give since as a point in time with its offset, e.g. 2026-01-31T09:00:00Z"),
    (
        "saveconflict.expect_version_required",
        "read the original (its _version) and pass it as expectVersion: accept writes over exactly the version you saw",
    ),
    (
        "saveconflict.kernel_only",
        "only the kernel keeps refused saves; end a save conflict with POST /v1/save-conflicts/{id}/accept, /keep or /discard",
    ),
    ("saveconflict.no_content_type", "name at least one type with content in types (the bytes of the save conflict become its content)"),
    ("saveconflict.not_found", "list your open save conflicts with GET /v1/save-conflicts; a save conflict belongs to one person"),
    ("saveconflict.use_discard", "end a save conflict with POST /v1/save-conflicts/{id}/accept, /keep or /discard"),
    ("search.bad_configs", "send between one and four configuration names, for example [\"simple\", \"german_compound\"]"),
    ("search.bad_request", "send the request as a JSON object with the words in q"),
    ("search.bad_cursor", "start again without after, or repeat the search with the parameters that gave the marker"),
    ("search.missing_query", "put the words to search for into q"),
    ("search.query_too_long", "search with at most 1 KiB of words in q"),
    ("search.too_many_terms", "search with at most 32 words; punctuation separates words"),
    ("search.unavailable", "ask the operator to install the PostgreSQL extension btree_gin"),
    ("search.unknown_config", "use one of the tenant's configurations, or leave cfg out"),
    ("search.where_needs_type", "name the types the filter is for in types when you filter with where"),
    ("search.where_too_long", "filter with at most 4 KiB in where"),
    ("tab.bad_format", "write the tab in the format it declares"),
    ("ticket.invalid", "upload the file again, or ask for a new ticket for existing content with POST /v1/objects/{id}/content/ticket"),
    ("ticket.too_many", "attach open tickets in orders, release those not needed with POST /v1/tickets/release, or let them expire"),
    ("template.bad", "a template is {\"types\": {...}, \"texts\": {...}, \"content\": {\"from\": id}, \"links\": [...]}"),
    ("template.no_clone", "set the generator's target to {\"clone\": true, \"room\": \"<room id>\"}"),
    ("template.not_found", "list the generator's templates with GET /v1/generators/{id}"),
    (
        "template.source_gone",
        "replace the template with one that takes its content from another object (PUT /v1/generators/{id}/templates/{tid})",
    ),
    ("template.source_unreadable", "give the generator's account read access to that object, or take the content from another one"),
    ("tenant.busy", "repeat the request in a moment"),
    (
        "tenant.development_not_allowed",
        "the operator allows development tenants on the instance with I3CM_ALLOW_DEVELOPMENT=true and a restart",
    ),
    ("tenant.development_not_confirmed", "repeat with the tenant's name as confirmation: the switch to development mode cannot be undone"),
    (
        "tenant.development_one_way",
        "development mode is one way; for an ordinary tenant create a new one and move the data you trust into it",
    ),
    ("tenant.development_operator", "the operator tenant stays an ordinary tenant; switch another tenant, or create a development tenant"),
    ("tenant.exists", "choose another tenant name"),
    ("tenant.last_admin", "make another account an administrator first"),
    ("tenant.not_found", "check the tenant name"),
    ("tenant.unknown", "check the tenant name"),
    ("text.none", "write the text first"),
    ("text.not_utf8", "send texts as UTF-8"),
    ("text.unknown_type", "use a text type the catalog defines"),
    ("token.bad_ttl", "choose a lifetime within the documented limit"),
    (
        "token.bad_label",
        "give a label of at most 200 characters without control characters (tabs, line breaks); only a personal tool's token has one starting with `personal tool`",
    ),
    ("token.not_an_account", "issue tokens for accounts only"),
    ("token.not_found", "list your tokens and use one of their ids"),
    (
        "token.carrier_refused",
        "a module's carrier acts only through the module's operations; issue tokens, devices and invitations for persons or agents",
    ),
    (
        "token.tool_cannot_issue",
        "a personal tool's token lists the tokens and revokes only itself; issue tokens, devices and invitations from a browser session or another token of yours",
    ),
    ("token.bad_purpose", "leave out `purpose`, or give `personal-tool` when you issue a token for yourself as a person"),
    ("tool.unknown", "use one of the tools the documentation lists"),
    ("type.abstract", "attach a concrete subtype"),
    (
        "type.bad_identifying",
        "mark with @identifying only a single, unstructured value that is @unique or @uniqueIn; on a class, an attribute its @uniqueIn names",
    ),
    ("type.bad_searchable", "mark only string, text, enum, date or formatted attributes with @searchable, with a weight A to D"),
    ("type.already_attached", "update the attached type instead"),
    ("type.implied", "detach the type that implies this one"),
    ("type.last", "delete the object instead of detaching its last type"),
    (
        "type.no_such_part",
        "the object has no type with this part: content needs a type with content (for example dms:Document), a text a type that declares it; attach such a type first or write to another object",
    ),
    ("type.not_attached", "attach the type first"),
    ("type.structural_subtype", "attach an own type with @requires to the base type instead of deriving from it"),
    ("type.unknown", "use a type of an active module; GET /v1/types lists them"),
    ("upload.bad_checksum", "send the sha256 as 64 lowercase hexadecimal characters"),
    ("upload.bad_filename", "use a file name without path separators"),
    ("upload.bad_media_type", "send a media type like type/subtype"),
    ("upload.bad_part", "send parts numbered from 1 within the upload's size"),
    (
        "upload.bad_request",
        "send the file with ?single=1, or open a session and send a small JSON object, optionally with sha256, parts and mediaType, to complete it",
    ),
    ("upload.bad_token", "ask for a new upload token with POST /v1/upload-tokens and send it as Authorization: Upload <token>"),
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
    ("upload.part_missing", "send the missing part, then complete again"),
    ("upload.session_not_found", "open a new session with POST /upload/{tenant}/sessions; sessions end after 24 hours"),
    ("upload.part_conflict", "send each part again with the same bytes; for a changed file open a new session"),
    ("upload.staging_full", "attach uploaded files in orders, release tickets and sessions not needed, or let them expire, then try again"),
    ("upload.too_large", "send the file in parts within the documented limit"),
    ("upload.too_many", "wait until one of the token's uploads ends, or complete its open sessions"),
    ("upload.too_many_open", "attach uploaded files in orders; their tickets expire otherwise"),
    ("upload.token_expired", "ask for a new upload token with POST /v1/upload-tokens"),
    ("upload.wrong_tenant", "upload to the address that came with the token"),
    ("value.invalid", "send a value of the attribute's type; for a choice, one of the values named in `allowed`"),
    ("value.out_of_range", "send a value within the documented range"),
    ("value.not_unique", "choose a value no other object has"),
    ("value.required", "fill the required attribute"),
    ("version.changed", "decide on the current state in `objects` (in this answer) and repeat with its version"),
    ("wopi.bad_lock", "send a WOPI lock id of 1 to 1024 visible ASCII characters"),
    ("wopi.buffer_gone", "nothing to do: a save or a newer autosave came first; read the buffer again (GET /v1/objects/{id}/wopi-buffer)"),
    ("wopi.bad_mode", "open the session with mode `view` or `edit`"),
    (
        "wopi.bad_override",
        "on /wopi/files/{id} send X-WOPI-Override LOCK, UNLOCK, REFRESH_LOCK or GET_LOCK; PutFile on /contents takes PUT",
    ),
    ("worker.bad_component", "build the worker for wasm32-wasip2 against wit/worker/worker.wit of this kernel"),
    ("worker.bad_input", "give each input as {\"name\", \"object\": <object id>} or {\"name\", \"ticket\": <ticket>}"),
    (
        "worker.bad_manifest",
        "give worker.json name, version and world, optionally description, tools and inputs (`content` or a text name), nothing else, see docs/developer/workers.md",
    ),
    ("worker.bad_world", "build the worker against wit/worker/worker.wit of this kernel and name that world in worker.json"),
    ("worker.busy", "all worker slots of the server are taken: try again in a few seconds"),
    ("worker.changed", "the installed package changed since the start: restart the server so that it loads the new one"),
    ("worker.failed", "read workerErrorId and workerHint: the worker says what it needs"),
    ("worker.needs_tools", "run this worker in a drone whose runner provides its tools; the preview offers none"),
    ("worker.timeout", "preview a smaller input; long runs belong in a drone"),
    ("worker.too_large", "preview fewer or smaller inputs; the limits are named in the error"),
    ("worker.trap", "read the worker's log; it may have run out of memory (256 MiB) or panicked"),
    ("worker.unknown", "list the installed workers with GET /v1/workers; the operator installs workers"),
    (
        "wopi.writer_gone",
        "the buffer stays: an account with the right to write takes it (POST /v1/objects/{id}/wopi-buffer/adopt) or discards it",
    ),
    ("wopi.busy", "too many saves run at the same time: the office tries again; the operator checks the load"),
    ("wopi.bad_proof", "the office's proof keys do not match: the operator checks I3CM_PUBLIC_URL and I3CM_WOPI_DISCOVERY"),
    ("wopi.bad_token", "open the document again; a session belongs to one file"),
    ("wopi.incomplete", "the transfer broke off: save again"),
    ("wopi.file_too_large", "save the file in a smaller form; the office may save up to the documented limit"),
    ("wopi.no_action", "the online office opens no page for this file type: convert the file to a format the office opens, or download it"),
    ("wopi.no_buffer", "nothing to recover: the office saved regularly or the buffer is older than seven days"),
    ("wopi.not_configured", "the operator sets I3CM_WOPI_DISCOVERY and I3CM_PUBLIC_URL"),
    ("wopi.not_locked", "lock the file (WOPI Lock) before saving; a lock that ended or was replaced must be taken again"),
    (
        "wopi.person_only",
        "open the document in the office as a person; an agent, drone or module reads and writes the content through the API",
    ),
    ("wopi.session_expired", "open the document again"),
    ("wopi.view_only", "open the document for editing (mode `edit`)"),
    ("write.unchanged", "nothing to write: the values are already set"),
    ("backup.after_invalid", "repeat with after set to 0 or to the seq of the last end line you received"),
    ("backup.bad_scope", "send {\"tenants\": [<tenant id>, ...]} or {\"allTenants\": true}"),
    ("backup.max_rows_invalid", "set maxRows between 1 and 100000, or leave it out for 10000"),
    ("backup.no_scope", "this drone has no backup scope to end; set one first"),
    ("backup.not_a_drone", "give the backup scope to a drone account of the operator tenant"),
    ("backup.right_required", "use the token of a drone account of the operator tenant with the profile base:backupReader"),
    ("backup.tenant_unknown", "use a tenant id that GET /v1/backup/tenants lists"),
    ("backup.too_many", "wait until one of your running downloads or changes answers ends (Retry-After), then repeat"),
    (
        "content.lost",
        "this version of the content is gone; an administrator ends the loss by redacting the object with a replacement content or removing it for good",
    ),
    ("content.not_restored", "repeat later: the contents are loaded after the rows of the tenant have been restored"),
    ("token.ttl_required", "issue tokens of this account with a lifetime of at most 90 days"),
    ("restore.bad_input", "check the directory: tenants.json, changes/<tenant id>/*.ndjson and blobs/ as the backup wrote them"),
    ("restore.export_missing", "restore from a directory a backup reader wrote: it has export.json with an exportId"),
    ("restore.gap", "fetch the missing transactions into the directory, or restore with --until before the gap"),
    ("restore.module_missing", "install the module on this instance first, then repeat the restore"),
    ("restore.module_older", "install the module in the recorded version or a newer one, then repeat the restore"),
    ("restore.no_data_dir", "set I3CM_DATA_DIR to the data directory of the instance"),
    ("restore.not_pending", "check --tenant and --as, and give --export-id when the directory replaces the one the rows came from"),
    (
        "restore.option_invalid",
        "--export-id and --complete belong to --phase contents, --until to --phase rows or all; --as names a tenant once",
    ),
    ("restore.rows_conflict", "the instance holds rows with the same ids or token secrets: restore under another name with --as OLD=NEW"),
    ("restore.tenant_ambiguous", "name the tenant by its id"),
    ("restore.tenant_exists", "restore under another name with --as OLD=NEW, or purge the existing tenant first"),
    ("restore.tenant_unknown", "name a tenant by the id or name it has in tenants.json"),
    ("restore.unknown_column", "upgrade this instance or install the module version the backup was taken with"),
    ("restore.unknown_table", "upgrade this instance or install the modules the backup was taken with"),
    ("restore.until_invalid", "give --until between 1 and the last seq in the directory, for one tenant named with --tenant"),
    ("tx.not_found", "list your transactions with GET /v1/transactions; an ended one is kept for 7 days"),
    ("tx.not_open", "open a new transaction (POST /v1/transactions) and repeat the work in it"),
    ("tx.expired", "open a new transaction with a longer ttl, or split the work into shorter transactions"),
    ("tx.unsupported", "do this step in an order without a transaction, before or after the transaction"),
    ("tx.lock_needs_transaction", "send the order with \"transaction\": \"<id>\" instead of presenting the lock of the transaction"),
    ("tx.too_large", "split the work into several transactions"),
    ("tx.too_many", "end or roll back transactions you no longer need (GET /v1/transactions)"),
    ("tx.bad_ttl", "give ttl in seconds within the tenant's limit"),
    ("tx.bad_id", "name the transaction by the id POST /v1/transactions answered"),
    ("tx.bad_request", "send the request of the transaction function as a JSON object with the fields of its route, or an empty string"),
    ("tx.in_use", "end, roll back or lock for the transaction in a later call, outside the operation that runs inside it"),
    ("tx.written_in_order", "use the object in the transaction in a later call, after the order that wrote it has ended"),
    ("tx.nested_end", "end the transaction in a later call, after the end that runs this code"),
    ("server.busy", "repeat the request after a moment"),
    ("value.reserved", "another open transaction holds the value: try again after it ends (params.until), or choose another value"),
];

/// The table's hint for an error id.
pub fn hint_for(error_id: &str) -> Option<&'static str> {
    HINTS.iter().find(|(id, _)| *id == error_id).map(|(_, h)| *h)
}

/// Translations of the table, one Fluent file per language beside it; English is the table.
const TRANSLATIONS: &[(&str, &str)] = &[("de", include_str!("../i18n/hints.de.ftl"))];

/// Languages hints come in, English first.
pub fn languages() -> Vec<&'static str> {
    std::iter::once("en").chain(TRANSLATIONS.iter().map(|(l, _)| *l)).collect()
}

/// The best language for an `Accept-Language` header among those hints come in (English if none).
pub fn pick_language(accept: Option<&str>) -> &'static str {
    let langs = languages();
    // the highest q among the languages there are (English included); q=0 means "not this one";
    // on a tie the first wins
    let mut best: (&'static str, f32) = ("en", -1.0);
    for part in accept.unwrap_or("").split(',') {
        let mut it = part.split(';');
        let tag = it.next().unwrap_or("").trim().to_lowercase();
        let primary = tag.split('-').next().unwrap_or("");
        let q = it.find_map(|p| p.trim().strip_prefix("q=").and_then(|v| v.trim().parse::<f32>().ok())).unwrap_or(1.0);
        if q <= 0.0 || q <= best.1 {
            continue;
        }
        if primary == "en" {
            best = ("en", q);
        } else if let Some(l) = langs.iter().find(|l| **l == primary) {
            best = (l, q);
        }
    }
    best.0
}

/// The Fluent message id of an error id (`upload.too_large` → `upload-too_large`).
fn message_id(error_id: &str) -> String {
    error_id.replace('.', "-")
}

/// Placeholders `{ $name }` of a hint text (the only placeables hints use).
pub fn placeholders(text: &str) -> std::collections::BTreeSet<String> {
    spans(text).into_iter().map(|(_, _, n)| n).collect()
}

/// `(start, end, name)` of every `{ $name }` in a text.
fn spans(text: &str) -> Vec<(usize, usize, String)> {
    let b = text.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            let mut j = i + 1;
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if j < b.len() && b[j] == b'$' {
                let start = j + 1;
                let mut k = start;
                while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_' || b[k] == b'-') {
                    k += 1;
                }
                let name_end = k;
                while k < b.len() && b[k] == b' ' {
                    k += 1;
                }
                if name_end > start && b[start].is_ascii_alphabetic() && k < b.len() && b[k] == b'}' {
                    out.push((i, k + 1, text[start..name_end].to_string()));
                    i = k + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// A hint text as a Fluent pattern: `{ $name }` stays a placeable, every other brace is literal.
fn fluent_pattern(text: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    let lit = |s: &str| s.replace('{', "\u{1}").replace('}', "{\"}\"}").replace('\u{1}', "{\"{\"}");
    for (a, z, _) in spans(text) {
        out.push_str(&lit(&text[last..a]));
        out.push_str(&text[a..z]);
        last = z;
    }
    out.push_str(&lit(&text[last..]));
    out
}

/// `(message id, text)` lines of a translation file (comments and blank lines skipped).
pub fn translation_lines(src: &str) -> Vec<(String, String)> {
    src.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once(" = ").map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect()
}

type Bundle = fluent_bundle::concurrent::FluentBundle<fluent_bundle::FluentResource>;

static BUNDLES: std::sync::LazyLock<Vec<(&'static str, Bundle)>> = std::sync::LazyLock::new(|| {
    let mut out = vec![];
    let mut make = |lang: &'static str, lines: Vec<(String, String)>| {
        let id: unic_langid::LanguageIdentifier = lang.parse().expect("language tag");
        let mut b = Bundle::new_concurrent(vec![id]);
        b.set_use_isolating(false);
        let src: String = lines.iter().map(|(k, v)| format!("{k} = {}\n", fluent_pattern(v))).collect();
        if let Ok(res) = fluent_bundle::FluentResource::try_new(src) {
            let _ = b.add_resource(res);
        }
        out.push((lang, b));
    };
    make("en", HINTS.iter().map(|(id, h)| (message_id(id), h.to_string())).collect());
    for (lang, src) in TRANSLATIONS {
        make(lang, translation_lines(src));
    }
    out
});

/// The hint for an error in a language, its placeholders filled from the error's parameters;
/// a language without this message falls back to English.
pub fn hint_in(error_id: &str, lang: &str, params: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let mid = message_id(error_id);
    let render = |lang: &str| -> Option<String> {
        let (_, b) = BUNDLES.iter().find(|(l, _)| *l == lang)?;
        let pattern = b.get_message(&mid)?.value()?;
        let mut args = fluent_bundle::FluentArgs::new();
        for (k, v) in params {
            args.set(k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
        }
        let mut errs = vec![];
        Some(b.format_pattern(pattern, Some(&args), &mut errs).into_owned())
    };
    render(lang).or_else(|| render("en"))
}

/// A translated description for an error (`<id>--description` in the language's file), if the
/// language has one; descriptions without a translation stay as the code wrote them.
pub fn description_in(error_id: &str, lang: &str) -> Option<String> {
    let mid = format!("{}--description", message_id(error_id));
    let (_, b) = BUNDLES.iter().find(|(l, _)| *l == lang)?;
    let pattern = b.get_message(&mid)?.value()?;
    let mut errs = vec![];
    Some(b.format_pattern(pattern, None, &mut errs).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The note of a module installation follows Accept-Language like the hints.
    #[test]
    fn the_install_note_is_translated() {
        let none = serde_json::Map::new();
        let en = hint_in("operator.install_note", pick_language(None), &none).unwrap();
        let de = hint_in("operator.install_note", pick_language(Some("de-DE,de;q=0.9")), &none).unwrap();
        assert!(en.contains("next start"), "{en}");
        assert!(de.contains("nächsten Start"), "{de}");
    }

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

    /// Every translation names known error ids, parses, and carries exactly the placeholders of
    /// the English text; German renders and missing keys fall back to English.
    #[test]
    fn translations_match_the_table() {
        for (lang, src) in TRANSLATIONS {
            check_translation(lang, src).unwrap();
        }
        let none = serde_json::Map::new();
        assert_eq!(hint_in("value.required", "de", &none).as_deref(), Some("fülle das Pflichtattribut"));
        assert_eq!(hint_in("value.required", "en", &none).as_deref(), Some("fill the required attribute"));
        assert_eq!(hint_in("template.no_clone", "en", &none).as_deref(), hint_for("template.no_clone"), "literal braces stay");
        assert_eq!(
            hint_in("template.no_clone", "de", &none).as_deref(),
            Some("setze das Ziel des Generators auf {\"clone\": true, \"room\": \"<room id>\"}")
        );
        assert_eq!(description_in("rights.denied", "de").as_deref(), Some("dafür fehlt dir das Recht"));
        assert_eq!(description_in("rights.denied", "en"), None, "English descriptions stay as written");
        assert_eq!(pick_language(Some("de-DE,de;q=0.9,en;q=0.8")), "de");
        assert_eq!(pick_language(Some("fr")), "en");
        assert_eq!(pick_language(Some("de;q=0.1, en;q=0.9")), "en");
        assert_eq!(pick_language(Some("de;q=0, en")), "en");
        assert_eq!(pick_language(Some("fr, de;q=0.5")), "de");
        // a placeholder that does not match the English text breaks the check
        let bad = "value-required = fülle { $attribute }\n";
        assert!(check_translation("de", bad).is_err());
        assert!(check_translation("de", "no-such_error = x\n").is_err());
    }

    fn check_translation(lang: &str, src: &str) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for (k, v) in translation_lines(src) {
            if let Some(base) = k.strip_suffix("--description") {
                if !HINTS.iter().any(|(id, _)| message_id(id) == base) {
                    return Err(format!("{lang}: {k} names no error id of the table"));
                }
                if !placeholders(&v).is_empty() {
                    return Err(format!("{lang}: {k}: descriptions take no placeholders"));
                }
                continue;
            }
            let Some((id, en)) = HINTS.iter().find(|(id, _)| message_id(id) == k) else {
                return Err(format!("{lang}: {k} is no error id of the table"));
            };
            if !seen.insert(k.clone()) {
                return Err(format!("{lang}: {k} twice"));
            }
            if placeholders(&v) != placeholders(en) {
                return Err(format!("{lang}: {id}: placeholders {:?} differ from the English {:?}", placeholders(&v), placeholders(en)));
            }
            fluent_bundle::FluentResource::try_new(format!("{k} = {}\n", fluent_pattern(&v)))
                .map_err(|e| format!("{lang}: {id}: {:?}", e.1))?;
        }
        Ok(())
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
        let flag = regex::Regex::new(r"(^|\s)--[a-z]").unwrap();
        for (id, h) in HINTS {
            assert!(seen.insert(*id), "{id} twice in the table");
            assert!(!h.trim().is_empty(), "{id}: empty hint");
            if OPERATOR.contains(id) {
                assert!(
                    !h.contains("/v1/") && !h.contains("GET ") && !h.contains("POST ") && !h.contains("HTTP"),
                    "{id}: command line hint names an HTTP request: {h}"
                );
            } else {
                // purge is answered on the command line and the operator surface alike
                let shell = h.contains("i3cm-server ") || h.contains("sudo ") || h.contains("$ ") || flag.is_match(h);
                assert!(!shell, "{id}: API hint names a shell command: {h}");
            }
        }
    }
}

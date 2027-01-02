# REST API (v1)

All requests send `Authorization: Bearer <token>` or, for people signed in through an invitation, the
device cookie (see [Signing in people](#signing-in-people)) (401 with `auth.missing_token`, `auth.invalid_token`,
`auth.expired_token`, `auth.revoked_token`, `auth.unused_token` or `auth.account_inactive`
otherwise), except the
self-description: `GET /` (entry page), `/guide/agents` (guide for agents), `/openapi.json`,
`/skill.zip` (the guide as a skill) and `/v1/version` (version and source revision). Errors are
`{"error_id": "...", "description": "...", "params": {...}, "hint": "..."}` with status 400 (invalid),
401 (no or unknown token), 404 (not found or not allowed: both look the same), 409 (conflict,
integrity), 422 (refused by a module's domain rules), 500. Every error carries a `hint` with the
next step; the user interface shows it below the message. Hints follow `Accept-Language` (English,
German; `Content-Language` names a translation); where a language lacks one, the English hint
stays. Some descriptions are translated too; the others keep the words of the code. Requests refused before they reach an
endpoint answer in the same form: an id that is no UUID or a body that is not the expected JSON is
400 `request.invalid`, an unknown path 404 `request.unknown_path`, a method the path does not take
405 `request.method_not_allowed`.

## Limits

Fixed values of the kernel, the reason for them and the error a caller gets. The operator can change
the ones marked "operator" ([configuration](../operator/configuration.md)).

| Limit | Value | Reason | Error |
|---|---|---|---|
| request body (JSON and direct content) | 64 MiB | memory of the server | 413 |
| part of an upload session, and a file sent in one request with `?single=1` (`MAX_UPLOAD_PART`) | 64 MiB; any size below, recommended 8 MiB for parts; a larger file goes through a session | fits under usual proxy limits | `upload.part_too_large` |
| file (`MAX_UPLOAD_SIZE`) | 16 GiB | protects the storage from accidents | `upload.too_large` |
| parts of one session (`MAX_SESSION_PARTS`) | 100 000 | | `upload.bad_part` |
| age of an upload token (operator: `I3CM_UPLOAD_TOKEN_MAX_AGE`) | 1 hour; a token's signature is checked first, then the database is asked whether tenant and account are still active and the account has not become a module's carrier since | a leaked token is useless soon | `upload.token_expired`; `upload.bad_token` from the database check |
| uploads in flight per token (operator: `I3CM_UPLOADS_PER_TOKEN`) | 8: running requests (single files, parts, `complete`) plus, for a single file and for opening a session, the token's open sessions | one token cannot fill the server | 409 `upload.too_many` |
| ticket not yet attached (operator: `I3CM_TICKET_TTL`) | expires after 24 hours; an open session as well | interrupted transfers can be resumed within a day | 409 `ticket.invalid`, 404 `upload.session_not_found` |
| bytes uploaded but not attached, per account and per tenant (operator: `I3CM_STAGED_BYTES_PER_ACCOUNT`, `I3CM_STAGED_BYTES_PER_TENANT`) | 8 GiB and 64 GiB; tickets of uploads and open sessions count until attached, released or expired (a ticket given back by a rollback counts again) | protects the storage | 409 `upload.staging_full` |
| tickets for existing content not yet attached per account: those from `POST /v1/objects/{id}/content/ticket` and those module code hands out for stored content; tickets of uploads do not count here (they count in bytes, above) | 1 000 | protects from forgotten tickets | 409 `ticket.too_many` |
| content as base64 in an order of a client (`MAX_INLINE_CONTENT`) | 1 MiB (transition; module code is not limited yet) | files go through uploads | `content.inline_too_large` |
| stored answer of an idempotent request (`IDEMPOTENCY_TTL`) | 24 hours | covers retries after network errors | — (a later repeat runs again) |
| longest `Retry-After` the drones' client (`i3cm-core-client`) waits before repeating (`MAX_RETRY_AFTER`) | 60 s | a drone keeps working through a short outage | — (a longer `Retry-After` is cut to this; after 3 attempts the call ends as an infrastructure error) |
| distinct items refused for rights in a row after which a drone stops (`MAX_DENIED_IN_A_ROW`) | 20 | a token that reads the filter but none of its items does not churn | — (the drone stops) |
| wholes above the objects one order changes, over all levels (`MAX_WHOLES`) | 10 000 | a change of a part versions and locks every whole above it | 409 `partOf.too_many_wholes` |
| parts one clone takes along, at all levels (`MAX_CLONE_PARTS`), counted as found, before any are left out | 10 000 | one clone is one order: it locks and writes everything it copies | 409 `clone.too_many_parts` |
| links one clone takes over, of the object and its parts together (`MAX_CLONE_LINKS`), counted as read, before links to deleted or unreadable targets are left out; links of `@partOf` references count as parts | 10 000 | each link taken over is checked and written in the one order | 409 `clone.too_many_links` |
| terms of a search query (`MAX_TERMS`) | 32 words, counted as the index splits them (`a/b` is two) | bounds the cost of a query | `search.too_many_terms` |
| length of a search query `q` / its `where` (`MAX_QUERY_BYTES`, `MAX_WHERE_BYTES`) | 1 KiB / 4 KiB | bounds the cost of a query | `search.query_too_long` / `search.where_too_long` |
| the search slot `q` of a list (`MAX_TERMS`, `MAX_QUERY_BYTES`) | as a search query: 32 words, 1 KiB | the same query as a search | `search.too_many_terms` / `search.query_too_long` |
| nodes read per request of the children with a search slot (`aspect::MAX_CHILDREN_SCAN`) | 5,000 | bounds a request that finds few nodes in a long listing | a short page with `I3cm-Next` |
| objects per request for default views (`MAX_DEFAULT_VIEWS`) | 200 | one answer stays small; the queries do not grow with the objects | `objects.too_many` |
| time of the view providers of one request together (`PROVIDER_BUDGET`) | 2 s | a slow module must not hold up a list | — (the declared view, `provider.state` `timeout`) |
| view providers running at once per process (`provider_slots`) | a quarter of the database pool, at least 1 | a call holds a connection beside the request's; lists must not drain the pool | — (`timeout`, `provider.error` `defaultView.provider_busy`) |
| linear memory of a view provider's frame (`PROVIDER_MEMORY`) | 64 MiB | a provider must not take the server's memory | — (`failed`, `module.trap`) |
| input of a view provider: one attribute value / one call (`MAX_PROVIDER_INPUT_VALUE`, `MAX_PROVIDER_INPUT`) | 4 KiB of JSON (larger values are left out) / 1 MiB | long texts are not copied into every call | — (`failed`, `defaultView.provider_input_too_large`) |
| reuse of a view provider's answer (`PROVIDER_CACHE_AGE`, `PROVIDER_FAILURE_AGE`, `PROVIDER_CACHE_ENTRIES`) | 60 s, failures and timeouts 30 s, only while the number of the tenant's sequence and the caller's rights are the same; at most 50,000 objects and 64 MiB per process (`PROVIDER_CACHE_BYTES`), the oldest go first | repeated lists cost no module call | — |
| values / fields per object from a view provider (`MAX_PROVIDER_VALUES`, `MAX_PROVIDER_FIELDS`), their names, text of one (`MAX_PROVIDER_TEXT`), answer of one call (`MAX_PROVIDER_ANSWER`) | 50 / 20, names of at most 64 characters, 1000 characters, 1 MiB | one entry stays small | — (the declared view, `provider.error` `defaultView.provider_bad_answer`) |
| module error id in `provider.moduleError` (`MAX_MODULE_ERROR_ID`) | 64 characters of letters, digits and `_.:-` | a module's text must not pose as a kernel error or carry mark-up | — (`invalid`) |
| size of an icon of a default view (`MAX_ICON_BYTES`, typecat and server) | 32 KiB | icons are small vector drawings, carried in the catalog | `icon.too_large` (typecat) |
| matching index rows ranked per configuration (`RANK_CAP`) | 10 000 | a word in every object still answers fast | — (`totalAtLeast`, `"ranked": "partial"`) |
| hits per page of the search | 1 to 100, default 20 | | `value.out_of_range` |
| entries per page of the folder lists (`MAX_PAGE`) | 500, default 100; a larger `limit` counts as 500 | one answer stays small | — (`next` names the next page) |
| text of a QR code (`MAX_QR_TEXT_BYTES`) | 2048 bytes (UTF-8); at level Q at most 1663, at H at most 1273 bytes of arbitrary text (texts of digits or upper case letters only fit more) | readable symbols | `qr.too_large` (with `ecLevel`, `maxBytes`) |
| request for a QR code (`MAX_QR_REQUEST_BYTES`) | 16 KiB | | 413 `request.too_large` (`POST /v1/qr`), `qr.too_large` (module code) |
| payload of a transfer (EPC QR code, GiroCode) (`MAX_EPC_PAYLOAD_BYTES`) | 331 bytes (UTF-8), as EPC069-12 sets | readers of banking apps | `qr.too_large` |
| wait of a host controller's long poll `GET /v1/operator/hosts/me/events` (`MAX_EVENTS_WAIT_SECS`) | 60 s; a larger `wait` counts as 60 | the request ends before proxies cut it | — (`changed: false`) |
| label of a token (`MAX_LABEL_CHARS`), command line and `POST /v1/tokens` | 200 characters, no control characters | it is copied into every transaction written with the token | `token.bad_label` (400; exit code 2) |
| host user in the tool `cli:<user>` of a command's audit line (`MAX_CLI_USER_CHARS`) | 64 characters, control characters removed | | — (cut) |
| characters of one input into an agent's pane (`MAX_KEYS`) | 1,024 (characters, not bytes) | keeps one input short | `pane.keys_too_long` |
| `report` of a lifecycle hook's last answer (`MAX_HOOK_REPORT`), serialized | 16 KiB | the sync report and the log stay small; running totals, not lists | — (kept as `{"truncated": true, "bytes": n}`, a warning in the log) |
| order of module code (operation, hook, schedule) (`ORDER_TIMEOUT`) | 10 s; at the end of an explicit transaction 10 s per hook from its start (applying the transaction does not count) | one module must not block the instance | `module.timeout` |
| module code of the end of an explicit transaction, all hooks together (`END_TIMEOUT`, `END_BUDGET_FACTOR` × `ORDER_TIMEOUT`) | 5 min, counting only the time module code runs (the kernel's own work of the end does not count); an end module code calls not past that code's own deadline; no end from code inside an end | a large end must not run without bound | `module.timeout`, `tx.nested_end` |
| the kernel's own work of the end of an explicit transaction (applying it, filter memberships, settling, placement rules; the time of hooks does not count) | the time left until the transaction's deadline when the end starts, checked after each step (a running step is not interrupted) | the kernel's work of an end must not run without bound | `tx.expired` (the transaction is aborted as `expired`, an error is logged with transaction, tenant, phase and times) |
| raw rows module code keeps within one frame for `get`, `get-with`, `ends`, `query` | about 10,000 entries (an object counts once per type part); past that the frame reads anew | reads of module code must not hold unbounded host memory | none (only extra reads) |
| lock wait of a request of module code beside its open order (`SIDE_LOCK_TIMEOUT_SECS`) | 5 s | the open order waits for the request and would never free its rows | `order.retry` (409) |
| requests of module code beside their open orders at once (`side_slots`), wait for one (`SIDE_SLOT_WAIT_SECS`) | a quarter of the database pool, at least 1; 2 s | each holds a second connection beside its order's | `server.busy` (409) |
| wait for an object another order holds (`LOCK_WAIT_SECS`) | 5 s | orders on the same objects queue; nobody waits forever | 409 `order.retry` (repeated once by the server for orders) |
| deadline of an explicit transaction (`DEFAULT_TTL_SECS`, `DEFAULT_MAX_TTL_SECS`, `MAX_TTL_SECS`; per tenant `tx_ttl_max`) | 15 min if `ttl` is not given; at most 1 hour (a tenant's column allows 1 s to 24 hours; not settable through the API yet) | a forgotten transaction holds locks and values only so long | `tx.bad_ttl`; past it `tx.expired` (rolled back) |
| objects written per explicit transaction (`MAX_OBJECTS`; per tenant `tx_objects_max`, 1 to 1 000 000 = `MAX_OBJECTS_CAP`) | 100 000 | the end checks and switches them in one request | `tx.too_large` (aborts it) |
| open explicit transactions per account (`MAX_OPEN`; per tenant `tx_open_max`, 1 to 256 = `MAX_OPEN_CAP`) | 16 | | 409 `tx.too_many` |
| wait for tenant-wide setup (module sync, tenant creation, profile assignment) or for the write turn of a token, device, invitation, generator or tenant-settings write held elsewhere (`WRITE_WAIT_SECS`) | 20 s | these change tenant-wide state one at a time | 409 `tenant.busy` (retry) |
| wait of a change to a generator for a run of it in progress (`RUNNING_WAIT_SECS`) | 5 s | a run holds its generator until it commits | 409 `generator.running` (retry) |
| lock time (`LOCK_TTL_MIN`, `LOCK_TTL_DEFAULT`, `LOCK_TTL_MAX`) | 10 s to 1 hour, default 10 minutes | a forgotten lock expires by itself | `lock.bad_ttl` |
| objects per lock request (`MAX_LOCK_OBJECTS`) | 100 (parts not counted) | | `lock.objects` |
| rows of a group tab in one export (`MAX_GROUP_TAB_ROWS`) | 20,000 | an export reads every row | `aspect.tab_too_large` |
| rows of a group tab sorted by a column that is not an attribute of the entry type (`MAX_GROUP_TAB_SORT`) | 5,000 | the sort column is computed for every row | `aspect.sort_too_large` |
| configured filters counted per drone in the control panel (`MAX_QUEUE_FILTERS`) | 10 | bounds the cost of the control panel | further filters are not counted |
| inputs of a worker preview (`MAX_INPUTS`) | 16 | protects the kernel | `worker.too_large` |
| bytes of all inputs of a worker preview (`MAX_INPUT_BYTES`) | 64 MiB | protects the kernel | `worker.too_large` |
| bytes of all outputs of a worker preview (`MAX_OUTPUT_BYTES`) | 64 MiB | protects the kernel | `worker.too_large` |
| output files of a worker preview (`MAX_OUTPUT_FILES`) | 32 | | `worker.too_large` |
| log of a worker preview (`MAX_LOG_BYTES`) | 1 MiB | | cut, `logTruncated: true` |
| bytes per `read-input` call of a worker (`MAX_READ_BYTES`) | 4 MiB | the worker reads large inputs in pieces | fewer bytes returned |
| worker package (`MAX_PACKAGE_BYTES`) | 32 MiB | | install refused |
| unpacked size of a module or worker package (`MAX_UNPACKED_BYTES`) | 512 MiB | a small archive can unpack to anything | install refused |
| memory of a worker instance, all its linear memories together (`MAX_MEMORY_BYTES`) | 256 MiB | protects the kernel | `worker.out_of_memory` |
| table elements of a worker instance, all its tables together (`MAX_TABLE_ELEMENTS`) | 1,048,576 | protects the kernel | `worker.trap` |
| linear memories, tables and core instances of a worker instance (`MAX_MEMORIES`, `MAX_TABLES`, `MAX_CORE_INSTANCES`) | 8, 64, 16 | protects the kernel | `worker.trap` |
| time of a worker preview (`PREVIEW_TIMEOUT`) | 10 s (as module code) | long runs belong in a drone | `worker.timeout` |
| locked objects per account (`MAX_LOCKS_PER_ACCOUNT`) | 1000 (parts not counted) | protects from forgotten locks | `lock.too_many` |
| locked objects per account with their parts (`MAX_LOCKED_ROWS_PER_ACCOUNT`) | 100 000 | bounds parts, which the limit above leaves out | `lock.too_many` |
| rows of one `changes` answer of a backup reader (`maxRows`, `MAX_ROWS`) | 1 to 100,000, default 10,000; whole transactions, so an answer may exceed it by the rest of its last transaction | bounds one answer | `backup.max_rows_invalid` |
| contents a backup reader downloads at the same time, and `changes` answers it reads at the same time, each counted on its own (operator: `I3CM_BACKUP_DOWNLOADS`) | 8 per account and server process | a backup does not take the server's bandwidth or its database connections | 429 `backup.too_many` with `Retry-After` (`params.what`: `contents` or `changes`) |
| WOPI session pass (`PASS_TTL_SECS`) | 10 hours | WOPI practice | 401 `wopi.session_expired` |
| file an online office saves, and its autosave buffer (`MAX_FILE_BYTES`) | 256 MiB; one buffer per object, kept while its lock runs and 7 days after its last write | storage | 413 `wopi.file_too_large` |
| WOPI lock id (`MAX_LOCK_ID`) | 1024 visible ASCII characters | WOPI `SupportsExtendedLockLength` | `wopi.bad_lock` |
| WOPI lock (`LOCK_TTL_SECS`) | 30 minutes, refreshed by the office | WOPI | — |
| open save conflicts of a person (`MAX_SAVE_CONFLICTS`) | 100 | a person's own room stays small | — (the refused save is answered as before, nothing kept) |
| bytes of a person's open save conflicts, every version counted (`MAX_SAVE_CONFLICT_BYTES`) | 2 GiB | storage | — (as above) |
| event streams per tenant, Server-Sent Events and waiting long polls (`MAX_EVENT_STREAMS`) | 50 | connections of the server | 409 `events.too_many` |
| wait of a long poll for events (`MAX_EVENT_WAIT`) | 60 s | proxies cut idle connections | `events.wait_too_long` |
| events kept (`EVENT_RETENTION`) | 24 hours | a subscriber that was away longer reads the filter again | `events.gone` |
| events per answer (`EVENT_BATCH`) | 500 | | — (`next` continues) |
| content module code reads or hands over (`content`, `text`, `upload`, `put-upload`, `content-ticket`) (`MAX_MODULE_CONTENT`) | 16 MiB | memory of an order in module code; larger files go through upload tokens of a client | `module.content_too_large` |
| tools of a drone form, all counts added up (`MAX_TOOLS`); fixed outbound targets of a form (`drones::MAX_EGRESS`) | 4; 10 | the drone manifest schema | `module.drones_invalid` |
| approved outbound targets of a deployment (`hosts::MAX_EGRESS`) | 30 | the controller's limit | `deployment.bad_egress` |
| replacements of a provisional bridge token (`MAX_REPLACEMENTS`); its life without acknowledgement (`PROVISIONAL_MINUTES`) | 5; 10 minutes | a lost answer is repeated, not collected | 429 `bridge.retry_limit`; 401 `auth.expired_token` |
| renewals of a controller's own token per host in 24 hours (`RENEWALS_PER_DAY`) | 1 | the old token ends at the first use of the new one | 429 `host.renew_limit` |
| entries in one list of a catalog source (`MAX_ENTRIES`) | 5000 | the controller writes one list per source | 400 `registry.bad_request` |
| installs of a new package per tenant in 24 hours (`NEW_PACKAGES_PER_DAY`) | 3 | taken back and failed installs count; a package already on the instance does not | 429 `install.rate` |
| hours an operator's confirmation of a restart holds (`CONFIRM_HOURS`) | 24 | it also ends when the install fails | 409 `install.window_closed` |
| acknowledged bridge tokens per deployment in 24 hours (`TOKENS_PER_DAY`, `I3CM_BRIDGE_TOKENS_PER_DAY`); issued ones, acknowledged or not (`ISSUES_PER_CAP` times that) | 6; 12 | bounds what a taken-over controller collects | 429 `bridge.cap` |
| report of a host (`MAX_REPORT`); lock of a host (`LOCK_SECS`) | 256 KiB; 5 minutes | | 400 `report.too_large`; 409 `host.locked` |
| uploads module code creates in one order (`MAX_ORDER_PUT_UPLOADS`) | 200 (each answers a ticket) | | `module.too_many_uploads` |
| outputs of a worker run from module code (`MAX_MODULE_OUTPUT_BYTES`), workers at the same time per process (`WORKER_SLOTS`, `I3CM_WORKER_SLOTS`) | 16 MiB; 4 (previews and module code together), one per order | each file becomes an upload module code assigns | `worker.too_large`, `worker.busy` |
| objects per batch read (`MAX_BATCH_READ`) | 200 | size of the answer | `objects.too_many` |
| objects per batch read with `references` (`MAX_BATCH_READ_REFS`) | 50 | references are read per end of each object | `objects.too_many` |
| versions per page of the version list (`MAX_VERSIONS_PAGE`) | 1000 | details are judged per version of the page | next page with `?after=` (`I3cm-Next`) |
| entries of a directory up to which `pathName` is given (`MAX_PATH_NAMED`) | 10 000 | collisions are resolved over the complete listing | — (`pathName` absent) |
| hooks in phase `commit` | like other hooks: depth 16, within the time of the order | stops loops | `module.depth`, `module.timeout` |
| attempts of a processing type (`@retries`, `MAX_RETRIES`) | 1 to 20, `@retries()` 3 | a drone that always fails stops after a few tries | typecat `failure.bad_retries` |
| message of a failed attempt (`MAX_FAILURE_MESSAGE`); `tool`, `toolVersion` (`MAX_FAILURE_TOOL`) | 1 000 characters; 200 characters | a short text, details go into the log | `failure.bad_message` |
| log of a failed attempt (`MAX_FAILURE_LOG`) | 64 KiB | technical details only, never content | `failure.log_too_large` |
| waiting time after a failed attempt (`RETRY_BASE_SECS`, `RETRY_MAX_SECS`) | 60 s after the first, doubled with each further one, at most 1 hour | a failing tool is not hammered | — (a lock by filter leaves the object out meanwhile) |
| failures per page of the failure list (`MAX_FAILURES_PAGE`) | 100 by default, at most 500 (`more: true` above) | | — |
| errors kept per drone account (`DRONE_ERRORS_KEPT`) | the last 20, at most 7 days | control panel | — |
| wait for a database connection (`POOL_WAIT_SECS`) | 30 s | a request fails instead of waiting forever | 500 `pool` error |
| chain of hooks and calls | depth 16 | stops loops between hooks | `module.depth` |
| path in a filter (`MAX_RIGHTS_STEPS`) | 3 steps | cost in SQL | `path.too_long` (catalog) |
| terms of a filter, named filters expanded (`MAX_FILTER_TERMS`) | 32 | SQL plans | `filter.too_complex` (catalog) |
| reference joins of a filter (`MAX_FILTER_JOINS`) | 6 | SQL plans | `filter.too_complex` (catalog) |
| named filters referring to named filters (`MAX_FILTER_DEPTH`) | 4 levels | stops cycles | `filter.too_deep` (catalog) |
| `n` of a named filter's `first` (`MAX_FIRST_N`) | 1 to 1000 | the window is ranked in SQL over all objects of the filter | `filter.bad_first` (catalog) |
| keys in `per` and in `order` of a named filter's `first` (`MAX_FIRST_KEYS`) | 3 each | SQL plans | `filter.bad_first` (catalog) |
| token lifetime (`TOKEN_TTL_DAYS`, `TOKEN_TTL_MAX_DAYS`) | default 90 days, at most 365 | | `token.bad_ttl` |
| start token of `init-tenant` (`INIT_TOKEN_TTL_DAYS`) | 1 day | only for issuing lasting tokens | `auth.expired_token` |
| unused token | lapses after 90 days | | `auth.unused_token` |
| source check of a development tenant (`MAX_MODULES`, `MAX_FILES`, `MAX_BYTES`) | 16 modules, 400 files, 4 MiB | | `check.too_large` |
| source checks running at the same time (`MAX_CHECKS_PER_TENANT`, `MAX_CHECKS_PER_INSTANCE`) | 2 per tenant, 4 per instance | | 429 `check.busy` |
| operator secret | at least 32 characters | | the server does not start |
| operator session (`SESSION_MINUTES`, `MAX_SESSIONS`) | 30 minutes, never longer than the token it was opened with, only at the operator routes for people; at most 5 open per person (a sixth ends the oldest) | a session in a page's memory ends soon | `auth.expired_token`, `auth.revoked_token` |
| claim of a tenant created by the operator (`CLAIM_DAYS`) | redeemed once within 7 days | | `claim.invalid` |
| interval of tenant and user generators (`MIN_INTERVAL_SECS`) | at most one run per hour; module generators exempt | load of the instance | `generator.too_frequent` |
| generators per user (`MAX_PER_USER`) | 20 | | `generator.too_many` |
| tenant and user generators per tenant (`DEFAULT_TENANT_LIMIT`, operator: `I3CM_GENERATORS_PER_TENANT`) | 500; module generators not counted | | `generator.tenant_limit` |
| templates per generator (`MAX_TEMPLATES`) | 20 | | `generator.too_many_templates` |
| runs kept per generator (`RUN_LOG`) | 100 | | — |
| failures in a row before a generator rests (`FAILURES_TO_REST`) | 3 | a broken routine must not fail forever | — (state `resting`, a notice) |
| run of a generator | like an order of module code: 10 s, depth 16 | | `module.timeout`, `module.depth` |
| lifetime of an invitation (`INVITE_TTL_HOURS`, `INVITE_TTL_MAX_HOURS`) | 72 hours by default, at most 30 days (`ttl` in hours) | misuse of forwarded links | `invitation.bad_ttl` |
| attempts to redeem or look up invitations (`REDEEM_PER_ADDRESS`, `REDEEM_PER_INSTANCE`; `peek` and `redeem` count together) | 10 per minute per address, 100 per minute per instance | guessing, overload | 429 `invitation.rate_limited` |
| devices per account (`DEVICES_MAX`) | 20 | overview | `device.too_many` |
| device token (`DEVICE_TTL_DAYS`) | lapses after 90 days without use, at most 1 year | lost devices | `auth.unused_token`, `auth.expired_token` |
| device name (`DEVICE_NAME_MAX`) | 100 characters | | `device.bad_name` |

## Orders

`POST /v1/orders` executes operations in one transaction; `"dry_run": true` checks everything
and rolls back. Object ids are UUIDs or the `ref` of an object created earlier in the order.

Each operation locks the existing objects it changes (both ends of a reference, the parts of a
whole) before it checks anything about them, and holds them until the order ends. Orders on other
objects never wait; an order on the same objects waits up to `LOCK_WAIT_SECS`. Reads never wait.
If a later order committed an object first, an order that has written nothing yet takes a newer
number and goes on; one that already wrote something is refused with `order.retry` and nothing is
written; the server repeats such an order once by itself, clients may repeat it with the
same `Idempotency-Key`. Linking can end the same way, also for the object at a lookup end (see
[References](#references-rights-and-deletion)). Versions therefore form a clean chain per object, and each committed
writing transaction gets the next number of its tenant's sequence, taken right before the commit
(gap-free, in commit order; read-only orders and refused orders take none; orders with `hide`,
`unhide`, `protect` or `unprotect` take one though they write no version, see [Hiding](#hiding)
and [Protected rooms](#protected-rooms)). A dry run reports
the number it would have taken; it is not committed and never becomes a version. Keep orders
short: an operation holds what it locked until its order ends.

`"confirm": ["save-conflicts"]` confirms in advance that deleting an account in this order ends
its open save conflicts; without it such a delete answers 409 `account.open_save_conflicts` (see
[Save conflicts](#save-conflicts)). The hooks the order runs do not confirm with it.

`"confirm": ["agents"]` deactivates the agents a person invited together with a person the order
deactivates, also one its hooks deactivate (see [Agents a person invites](#agents-a-person-invites)).

`{"op": "hold", "id": "<id>"}` locks an object until the order ends without writing it: no
version, no `_changedAt`, the object does not count as written, and no hook runs. Orders that
hold or write the same object then run one after another, so a module can serialize imports
into one channel object it never changes. Holding needs read on the object (otherwise
`object.not_found`, as for an unknown id, also for a deleted object) and `write` on at least one
of its types (otherwise `rights.denied`): a mere reader cannot hold writers off. It meets a lock
of someone else like a write does (409 `lock.held`), works on frozen objects (holding changes
nothing) and does nothing for an object created earlier in the same order. Written or deleted
later in the same order, the object changes as usual. Holding locks only the object's own row,
not its parts or its whole. In an [explicit transaction](#explicit-transactions) `hold` keeps the
object from changing only until that order ends; until the transaction ends it keeps a delete lock
on it (see [transactions](transactions.md#locks)). To keep the object unchanged for the whole
transaction, lock it with `POST /v1/transactions/{id}/locks`. A change of a part versions its wholes and so waits for a held whole
as well, but placing or hiding a part does not; to keep parts stable, hold each part. Several objects held in
different orders in different sequences can make one order wait for the other; hold them in a
fixed order (for example sorted by id).

### Versions and conflicts

Every object carries its version: `_version` in `GET /v1/objects/{id}` (also the `ETag` header)
and in the front matter of its index. A read never returns a `_version` newer than the state it
shows; a write expecting the version of a stale read is refused with `version.changed`. A writer
that read an object can make the write depend on that version: `"expectVersions": {"<id>": <version>}` in an order, or `If-Match: "<version>"` on the
single-object shortcuts (`PATCH`, `DELETE`, types, `move`, `PUT …/content`, `PUT`/`DELETE …/texts/…`;
`*` asks for nothing, anything else that is not one version is refused with
`precondition.bad_if_match`). If the object changed meanwhile, the
whole order is refused with 409 `version.changed` (`params.id`, `expected`, `current`, and
`params.objects`: per changed object `{id, expected, current, object}` with the current state as
`GET /v1/objects/{id}` shows it; a caller who may not read one of the changed objects gets 404
`object.not_found` from the operation that names it, `rights.denied` for an object the order
changes without naming it (a whole, an end) and from `POST /v1/locks`, see *Locks*). Like all error
params, `params.id`, `expected` and `current` are strings; the entries of `params.objects` carry
numbers. Decide on that state and repeat with its version. Ids in
`expectVersions` that are not object ids are refused (`order.bad_expect`). The index file of an
object in an aspect carries `_version` in its front matter; writing the index back with it
writes only if nobody changed the object since. `GET /v1/objects/{id}?at=<version>` answers with
the version of the state shown at that point. Without an expected version the last writer wins. The version after a write is
the order's `txn`: versions are numbers of the tenant's sequence, not counters per object (an
object may go from 81858 to 81861).

### Explicit transactions

An order with `"transaction": "<id>"` belongs to an explicit transaction opened with
`POST /v1/transactions`: what it writes is pending, seen only by the transaction, until
`POST /v1/transactions/{id}/end` makes all of it valid at once (one version per object, under the
end's `txn`) or `rollback` throws it away. Only such orders join a transaction; the single-object
shortcuts, uploads and FUSE do not. `lock.held`, `value.reserved`, `order.retry` and `tenant.busy`
refuse only the one order; at `end` they abort the transaction like any other error, except
`order.retry` when the end runs into a lock: the transaction stays open, repeat the end. Any other
error of an order aborts it as well. Transaction hooks run once, at the end. Inside a
transaction `expectVersions` are checked against the valid versions at the end, also for objects
it does not write. Several orders of one transaction on the same object leave one version (the last
state). The order in which transactions became valid is their `seq` (given at the end, in commit
order), not their `txn`. A `dry_run` in a transaction checks against its pending state and
changes nothing; `end` takes `dry_run` as well. Routes, states, locks and limits: [Explicit transactions](transactions.md).

### Locks

`POST /v1/locks` holds objects for a while so that nobody else writes them:

```json
{"objects": ["<id>", "<id>"], "mode": "write", "ttl": 600}
{"filter": "@dms:needsMd", "limit": 5, "mode": "write"}
```

`mode` is `write` (exclusive, default), `read` (several readers may hold one; nobody else writes
while any is held) or `delete` (see [Delete locks](#delete-locks)). A lock takes all objects or none and covers their parts; with `filter` it takes
up to `limit` objects of a named filter that the caller may lock and nobody else holds. `limit`
is 1 by default; a larger one is cut to 100 (`MAX_LOCK_OBJECTS` in [Limits](#limits)) without an
error, so a lock by filter holds at most 100 objects, and a drone that wants more takes further
locks one after another. The filter and the right are checked again once the objects are
held, so an object another order
changed meanwhile is left out. With a filter with `first` (see [Filters](#filters)) the lock takes
members of the window only. `n` bounds the objects held only while their order keys stay as they
are: an object created later or changed to rank higher overtakes one already locked, and both are
then held. Locking needs write on the object, or read on it and `derive` (so
a worker that writes derived texts can lock a frozen object), or read on it and create on a type
that can be attached to it and is not attached yet. A lock by filter (kernel feature
`writable-filter`) asks for the filter's own type: it takes an object only where the caller may
write that type there as [`_writable`](#writable) says (or attach it where it is not attached), or,
where the type is attached, write a type it requires (the document a processing type hangs on), or
read the object and hold `derive` on one of its types (derived texts are free under protection, so
this also takes a write-protected object). Write on another type of the object does not count, and
otherwise a write-protected object is left out. A delegated account locks as with a list of ids. A frozen object is taken as before; a filter that
names `_frozen = false` or `_writable('<type>')` leaves it out. Name `_writable('<type>')` in the
filter itself, so that the same filter without a lock finds what the lock would take. A lock by filter on a processing type leaves
out objects with an open failure of it or waiting for their next attempt
([Failures of processing work](#failures-of-processing-work)). A lock by filter takes frozen objects like any other; name
`_frozen = false` in the filter to leave them out. The answer
names the lock (`lock`), the objects and when it expires:
`{"lock": "lk_…", "mode": "write", "objects": ["<id>"], "expires": "2026-11-29T10:00:00Z"}`. A lock by
filter that finds nothing to lock creates no lock and answers `{"lock": null, "objects": [],
"expires": null}`. A filter that does not exist, whose module is not active, or whose type the
caller may read nowhere is `404 filter.unknown`, as for its events. `filter` may be given as
`@ns:name` or `ns:name`; a name without its module is `400 filter.unknown` (see
[Events of a named filter](#events-of-a-named-filter) for how both errors name the filter).
`GET /v1/locks` lists the
caller's locks that have not expired
(`{"locks": [{"lock", "mode", "objects", "expires"}]}`, objects with their parts). Each lock id
appears once; a transaction's lock (`tx_…`) is listed with the strongest mode it holds on any
object.
An account holds at most 1000 locked objects (409 `lock.too_many`). The limit counts the objects
a lock names or a filter picks, not the parts (`@partOf`) locked with them: a document with many
pages counts once. The parts are locked and guarded all the same. The locks of an online office
count the same way.
`GET /v1/objects/{id}/locks` shows a reader of the object how it is locked, without lock ids:
`{"locks": [{"mode", "scope", "holder", "mine", "expires"}]}` (`scope: "content"`: an online office
edits the file; attributes stay writable). Orders present the locks they hold with
`"locks": ["lk_…"]` (or the header `I3cm-Lock: lk_…`, on every writing request including files of
aspects); `"release": true` (header `I3cm-Lock-Release: true`) releases, when the order commits,
the objects of those locks that the order wrote; the other objects stay locked.
`POST /v1/locks/{id}/release {"ids": [...]}` releases single objects of a lock
(`lock.not_in_lock` for one it does not hold; the answer names `remaining`). Writes that meet an
order holding the same object are repeated once by the server. Every writer that does not
present the lock, its holder included, is refused with 409 `lock.held` (`params.holder`,
`expires`): when `holder` is the caller, the order simply did not present the caller's own lock. A presented lock counts only for its holder and only as a write lock: someone else's
lock id, or an own read lock, does not open an object. A caller who may not read an object gets
404 `object.not_found` from the operation that names it instead of `lock.held` or
`version.changed` (`rights.denied` for an object the order changes without naming it, and from
`POST /v1/locks`). An order also meets locks on objects it changes along without naming them. For
a part of an object it deletes that the caller may not read, 409 `lock.held` carries `mode` only:
no `id`, `holder` or `expires`, since when a lock ends tells how someone works on an object the
caller does not see. For the holder of a weak link the kernel ends with its target (see
[References, rights and deletion](#references-rights-and-deletion)) that the caller may not read,
it carries not even `mode`.
`POST /v1/locks/{id}/refresh {"ttl": …}` sets the lock to expire `ttl` seconds from now (default
10 minutes; this may also shorten it), `DELETE /v1/locks/{id}`
releases it; whoever may grant rights in the rooms of the objects can break someone else's lock
with `DELETE /v1/locks/{id}?break=true` (recorded as a transaction of its own with `function`
`break` and a line in the audit trail naming the lock and its holder). There are no transactions across orders: what
belongs together goes into one order, or into an [explicit transaction](#explicit-transactions)
(`"transaction": "<id>"` beside `ops`).

```json
{"ops": [
  {"op": "create", "ref": "e", "room": "<room id>", "types": {"fibu:JournalEntry": {"documentDate": "2026-03-01", "postingDate": "2026-03-01", "documentNumber": "R-1", "fiscalYear": 2026}}},
  {"op": "create", "ref": "l1", "room": "<room id>", "types": {"fibu:JournalLine": {"side": "debit", "amount": {"amount": "10.00", "currency": "EUR"}}}},
  {"op": "link", "reference": "fibu:JournalLine.entry", "from": "l1", "to": "e"},
  {"op": "update", "id": "<id>", "types": {"base:Person": {"lastName": "New"}}},
  {"op": "attach", "id": "<id>", "type": "base:PersonAccount", "values": {"login": "x"}},
  {"op": "detach", "id": "<id>", "type": "base:PersonAccount"},
  {"op": "move", "id": "<id>", "room": "<room id>"},
  {"op": "place", "id": "<id>", "room": "<room id>"},
  {"op": "remove", "id": "<id>", "room": "<room id>"},
  {"op": "unlink", "reference": "fibu:JournalLine.account", "id": "<link id>"},
  {"op": "content", "id": "e", "mediaType": "application/pdf", "filename": "r-1.pdf", "ticket": "tk_…"},
  {"op": "text", "id": "e", "textType": "dms:mdplain", "content": "..."},
  {"op": "freeze", "id": "e"},
  {"op": "clone", "id": "<id>", "ref": "c", "room": "<room id>"},
  {"op": "hold", "id": "<id>"},
  {"op": "delete", "id": "<id>"}
]}
```

`clone` makes a new object like an existing one, with its parts (see [Cloning](#cloning)).

`link` takes `"rank"` for an ordered reference and `"replace": true` to end the links at a full
end in the same step (see **An end with a maximum is checked at the link** under
[References, rights and deletion](#references-rights-and-deletion)); `POST /v1/references` takes
both as well.

`update` writes the attributes it names, per type: `"attr": null` empties the attribute (a list
too), and an attribute the operation does not name keeps its value. Emptying a required
attribute is refused when the operation runs, not at the end of the order: 400 `value.required`
(`params.attribute`, `params.type`), the whole order is refused, also when a later operation of
it would fill the attribute again. This also holds for an `update` of a clone made in the same
order, although the required values a clone itself leaves empty are checked only at the end.
An `update` that names no value (`"types": {}`, only empty types, or only the kind a room has
already) changes nothing: it writes no version and needs no right beyond reading the object.
`PATCH /v1/objects/{id}` and the settings take values the same way.

`attach` writes the values given and leaves every other attribute of the type empty, also when
the object carried the type before and it was detached: a detach removes the type's values, and
attaching it again never brings back those of the earlier attachment (they stay in the object's
versions; required attributes must be given, `value.required`; see
[types](types.md#when-requires-is-checked)).

**Like another object.** Instead of `room`, `create` takes `"sameRoomsAs": "<id>"` or
`"sameRoomsAs": {"of": "<id>", "fallback": "<room id>"}` (other keys are refused); `<id>` is an
object id or the `ref` of an object created earlier in the order. The new object lies in every room
the model object lies in of its own (not those it has through a whole or by a placement rule), and
needs `create` in each of them; the copies are ordinary placements of the new object (a placement
rule that holds for it places it again on its own). A model object with no room of its own gives the `fallback` room, without one 409
`create.no_rooms`. `"sameWholeAs": "<id>"` makes the new object a part of the whole of the model
object (`@partOf`), over the same reference, or over the one part reference that fits the new
object and the whole (else 400 `create.no_part_reference`), with the rights of an ordinary `link`;
a model object without a whole gives a new object without one. A model object with several wholes
(older data, see [Parts](#parts)) refuses the `create` with 409 `object.second_whole`. These
links fire the link hooks of module code like an explicit `link` ([modules](modules.md#hooks)): a
hook guarding the whole may refuse the `create`. When the caller cannot read that whole, such a
refusal is 409 `create.link_refused`, naming nothing of the whole or of the hook's error. `sameWholeAs` goes with
`sameRoomsAs`, with `room`, or alone: then the object is created where a `create` without `room` is
(the root room), and lies in its whole's rooms as every part does. Both need read on the model
object (otherwise `object.not_found`). `room` and `sameRoomsAs` together are 400
`create.room_and_same_rooms`; a room or an assignment lies in one room, so a model object with
several rooms of its own gives 400 `create.one_room`. Errors never name the rooms or the whole taken
from the model object: a violation of the end state at one of them (say, the whole already holds
the most parts its end allows) is left out of `params.violations` and counted in `params.unnamed`.
A whole the caller cannot read answers `object.not_found` without an id. `_written` names what the
caller can read, as for any write. `POST /v1/objects` takes `sameRoomsAs` and `sameWholeAs` as well.

```json
{"op": "create", "ref": "next", "sameRoomsAs": {"of": "<task id>", "fallback": "<room id>"}, "sameWholeAs": "<task id>", "types": {"tasks:Task": {"subject": "Next step"}}}
```

`content` and `text` write the content and a text of an object in the same order as the structure,
so that both are stored or neither; content and text hooks of modules run for them. A `text`
operation with `"content": null` ends the text (no current version afterwards, the history keeps
it), as does `DELETE /v1/objects/{id}/texts/{textType}`; text hooks then see `"deleted": true`.
The content comes from a
pickup ticket (`ticket`, see [Uploads](#uploads)); `base64` instead of `ticket` is still accepted
for small contents (see [Limits](#limits)) and answered with the warning `content.inline_deprecated`.

Response: `{"txn": 123, "dry_run": false, "created": {"e": "<id>", ...}, "links": [...], "warnings": [...], "_written": {...}}`
(`warnings` only when there are any; `cloned` per `ref` of a `clone`, only in an order with one,
see [Cloning](#cloning)). `_written` names what the order wrote, in a dry run what it
would write: `created`, `updated`, `deleted` (object ids), `linked`, `unlinked` (link ids), `linkEnds`, `txn`,
and `hidden`, the number of written objects and links the caller cannot read (they are left out of
the lists; a link counts as readable when one of its ends is, a weak link the kernel ended with
its target only when its holder is; an object created and deleted in the
same order is in none). The lists stop at 1000 objects and 1000 links; links beyond are
neither listed nor counted (`"truncated": true`). `linkEnds` names the links of `linked` and
`unlinked` with their ends: `{"id", "reference", "from", "to"}` per link, `from` the end that
declares the reference, `to` the other one; an end the caller cannot read is `null`, `reference` is `null`
when `from` is not readable (the name would tell its type), and a link
ended in the order carries `"ended": true`. Answers of module operations (`POST /v1/modules/{m}/ops/{op}`) carry
`_written` at the top of an object answer, with the same filter for the caller (also what the
module wrote as its carrier); it is not part of an idempotent answer recorded for a repeat, and
operations run by a schedule or from other module code get none.
Integrity violations (preconditions, cardinalities, references needing a detached type) come
back as `integrity.violated` with a list of violations.

**Objects the caller cannot read.** Every operation on an existing object needs read on it
(any of its types; a hidden object only for a caller who may hide it; a group, membership or
assignment also for a caller who may `grant` it in its room; an object created in the same order
counts as readable), whatever rights the caller has on the types it names: `update`, `attach`,
`detach`, `delete`, `freeze`, `hold`, `place`, `remove`, `move`, `content`, `text`, `unlink` by
end, and `link` at both ends (not at the account an assignment is for, at the parent of a room,
see [Moving a room](#moving-a-room), nor at the caller's own account or groups). Without it the
answer is 404 `object.not_found` with the id, exactly as for an unknown id; `unlink` by link id
answers `reference.not_found` unless the caller reads one of the link's ends. So `attach` needs
read on the object and `create` on the type, `detach` read and `delete` (`grant` for groups,
memberships and assignments) on the type. Objects whose types all belong to modules no longer
active in the tenant count as readable for who may read those types, so they can still be
cleaned up. The read check comes first, after the guards for agents a person invited that need
only the order (`grant.reserved`, `base.managed` for `origin` on a create); the rights of the
operation (`rights.denied`), the guards that look at the stored object, and the state of the
object (for example 409 `type.already_attached`, 400 `type.not_attached`, 409 `object.frozen`,
`object.fixed_room`, `assignment.fixed`) only after it, so the state of an object is revealed
only to callers who may read it. The `before` hooks of modules on an existing object run only
after the read check as well: a hook that refuses never reveals an object the caller cannot
see. A room the operation puts an object into or takes it out of (`create` with `room`,
`place`, `remove`, `move`, the parent of a room) answers as an unknown room (404
`room.unknown`) where the caller cannot read it and something there is refused (rights, a
personal room, its place in the tree; a park room keeps `park.write_reserved`; a right that only
a [protection](#protected-rooms) takes away stays `room.protected`). The kernel's own orders are not affected.

### Events of a named filter

`GET /v1/filters` lists the named filters of the active modules whose type the caller may read:
`{"filters": [{"name", "type", "where", "events", "first"?, "openWork"?}]}` (`events: false` for filters with `%me`, time,
reference paths or `first`, which work in queries, views and locks only; `first` as the catalog
declares it; `openWork: true` for a filter of [open work](#open-work), absent otherwise).

`GET /v1/filters/{ns:name}/events` reports objects that entered or left a named filter (the same
detection as filter hooks of modules: only filters without `%me`, time, reference paths or `first`;
otherwise `400 filter.not_bindable` with `reason`). For a filter with `first`, follow a named filter
of its condition without `first` and read the window when it reports a change. Each
event is `{"seq", "kind": "enter" | "leave", "id", "filter"}`. Event numbers grow per tenant in the
order in which orders committed; they are not contiguous and need not start small. A filter that
does not exist, whose type the caller cannot read anywhere, or whose module is not active, is
`404 filter.unknown`; the three answer alike, so a caller does not learn whether the filter
exists. These checks come first: `filter.not_bindable` answers only a caller who may know the
filter. A name without its module (`open` instead of `example:open`) is `400 filter.unknown`
with a hint on spelling. Both errors, here and for a lock by filter, name the filter in
`params.filter` as `GET /v1/filters` lists it (`ns:name`, without `@`) and carry the same hint
for the same case. A subscriber gets only events of
objects it may read (a leave of a deleted object: if it may read objects of the type where the
object lay). A hidden object's events are left out unless the subscriber may hide it and asks
with `?hidden=true` (see [Hiding](#hiding)). Two ways to receive them:

* Long poll: `?after=<seq>&wait=<s>` answers `{"events": [...], "next": <seq>}` as soon as there is
  something, at the latest after `wait` seconds (at most 60). Without `after` the answer starts at
  the current end (`events` empty, `next` to continue from).
* Server-Sent Events: `Accept: text/event-stream`, resumed with `Last-Event-ID` or `?after=`; each
  event has `id: <seq>` and `event: enter|leave`; a comment line every 15 s keeps the connection.

The cursor also moves past events the subscriber may not see. An open stream checks token, account
and rights again every 30 s; when they no longer hold, or on any error, it sends one `event: error`
and ends (reconnect with `Last-Event-ID`). Events are kept 24 hours; a cursor behind events that
were dropped (also `after=0`) gets `events.gone`. To set up again without a gap: first take the
head (`next` of a call without `after`), then read the state (`GET /v1/types/{t}/objects?where=@ns:name`),
then continue with `after=<head>`; what changed while you read comes as events after the head. Events are written only for orders that run with the
module runtime (the normal server).

### Drone accounts

A drone is a program that works for a tenant without a person: it waits for events, locks
objects, reads their content and writes results. `POST /v1/drones {"name": "ocr-1", "profiles":
["dms:renderer"], "ttl": 90}` (needs the right to grant rights at the root room) creates the account
`drone:<name>` (type `base:DroneAccount`; a name has no colon, `drone.bad_name`, so that no name
looks like the login of a module's drone form) with the given profiles and answers its id and a
token (`token.token`, shown once). The profiles are those of the active modules (`GET /v1/profiles`
lists them; `dms:renderer` is the one for text recognition and conversion). A drone account never grants rights or issues tokens for others, even
with an administrator profile; it has no password and no interactive login. Deactivating a drone
or deleting it releases its locks at once.

**Configuration.** Attach `base:DroneConfig` to the drone account (`{"op": "attach", "id":
"<drone>", "type": "base:DroneConfig", "values": {"filters": ["dms:needsMdOcr"], "worker":
"ocrmypdf", "concurrency": 2, "pollSeconds": 60}}`). `filters` names the named filters the drone
works on (`ns:name`, see `GET /v1/filters`). `paused: true` (default false) is a hint to the
drone, not a lock-out: a lock by filter answers as one that found nothing (`{"lock": null,
"objects": [], "expires": null}`), but reading, events and locks on named ids go on, and the
locks it holds stay until it releases them or they expire; to stop a drone, deactivate it.
`paused: false` lets it fetch again. Free settings go into the text `base:settings`, a JSON
object written as a text: `{"op": "text", "id": "<drone>", "textType": "base:settings", "content":
"{\"batch\": 10}"}` (an `update` names values by type and does not take `values`). Credentials never
go there. The check is a heuristic against mistakes, not a protection: a key that names one is
refused when it holds a text, an object or a list (numbers, yes/no and empty texts pass, so
`maxTokens: 4096` is a setting). A key is split into words (at separators and where a
lower-case letter is followed by an upper-case one; trailing digits dropped). `password`,
`passwort`, `passwd`, `passphrase`, `credential`, `apikey`, `accesskey`, `secretkey`, `privatekey`,
`authorization` and `bearer` count anywhere in a word, `secret` and `token` at its end, `pass`, `pwd`, `pin` and
`cookie` only as a whole word; two neighbouring words also count joined. So `smtp_password`,
`dbpassword`, `Pass-Word`, `accessToken`, `jwtsecret` and `api_key` are refused, `tokenizer`,
`secretary` and `cookies_allowed` pass. A value that carries one (a URL with user and password, a value starting
with `Bearer `, `Basic` followed by base64, a private key block) is refused with `droneconfig.secret` (`key` names
where), anything but a JSON object with `droneconfig.bad_settings`. Credentials stay in the
environment of the drone. A drone reads its own entry (configuration, state, errors, queue) with
`GET /v1/drones/me`; other accounts get `404 drone.not_a_drone` there.

**Control panel** (tenant administrators: the right to grant at the root room; everyone else gets
`404`):

| Request | Answer |
|---|---|
| `GET /v1/drones` | all drone accounts, each as below |
| `GET /v1/drones/{id}` | `id`, `name`, `profiles`, `state` (`active`: contact within `idleAfterSeconds`; `idle`; `deactivated`), `idleAfterSeconds` (300, or `pollSeconds × 3` when longer), `lastContact`, `openLocks`, `validTokens`, `errors` (the last 20 failed writes of the drone: orders and module operations, locks, uploads, content and text writes, event subscriptions — not reads that find nothing; `at`, `errorId`, `description`, `hint` in the language of `Accept-Language`), `config` (as attached, with `settings`), `queue` (per configured filter: `filter`, `open` = objects matching it as the drone may read them, counted up to 10 000 with `more: true` above, kept 30 s; an unusable filter gives `open: null` with `errorId`) |
| `POST /v1/drones/{id}/deactivate` | switches the drone off: its tokens stop working at once, open event streams end within 30 s, locks are released; answers `deactivated: true`, `state: "deactivated"` |
| `POST /v1/drones/{id}/activate` | switches it on again (its tokens work again unless revoked or expired); answers `deactivated: false` and the `state` it is in now by its last contact: `active` when that was within `idleAfterSeconds`, else `idle` until it is in contact again |
| `POST /v1/drones/{id}/rotate-token` | body `{"ttl": 90}` optional; answers a new token once (`token.token`) and revokes every other token of the drone at once (`revoked`: how many) |
| `GET /v1/workers` | installed workers and workers named in drone configurations: `name`, `version`, `description`, `tools`, `previewable`, `installed`, `signature` (`signed`: the package came with a signature; `trusted`: a key this instance trusts made it, with `key`), `sha256`, `loadError` (why an installed worker did not load), `drones` (ids). For tenant administrators only (it names the drones); a drone learns its worker from `GET /v1/drones/me` and the version from the package |

The drones' client (`i3cm-core-client`) can take a new token from its token file while it runs. It
keeps the previous token until a request with the new one succeeds (`GET /v1/drones/me` answers, or
404 `drone.not_a_drone`), and goes back to the previous token when the new one is refused with 401
`auth.invalid_token`, `auth.revoked_token` or `auth.expired_token`; a refused token is not taken
from the file again until the file holds another. Any other answer keeps both tokens, and the drone
tries again at its next tick. Only this confirmation request of the drone (`confirm_token`)
confirms the new token or goes back; the drone's work requests change nothing, and a work request
refused while the token changed is repeated once. Because `rotate-token` revokes the other tokens at
once, going back only helps while the previous token is still valid, for example after a wrong or
half-written token file.

The queue counts what a listing of the filter would show the drone (its rights, blocks
included), at most for the first 10 configured filters of a drone. It takes any named
filter a drone can poll with `POST /v1/locks {"filter": …}`, also one with paths, `now()` or
`today()` (those serve no events, but polling works). Unusable filters are reported and kept 30 s
as well.

### Failures of processing work

A **processing type** is work a drone or a schedule does: an order subtype attached to an object
(`@requires(Document) @retries(3) class Unpack {}`), or the result type of work on a frozen
object (the drone creates the result object at the first failed attempt). It declares
`@retries(n)` (1 to 20; `@retries()` is 3) and may name a failure context with
`@failureContext("unpack")` (`dms:unpack`; without it the context is the processing type).
typecat generates for each one a **failure type** `<Type>Failure` (`dms:UnpackFailure`), a
`base:Failure` (`@noFreeze`) with the fields `message`, `tool`, `toolVersion`, `failedAt`,
`attempts`, `final`, `processingType`, `context`,
`resolution`, `resolvedAt`, `resolvedBy`. A module never declares one (typecat `failure.declared`,
the catalog check `failure.bad_type`); failures of several processing types can hang on one
object at the same time, one per processing type.

**Only the kernel counts attempts.**

* `POST /v1/objects/{id}/fail {"type": "dms:Unpack", "message": "…", "final": false, "tool":
  "unzip", "toolVersion": "6.0", "log": "step 3: exit 2"}` reports a failed attempt, outside the
  order that did the work (after its rollback), with or without a lock. It needs read on the object
  and `write` on the processing type at it, or instead a valid lock by filter the caller holds on
  the object for that processing type (a drone that found the work through a filter on the type,
  with `write` only on the object's other types); otherwise 404 `rights.denied`, before anything
  about the object's state. For a write-protected object `write` does not count, only the lock:
  a caller who would hold `write` without the protection but has no lock gets 403
  `room.protected` (`params.room` the object's `protectedBy`, `art` `write`). So does a caller
  whose `write` lies only inside a protected area, also for an object that is not
  write-protected (`params.room` the protected room on that path). A caller without `write`
  either way keeps 404 `rights.denied`, naming no room (see [Protected rooms](#protected-rooms)).
  The report claims the work of the caller's lock by filter: a repeat of the report while that lock is valid (an answer that got lost) is the same attempt and answers
  `"counted": false` with the attempts as they are: one lock by filter covers one counted attempt;
  to report another attempt, take the lock anew. With an `Idempotency-Key` a repeat gets the
  first answer itself (module code's `fail` has no key: each call counts as above). A valid write lock of someone else refuses it (409 `lock.held`); the object
  carries the type (409 `failure.not_attached`),
  has no open failure of it (409 `failure.open`); `message` is 1 to 1000 characters without
  content of the object (`failure.bad_message`), `log` at most 64 KiB of technical details
  (`failure.log_too_large`). A type without `@retries` is `failure.not_processing`. The answer:
  `{"attempts": 1, "retries": 3, "failed": false, "counted": true, "failureType":
  "dms:UnpackFailure", "retryAfter": "…"}`. NUL characters in message, tool and log are dropped.
  When the reporter's lock on the object already expired and its expiry was counted, the report
  is the same attempt: `counted: false`, the counter stays.
* A lock a filter on the processing type took (`POST /v1/locks {"filter": …}` with a filter whose
  `type` is the processing type) that **expires** while the type still hangs on the object counts
  one attempt (message `the lock expired before the work was done`), once, and only while the
  object still stands in the lock's filter; a released lock or a lock whose attempt was reported
  with `fail` counts nothing. The server counts them every minute, each in one transaction with
  what it attaches; a count that fails leaves the lock for the next run.
* Below the limit each attempt sets a waiting time (60 s, doubled per attempt, at most 1 hour); in
  it a lock by filter on the processing type leaves the object out. The attempt that reaches
  `@retries`, or one with `"final": true` (a damaged archive, a package above the unpacker's
  limits), makes the kernel create a `base:FailureLog` in the park room of `base` and attach the
  failure type (`"failed": true`); the drone's own write lock on the object is presented for it.
  Counting, the log and the failure type are one transaction: when attaching fails, the counter
  stays where it was. From then on a lock by filter leaves the object out, the object cannot be
  frozen (`object.no_freeze`), and the work (the order subtype) stays attached. The queue of a
  drone (`GET /v1/drones/{id}`) leaves out such objects and those in their waiting time as well.
* The attempts of work go when the processing type is detached or the object deleted.
* Failure types are attached, changed and detached by the kernel alone: every other order gets
  409 `failure.kernel_only`; `base:FailureLog` is `base.managed`.

**The failure list.** `GET /v1/failures?context=dms:unpack&type=dms:Unpack&limit=100` lists the
open failures, newest first: `{"failures": [{"id", "rooms", "mainType", "processingType",
"failureType", "context", "message", "tool", "toolVersion", "failedAt", "attempts", "final",
"log": {"id", "log"}, "readable", "types"}], "more": false}`. It shows the failures of a
processing type to whoever holds `read` on its failure type at the root room, whatever room the
object lies in; `types` (the object's types with display names, failure types left out),
`rooms` and `mainType` only when the caller reads a type of the object beyond its failure types
(`readable`). The right on a
failure type opens nothing else of the object: reading it by id shows only the failure part. A
drone sees no failures.

**Resolving** needs `delete` on the failure type at the root room; the kernel writes, the module's
hooks run and may refuse.

* `POST /v1/failures/{id}/{type}/retry` (`type`: the processing type) notes `resolution: "retried"`,
  `resolvedAt` and `resolvedBy` in the failure (kept in the object's versions), detaches it and
  sets the attempts back: the drone finds the work again. On a result object the failure goes as
  well; the drone finds the work again only when its filter does not leave out the existing
  result.
* `POST /v1/failures/{id}/{type}/discard` detaches the failure and the order subtype. On a result
  object (whose own type is the processing type) the failure stays with `resolution:
  "discarded"`, so a filter "no result" does not find the work again; it leaves the list, and a
  resolved failure no longer keeps the object from being frozen.
* Both mark the log `resolvedAt` and set the attempts back in the same transaction; no open
  failure of the type is 404 `failure.not_found`.
* Work that reaches a final failure again after a retry (or after a discard and a new attach of
  the order subtype) gets a fresh failure: the kernel attaches the failure type with only the
  values of the new attempt (`tool` and `toolVersion` are empty unless the new attempt reports
  them; `resolution`, `resolvedAt`, `resolvedBy` are empty), so it is open, listed, keeps the
  object from being frozen and is resolved like the first.
* While the failure hangs, the processing type cannot be detached (409 `integrity.violated` with
  `type.precondition`: the failure type requires it); `discard` detaches both.

### Workers

A worker is a WebAssembly component of the world `i3cm:worker` (`wit/worker/worker.wit`, see
`docs/developer/workers.md`). Drones run it with tools. The kernel runs it without tools: as a preview that stores nothing
(below), and inside an order when module code calls `run-worker`.

| Request | Who | Answer |
|---|---|---|
| `POST /v1/workers/{name}/preview` | tenant administrators | body `{"task": {…}, "inputs": [{"name": "md", "object": "<id>"}, {"name": "scan", "ticket": "tk_…", "mediaType": "application/pdf"}]}`; runs the worker without tools and stores nothing: `verdict`, `texts` (by text type), `blobs` (`name`, `mediaType`, `size`, `sha256`, `base64`), `metrics`, `note`, `toolVersion`, `log`, `durationMs` |
| `GET /v1/workers/{name}/package` | drones of the tenant, tenant administrators | the installed package (`application/gzip`) with `I3cm-Signature` (hex ed25519 signature, when the package came with one), `I3cm-Signature-Trusted` (`true` when a key this instance trusts made it; an instance that allows unsigned packages, with both `I3CM_ALLOW_DEVELOPMENT` and `I3CM_ALLOW_UNSIGNED_PACKAGES`, also takes and keeps a signature of another key, marked `false`) and `I3cm-Worker-Version`; the drone verifies it against its own keys |

Inputs are object ids (read with the caller's rights: `404` otherwise) or pickup tickets
(not used up by a preview), never checksums or bytes (`worker.bad_input`). When the worker declares its
inputs (`inputs` in `GET /v1/workers`), an object input named `content` is the object's content and
any other name one of its texts (`md` reads the text `md`); undeclared names are refused. Module
code runs a worker inside its order with `run-worker` (see `docs/developer/modules.md`). Workers run
on threads of their own, never on the threads that serve requests: at most `I3CM_WORKER_SLOTS` (4)
at the same time in a process, previews and module code together; a preview over that waits up to
30 s, then `503 worker.busy` (`run-worker` in module code waits until the order's deadline, then the
same error): try again a few seconds later. A slot is held until the worker has really ended, also
when the client gave up on the request. Limits: 16 inputs,
64 MiB of inputs, 32 output files and 64 MiB of outputs, 1 MiB of log, 256 MiB of memory, 10 s.
Errors: `worker.unknown`, `worker.busy`, `worker.changed` (package replaced since the start; restart),
`worker.needs_tools` (the worker runs tools, see its `tools`),
`worker.failed` (422, the worker's own error in `workerErrorId`, `workerDescription`,
`workerHint`), `worker.timeout`, `worker.out_of_memory` (the worker needed more than 256 MiB),
`worker.trap` (any other failure of the worker's code, with `detail`), `worker.too_large`.

### Generators

A generator runs, after a recurrence rule, an operation of a module or the cloning of its
templates, in the identity it was made for, with that identity's rights at the time of each run.
Generators and their templates are objects (`base:Generator`, `base:GeneratorTemplate`, see
[types](types.md#generators-and-the-settings-of-the-tenant)) that only the kernel writes and no
profile reads: these routes are the way to them, and every change and every run is a version with
a commit number. A change through these routes waits at most 5 seconds for a run of the generator
in progress (`409 generator.running`), and like any write of the tenant it can answer
`409 tenant.busy` or `409 order.retry`; repeat the request.

* **Origin decides who changes it**, not rights: `user` (an own routine) only its user, `tenant`
  only tenant administrators (accounts that may grant rights at the root room), `module` only its
  module from module code (`generator` on a connection, see [modules](modules.md)). Tenant
  administrators may also resume a resting module generator. Others do not see a generator
  (`generator.not_found`); who sees it but may not change it gets `generator.origin`.
* `POST /v1/generators {"rrule": "FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=7", "target": {"op": "ns:op",
  "params": {}}, "name": "..."}` creates a user generator running as the caller. Tenant
  administrators create tenant generators with `"origin": "tenant", "carrier": "ns:name"`: they run
  as a carrier a module offers for it (`forTenantGenerators: true` in `module.ts`); a user cannot
  let a generator run as a carrier (`generator.identity`), a drone account owns no generators
  (`generator.drone`).
* Rules (UTC): `FREQ=MINUTELY|HOURLY|DAILY|WEEKLY|MONTHLY` with `INTERVAL`, `BYDAY` (daily,
  weekly), `BYMONTHDAY` (monthly), `BYHOUR`, `BYMINUTE`; intervals count from 1970-01-01, weeks from
  Monday. Other parts are refused (`generator.bad_rrule`). A new or resumed generator first runs at
  the next occurrence; missed occurrences are not made up (an occurrence still waiting when the
  next one is due gives way to it), each occurrence runs exactly once even with several main
  containers.
* **Templates** (`"target": {"clone": true, "room": "<room id>"}`): `POST
  /v1/generators/{id}/templates {"types": {"ns:Type": {attributes}}, "texts": {"ns:text": "..."},
  "content": {"from": "<object id>"}, "links": [{"reference": "ns:Type.end", "to": "<id>"}]}`, `PUT`
  and `DELETE /v1/generators/{id}/templates/{tid}`. A template belongs to its generator only: no
  profile reads it, so it appears in no aspect, list, search, `grep`, FUSE view or export; required
  attributes may be empty until a run. The object named in `content.from` must be readable by the
  caller and by the account the generator runs as (`template.source_unreadable` otherwise). A run
  creates one object per template in the room, with the texts, the content that object has at the
  time of the run (no copy of the file) and the links to objects outside the templates; hooks run
  as for any order. If that object has no content then, the run fails with `content.none`; if it
  was deleted, with `template.source_gone`; if the generator's account can no longer read it, with
  `rights.denied`. Each counts as a failure: after three in a row the generator rests. `rules` at
  the generator set attributes per run: `{"due": "P3D"}` (an ISO duration added to the run's date,
  for dates and date-times) or `{"title": "Closing {month}"}` (`{date}`, `{month}`, `{year}`,
  `{run}`); a key `ns:Type.attr` limits a rule to one type.
* `GET /v1/generators/{id}/preview[?count=5]` shows what the generator will do without writing:
  `next` (the next occurrences, at most 20), `run` (the number of the next run) and, for a
  generator that clones, `ops`: the operations of the next run with the rules applied (or
  `{"error": …}` if the templates cannot be cloned), with the rights of the account the generator
  runs as, as the run will be.
* `GET /v1/generators` lists what the caller may change or resume, `GET /v1/generators/{id}` adds
  the templates (`content` with the current `sha256`, `mediaType`, `size` and `filename` of the
  object named in `from`, for a caller who may read that object; otherwise, and when it has no
  content, `from` alone), the last 100 runs (`due`, `doneAt`, `result`, `error`, `created`: the
  clones' ids by their local names or `{"result": …}` with the operation's answer; read from the
  generator's versions) and the open notice; `PATCH` changes `name`, `rrule`, `target`, `rules`
  (never origin or identity); `DELETE` deletes the generator with its templates (a last version of
  each, marked deleted).
* **Errors**: a failed run is logged; the generator keeps one notice (`GET
  /v1/generators/notices`: own user generators, and for tenant administrators the tenant and module
  generators), updated by later failures; after three failures in a row it rests until `POST
  /v1/generators/{id}/resume` (rule, target and identity unchanged). A generator whose account is
  deactivated or deleted rests at its next run: user generators without a notice, the others with
  one for the tenant administrators. A run that meets a passing conflict (`lock.held`,
  `lock.expired`, `version.changed`, `order.retry`, `tenant.busy`) writes nothing and counts
  nothing: the occurrence stays open, and a later scheduler pass runs it while it is still the due
  one. A tenant administrator does not see the runs and failures of other users' generators.
  Occurrences of a
  module that is not installed or not active in the tenant are logged as `skipped` (not run, not
  counted, no notice) until it is back; a user generator whose module went missing therefore
  stays silent: its log shows it.
* The `schedules` of a module are module generators (name `schedule:<op>`, running as the module's
  first carrier); they follow the module's catalog on every scheduler pass (new ones created,
  removed ones deleted, changed rules taken over, a resting state kept); while the module is
  missing from the catalog or inactive in the tenant they are kept as they are.

## Objects: bodies and answers

The single-operation shortcuts take the same fields as the operations of an order:

* `POST /v1/objects` `{"room": "<room id>", "types": {"ns:Type": {attributes}, …}}` creates an
  object in that room; the answer is that of an order (see [Orders](#orders)), the new id under
  `created.new`.
* `PATCH /v1/objects/{id}` `{"types": {"ns:Type": {attributes to change}}}` changes attributes of
  parts the object has; attributes not named stay as they are. `If-Match: "<version>"` makes it
  conditional.
* `DELETE /v1/objects/{id}`, `POST`/`DELETE /v1/objects/{id}/types/{type}` (body: the attributes),
  `POST /v1/objects/{id}/move {"room": "<id>", "from"?: "<id>"}`, `POST /v1/objects/{id}/freeze`,
  `POST /v1/references {"reference", "from", "to", "rank"?, "replace"?}`.

`GET /v1/objects/{id}` answers the current state with the readable parts only:

```json
{"id": "<id>", "room": "<room id>", "rooms": ["<room id>"], "placements": [{"room": "<room id>", "origin": "own"}, {"room": "<room id>", "origin": "whole"}], "deleted": false, "created_by": "<account>", "created_at": "2026-11-29T09:00:00Z",
 "types": [{"type": "tasks:Task", "implied": false, "displayName": "First task", "displayDescription": ""}],
 "parts": [{"type": "tasks:Task", "attributes": {"subject": "First task", "status": "open"}}],
 "content": null, "texts": [], "_version": 17, "frozen": false, "frozenVersion": null,
 "_may": {"write": true, "delete": false, "freeze": false, "content": true, "clone": true,
          "writeTypes": {"tasks:Task": true}}}
```

`frozen` tells whether the object is frozen and `frozenVersion` the version that froze it (see
[Freezing](#freezing)); read with `?at=`, both describe the object at that version. A hidden
object, read by a caller who may hide it, carries `hidden` (see [Hiding](#hiding)). A
write-protected object carries `protectedBy`, the protected room that keeps it from being
written, the same for every caller (see [Protected rooms](#protected-rooms); current state only,
also in `POST /v1/objects/batch` and in the object module code reads with `get`, not in lists
and summaries; kernels without the feature
`object-protected-by` do not send it).

`_may` tells what the caller may do with the object now, with the caller's own rights, so a
client offers only what will work:

- `write`: an update of the object as `PATCH` checks it, the right to write on every explicit
  type. It is stricter than what the office and a content write need: once another module
  attaches a part the caller may not write (a task), `write` is `false`, although the caller may
  still write its own part; `writeTypes` shows which parts it may write (module code asks
  `may(id, "write@<module>:<Type>")`).
- `content`: the right to write the content, on the type part that holds it, as a content write
  and the office check it. For the office, the `mode` that `wopi-session` answers decides.
- `delete`: the right to delete the whole as a delete checks it (see
  [Deleting, freezing and moving a whole](#deleting-freezing-and-moving-a-whole)), with no block
  on the object or one of its parts, and
  neither of them a part of a frozen whole the delete does not take along. There is no `delete`
  per type in `_may`: the right on one type only detaches that type (`detach`), and a client
  that offers detaching asks with the order; the right on a type does not delete the whole.
- `freeze`: as a freeze checks it, by the same rule as `delete`, the object's parts included.
- `writeTypes`: per explicit type the caller can see on the object, whether it may write that
  type part (`write` on the type, as `PATCH` checks it for the types it changes). Where `write`
  is `false` because of a type the caller may not write (a part another module attached), a
  client still offers writing the types marked `true`. All `false` on a frozen object.
- `clone`: the object is readable and carries no type that cannot be cloned (`@notClonable`, the
  structural types of the base), see [Cloning](#cloning). It says nothing about a target room,
  and it stays `true` on a frozen object.

The values are effective, not only the rights: on a deleted object all values are `false`; on a
frozen object `write`, `freeze` and `content` are `false`, while `delete` follows the rights, since
a frozen object may be deleted as a whole, with its parts (see [Freezing](#freezing)). `delete` is
`false` where the object or one of its parts belongs to a frozen whole the delete does not take
along. Locks held by others do not count (see [Locks](#locks)): an order may still be refused
because of such a lock. `_may` comes only with `GET /v1/objects/{id}` for the current state. It is not sent
with `?at=` (nor with `via`, which needs `at`), in `POST /v1/objects/batch`, or in lists and
summaries. When it cannot be determined, the field is left out and the read answers as usual.
Kernels before 0.13 do not send it. A client treats a missing `_may` (or a missing value in it) as
unknown and lets the order decide; it does not read it as `false`.

`rooms` names the rooms the object lies in that the caller may read (a version read with `?at=`
names all of them). `room` is kept for now as the first of them; read `rooms`. When the caller may read none of the
rooms, `rooms` is empty and `room` is `null`. `placements` names, for the same readable rooms, why
the object lies there: `origin` `own` (a placement of its own: created, placed or moved there, also
a fallback room a placement rule chose), `whole` (it lies there because its whole does, see
[Parts](#parts)) or `rule` (a module's placement rule put it there, see
[Placement rules and assurances](#placement-rules-and-assurances); it ends with the rule).
A room with both appears twice (in no particular order); `rooms` stays as it is.
`content` is `{"sha256", "size", "mediaType", "filename"}` when the object has content; `texts`
names the text types it has. `sha256` is the content hash: the SHA-256 of the bytes as 64
lowercase hex digits, the same value as the `ETag` of `GET /v1/objects/{id}/content` (in quotes)
and as `sha256` of an upload. It belongs to the current content (with `?at=`, to that version's);
filter on it with `_content.sha256` (see [Filters](#filters)), for example to find the objects
that carry the same content before storing it once more. Lists (`GET /v1/types/{type}/objects`, `…/ends/{end}`,
`GET /v1/rooms/{id}/objects`) answer an array of summaries
`[{"id", "displayName", "types": ["ns:Type"]}]`, with `value` when listed by `attr`.
`GET /v1/rooms/{id}/objects` pages with `limit` (1 to 1000, default 100) and `offset`; the header
`I3cm-Next` carries the offset of the next page and is absent at the real end (unreadable objects
are left out after paging, so a short page is not the end, as for ends). Read an object
for its attributes, or several at once with `POST /v1/objects/batch`. `GET /v1/types` names the
types of the active modules with their required attributes; `GET /v1/types/{type}` gives one type
in full (value types, enum values, content, texts, the references that end at it).

## Uploads

Bytes go to the server first and are attached afterwards. An account asks for an upload token
(an agent a person invited only when it may write or create somewhere, never in read mode:
`rights.denied`) (`POST /v1/upload-tokens`, answer `token`, `url`, `expires`, `maxPartSize`, `maxSize`) and sends
files to `url` (`/upload/{tenant}`) with `Authorization: Upload <token>`. Each finished file is
answered with `sha256`, `size` and a pickup ticket `tk_…`; an order attaches it with the `content`
operation (`"ticket": "tk_…"`). Nothing else comes into being with an upload: no object, no
assignment. If the order fails, the ticket stays valid; an order of an explicit transaction holds
it until the end, and a rollback or abort of the transaction makes it valid again.

```sh
T=$(curl -s -X POST -H "Authorization: Bearer $TOKEN" $SERVER/v1/upload-tokens)
URL=$(echo "$T" | jq -r .url); UT=$(echo "$T" | jq -r .token)
# files up to 64 MiB: one request (optionally &sha256=<64 lowercase hex> to have the bytes checked)
curl -X POST -H "Authorization: Upload $UT" -H "X-Filename: r-1.pdf" --data-binary @r-1.pdf "$URL?single=1&mediaType=application/pdf"
# large files: open a session, send parts (any order, a repeat of the same part changes nothing), complete
curl -X POST -H "Authorization: Upload $UT" $URL/sessions
curl -X PUT  -H "Authorization: Upload $UT" --data-binary @part1 $URL/sessions/<id>/parts/1
curl -X POST -H "Authorization: Upload $UT" -d '{"parts": 2, "sha256": "<optional>"}' $URL/sessions/<id>/complete
# not needed after all: release the session, or a ticket
curl -X DELETE -H "Authorization: Upload $UT" $URL/sessions/<id>
curl -X POST -H "Authorization: Bearer $TOKEN" -d '{"ticket": "tk_…"}' $SERVER/v1/tickets/release
```

* The token's signature is checked first, before the database is asked: one of another tenant
  is `upload.wrong_tenant`, a forged or broken one `upload.bad_token`, a too old one
  `upload.token_expired` (all 401). The token is a bearer credential for uploads only; it reads
  nothing and attaches nothing.
* Each upload request (a single file, opening a session, a part, `complete`, reading a session,
  releasing one) then asks the database whether the tenant still exists, the account is active
  and it has not become a module's carrier. A token of a purged tenant, of a deleted or
  deactivated account, or of an account that is now a carrier, is `upload.bad_token` (401), also
  within its hour. Only a repeat of a part already kept is answered without this check.
* A ticket is a bearer credential as well: whoever holds it may attach the content once, the
  rights on the object decide (409 `ticket.invalid` for an unknown, used, released or expired
  ticket, one an open transaction holds, also one of another tenant). Only a hash of the ticket
  is stored. A checksum alone attaches nothing.
* A file in one request (`?single=1`) is at most 64 MiB (`upload.part_too_large` above that);
  larger files go through a session.
* `mediaType` (query, or `complete` body) and the file name (header `X-Filename`, percent-encoded
  UTF-8 allowed, or `filename` in the `complete` body, which wins over the header; never in the
  address) are optional. A `content` operation that names no
  `mediaType` or `filename` takes them from the ticket (`content.media_type_missing` if neither has
  one). A `sha256` (query `sha256` with `?single=1`, or `complete` body) is checked against the
  bytes. One that is not 64 lowercase hexadecimal characters is `upload.bad_checksum` (an uppercase
  digest too); one that does not match the bytes is `upload.checksum_mismatch`.
* Parts are numbered from 1 without gaps and may have any size up to the part limit. `complete`
  with `parts` names missing parts (`upload.incomplete`, `missing`); a checksum mismatch keeps the
  session open (send a missing or wrong part and complete again). Always send `parts`, or `sha256`:
  without `parts` the highest part received counts as the last one, so a missing last part is not
  noticed and a shorter file gets a ticket. A part received above `parts` is put in as well. A part
  is kept once: sending it again with the same bytes answers as the first time and changes nothing;
  other bytes under a part number already received (compared by SHA-256, also of another size) are
  409 `upload.part_conflict` and the part received first stays. A file that changed goes through a
  new session. `GET $URL/sessions/<id>` lists the parts received, so an
  interrupted transfer resumes with the missing ones. Sessions belong to the tenant they were opened in
  (`upload.session_not_found` in another one).
* The limit of uploads per token counts running requests. A single file and opening a session
  also count the token's open sessions: a token with 8 open sessions gets 409 `upload.too_many`
  for both, but still sends parts and completes. `complete` takes one slot while it puts the parts
  together. A session is completed by one request at a time: a second
  `complete` meanwhile is 409 `upload.completing`. Wait for the running one; its answer carries the
  ticket.
* Releasing: a ticket or session not needed any more (say, the module answered that the file is a
  duplicate) is released by its owner instead of waiting a day for it to expire. Its bytes stop
  counting against `upload.staging_full` at once.
  * `POST /v1/tickets/release` with `{"ticket": "tk_…"}` (bearer token or session; the ticket goes
    in the body, never in the address) releases a ticket the calling account was issued, whether
    from an upload (the account that asked for the upload token) or from `content/ticket`. It then
    counts no longer against `upload.staging_full` or `ticket.too_many`. The answer is
    `{"released": true}`. A ticket that is gone already answers `{"released": false}` and touches
    nothing: attached by an order (also one of a transaction still open), released before,
    expired, unknown or of another tenant. Releasing a ticket an order attached never touches the
    stored content. A ticket issued to another account
    is 404 `rights.denied`; a body without a `tk_…` ticket is 400 `request.invalid`. A released
    ticket attaches nothing (409 `ticket.invalid`). Its bytes are removed by the collector when
    nothing else names them.
  * `DELETE $URL/sessions/<id>` (with `Authorization: Upload <token>` of the account that opened the
    session; any of its tokens) ends an open session and removes its parts at once. The answer is
    `{"id", "released": true}`. A session that is gone already answers `"released": false`:
    released, completed, expired, unknown or of another tenant. A session opened by another account
    is 404 `rights.denied`; one being completed at that moment is 409 `upload.completing`. Parts and
    `complete` for a released session are 404 `upload.session_not_found`.
* Repeat later: `upload.too_many`, `upload.staging_full`, `ticket.too_many` and `upload.completing`
  (all 409) pass when uploads end, tickets are attached, released or expire. Not by repeating:
  `ticket.invalid` (409; upload again or ask for a new ticket) and the token errors (401; ask for
  a new token).
* The drones' client (`i3cm-core-client`) repeats `upload.too_many`, `upload.staging_full` and
  `ticket.too_many` as infrastructure errors. It resumes a session with the missing parts. It skips a part
  only when its size fits this attempt. When a resumed session answers `upload.part_conflict` (a part
  of another size was received before) or `complete` answers `upload.checksum_mismatch` (the file
  changed between attempts), it releases that session, opens a new one and sends the whole file. `release_ticket`
  gives up a ticket it does not need.
* The answer for content the tenant has already looks like any other: an upload tells nothing about
  what else is stored.
* `POST /v1/objects/{id}/content/ticket` gives a fresh ticket for the content of an object the
  caller may read (`ticket`, `sha256`, `size`, `mediaType`, `expiresAt`); attaching it elsewhere copies no
  bytes. A drone hands a file to a module operation this way.
* Downloads (`GET /v1/objects/{id}/content` and files of aspects backed by content) answer one range
  per request; a `Range` header that is not a single `bytes=` range is ignored and the whole content
  is sent (as HTTP allows), an unsatisfiable one gives 416.
* Bytes are kept per tenant; the same content in two tenants is stored twice. Content no row names
  any more (no object, buffer or valid ticket) is removed by the collector after a grace
  period (see the operator documentation, `gc-blobs`). An autosave buffer past its time is removed
  as well, and its content with it.

## Idempotent requests

`POST /v1/orders`, `POST /v1/modules/{name}/ops/{op}`, `POST /v1/objects/{id}/fail`, `POST /v1/aspects/{aspect}/function` and `POST /v1/agents/{a}/pane/keys` take a header `Idempotency-Key` (1 to 255 visible ASCII characters, `!` to `~`, after spaces around
it are trimmed; no spaces inside; e.g. a UUID; otherwise 400 `idempotency.bad_key`). Keys belong to the account. The first request with a key runs; a repeat with the same key on
the same endpoint and the same body returns the stored answer with `Idempotent-Replay: true` and
writes nothing. For orders and module operations the answer is stored in the same transaction as
the data, so a repeat after a crash or a lost connection finds it. The same key with another endpoint or body is `409 idempotency.conflict`; a repeat
while the first request still runs is `409 idempotency.in_progress`. Only successful answers are
stored: after an error (4xx or 5xx) the key is free again. The client library and the tools send a
fresh key with every order. A module operation marked `secretResult` (its answer carries a secret, such
as a redemption code) keeps only a marker: a repeat with its key answers
`409 idempotency.secret_result`; send a new key to get a new answer.

## Endpoints

| Method and path | Purpose |
|---|---|
| `POST /v1/objects`, `PATCH`/`DELETE /v1/objects/{id}` | single-operation shortcuts (`?dry_run=true`); `DELETE` takes `I3cm-Confirm: save-conflicts` as an order takes `confirm` |
| `POST`/`DELETE /v1/objects/{id}/types/{type}` | attach / detach a type |
| `POST /v1/objects/{id}/move` | `{"room", "from"?}`: move to a room (see [Rooms and placements](#rooms-and-placements)) |
| `POST /v1/objects/{id}/freeze` | freeze the object with its parts (see [Freezing](#freezing)) |
| `GET /v1/objects/{id}` | current state, readable parts only; `?at=<version>` for an earlier state (needs `history`, see [Earlier versions](#earlier-versions)); `?at=&via=&end=` for an object reached through a frozen object |
| `POST /v1/objects/default-views` | `{"ids": [...], "all"?: true, "aspect"?: "ns:aspect"}` (at most 200): the [default views](#default-views) of the objects, `{"objects": [{"id", "entries"}], "missing": [...]}`; reads only |
| `GET /v1/objects/{id}/default-views?all=&aspect=` | the [default views](#default-views) of one object, `{"id", "entries"}` |
| `POST /v1/objects/batch` | `{"ids": [...], "references"?: true}` (at most 200, with `references` at most 50, `objects.too_many`): `{"objects": [...], "missing": [...]}`, each object with `_version`; ids that do not exist or are not readable are in `missing`. With `references: true` each object carries `references` (end → ids of readable objects, at most 100 per end, as `query` in module code) and `referencesTruncated`: the ends with more readable objects than returned (ends the caller cannot read are skipped; an end with more than 500 links may be listed after scanning those). An end name that several references of the object have is left out of `references` and listed in `referencesAmbiguous` (see [modules](modules.md#names-shared-with-other-modules)) |
| `GET /v1/objects/{id}/versions` | needs `history` on a part the caller reads (otherwise `rights.denied`; only parts with `history` count below). Every version the object had, up to its `_version`: `{"version", "at", "account", "kinds"}`, oldest first. `kinds` names what changed in it: `created`, `state` (deleted, and restored once deleted objects can be restored; a delete counts as `state` only, not as `attributes`, though the rows of the object's types carry the mark), `frozen` (the version that froze it), `attributes`, `type` (attached or detached, also later detached types), `content`, `text`, `reference` (a link made or ended), `part` (nothing of the object itself changed: a part of it did, see [References](#references-rights-and-deletion)), `migration` (a version the kernel wrote when the object's type became a folder type and moved its items and name, see [Types](types.md#late-folder-types); shown to a caller who reads any part of the object). Each kind only for the parts the caller may read; a version whose changes the caller may not read in detail stays in the list as `{"version", "at", "kinds": ["hidden"]}`, without account. `created`, `state` and `frozen` count as detail of the whole object: only a caller who reads every type it carries sees them, and only such a caller sees the account of the first version (the creation), also when it shows through a readable part. Types of modules inactive in the tenant do not count. A link whose other end the caller cannot read shows as `hidden`; an other end deleted since counts as readable for a caller who could read it where it lay: one who may read a type it carried when it was deleted, in a room it lay in (of its own or through its whole), checked as a read of the live object there (a hidden object counts only for a caller who may hide it). A type detached before the order that deleted the object does not count; a type that the deleting order itself detached does. So a link made or ended before that delete, or ended by it (`@weak`), shows as `reference` with its account. Versions name no other end. Every link shows as `hidden` while the caller lacks `history` on a part it reads; per page at most 200 other ends are checked, links to further ones show as `hidden` as well. Paged: `?limit=` (1 to 1000, default 1000), `?after=<version>` for the next page, its value in the header `I3cm-Next` (absent at the end); `?newest=true` lists newest first |
| `GET /v1/objects/{id}/blockers` | the references that stand in the way of deleting the object (needs the right to delete the whole, see [Deleting, freezing and moving a whole](#deleting-freezing-and-moving-a-whole); `limit`, `after`, next anchor in `I3cm-Next`; the anchor is a position, so references that change between two pages may shift one entry of the same holder and field; one request looks at no more than 10,000 references per reference table and 2,000 holders, beyond that `total_capped` and no next page), see [References, rights and deletion](#references-rights-and-deletion) |
| `GET /v1/objects/{id}/ends/{end}` | objects at a named reference end (`limit`, `offset`); the header `I3cm-Next` carries the offset of the next page and is absent at the real end. Unreadable objects are left out after paging, so a short or empty page is not the end: page on with `I3cm-Next`. Paging this way counts the links at the end, unreadable ones included (how many there are, not who they are). `?at=<version>` lists a datum end as it was in that version of the object (`ends.at_unsupported`, 400, for a lookup end); a datum end of a frozen object always lists its objects as they were when it was frozen. Such entries carry `at` (see [Earlier versions](#earlier-versions)). `q` and `prefix`: the [search slot](#search-slot-of-lists). An end name that several references of the object have is 400 `path.ambiguous` (params `end`, `references`) |
| `GET /v1/objects/{id}/content` | binary content, streamed (`?at=`, `?at=&via=&end=` as for the object); `?tenant=<id>` only for backup readers (see [Backup readers](#backup-readers)), for anyone else only the caller's own tenant (otherwise `object.not_found`). While a restored tenant waits for its contents, the answer is `503 content.not_restored` with `Retry-After`: the contents are loaded after the rows have been restored; repeat later. A content missing for good (not in the backup a tenant was restored from) answers `404 content.lost`. `Range: bytes=…` gives 206 with `Content-Range`; `ETag` is the SHA-256; `Content-Disposition` carries the file name, for names beyond ASCII as `filename*=UTF-8''…` (RFC 5987) with an ASCII stand-in in `filename`. Stored content is never run as a page: it is served with `X-Content-Type-Options: nosniff` and `Content-Security-Policy: sandbox`, as are texts, view files and view indexes ([0020](../decisions/0020-stored-content-is-never-run-as-a-page.md)) |
| `PUT /v1/objects/{id}/content` | write content directly (`Content-Type`, `X-Filename`); deprecated, answered with `Deprecation: true`: use upload tokens and tickets |
| `POST /v1/upload-tokens`; `POST /upload/{tenant}?single=1`, `POST /upload/{tenant}/sessions`, `PUT …/sessions/{id}/parts/{n}`, `GET …/sessions/{id}`, `DELETE …/sessions/{id}`, `POST …/sessions/{id}/complete` (with `Authorization: Upload <token>`); `POST /v1/objects/{id}/content/ticket`, `POST /v1/tickets/release` | uploads and tickets (see [Uploads](#uploads)) |
| `PUT`/`GET`/`DELETE /v1/objects/{id}/texts/{textType}` | texts, e.g. `base:mail.md` (DELETE ends the text; `GET` takes `?at=` and `?at=&via=&end=` as the object, a derived text comes as it is now); `GET` names the text `<id>.<textType with : and / as ->.md` in `Content-Disposition` |
| `POST /v1/references`, `DELETE /v1/references/{reference}/{id}` | link / unlink |
| `GET /v1/me`, `GET /v1/me/groups` | me and my groups (resolved through subgroups); `GET /v1/me` carries `_tenant: {id, name, development, developmentSince, timeZone, effectiveTimeZone}` (`developmentSince`: when the tenant became a development tenant, null for an ordinary one) (`effectiveTimeZone`: the tenant's zone, else the server's `I3CM_TIMEZONE`, else `UTC`) |
| `PUT /v1/tenant/time-zone` | `{"timeZone": "Europe/Berlin" \| null}`: the zone `today()` is the calendar day of (tenant administrators; others get `rights.denied`, an unknown name `tenant.bad_time_zone`); in force from the next query, audited; a version of the tenant's `base:TenantSettings` |
| `GET /v1/search?q=` | full-text search over the objects the caller may read, see [Full-text search](#full-text-search) |
| `PUT /v1/tenant/search-configs` | `{"configs": ["simple", "german_compound"] \| null}`: the text search configurations of the tenant (tenant administrators; others get `rights.denied`); the index of the tenant is rebuilt with them, see [Full-text search](#full-text-search); a version of the tenant's `base:TenantSettings` |
| `POST /v1/qr` | a QR code as SVG for a text or a SEPA credit transfer (EPC QR code, GiroCode), see [QR codes](#qr-codes) |
| `GET /v1/groups/{id}/members` | members, `?transitive=true` |
| `GET /v1/rooms` | module rooms by key (the declared path; `<module>:park…` for park rooms) and `root` |
| `GET /v1/park/{module}/objects`, `/objects/{id}` | tenant administrators only: the objects in a module's park room, paged with `after` (the `next` of the previous page) and `limit`; each look is recorded (`park.read`), more than 60 looks a minute are `park.rate` (429), counted per server process (with several containers each counts on its own); see [profiles and rights](../tenant-admin/profiles-and-rights.md#park-rooms) |
| `GET /v1/rooms/{id}` | the room's protection against writing: `{id, protected, protectedAt, protectedBy, _may: {protect}}`, see [Protected rooms](#protected-rooms); it answers where the caller reads the room or holds `protect` at it, a room the caller neither reads nor may protect is `room.unknown` |
| `POST /v1/rooms/{id}/protect`, `POST /v1/rooms/{id}/unprotect` | the order operations `protect` and `unprotect` (an order answer; `?dry_run=true`) |
| `GET /v1/rooms/{id}/children`, `/objects`, `/path` | room tree; `/objects` pages with `limit` and `offset` (the next offset in `I3cm-Next`) and takes the [search slot](#search-slot-of-lists) `q` and `prefix` |
| `GET /v1/folders`, `GET`/`PATCH`/`DELETE /v1/folders/{id}`, `GET`/`POST /v1/folders/{id}/children`, `GET`/`POST /v1/folders/{id}/items`, `DELETE /v1/folders/{id}/items/{object}` | folders, see [Folders](#folders) |
| `GET /v1/types` | types of the active modules: `[{"type", "abstract", "extends", "required": [...], "attributes": {"name": "kind"}}]` |
| `GET /v1/types/{type}` | one type in full and the references that end at it (`type.unknown` for a type of no active module) |
| `GET /v1/locks` | the caller's locks (see [Locks](#locks)) |
| `POST`/`GET /v1/transactions`, `GET`/`DELETE /v1/transactions/{id}`, `POST …/{id}/resume`, `POST …/{id}/locks`, `GET …/{id}/objects`, `POST …/{id}/end`, `POST …/{id}/rollback` | explicit transactions: open, list (`?state=`, `?all=true`), read, abort (administrators), check, lock, the objects written, end (`dry_run`), roll back; see [Explicit transactions](transactions.md) |
| `POST /v1/objects/{id}/fail` | report a failed attempt of processing work (see [Failures of processing work](#failures-of-processing-work)) |
| `GET /v1/failures` | the open failures the caller may see |
| `POST /v1/failures/{id}/{type}/retry`, `POST /v1/failures/{id}/{type}/discard` | resolve a failure |
| `GET /v1/save-conflicts` | the caller's open save conflicts (`original`, `since`, `limit`, `after`), see [Save conflicts](#save-conflicts) |
| `POST /v1/save-conflicts/{id}/accept`, `…/keep`, `…/discard` | end a save conflict: `{"expectVersion"}` (and `I3cm-Lock`), `{"room", "types", "name"?}`, no body; see [Save conflicts](#save-conflicts) |
| `GET /v1/types/{type}/objects` | list by one attribute: `attr`, `eq` or `from`/`to`, `desc`, `limit` (without `attr` ordered by object id); paging by key with `after=<last id>` (or `offset` for short lists); or `where=<filter>` in the filter language (`active = true`, `@ns:name`), only readable objects, ordered by id, paged with `after` and `limit` (at most 500), combinable with `attr` together with `eq` or `from`/`to` (the intersection of both, one query; the values follow the attribute's type: an integer or decimal only as digits, a boolean as `true` or `false`, else `value.invalid`), not with `attr` alone, `desc` or `offset` (`list.where_combined`); an invalid `where` gives the error of the filter language. `q` and `prefix`: the [search slot](#search-slot-of-lists), with every form of the list; this is also the list a reference picker takes its candidates from |
| `GET /v1/types/{type}/groups` | counts per `unit` (year, month, day) of a date attribute `attr` |
| `GET /v1/catalog`, `GET /v1/profiles` | catalog and profiles; each profile carries `assign` (`person`, `account` or `data`: who it is meant for, see [types](types.md#profiles)) |
| `GET /v1/settings`, `GET`/`PUT /v1/settings/{module}` | the caller's own settings per module, see [Settings of a person](#settings-of-a-person) |
| `POST /v1/assignments` | `{"profile": "fibu:accountant", "carrier": "<group or account>", "room"?: "<room>", "mask"?: "read"}`: a shorthand for an order creating a `base:Assignment` (see [Assignments](#assignments)); with `mask` `read` only the profile's `read` acts, required for an agent invited read only (`agent.read_only`) |
| `GET /v1/assignments`, `DELETE /v1/assignments/{id}` | current assignments with `room`, `profileRooms`, `mask` (`read` or null), `origin` (`agentCopy`, `module:<m>`, `rule:<m>:<r>` or empty) and `movedFrom` (the room of the assignment a module's carrier moved it from, or null) (`?carrier=` filters), end one (an order deleting it) |
| `POST /v1/tokens` | `{"account": "<id>", "label": "...", "ttl": 90, "purpose": "personal-tool"}` issues a token (`label` at most 200 characters, no control characters: `token.bad_label`; `purpose` optional, see [personal tool tokens](#tokens)); see Tokens |
| `GET /v1/tokens`, `DELETE /v1/tokens/{id}` | list (without secrets; `current` marks the token of the request, `purpose` a personal tool's), revoke |
| `GET /v1/metrics` | requests served by this server process; placements written by rules and parts following their wholes (`placementMovements`) |
| `GET /health` | liveness, no token; always 200 while the server runs, `text/plain` body `ok`. `GET /health?format=json` answers `application/json` with counts from the server's memory: `failed`, the tenants whose last sync in this process failed as a whole or left a module held (until a later sync of the tenant succeeds), and while the start's module sync runs `syncing` with the tenants of that pass `done`, `waiting` and `failed` (`{"status": "ok", "failed": 0, "syncing": {"done": 3, "waiting": 9, "failed": 0}}`); no tenant names |
| `GET /v1/version` | version, source revision and `features` (what this kernel offers: `agent-invitations`, `agent-panes`, `agents-keep-running`, `assignment-move`, `audit-token`, `blockers`, `cli-audit`, `cli-json`, `cli-out`, `clone`, `db-url-file`, `events`, `failures`, `folder-supertype`, `folders`, `get-with`, `hook-report`, `host-objects`, `host-room-protection`, `host-trust-audit`, `install-dry-run`, `install-objects`, `invitation-peek`, `keys-by-prefix`, `keys-reload`, `link-replace`, `list-search`, `module-agents`, `module-list`, `module-transactions`, `object-protected-by`, `open-work`, `operator-tenant`, `pane-typed`, `personal-tool-tokens`, `query-room`, `redact`, `room-kind-later`, `room-kinds`, `room-protect`, `seat-adopt`, `seat-requester`, `seats`, `solo-http`, `tenant-time`, `ui-pages`, `weak-references`, `writable-filter`; `room-protect`: rooms protected against writing ([Protected rooms](#protected-rooms)); `object-protected-by`: `protectedBy` on an object's answer, the protected room that keeps it from being written ([Protected rooms](#protected-rooms)); `open-work`: named filters marked `openWork` keep the objects they find from becoming write-protected (`room.open_processing`) or frozen (`object.open_work`), see [Open work](#open-work); `folders`, `room-kinds`, `seats`: [folders](#folders), room kinds and seats ([types](types.md#room-kinds-and-seats)); `seat-adopt`: the order operation `adopt` ([modules](modules.md#groups-become-seats)); `seat-requester`: module code acting as a carrier seats and unseats the person whose request started the operation without reading their account ([Seats](#seats)); `room-kind-later`: the carrier of a kind's module gives a room it created itself, and that has no kind yet, that kind also outside a lifecycle hook, from an operation or a schedule ([types](types.md#room-kinds-and-seats)); `get-with`: module code has `get-with`, `get` with a choice of reference ends, see [Module code](modules.md#module-code-webassembly); `hook-report`: the answer of a module's `activate` or `upgrade` hook may carry a `report`, which the kernel logs and puts into the sync report at the module's entry, see [Lifecycle hooks](modules.md#hook-reports); `host-room-protection`: module code has `room-protection`, a room's protection as `GET /v1/rooms/{id}` answers it, see [Module code](modules.md#module-code-webassembly); `invitation-peek`: `POST /v1/invitations/peek` names whom an invitation signs in without redeeming it ([Sessions in the browser](#invitation-peek)); `install-dry-run`: installs take `?dry_run=true` ([Catalog and installs](#catalog-and-installs), [operator](../operator/tenants-and-modules.md#installing-modules)); `link-replace`: `link` takes `"replace": true` ([References, rights and deletion](#references-rights-and-deletion)); `folder-supertype`: a new version of a module may make a type with objects a folder type ([types](types.md#late-folder-types)); `query-room`: `query` of module code takes the filter key `room` ([Module code](modules.md#module-code-webassembly)); `list-search`: lists take the [search slot](#search-slot-of-lists) `q` and `prefix`; `blockers`: references protect their target (`object.referenced`, `GET /v1/objects/{id}/blockers`, `blockers` in module code, see [References, rights and deletion](#references-rights-and-deletion)); `pane-typed`: typing into an agent's pane needs `write` on the pane type the module declares only, see [Panes of agents](#panes-of-agents); `personal-tool-tokens`: `POST /v1/tokens` takes `purpose` `personal-tool`, `GET /v1/tokens` marks the token of the request with `current`, and a module's carrier gets no token (see [Tokens](#tokens)); `assignment-move`: a module's carrier, through the module's code, moves an assignment of the module's own profile beyond its own rights and the new one names the old room in `movedFrom`, see [moving assignments](modules.md#moving-assignments); `weak-references`: a reference marked `@weak` protects no target, its links end with the target, see [References, rights and deletion](#references-rights-and-deletion); `writable-filter`: the filter criterion `_writable('<type>')` and locks by filter that ask for the filter's type, see [Filters](#writable) and [Locks](#locks)), no token |
| `GET /v1/objects/{id}/eval?expr=` | evaluate a path (FHIRPath, profile views) on an object |
| `GET /v1/aspects` | aspects |
| `GET /v1/aspects/{aspect}/children?node=&after=&limit=` | children of a node; empty `node` is the entry; `limit` 1 to 1000, default 1000. Every listing pages by key: the header `I3cm-Next` is an opaque cursor; page with `after=<I3cm-Next>`, passed back unchanged, and stop when the header is absent (the last page may be empty). Do not use the last node of the page: objects the caller cannot read are left out after paging, so a short or empty page is not the end. A cursor the listing does not hold is `400 after.unknown`; a listing that is built anew per request (the children of an object, a folder) may skip or repeat one entry when it changed between two pages. `offset` (short listings) is ignored when `after` is given; send only one. `q` and `prefix`: the [search slot](#search-slot-of-lists): only the object nodes whose object it finds, in the order of the listing; groups and files are not found; `offset` counts the nodes found (at most 5,000 nodes are read per request, see there) |
| `GET /v1/aspects/{aspect}/path?node=` | the chain of nodes from the top of the view down to `node` (to open a tree at a node) |
| `GET /v1/aspects/{aspect}/node?node=` | details: name, description, attributes, files, tabs, functions (each `{name, label}` with `op` or `url`) |
| `POST /v1/aspects/{aspect}/function?node=&name=` | run a function of a node that names an operation, see [Functions of a node](#functions-of-a-node) |
| `GET /v1/agents/{a}/pane`, `POST /v1/agents/{a}/pane/keys` | a snapshot of an agent's pane, and typing into it, through the module that offers it, see [Panes of agents](#panes-of-agents) |
| `POST /v1/aspects/{aspect}/locate` | where objects stand in the view: `{"ids": [...]}`, see [Locating objects](#locating-objects) |
| `GET /v1/aspects/{aspect}/data?node=o:<id>` | the data of an object node as raw values, with the rights of the view: `{"aspect", "node", "id", "types", "attributes": {key: [values]}, "tabs": {key: [{"node", "id", "cells": {key: [values]}}]}}`, keys as the aspect names its attributes, tabs and columns; rows the caller cannot read are absent; a group node is `aspect.bad_node` |
| `GET /v1/aspects/{aspect}/file?node=&name=` | a file of a node |
| `PUT /v1/aspects/{aspect}/file?node=&name=` | write a file of a node: the content or text behind it (one order) |
| `PUT /v1/aspects/{aspect}/index?node=` | write the index of an object: changed values in the front matter become an update (one order) |
| `POST /v1/aspects/{aspect}/drop?node=&name=` | a new file in a folder whose sub node declares `dropType`: creates an object with the bytes as content, linked over the folder's reference end |
| `GET /v1/aspects/{aspect}/tab?node=&tab=&offset=&limit=&sort=&desc=&format=` | one tab of an object node or a group node: `{key, label, columns, total, rows: [{node, displayName, type, cells}]}`, paged (default 100, at most 1000), sorted by the server by column index `sort` (`desc=true` descending; numbers, integer and decimal attributes and amounts by value, other values (also number-like text) as lower-case text, empty cells last in both directions; in a group tab a plain attribute of the entry type sorts in the database); `format=csv` or `format=xlsx` returns **all** rows as a download (CSV: UTF-8 with BOM, RFC 4180; a tab without columns exports the display names; a group tab exports at most 20,000 rows, `aspect.tab_too_large` beyond). The node details of a group list its tabs with empty `rows`; read them here. A group without an object the caller can read is `404 aspect.no_group`, the same as a group that does not exist, on every route that takes the node (details, tabs, `path`, `entry`, `index`, `children`). Pages of a tab may hold fewer rows than `limit` while `total` is higher (an object that can no longer be shown is left out), so page by `offset` until `offset ≥ total`. A group export reads every row one by one and keeps them in memory; it may take a while for large groups. `q` and `prefix`: the [search slot](#search-slot-of-lists): only the rows whose object it finds count, for `total`, sorting, paging and the export alike; a group whose rows it leaves out answers an empty page (a group without any readable object stays `aspect.no_group`) |
| `GET /v1/aspects/{aspect}/index?node=&name=` | the index of a node (Markdown, see below) |
| `GET /v1/aspects/{aspect}/entry?node=&name=` | the node itself with the metadata of a listing |
| `POST /v1/aspects/{aspect}/files` | several files at once: `{"items": [{"node", "name"}, {"node", "index": true, "name"}]}`, answers `[{"data": "<base64>"}, …]` |
| `POST /v1/tools/{tool}`, `POST /v1/tools/exec` | the Unix tools on the data, see [tools.md](tools.md) |
| `GET /v1/backup/tenants`, `GET /v1/backup/tenants/{id}/changes` | backup readers only, see [Backup readers](#backup-readers) |

The content and text routes (`GET`/`PUT …/content`, `PUT`/`GET`/`DELETE …/texts/{textType}`, and
`POST …/wopi-session`, `GET`/`DELETE …/wopi-buffer`, `POST …/wopi-buffer/adopt`) decide whether
the object exists by the rule of orders: to a caller who cannot read it (a hidden one included,
unless the caller may hide it) it does not exist, 404 `object.not_found` with `params.id`, exactly
as for an unknown id. As for an order, a group, membership or assignment the caller may grant, and
an object the caller could read if its modules were active, exist. Only then are its parts and the
caller's rights told: 400 `type.no_such_part` when the object has no type with content, or none
that carries the text type, 404 `rights.denied` when the caller may not read (`GET`) or write
(the other routes, the buffer routes included) that part; `wopi.no_action` also comes only then.
Answers that depend only on the request or the instance come before: an unknown text type
(`text.unknown_type`), a session asked for by an account that is not a person's
(`wopi.person_only`), a bad session mode (`wopi.bad_mode`), an office that is not set up
(`wopi.not_configured`), a malformed `If-Match` on a write (`precondition.bad_if_match`).

### Functions of a node

The details of a node list its functions. A function with `url` is a page of the module; the
client opens it. A function with `op` is run by the kernel:

```
POST /v1/aspects/{aspect}/function?node=<node>&name=<function>
{"comment": "done"}
```

The body is optional; when sent it is a JSON object, the parameters of the operation
(`400 aspect.bad_params` otherwise). The kernel resolves the node with the caller's rights, so
the usual rights and node errors apply (`aspect.bad_node`, `aspect.no_group`, …). It then runs
the operation in the caller's identity, as one order, and adds `_context` to the parameters:
`{"aspect", "node", "object", "type"}` (`object` is the id of the object the node stands for,
`type` its type; at a group node `object` is `null`). A `_context` the caller sends is replaced. `node` is opaque for the operation
too: it may return it, but not interpret it. The answer is the operation's answer, with
`_written` as for `POST /v1/modules/{m}/ops/{op}`. An `Idempotency-Key` is honoured as there: a
repeat with the same key answers the first run.

A function runs at any node of an object the caller can read; the view's filter (`where`) is
not applied (a known limit).

A function the node does not declare is `404 aspect.unknown_function`, as is a function with a
`url`. `module.hook_only` cannot occur: a function cannot name a `hookOnly` operation, which is
checked when the catalog is loaded. On a server running without module code the call answers `404 module.no_runtime`.

### Locating objects

`POST /v1/aspects/{aspect}/locate` with `{"ids": ["<id>", ...]}` (at most 100,
`400 aspect.too_many_ids` beyond) answers an object with one entry per id: the chain of nodes from
the top of the view down to the object's node, as `GET /v1/aspects/{aspect}/path` gives it, or
`null` for an object that cannot be shown (not found, not readable). Other failures answer as
errors; a view of a module that is not active in the tenant is `404 aspect.unknown`. Known limit:
the view's filter (`where`) is not applied when locating. An object that stands
under several groups (a list attribute in `groupBy`) is located under the first. Use it to load
again the nodes above changed objects (the ids of `_written`) without knowing the tree.

Every entry is either a **node** (`"file": false`: it has details and children, possibly none)
or a **file** (`"file": true`: bytes, fetched with `file?node=&name=`). `node` is an opaque id:
clients pass it back unchanged and never build or parse it. `id` is set when an object stands
behind the entry, to switch to the generic object API. Entries of an object node appear in the
order of the aspect definition.

Every entry also carries `name` (the display name without `/`, used in paths), `size`,
`changedAt` and `ino`. For a file they describe its bytes; for a node they describe its
**index**. `ino` is derived from what the bytes are: the content and the texts of an object
have the same number in every view, the index of an object is the same within one aspect.
An object of an aspect whose name rule has a fallback (below) also carries `fallbackName`.
`pathName` is the entry's name in paths with collisions resolved as below, exactly as the file
system and the tools show it (`Plan ~2`): in `children` (also page by page) and in `entry` (the name
in the listing of the node's parent; for the top of a view it is absent). It needs the complete
listing of the directory, so it is absent there when the directory holds more than 10,000 entries;
the index then links from `name`, as before. A page other than a complete first one reads the
directory's listing (up to that limit) once more for the names.

**Equal names.** `name` need not be unique within a listing; clients that need unique names
(FUSE, tools) resolve collisions over the complete listing: an entry whose `name` occurs more
than once takes its `fallbackName`, names that still collide stay plain for the smallest node id
and get ` ~2`, ` ~3`, … in node id order. The result does not depend on the order of the listing,
so a name always means the same object (`i3cm_tools::project`). An index shown under such a
name links relative to that name and has its own `ino`.

The **index** of an object node is a Markdown file: front matter with `_id`, `_type`, `_room`,
`_version`, `_pathName` and the readable attributes, then the display name, the description and the
references as `[[target|label]]` links. Targets below the node (its sub nodes and folders) are
relative to the directory name given as `name` (default: the node's `pathName`, else its `name`)
and name exactly the entry a listing shows (collisions resolved as above), everything else is
`/_id/<id>`. `_pathName` is that directory name; writing the index back ignores it.
The index of a group or folder is its name as a heading. `GET /v1/aspects` reports `size` and
`ino` of the index of each aspect's entry.

Built-in views need no definition and are listed before the module aspects:

- `_id`: every object by its id; the entry lists nothing. Ids are addresses, view paths
  are not: store ids, never paths.
- `_type`: types with object counts, then their objects. Below an object: its content
  (named by its file name, else `content`), its texts, and one folder per named end that holds
  objects. Object details show `_id`, `_room`, `_type`, `_createdBy`, `_createdAt`, `_changedBy`,
  `_changedAt` and all attributes.


## Filters

One filter language serves the `where` of an aspect, named filters, queries and the triggers of
hooks. It translates into SQL; what does not translate is refused when the catalog is loaded.

* `today()` is the calendar day in the tenant's time zone (`timeZone`, see `PUT /v1/tenant/time-zone`;
  else `I3CM_TIMEZONE`; else UTC), in every query, view and named filter alike:
  a filter with `due <= today()` changes at midnight local time. `now()` is a point in time and does
  not depend on a zone. Arithmetic goes on the right side (`due < today() - 14 days`);
  A day (`today()`, a date attribute, a day plus a quantity) compared with a point in time
  (`now()`, `_createdAt`, a date-time attribute) is read as midnight (or that time) in the same zone,
  never in the zone of the database session: `_createdAt >= today()` holds from local midnight on.
* comparisons of attributes with literals, `now()`, `today()` and date arithmetic (`today() + 7 days`,
  `due + 7 days < now()`, one quantity on a date, a date-time, `now()` or `today()`), `=`, `!=`, `<`,
  `<=`, `>`, `>=`; `x in ('a', 'b')` (one term); both sides must be of the same kind (numbers with
  numbers, dates and date-times with each other) and literals must be valid values of the attribute,
  otherwise the filter is refused (`path.bad_filter`); a date compared with a point in time counts
  as midnight UTC, a date-time literal needs RFC 3339 (`2026-11-28T10:00:00+01:00`);
* `name.startsWith('ab')`: a text attribute (`string`, `enum`, formatted text; not a list) starts
  with the text, ignoring case (`lower()` of PostgreSQL on both sides; unlike FHIRPath's
  `startsWith`, which compares case); `%`, `_` and `\` are plain characters; the argument is one
  text literal (`path.bad_filter` otherwise); an absent value does not start with anything. An
  attribute marked `@indexed` or `@unique` has an index for it (`lower(<attribute>)`), so
  `name.startsWith('ab')` on a large type reads only the matching rows;
* `exists()`, `empty()` on attributes and reference ends; `and`, `or`, `not()` (also `not(x)`); the
  logic is two-valued: a comparison with an absent value is false, so its `not()` is true;
* list attributes: `list = v` is true when the list contains `v`, `list != v` when it does not
  (also when the list is absent), `list in ('a', 'b')` when it contains one of the values;
  `list.count()` compares the number of values like a whole number (an absent list counts 0);
  `list.empty()` is true for an absent or empty list, `exists()` for one with a value; other
  comparisons of a list (`<`, `>`, a list with another attribute) are refused (`path.bad_filter`);
* paths over reference ends with at most 3 steps, to `%me` (`applicant.team.leader = %me`) or to an
  attribute of the object reached (`applicant.team.name = 'a'`, true when some object reached matches);
  `_room` is a step to a room the object lies in directly (a `base:Room`; with several placements,
  any of them), from there on over ordinary references. It counts as one of the 3 steps; there is
  no search up the room tree (`_room.parent…` names the parent). A room is never `%me`
  (`_room = %me` is `path.bad_room_step`). `_room` in the middle of a path is a room of the object
  reached;
* `<path>._createdBy = %me`: the object reached was created by the caller
  (`applicant._createdBy = %me`);
* texts and content: `_texts.<text type>.exists()` / `.empty()`, `_content.exists()`,
  `_content.mediaType in (…)`, `_content.size > n`, `_content.sha256 = '…'`; media types are stored
  in lower case without parameters (`Text/Plain; charset=UTF-8` is stored as `text/plain`), so
  compare with that form; `_content.sha256` is the hash of the current content (64 hex digits, see
  [Objects](#objects-bodies-and-answers); upper case is read as lower case). `_content.sha256 = '…'` and
  `_content.sha256 in ('…', '…')` look the objects up by the hash (an index over tenant and hash),
  so finding the duplicates of a content reads only the objects that carry it, however many
  objects the type has (`GET /v1/types/{type}/objects?where=_content.sha256%20%3D%20'…'`); an
  earlier version's hash does not find the object;
* `_frozen = true` / `_frozen = false` (also `!=`): the object is frozen or not;
* `_freezable = true` / `_freezable = false` (also `!=`): no type of the object or of a part of it,
  at any depth, is marked `@noFreeze` (a facet for work still to do, or a structural type), or one
  is; whether the object is frozen already, blocks and rights do not count, so a filter for work
  done reads `_freezable = true and _frozen = false`. Only in named filters of the catalog: a
  free query gets 400 `path.freezable_in_query`, also a named filter combined with further terms
  (`where=@ns:name and title = 'x'`). A query with the named filter alone (`where=@ns:name`)
  works in lists of a type; full-text search always checks its `where` as a free query, so there
  even `@ns:name` alone is `path.freezable_in_query`. A named filter with it has no events.
  **A named filter with `_freezable` tells every caller who may use it something about the parts
  of an object, also parts and types that caller cannot read** (whether some part carries a type
  marked `@noFreeze`); the module that declares such a filter publishes that on purpose;
* `_hidden = true` / `_hidden = false` (also `!=`): the object is hidden or not (itself or through a whole);
  only in queries of a caller who holds `hide` somewhere (others get 400
  `query.hidden_needs_right`), not in named filters of the catalog (`path.hidden_in_catalog`), and
  useful only together with `?hidden=true` (see [Hiding](#hiding));
* <a id="writable"></a>`_writable('<type>')` (kernel feature `writable-filter`): the caller may write
  the type at the object as an order would. Where the type is attached, that is `write` on it; where
  it is not, the right to attach it (`create`, `grant` for the types that decide rights). A frozen
  object is not writable. Room protection counts as in writing: the right counts only through
  placements outside protected rooms; a protected room itself is not writable, and neither is an
  object with a placement in a protected area and no own placement outside them (see
  [Protected rooms](#protected-rooms)). An object carrying a subtype carries the type. Attaching
  counts only where an attach would take the type (not abstract, no room or assignment, the hosts
  it requires there); types the module sync manages, failure types and save-conflict cases are
  writable for nobody but the kernel. The type is one
  the entry type carries (itself, a supertype) or one that can be attached to it, qualified or by
  its local name (`path.unknown_writable` otherwise). It works in every search (queries, lists,
  module code's `query`, named filters) and combines with `and`, `or` and `not()`. It depends on
  the caller, so a filter bound to hooks or events, and the `where` of a filter with `first`,
  cannot use it (`filter.not_bindable`, `filter.bad_first`);
* the object itself: `_id = %me` (the object is the caller's account or one of its groups),
  `_createdBy = %me` (created by the caller), `_createdAt` compared like a date-time
  (`_createdAt > today() - 30 days`);
* attributes of attachable types (`@requires` on the entry type) by their name; when the type is not
  attached the attribute is absent (`empty()` is true, comparisons are false); a name several
  attachable types declare is the one of the filter's module (for a query over HTTP: the module
  of its entry type), then of the base, else `path.ambiguous`
  ([modules](modules.md#names-shared-with-other-modules)); attributes of the hosts
  a type requires (`@requires` with one type, `@requiresAll`, `@imprintsOn` with one type) are
  names of the type itself, in filters as in name rules (display names); on an object that does
  not carry the host yet (see `requiresUnmet` in [types](types.md#when-requires-is-checked)) they
  are absent;
* named filters: `@name` (a filter of the module that writes the view or filter) or
  `@ns:name`, defined in the module's catalog (see [modules](modules.md)); a named filter on a type
  applies to its subtypes as well. Named filters and attachable types of modules not active in the
  tenant do not exist for its filters.
* the first `n` per group: a named filter may carry `first: { n, per, order }` (see
  [modules](modules.md)). Of all objects of its type that match its `where`, only the first `n` of
  each group count, ranked by `order`, ties by id. The window is formed over all those objects,
  whether the caller may read them or not; the caller gets only the readable members, so `n` bounds
  a group for every caller alike (two drones with different rights never hold more than `n` of a
  group together, as long as the order keys do not change). A caller left out of the window learns
  that earlier objects exist which it cannot read; do not group or order a filter with `first` by
  attributes its readers may not see. The window is ranked over every object matching `where`, so
  keep `where` selective. Objects locked by someone else count as well.
  Such a filter works wherever a named filter does: views, queries of module code, `where` of the
  search, locks by filter. It carries no events and no `enter`/`leave` hooks (`filter.not_bindable`
  with `reason` `first`), because an object enters it when another one leaves. Its `where` may not
  use `%me` or `_hidden` (the window is the same for every caller); `per` may name a reference end
  that reaches at most one object and `_room`, `order` only attributes and `_createdAt`;
  `filter.bad_first` names the problem with `n`, a key, `%me` or `_hidden` when the catalog is loaded.

`%me` is the account or any of its groups. Rights carry no conditions: they come from profiles
assigned at rooms (see [Rooms and placements](#rooms-and-placements)), and a filter never grants or
takes a right. A **query** over the API or from module code (`where` of `query`) may follow one
reference to `%me` but no longer paths (`query.path_not_allowed`), also not inside a named filter it
combines with other terms: paths in queries could reveal objects the caller cannot read. A `where`
that is one named filter alone (`@ns:name`, or `@name` of the type's module) is checked as the
catalog declares it and may follow references: the catalog is signed and reviewed. For the same reason values of
other type parts of the object (supertype, host and attached types, their texts) count in a query, and
in the attribute filter of `find`, only where the caller may read that part; elsewhere they are
absent. Module code can ask `query` for the references of each result with `"references": true`.

Lists check rights on the placements of each object and the ancestors of those rooms, and page by
key, so every page costs the same.

## Full-text search

`GET /v1/search?q=invoice` searches the current state of the objects the caller may read, best
first. The index holds, per object and type part, the display name (weight A), the attributes
marked `@searchable` (weight B, or the weight they name; an enumeration by its display label),
the texts of the type (C) and its derived texts (D). Text types marked `@noSearch` and attributes
without `@searchable` are not in it, nor are the names of referenced objects. Writes are indexed
in the transaction of their order: what is committed is found, what an open order wrote is not
(module code that writes and then searches finds the new state only after the commit).

| Parameter | Meaning |
|---|---|
| `q` | the words, in web search syntax: `rechnung mai`, `"exact phrase"`, `-excluded`, `a or b`; at most 32 words, counted as the index splits them (punctuation separates words: `a/b/c` is three, a phrase counts each word; `search.too_many_terms`), at most 1 KiB (`search.query_too_long`); empty is `search.missing_query` |
| `types` | comma separated; a supertype stands for its subtypes; default: all types of the active modules |
| `room` | only objects placed in this room or a room below it |
| `where` | a filter in the [filter language](#filters) over the attributes of the types in `types` (`types=wiki:Page&where=status = 'open'`, `types=wiki:Page,dms:Document&where=@wiki:open`); without `types` `search.where_needs_type`; at most 4 KiB (`search.where_too_long`). The filter is checked against each type named, as in a list of that type: a named filter fits its type and its subtypes, an attribute the types that have it. A type it does not fit (the check refuses it: an attribute, text or end it lacks, a named filter of another type, a literal that does not fit) is left out of the search, with the warning `search.where_skipped` naming it; when it fits none of them, the error of the first type is the answer. A hit counts when it was found in the type part of a type named that the filter fits (or of a subtype of it) and the object passes the filter there. The filter holds only for objects whose part of that type the caller may read (as in a list of the type): a hit through a subtype part the caller may read, while the part of the type named is not readable, does not pass the filter |
| `cfg` | search with one configuration of the tenant instead of all (`search.unknown_config` for another) |
| `prefix` | `true`: the last word also matches as the start of a word (search while typing) |
| `all` | `true`: the index rows of types without a [default view](#default-views) count too. Without it a row counts only where the object carries a type with a default view that is the row's type part or a subtype of it: a word only in a type without one is not found, even if the object has another type with a default view. With `types`, only the named types (and subtypes) that have a default view are searched; naming only types without one gives no hits, with the warning `search.no_default_view`, unless `all=true`. `total` counts the same way. Module code searches with `all=true` unless it says otherwise |
| `limit` | 1 to 100, default 20 (`value.out_of_range`) |
| `after` | the marker of the next page, from the header `I3cm-Next` of the previous answer |
| `views` | `declared`: the hits' default views without running [view providers](#default-views) (`provider.state` `skipped`) |

The answer:

```json
{"hits": [{"id": "…", "types": ["wiki:Page"], "rank": 0.42, "displayName": "Garden",
           "snippet": "The **zucchini** grows fast.", "truncated": false,
           "defaultViews": [{"type": "wiki:Page", "icon": "/v1/ui/modules/wiki/icons/page.svg", "…": "…"}]}],
 "total": 1, "ranked": "full", "complete": true}
```

* `defaultViews`: the entries of the hit as `POST /v1/objects/default-views` gives them (with
  `all=true` also those in the general view), for the whole page at once.
* `snippet` shows up to two passages of a text or searchable attribute of the type part that
  matched best, matches between `**`; only from type parts the caller may read.
* `total` counts the objects the caller may read that match. Ranking looks at the first 10,000
  matching index rows per configuration; beyond that the answer has `totalAtLeast` instead of
  `total` and `"ranked": "partial"`: narrow the query.
* `truncated`: the object's text was longer than one index row holds (about 1 MiB of words and
  positions); words of its end may not be found.
* `complete` is `false` while the first build of the tenant's index runs, with `progress` in
  percent; until then hits may be missing.
* `rebuilding: true` (else absent) while another rebuild of the tenant's index is open: after a
  module was activated, upgraded or synced, or the configurations changed. Objects it has not
  reached yet may be found as they were indexed before, or not at all.
* `warnings`: `search.where_skipped` (with `where`) naming the types of `types` the filter does
  not fit, which were left out; `config.fallback` when a configuration of the tenant cannot be used and another
  stands in (`german_compound` without its dictionary: `german`); `config.unknown` when PostgreSQL
  does not know a configuration of the list: it is left out (`simple` stands in when none is
  left); `search.no_default_view` (with `types`) when `types` names only types without a default
  view and `all` is not set: their rows do not count, so there are no hits.
* The marker in `I3cm-Next` belongs to its query: with other parameters it is
  `search.bad_cursor`. Paging has no snapshot: objects written between pages may move.

Rights are those of a list: a hit needs read on the type part it was found in (a part through its
whole, a block stops it), in one of the rooms the object lies in. Deleted objects are not found.

**Configurations.** Each tenant searches with a list of PostgreSQL text search configurations;
the server's default is `simple,german_compound` (`I3CM_SEARCH_CONFIGS`). `simple` finds exact
words (lower case), a language configuration finds stems: `german_compound` also splits compound
words (`Rechnung` finds `Eingangsrechnung`) and needs a dictionary on the database server (see
the operator documentation); without it `german` stands in with the warning `config.fallback`.
Exact words rank before stems. `PUT /v1/tenant/search-configs` sets a tenant's list (one to four
names PostgreSQL knows, `search.bad_configs`, `search.unknown_config`; `null`: the server's
default); the index of the tenant is rebuilt in the background, `complete` stays `true` and
`rebuilding` is `true` meanwhile.

Without the PostgreSQL extension `btree_gin` the route answers `503 search.unavailable`.

### Search slot of lists

The lists take the words of a search as a filter: `q` (and `prefix`) on

* `GET /v1/types/{type}/objects` (with `attr`, `where` and every paging of the list; this is the
  list a reference picker reads its candidates from, there is no other route for them),
* `GET /v1/rooms/{id}/objects`,
* `GET /v1/objects/{id}/ends/{end}`,
* `GET /v1/aspects/{aspect}/tab` (a tab of an object and of a group, the exports too),
* `GET /v1/aspects/{aspect}/children` (object nodes only; groups and files are not found; see
  below for its paging).

The answer is the list as without `q`, cut down to the objects the full-text search finds with
these words: the same order, the same pages and paging parameters; `total` and offsets count
what is left, the children's `I3cm-Next` stays a cursor. `q` is in web search syntax with the limits of `GET /v1/search` (32
words, 1 KiB: `search.too_many_terms`, `search.query_too_long`); `prefix=true` lets the last word
match as the start of a word (search while typing); `prefix` takes `true` or `false` only
(anything else is a `400` of the query string). An absent or blank `q` is the list as before;
`prefix` alone does nothing.

An object is found when one of its index rows matches, in a type part the caller may read (as
in the search: a word only in a part the caller cannot read does not find it), with every
configuration of the tenant. Rows of every type of an active module count, with or without a
default view, as in a search with `all=true`; the lists take no `all` parameter.
What the index holds decides what is found: the display name, the attributes marked
`@searchable` and the texts. A column of a list or tab is found by its words when it is such an
attribute of the row's object (or part of its display name); other columns are not searched, and
neither are the names of referenced objects. The index holds the current state: an end read at a
version (`at`, the datum end of a frozen object) is filtered by what its objects hold now.
Without `btree_gin` a list with `q` answers `503 search.unavailable`.

A list with `q` keeps the body it has without it, so it carries none of what a search adds to
its answer: no `complete` or `progress` while the first build of the index runs, no `rebuilding`,
no `truncated` for an object whose text was too long for its index row, no `warnings` about
configurations. Objects the index has not reached yet are missing from the list without notice;
`GET /v1/search` tells.

The children of a node (`GET /v1/aspects/{aspect}/children`) are read with `q` page by page of
the listing until the page is full, the listing ends or 5,000 nodes were read
(`MAX_CHILDREN_SCAN`). With `q` a request reads at most 5,000 nodes, so a page may be short or
empty and still carry `I3cm-Next`; page as without `q`. Nodes listed with `q` carry no
`pathName`.


## QR codes

`POST /v1/qr` answers a QR code as SVG (`image/svg+xml`). Any signed-in account (bearer token or
device cookie) may ask; nothing is read or written, and no right is needed. The body names exactly
one of `text` and `girocode`, and is at most 16 KiB (a larger body is refused with 413
`request.too_large` before it is read):

```json
{"text": "https://example.org/invoice/4711", "ecLevel": "Q"}
```

`text` is encoded as it is, line breaks included, at the error correction level `ecLevel` (`L`,
`M`, `Q` or `H`, also in lower case; default `M`). It is at most 2048 bytes (UTF-8); at `Q` at most
1663 and at `H` at most 1273 bytes of arbitrary text fit (texts of digits only or of upper case
letters and digits fit more). A text over the limit of its level is `qr.too_large` with `ecLevel`
and `maxBytes`.

```json
{"girocode": {"name": "Franz Mustermänn", "iban": "DE71 1102 2033 0123 4567 89", "bic": "BHBLDEHHXXX",
              "amount": "12.30", "purpose": "GDDS", "reference": "RF18 5390 0754 7034"}}
```

`girocode` is a SEPA credit transfer as the European Payments Council's guidelines EPC069-12
describe it (known as EPC QR code or GiroCode): version 002, character set UTF-8, identification
SCT, error correction level M; banking apps read it and fill in a transfer. The kernel writes the
payload and checks every field:

| Field | Meaning | Error |
|---|---|---|
| `name` | beneficiary, 1 to 70 characters | `qr.bad_name` |
| `iban` | IBAN of the beneficiary; spaces are dropped, letters made upper case; shape and check digits are checked (not the length per country) | `qr.bad_iban` |
| `bic` | optional: BIC of the bank, 8 or 11 characters. Version 002 needs it only for a beneficiary outside the EEA; the kernel does not check where the account is | `qr.bad_bic` |
| `amount` | optional: euros as a string or number with at most two decimals, 0.01 to 999999999.99; without it the app asks | `qr.bad_amount` |
| `purpose` | optional: purpose code, four upper case letters (ISO 20022: `GDDS`, `CHAR`, …) | `qr.bad_purpose` |
| `reference` | optional: an RF creditor reference (ISO 11649), check digits checked. Other structured references are not taken: send them as `remittance` | `qr.bad_reference` |
| `remittance` | optional: unstructured remittance information, at most 140 characters; not together with `reference` | `qr.bad_remittance` |
| `info` | optional: a note to the payer, at most 70 characters | `qr.bad_info` |

`name`, `remittance` and `info` are one line each: a line break, another control character or an
invisible format character (a bidi override such as U+202E, a zero-width character) is refused
with the field's error. Leading and trailing spaces are dropped from every field. The whole
payload is at most 331 bytes (`qr.too_large`): long names and remittance texts with characters
beyond ASCII can pass this limit although each field keeps its own. `ecLevel` other than `M` with
`girocode` is `qr.bad_ec_level`; a body that is not such JSON, carries other fields or has an empty
`text` is `qr.bad_request`. The SVG holds only the squares of the code with the quiet zone around
them, is at least 200 × 200 px (`width`, `height`), scales freely (`viewBox`) and comes with
`X-Content-Type-Options: nosniff` and `Content-Security-Policy: sandbox`. Module code asks the
same with `qr(request)` ([modules](modules.md)). See
[0027](../decisions/0027-qr-codes-from-a-library-with-our-own-epc-payload.md).

## Default views

How objects show in a mixed list (search hits, the header of a viewer, any list of ids): per
readable type with a [default view](types.md#default-views) one entry with icon, display name,
description and the views to open the object in.

`GET /v1/objects/{id}/default-views?all=&aspect=&views=` for one object; `404 object.not_found` when the
caller may read none of its types (or it is deleted or unknown).

```json
{"id": "…", "entries": [
  {"type": "mail:Mail", "implied": false, "general": false,
   "icon": "/v1/ui/modules/mail/icons/mail-open.svg", "iconWeight": 500,
   "displayName": "Invoice March", "description": "From **Billing department**, received …",
   "views": [{"aspect": "mail:threads", "label": "Threads", "node": "o:<id>", "href": "#a=mail:threads&n=o:<id>"}],
   "fields": [{"key": "sender", "label": "Sender", "value": "Billing department"}],
   "provider": {"op": "mail:describeMail", "state": "ok", "cached": false}}
]}
```

`POST /v1/objects/default-views` with `{"ids": [...], "all"?: true, "aspect"?: "ns:aspect", "views"?: "declared"}` for at
most 200 objects (`objects.too_many`): `{"objects": [{"id", "entries"}], "missing": [ids]}` in the
order asked, each id once. The route only reads: no `Idempotency-Key` (it is marked `x-read-only` in
`openapi.json`).

* One entry per **carried** type (not per supertype; types brought by `@brings` or `@imprintsOn`
  have `implied: true`), only for types whose own part the caller may read, highest `iconWeight`
  first, then by type name. A type the caller may not read has no entry, also with `all`: the
  answer does not tell that the object carries it. Where the caller may read only a supertype's
  part, the entry is the supertype's (its default view, `implied: false`), once per supertype.
* `missing` lists ids of objects the caller may read no type of, deleted and unknown ones alike. A
  readable object without a type with a default view has `entries: []`.
* `all=true` adds the other readable types in the **general view** (`general: true`): `icon: null`
  (the frame shows its own), the display name (else `<ns:Type> <first 8 hex digits of the id>`),
  empty description, no views, no attributes.
* `icon`: the address of the icon (no token needed). `description`: Markdown, values masked (see
  [types](types.md#default-views)); render it in the frame's mode "description" ([ui.md](ui.md)).
* `views`: only views that would show the object to the caller (module active, entry type carried,
  `entry.where` holds, readable, not deleted), with the view's display name as `label`; `href` is the
  frame's link, `aspect` and `node` the same for agents. The stable link `#a=_id&n=o:<id>` is not
  listed: any object has it.
* `aspect` gives a view as context: its texts (`<ns>-<aspect>--<ns>-<Type>-name`,
  `<ns>-<aspect>--<ns>-<Type>--view-description`) and its icon for a type apply; an unknown aspect or one of
  an inactive module is `404 aspect.unknown`.
* The language follows `Accept-Language` (as `displayName`); a message missing in it comes in
  English. `Content-Language` names the language picked.
* Types and views of modules that are not active in the tenant do not exist here, not even with
  `all`. Frozen objects show as others.
* The number of queries does not depend on the number of objects: one for the types, one per type
  part and one per view named, so it grows with the kinds of objects in the list. Nothing is
  written. Module code runs only for types whose default view names a view provider (below).
* `fields` and `provider` come from the **view provider** of the type's default view
  ([types](types.md#view-providers)): without one, `fields` is `[]` and `provider` is `null`. The
  kernel calls each provider once per type for all objects of the request that are not cached, in
  the caller's identity and read only; its values fill the name and the description, its fields
  come as `{"key", "label", "value"}` in plain text (render them as text, never as mark-up). `ok`
  with `fields: []` is possible: the provider left the object out or gave no fields.
* `provider` is `{"op": "ns:op", "state", "cached", "error"?, "moduleError"?}`. `state` is `ok`,
  `failed`, `timeout` or `skipped`; `cached` is `true` when the outcome was reused (an answer for
  60 s, a failure or timeout for 30 s); `error`, a kernel error id, comes only with `failed` and
  `timeout`. `timeout` comes with `module.timeout` (the provider ran out of time),
  `defaultView.provider_budget` (the request's 2 s were used up before it ran) or
  `defaultView.provider_busy` (no free slot in time); every other error is `failed`:
  `module.read_only` (it tried to write), `module.trap`, `defaultView.provider_bad_answer` (its
  answer named an object it was not given or broke a limit),
  `defaultView.provider_input_too_large`, `module.no_runtime`, `module.inactive`, or
  `defaultView.provider_failed` when the module returned an error itself; its id then comes in
  `moduleError` (letters, digits and `_.:-`, at most 64 characters, else `invalid`). With any of
  them the entry is the declared one: name and description from the attributes alone, no fields.
  The request itself answers 200. `error` and `moduleError` are for logs and tooltips, not texts
  for the user.
* `views=declared` (query parameter, or `"views": "declared"` in the body; also on
  `GET /v1/search`) gives the declared views without running any provider: `provider.state`
  `skipped`, `fields: []`. A client can show the list at once and ask again for the full views;
  any other value of `views` is `400 value.out_of_range`.
* A provider reads what the caller may read and nothing more: a linked object the caller may not
  read does not exist for it; a hidden one exists only for a caller who may hide it, and in its
  lists (reference ends, queries) only when the request asked with `?hidden=true`. Answers are
  reused per caller and the caller's rights as loaded for the request (carriers, profiles, rooms,
  inactive modules, hiding settings), whether the person made the request itself (as for
  `person-settings`, [modules](modules.md)), language, aspect and `hidden`, for at most 60 s, and
  only while nothing was committed in the tenant since (any write, an assignment, hiding or showing
  an object, a module activated or deactivated). What is not committed in the tenant (the clock,
  other tenants, the outside world) is seen once the answer has aged out.
* The icons answer with a strong `ETag` (`If-None-Match` gives 304) and a
  `Content-Security-Policy` of `default-src 'none'; sandbox`, as does every SVG file of the
  modules' UI.

The command line: `i3cm default-views <id>… [--all] [--aspect ASPECT]` prints the answer,
`i3cm search <words>… [--all] [--limit N]` the hits with their entries.

## Assignments

An assignment of a profile is an object of type `base:Assignment` (`profile`, `profileRooms`,
`mask`, `origin`, `movedFrom`) linked to its holder (`base:Assignment.holder`, an account or a group); it lies in the room where
the profile's rights act. Created with no other type (`assignment.alone`) and with its holder link, it
never changes afterwards (`assignment.fixed` for `update`, `attach`, `detach` and the holder
link); it ends by `delete`, or with its room, its group or its account. Creating and deleting it
needs `grant` on `base:Assignment` at its room, rights of the profile the actor holds there
(`grant.beyond_own`; module code acting as a module's carrier is spared this when it moves an
assignment of the module's own profile for the same holder, ending one in the same order, within
the module's rooms (the old room may be one an earlier version of the module declared), with no
wider mask and, for the carrier's own assignments and those of groups it belongs to, only to the
old room or one below it (`reason` `widening`), see
[moving assignments](modules.md#moving-assignments)), and for reserved profiles more
(`grant.reserved`, see
[profiles and rights](../tenant-admin/profiles-and-rights.md#assignments-are-objects)). Creating,
changing and deleting groups and memberships needs `grant` too; adding or taking out a member
also needs the two limits above for every assignment of the group and of the groups above it.
`group` and `member` of a membership never change after it is created (`membership.fixed` for
linking or unlinking them later). The module records `base:Module`, `base:Profile` and
`base:Registered` ([types](types.md#module-records)) are written by the module sync only: creating,
updating, attaching, detaching, deleting, linking or unlinking them in an order is
`409 base.managed` (`not found` for a caller who cannot read the object), and so is deleting,
placing, removing or moving (also through `base:Room.parent`) a room or a carrier account that
carries `base:Registered`; the room or account itself can still be changed otherwise. The drone
account the kernel made for a module's drone form carries it too, but the tenant places, removes
and moves it like any other account, and may delete it while no approved or running deployment
holds it (the deployment gets a new account, registered again).
`base:admin` reads `base:Module` and `base:Profile` in the park room of `base`. Placing or moving an
object across the boundary of a park room is `room.park_boundary`; writing in someone else's park
room is `park.write_reserved` (`object.not_found` for an existing object there the caller cannot
read).

`mask` is `read` or empty (`assignment.bad_mask`): with `read` only the `read` of the profile's plus
rights acts. `origin` says where an assignment comes from: empty (made by a person),
`agentCopy` (the copy of an invited agent), `module:<m>` (made in an order of module code; the
kernel sets it) or `rule:<m>:<r>`; only the kernel sets it (`base.managed`). `movedFrom` is set
only by the kernel too (`base.managed`): on an assignment a module's carrier made to replace one it
ended in the same order, the room of the ended one ([moving
assignments](modules.md#moving-assignments)); empty otherwise. `base:Delegation` is
written by the kernel only, like the module records; see [agents a person
invites](#agents-a-person-invites).

## Rooms and placements

An object lies in one or more rooms; each is a **placement**. `create` puts it into exactly one
room. Rooms lie in their parent and form a tree under the root room.

### Placing, removing, moving

* `{"op": "place", "id": "<id>", "room": "<room id>"}` puts the object into one more room. It needs
  `place` in the target room on `*` or on one original type of the object that the caller may
  read, by the rule of
  [Deleting, freezing and moving a whole](#deleting-freezing-and-moving-a-whole): types attached
  later, facets and failure types never count, and they go along without a right of their own,
  as do the parts. A right on a supertype does not place an object of a subtype. The caller must
  be able to read the object, otherwise the answer is `object.not_found`. In the order that
  creates an object, `create` on a type in the target room serves as `place` on it as well (for
  an object created in an explicit transaction, see that rule). A refusal (`rights.denied`)
  names in `params.type` only a type the caller reads, else `*`.
* `{"op": "remove", "id": "<id>", "room": "<room id>"}` ends a placement. It needs `remove` in
  that room by the same rule; the order that creates an object takes it out of a room without
  `remove`. The last placement is never removed (`object.last_room`), and neither is one the
  object has through its whole or through a placement rule of a module (`placement.owned`, with
  `rule` for a rule's). A room the object does not lie in answers `object.not_in_room`. An
  unknown or deleted target room answers `room.unknown`.
* `{"op": "move", "id": "<id>", "room": "<room id>", "from": "<room id>"}` is `place`, then
  `remove` from `from`, each with its right as above. `from` may be left out when the object has
  exactly one placement of its own; otherwise the answer is `move.from_required`. A `from` the
  object does not lie in answers `object.not_in_room`; `from` equal to `room` changes nothing.
  `POST /v1/objects/{id}/move` takes `{"room", "from"?}`.
* A block on `place` or `remove` that names any type of the object (implied types, supertypes,
  types attached later and facets included) stops the operation.
* Placing and removing change no data of the object: its `_version` stays.
* Rooms, groups and group memberships lie in exactly one room. They take neither `place` nor
  `remove` (`object.fixed_room`); a room is moved with `move`, and `move` on a group or a membership
  is refused the same way (a membership lies in the room of its group). `base:Room` (or a subtype)
  is neither attached to an existing object nor detached from one (`object.fixed_room`): an object
  is a room from its creation to its deletion.

### Placement rules and assurances

Modules may declare placement rules and assurances
([modules](modules.md#placement-rules)). At the end of an order the kernel evaluates the rules for
what the order wrote and checks the assurances; both are part of the order:

* The answer counts in `movements` the placements the kernel wrote or ended for the order: by
  placement rules, and parts following their wholes (left out when none). `GET /v1/metrics`
  counts them since the start as `placementMovements`.
* A rule that cannot do its work fails the order (409): `placement.denied` (the module's carrier
  lacks a right: `rule`, `art`, `room`; the carrier needs `place` and `remove` by the rule of
  [Deleting, freezing and moving a whole](#deleting-freezing-and-moving-a-whole), so a type
  another module attached later does not stop a rule), `placement.no_target` (the rule holds but
  names no room: `rule`, `id`), `placement.last_room` (the rule's placement would be the
  object's last one, without a fallback: `rule`, `id`). A `room` or `id` the caller may not
  read is left out.
* `assurance.violated` (409; `assurance`, `room`, `id`, `reason` `requires` or `excludes`): the
  order breaks an assurance of a module, also when it only changes an assignment, a membership or
  a room's parent. A `room` or `id` the caller may not read is left out.
* `placement.end_reserved` (409; `rule` or `assurance`, `end`): the order links or unlinks a room
  end of a rule or assurance, or deletes the room one points at. Only the declaring module sets
  these ends, through its own operations; nobody else does, an administrator included, also not
  with a token of the module's carrier account (the kernel issues none for a carrier:
  `token.carrier_refused`, 403).
* `module.upgrade_pending` (409; `module`): the module does not take part in this tenant yet: its
  changed rules are being applied, its stock breaks an assurance, its last sync failed, or its
  lifecycle hooks have not run (or still have sections left). Its operations, and writes of
  objects of its types and of the types its rules look at, are refused until then; reads go on.

### Moving a room

A room lies in its parent. `move` on a room, or linking `base:Room.parent`, hangs the room under
the new parent, with its whole subtree. `from` is ignored for a room. Both ends of
`base:Room.parent` are rooms; a link from or to anything else is `reference.wrong_type`.

* It needs `remove` on `base:Room` in the old parent and `place` on `base:Room` in the new one. For
  a room created in the same order, `create` on rooms in the new parent suffices and no `remove`
  is needed in the room it leaves; a block on `place` in the new parent or on `remove` in the old
  one, on any type of the room, still refuses it. It also needs read on the new parent.
* A refusal is `rights.denied` with `art` `remove` or `place` (`create` for a new room) and, for
  `place`, the new parent as `room`; `art` `read` when the caller cannot read the new parent.
* The root room never gets a parent (`room.root_fixed`), and a room is not hung below itself
  (`room.cycle`). Both are reported only after the rights held.
* Ending the parent link alone does not move the room: it stays where it is, and the link is there
  again when the order ends, unless the same order links a new parent. Unlinking still needs
  `remove` on rooms in the parent.
* Write on a room renames it but does not move it. `place` and `remove` on rooms are meant for the
  module's carrier: users ask the module to move rooms through its operations, which check who
  may. A carrier's profile must name `place` and `remove` itself; write on rooms does not bring
  them. The tenant administrator (`base:admin`) holds them everywhere.
* Changes of the room tree run one at a time per tenant, and the lock is held until the order
  commits. Put room operations at the end of an order: other orders that change rooms of the
  tenant wait meanwhile, and one that locked the same objects before may end as `order.retry`
  (safe to repeat).

### Protected rooms

`{"op": "protect", "room": "<room id>"}` protects a room against writing, `{"op": "unprotect",
"room": "<room id>"}` lifts the protection (also `POST /v1/rooms/{id}/protect` and `/unprotect`).
Both need `protect` on `base:Room` at the room itself (a right at a room above covers it; `*`
includes it, the guardian role holds it, and a module's carrier holds it on the module's own
rooms); without it `rights.denied` (`art` `protect`), and a room the caller neither reads nor may
protect is `object.not_found`. An object that is no room is `room.unknown`, the root
`room.root_fixed`. Protecting a protected room, or lifting the protection of one that is not, changes
nothing. Each change writes an audit line (`protect` or `unprotect`, the room as target) and no
version of the room; the order takes a transaction number as for [hiding](#hiding). The rest of
the order, its hooks included, acts with the new state at once; module code that protects or
lifts in an `order()` call acts with the new state in its later calls of the same run, on every
handle of the run (the caller's, and carriers impersonated before or after), and in the checks
at the end of the run, and reads it with `room-protection` (WIT 0.13.0, feature `host-room-protection`), which answers as
`GET /v1/rooms/{id}`. A part of a frozen whole counts as protected at the end of an order only
through a room that was protected both when the `freeze` (or the create of an `@autoFreeze` object)
marked it and at the end: lifting a protection, freezing a whole with its parts and protecting
again works in one order or run. `GET /v1/rooms/{id}` answers a caller who reads the room or holds `protect`
at it (a module's carrier on the module's own rooms, whose room objects it does not read); a room
the caller neither reads nor may protect is `room.unknown`.

* **A protected room on the path of a placement** (the room itself or a room above it) makes that
  placement count for `read`, `history` and `derive` only (and for `protect`, so the protection can
  be lifted). Every other art, `write`, `create`, `place`, `remove`, `delete`, `grant`, `freeze`
  and `hide`, is refused there with **403 `room.protected`**: `params.room` the protecting room
  (the nearest protected room on the path, the room itself first; the same room `protectedBy`
  names), `params.art` the art, further params of the refusal (`type`, `op_index`) as they come.
  Where the operation puts an object into that room or takes it out of it (`create` with `room`,
  `place`, `remove`, `move`, the parent of a room, a clone's room) and the caller does not read
  the room, the answer is `room.protected` all the same, not `room.unknown`; there it names the
  protecting room only when the caller reads that one. A `link` with `replace` whose old
  link the protection keeps answers as an `unlink` of that link would. A caller who would lack
  the right anyway gets the usual refusal. Seeing hidden objects stays.
* The protected room itself is neither renamed, written, moved nor deleted; a room below it is not
  created, moved or deleted. A room above it may be moved, and the protection goes with the room.
* Only an object's own placements lift a protection. An object is **write-protected** when none
  of its own placements (created, placed or moved there, also a rule's fallback room; `origin`
  `own` in `placements`) lies outside every protected area and at least one of its placements
  lies in one; every art but those free under protection is then refused with `room.protected`,
  whatever rights the caller holds elsewhere: writing, attaching a type (`create`), deleting,
  freezing, hiding and showing again (`hide`), `grant`, `remove`, a write lock (also one through
  an attachable type), reporting a failed attempt without a lock (`POST /v1/objects/{id}/fail`,
  art `write`), and placing or moving it into any other room (`place`, also an unprotected one:
  an own placement there would lift the protection). Module code's `may()` answers `false` for
  these arts. What stays: reading, earlier versions (`history`), derived texts (`derive`),
  reporting a failed attempt under a lock the caller holds, releasing or refreshing a lock. A
  placement a module's placement rule made (`rule`) or one the object has through its whole
  (`whole`, see [Parts](#parts)) lies outside a protection without lifting it: it is no way
  around the protection. An object with an own placement outside every protected
  area is not write-protected; it is written through the rights of its placements outside the
  protected areas (the rights inside one do not count), the check runs per placement as before.
  Placement rules still pass over what would take an object into or out of a protected area (see
  below); a rule's placement outside leaves the protection as it is.
* `GET /v1/objects/{id}` answers `protectedBy` (feature `object-protected-by`): the protected room
  that keeps the object from being written by the rule above, absent when it is not
  write-protected. It is the same for every caller (whether the caller may write is `_may`) and
  names the room also to a caller who does not read it (the id only). It comes from the same rule
  the write check applies, so a refusal names it as `params.room`. A protected room names itself,
  a room below it the protected room above. It names the nearest protected room (a protected room
  inside a protected room names the inner one) on the path of one placement: of the object's own
  placements (all of them lie in protected areas then) the one in the room with the lowest id;
  with no own placement at all, of its rule and whole placements lying in a protected area the
  one in the room with the lowest id.
* An object that is not write-protected can still answer `room.protected` to a caller whose
  rights lie only inside a protected area; `protectedBy` is then absent, and `_may` tells.
* It binds every caller, the guardian role, agents, drones, modules' carriers and module code
  (an operation of a hook that writes inside a protection fails with `room.protected`), but not
  the kernel itself (tenant setup, module sync, the kernel's scheduled work).
* Assignments, memberships and seats in the protected area stay and keep acting; creating,
  ending, seating and unseating there are refused (`art` `grant`) until the protection is lifted,
  also a holder taking itself off a seat. The life of an account is not held up by a protection:
  when an account (or group) is deleted, its assignments, memberships and seats end with it, also
  in a protected area. Deactivating an account ends none of them, here or anywhere.
* Attaching or detaching a type on the protected room itself is refused like writing it; ending
  its parent link (`unlink` of `base:Room.parent`) is refused like moving it. Deleting, freezing,
  hiding or showing again a whole elsewhere does not take its parts along out of a protected
  area: a part that lies there by a placement of its own or of a placement rule (not only through
  its whole), and nowhere unprotected by one of its own, refuses it (`art` `delete`, `freeze` or
  `hide`, `params.room` the part's `protectedBy`, left out when the caller does not read that
  room; a part linked later in the same order counts when the whole is frozen, a part frozen
  already does not stop a freeze).
* Placement rules neither put an object into a protected area nor take one out of it, nor move a
  protected room or a room below it (rule `parent`): the rule passes the object over (logged at
  info with rule, room and object) and the order or rules run goes on; so does a module version
  that drops a rule, for the placements of that rule. The objects passed over are noted (table
  `rules_deferred`). The order that lifts the protection applies the rules to the objects passed
  over at that room again, after its own rules, each object on its own: a rule or assurance that
  fails for one of them (its target was deleted meanwhile, say) leaves that object as it was,
  keeps its note and is logged at warn with room, object, rule and error id; lifting the
  protection succeeds anyway. A room the same order protects again is skipped: its notes wait for
  the next lift. The rules act on such an object again when it is next written or
  its module's rules change. The notes are not in backups: after a restore, deferred rules apply
  again only when the object is written or the module's rules change.
* Rights are read when an order starts: an order that loaded them before another order protected
  a room may still commit its writes there, the same as an order whose right was withdrawn while
  it ran.
* Freezing is refused; frozen objects stay frozen; lifting the protection changes no object.
* Objects still being worked on (found by a filter of [open work](#open-work)) do not become
  write-protected: a `protect` that would make one of them write-protected is refused with **409
  `room.open_processing`**, and so is a `remove` (or the `remove` of a `move`) that takes away the
  last own placement outside every protected area of such an object. `params.count` is the
  number of open objects, `params.ids` names those of the first ten (by id) that the caller may
  read (comma-separated, absent when it reads none), `params.filters` the filters of open work
  that find them (comma-separated, `ns:name`). Objects that are write-protected already (an open
  object inside a protected room protected anew, inside or around it) do not refuse it. A room
  with open work cannot be moved under a protected room by this route anyway: placing it there
  needs `place` inside the protection (403 `room.protected`).
  Unlike the rights, this check sees orders that commit while the protecting order runs, checked
  again at the commit (then without `params.ids`): a `protect` is refused at its commit when
  another order committed open work in the room meanwhile, and an order is refused at its commit
  when an object it wrote (for a room it moved, also the objects below it) is open and a room
  another order protected meanwhile makes it write-protected. The end of an
  [explicit transaction](transactions.md) checks the objects the transaction wrote against the
  rooms protected since it began: its requests wrote pending work no `protect` could see. (A
  protection counts as begun before the transaction when its order started before it.) This covers work that
  the racing order makes open by writing the object itself (or moving its room); an object that
  becomes open only through other objects (a filter with reference paths or `first`) is found by
  the next `protect` or freeze, not at this commit. The kernel's own orders are not bound.
* Protecting and lifting are not possible inside a transaction (`tx.unsupported`).
* Locks for writing (`POST /v1/locks`) and online office calls that need the right to write answer
  `room.protected` where the protection takes the right away. Only a save of the
  [online office](#online-office-wopi) into a protected room gets 404 `rights.denied` instead, as after a
  withdrawn right to write, and is kept as a save conflict with the reason `denied`.
* `GET /v1/rooms/{id}` answers `protected`, `protectedBy` (the nearest protected room on the
  room's path, the room itself first; `null` when none), `protectedAt` (since when) and
  `_may.protect` (whether the caller may protect the room or lift its protection; never at the
  root). Nothing is written per object: the protected rooms of a tenant are read with the rights,
  and each check looks for a protected room on the path.

### Open work

A module marks a named filter `openWork: true` (feature `open-work`, see
[modules](modules.md), named filters): the objects it finds are work in progress, such as documents
still being unpacked or recognised. Such an object does not become write-protected
([Protected rooms](#protected-rooms), `room.open_processing`) and is not frozen, neither on its
own nor as a part ([Freezing](#freezing), `object.open_work`).

* An object is open when it matches the `where` of a filter of open work (and its `first` window,
  if it has one) of a module active in the tenant. The kernel evaluates the filter for itself,
  without the rights of the caller, at the time of the check: a filter with `now()` or `today()`
  counts as it stands then. Such a filter cannot use `%me` (typecat and the catalog load refuse it
  with `filter.open_work_me`).
* An object that carries an unresolved failure type (its work failed for good, see
  [Failures of processing work](#failures-of-processing-work)) is not open: finally failed work
  blocks nothing. A resolved failure (`resolution` set, also one kept on the object) no longer
  shields it, as it no longer stops a freeze: where the filter still finds the object, it is open.
* Each check is one statement over the objects concerned (all objects in the room and below it
  for `protect`), however many there are.
* The kernel's own orders are not bound, as for protection. An open object that lies in a
  protected area already (it was there before the module's filter was marked, say) stays as it
  is; nothing lists such objects yet.

### Parts

Parts (`@partOf`) lie where their whole lies: in every room of the whole, at every level of parts.
They keep their own placements in addition.

* Attaching an existing object as a part needs read on it (otherwise `object.not_found`) and
  `place` in each room of the whole where the object does not lie yet. A part created in the same
  order needs only `create`; a block on `place` in such a room on any type of the part, implied
  ones and supertypes included, still refuses it (`rights.denied`).
* `place`, `remove` and their blocks are checked on the object that is placed, taken out or
  attached, not on its parts: when a whole is placed in a further room or leaves one, its parts
  follow without a check of their own, also where a block on `place` or `remove` covers a type
  of the part there. So a part attached to its whole first (a new part linked to a new whole,
  say) follows the whole into a room it is placed in afterwards; the block stops only attaching
  the part to a whole that lies there already.
* A placement that comes from the whole is not removed on its own (`placement.owned`). It ends when
  the whole leaves the room or the part is detached.
* A part that would then lie in no room refuses the order (`object.last_room`), also when it is
  detached or its link to the whole is ended: place it in a room of its own first.
* A part takes every right the caller has on its whole for the arts checked at an object: `read`,
  `write`, `delete`, `freeze`, `hide`, `derive`, `history`. It does so through the placements it has from
  the whole: a right on the whole's type in such a room acts on the part as well, over up to four
  levels of parts (a part of a part of …); deeper parts need rights of their own. `create`,
  `place`, `remove` and `grant` do not pass to parts. A block on the part's type still stops the
  action, and a placement of the part's own counts only with rights on the part's type there.
  Lists, batches, ends and views decide exactly as a single read does.
* Parts of the same type as their whole (a task in a task, over a reference from a type to
  itself) nest at most four levels below the topmost whole of that type (the depth to which
  rights are inherited): a link that would put a part (or the parts below it) deeper is refused
  with 409 `partOf.too_deep` (`params.reference`, `max`). Parts of other types below them do not
  count. The check counts links, whoever may read them. Existing chains that are already deeper
  stay; only new links are checked.
* An object is a part of at most one whole. A `@partOf` reference names one whole: a list of
  references with `@partOf` is refused when the catalog or a module is loaded (400
  `reference.part_of_list`, `params.reference`; `typecat` refuses it with the same id). An object
  may still carry several part references (over several types or facets, inherited ones too),
  but at the end of an order an object that the order linked to a whole has at most one live
  whole over all part references, whichever modules declare them. Otherwise the order is refused
  with 409 `object.second_whole`: `params.id` the object, `references` the part references over
  which it hangs in the wholes the caller may read (one comma-separated string), `count` the
  number of its live wholes the caller may read; the wholes are not named. So `count` may be 0
  or 1 and `references` empty: the object then has wholes the caller cannot read, and only
  someone who reads them can end those links. An object the order created or cloned is named by
  the id it would have had, which does not exist after the refusal (for a clone, the id of the
  clone). `params.id` is left out when the object is one the order took from a model object
  without naming it (a whole of `sameWholeAs`, a room of `sameRoomsAs`) or one the caller may not
  read (a hook's link, say). A dry run answers the same. The same whole over two part references
  is one whole. An explicit transaction is checked at its end (and its dry run),
  with the links of all its requests. Only the end state counts: to move a part to another
  whole, end its link to the old whole and link the new one in the same order, in either
  sequence, or link with `"replace": true` over the same reference. A link to a deleted whole
  does not count.
* Objects that are parts of several wholes stay so: data from before the server kept an object to
  one whole, or from a module update that made an existing reference a part reference. Writes to
  them pass, and so does an order that only ends links to their wholes. Any order that links such
  an object to a whole (a further one, one it already has, or with `"replace": true`) is refused
  with 409 `object.second_whole` while the object ends the order with more than one whole: end
  its links to all but one whole first, or in the same order. A clone that would give a clone of
  such a part two wholes is refused alike (see [Cloning](#cloning)), and so is a `create` with
  `sameWholeAs` such an object. The server counts them when `serve` (or `dev`) starts, one instance
  at a time, and logs one warning per tenant (`objects that are parts of more than one whole`, with `objects` and up to five ids in
  `examples`); see the [operator guide](../operator/README.md#upgrades).

### Rights

Rights come only from profiles assigned to accounts and groups, and act downwards from a room: a
right at room R covers every object with a placement in R or in a room below R.

* One placement in reach of a plus right is enough.
* A block at any placement of the object stops the action, whatever else allows it.
* A granted `write` covers `read`. A block stops exactly the kinds it names.
* A carrier of an assignment may read the room the assignment lies in.

The details are in [Profiles, rooms and rights](../tenant-admin/profiles-and-rights.md).

## Folders

A folder (`base:Folder`) files objects that lie elsewhere; a room decides who may do what, a
folder only orders. Rooms and folders share `base:Structure`, which holds their `name`. The types
are described in [type notation](types.md#structures-and-folders).

* **Rights.** The folder part of an object (`base:Folder`, with its name) is covered by a right on
  `base:Folder` and by a right on the folder type the object carries (a module type deriving from
  `base:Folder`), and one level down by a right on the folder type of the parent folder (the
  compartments and sub-folders of a binder, not those of another module's folder); a block on
  either stops it. The folder routes need read on that part (for a
  coincident structure: on its room); a right on another type of the object is not enough.
* Folders form trees over `base:Folder.parent` (`@partOf`): a sub-folder lies where its top folder
  lies and goes with it when it is deleted or moved. There is no depth limit for folders in
  folders. A folder is no part of itself, over any part reference (`folder.cycle`, also for `of`),
  and has one whole only: its parent folder, or as a top folder the object it belongs to over `of`
  or a narrower reference of its folder type (`folder.two_wholes`). Hanging a folder below
  another changes that one: it needs write on the parent folder, and a frozen parent takes no
  sub-folder (`object.frozen`). A sub-folder created in an order and linked to its parent there
  lies only where the parent lies (a placement of its own in a room the parent lies in is
  dropped), so it moves with the parent; one in another room keeps that placement.
* What a folder files is `base:Folder.items` (`@weak`, reverse end `_folders` on every object):
  filing needs write on the folder and read on the object. An object is filed once: filing it
  again changes nothing, taking it out ends its filing. Filing protects nothing: deleting an
  object ends its filing in every folder, also in folders the deleting caller cannot read; the
  dry run of such a delete and the refusal `object.referenced` name in `params.folders` how many
  folders the caller reads file what it deletes.
* A **coincident structure** carries `base:Room` and `base:Folder` and is created as one
  (attaching a folder type to an existing room is `folder.attach_room`). Its content is what lies
  in its room, never `items` (`folder.coincident_items`); its parent folder is the kernel's and
  follows the room's parent when the room moves (linking it is `folder.coincident_parent`, and so
  is hanging an orthogonal folder below a coincident one). The folder routes that change something
  refuse a coincident structure with `folder.coincident`: it changes through its room.
* A module declares **folder types** in `module.ts` (`folderTypes`): compartments the kernel
  creates with every new folder of the type, and the types the folder and every folder below it
  accept (`folder.type_not_accepted`). A compartment is neither renamed, moved, placed, taken out
  of a room nor deleted on its own (`folder.compartment_fixed`); it lies where its folder lies and
  goes with it. Attaching a folder type to a folder creates the compartments it lacks; detaching it
  makes the compartments free sub-folders (their content stays). A clone of a folder takes its
  compartments along; `base:Folder` is not detached from a compartment (`folder.compartment_fixed`)
  or a coincident structure (`folder.coincident_fixed`).

| Request | Answer |
| --- | --- |
| `GET /v1/folders?q=&of=&cursor=&limit=` | `{folders, next, typeTitles}`: the readable folders without a parent folder, by name; `q` keeps names that contain it (ignoring case), `of` the folders of one object; `next` is the `cursor` of the next page (`null` on the last); a cursor that belongs to no list is `folder.bad_cursor`. Each entry: `id`, `name`, `title`, `displayName`, `types`, `type` (the first type attached of its own that the caller reads), `coincident`, `compartment`, `folder` (`true`), `of`, `hasChildren`, `_may` `{rename, delete, mkdir}` |
| `GET /v1/folders/{id}` | `id`, `name`, `title` (a compartment's title in the caller's language), `displayName`, `types`, `type` (the first type of its own the caller reads), `coincident`, `room` (the structure itself when coincident), `kind` (the room kind of a coincident structure, else `null`), `compartment`, `compartments` `[{id, key, title, name}]`, `parent`, `path` `[{id, title}]` from the top (readable steps only), `of`, `accepts`, `typeTitles`, `frozen`, `hasChildren`, `operations` (the folder operations of its room kind by key, each `{title}`; `{}` without), `_may` `{file, unfile, upload, mkdir, rename, delete}` |
| `GET /v1/folders/{id}/children?cursor=&limit=` | `{children, next, typeTitles}`: readable sub-folders by name, entries as in the list of top folders |
| `GET /v1/folders/{id}/items?cursor=&q=&limit=` | `{items, hidden, next, typeTitles}`: readable entries by id, each `{id, title, types, type, folder, _may: {unfile, delete}}`; `types` are the readable type parts, supertypes included (a binder shows `base:Folder` too); `type` the first of them attached of its own (for an entry deleted since, the first type it had); `folder` is `true` for every folder, of any folder type; entries of objects deleted since (a frozen folder keeps them) carry `deleted: true`; `hidden` counts every entry the caller cannot read, whatever `q` says |
| `POST /v1/folders/{id}/items` `{"object": "<id>"}` | files the object (an order answer) |
| `DELETE /v1/folders/{id}/items/{object}` | takes it out; an object not filed there or unreadable is `folder.item_unknown` (404) |
| `POST /v1/folders/{id}/children` `{"name": "…", "type"?: "…"}` | a new sub-folder where the folder lies (write on the folder), `created.folder`; `type` is `base:Folder` or a folder type the caller may create (another type is `folder.not_a_folder_type`), by default the type its folder type names in `children`, else the folder's own most specific folder type (a binder's sub-folder is a binder, with its compartments), else `base:Folder`; it needs `create` on that type in the room it lands in (where the folder lies of its own first, then where it lies through its whole); the new folder lies only through its parent; the create hooks of its types run as for any `create` |
| `PATCH /v1/folders/{id}` `{"name": "…"}` | renames the folder |
| `DELETE /v1/folders/{id}` | deletes the folder with its sub-folders; what it files stays |

`of` is `{id, title}` (the title only when the caller reads the object, else `{id}` alone; `null`
for a folder of no object). `typeTitles` maps every type name in `accepts` and in the entries'
`types` to its title in the caller's language. Every changing route takes `?dry_run=true`. A
folder the caller cannot read is `object.not_found`.
Folder operations of a coincident structure (`folderOperations` of its room kind) are listed under
`operations`; routes that run them are not part of this release. Hanging an existing folder below a
parent folder drops its own placements in the rooms where it then lies through the parent (those
in other rooms stay).

## Seats

A room of a [room kind](types.md#room-kinds-and-seats) has the seats of its kind. `GET
/v1/rooms/{id}/path` names the `kind` of each room (`null` without one).

| Request | Answer |
| --- | --- |
| `GET /v1/rooms/{id}/seats` | `{room, kind, kindTitle, module, retired, serves, seats}` for a room the caller reads (else `object.not_found`); `serves` `[{id, title}]` the objects the room serves that the caller reads; `seats` every seat of the kind, empty ones included, each `{name, title, description, profiles: [{name, title, rights, assign}], single, fill, operation: {name, title} \| null, retired, holders, hiddenHolders, _may: {seat, unseat, operation}}`; `holders` the holders the caller reads, `{id, type: "account" \| "group", displayName (a person) \| title (a group or agent), me?: true, _may: {unseat}}`, `hiddenHolders` how many others. `_may.seat` needs `grant` on memberships at the room and a seat filled by grant (or the caller a carrier of the kind's module running its code); `_may.unseat` of a seat needs that `grant` whatever fills the seat; a holder's `_may.unseat` is also true for the holder itself. A room without a kind answers `kind: null, seats: []`; a room whose kind belongs to a module not active in the tenant answers `kind`, `module`, `kindTitle: null`, `seats: []` and `unknownKind: true` (its seat groups stay; the seats show again when the module is active) |
| `POST /v1/rooms/{id}/seats/{seat}/holders` `{"holder": "<id>"}` | the order operation `seat` (an order answer) |
| `DELETE /v1/rooms/{id}/seats/{seat}/holders/{holder}` | the order operation `unseat` |
| `GET /v1/me/seats` | `{seats}`: the seats the caller holds, itself or through its groups, each `{room, roomTitle?, serves?, seat, seatTitle, kind, kindTitle, module, via?: {id, title}, holder, _may: {unseat}}`; `roomTitle` and `serves` only for a room the caller reads; `via` the group of its own it holds the seat through (`title` only where the caller reads it); `_may.unseat` for a seat held directly, whatever fills it, also at a room the caller does not read |
| `GET /v1/carriers/{id}/seats` | the same for a carrier the caller reads, in the rooms the caller reads; `via` only for a group the caller reads |

The order operations: `{"op": "seat", "room", "seat", "holder"}` seats an account or a group
(seating it again changes nothing); `{"op": "unseat", "room", "seat", "holder"}` takes it off
(`seat.not_holder` otherwise). `fill` governs seating only: a holder takes itself off any seat,
also at a room it does not read (there every refusal is `object.not_found`, as for an unknown
room). Errors: `seat.unknown` (no such seat at the room), `seat.retired`,
`seat.single_taken` (names the holder when the caller reads it; unseat and seat in one order hand
the seat on), `seat.holder_invalid` (`reason`: `carrier`, `group` on a single seat, `seat`,
`assign` for a group on a seat with profiles for accounts, `delegated` for an account an agent
acts for that the caller reads, `deactivated` for a deactivated account that does not hold the seat yet; `adopt` keeps
deactivated members), `object.not_found` for a holder the caller does not read (an
invited agent's account lies in the park room of `base`, which tenant administrators and the
inviting person do not read: such an agent cannot be seated), `seat.operation_only`
(`params.operation`), `rights.denied` without `grant` on `base:GroupMembership` at the room,
`grant.beyond_own` beyond the caller's own rights. `_may` in the seats route asks the rights
alone; the order also checks the limits of granting and can still refuse.
Module code acting as a module's carrier seats and unseats the person whose request started the
operation without reading their account (feature `seat-requester`); in hooks, schedules,
generators and calls from another module, where no person's request is served, the holder needs
the read right as before.
`{"op": "adopt", "room", "seat", "group"}` (feature `seat-adopt`, module code of the kind's module
as its carrier only) makes a group lying in the room the seat group of `seat`, its members the
holders; errors `seat.adopt_mismatch` (`reason`, and `missing`/`extra`/`hidden` for the
assignments; `members` when a member is not visible to the caller, naming none),
`seat.adopt_exists`, and `seat.operation_only` (`room`, `seat`) when the caller is not the
carrier of the kind's module, see [modules](modules.md#groups-become-seats). The group is locked before
its assignments and members are read; a link to it made meanwhile waits and is then refused as
one to a seat group.
`GET /v1/types/{t}/objects?seats=false` leaves seat groups out of a list of groups.

## References, rights and deletion

References are directed: each end is a **datum** of its object or a **lookup** (`kind` per end in
`GET /v1/catalog` and `GET /v1/types/{t}`). The end that declares a reference (the holder) is a
datum; the opposite end is a lookup, unless the reference is `@mutual` or `@partOf`, where both
ends are data.

* **Linking** a reference needs write on the object at a datum end (create for an object of the
  same order) and read on the object at a lookup end (otherwise `object.not_found`, as for an
  unknown id). An end at the caller's own
  account (or one of its groups) needs no read right. **Unlinking** needs write at a datum end and
  nothing at a lookup end; `unlink` by `end` needs read on the object it names
  (`object.not_found`), by link id read on one end (`reference.not_found`). With `@mutual` and `@partOf` both linking and unlinking need write on
  both objects. Two references need more: `@partOf` and the parent of a room (see
  [Rooms and placements](#rooms-and-placements)).
* **Versions:** only objects at a datum end get a version when a link is made or ended
  (`_version`, kind `reference` in the version list). A change of a part is a change of its whole:
  creating, changing or deleting a part, or moving it to another whole, gives each whole above it
  (`@partOf`, over all levels, not frozen ones) a new version too, one per order however many of
  its parts the order changes. The order locks those wholes together with the parts, in one
  sorted step: a write lock someone else holds on a whole refuses writing its parts (409
  `lock.held`, "a whole of this part is locked by someone else"; `params.part` and the whole's
  `id`, `holder`, `expires` only for a caller who may read them), and `expectVersions` of a whole
  see the change. A whole that another order versioned meanwhile never makes the order repeat
  (`order.retry`): it takes this order's version. The rights of a park are
  not checked at a whole locked only for its part. Freezing versions no whole, nor does a derived
  text written at a part (`@derivedTexts`: OCR, renderings), and a change of the
  whole versions no part. More than 10 000 wholes above the changed objects refuse the order
  (409 `partOf.too_many_wholes`). An object at a lookup end keeps its version,
  and a write lock someone else holds on it does not stop linking to it; its cardinalities are
  still checked on the end state of the order. Deleting an object keeps its links (see
  **Deleting** below); the objects at their other ends get no version, except the wholes of a
  deleted part.
* **An end with a maximum is checked at the link:** a link that would give either end more links
  than its maximum is refused at once with `integrity.violated` (`cardinality.violated`, with the
  count the link would make), not only on the end state of the order. So nothing later in the
  order, no hook and no module code, sees an end of at most one link holding two. To replace a
  link, end the old one first and link the new one after it in the same order, or link with
  `"replace": true` (below); linking the new one first is refused. This holds for every order alike: one a client or an SDK sends, and one module
  code sends (`order`, also from a hook). A whole taken from a model object (`sameWholeAs`) is not
  named, as on the end state (`unnamed`). Minimums are checked on the end state only.
  `link` with `"replace": true` replaces in one step: at each end of the reference with a maximum
  that is reached (the holder's end at `from`, the target's end at `to`), the links counted there
  (those to live objects) end, and then the new link is made, all within this one `link`
  operation. Each ended link is ended exactly as
  an `unlink` of it: the same rights (write on a datum end), frozen objects refuse it, its ends
  get versions, it is listed in `unlinked`, and its hooks are the unlink hooks of both ends
  (`before` before anything changes, then `after` and `commit`), followed by the link hooks of the
  new link. The one difference: the parts of a whole follow the new whole's rooms before the
  check for a part left in no room (`object.last_room`) runs. So a part whose only room comes
  from its whole (a sub-folder under `base:Folder.parent`, a part whose own placements were
  removed) moves to another whole with `replace: true`; ending its link first is refused with
  `object.last_room`, and the plain link with `cardinality.violated`. A part that lies only
  through a whole and loses it to the new link (the target's end was full) is still refused with
  `object.last_room`. Where no end is full, `replace: true` is a plain link. When module code
  watches links, the links to end are read before the hooks run, with the rights of ending them;
  if others are at the full ends when the link runs, it is refused with 409
  `link.replace_changed`. A link to end that the caller may not end, at an other end it cannot
  read, is refused with the generic 409 `link.replace_refused`, which names nothing of that end
  (an `object.not_found` or `object.frozen` there would name it). `replace` changes nothing
  for `base:Room.parent` (linking a room moves it anyway, see [Moving a room](#moving-a-room)),
  and kernel-managed references (derived from seats, memberships, the holder of an assignment,
  the sponsor of an agent, `base:clonedFrom`) are refused as for a plain link. Feature
  `link-replace`.
* **Concurrent links at a lookup end:** when the end has a minimum above 0 or a maximum, orders
  that link to or unlink from the same object run one after the other, as do orders that delete an
  object linked to it. Two links at once cannot both take the last free place: the second is
  `integrity.violated` (`cardinality.violated`). An order waits for the other up to
  `LOCK_WAIT_SECS`. A lookup end without bounds (`0..n`) makes no link wait for another.
* **`order.retry` when linking:** if a later order changed the object at a lookup end first, an
  order that has written nothing yet takes a newer number and goes on; one that already wrote
  something is `order.retry` (see [Orders](#orders)). Repeat it with the same `Idempotency-Key`.
* **Unlinking without link ids:** `{"op": "unlink", "id": "<object>", "end": "duplicateOf"}` ends
  every link at that end of the object (seen from it), `"target": "<object>"` only the one to that
  object (`reference.not_found` if there is none). This form needs read on the named object, besides
  the rights of each link it ends; without read the answer is `object.not_found`, as for a missing
  object, also for an unknown end name. At an end without links it needs the rights of ending a link
  there (write at a datum end, read at a lookup end) and changes nothing: the object gets no new
  version. A link it may not end whose other end the caller cannot read is refused with the
  generic 409 `unlink.refused`, which names nothing of that end. A `target` the caller cannot read
  is answered as a target not linked (404 `reference.not_found`), whether a link to it exists or
  not, and nothing changes (the caller's own account and groups need no read right, as for
  `link`); `unlink.refused` comes only where the caller named no `target`. The
  form with `reference` and the link `id` stays; it needs read on one of the link's ends
  (`reference.not_found`), and a refusal at an end the caller cannot read is answered as for an
  unknown link id (404 `reference.not_found` with the `id`).
* **Unique per room:** an attribute with `@uniqueIn("room")` is unique among the current objects of
  the type in each room the object lies in, checked on the end state of the order
  (`integrity.not_unique` with `existing`, the id of the other object, if the caller may read it).
* **Unique values of deleted objects:** a deleted object holds no `@unique` or `@uniqueIn` value:
  a new object may take it, also in the order that deletes the old one. A value declared
  `@identifying` (a message id, a content hash: by which a module recognises what it has seen)
  stays taken while its object is deleted, until the object is removed for good; a live object
  with it is refused with 409 `value.not_unique` with `deleted: true`, `type`, `attribute` and
  `id` (the object written), without naming the deleted one; the hint says the value lies in the
  deleted. See [types](types.md). Which error comes when:

  | Holder of the value | `@unique` | `@uniqueIn("room")` |
  |---|---|---|
  | a live object | `value.not_unique` (with `constraint`) | `integrity.not_unique` (with `existing` for a reader) |
  | a deleted object, value `@identifying` | `value.not_unique` with `deleted: true` | `value.not_unique` with `deleted: true` |
  | a deleted object, other values | none: the value is free | none: the value is free |
  | an object that had the type taken off before it was deleted | none | none |

  Objects deleted by an earlier version of the kernel get the mark on the rows of their types once,
  when the schema is brought up to date. Restoring deleted objects (to come) takes the mark off
  those rows again and checks `@unique`, `@uniqueIn` and `@identifying` values anew: a value taken
  in the meantime is reported with the objects concerned.
* Group memberships need `grant` on the membership.
* **Deleting** puts a mark on the object; its links stay. Parts (`@partOf`) are deleted with their
  whole; the right to delete the whole suffices (see [Deleting, freezing and moving a
  whole](#deleting-freezing-and-moving-a-whole)). A part that carries a type of a module runs the
  `delete` hooks of that module, which may refuse the delete ([modules](modules.md#hooks)), unless it
  hangs at its whole over part references of that module only (the kernel's references and those
  of other modules count as foreign); for a part the caller cannot read such a refusal is 409
  `delete.part_refused`, naming no part. A part linked by another order while the
  hooks ran, or whose hooks would be others now, refuses the delete with 409
  `delete.parts_changed` (send it again). Rooms, groups,
  memberships, assignments, save conflicts, compartments and objects the kernel manages are never
  linked as parts over a module's reference (409 `partOf.kernel_object`), and a delete refuses a
  group, membership or assignment among its parts the same way; an account among the parts is
  held to the rules of deleting it by name (409 `deployment.active` for an approved or running
  deployment, `partOf.kernel_object` for a host's account).
  The groups, memberships, assignments and settings
  that end with an object (its own rooms, the assignments and memberships of an account or group)
  are deleted with it, and only these kernel records of rights end their links. The rows of a
  deleted object's types carry the mark as well, so it holds no unique value any more.
* **References protect their target.** Nothing is deleted that a live reference still points at. The
  *deleted set* of an order is everything it deletes: the objects it deletes and what goes with them
  (parts, the records that end with them). At the end of the order, after the `delete` hooks of
  module code and together with the cardinalities, the kernel refuses the order with 409
  `object.referenced` when a reference from an object outside the set points at an object of the
  set. A reference points at the object at its target end (the holder's own fields never stop its
  delete); a `@mutual` reference points both ways. So an order may unlink references first and then
  delete, or delete the referencing objects together with their target (an entry with its lines, two
  objects that point at each other). A clone's link `clonedFrom` (`base:clonedFrom`, see
  [Cloning](#cloning)) protects its source like any reference: unlink it at the clone (`{"op":
  "unlink", "id": "<clone>", "end": "clonedFrom"}`) or delete the clone first; the refusal names it
  with `field` `clonedFrom` and as `type` the clone's own type (the first type of it the caller
  reads that is not implied; any object may hold the link). A clone the caller cannot read
  protects the source too: the refusal counts it in `more_hidden` without naming it, and a tenant
  administrator sees it. A frozen clone does not protect its source (references held by frozen
  objects do not count, below), and its link cannot be unlinked (409 `object.frozen`).
  * **Counts:** every reference held by a live object outside the set, required or optional, also
    by hidden objects. A pending reference of another open
    [explicit transaction](transactions.md) counts too: the delete is refused and the entry names
    the transaction, instead of the transaction failing at its end.
  * **Does not count:** references inside the set; references held by deleted objects; references
    held by frozen objects (they show the target as it was when they were frozen, see
    [Freezing](#freezing)); references marked `@weak` (below); placements (lying in a room is no
    reference, see `room.not_empty`); the kernel's own references: the room tree
    (`base:Room.parent`), the records of rights that end with their account or group
    (`base:Assignment.holder`, `base:GroupMembership.group` and `.member`,
    `base:PersonSettings.person`), the person who invited an agent (`base:AgentAccount.sponsor`) and
    the person and agent of a delegation (`base:Delegation.person`, `.agent`), which the kernel
    settles in the same order, and the references to modules (`base:Profile.module`,
    `base:Registered.module`, `base:Module.park`).
  * **Weak references** (`@weak` in the types, `"weak": true` in the catalog; feature
    `weak-references`) protect no target: they are not counted, `GET /v1/objects/{id}/blockers`
    and `blockers` in module code do not list them, and the delete ends their links in the same
    order. A module that marks a reference `@weak` accepts that whoever may delete the target
    ends the link and gives its holder a new version. Once a delete has marked everything it
    removes (the object, its parts, and the groups, memberships, assignments and personal rooms
    that end with it), it ends each weak link pointing at one of them (with `@mutual`, at either
    end) whose other object is live and not frozen: a channel elsewhere loses its weak link to a
    group that ends with its room. That object gets a version (kind `reference`, in its history
    like an `unlink`, with the account of the deleting order; a reader of the holder sees it
    this way if it could read the target before the delete, otherwise as `hidden`, as for every
    link to an object it cannot read, see `GET /v1/objects/{id}/versions` under
    [Endpoints](#endpoints)) without the caller's right to write it, also in a park room: this end
    is the kernel's write, not the caller's, and a later operation of the same order that writes
    the holder needs the rights and the park room's carrier as any write does. A write lock
    someone else holds on the holder (or an open transaction that wrote it) refuses the delete
    with `lock.held` until it ends, as for any object the order changes along. A caller who may
    not read the holder learns nothing of it: `lock.held` then names no `id`, `mode`, `holder`
    or `expires`, `order.retry` no `id`, and `_written` counts the link in `hidden` only
    (`unlinked` and `linkEnds` list it only for a caller who may read the holder). No `link` or
    `unlink` hook runs for a link the kernel ends this way, and no transaction hook sees the
    holder for it: `changed` lists what the operations themselves change, so the holder has no
    `unlink` or other kind there for this end. A module that must react registers a `delete` hook
    on the target's type (a hook may name any type the catalog knows, also one of another module)
    or a `leave` hook of a filter the target is in. A link held by a frozen object stays,
    as do the links between objects the same delete removes (a part's weak link to its whole).
    Across the operations of one order the earlier delete decides: deleting the target first ends
    the link and gives the holder a version before it is deleted too; deleting the holder first
    leaves the link between two deleted objects. A link another open transaction makes is still
    pending and is not ended: like any pending link, it holds its target with that transaction's
    delete lock (see [transactions](transactions.md#locks)), so a delete by someone else is
    refused with `lock.held` until the transaction ends; then the delete ends the link like any
    other. This refusal differs from the one for a write lock on a holder above: it carries
    `mode` `delete` and `params.holders`, the accounts that hold the delete lock, for every
    caller, as for any [delete lock](#delete-locks), and it names no object, so it does not tell
    which object holds the pending link.
    `@weak` is refused on `@partOf` and on a reference whose end needs a link (`weak.part_of`,
    `weak.required`; `reference.weak_not_allowed` for a catalog built otherwise). A clone takes a
    weak link over like any other.
  * **Order of the end steps:** after the operations and their hooks come the filter hooks and
    placement rules, the `commit` hooks, then the freezing of what the order freezes (`freeze` and
    `@autoFreeze`), then the transaction hooks, and last the check of references: a holder the same
    order freezes no longer protects. The end of an explicit transaction (also with `dry_run`) runs
    the same steps in the same order on its end state; a `leave` hook there learns of an object a
    request deleted as at the end of an order (`deleted`, `old`), see
    [transactions](transactions.md).
  * **The refusal** names up to 100 references in `params.blockers`, sorted by field and object:
    each `{"object", "type", "field", "target"}`, the referencing object, the type that declares its
    referencing end, that end's name, and the object of the set it points at, plus `transaction` for
    a pending reference of an open transaction. A reference is named only when the caller may read
    the referencing object; its target when the order's `delete` named it (the caller gave that id:
    so too in a dry run, the blockers route and `blockers`) or the caller may read it (as it was
    before the delete), otherwise `target` is `null`. `params.total` is the number of references the
    caller may see, counted up to 1000: `params.total_capped: true` (only then present) says it is a
    lower bound, as when one reference table holds more than 1000 of them (the kernel reads at most
    so many per table and direction for the refusal); `params.more_hidden` (always present) is
    `true` when there are others, without number or field (with `total_capped`, of those it looked
    at). A tenant administrator sees more of them, but not those held by a person's own settings
    (`base:PersonSettings` in a personal room, which only that person reads): when one of the hidden
    references is such a setting, `hidden_settings: true` says so, without naming the person; the
    people who chose the object in their settings have to choose something else. A dry run
    (`dry_run`) answers the same.

    ```json
    {"error_id": "object.referenced", "description": "live references point at what the order deletes",
     "params": {"blockers": [{"object": "<invoice>", "type": "sales:Invoice", "field": "offer", "target": "<offer>"}], "total": 1, "more_hidden": false},
     "hint": "remove the references first: …"}
    ```

    A required reference cannot be unlinked: delete or end the referencing object first, through
    an operation of its module where only that module writes it (for
    example the member record of another module whose required `account` points at the account
    to be deleted).
  * **All of them:** `GET /v1/objects/{id}/blockers` lists every reference in the way of deleting
    the object, as the refusal would, page by page: `{"blockers", "total", "more_hidden"}` (and
    `hidden_settings`, `total_capped`), items as in the refusal, `total` counted up to 1000 as
    there, `?limit=` (1 to 1000, default 100), `?after=` with the anchor from the header
    `I3cm-Next` of the page before (absent at the end; `query.bad_after` for an anchor of
    something else). The anchor is opaque; it names the referencing object and the field, never
    a target. The caller needs the right to delete the object; the delete is tried as an order
    would apply it and rolled back, without the `delete` hooks of module code. So the route takes
    the row locks a delete takes (it waits for a writer of the object or its parts, and others
    wait for it) and answers the delete's other refusals as a delete would: `rights.denied`,
    `object.frozen`, `room.not_empty`, `lock.held` and the like, instead of a list. The list is
    a snapshot, not a promise.
  * **The whole order counts:** the check covers every delete of the order, also those made by
    module code in hooks and in operations called with `call`, of any module; it runs once, at
    the end. Module code asks beforehand with `blockers` (see [modules](modules.md)) instead of
    letting the order fail.
  * **Cardinalities** do not count deleted objects. A minimum at the target end still holds: if an
    entry needs at least one line, its last line cannot be deleted alone (`integrity.violated`,
    `cardinality.violated`), though the line points at the entry; entry and lines together can.
    Not at a datum end of a frozen object (see [Freezing](#freezing)).
  * **New references** to a deleted object are refused with 409 `object.deleted` (`object.not_found`
    for a caller who could not read it). Linking holds the target until the order ends and
    deleting locks the object it deletes, so a delete and a link to the same object run one after
    the other: whichever comes second sees the other. Unlinking is no new reference: a live object
    may let go of one that is deleted already, also one the same order deleted, whichever side
    holds the reference and at a datum end too (name the live object as `id`). Only the live
    object is written and needs the right (write at a datum end, read at a lookup end); the
    deleted one gets no version.
  * Objects deleted by an earlier version of the kernel had their links ended; they stay so.
* A **room** is deleted only without child rooms and without live objects that lie only there
  (`room.not_empty` with the counts); objects deleted or moved earlier in the same order no longer
  count. Objects that also lie elsewhere lose this placement, and so do their parts. The root room
  is never deleted (`room.root_fixed`).

## Object protection

### Cloning

`{"op": "clone", "id": "<source>", "ref": "c", "room": "<room id>"}` makes a new object like the
source, with a new id and a version history of its own. `ref` is required and names the clone in
the operations after it, wherever the `ref` of a `create` works (`update`, `link`, `unlink`,
`attach`, ...). `room` works as for `create` (module code may name one of its module's rooms), as
does `sameRoomsAs` instead of `room`; without either the clone lies in the root room. Only the
target room is taken, not the other placements of the source. `clone` works in orders, in
`order()` of module code and in explicit transactions.

`"types": {"<type>": {<attributes>}}` gives values of the clone over those taken over, in the form
of `create` (attributes of supertypes under the subtype too; `null` empties one). They count before
the hooks and before the checks of the end state, so a new unique name or a required value left out
of clones can come with the clone itself. Only types the clone carries (explicit or implied, not
those it leaves out): any other is 400 `clone.unknown_type` with `params.type`; values go to the
object the operation names, not to its parts.

**What is taken over:** the types (implied ones follow from the explicit ones as for `create`), the
attribute values, the content (by its hash, without a copy), the texts as they are now, the links
the source holds itself (open, to the current state of their targets; links only the other side
holds are not; of a `@mutual` reference too, only the links the object holds), and the parts
(`@partOf`), cloned along and hanging at the clone. A part that hangs at two objects of the source
(over two part references; only older data has such a part, see [Parts](#parts)) would hang at
both their clones: such a clone is refused with 409 `object.second_whole`, `params.id` the id the
clone of the part would have had. End all but one of the part's links to its wholes in the source
first, then clone. A link between two objects of the source that are both cloned (the whole and
a part, or two parts) links their clones: a page that points to the next page points to the clone
of that page in the clone. Each of these links (a
clone hanging at its wholes, the links taken over, the links between clones) fires the link hooks
of module code like an explicit `link` ([modules](modules.md#hooks)): a hook guarding a whole may refuse
the clone (409 `clone.link_refused`, naming nothing of the whole, when the caller cannot read it). A link to an object
outside what is cloned (also to a part left out) keeps its target; so does a link of a part cloned
alone to another part of its whole. Where the target takes only one such link (an end with at most
one link, or a `@mutual` reference), the clone then fails on the end state with the cardinality
error of `link`: mark such a reference `@noClone`. The clone links to its source over
`base:clonedFrom` (`clonedFrom` at the clone, a lookup end `clones` at the source: the source needs
no right to write and gets no version; freezing the clone keeps the state of the source in that
moment, as any link). Only the object the operation names gets this link; its cloned parts do not (a
link per part would keep every part of the source alive as long as any copy lives), while the hooks
still get each part's own source (see below). A clone of a clone links to its direct source only.
Only `clone` makes the link: `link` on `base:clonedFrom` is 400 `reference.kernel_managed`; `unlink`
ends it (to let the source go). The end names `clonedFrom` and `clones` are reserved (typecat:
`reference.reserved_end`); a module package built before brings such an end and loads with a warning
in the log: at the module's type its end keeps the name (`GET /v1/objects/{id}/ends/clones`, paths
in filters) and the kernel's end is hidden there and at its subtypes; at any other type (also one
that shares objects with it) the name means the kernel's end. A path that names no type takes the
module's end, as does an object that carries the module's type besides others. A frozen source gives
the state it was frozen in, in everything taken over: types, values, links, content and texts (a
derived text written after freezing is not taken over); the clone is open, and `@autoFreeze` does
not freeze it: only an explicit `freeze` does. `created_by` is the account of the order. A clone is
a copy, not a view of the source: a later redaction or erasure of the source does not reach its
clones (the content is shared by its hash, the values and texts are copied).

**The source while it is cloned:** the kernel reads the source and its parts (for a part also the
wholes its clone hangs at), holds them shared and reads them again under the hold; the clone is made
from that second read. Nothing held changes until the order ends: every write to an object (also
placing, freezing and a derived text, which give no new version) waits for the hold. A second read
that meets objects the first did not (a part added meanwhile) holds them as well and reads once
more; after three reads it is 409 `order.retry`. The source is held like an object at a lookup end
(see [References, rights and deletion](#references-rights-and-deletion)) for the rest of the order,
so the order can no longer move to a newer number: a later operation of the same order that meets an
object a later order changed first answers 409 `order.retry` (repeat it with the same
`Idempotency-Key`). Targets of the links taken over are not held: one deleted meanwhile fails as a
`link` to it does.

**What is left out:**

- What the caller cannot read: a type, a part, a link target. It is counted in
  `omitted.unreadable` and never named. A type the caller cannot read that comes with the types
  taken over (`@imprintsOn`, `brings`) is still on the clone, as the model wants it, but without
  its values and without the links it holds; it counts in `omitted.unreadable` too.
- Links to deleted objects: left out and listed by the name of their end in
  `omitted.deletedLinks`, as far as the caller could read the target before it was deleted
  (otherwise counted in `omitted.unreadable`). In practice only a frozen source still holds such a
  link, since references held by frozen objects do not protect their target.
- Facets marked `@noClone`; without a mark every facet marked `@noFreeze` (work still to do, such
  as a job a drone works off, or a failure) and every facet a named filter of a module names as
  its `type`; `@keepOnClone` keeps the latter (see [types](types.md)). Listed by type in
  `omitted.noClone`. Main types never fall under the default.
- A type marked `@noClone` that is no facet (such as a task attached to an object of another
  module) when the object carries a type of another module, readable to the caller, that is not
  marked so: the task belongs to the original. An object of the module's own types alone (a task
  of its own) is cloned whole. Listed in `omitted.noClone` as well.
- A type whose prerequisite the clone leaves out by one of the rules here (`@requires` with no
  host left, `@requiresAll` with one of them gone), and so on, such as the deadline facet of a
  task left with the original: listed in `omitted.prerequisite`, also at parts. Without this the
  clone would fail on its end state (`type.precondition`). A type whose prerequisite the source
  itself already misses (an object older than a `@requires` a new module version added) is not
  left out: the clone fails on its end state with 409 `integrity.violated` (`type.precondition`).
- Parts and links that need a type the clone left out: a part that hangs at a type of the source
  the clone does not carry (a facet marked `@noClone`, or one left out for its prerequisite) is
  left out with what hangs at it, and a link between two objects of the clone whose target's
  clone lost the type the reference targets is left out too; so is a part's link to its whole
  when the part's clone lost the type that holds it. They are reported by the type that went (in
  `omitted.noClone` or `omitted.prerequisite`; a type the caller cannot read counts one per part
  or link in `omitted.unreadable`). A part all of whose types are left out is left out as well,
  reported by its types the same way, and counted once more in `omitted.unreadable` only when
  the caller reads none of them.
- Parts whose type cannot be cloned (`@notClonable`): left out with what hangs at them, listed in
  `omitted.noClone`. Only the source itself refuses the clone; a minimum such as `1..n` of the
  whole still fails on the end state.
- Attributes and references marked `@noClone`, and values unique per attribute (`@unique`,
  `@uniqueIn` on an attribute): left empty; module hooks or a later `update` of the same order give
  them anew. `types` gives values to the object the operation names only: a required unique
  attribute of a part needs a `create` hook of its type that fills it, or every clone of its whole
  fails with `value.required` (typecat warns `unique.required_part`). Values unique per room of a
  class (`@uniqueIn("room", "contentHash")` on the class) are taken over: a clone into the same room
  collides and fails with the message of the type (`integrity.not_unique`), unless a hook gives a
  new value.

What stays empty this way is decided on the end state of the order: a required attribute without
a value, or a required reference without a target (also one whose target was deleted), is 400
`value.required` with the name of the attribute or end (`params.attribute`), without saying why
it is empty. A later operation of the same order may set it. Cardinalities of the links taken over
count on the end state as well, as for `link`.

**A clone of a part** hangs at the same whole and lies in its rooms: `room` and `sameRoomsAs` are
400 `clone.room_at_part`. Hanging at the whole needs write on the whole, as linking any `@partOf`
reference does (see [References, rights and deletion](#references-rights-and-deletion)); a frozen
whole is 409 `object.frozen`. When the clone leaves out the type that holds the link to the whole
(see above: a `@noClone` facet, a type left out for its prerequisite, a type the caller cannot
read), the clone stands on its own: it hangs at no whole and lies in the rooms of the source's
whole with placements of its own. `room` and `sameRoomsAs` are refused all the same. The type is
reported in `omitted.noClone` or `omitted.prerequisite`, or counted in `omitted.unreadable`. A
source with several wholes loses only the links whose type went; cloning such a part (or one of its
wholes) is refused with 409 `object.second_whole` (`params.id` names the clone) unless all but one
of those links drop out. End all but one of the part's links to its wholes in the source first.

**Checks, in this order.** First everything the kernel checks while it reads the source, before
any hook runs:

1. A caller who cannot read the source, or a deleted source, gets 404 `object.not_found`, as for an
   unknown id.
2. A source that carries a type that cannot be cloned is 409 `object.no_clone` with `params.id`
   and `params.type` (the type is named only to a caller who reads it at the source), for every
   caller, the carrier of the type's module too; the structural types of the base (rooms, groups,
   memberships, assignments, accounts, settings and the other types of the base marked
   `@noFreeze` that are not facets) answer the same, and so do their subtypes in modules (a
   module's subtype of `base:ModuleConfig` or `base:PersonSettings`).
3. Where the clone lies: `room` or `sameRoomsAs` at the clone of a part is 400
   `clone.room_at_part`, both together 400 `create.room_and_same_rooms`.
4. When nothing of the source is left to clone (each of its explicit types is one the caller
   cannot read or one the clone leaves out), it is 409 `object.no_clone` with `params.id` and
   `params.reason`, without `params.type`. `_may.clone` is still `true` for such an object.
5. The types of `types` (400 `clone.unknown_type`).
6. The bounds, as the walk through the object and its parts meets them: 409
   `clone.too_many_links` and 409 `clone.too_many_parts`, both with `params.max` (see
   [Limits](#limits)).
7. A frozen whole of a cloned part (409 `object.frozen`).
8. A source that kept changing while it was read (409 `order.retry`, see above).

Then per object of the clone, parent first, in the order of `create`: its `before` hooks, the right
`create` in the target room for every type taken over (404 `rights.denied` with `params.type`, or
`room.unknown` for a named room the caller cannot read, as for `create`), its `after` hooks; then
the checks of the end state. Named filters with hooks (`on: "enter"`) judge the objects of a clone
on the end state of the order, as any created object: an `update` after the clone in the same order
counts.

**The answer** names the clone in `created` under its `ref`, and reports per `ref`:

```json
{"created": {"c": "<new id>"},
 "cloned": {"c": {"from": "<source>", "parts": 2, "omitted": {"unreadable": 0, "deletedLinks": ["topic"], "noClone": ["mail:Send"], "prerequisite": []}}},
 "_written": {"created": ["<new id>", "<part>", "<part>"], ...}}
```

`from` is the source, `parts` the number of parts cloned along, at all levels (parts left out do not
count). `omitted` says what was left out: `unreadable` the number of types, parts and link targets
the caller cannot read (never named), `deletedLinks` the names of the ends whose links to deleted
objects were left out, `noClone` the names of the types left out, also those of left-out parts,
`prerequisite` the names of the types left out because a type they require was left out.
`_written.created` names the cloned parts as well. **Hooks:** the create hooks of every type taken
over run for each object of the clone, as for `create`: `before`, `after` and `commit`, with `op.op`
`"create"` and `op.types` the values taken over (`commit` gets no `op`), and `clonedFrom` (the id of
the object's own source, also for a part); transaction hooks see `kinds: ["create"]` (see
[modules](modules.md#hooks)). A large clone is a long order. `GET /v1/types/{type}` tells whether
objects of a type can be cloned (`clonable`) and whether a clone always leaves the type out
(`leftOutOnClone`; `false` for a type marked `@noClone` that is no facet, which a clone leaves out
only next to a type of another module, see above). Generator templates (`"target": {"clone": true}`)
work as before.

### Freezing

`{"op": "freeze", "id": "<id>"}` (or `POST /v1/objects/{id}/freeze`) marks an object; at the end of
the order it is frozen with all its parts, at the state the order leaves. Operations later in the
same order still write. Freezing is a version (`kinds: ["frozen"]`); it cannot be undone.

* It needs read on the object (otherwise `object.not_found`) and `freeze` on the whole, by the
  rule of [Deleting, freezing and moving a whole](#deleting-freezing-and-moving-a-whole); for the
  parts the right on the whole suffices.
  A block on the
  object or a part stops it. An object or part with a type marked `@noFreeze` (rooms, groups,
  memberships, accounts) is refused with 409 `object.no_freeze`, also once a redaction has frozen
  it ([Redaction](#redaction)).
* **Freeze when the work is done.** A facet marked `@noFreeze` is work still to do (a job a drone
  works off, an error; every failure type of a processing type, until it is resolved, see
  [Failures of processing work](#failures-of-processing-work)): while it hangs at the object or at one of its parts, of whatever module,
  the freeze is refused with 409 `object.no_freeze`. `params` name the type (`type`, the one the
  object carries), the object or part that carries it (`id`) and, for a part, the object frozen
  (`whole`); the description says the same. A part the caller cannot read is not named: then
  `params` hold only `whole`, and the description says that a part holds the object open. Detach
  the facet when the work is done, then freeze.
  `_freezable` in a named filter finds the objects that no such type holds open (see
  [Filters](#filters)); a schedule or a drone freezes what it finds. Nothing is attached to a
  frozen object, so such work cannot come later: a later result is an object of its own that
  links to the frozen one.
* **Work still open** (found by a filter of [open work](#open-work)) at the object or at one of
  its parts, at any depth, refuses the freeze with 409 `object.open_work`, also for an object
  created with a type marked `@autoFreeze` (the order is refused). It is checked when the order
  freezes: after its operations and their hooks and placement rules, before its transaction hooks
  (`phase: "transaction"`). Work finished earlier in the same order (the filter no longer finds
  the object) lets the freeze pass; work a transaction hook finishes comes too late. `params.whole` is the object frozen, `params.id` the open object or part (left out
  for a part the caller cannot read), `params.filter` the filters of open work that find it
  (comma-separated). A part frozen already does not stop it; an object whose work failed for good
  is refused with `object.no_freeze` as above.
* An object created with a type marked `@autoFreeze` is frozen at the end of the order that
  creates it, without the right `freeze`. Attaching an object that existed before the order as a
  part of a whole that is frozen in this order needs `freeze` on the object's types.
* A frozen object refuses with 409 `object.frozen` (`params.id`): `update`, `attach`, `detach`,
  `content`; `text` for a text type that is content (`params.textType`); `link` and
  `unlink` at a datum end the object holds (so also new and removed parts, and `@mutual` links);
  `delete` of a part of a frozen whole on its own, at any level (`params.id` names the frozen
  whole to a caller who reads it); `purge-object` of an object a frozen object points to through
  a datum end, of a frozen object and of an object with a frozen part.
* Free stay: derived texts (with `derive`), links whose datum end is at the other object (the
  frozen object gets no version), `place`, `remove`, `move`, `hold` and locks: a frozen object
  can be filed elsewhere, its data stay.
* **Deleting** is free as well: the deletion mark is a state, not content, and the frozen version
  stays the last version of the content. A frozen object is deleted as a whole, with its parts. An
  object a frozen object points to may be deleted; its link ends as any link of a deleted object
  does (the frozen object keeps it in its frozen version), and the minimum of that datum end of
  the frozen object is not held against the delete. Through the frozen object the deleted target
  stays readable in its state when the object was frozen (see
  [Earlier versions](#earlier-versions)).
* Checks run in this order: who cannot read the object gets `object.not_found` (as for an unknown
  id), who lacks the right for the operation `rights.denied`; only then `object.frozen`.
* Module hooks `{ type, on: "freeze", phase: "before" | "commit", op }` run for the operation (and
  for `@autoFreeze` creations), for the object named, not for its parts: `before` may still write,
  `commit` sees the frozen end state and may refuse the order.
* What freezing takes along is checked again at the end of the order: a type marked `@noFreeze`
  attached in the same order, a part created or linked before or after the `freeze`, a block on
  `freeze` at a part.
* In the order of a module's `activate` or `upgrade` hook (and when an activation imprints types
  on existing objects), what would fail with `object.frozen` is left out instead: the operation
  is undone with its `before` hooks (what they wrote, their lines in the audit trail) and
  counted, the hook goes on. The module sync reports the counts as `frozenSkipped`
  (`{"example:Template": 1}`): operations left out, per explicit type of the object (the first
  by name; `*` when the object is unknown), from imprinting objects left out per imprinted type;
  the activation reports it as well. Both also report `requiresUnmet` (`{"example:Mark": 1}`):
  per type with `@requires` or `@requiresAll`, the objects that carry it without what it requires
  (see [types](types.md#when-requires-is-checked)); imprinting
  leaves frozen objects without the new type. New required attributes do not reach frozen
  objects. In every other order it stays the error.
* Reading through a frozen object: see [Earlier versions](#earlier-versions).


### Redaction

The operator replaces values of one object in every version, in place: the history keeps its
versions and ids, and the object's rows in the database no longer hold the replaced values. Other
places can still hold them (below). This is a first form of redaction; a later one may keep the
old versions and hide the values instead. Only the operator redacts, with
`i3cm-server redact --tenant <name> --file <redaction.json> --who <name> [--freeze-structure]` or
`POST /v1/operator/tenants/{id}/redact` (the body is the same object, with `"freezeStructure"`).

```json
{"object": "<id>", "reason": "court order of 2026-12-01",
 "attributes": {"dms:Document.title": "[removed]", "dms:Document.note": null},
 "texts": {"dms:md": "[removed]", "dms:ocr": null},
 "content": {"ticket": "tk_…", "deleteBlob": true, "mediaType": "text/plain", "filename": "removed.txt"}}
```

* `attributes` names attributes as `<type>.<attribute>` (also one a supertype defines), each
  attribute once (two names for one attribute: `redact.bad_input`). The value replaces the
  attribute in every version of the object; `null` removes it.
* `texts` replaces a text in every version; `null` removes the text from every version (the
  history no longer holds it either, unlike ending a text in an order).
* `content` names a pickup ticket of the tenant (an upload); every content version then names the
  replacement. `mediaType` and `filename` default to those the upload was sent with. The object
  must carry a type with content now (`type.no_such_part`), the replacement needs a media type
  (`content.media_type_missing`), and a type that declares a media type for its content takes only
  that one (`redact.invalid_value`).
* **Derived texts** (renderings, OCR, plain text taken from the content) are not touched by
  replacing attributes or the content. Name them in `texts` as well, as the example does, or they
  keep the old wording, readable and searchable.
* `reason` (1 to 2000 characters) is required, and at least one replacement. The log keeps the
  reason and who for good: never write the removed value or the person's name into it.
* References, types, placements, rooms, rights and ids stay. Parts are frozen with the object, but
  their values are redacted only by redacting each part.
* **The object is frozen afterwards**, with its current parts, as by `freeze`: a version,
  `_version` rises. An object frozen already gets a version as well. An object or part with a
  type marked `@noFreeze` (for example an account, group or room) is frozen too, but only when the
  operator confirms it (`--freeze-structure`, `"freezeStructure": true`); without it the
  redaction writes nothing and answers 409 `redact.freeze_structure`. The operation `freeze` still
  answers `object.no_freeze` for such an object.
* **A redacted object can never be purged** (`object.frozen`), and neither can a whole it is a part
  of, nor any object it points to through a data end. It can be deleted as a whole (the deletion
  mark is not content); as a part of a whole, only with the whole. An account can no longer be
  deactivated through its attributes. **If the object must go entirely, purge it
  (`purge-object`) instead of redacting it.**
* Pickup tickets for a replaced content, and the object's office autosaves, are dropped. With
  `deleteBlob` every replaced file that nothing else names any more (no content version of any
  object, ticket, autosave or template) is removed right after the commit, with the collector's
  count of the rows, also a file from before 0.12 in the shared place when no tenant names it. A
  file still named stays, and the answer says `"blobShared": true`: the old content is then still
  readable through the other object; find it and redact it too. Without `deleteBlob` the files go
  with the collector once its grace period (`I3CM_BLOB_GC_GRACE`) has passed. The command line
  refuses `deleteBlob` without the data directory (`redact.no_data_dir`). A removal that fails
  after the commit leaves the redaction in force and is reported in `warnings`
  (`redact.delete_blob_failed`); the collector removes the file later.
* In the same transaction the full-text index rows of the object and its parts are built anew
  (rows of a deleted object or of a type detached earlier go), and stored answers of idempotent
  orders that name the object or a part are dropped (such an order is no longer answered twice).
* The redaction is a transaction of the tenant (`function` `redact`, an audit line
  `object.redacted` naming the object) and an entry in `purge_log` with the transaction, the
  replacements, the texts, the reason, who and the ids frozen; never an old value.
* **Not reached:** the database's own storage (PostgreSQL keeps old row versions until vacuum, and
  WAL archives, replicas and point-in-time recovery keep them for their retention; run `VACUUM` on
  the changed tables after a redaction), dumps and file copies taken before, the server's log and
  access log output, earlier lines of the audit trail (`pane.keys` lines written before 0.13 keep typed
  input word for word), other objects holding the same value (a module may have copied it), what modules,
  workers and drones received earlier and stored, and copies outside the instance.
* A backup taken before the redaction holds the old values; restoring it brings them back. Keep
  the redaction file outside the instance and redact again after such a restore. This includes
  the directory of a backup reader: the lines and files it fetched before keep the old values
  until they are removed there.
* Refused, with nothing written: `redact.required` (`null` for a required attribute),
  `redact.unknown_attribute` (an unknown name, or a type the object never carried),
  `redact.invalid_value` (a replacement that does not fit), `value.not_unique` and
  `integrity.not_unique` (a replacement another object holds at a unique attribute),
  `ticket.invalid`, `type.no_such_part`, `content.media_type_missing`, `redact.reason_required`,
  `redact.bad_input`, `object.not_found`.
* The answer: `{"redacted": {"tenant", "object", "txn", "seq", "versions" (rows changed per
  table), "frozen" (ids frozen now), "alreadyFrozen", "ticketsDropped", "autosavesDropped",
  "answersDropped", "blobsDeleted"?, "blobShared"?, "warnings"?}}`, never a hash.

### Earlier versions

* **The right `history`.** `GET /v1/objects/{id}/versions` and `?at=<version>` on an object, its
  content and its texts need `history` on the part read, besides reading it now (the rights of
  now, where the object lies now). A part without it is left out; without `history` on any part
  readable now the answer is `rights.denied` with `params.art: "history"`. The current state with
  `_version` stays readable without it. `write` does not include `history`; `*` does, and so does
  `base:admin`. Modules give it in their own profiles. A person reads the earlier states of the
  login parts of its own account without it, as it reads them now.
* **The version an object was frozen in** is read with `?at=<frozenVersion>` without `history`:
  it is the same as the object's current state apart from `_version`. Rooms and placements are
  shown as they are now (placements stay free on a frozen object; where it lay then is history),
  derived texts as they are now. Once the object is deleted, that version needs `history` as
  well.
* **Ends at a version.** `GET /v1/objects/{F}/ends/{end}?at=<version>` lists a datum end of F as
  it was in that version, each object in its state then; a lookup end answers 400
  `ends.at_unsupported`. At F's `frozenVersion` the caller needs no `history`. At any other
  version they need `history` on the part of F that declares the end (else `rights.denied`), and
  objects at the end on which they lack `history` are left out. A version that is not one of
  F's answers 400 `version.unknown`. An object deleted since is left out, except at F's
  `frozenVersion`: there it is listed in its state then, like any other object at the end.
* **A frozen object pins what it points to.** `ends` of a frozen object F lists the objects at
  its datum ends as they were when F was frozen; each entry carries `"at": <frozenVersion>`.
  Lookup ends list their objects as they are now, without `at`.
* **`via`, one step.** `GET /v1/objects/{X}?at=<v>&via=<F>&end=<end>` reads X in that state
  without `history` on X, when the caller reads F and the part of F declaring `end` now, `v` is
  F's `frozenVersion`, X hung at the datum end `end` of F in version `v`, and the caller reads X
  now. Another version of F needs `history` on that part of F and on X: `via` is then no detour
  around the right on X. Only the parts of X the caller reads now are shown; attributes, datum
  ends, content and content texts come in the state then, derived texts, rooms and placements as
  they are now. The state of X is its last version committed no later than `v` (by the tenant's
  commit sequence, so an order that began before the freeze and committed after it is not part
  of it). From X it goes no further back: `via=<X>` needs X frozen or `history` on it.
  An X deleted since F was frozen reads the same at F's `frozenVersion`: the rights on X are
  counted as if it were not deleted, where it lies now (a deleted object keeps its placements).
  Read directly, it is gone (`object.not_found`). Its frozen state stays readable this way until X
  is removed for good. A deleted F shows nothing through it any more.
  Errors: an X that did not hang at F, and an F or X the caller cannot read now, answer
  `object.not_found` alike (the answer does not tell whether an object hung there); another
  version of F, or a second step, without `history` `rights.denied` (`params.art: "history"`);
  a number that is not a version of F 400 `version.unknown`; `via` without `at` or `end` 400
  `via.incomplete`. Content and texts take the same parameters.
* **Views.** Below the node of a frozen object (`o:<F>`, also in its folders) an aspect shows the
  objects at F's datum ends pinned: node `p:<F>:<X>`, with `"pinned": true`, `at`, `via` and
  `end`, display name and plain attributes in their state when F was frozen; attribute paths
  over links follow the links of now, and `_changedBy`, `_changedAt` and `changedAt` are left
  out. A pinned node shows only when the caller reads X now (and the part of F that declares the
  end); otherwise it is left out, and nothing shows that an object hung there. A pinned node has
  no children, no files, no tabs and no functions; read it through the object API with `via`.
  `GET /v1/aspects/{aspect}/node` and `…/data` take such node ids. Objects
  reached over lookup ends show as they are now.

### Hiding

`{"op": "hide", "id": "<id>", "reason"?: "<text>"}` hides an object, `{"op": "unhide", "id":
"<id>"}` shows it again. Both also work in the order that creates the object (by its local name).
Hiding is meant for objects that should be out of sight without being deleted, such as spam.
Hiding is an order operation only; there is no single-object shortcut yet. Not to be confused
with `hidden` in `_written` and in the kinds of versions, which count what the caller cannot
read.

* Hiding and showing again need read on the object (otherwise `object.not_found`) and `hide` on
  one of its types (or a supertype) in one of its rooms, or on `*`; for parts the right on the
  whole suffices, as for `freeze`. Without it: `rights.denied`, also for a structural object.
  With it, structural objects (rooms, groups, memberships, assignments, accounts and carriers,
  module records) are refused with 409 `hide.structural`. A write lock someone else holds on the
  object stops hiding with `lock.held` until it ends.
* Hiding makes no version and changes no attribute, so a frozen object can be hidden and shown
  again. `_version` and the `ETag` stay as they are, so `expectVersions` and `If-Match` do not
  notice a hide, and the versions list shows nothing of it; the audit trail records it: each
  change writes an audit line (`hide` or `unhide`) with the identity that acted. Placements stay
  as they are. Hiding a hidden object again changes nothing, its reason included (to change the
  reason, show it and hide it again); showing a visible object changes nothing either. Every order
  with `hide` or `unhide`, even one that changes nothing, takes the next number of the tenant's
  sequence as its `txn` (it is no version of the object, so versions written afterwards may skip
  it), so answers kept while the tenant is unchanged, such as those of view providers, start
  afresh.
* The object then carries `"hidden": {"at", "by", "onBehalfOf", "reason"}`: when, `by` the
  account that hid it (the carrier when module code hid it with `impersonate`), `onBehalfOf` the
  caller of that module operation (otherwise `null`), and why.
* **Parts take the hidden state of their whole**, over every `@partOf` reference and up to
  sixteen levels down (four times as far as rights pass to parts; a part further down is not
  hidden through that whole). This is computed, so it also covers parts added later. Such a part
  carries `hidden` with `inheritedFrom`, the whole, named only to a caller who may read the whole.
  A caller sees such a part when it may hide the part, which a right on the whole gives over four
  levels. Showing a part again while its whole is hidden answers 409 `hide.inherited`
  (`params.whole` when the caller may read the whole); the part's own state is kept and counts
  once the whole is shown.
* **A caller who may not hide the object** (no `hide` on one of its types in one of its rooms,
  nor through its whole) **meets a hidden object as if it could not read it**: `GET
  /v1/objects/{id}` (404), content, texts, versions, the batch read (`missing`), type lists,
  queries and named filters, counts (`groups`), ends of other objects, the objects of a room and
  of a park room, search and default views, views and their files (FUSE and wiki), `grep`, locks,
  WOPI, every write in an order (update, attach, detach, content, texts, delete, freeze, place,
  remove, move, hold, a link to it or a part under it: `object.not_found`), events of named filters, and `may` (`false` for every art). A
  caller who holds `hide` on other types or in other rooms only is such a caller too.
* **A caller who may hide the object** reads it by id always: object, content, texts, versions,
  default views, the batch read, and an object reached in a view by its path. Lists, queries,
  counts, ends, room listings, search and events leave it out unless the request carries
  `?hidden=true` (or `hidden=1`); then they take in the hidden objects the caller may hide. List
  entries do not say which of them are hidden: query with `_hidden = true` (together with
  `?hidden=true`), or read the object by id, where it carries `hidden`.
* `?hidden=true` acts on any request, module operations included. A module's carrier reached
  with `impersonate` lists hidden objects only when the caller holds `hide` and asked for them,
  and then only of the types the caller may hide; to read a hidden object at all, the carrier
  needs `hide` itself.
* Module hooks `{ type, on: "hide" | "unhide", phase?, op }` run for the operation, for the object
  it names (not for its parts), also when the object was hidden already (see
  [modules](modules.md)).
* Events: hiding writes no `leave`, since a subscriber who may not see the hidden object would
  not get it; its events are left out from then on. Showing an object again writes an `enter`
  for it and for each part that becomes visible with it, in every event-carrying filter it
  belongs to, so event-driven workers see it again.
* A tenant without hidden objects pays nothing: neither lists nor reads by id ask, until an object
  is hidden. While it has hidden objects, a read by id asks once more, and a list builds the set
  of hidden objects (parts of hidden wholes included) and probes it as a hash per row, once for
  each branch of the query (a search has one per branch and configuration). The set is held in
  memory, not limited by `work_mem`: roughly 300 bytes per hidden object and branch.

### Derived texts

A text type is content unless its type declares it derived (`@derivedTexts`, `"derived": true` per
text type in `GET /v1/catalog`). A derived text (a rendering, OCR) is written with the art
`derive`, also on a frozen object; on an object that is not frozen, `write` suffices as well
(**open question:** whether `derive` will be required there too is not settled yet).
`derive` allows nothing else, not even reading: without read the object does not exist for the
caller (`object.not_found`). Each change of a derived text is a version with its account, as any
text. Read at an earlier version (`?at=`), an object lists its derived texts as they are now.

### Deleting, freezing and moving a whole

Deleting or freezing a whole object (`delete`, `freeze`) is a right at the object's rooms, and
placing, removing and moving it (`place`, `remove`, `move`) a right at the room it goes into or
leaves. This is a transition rule until profiles name no types for it (a later release):

* The caller needs `delete` (`freeze`) in one of the object's rooms (every live placement, its
  own ones and those through its whole or a placement rule, as before) on `*`, or on one
  **original type**: an explicit type the object has carried without a break since its creation
  (its type from the object's first version on, never detached) and that the caller may read.
  `place` and `remove` are needed in the room the object goes into or leaves, on `*` or on one
  original type the caller may read; a placement rule asks the same of its module's carrier.
  In the order that creates an object, every explicit type it carries is original (facets and
  failure types still never count). For the caller of that order the type also counts as
  readable, `create` on it in the target room serves as `place` on it, and taking the object
  out of a room needs no `remove`; a block on `remove` there on any type of the object, implied
  ones and supertypes included, still stops it (`rights.denied`). A rule's carrier has none of
  these three: it must read the type and needs `place` or `remove` on it; blocks stop it too.
  An object created in an [explicit transaction](transactions.md) has its first version at the
  end of the transaction, also in its later requests: the types it carries then are original.
  All its types date from that one version, so a type detached and attached again inside that
  transaction is not told apart: every explicit type the object carries when the transaction
  ends is original. What the creating order gives its caller beyond that (the type readable,
  `create` as `place`, no `remove`) holds in the request that creates the object and in the
  request that ends the transaction, not in the requests between: there the caller needs
  `place` or `remove` on a type it reads.
  A type brought along at creation (`@brings`) and attached explicitly later counts, as it was
  never gone; one that went with the type that brought it and came back is a later type
  (outside the transaction that created the object, see above).
  A refusal (`rights.denied`) names in `params.type` only a type the caller reads at the object
  (its part or a supertype's part is readable), also for an object created in the same order,
  and never a type of a module inactive in the tenant; else `*`.
* A type attached later never counts: the right on it detaches that type, nothing more. So nobody
  gains the right to delete or move an object by attaching a type of their own to it first.
  Facets (`@requires`, `@requiresAll`, `@imprintsOn`) and failure types never count either, also
  when the object carries them from the start.
* The rights on the other types are not needed: they go with the whole, and so do the parts. A
  placement rule of one module therefore files an object that another module gave a type of its
  own later (a task on an accounting draft). A block on any type of the object or a part still
  stops a delete or freeze, a block on any type of the object a placement, `@noFreeze` still
  refuses a freeze (409 `object.no_freeze`), and locks of others still count (see
  [Delete locks](#delete-locks)). Park rooms, managed objects and the other checks of placing stay
  as they are.
* The `delete` hooks of all types of the object (subtypes included, a hook at a supertype runs for
  its subtypes) run as before; parts that go with their whole run none of their own. A module that
  must protect a part it attached (open work, bookkeeping) refuses in its `delete` hook. Placing,
  removing and moving run no hooks, as before (the filter hooks of an order that also writes the
  object still run); a module whose type must not move along with the object holds a lock on it
  while that matters: a lock of someone else refuses a placement as it refuses a write.
* Detaching one type (`detach`) needs `delete` on that type, as before.
* The same rule answers `_may.delete` and `_may.freeze`, `may(id, "delete")`,
  `may(id, "freeze")` and `may(id, "remove")` from module code, and
  `GET /v1/objects/{id}/blockers`. `may(id, "delete@<type>")` still answers for that one type
  (detaching it), `may(id, "remove@<type>")` for the right on that one type.

Groups, memberships and assignments end with `grant` as before. Writing (`PATCH`, `update`)
checks only the types whose attributes it changes; `_may.write` keeps asking every explicit type,
`_may.writeTypes` tells them one by one.

### Delete locks

`POST /v1/locks {"objects": [...], "mode": "delete"}` keeps others from deleting the objects and
their parts. Whoever reads an object may take one; several holders may hold one at once, beside
read and write locks of others, and an object under a delete lock still counts as free for locks
by filter. A `delete` of the object, of a whole it is a part of, or of a room, group or account
whose deletion would end it (a locked group, membership or assignment; an object in the personal
room of a deleted account), by someone else is refused with 409 `lock.held` (`params.holders`);
the holder's own delete releases the holder's delete lock. Expiry, refresh, release and breaking
work as for every lock. An open transaction holds what it only links to with a delete lock of its
own (see [transactions](transactions.md#locks)); that one also stops the owner outside the
transaction and detaching a type a pending link needs, and it ends only with the transaction.

## Writing through views

Every write is one order: rights, required attributes and checks apply, all or nothing.
Writable are the content of an object, its texts and the attribute values in the front matter
of its index; the reserved fields and the body (references) are not writable through the index
(`index.reserved_field`, `index.body_readonly`; references are changed with orders). A file
copied into a folder with `dropType` creates an object; required text attributes named
`filename`, `name` or `title` take the file name. `sed -i` on files of the tree (tools) runs on
the server as one order over all files.

## Tokens

A token belongs to an account; the server stores only its hash. Tokens and invitations are objects
(`base:Token`, `base:Invitation`, [types](types.md#tokens-and-invitations)) that only the kernel
writes, through its routes; each carries the hash of its secret, never the secret, so a tenant
restored whole under its id lets its tokens in again. An order that creates or changes one answers
`409 base.managed`. Issuing, revoking and redeeming tokens, devices and invitations wait for the
tenant's write turn like orders and can answer `409 tenant.busy` or `409 order.retry`; repeat the
request. Without `account`, a caller
issues a token for itself; it needs no right and never expires later than the token of the
request. A token for another account needs the right to grant rights. `ttl` is in days
(default 90, at most 365). Tokens created on the command line expire as well:
`i3cm-server create-token <tenant> <login> [--ttl <days>] [--label <label>]` (default 90, at most 365); the first
token printed by `init-tenant` is a start key valid for one day. `GET /v1/tokens` lists the caller's tokens, or all tokens of the
tenant with the right to grant rights (`?account=` filters). The list holds the device tokens of
signed-in people too: `kind` is `bearer` for a token and `device` for a browser's cookie (label: the
device name), and `operator` for an operator session ([operator tenant](#operator-tenant-and-operator-sessions)). A token issued by a request
signed in through the device cookie, or by a token that was, never opens an operator route; otherwise
it is an ordinary token. Tokens issued before 0.12.3 carry no such mark and count as the person's
own. `DELETE /v1/tokens/{id}` revokes a token at once; revoking it again answers the same
(idempotent). A token unused for 90 days lapses (`auth.unused_token`). The tokens of a deactivated
(`deactivated: true` on the account) or deleted account are refused (`auth.account_inactive`); after
reactivation they work again. Each entry of `GET /v1/tokens` carries `current`: `true` for the token
(or device) the listing request came with, `false` for the others.

**A module's carrier never signs in.** The account a module acts as (its carrier, `module_carrier`)
gets no token, device or invitation: `POST /v1/tokens` for it, a device invitation for it
(`POST /v1/invitations`), the command line (`create-token`, `invite`) and every other way a token or
invitation is made refuse it with `token.carrier_refused` (403). It acts only through its module's
code. The sign-in refuses any token or session of a carrier as an unknown token
(`auth.invalid_token`, 401), so one issued by an earlier version keeps no way in. Such tokens are
also revoked whenever the server, or a command of `i3cm-server` that opens the database, starts
(the log names how many, `tokens of modules' carriers revoked at start`; one transaction per
tenant, `function` `carrierTokens`) and by a restore. A carrier gets no office session either
(`wopi.person_only`, 403, see [Online office](#online-office-wopi)); one it holds from an earlier
version is ended at the same start.

**Personal tool tokens.** A person issues a token for a tool of their own (an editor plugin, a
command line helper, an assistant on their machine) with `POST /v1/tokens`
`{"purpose": "personal-tool", "label": "editor plugin", "ttl": 30}`, from a browser session or with
another token of theirs. Check for the feature `personal-tool-tokens` in `GET /v1/version` first.
It is issued only for the caller itself and only to a person (not an agent, drone or carrier):
another `purpose`, an `account` other than the caller or a caller that is no person answer
`token.bad_purpose` (400; `params`: `purpose` as sent, `reason` `unknown`, `another account` or
`not a person`, `allowed` `personal-tool`). It lives at most 90 days (default 90; more:
`token.bad_ttl`, with `maxDays`) and never longer than the token of the request; issued from a
browser session, never longer than that browser's device cookie. A tool reads its end from
`expiresAt` in the answer. Without `label` it is labelled `personal tool`. No other token takes a
label, and no device a name, that starts with `personal tool`, compared without regard to case and
with leading blanks ignored (`token.bad_label` with `reason: reserved`, `device.bad_name`, 400).

`GET /v1/tokens` shows it with `"purpose": "personal-tool"` (other tokens carry no `purpose`); the
tool finds its own entry by `"current": true` and revokes itself with `DELETE /v1/tokens/{that id}`.
Every transaction written with it names it `personal tool` in `txn.token_label`
(`personal tool: <label>` when it has a label of its own).

It acts as the person: every route not named below works as with any other token of the person
(reads, orders, module operations, `humanOnly` ones included, uploads with
`POST /v1/upload-tokens`, `POST /v1/tickets/release`, `GET /v1/tokens`). A token issued from a
browser session carries the mark of one (`fromSession`): then, as for every such token, module
operations that make an agent account or its code answer `agent.token_required`.

It issues nothing and revokes nothing but itself: `POST /v1/tokens`, `POST /v1/invitations`,
`POST /v1/agent-invitations` (and `…/renew`, `…/reactivate`), `POST /v1/drones`,
`POST /v1/drones/{id}/rotate-token`, opening an operator session (`POST /v1/operator/session`) and
the operator routes that create tenants, claims, hosts or host accounts
(`POST /v1/operator/tenants`, `…/tenants/{id}/claim`, `POST /v1/operator/hosts`,
`…/hosts/{id}/account`) answer `token.tool_cannot_issue` (403), as do revoking another token
(`DELETE /v1/tokens/{id}`), a device (`DELETE /v1/devices/{id}`), an invitation
(`DELETE /v1/invitations/{id}`) or an invited agent with its tokens
(`DELETE /v1/agent-invitations/{id}`). Inside a module operation the request started (also after
`impersonate`), the host functions `issue-redeem-code` and `revoke-tokens` answer
`token.tool_cannot_issue`; `create-agent-account`, `activate-account` and `deactivate-account`
stay allowed. A schedule run with `POST /v1/modules/{name}/schedules/{op}/run` (development
tenants) runs as the module, not as the request, and is not limited by the token. The kernel
checks all this in the route guard and again where it issues or revokes.

Revoking it ends neither the upload tokens nor the WOPI sessions made with it: an upload token is
checked without the database and runs out on its own (at most `I3CM_UPLOAD_TOKEN_MAX_AGE`, default
one hour); a WOPI session is bound to the account and the file, not to the token, and ends at its
own end. The kernel serves no confirmation page for issuing one; a frame that offers one sends this
request from the person's browser session.

**Every transaction names its token.** A writing order (and every audit line the operator routes
and the controller of a host write) records the token the request came with in its transaction:
`txn.token_id` and `txn.token_label`, the label as it was then; an audit line in `txn_audit` names
them through its transaction (`txn_audit.txn`). The kernel's own work (schedules, module syncs,
generators) and the command line name none (the command line writes its own audit lines with the
tool `cli:<user>`, see the operator documentation). So a step taken with a controller's start
token is told apart from one the same person took in the browser. A personal tool's token is named
`personal tool` (or `personal tool: <label>`). Transactions written before
0.12.4 name no token.

**The last administrator is protected.** An order, or the end of an assignment, that would leave the
tenant without an active account able to grant rights at the root room is refused with 409
`tenant.last_admin` (deleting, deactivating or detaching that account, deleting or unlinking its group
or membership, ending the profile assignment or adding one with `block` rights). A deactivated
account cannot act through module code either (impersonation, schedules). Add another administrator first.

## Signing in people

People have no passwords. An administrator invites a person, the person opens the link once, and the
browser gets a token of its own for that device, kept as a cookie the page cannot read.

- `POST /v1/invitations {"account"?, "ttl"?}` invites the caller (another device; no right needed) or,
  with the right to grant rights at the root room, another account. Only active person accounts
  (`base:PersonAccount`) are invited; agents and drones get tokens (`invitation.not_human`), a
  deactivated or deleted account is refused with `invitation.inactive`. A
  self-invitation, and the device it yields, never outlive the token or device it was made with. The
  answer carries `secret` and `link` (`<I3CM_PUBLIC_URL>/#invite=<secret>`) once; the server keeps only a hash.
  The secret sits in the fragment, so it reaches no server or proxy log.
- `GET /v1/invitations` lists the caller's invitations (an administrator: all of the tenant) with
  `state` (`open`, `used`, `revoked`, `expired`), never the secret; `DELETE /v1/invitations/{id}`
  revokes an open one.
- <a id="invitation-peek"></a>`POST /v1/invitations/peek {"secret"}` (kernel feature
  `invitation-peek`) needs no token but the header `X-I3cm-Request: 1` and says whom an open device
  invitation signs in, without redeeming it: `{"account", "displayName", "tenant": {"id", "name"}}`
  (`displayName`: first and last name of the account's person, else its login). A user interface
  shows it and redeems only on a click, so a mail scanner that opens the link in a real browser
  uses nothing up. Every other secret (unknown, used, revoked, expired, an agent's invitation, one
  for an account that is deactivated, deleted or no person account) answers alike with 404
  `invitation.unknown`. A claim is not looked up and answers the same, though it redeems: a user
  interface offers redeeming without a name for a secret that does not begin with `inv_`. A tenant
  still syncing answers 503 `tenant.syncing`; the device limit shows only on redeeming
  (`device.too_many`). It counts against the same limit as redeeming (429
  `invitation.rate_limited`). Like redeeming, it works with a stale device cookie and for delegated
  accounts, and on a single-user installation only from this machine.
- `POST /v1/invitations/redeem {"secret", "deviceName"?, "replace"?}` needs no token but the header
  `X-I3cm-Request: 1`. It succeeds once (`invitation.used`, `invitation.expired`, `invitation.revoked`,
  `invitation.unknown` otherwise; of two concurrent attempts exactly one wins). A claim (a secret
  of `i3cm claim new` for a tenant the operator created, or any secret that does not begin with
  `inv_`) fails with 409 `claim.invalid` alike, whatever the reason. A browser that is
  signed in already gets 409 `invitation.session_active` until the request says `"replace": true`
  (no silent switch to another account). The answer sets the cookie `i3cm_device` (`HttpOnly`,
  `SameSite=Strict`, `Path=/v1`, `Secure`) and names account and device; the token is never in the body.
  On a single-user installation over local HTTP (`I3CM_PUBLIC_URL=http://localhost…`, feature
  `solo-http`) the cookie goes without `Secure`, and a sign-in by the cookie (and redeeming) counts
  only from this machine: `Host` must be `localhost`, `127.0.0.1` or `[::1]`, and the peer must be
  allowed (in `I3CM_SOLO_PEERS` when set; without it loopback outside a container and nothing inside
  one), else 403 `signin.not_local`. Redeeming is checked whatever else the request carries; other
  requests with a token do not depend on `Host`
  ([operator documentation](../operator/README.md#single-user-installation)).
- With the cookie, a request that changes something (sign-out included) must carry `X-I3cm-Request: 1`
  (`auth.request_header_missing` otherwise); reading requests and requests with a bearer token need no
  such header. The server sets no CORS headers: the cookie works on the server's own origin only.
- `GET /v1/devices` lists the caller's devices (`current` marks this one; an administrator: `?account=`,
  anyone else asking for another account gets 404 `rights.denied`),
  `DELETE /v1/devices/{id}` revokes one (one's own, or any as administrator). A device token lapses
  after 90 days without use and after one year at the latest.
- `POST /v1/session/signout` (with `X-I3cm-Request: 1`) removes the cookie in the browser and revokes the device, unless that
  would leave no administrator a way in: then `revoked` is false, `reason` is `tenant.last_admin`, and
  the device stays valid.

**The last administrator keeps a way in.** Revoking a device or a token (`DELETE /v1/devices/{id}`,
`DELETE /v1/tokens/{id}`) is refused with 409 `tenant.last_admin` when afterwards no active
administrator (no drone) would hold a valid token or device: not revoked, not expired, used within 90
days. An expired token or one of a deactivated account does not count, nor one of an account that is
no person or cannot grant rights on all types at the root room. Setting up the first administrator, or
one who lost every device, is always possible from the command line (`i3cm-server invite`).

## Agents a person invites

A person can invite agents of their own (a coding agent, an assistant) and hand them a **copy of
their own rights**. This is the person's own route; an agent that works for a team gets an account
and assignments from a tenant administrator instead, and none of the person's rights.

Inviting needs the profile `base:agentInviter` (assigned at the root, to person accounts only;
`grant.reserved` for any other holder or room). The invitation creates, in one order of the person:
an agent account (`base:AgentAccount`, login `agent:<random>`, `purpose` the label, `sponsor` the
person), its record `base:Delegation` (`mode`, `state`, `label`, `person`, `agent`), and the copy.
Account and record lie in the park room of `base`; only the kernel writes them (`base.managed`). An
agent account with such a record, in any state, is a **delegated account**.

**The copy** is taken at the moment of the invitation and does not follow the person afterwards: one
direct `base:Assignment` (`origin` `agentCopy`, author the person) for each pair (profile, room) that
acts for the person, through their own assignments and through groups and nested groups; the same
pair once (`profileRooms` when one source has it). Never copied: memberships, assignments in park
rooms and in the person's own room (also through a profile's fixed rooms), profiles meant for
people (`assign: "person"` declared on the profile or one it includes), assignments module code or
a rule made (`origin` `module:<m>` or `rule:<m>:<r>`, or older ones made in an order of module
code), and the exclusions below. In mode `read` every copied assignment carries the mask `read`;
in mode `own` everything else goes over, also `delete`, `freeze`, `place` and `remove`. A person
has at most 20 agents that are not revoked; an open invitation counts (`agent.limit`).

**Exclusions**, in both modes and for good, wherever an assignment came from: a delegated account never
acts with `grant`, the guardian role, `base:admin`, `base:operator`, `base:installer`,
`base:agentInviter`, `base:backupReader`, or any profile that carries `grant` itself or through a
profile it includes (such an assignment gives nothing at all). A block that acts for the person,
through their own assignments or a group, acts for their agents as well. Nobody adds a delegated
account to a group (`grant.reserved`). The module sync names, among its warnings, each agent whose
assignment gives nothing because its profile gained `grant` or became a guardian profile.

**Read mode.** The mask `read` on an assignment keeps of its profile's plus rights only `read`
(blocks stay). An agent invited read only runs only operations declared as data sources
(`rights.denied` otherwise, `reason: readOnlyAgent`), and an assignment for it needs the mask
(`409 agent.read_only`, also for a tenant administrator).

**What the agent does** with its token is an ordinary request, checked against its own rights; its
orders and their audit lines record the person (the column `on_behalf_of` of `txn` and
`txn_audit`; no route shows it yet). It never breaks a lock of someone else, takes a lock only
with the right the lock protects (`delete` for a delete lock, `write` otherwise; an agent invited
read only takes none), and gets an upload token only with a right to write or create somewhere
(never in read mode). Its orders create no assignment, group, membership or token, and end none
either (a block is an assignment too): a `delete`, `detach` or `unlink` of one, and a delete
whose cascade would end one (a room with an assignment in it, a group with its memberships, an
account with its assignments, or an account that still has a valid token), are refused; so is
moving a room (`move`, or ending or linking the parent of a room that exists), since the room
would leave the blocks of its old ancestors behind; other objects move as before. The agent's
own request gets `rights.denied` (`reason: delegated`), or `object.not_found` when the agent
cannot read the object it deletes. An unlink by end of an object the caller cannot read, a room
included, answers `object.not_found` before any other check, also for module code. Module code
acting for it, on the caller's handle or as a carrier (`impersonate`), also in a hook its write
fired at any depth, gets `grant.reserved` (`reason: delegated`; `type`: the type (`base:Assignment`,
`base:Group`, `base:GroupMembership`, `token`, `base:Room`), or for `unlink` the reference
(`base:Assignment.holder`, `base:GroupMembership.group`, `base:GroupMembership.member`); `id` as
well when a detach would take the type away as an implied one),
with `op_index` where an operation of an order is refused, whatever the carrier's own `grant`,
and the whole order is rolled back. `blockers()` asked by module code before such a delete
answers the same `grant.reserved` (with `reason` and `type`, without `op_index`: it runs no
operation of an order), and the order goes on. When the agent's detach
fires an `after` hook that lifts a block through the carrier, the agent's order answers 404
`grant.reserved` and its detach is undone. `revoke-tokens` of a module is refused the same way
(`type: token`). The same order of the person goes through. Module code may still switch an
agent account of the module off (`deactivate-account`): that only reduces access, and its
sponsor can reverse it. An operation
marked `humanOnly` refuses it (`operation.human_only`). A delegated account is refused with 404
`rights.denied` (`reason: delegated`), whatever its rights, at every route under these paths:
tokens, devices, invitations (redeeming excepted), agent invitations, assignments, drones, workers,
installations, generators, settings, the operator, hosts, deployments and backup (also routes
added there later), and every write to the registry; and at module activation (`POST /v1/modules/{m}/activate`) and typing
into a pane (`POST /v1/agents/{a}/pane/keys`).

| Request | Who | What |
|---|---|---|
| `POST /v1/agent-invitations {"label", "mode", "ttlMinutes"?, "tokenDays"?}` | holder of `base:agentInviter` | invites an agent; `mode` `own` or `read`; the invitation lives `ttlMinutes` (1–60, default 60), the agent's token `tokenDays` (1–365, default 90). The answer carries `id`, `account`, `secret` (once), `tenant`, `tenantId`, `expires`, `mode`, `label` and `url` (the instance, `I3CM_PUBLIC_URL` or the request's host; never the secret); `Cache-Control: no-store`; an `Idempotency-Key` is not honoured |
| `POST /v1/invitations/redeem {"secret"}` | the agent (no token, `X-I3cm-Request: 1`) | once: `{account, token, expires}` in the body (no cookie); the same answers as any invitation, and `invitation.inactive` while the person or the agent is deactivated |
| `GET /v1/agent-invitations?person=<id>`? | the person; with `person` a tenant administrator | their invitations (a tenant administrator names a person: theirs, `copyWider` measured against that person): `id`, `account`, `person`, `label`, `mode`, `state` (`open`, `redeemed`, `expired`, `revoked`), `delegation` (`active`, `revoked`, `personDeleted`), `createdAt`, `expires`, `redeemedAt`, `revokedAt`, `attemptsAfterUse` (redeem attempts after it was used), `lastUsed`, `tokenExpires`, `active`, `copyWider` and `wider` |
| `GET /v1/agent-invitations/{id}/assignments` | the person | `agent`, `mode`, `assignments` (`id`, `profile`, `room`, `profileRooms`, `origin`, `mask`), `wider` |
| `POST /v1/agent-invitations/{id}/assignments {"profile", "room"?, "profileRooms"?, "mask"?}` | the person, with `base:agentInviter` | adds a pair the person holds now with the same `profileRooms` (`rights.denied` otherwise), minus the exclusions and what is never copied (profiles for people, park rooms, the person's own room) and `profileRooms` away from the root: `grant.reserved`; no `grant` of their own needed |
| `DELETE /v1/agent-invitations/{id}/assignments/{a}` | the person | ends any assignment of the agent, also one an administrator made |
| `POST /v1/agent-invitations/{id}/renew {"tokenDays"?}` | the person, with `base:agentInviter` | every valid token of the agent ends at the latest current end plus `tokenDays` (default 90), at most 365 days from now; without a valid token (expired, revoked, or the invitation not yet redeemed) `409 agent.token_expired`: invite anew |
| `DELETE /v1/agent-invitations/{id}` | the person or a tenant administrator | revokes in one order: the invitation ends, the account is deactivated, its tokens are revoked, all its assignments end, the record says `revoked` |
| `POST /v1/agent-invitations/{id}/reactivate` | the person (with `base:agentInviter`) or a tenant administrator | switches a deactivated agent on again while the person is active and the record not revoked (`agent.sponsor_inactive`, `agent.inactive`) |

**`copyWider`** is true when the agent may do something the person may not do today (after the blocks
of both): the person lost a right after the invitation. `wider` lists the agent's assignments that
cause it; the person shortens the copy or leaves it. A new right of the person never reaches the
agent.

**The person's account.** Deactivating the person leaves their agents working, unless the order
confirms `"confirm": ["agents"]` (`I3cm-Confirm: agents` on `PATCH /v1/objects/{id}`, kernel feature
`agents-keep-running`): then the agents are deactivated with the person (their assignments stay;
reactivating the person does not reactivate them). Deleting the person leaves the agents
deactivated, ends their `agentCopy` assignments and sets the record to `personDeleted`; the record
and the agent keep naming the person. A person who loses `base:agentInviter` keeps their agents
working, but can no longer invite, renew or add (`rights.denied`); shortening and revoking stay.

**Assignments of a delegated account** are made and ended by its person (above), a tenant
administrator (`POST /v1/assignments`, with `"mask"` for a read agent; `DELETE /v1/assignments/{id}`)
and the kernel; anyone else, even with `grant`, gets `rights.denied`.

**The secret** is answered once and kept only as a hash. It never goes into an audit line, the
idempotency store, a URL or a log.

| Error | Status | When |
|---|---|---|
| `invitation.ttl` | 400 | `ttlMinutes` outside 1–60 or `tokenDays` outside 1–365 |
| `agent.bad_label` | 400 | a label empty or longer than 100 characters |
| `agent.bad_mode` | 400 | a mode other than `own` or `read` |
| `assignment.bad_mask` | 400 | a mask other than `read` |
| `agent.read_only` | 409 | an assignment without the mask for an agent invited read only |
| `agent.token_expired` | 409 | renewing an agent without a valid token |
| `agent.inactive` | 409 | the agent is deactivated (renew), or its record is revoked or `personDeleted` (add, reactivate) |
| `agent.sponsor_inactive` | 409 | reactivating while the person is deactivated or deleted (reactivating the person does not reactivate the agent) |
| `agent.limit` | 409 | inviting a 21st agent that is not revoked |
| `operation.human_only` | 409 | an agent account starts an operation marked `humanOnly` |
| `assignment.not_found` | 404 | ending an assignment the agent does not hold |
| `profile.unknown` | 400 | adding an unknown profile |
| `invitation.inactive` | 401 | redeeming while the person or the agent is deactivated |
| `invitation.used` | 401 | redeeming again (counted in `attemptsAfterUse`) |
| `rights.denied` | 404 | no `base:agentInviter` (invite, renew, add, also after losing it), not a person, someone else's invitation, a pair the person does not hold (or not with the same `profileRooms`), a delegated account at a refused route (`reason: delegated`), a read agent starting an operation that is no data source (`reason: readOnlyAgent`), a lock or upload token without the right for it, releasing a pickup ticket or upload session of another account, an assignment for a delegated account by anyone but its person or a tenant administrator, another person's list without being a tenant administrator |
| `grant.reserved` | 404 | an excluded profile (administration, guardian, `grant`, `assign: "person"`; also through an included profile), a park room or the person's own room (also as a fixed room of the profile), `profileRooms` away from the root (`reason` names which), a membership of a delegated account, module code acting for a delegated account (also in a hook its order fired) creating or ending an assignment, group, membership or token, or moving a room (`reason: delegated`) |

### Agent accounts of a module

A module can make agent accounts itself, for the person who asks, through its carrier
([module code](modules.md#agent-accounts-of-a-module),
[0040](../decisions/0040-modules-make-agent-accounts-for-the-person-who-asks.md)). Such an
account carries `origin` `module:<module>`, is no delegated account and has no
`base:Delegation` record; the person who asked is its `sponsor`. Its redemption codes are
`base:Invitation` objects (kind `agent`, mode `module`) and are redeemed like an agent invitation at
`POST /v1/invitations/redeem` (a bearer token of 90 days), but do not show in or count for
`/v1/agent-invitations`. Answers that carry a code go out with `Cache-Control: no-store`.
Deactivating or deleting the sponsor deactivates the sponsor's module agents. The kernel records
who switched such an account off (`deactivatedBy`: `module`, `sponsor` or `admin`; only the kernel
writes it): the module switches on only what it switched off, in a request of the sponsor; an
administrator switches on the rest with an ordinary update (`"deactivated": false`), but never while
the sponsor is inactive. Such an account never grants, has no guardian role, and a profile that
administers, grants, places, removes or blocks gives it nothing, also through a group. A person
sponsors at most 20 such accounts per module. Its assignments and memberships are made only by the
module's carrier and its sponsor. One exception, for assignments only: the carrier of another
module assigns one of that module's profiles, if the profile passes on no rights, the assignment
lies in a room of that module's own tree, and the account's sponsor started the operation with a
request of their own (a token not made in a browser session)
([0045](../decisions/0045-a-module-gives-another-modules-agent-a-profile-of-its-own.md)):

| Error | Status | When |
|---|---|---|
| `grant.agent_reserved` | 404 | an assignment or membership for an agent account of a module by anyone but the module's carrier or the sponsor (`reason: notSponsor`), or of a profile that administers (`admin`), carries the guardian role (`guardian`), or grants, places, removes or blocks, also through an included profile (`reserved`); another module's carrier assigning one of its own profiles that grants, also through an included profile (`profileGrants`), outside a room of its own tree (`foreignRoom`), or in an operation the sponsor did not start with a request of their own (`notSponsorRequest`) |
| `base.managed` | 409 | writing `origin` or `deactivatedBy` of an agent account (only the kernel sets them) |
| `agent.sponsor_inactive` | 409 | switching on an agent account of a module while its sponsor is inactive |
| `agent.token_required` | 403 | a module operation that makes an agent account or its code, asked through a browser session |
| `token.tool_cannot_issue` | 403 | `issue-redeem-code` or `revoke-tokens` in an operation a request with a personal tool's token started ([personal tool tokens](#tokens)) |
| `idempotency.secret_result` | 409 | repeating a module operation marked `secretResult` with the same `Idempotency-Key` |

**Command line.** Since a module page cannot start these operations, the person runs them with a
token of their own, for example with
`i3cm op <module> <operation> [--param KEY=VALUE]… [--json -|FILE] [--idempotency-key KEY]`.
It works for any module operation: it sends `POST /v1/modules/{module}/ops/{operation}` with the
stored token (the same one `i3cm showpane` and `i3cm sendkeys` use). A token made in a browser
session still answers `agent.token_required`. The parameters are a JSON object: each `--param`
sets one key, its value taken as JSON when it parses (`n=3`, `on=true`, `x=null`, `s="7"`,
`o={"a":1}`; quote them for the shell, as in `--param 's="7"'`) and as a string otherwise
(`name=helper`, also an integer too long for 64 bits); or
`--json -` reads the whole object from standard input, `--json FILE` from a file; `--json` and
`--param` exclude each other, and without either the object is empty. `--idempotency-key` is
sent as the header `Idempotency-Key` ([Idempotent requests](#idempotent-requests)). The answer
goes to standard output as indented JSON, and only there: the program never writes it to a file
or a log, and it has no option to do so, because an operation marked `secretResult` answers a
secret such as a redemption code. Redirect standard output only to a place where the secret may
be kept. An error the server answers goes to standard error as
`i3cm op: <description> (<status> <error_id>)`, for example `(403 agent.token_required)` or
`(404 module.unknown_operation)`; any other error (a wrong argument, no token, the server not
reachable) as `i3cm op: <message>`. The program exits with 2 in every case.

## Online office (WOPI)

An online office (Collabora Online, ONLYOFFICE, …) edits the content of an object over WOPI. The
operator switches it on with `I3CM_WOPI_DISCOVERY` and `I3CM_PUBLIC_URL`
([configuration](../operator/configuration.md)); otherwise the calls below answer 409
`wopi.not_configured`.

- `POST /v1/objects/{id}/wopi-session` with `{"mode": "view"}` or `{"mode": "edit"}` answers
  `access_token`, `access_token_ttl` (milliseconds since 1970), `wopiSrc` and `actionUrl`, the
  office's page for the file (from the office's discovery by the file's extension). `edit` falls
  back to the office's `view` page for formats it only shows; `view` falls back to `embedview` and
  then to the `edit` page, which a view pass opens read-only (every write of a view pass is
  refused). When the office opens no page for the extension the answer is `404 wopi.no_action` and
  no pass is issued. The browser posts the token to `actionUrl` into an iframe (the module `office`
  does that). Both modes need the right to read the content; an edit pass also needs the right to
  write it. A frozen object only ever gets a view pass: asked for `edit`, the answer has `"mode":
  "view"` and the office's view page, and CheckFileInfo answers `UserCanWrite: false`, `ReadOnly:
  true`. A caller who may read the content but not write it gets the same: asked for `edit`, a view
  pass with `"mode": "view"` (before 0.13: 404 `rights.denied`). A caller who cannot read the object
  gets 404 `object.not_found` in either mode, exactly as for an unknown id; only for an object the
  caller reads does the answer tell more: 400 `type.no_such_part` when it has no content, 404
  `rights.denied` when the caller may not read the content. Only a person's own account opens a
  session: an agent (one a person invited included), a drone or a module's carrier gets 403
  `wopi.person_only` in either mode, before the object is looked at; it reads and writes the
  content through the API. A person's personal tool token or browser session opens it as before.
  The answer always names the `mode` of the pass; a client offers editing only when it is `edit`. An edit pass issued before the object
  was frozen can no longer lock or save (`wopi.view_only`). Freezing waits for the office: while an
  office lock runs or an autosave buffer waits, `freeze` is refused with 409 `object.office_session`
  (take the buffer over or drop it first).
- `GET /v1/office` answers whether an office is set up, its origin and the extensions it opens per
  action: `{"configured": true, "origin": "https://office.example.com", "extensions": {"docx":
  ["edit", "view"], …}}` (`{"configured": false}` without one).
- **The pass has no rights of its own.** Every WOPI call checks the current rights of the account the
  pass was issued to; a withdrawn right or a deactivated account counts at once. A pass of an
  account that is not a person's (issued by an earlier version) answers 401 `wopi.bad_token`, and
  every start ends such passes (the log names how many, `office sessions of accounts that are not
  persons ended at start`, field `ended`). A lock such a pass held is not released; it runs out
  (at most 30 minutes), and content writes may answer 409 `lock.held` until then. A pass for
  another file answers 401, an expired one 401 `wopi.session_expired`. A `view` pass refuses every writing
  call (Lock, Unlock, RefreshLock, UnlockAndRelock, PutFile), also for someone who may write. The
  token is stored as a hash only and never logged (the shipped nginx configuration logs `/wopi/`
  without its query). The browser is outside that: Chromium writes the whole address of a refused
  WebSocket connection into its console, for Collabora with the `access_token`, so browser test
  logs that record the console must be handled like secrets
  ([office.md](../operator/office.md#automated-browser-tests)).
- `/wopi/files/{id}`: CheckFileInfo (`GET`), GetFile (`GET …/contents`), PutFile (`POST …/contents`),
  and with `X-WOPI-Override` LOCK (with `X-WOPI-OldLock`: UnlockAndRelock, atomic), UNLOCK,
  REFRESH_LOCK, GET_LOCK. PutRelativeFile answers 501 (`UserCanNotWriteRelative`).
  `X-WOPI-ItemVersion` is the object's `_version`.
- **Locks.** A WOPI lock is a lock (`GET /v1/locks`) with `scope: "content"` over the object and its
  parts: while it runs, writing the content through the API answers `lock.held`, the object and its
  parts cannot be deleted or moved (also not by linking them as a part elsewhere), and the type that
  carries the content cannot be detached;
  attributes stay writable. Any edit pass of the same file with the matching lock id and the right to
  write may use, refresh or release it, whoever set it (co-editing). A lock of the API (`scope:
  "all"`) refuses WOPI locks and saves (409). Another lock id answers 409 with the current one in
  `X-WOPI-Lock`; PutFile on an unlocked file that is not empty answers 409 with an empty `X-WOPI-Lock`.
- **Versions.** A save writes one version through an order (content hooks of module code run);
  unchanged bytes write none. An autosave (`X-COOL-WOPI-IsAutosave: true` without `IsExitSave`)
  writes no version: it replaces the object's autosave buffer (the header is read as
  `X-COOL-WOPI-…` or `X-LOOL-WOPI-…`; ONLYOFFICE's periodic save sends
  `X-LOOL-WOPI-IsAutosave: true` and therefore fills the buffer too). A regular save drops the
  buffer. When the lock ends (Unlock, or its lease expires: checked every minute), a buffer
  written under that lock that differs from the stored content becomes the new version, as with
  the adopt below. The version is by the account that wrote the buffer when it is still active and
  may write the content; otherwise by the account that unlocks (at expiry the buffer then stays).
  The order checks under the object's lock that the buffer is still the same, the object
  unchanged since and, at expiry, no new lock running: a save or a lock that comes first wins and
  nothing is taken. A buffer of an earlier lock is not taken; tenants not yet synced to the
  container's catalog are taken by a later sweep. If the order fails (rights withdrawn, a hook
  refuses), the lock still ends and the buffer stays (logged at most once an hour per object).
  There is one buffer per object: an autosave of a co-editing session replaces it.
  `GET /v1/objects/{id}/wopi-buffer` (right to write) returns the buffer's bytes while the
  lock runs and for 7 days after the buffer's last write, with `X-I3cm-Buffer-Updated` (UTC) and
  `X-I3cm-Buffer-Locked` (`true` while the lock runs); 404 `wopi.no_buffer` without one. After
  the 7 days the server removes the buffer; the collector then removes its bytes. When a
  buffer was not taken at the end of its lock, or the closing save was refused,
  `POST …/wopi-buffer/adopt` makes the buffer the new version (an order like any save) and
  `DELETE` discards it; both answer 409 `lock.held` while the lock runs.
- **Conflicts.** A PutFile whose `X-COOL-WOPI-Timestamp` (or `X-LOOL-WOPI-Timestamp`) differs from the
  `LastModifiedTime` of the stored content answers 409 with `{"COOLStatusCode": 1010}`.
- **Proof keys.** Every call must carry the office's proof (`X-WOPI-Proof`, `X-WOPI-ProofOld`,
  `X-WOPI-TimeStamp`, at most 20 minutes old), checked against `I3CM_PUBLIC_URL`, with the current and
  the previous key of the discovery. A call without a valid proof answers 500 and is logged.

## Save conflicts

A regular save (not an autosave; an exit save counts as regular) of an office edit pass that the kernel refuses is kept as a
save conflict ([office.md](../operator/office.md#refused-saves-are-kept)): a read-only object
of the kernel types `base:SavedDocument` (the bytes as its content) and `base:SaveConflict`
(why) in the person's own room, one per account, document and pass; a later refused save of
the pass becomes a new version of it. The reason is the first that holds of `unreadable`,
`denied`, `frozen`, `lock_lost`, `outdated` and `hook`. The office gets its usual answer with
`X-I3cm-Save-Conflict: <id>`. Autosaves and view passes keep nothing. Saves of a person at the limit
keep nothing but get the new answers (a hook refusal: 500
`wopi.save_refused`). For every save a lost lock is now answered before an outdated state (409
with `X-WOPI-Lock` instead of 1010). Only the kernel creates, changes or ends a case; the person reads it
and its earlier versions and ends it with one of the routes below. No hook of module code runs
on the two types: the module check refuses a hook or filter hook on them
(`hook.save_conflict`) and a type that imprints on them (`type.imprints_on_save_conflict`).

- `GET /v1/save-conflicts`: the caller's open cases, newest first: `{"cases": [{"id",
  "version", "original", "originalName", "reason", "reasonText", "text", "source", "savedAt",
  "versionAtOpen", "versionAtSave", "size", "mediaType", "filename"}], "next"}`. `reasonText` is
  the reason as a sentence in the caller's language (`Accept-Language`, else English), from the
  catalog's texts `base-SaveConflict-reason-<reason>`, null if the catalog has none; `text` is what the refusal said. Parameters:
  `original` (only the cases of that document), `since` (saved at or after this point in time,
  RFC 3339), `limit` (1 to 500, default 100) and `after` (the `next` of the previous page; null
  at the end). `original` is an id, no reference: the case neither protects the document nor
  tells whether the person may still read it.
- `POST /v1/save-conflicts/{id}/accept` with `{"expectVersion": <the original's version the
  person saw>}`: one order of the person writes the case's bytes as the original's new version
  (rights, locks, freezing and content hooks as for any save; `I3cm-Lock` presents the person's
  own lock), and the case ends in the same transaction. A case kept from a pass issued before
  0.13.0-beta.4 has no media type and file name; the original keeps its own. Answers `{"id",
  "original", "txn"}`; a refusal (`version.changed`, `lock.held`, `rights.denied`,
  `object.not_found`, …) leaves the case open.
- `POST /v1/save-conflicts/{id}/keep` with `{"room": "<id>", "types": ["ns:Type"] | {"ns:Type":
  {values}}, "name"?: "..."}`: one order of the person creates a new object in `room` with these
  types and the case's bytes, file name and media type; `name` (else the name of the original
  the person saw) fills the text attribute `name` of the first type, in alphabetical order, that
  has one and whose `name` the body leaves out. The person's `create` right, the hooks of the types' modules and the
  room's rules apply; the person's own room refuses it (`personal.type_not_allowed`). Answers
  `{"id", "created", "txn"}`; a refusal leaves the case open.
- `POST /v1/save-conflicts/{id}/discard`: the case ends. Answers `{"id", "txn"}`.

Deleting an account with open cases is refused with 409 `account.open_save_conflicts` (to a
caller who may delete the account; anyone else gets the error of the right) unless the order
confirms it: `"confirm": ["save-conflicts"]`, or on `DELETE /v1/objects/{id}` the header
`I3cm-Confirm: save-conflicts`. Its params name up to 100 cases (`id`, `account`, `reason`,
`savedAt`, `size`, and `original` when the caller may read it) and their `total`. The limits of
open cases per person are in [Limits](#limits).

| Error | Status | When |
|---|---|---|
| `saveconflict.not_found` | 404 | no open case of the caller with this id (also another person's case) |
| `saveconflict.expect_version_required` | 400 | `accept` without `expectVersion` |
| `saveconflict.no_content_type` | 400 | `keep` without types, or none of them (with what they imply) holds content |
| `saveconflict.kernel_only` | 409 | an order or `keep` creates, attaches, changes or detaches a type of a case |
| `saveconflict.use_discard` | 409 | an order deletes an open case |
| `saveconflict.bad_limit` | 400 | `limit` outside 1 to 500 |
| `saveconflict.bad_since` | 400 | `since` is no point in time (RFC 3339) |
| `saveconflict.bad_after` | 400 | `after` names no case of the caller |
| `account.open_save_conflicts` | 409 | deleting an account with open cases without the confirmation |

## Modules

| Method and path | Purpose |
|---|---|
| `GET /v1/modules` | Installed modules: requires, mandatory, developmentOnly, active in the tenant, operations; `ui` (entry of the browser code, `<ns>.js`) and, with it, `i18n` (the module's texts); `template` (true when the module brings a template file `modules/<name>.html`; the web interface asks for the file only then); `loaded` and `trusted` (false, on an instance that allows unsigned packages, for a module whose package is not signed by a trusted key). A module installed but not loaded is listed with `"loaded": false` and `loadError` (`error_id`: `profile.guardian_not_allowed`, `module.untrusted`, `module.bad_part`, `module.kernel_too_old`, `module.kernel_feature_missing`, `module.code_mismatch`, `module.code_invalid`; `hint` for tenant administrators only). `stale` is `{error_id: "module.stale", description, hint}` when the container answering runs an older module state than a live container started later: it serves the tenant as that one left it and changes no profiles (during a rolling deploy), else null |
| `GET /v1/ui/modules/{path}` | Files of the installed modules' UI, without a token: templates `<ns>.html`, browser code `<ns>/….js` (from the packages), icons `<ns>/icons/<file>.svg` (from the catalog, the base's too, with a `Content-Security-Policy` that lets nothing run), of loaded modules only and, for a module loaded from a checked package or bundle, only while the file is unchanged; 404 `ui.not_found` otherwise |
| `GET /v1/modules` (versions) | Each module also carries `version` and `sha256` of the package this container loaded (version from the installation history); when another package was installed after it (a container with its own modules volume), `latest` holds that one's `version` and `sha256`, otherwise `null`; a module loaded from the image's bundle (also one that replaced a package installed earlier) or without a package carries the version it declares (`module.version`, `null` if it names none; `base` the kernel's) and no `sha256`; `"bundled": true` when it was loaded byte for byte from the image's bundle |
| `POST /v1/modules/{name}/activate` | Activate a module in the tenant (needs `grant` at the root); `?dry_run=true` runs the same checks and computes the same answer (with `"dry_run": true`), then rolls back: nothing of the module is created, and an activation that would fail fails with the same error. A dry run does not run the module's `activate` hooks (module code may reach beyond the order), so a hook that would refuse is not seen in it. Where an `activate` hook answered a `report` (feature `hook-report`), the answer carries `hookReport`: `{"hook": "activate", "from": null, "to": "<version>", "report": …}`, absent otherwise and in a dry run ([hook reports](modules.md#hook-reports)) |
| `POST /v1/modules/{name}/schedules/{op}/run` | Run a declared schedule once now, in a development tenant only (`module.development_only` elsewhere), for tenant administrators only (`rights.denied` otherwise). It runs as the scheduler would, as the module's first carrier, with the parameters `scheduled` (now) and `onDemand: true`; a deactivated carrier does not run, and a run of the same schedule in progress answers `module.schedule_running` (409). The audit trail records who asked as an account (action `schedule_run`). Answer: `{"result": ..., "identity": "<carrier>"}` |
| `POST /v1/modules/{name}/ops/{op}` | Run an operation of the module as one order; body: JSON params. A `_context` in the params is dropped: the key is the kernel's, set only for a function run at its node ([Functions of a node](#functions-of-a-node)). A module whose last sync failed in the tenant, or whose lifecycle hooks have not run for its installed version there (a failed upgrade, a server without module code), answers `module.upgrade_pending` (409), as do its schedules, orders that would run its hooks and calls to it from other modules, until a sync succeeds. An operation declared `hookOnly` answers `module.hook_only` (400): only the module's hooks run it ([modules](modules.md#module-code-webassembly)). An operation declared `directOnly` runs only here, at a function of a node and at the pane routes, never from module code, a hook, a schedule or a generator (`operation.direct_only`, 409); one declared `humanOnly` also only for a person (`operation.human_only`, 409, for agents, drones and module carriers). The module list does not show these flags. The two operations a module names in its `pane` declaration run only from the [pane routes](#panes-of-agents) (`operation.pane_only`, 409, here). With `?transaction=<id>` the operation runs as a request of that explicit transaction of the caller: what it writes is pending until the caller ends it, and an operation that fails aborts the transaction unless the error is a temporary conflict ([transactions](transactions.md#what-can-join)) |
| `GET /v1/modules` (settings, colors) | Each module also carries `color`, `settingsType` and `configType`. `color` is `{"start": n}`, the number the module starts at in the color scheme, when it declares `color`, and `null` when it declares none (it then starts at 0; before 0.12.7 such a module showed `{"start": 0}`). `settingsType` and `configType` are its subtypes of `base:PersonSettings` and `base:ModuleConfig`, or null |
| `GET /v1/modules/{name}/config` | The module's configuration in the tenant ([below](#configuration-of-a-module)) |
| `GET /v1/modules/{name}/sources` | The module's sources (`{module, files: [{path, text}]}`, paths `i3cm/...`) if its package carries them; for modules active in the tenant, in a development tenant for every installed module |

With module code loaded (`--modules-dir`), every write runs the hooks of the modules around each
operation: `POST /v1/orders`, the single-operation shortcuts (`POST`/`PATCH`/`DELETE /v1/objects…`,
`/v1/references…`), writes to files of aspects (FUSE, `PUT /v1/aspects/{a}/file`, drops) and the tools.
Writes of content and texts (`content`, `text`, `PUT …/content`, `PUT …/texts/…`, files written
through views) run the hooks `on: "content"` and `on: "text"`; filter hooks run at the end of every
order (see [modules](modules.md)). Errors from module code come back with the module's error id and
the status it set (400, 404, 409 or 422; 400 otherwise); kernel errors module code passes on keep
their status.

### Settings of a person

A module may declare settings each person makes for themselves: one subtype of
`base:PersonSettings` ([types](types.md#settings-and-configuration)). A person's settings are an
ordinary object of that type, one per module, in the person's personal room: a room outside the
tree under the root, made by the person's first `PUT /v1/settings/{module}` or the first refused
save the kernel keeps for them, where the kernel assigns the person `base:self` (`read`, `write`,
`create`, `history` on the settings of every module; `read` and `history` on `base:SavedDocument`
and `read` on `base:SaveConflict`, the person's [save conflicts](#save-conflicts)). The person reads and writes the object like any other (`GET /v1/objects/{id}`, orders,
`GET /v1/types/{type}/objects`, views, `grep`, the mount); the routes below are shorthands. An
order creates settings only in a personal room that exists already (its id is `room` in
`GET /v1/settings`).

| Method and path | Purpose |
|---|---|
| `GET /v1/settings` | the caller's settings of every active module that declares some: `[{"module", "type", "id", "version", "values", "room"?}]`; before the first write `id` is null, `version` 0 and `values` the defaults of the type (types declare none: `{}`); `room` once the caller's personal room exists |
| `GET /v1/settings/{module}` | one of them |
| `PUT /v1/settings/{module}` | `{"values": {…}, "expectVersion"?: n}`: one order of the caller, with the module's hooks, in one transaction. It makes the personal room and the object when they are missing, or updates the object; answers like `GET`. `values` are checked like an `update` against the type: attributes not named keep their values, `null` clears one. There is no delete: the object lasts as long as the account. `expectVersion` is the `version` read (0 before the first write) |

A refused `PUT` leaves nothing behind, a personal room it would have made included. The writes of
one person's settings take turns: of two first writes at once, the second updates the object the
first made, or answers `version.changed` when it gave `expectVersion: 0`.

Errors: `settings.no_type` (404: the module is unknown, not active or declares no settings),
`settings.not_person` (409: the caller is an agent or a drone; they have no settings),
`version.changed` (409: `expectVersion` does not match), and those of an `update` (values that do
not fit the type, a hook refusing). In orders of the person: a second object of the same type in
the room is `settings.exists` (409), any other type there `personal.type_not_allowed` (409), an
assignment there `grant.reserved`, and `place`, `move`, a room `move` or a part-of link across the
room's boundary `room.park_boundary`. Settings created or attached outside the person's own room
are refused with `settings.not_personal` (409), also for the administrator. Anyone else writing in
the personal room gets `rights.denied` and learns nothing about the room.

Nobody else reaches the settings through the kernel: not another person, not the tenant
administrator or the guardian role, not a right at the root, not the look into park rooms
(`GET /v1/park/{module}/objects`), not module code acting as its carrier. Nor does a block at the
root take them from the person: unlike park rooms, the personal room is not covered by it. Module
code sees a person's settings only of its own module: a handle of module code reads the settings
of the person whose order it runs in for its own module only, and hooks of a module do not run on
the settings of other modules (neither type hooks nor filter hooks). That leaves out the settings
only: an object that carried other types as well (none can be made any more; one from an earlier
version keeps them) would still run the hooks of their modules.

Values follow the limits of any attribute of the type; there is one settings object per person
and module. The settings end with the account: deleting it (also as a part of another object)
deletes the personal room and the settings; purging the account removes them for good (see the
[operator](../operator/tokens-backup-fuse.md#backups)). When a module is deactivated or drops its
type, the objects stay. The operator reads them in the database; secrets do not belong in
settings.

### Configuration of a module

A module may declare its configuration in the tenant: one subtype of `base:ModuleConfig`. The
tenant holds at most one live object of it: a second one is `config.exists` (409), also when two
orders create one at the same time (one of them gets through). The module decides where the object
lies (a room it declares under the root, not its park room); it is created by the module (an
`activate` hook) or at the first write, never by the kernel. As it lies in the tree, tenant
administrators (the guardian role) and rights at the root reach it as well; the module's profiles
add who else reads or writes it. `colorScheme` links the color scheme chosen for the module; the
kernel does not check what it points to (a module checks it in a hook), and the link protects its
target: it is not deleted while the configuration names it (`object.referenced`, see
[References, rights and deletion](#references-rights-and-deletion)).

`GET /v1/modules/{module}/config` answers the object (as `GET /v1/objects/{id}`) for a caller who
may read it, `404 object.not_found` for everyone else and when there is none, and
`404 config.no_type` for a module that is unknown, not active or declares no configuration.

### Pages of the user interface

`GET /v1/ui/pages` lists the pages of the user interface the caller may see: the pages modules
declare ([modules.md](modules.md#pages)) and the frame's own pages about the whole tenant.

```json
[
  {"module": "demo", "moduleTitle": "Demo", "name": "main", "level": "work", "title": "Mail", "titleKey": "demo-page-main", "icon": "/v1/ui/modules/demo/icons/mail.svg"},
  {"frame": true, "name": "devices", "level": "self", "title": "Devices"},
  {"module": "demo", "moduleTitle": "Demo", "name": "people", "level": "useradmin", "title": "People"},
  {"frame": true, "name": "modules", "level": "tenantadmin", "title": "Modules"},
  {"frame": true, "name": "drones", "level": "tenantadmin", "title": "Drones"}
]
```

* Sorted by level (`work`, `self`, `useradmin`, `moduleadmin`, `tenantadmin`), within a level the
  frame's pages first, then by module, a module's pages in the order it declares them.
* `title` and `moduleTitle` are in the caller's language (`Accept-Language`, English where a text
  is missing); `titleKey` is only a hint. A page of the frame carries `"frame": true` and no module.
* `icon`: the address of the page's icon, a file of the module's `ui/icons/` served without a token
  under `/v1/ui/modules/{path}`; absent when the page declares none or the module does not carry
  the file.
* The frame's pages: `devices` and `save-conflicts` (`self`, every account but drones and agents a
  person invited),
  `invite-agent` (`self`, people holding `base:agentInviter`), `modules` and `drones`
  (`tenantadmin`, for tenant administrators: those `GET /v1/workers` answers).
* Not listed: pages of modules inactive in the tenant, pages whose `requires` do not hold,
  `tenantadmin` pages for anyone but tenant administrators, and `operator` pages, in no tenant. A
  hidden page is simply absent. A `tenantadmin` page without `requires` is listed for every tenant
  administrator; another page without `requires` for every caller who sees the module. A page
  whose `requires` names `profiles` is listed for guardians and tenant administrators also without
  one of the profiles (not for drones or agents a person invited; `may` and `tenantAdmin` still
  hold for them). The single
  tool page of a module that declares no pages is listed for every signed-in account, drones
  included.
* The answer carries a strong `ETag` over the caller's list and `Cache-Control: private, no-cache`;
  with `If-None-Match` naming that tag the answer is `304 Not Modified` without a body. The list
  depends on the caller, the language and the loaded and active modules.
* Errors: `401` without a token or device cookie; `503 tenant.syncing` while the tenant's modules
  are synced, as for every request ([a tenant still syncing](#a-tenant-still-syncing)).

The operator lists the modules' operator pages with `GET /v1/operator/ui/pages` (operator secret
or operator session, [operator surface](#operator-surface)): `module`, `moduleTitle`, `name`, `title` (and `titleKey`),
sorted by module, a module's pages in the order it declares them, of every loaded module (a
module left out at the start lists none). The pages are declared and listed only; no module code is
loaded for them.

### Panes of agents

A module that runs agents declares itself the provider of their panes
([modules](modules.md#panes-of-agents)): a type whose objects point to an agent account, and two
operations marked `directOnly` (or `humanOnly`). The kernel routes to them:

| Method and path | Purpose |
|---|---|
| `GET /v1/agents/{a}/pane` | a snapshot: the provider's operation `show` with `{"agent", "object"}`; its answer as it is |
| `POST /v1/agents/{a}/pane/keys` | `{"keys": "...", "enter"?: false}`: typing into the pane: the operation `keys` with `{"agent", "object", "keys", "enter"}`; its answer as it is |

* `{a}` is the id of the agent account, not its login; there is no lookup by login. Tenant
  administrators find the ids with `GET /v1/types/base:AgentAccount/objects`, drone accounts also
  in `GET /v1/drones`.
* **The agent registers its pane.** The kernel looks, in every active module that offers panes,
  for objects of the provider's type that are linked to the account, and counts a link only when
  the agent account wrote it itself (its own order, with its own token). A link anybody else made
  to the agent is ignored: it can neither take the pane over nor make it ambiguous. Of those
  objects, only the ones the caller reads count.
* The kernel passes the agent and the object it resolved; nothing the caller sends besides `keys`
  and `enter` reaches the operation. The operation runs in the caller's identity. Inside its order
  the kernel looks the object up again and, for input, asks `write` again, so a right withdrawn
  in the meantime stops the input.
* Looking needs `read` on that object, typing also `write` on the pane type the module declares
  (`pane.type`, the part of the object of that type), not on the other types the object carries:
  a part of another type the caller may not write does not stop the input (`GET /v1/version`
  lists the feature `pane-typed` for a kernel that checks it so). Rights come from the object's rooms as
  always; the module gives whoever started an agent `write` on its object.
* **Typing takes a token of the caller's own:** the device cookie, and a token made in a browser
  session, get 403 `pane.token_required` at `POST …/pane/keys`, because page code of any module
  runs in the same origin and could send them. The snapshot takes them. Agents and drones type
  with their tokens like people.
* The two operations run only from these routes: through `POST /v1/modules/{m}/ops/{op}`, a
  function at a node or anywhere else they answer 409 `operation.pane_only` (a call from module
  code: `operation.direct_only`).
* **Audit.** Every input leaves a line `pane.keys` in the audit trail with the caller as identity
  and `{"agent", "length", "enter"}` as target: the length of the input in characters, never its
  text; the time is that of the line's transaction. It is written in the operation's own order (an
  input whose operation fails, or that is refused before, leaves no line). Each part of a split
  input is a line of its own. No other line or log of the kernel carries the input (an
  `Idempotency-Key` stores a hash of the request); the module's operation gets it and decides what
  it keeps, and its answer, stored for a repeat with the same key, is the module's. Lines written
  before 0.13 keep the input word for word. A snapshot leaves a line `pane.show` with `{"agent"}`
  and no content, written before the snapshot is taken, at most one a minute per caller and agent,
  counted per server process.
* `POST …/pane/keys` takes an `Idempotency-Key` like an operation; the answer is stored in the
  operation's order. The kernel checks the pane object and `write` before it looks at the key, so
  a repeat after the right was withdrawn answers `rights.denied`, not the stored answer.
* Errors:
  * `pane.no_provider` (404): no active module offers a pane for the account, the agent registered
    none, or the caller reads none of them (the same answer for all three);
  * `rights.denied` (404): input without `write`;
  * `pane.token_required` (403): input with the device cookie or a token made in a browser session;
  * `pane.keys_too_long` (400): above 1,024 characters (not bytes), with `max` and `length`;
  * `pane.ambiguous` (409, with `objects`, the ids found): the caller reads more than one pane
    object the agent registered;
  * `operation.human_only` (409): the provider marked its operation `humanOnly` and the caller is no
    person;
  * `module.upgrade_pending` (409) and the operation's own errors come back as from
    `POST /v1/modules/{m}/ops/{op}`; `module.no_runtime` (404) on a server without module code.
* Command line: `i3cm showpane <agent-account-id>` prints the answer's `text` (or the answer as
  JSON); `i3cm sendkeys <agent-account-id> [--enter] [--] <input>|-`, where `-` reads the input
  from standard input (it then stays out of the process list and the shell history). Any other
  module operation runs with `i3cm op <module> <operation>`
  ([Agent accounts of a module](#agent-accounts-of-a-module)).

## Development tenants and source checks (studio)

The operator allows development tenants per instance with `I3CM_ALLOW_DEVELOPMENT=true`; then
`i3cm-server init-tenant <name> --development` creates one. A module that declares
`developmentOnly: true` in `module.ts` can only be activated there (`module.development_only`); one
that declares `mandatory: "development"` is active in every development tenant without activation
and never elsewhere. `GET /v1/modules` gives `mandatory` as `true`, `false` or `"development"`
(a string, so a client that only tests it for truth reads it as mandatory everywhere).

An existing tenant can be switched to development mode later, for good (`i3cm-server
set-development <tenant> --confirm <tenant>`, or `PUT /v1/operator/tenants/{id}/development`
below); it never goes back (409 `tenant.development_one_way`). `_tenant.development` of
`GET /v1/me` turns `true` with the next request, and `developmentSince` says when; modules mandatory
in development tenants are active right after the switch. What the mode unlocks and why it is one
way: [the operator documentation](../operator/tenants-and-modules.md#development-tenants).

`POST /v1/catalog/check` (development tenants only, for any signed-in account there) checks module sources that are not installed yet:

```json
{ "modules": [ { "name": "probe", "files": [ { "path": "i3cm/module.ts", "text": "..." },
                                              { "path": "i3cm/types/a.ts", "text": "..." } ] } ] }
```

The sources are built with `typecat` against the kernel types and the sources of the installed
modules they require (packages carry their sources), then the catalog is loaded with the server's
checker. The answer lists every issue, not only the first:

```json
{ "catalog": { ... } | null,
  "issues": [ { "severity": "error", "source": "typescript|typecat|checker", "error_id": "...",
                "description": "...", "params": { ... }, "file": "probe:i3cm/types/a.ts", "line": 4, "column": 3 } ],
  "positions": { "type:probe:A": { "file": "probe:i3cm/types/a.ts", "line": 3, "column": 1 },
                 "aspect:probe:list": { ... } } }
```

`catalog` is null when there is an error. File names are `<module>:<path>`; kernel types appear as
`kernel:<path>`. Each check runs a Node process: at most 2 checks run at the same time per tenant
and 4 per instance; one more is answered with 429 `check.busy` (`params.scope`: `tenant` or
`instance`). Repeat it when a running check has ended. The server needs `node` and typecat:
`I3CM_NODE` (default `node`), `I3CM_TYPECAT` (typecat.mjs), `I3CM_TYPES_DIR` (kernel type sources);
the image sets them.

`i3cm-server catalog check [catalog.json]` runs the same checker on a catalog without a database
(exit 1 on an error). `i3cm-server module check <package>...` checks module packages as the
start and an installation do, without a database: catalog parts, the model and the modules' code,
but not signatures or the schema in the database
([modules.md](modules.md#checking-a-package-as-the-kernel-loads-it)).

## Backup readers

A backup reader is a drone account of the operator tenant with the profile `base:backupReader`.
The profile carries the right `backup` on the root room of the operator tenant; the right counts
only at the three routes below and gives nothing else (no `read`, no `write`). The joker `*` does
not include it, and only the profile itself gives it: a module profile naming the art `backup`, or
one that includes `base:backupReader`, gives nothing. The operator secret is refused at `GET /v1/backup/tenants`
and its `changes` like any caller without the right (`403 backup.right_required`); at the content
route it is no token of a tenant (the ordinary authentication error). A drone may hold other profiles beside it; they act as usual.

The profile is assigned only in the operator tenant, at its root, by a person who holds
`base:operator`, to a drone account (`404 grant.reserved`, `params.reason`: `tenant`, `root`,
`operator`, `holder`), and only while every token of the drone expires within 90 days
(`409 token.ttl_required`); every token issued for it later must do the same, the bridge's
included (its tokens live 90 days), so a deployment's drone renews like any other.

Which tenants a reader reads is its scope: an object `base:BackupScope` of the operator tenant
with the drone, a list of tenant ids or `allTenants`. The operator sets it through
`/v1/operator/backup-scopes` ([Operator surface](#operator-surface),
[tokens-backup-fuse.md](../operator/tokens-backup-fuse.md#application-backup)); without a scope a
reader reads nothing. Every request checks the token, the right and the scope again, so a revoked
token, a deactivated drone, an ended assignment or an ended scope stops the next request. A
running answer (the rows of `changes`, a content) checks the same before it sends a piece once 60
seconds have passed since its last check, also when the piece itself took longer to come, and
breaks off instead of sending it once one of them no longer holds (`changes` then lacks its end
line): nothing leaves more than 60 seconds after the last check that passed. Minus and `block`
rights on the art `backup` have no effect: end the assignment or the scope instead.

| Call | Answer |
|---|---|
| `GET /v1/backup/tenants` | `{"tenants": [{"id", "name", "rootRoom", "createdAt", "development", "developmentSince", "operator", "timeZone", "seq", "lastSeqAt", "lifeId", "contentsPending"?}]}`: the tenants of the scope with their highest transaction number `seq` and its commit time `lastSeqAt`. `lifeId` is a UUID set anew when the tenant is created and at every restore: a reader that sees it change starts the tenant's chain anew. `contentsPending: true` while a restored tenant waits for its contents (absent otherwise). Tenants removed for good appear as `{"id", "name", "purged": true, "purgedAt"}`, once each, and not while a tenant restored under the same id lives |
| `GET /v1/backup/tenants/{id}/changes?after=&maxRows=` | the rows of the transactions after `after` (default 0), as NDJSON (`application/x-ndjson`), followed by an end line |
| `GET /v1/objects/{id}/content?tenant={tenant}&at={version}` | a content the rows name, also of a deleted object not yet removed for good |


Errors: `403 backup.right_required` without the right, `404 backup.tenant_unknown` for a tenant
outside the scope, `400 backup.after_invalid` for an `after` that is no number or lies beyond the
tenant's highest `seq`, `400 backup.max_rows_invalid`, `429 backup.too_many` for a download beyond the
limit (see [Limits](#limits)).

### The rows of `changes`

Each transaction of the tenant has a gapless number `seq`, starting at 1. An answer holds whole
transactions in ascending order; it ends after the transaction that reached `maxRows`. A single
transaction larger than `maxRows` still comes whole (the format has no way to continue within a
transaction); the server streams it and never holds more than a small chunk of it in memory. The
last line is `{"end": true, "seq": <last seq in the answer, or after>, "more": <true when more follow>}`;
continue with `after` set to that `seq`. A line without `end` belongs to one transaction:

- **head**, first line of a transaction: `{"seq": 7, "txn": {"id", "seq", "at", "account", "onBehalfOf", "module", "function", "tool", "tokenId", "tokenLabel", "audit": [...]}}`
  (every column of the transaction, in camel case).
  `onBehalfOf` names the person an agent acted for (null otherwise). `audit` holds the audit
  lines of the transaction with every column of an audit line (`seq`, `depth`, `identity`,
  `onBehalfOf`, `action`, `target`, …).
- **row**: `{"seq": 7, "table": "t_f_file", "op": "opened", "row": {...}}`, with `op`:
  - `object`: the object was created (`table` is `object`);
  - `opened`: a version row begins (`validFrom` is this transaction); also index rows such as
    `object_change`;
  - `closed`: a version row ends (`validTo` is this transaction); `row` holds only its key;
  - `state`: the row as it is now, in the transaction that wrote it last: the tenant's module
    records (`module_*`). Tokens and invitations are objects (`base:Token`, `base:Invitation`,
    with `hash`, a one-way hash of the secret) and come as their versions. A row that a later transaction writes again moves to that
    transaction, so reading the same range again can give other `state` rows or none; a restore
    keeps the last one of each key;
  - `purged`: an object or tenant was removed for good (`table` is `purge_log`); its rows are no
    longer served, and a restore removes the rows of earlier transactions;
  - `redacted`: values of an object were replaced in place by a redaction
    ([Redaction](#redaction)); the line belongs to the redaction's own transaction. `table` is
    `purge_log` and `row` the log entry: `{"id", "at", "kind": "redact", "target", "who",
    "summary", "txn"}`. `row.target` is the object's id. `row.summary` is
    `{"values", "texts", "reason", "frozen"}`: `values` names per table (as the database names it)
    the columns (camel case) with the values that now stand in every version of the object, for
    example `{"t_f_file": {"title": "xxx"}, "content": {"sha256": "…", "size": 19, "mediaType":
    "text/plain", "filename": "removed.txt"}}` (`content` only when the content was replaced);
    `texts` maps each text type named to its replacement (`null`: the text is gone from every
    version); `frozen` lists the ids frozen by it. Old values are never in the line. When the
    content was replaced, the line carries `"download"` like a content row: the path of the
    replacement's bytes (`/v1/objects/{id}/content?at=<version>&tenant=<tenant>`, the newest
    content version up to the redaction); compare them with `row.summary.values.content.sha256`. A
    redaction cannot remove a content, only replace it, so a redaction of attributes or texts
    alone carries no `download`. A restore applies the redaction; a replaced content then names its
    replacement, so a restore does not need the replaced bytes. The reader's own directory still
    holds them (the files it fetched and the content lines naming their hashes) until it removes
    them; the feed never asks it to.

Examples, one per kind (shortened):

```json
{"seq": 7, "txn": {"id": 1042, "seq": 7, "at": "2026-12-07T10:00:00Z", "account": "…", "onBehalfOf": null, "module": null, "function": null, "tool": null, "audit": []}}
{"seq": 7, "table": "object", "op": "object", "row": {"id": "…", "createdBy": "…", "createdAt": "…", "createdTxn": 1042}}
{"seq": 7, "table": "t_f_file", "op": "opened", "row": {"objectId": "…", "title": "second", "validFrom": 1042, "validTo": null}}
{"seq": 7, "table": "t_f_file", "op": "closed", "row": {"objectId": "…", "validFrom": 1017}}
{"seq": 7, "table": "content", "op": "opened", "row": {"objectId": "…", "sha256": "…", "mediaType": "text/plain", "size": 19, "filename": "a.txt", "validFrom": 1042, "validTo": null}, "download": "/v1/objects/…/content?at=1042&tenant=…"}
{"seq": 7, "table": "module_version", "op": "state", "row": {"name": "f", "version": "1.2.0", "txn": 1042}}
{"seq": 9, "table": "purge_log", "op": "purged", "row": {"kind": "object", "target": "…", "who": "…", "at": "…", "summary": {"ids": ["…"]}, "txn": 1077}}
{"seq": 9, "table": "purge_log", "op": "redacted", "row": {"kind": "redact", "target": "…", "summary": {"values": {"t_f_file": {"title": "xxx"}, "content": {"sha256": "…", "size": 19, "mediaType": "text/plain", "filename": "removed.txt"}}, "texts": {}, "reason": "…", "frozen": []}, "txn": 1077}, "download": "/v1/objects/…/content?at=1042&tenant=…"}
```

Columns are named in camel case (`objectId`, `validFrom`); numbers keep every digit. Rows of a
transaction come in a fixed order: by table in the order of the backup's table list (type and
reference tables by name), then by key, `closed` before `opened`. A `content` row that opens carries `"download"`: the path of its bytes
(`/v1/objects/{id}/content?at=<version>&tenant=<tenant>`); compare the bytes with the row's `sha256`
(for a `redacted` line with `row.summary.values.content.sha256`). A link serves the content as it
stands when it is fetched: after a redaction every link to the object's content, also one read
before, serves the replacement, never the replaced bytes. So the bytes match the line's hash only
while no later redaction replaced the content; a mismatch for an object with a later `redacted`
line is expected, not damage: the newest redaction's hash is the one to compare with.
Reading writes nothing.

### A restored tenant waiting for its contents

A tenant restored with `i3cm-server restore --phase rows` works at once, but its contents come
later (`--phase contents`). Until the last contents run, a content not yet in place answers
`GET /v1/objects/{id}/content` (and every other way to read a content) with
`503 content.not_restored` and `Retry-After` (seconds; also `params.retryAfter`): the contents
are loaded after the rows have been restored; repeat later. After the last run, a content that was
not in the backup answers `404 content.lost`; the hashes of such contents are in the report file
of the restore, not in the answer. Uploading the file again does not bring the old version back:
the loss ends when the object is redacted with a replacement content or removed for good
(`purge-object`). A content missing without such a record is a fault of the file store and is
logged as an error. Both answers only to callers who may read the object; others get
`object.not_found` as for any object they cannot read.

## Operator surface

Separate from tenant tokens and off by default: with `I3CM_OPERATOR_TOKEN` (at least 32
characters) and a modules directory, the server also offers the operator calls,
authenticated with that secret: the registry's entries and installing from it
(`GET /v1/operator/registry`, `POST /v1/operator/modules/install`), the module sync of tenants
(state, a forced sync and its result), removing one object for good, removing unreferenced
blobs, the modules' operator pages (`GET /v1/operator/ui/pages`) and the scope of backup readers. The table of all calls is in
[the operator documentation](../operator/tenants-and-modules.md#the-operator-surface-over-http);
installing is also described in [modules.md](modules.md).

### Operator tenant and operator sessions

An instance has at most one operator tenant (`i3cm-server init-tenant <name> --operator`); its
people may hold the profile `base:operator`. It is assigned only there, at the root, to person
accounts, by a person who holds it (404 `grant.reserved` otherwise); its last assignment to an
active person does not end (409 `operator.last`). It gives no rights on objects of any tenant.

These routes take a person holding `base:operator`, and the operator secret where it is set
("routes for people"; the other operator routes take only the secret):

| Route | Meaning |
|---|---|
| `POST /v1/operator/session` | with the person's own token (not the secret): `{"token", "id", "expiresAt"}`, an operator session |
| `DELETE /v1/operator/session` | with the session itself: it ends; `{"ended": "<id>"}` |
| `GET /v1/operator/tenants` | the tenants of the instance: `id`, `name`, `createdAt`, `operator`, `development`, and `developmentSince` for development tenants |
| `POST /v1/operator/tenants` | `{"name", "adminLogin", "adminClaim", "timeZone"?}`: a tenant whose administrator redeems the claim; answers `id`, `name`, `rootRoom`, `adminAccount`, `claimExpiresAt`, never a secret |
| `POST /v1/operator/tenants/{id}/claim` | `{"adminClaim"}`: a new claim for a tenant none of whose claims was redeemed; the open ones end; answers like creating it (409 `claim.redeemed` for a tenant claimed already or created without a claim, 404 `tenant.unknown`) |
| `PUT /v1/operator/tenants/{id}/development` | `{"development": true, "confirm": "<tenant name>"}`: switch the tenant to development mode for good; answers `id`, `name`, `development`, `developmentSince`, `unchanged`, `warnings`? (below) |
| `DELETE /v1/operator/tenants/{id}/development` | always 409 `tenant.development_one_way` (404 `tenant.not_found` for an id that is not a UUID) |
| `POST /v1/operator/tenants/{id}/redact` | `{"object", "reason", "attributes"?, "texts"?, "content"?, "freezeStructure"?}`: redact an object of the tenant ([Redaction](#redaction)). The operator tenant's audit has `operator.redact_requested` before it runs and `operator.redacted` or `operator.redact_refused` (with the error id) after; the tenant's line comes with the redaction |
| `GET /v1/operator/ui/pages` | the modules' operator pages (above) |
| `GET /v1/operator/backup-scopes` | the scopes of the backup readers: `[{"id", "drone", "tenants", "allTenants", "since"}]` (`since`: the transaction of the operator tenant that set it) ([Backup readers](#backup-readers)) |
| `GET /v1/operator/backup-scopes/{drone}` | one scope (404 `backup.no_scope` without one) |
| `PUT /v1/operator/backup-scopes/{drone}` | `{"tenants": [<tenant id>, …]}` or `{"allTenants": true}`: set the scope of a drone account of the operator tenant; answers `id`, `drone`, `scope`, `granted`, `ended` (the tenants gained and lost), `warnings`? (an audit line a tenant could not take). 400 `backup.bad_scope`, 400 `backup.not_a_drone`, 404 `backup.tenant_unknown` |
| `DELETE /v1/operator/backup-scopes/{drone}` | end the scope (the object stays, without tenants); 404 `backup.no_scope` when there is none |

* **Credentials.** `Authorization: Bearer` with an operator session, or with the person's own token
  issued on the command line or by a request made with such a token. The device cookie is never
  accepted, nor a token made through it: 401 `operator.session_required`. Code of a module page
  runs in the person's origin and has the cookie; it reaches no operator route. Anyone else, an
  agent, a module's carrier or a person without the profile, gets 404 `rights.denied`.
* **Sessions.** Valid 30 minutes, never longer than the token they were opened with, and ended when
  that token is revoked or expires (401 `auth.revoked_token`). They count only at the routes for
  people (401 `auth.operator_session` elsewhere) and open no other session. At most five are open
  per person; opening a sixth ends the oldest. They are no way in for the protection of the last
  administrator.
* **Claims.** `adminClaim` is the SHA-256 (64 hexadecimal digits) of a secret the future
  administrator made with `i3cm claim new`; a malformed hash, or one given before (also by a
  concurrent call), is 400 `claim.bad_hash`. Tenant, claim and audit stand or fall together: when
  one fails, the tenant is removed again. The administrator redeems the secret with
  `POST /v1/invitations/redeem`, once and within 7 days; every failure is 409 `claim.invalid`.
* **Development mode.** `PUT /v1/operator/tenants/{id}/development` needs an instance that allows
  development tenants (409 `tenant.development_not_allowed`) and the tenant's name in `confirm`
  (400 `tenant.development_not_confirmed`); the operator tenant is 409
  `tenant.development_operator`, an unknown id 404 `tenant.not_found`, a body without `development`
  400 `operator.bad_request`. `"development": false` and `DELETE` are always 409
  `tenant.development_one_way`. A development tenant answers `"unchanged": true` without a
  confirmation (and runs the module sync again), as long as the instance still allows development
  tenants. After the switch the modules mandatory in development tenants are synced into the
  tenant; what failed is listed in `warnings` and repeated at the next start.
* **Audit.** Opening and ending a session, creating a tenant, a new claim, switching a tenant to
  development mode (`tenant.development_on`, also when unchanged) and listing the tenants
  write a line in `txn_audit` of the operator tenant (`function` `operator`, the person as identity);
  creating a tenant, a new claim and the switch write one in that tenant as well (the switch in the
  same transaction as the change, with the target `<id> <name>`), otherwise with the target
  `operator:<login>` (the transaction's `tool` names it too). Listing the operator pages writes
  nothing. With the operator secret the actor is `operator:secret`, from the host `operator:host`.

### Hosts, deployments and the bridge for drone tokens

The operator tenant also holds the machines that run drones and what runs on them. `base:Host` is a
machine driven by its controller (`i3cm-start`); `base:Deployment` is one drone of one tenant on one
host. Both lie in the park room of `base` in the operator tenant, carry no freeze, and are written
only through the routes below (409 `base.managed` for every order; the operator tenant's
administrators read them through the object API). Each change writes a line in `txn_audit` of the
operator tenant (`function` `operator`, the person or the controller's account as identity) and
raises the generation of the desired state: one number for the whole instance, which never falls
and may rise without any change for a given host. Without an operator tenant every route answers 409
`operator.no_tenant`.

**Deployments come from modules.** A module whose package brings drone forms (the `drones` section,
[modules.md](modules.md#drone-forms)) requests one deployment per form when it is activated in a
tenant, mandatory modules at the tenant's setup and at the module sync: state `requested`, the
form's fixed outbound targets as `egress`, the only host if the instance has exactly one, and a
drone account the kernel creates in the tenant (`drone:<module>:<form>`, no profiles; the tenant's
administrator gives it what it needs). The account acts for its module: it carries `base:Registered`
with key `<module>:drone:<form>`, linked to the module's record, from its creation on; every module
sync registers such an account that lacks it. Only an account the kernel created for the form is
taken and registered (the kernel is its creator, its first version carries the form's login): when
an account of the tenant's holds the login, the activation answers the warning
`deployment.bad_drone` and requests nothing for the form, until the tenant's administrator deletes
that account; the module sync at the next start, or the next activation, then requests the
deployment with an account of the kernel's. A deployment that already holds an account the kernel
did not make (an earlier version took one that carried the form's login) keeps it, unregistered,
until the deployment is stopped and the account deleted. Without an operator tenant the
activation answers with a warning instead. Only a person with `base:operator` approves. A
deployment that does not run and whose drone account was deleted gets a new account when it is
approved, at the module sync or at the next activation (`drone:<module>:<form>:<suffix>` when the
old login is still held; audited as `deployment.drone_renewed` in both tenants).

Routes for people (as above: a person holding `base:operator` with an operator session or their own
token, or the operator secret):

| Route | Meaning |
|---|---|
| `GET /v1/operator/hosts` | the hosts: `id`, `name`, `account`, `restartWindow`, `confirmGeneration`, budgets, `lock` (`holder`, `until`) while held, `report` and `reportedAt` |
| `POST /v1/operator/hosts` | `{"name", "restartWindow"?, "confirmGeneration"?, "memoryBudgetMb"?, "diskBudgetMb"?, "maxDeployments"?}`: the host and its controller's agent account; answers `{"host", "token"}`, the account's token once (90 days) |
| `GET`, `PATCH /v1/operator/hosts/{id}` | one host; `restartWindow` (when a new module package may restart the server on this host: `"always"`, `"HH:MM-HH:MM"` in UTC, or `null` for only after an operator confirms the install), `confirmGeneration` (the generation of the desired state an operator confirmed for a controller that stopped to wait for one; the controller goes on up to it), the budgets; a host keeps its name |
| `POST /v1/operator/hosts/{id}/account` | a new controller account (the machine or its controller was replaced): the old account is deactivated and its tokens revoked, as are the tokens of the drone accounts of the host's deployments, which get a booked host change; answers `{"host", "token"}` |
| `GET /v1/operator/deployments` | the deployments: `id`, `host`, `tenant`, `tenantName`, `drone`, `module`, `form`, `state`, `egress`, `hostChange`, `recoverAllowed`, `formTrusted`, `tokenId`, `tokenAcknowledged`, `tokenDue`, `provisional` |
| `POST /v1/operator/deployments` | `{"tenant", "drone", "module", "form", "host"?}`: a deployment for a drone account the tenant made itself (an active drone account in no other deployment); `requested` |
| `GET`, `PATCH /v1/operator/deployments/{id}` | one deployment; `state` (`approved` from `requested` or `stopped`, with a host; `stopped` from `approved` or `running`), `host` (books `hostChange`), `egress`, `recoverAllowed` |

* **States.** `requested` → `approved` (an operator) → `running` (the kernel, at the first
  acknowledged bridge token) → `stopped` (an operator) → `approved` again. Another change is 409
  `deployment.bad_state`; approving without a host 409 `deployment.no_host`; a change that crosses a
  bridge step or another change of the same deployment 409 `deployment.bad_state` (read it again).
  Approving and stopping write a line in the drone's tenant too (`operator:<login>`).
* **Outbound targets.** `egress` lists `host:port` (at most 30): the form's fixed targets, which the
  operator may shorten, and names within the form's frame for dynamic targets (`egressDynamic`: at
  most `max` names per port). Anything else is 409 `deployment.egress_not_requested`. The desired
  state and the lists show only the approved targets the module's current form still asks for (a
  newer package may ask for fewer), and `formTrusted` as the package is loaded now
  (`formTrustedAtRequest`: when the deployment was requested).
* **Protection.** An approved or running deployment keeps its drone account and its tenant: deleting
  the account, purging the tenant, or a new token for the drone (`POST /v1/drones/{id}/rotate-token`,
  **New token** in the browser) is 409 `deployment.active` until an operator stops it; the operator
  lets the controller fetch a new token instead (`recoverAllowed`). The controller account of a host
  is not deleted either (409 `host.active`): replace it.

Routes of the controller (`Authorization: Bearer` with the token of the host's account; anything
else is 404 `rights.denied`, a person included):

| Route | Meaning |
|---|---|
| `PUT /v1/operator/hosts/me/lock` | `{"holder"?}`: take or extend the host's lock for 5 minutes; another holder while it lasts is 409 `host.locked` with `params.holder`. Send a `holder` that differs per controller process (a boot id, at most 200 characters): without it the holder is the token, so two processes with one token share the lock. Replacing the host's account ends the lock |
| `POST /v1/operator/hosts/me/token/renew` | a new token for the controller's account, 90 days: `{"token", "tokenId", "expires", "provisional": true}`, once; the token it was asked with ends at the first use of the new one; once per host in 24 hours (429 `host.renew_limit`) |
| `GET /v1/operator/hosts/me/desired` | the desired state of this host (below) |
| `GET /v1/operator/hosts/me/events?after=<generation>&wait=<seconds>` | the long poll: answers `{"host", "generation", "changed": true}` as soon as the generation of the desired state is above `after` (default 0, so at once), or after `wait` seconds (default and at most 60) `{"host", "generation", "changed": false}`; a query that does not parse is 400 `operator.bad_request`. It holds no database connection while it waits; a change in the same container wakes it at once, one in another container within a second. The generation is the instance's: a change for another host wakes it as well, and the controller reads `desired` |
| `POST /v1/operator/hosts/me/report` | the host's report, a JSON object of at most 256 KiB, kept as the last report; never secrets (a value that looks like a token of this kernel is 400 `report.secret`). Compared with the previous report, a change of the trusted lists (by `name` in `host.lists`: `url`, `registries`, `rootSha256`, `moduleKeys`; not `version`, expiry or state) writes the audit line `host.trust_changed` (target: host id and `added=`, `removed=`, `changed=` with the list names), a change of `host.runtime.kind`, `host.mode` or `host.development` the line `host.runtime_changed` (target: host id and `runtime=old->new` and so on), in the operator tenant with the controller's account as identity; the first report and an unchanged one write none |
| `POST /v1/operator/hosts/me/deployments/{id}/token` | the bridge: `{"reason": "start" \| "due" \| "replace" \| "recover", "note"?}`; answers once `{"token", "tokenId", "expires", "provisional": true, "provisionalUntil"}` |
| `POST /v1/operator/hosts/me/deployments/{id}/token/ack` | `{"tokenId"}`: acknowledges a provisional token |

The controller's account can do nothing else: no profile, no group membership and no token can be
given to it by anyone else (404 `grant.reserved`, also for the operator tenant's administrators; its
tokens come from creating and replacing the host and from its own renewal), and it revokes no token
but its own (`DELETE /v1/tokens/{id}`; every token may revoke itself). A token it issues itself with
`POST /v1/tokens` never outlives the one it holds; the renewal above gives a fresh 90 days. Every
step of the controller checks, under the host's lock, that its token is still valid and its account
still the host's: a request that waited while the host's account was replaced is refused (401
`auth.revoked_token`, or 404 `rights.denied`).

**The desired state** (`format` 1; names and limits as the controller reads them, strictly):

```json
{"format": 1, "generation": 412,
 "host": {"id": "<uuid>", "restartWindow": "always" | {"from": "22:00", "to": "04:00"} | null, "confirmGeneration": 7},
 "deployments": [{"id": "<uuid>", "tenant": "<tenant name>", "state": "requested" | "approved" | "running" | "stopped",
   "form": "<module>:<form>", "formTrusted": true, "tokenId": "<uuid>", "tokenDue": "<time>", "recoverAllowed": false,
   "hostChange": "<time>", "egress": ["api.example.org:443"], "config": {}}],
 "installs": [{"name": "crm", "version": "1.2.0", "source": "main", "sha256": "…", "length": 123456, "restartAllowed": false,
   "installs": [{"id": "<uuid>", "tenant": "acme", "state": "requested", "confirmed": false, "restartAllowed": false}]}]}
```

`tokenId` (the last acknowledged token), `tokenDue`, `hostChange` and `confirmGeneration` are left
out when unset. `formTrusted` says whether the module's package is trusted as it is loaded now.
A deployment whose tenant was purged is left out. `installs` lists the installs of new packages in
work that no host serves yet or that this host serves, one entry per package
([Catalog and installs](#catalog-and-installs)).

**The bridge.** The token of a drone lives in the deployment's tenant; the controller holds no right
there, so the kernel issues it, after these checks:

1. the caller is the controller of the deployment's host (another host's deployment: 404
   `object.not_found`);
2. the deployment is `approved` or `running` (409 `deployment.not_approved`);
3. the reason fits the state the kernel keeps (409 `bridge.reason_mismatch`, `params.why`):

   | Reason | only when |
   |---|---|
   | `start` | no token was acknowledged for the deployment yet |
   | `due` | a token was acknowledged, and no valid token of the drone expires later than 14 days from now (`tokenDue` is set) |
   | `replace` | a host change is booked later than the last acknowledged token |
   | `recover` | an operator set `recoverAllowed`; it falls with the acknowledgement |

4. at most 6 acknowledged tokens per deployment in 24 hours (`I3CM_BRIDGE_TOKENS_PER_DAY`; 429
   `bridge.cap` with `params.limit` 6), and at most twice as many issued, acknowledged or left to
   lapse (repeats that replace a provisional token not counted; 429 `bridge.cap` with
   `params.limit` 12).

The new token is valid at once but provisional: it lapses at `provisionalUntil` (10 minutes) unless
it is acknowledged, by `…/token/ack` or by the drone's first sign-in with it; then it is valid
until `expires` (90 days), the drone's other tokens are revoked, and it counts against the cap.
Until then the drone's previous tokens stay valid. Asked again while it is provisional (the answer
was lost), with the same reason (another one is 409 `bridge.reason_mismatch` with `params.open`),
the kernel revokes it and issues a new one: no new count, no change of state, at most 5 times per
provisional token (429 `bridge.retry_limit`). Unacknowledged, a
provisional token expires after 10 minutes; stopping the deployment or moving it to another host
ends it at once. Acknowledging a token that is acknowledged already (the drone signed in first, or
the answer was lost) answers success. Issue and acknowledgement write a line in `txn_audit` of
the operator tenant (the controller's account; deployment and reason) and one in the drone's tenant
(tool `bridge:<host>` with the host's name; drone account, reason, token id), in one transaction,
each numbered in its tenant; in the operator tenant the transaction's tool is `host:<name>`. The token is in no audit line, no log and no idempotency store; an `Idempotency-Key` makes
no difference (a repeat is judged as above). The answer carries `Cache-Control: no-store`. The
shipper of backups is a deployment whose tenant is the operator tenant; the same bridge serves it.

Errors of these routes, besides those named above:

| Error | Status | When |
|---|---|---|
| `host.exists` | 409 | a host of that name exists |
| `host.bad_name` | 400 | a name is 1 to 64 letters, digits, `_` and `-` |
| `host.bad_window`, `host.bad_value` | 400 | a restart window or a number does not fit |
| `host.bad_holder` | 400 | a lock holder over 200 characters |
| `host.locked` | 409 | another holder has the host's lock |
| `host.renew_limit` | 429 | the controller renewed its token within 24 hours |
| `host.active` | 409 | deleting a host's controller account |
| `report.too_large`, `report.secret`, `report.bad_request` | 400 | a report over 256 KiB, holding a token, or no JSON object |
| `deployment.exists` | 409 | the drone account, or the module's form, has a deployment in the tenant |
| `deployment.bad_drone` | 400 | the drone is no active drone account of the tenant; as an activation warning: the login of a drone form is taken by an account the kernel did not make |
| `deployment.no_drone` | 409 | the deployment's drone account is deleted or deactivated (also at the bridge) |
| `deployment.bad_egress`, `deployment.bad_value`, `deployment.bad_request` | 400 | a malformed field |
| `bridge.bad_reason` | 400 | a reason other than `start`, `due`, `replace`, `recover` |
| `bridge.bad_note` | 400 | a note over 200 characters, with control characters or a token |
| `bridge.not_provisional` | 409 | acknowledging an unknown, replaced or lapsed token, or one of another deployment |

### Catalog and installs

What a tenant may install, and its installs, are objects too. `base:RegistryEntry` objects in the
park room of `base` in the operator tenant are the catalog (`kind` `package` or `image`, `name`,
`version`, `sha256` and `length` for a package or `digest` for an image, `roles`, `requires`,
`source`, `offered`, `withdrawn`). `base:Install` objects in the park room of `base` of a tenant say
"module X in version Y for this tenant". Both are written only through the routes below
(`base.managed` for every order). Without an operator tenant every route answers 409
`operator.no_tenant`.

| Route | Who | What |
|---|---|---|
| `PUT /v1/operator/registry/{source}` | the controller of a host | `{"listVersion", "entries"}`: the whole list of a source |
| `DELETE /v1/operator/registry/{source}` | `base:operator` | reset a source: its list version is forgotten, its entries withdrawn |
| `PATCH /v1/operator/registry/{source}/{name}/{version}` | `base:operator` | `{"offered": true \| false}` |
| `GET /v1/registry` | every signed-in caller of every tenant | what is offered |
| `POST /v1/installs` | the tenant's administrators, holders of `base:installer` | `{"name", "version"?}`; `?dry_run=true` checks and keeps nothing (below) |
| `GET /v1/installs`, `GET /v1/installs/{id}` | the same | the tenant's installs |
| `DELETE /v1/installs/{id}` | the same | take an install back |
| `GET /v1/operator/installs[?state=]` | `base:operator` | every tenant's installs, with `tenant`, `tenantName` and `host` |
| `PATCH /v1/operator/installs/{id}` | the controller of a host | `{"state", "error"?, "next"?}` |
| `PATCH /v1/operator/installs/{id}` | `base:operator` | `{"confirmRestart": true}` |

The controller sends `state`, an operator `confirmRestart`; the other combination is refused.

**Writing the catalog.** The controller writes each source in one call from the list it checked
(the signed list's version as the integer `listVersion`, at most 5000 entries). The call replaces
the source's entries: new ones are created, changed ones updated, missing ones become `withdrawn`
(never deleted); a withdrawn entry that a later list names again comes back, with its offer. A
`listVersion` lower than the stored one is 409 `registry.stale_list`, and so is the same one with
other entries; the same one with the same entries changes nothing (`"unchanged": true`; the order of
`roles` and `requires` does not count). The answer counts `created`, `changed` and `withdrawn`. A
package entry carries `sha256` (64 lowercase hex digits) and `length`, an image entry `digest`
(`sha256:` and 64 hex digits); the other one is 400 `registry.bad_entry`. An entry keeps its check
values for good: the same kind, name and version with another `sha256`, `length` or `digest` is 400
`registry.bad_entry` (`params.field`); another artefact needs another version. Names, versions and
sources start with a letter or digit and hold letters, digits, `.`, `-`, `_`, `+`, never `..`. No
other account writes the catalog (404 `rights.denied`). Like every step of the controller, writing
takes the host's lock and checks that the token is still valid and the account still the host's
(401 `auth.revoked_token`).

**Resetting a source.** A list version written by mistake (too high) would refuse every later list.
`DELETE /v1/operator/registry/{source}` forgets the stored version and withdraws the source's
entries; the next list of any version is taken, and entries it names again keep their offer.

**Offering.** New entries are offered at once only with `I3CM_REGISTRY_OFFER_DEFAULT=all` (the
single-user installation sets it); with `none`, the default, a person with `base:operator` offers
each entry. The `PATCH` offers every kind of that name and version from the source (package and
image) and answers the entries as stored. Writing, offering, taking an offer back and resetting are
audited in the operator tenant (`registry.written`, `registry.offered`, `registry.unoffered`,
`registry.reset`). An operator sees the whole catalog, offered or not, as objects of type
`base:RegistryEntry` in the operator tenant (for example `GET /v1/types/base:RegistryEntry/objects?attr=name&eq=crm` with a token of that tenant).

**Reading.** `GET /v1/registry` answers `{"entries": [...]}` with the offered, not withdrawn
entries (kind, name, version, source, roles, requires, the check value, and `installable`), sorted
by name, the newest version of a name first (versions compare part by part, numbers as numbers; a
pre-release comes before its release; build metadata after `+` does not count). Nothing else of the
operator tenant is reachable this way. When nothing is offered it says so:
`{"entries": [], "note": "nothing_offered"}`.

**Installing.** `POST /v1/installs` takes the version named, or else: the version on the instance
when it is offered, or else the newest offered release. A pre-release (`2.0.0-rc.1`) is never chosen
unless it is named. In the same transaction the kernel checks: the right (the tenant's
administrators, and every account to which `base:installer` is assigned itself, not through a group,
at the root; 404 `rights.denied` otherwise), the offer, the entry's origin (a known source; `dev`
only on a development instance that allows unsigned packages, `I3CM_ALLOW_DEVELOPMENT` and
`I3CM_ALLOW_UNSIGNED_PACKAGES`), that the entry is not withdrawn, that the
tenant has no install of the module yet, the modules the package requires (active in the tenant, or
being installed there), and that no other version of the package is on the instance or being
installed for any tenant. The answer is the install:

```json
{"id": "…", "name": "crm", "version": "1.2.0", "source": "main", "state": "requested",
 "newPackage": true, "confirmed": false, "requestedBy": "…", "next": "waits for the operator's restart window"}
```

States: `requested` (made by the kernel), `fetching`, `waiting_restart` and `syncing` (set by the
controller), `active` (set by the kernel), `failed` (either, with `error` and `next`). A package that
is on the instance in the requested version (the package the operator installed in that version,
with the catalog's `sha256`, or a loaded module that names that version) is activated at once: the
install is `active` in the answer, without a host, a window or a restart. A module loaded without a
version counts as no version. Otherwise `next` says what the install waits for: "no host carries
it out", "waits for the operator's restart window", or "waits for the controller of a host".
Activating a module with drone forms requests its deployments (see above).

**Dry run.** `POST /v1/installs?dry_run=true` (also a bare `?dry_run`; `false` is no dry run,
another value 400 `install.bad_dry_run`) makes the same checks and the same writes as the
install and rolls them back: no install is kept, no request counts against the limit of new
packages, nothing is activated. A refusal is the same as without dry run. The answer is the
install as it would be, without `id`, with `"dry_run": true` and `tenants`, which holds the
caller's tenant with a report of what the install changes in it now:

```json
{"name": "crm", "version": "1.2.0", "source": "main", "state": "active", "newPackage": false,
 "confirmed": false, "requestedBy": "…", "dry_run": true,
 "tenants": [{"tenant": "…", "name": "acme", "report": {
   "changes": ["crm: room crm created", "crm: profile crm:user created", "crm: version 1.2.0 recorded"],
   "withdraws": [], "warnings": []}}]}
```

For a package on the instance the activation is computed as `POST
/v1/modules/{name}/activate?dry_run=true` computes it (its `activate` hooks do not run, a warning
says so); an activation that would fail gives `"state": "failed"` with `error` and `next`, and the
error among the report's `warnings`. For a new package the state is `requested` and nothing
changes in the tenant until the package is on the instance (a warning says so). The report has
the fixed form the operator's dry run of an installation gives for every tenant the module
reaches (see [Installing modules](../operator/tenants-and-modules.md#installing-modules)).

**A new package stops every tenant.** In 0.12 a new package needs a restart of the kernel, which
interrupts the whole instance; no tenant decides that alone. The controller may fetch and check the
package at any time; only the step that leads to the restart is held:

- the kernel accepts `waiting_restart` only within the `restartWindow` of the host that serves the
  install, or within 24 hours after a person with `base:operator` confirmed this install
  (`confirmRestart`); otherwise 409 `install.window_closed`. The kernel enforces this, not only the
  controller. A confirmation also ends when the install fails;
- a tenant requests at most 3 installs of a new package in 24 hours (429 `install.rate`; taken back
  and failed ones count, installs of a package already on the instance do not);
- installs of the same package by several tenants are one entry of the host's desired state
  (`installs`: `name`, `version`, `source`, `sha256`, `length`, `restartAllowed`, and the
  `installs` with `id`, tenant name, state, `confirmed` and their own `restartAllowed`), so the
  package is fetched once and one restart serves all. `restartAllowed` is per install what the
  kernel checks (the window is open or the install is confirmed); the package's `restartAllowed`
  says whether that holds for at least one of them;
- the first host whose controller moves an install serves it: from then on it appears only in that
  host's desired state, and another host's controller gets 409 `install.other_host`.

After the restart the module sync carries out every install whose package arrived (`active`, or
`failed` with the activation's error). The kernel checks the package's signature when it arrives in
the modules directory, as for every package; the controller checks it against its signed list
before. The controller's state changes: `fetching` from `requested`, `fetching` or `failed` (not
when the tenant has asked for the module again meanwhile); `waiting_restart` from `requested`,
`fetching` or `waiting_restart`; `syncing` from `waiting_restart` or `syncing`; `failed` from any
state in work or from `failed` (an error id as `error`, `next` up to 500 characters). Anything else
is 409 `install.bad_state`. Every step takes the host's lock and checks the controller's token, as
above.

**Taking back.** `DELETE /v1/installs/{id}` removes an install that is not active, a failed one
included. An active one answers 409 `install.active` (modules cannot be deactivated yet), a
mandatory module 409 `install.mandatory`.

**Not through objects:** the kernel, the database and the controller. Their entries are in the
catalog but cannot be installed (409 `install.not_installable`); a person renews them after a
backup, the controller on its machine.

**Audit.** Every change writes a line in the tenant's audit (`function` `operator`):
`install.requested` and `install.removed` (the account), `install.<state>` (`host:<name>` for the
controller, the kernel for `active` and `failed` after the sync), `install.confirmed`
(`operator:<login>`). The controller's and the operator's lines are also written in the operator
tenant.

| Error | Status | When |
|---|---|---|
| `operator.no_tenant` | 409 | the instance has no operator tenant |
| `rights.denied` | 404 | no right to install, or no controller or operator for the operator routes |
| `registry.stale_list` | 409 | an older list, or the same version with other entries |
| `registry.bad_entry`, `registry.bad_request` | 400 | a malformed entry or body; other check values for a known entry |
| `registry.no_signature`, `registry.unreadable_entry` | 400 | `POST /v1/operator/modules/install`: the registry entry names no signature, or cannot be read (see [modules](modules.md)) |
| `install.no_version`, `install.version_mismatch`, `install.name_mismatch` | 400 | `POST /v1/operator/modules/install`: the package's `module.json` declares no version, or the registry entry names another version or another module than its package (see [modules](modules.md)) |
| `registry.not_found` | 404 | offering an entry, or resetting a source, that is not in the catalog |
| `install.not_offered` | 409 | no such entry, not offered, or its source unknown (`dev` unless both `I3CM_ALLOW_DEVELOPMENT` and `I3CM_ALLOW_UNSIGNED_PACKAGES` are set; then with `params.source` `dev` and a hint naming both switches); without a version also when only pre-releases are offered; the same answer for all |
| `install.withdrawn` | 409 | the entry was withdrawn |
| `install.exists` | 409 | the tenant has an install of the module that has not failed (`params.install` names it) |
| `install.version_conflict` | 409 | another version of the package is on the instance (`params.present`) or being installed; the operator changes the version for all tenants |
| `install.requires` | 409 | a required module is neither active nor being installed in the tenant |
| `install.not_installable` | 409 | the kernel, the database, the controller |
| `install.active`, `install.mandatory` | 409 | taking back an active install, a mandatory module |
| `install.rate` | 429 | a fourth install of a new package within 24 hours |
| `install.window_closed` | 409 | `waiting_restart` outside the window, without a confirmation of the last 24 hours |
| `install.other_host` | 409 | another host's controller serves the install |
| `install.bad_state`, `install.bad_request` | 409, 400 | a change of state that is not possible (also confirming an install that is not in work); a malformed body |
| `install.not_found` | 404 | no such install |
| `install.bad_dry_run` | 400 | `dry_run` with another value than `true` or `false` (the operator's install route answers the same; without a store for its dry run it answers 400 `install.dry_run_unsupported`) |

`install.version_conflict` names only the version on the instance, never another tenant's install;
that some tenant installs another version of a module is all it tells.

Accounts of people invited from another tenant (invited agents) are not built yet; when they come,
they will not install.

### A tenant still syncing

After a server start with new module versions, a tenant whose module sync has not run yet
answers every request with `503 tenant.syncing` and the header `Retry-After` (seconds; the
error's `params.retryAfter` says the same). Repeat the request after that time; the browser UI,
`i3cm-client` and the command line (with its file system) do so on their own for up to a minute
per call. Answered meanwhile: `GET /v1/catalog`, `/v1/types`, `/v1/types/{t}`, `/v1/modules`
(read-only self-description), `GET /v1/me` with only `id` and `_tenant` (`"syncing": true`), and
`POST /v1/session/signout`. Every other request waits, `POST /v1/invitations/redeem` included (the
invitation stays unused). The first such request brings the tenant forward, so the wait is short;
the error comes before anything of the tenant is read or written. A container that already
serves a tenant keeps serving it while a newer container syncs it (a rolling deploy); one that
starts after the tenant was synced for another catalog answers 503 again until it brought the
tenant back to its own.

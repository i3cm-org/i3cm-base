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
| part of an upload (`MAX_UPLOAD_PART`) | 64 MiB; any size below, recommended 8 MiB | fits under usual proxy limits | `upload.part_too_large` |
| file (`MAX_UPLOAD_SIZE`) | 16 GiB | protects the storage from accidents | `upload.too_large` |
| parts of one upload (`MAX_UPLOAD_PARTS`) | 100 000 | | `upload.bad_part` |
| unassigned upload (`UPLOAD_TTL`, operator: `I3CM_UPLOAD_TTL`) | expires after 24 hours | interrupted transfers can be resumed within a day | `upload.expired` |
| open uploads per account (`MAX_OPEN_UPLOADS`) | 100 | protects from forgotten uploads | `upload.too_many_open` |
| unassigned upload bytes per account (`MAX_STAGED_BYTES`) | 64 GiB | protects the staging area | `upload.staging_full` |
| content as base64 in an order of a client (`MAX_INLINE_CONTENT`) | 1 MiB (transition; module code is not limited yet) | files go through uploads | `content.inline_too_large` |
| stored answer of an idempotent request (`IDEMPOTENCY_TTL`) | 24 hours | covers retries after network errors | — (a later repeat runs again) |
| order of module code (operation, hook, schedule) (`ORDER_TIMEOUT`) | 10 s | one module must not block the instance | `module.timeout` |
| wait for an object another order holds (`LOCK_WAIT_SECS`) | 5 s | orders on the same objects queue; nobody waits forever | 409 `order.retry` (repeated once by the server) |
| wait for tenant-wide setup (module sync, tenant creation, profile assignment) held elsewhere (`WRITE_WAIT_SECS`) | 20 s | these change tenant-wide state one at a time | 409 `tenant.busy` (retry) |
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
| WOPI session pass (`PASS_TTL_SECS`) | 10 hours | WOPI practice | 401 `wopi.session_expired` |
| file an online office saves, and its autosave buffer (`MAX_FILE_BYTES`) | 256 MiB; one buffer per object, kept while its lock runs and 7 days after its last write | storage | 413 `wopi.file_too_large` |
| WOPI lock id (`MAX_LOCK_ID`) | 1024 visible ASCII characters | WOPI `SupportsExtendedLockLength` | `wopi.bad_lock` |
| WOPI lock (`LOCK_TTL_SECS`) | 30 minutes, refreshed by the office | WOPI | — |
| event streams per tenant, Server-Sent Events and waiting long polls (`MAX_EVENT_STREAMS`) | 50 | connections of the server | 409 `events.too_many` |
| wait of a long poll for events (`MAX_EVENT_WAIT`) | 60 s | proxies cut idle connections | `events.wait_too_long` |
| events kept (`EVENT_RETENTION`) | 24 hours | a subscriber that was away longer reads the filter again | `events.gone` |
| events per answer (`EVENT_BATCH`) | 500 | | — (`next` continues) |
| content module code reads or hands over (`content`, `text`, `upload`, `put-upload`) (`MAX_MODULE_CONTENT`) | 16 MiB | memory of an order in module code; larger files go through uploads of a client | `module.content_too_large` |
| uploads module code creates in one order (`MAX_ORDER_PUT_UPLOADS`) | 200 (not counted against `MAX_OPEN_UPLOADS`) | | `module.too_many_uploads` |
| outputs of a worker run from module code (`MAX_MODULE_OUTPUT_BYTES`), workers at the same time per process (`WORKER_SLOTS`, `I3CM_WORKER_SLOTS`) | 16 MiB; 4 (previews and module code together), one per order | each file becomes an upload module code assigns | `worker.too_large`, `worker.busy` |
| objects per batch read (`MAX_BATCH_READ`) | 200 | size of the answer | `objects.too_many` |
| objects per batch read with `references` (`MAX_BATCH_READ_REFS`) | 50 | references are read per end of each object | `objects.too_many` |
| versions per page of the version list (`MAX_VERSIONS_PAGE`) | 1000 | details are judged per version of the page | next page with `?after=` (`I3cm-Next`) |
| hooks in phase `commit` | like other hooks: depth 16, within the time of the order | stops loops | `module.depth`, `module.timeout` |
| errors kept per drone account (`DRONE_ERRORS_KEPT`) | the last 20, at most 7 days | control panel | — |
| wait for a database connection (`POOL_WAIT_SECS`) | 30 s | a request fails instead of waiting forever | 500 `pool` error |
| chain of hooks and calls | depth 16 | stops loops between hooks | `module.depth` |
| path in a filter or rights condition (`MAX_RIGHTS_STEPS`) | 3 steps | cost in SQL | `path.too_long` (catalog) |
| terms of a filter, named filters expanded (`MAX_FILTER_TERMS`) | 32 | SQL plans | `filter.too_complex` (catalog) |
| reference joins of a filter (`MAX_FILTER_JOINS`) | 6 | SQL plans | `filter.too_complex` (catalog) |
| named filters referring to named filters (`MAX_FILTER_DEPTH`) | 4 levels | stops cycles | `filter.too_deep` (catalog) |
| token lifetime (`TOKEN_TTL_DAYS`, `TOKEN_TTL_MAX_DAYS`) | default 90 days, at most 365 | | `token.bad_ttl` |
| start token of `init-tenant` (`INIT_TOKEN_TTL_DAYS`) | 1 day | only for issuing lasting tokens | `auth.expired_token` |
| unused token | lapses after 90 days | | `auth.unused_token` |
| source check of a development tenant (`MAX_MODULES`, `MAX_FILES`, `MAX_BYTES`) | 16 modules, 400 files, 4 MiB | | `check.too_large` |
| operator secret | at least 32 characters | | the server does not start |
| interval of tenant and user generators (`MIN_INTERVAL_SECS`) | at most one run per hour; module generators exempt | load of the instance | `generator.too_frequent` |
| generators per user (`MAX_PER_USER`) | 20 | | `generator.too_many` |
| tenant and user generators per tenant (`DEFAULT_TENANT_LIMIT`, operator: `I3CM_GENERATORS_PER_TENANT`) | 500; module generators not counted | | `generator.tenant_limit` |
| templates per generator (`MAX_TEMPLATES`) | 20 | | `generator.too_many_templates` |
| runs kept per generator (`RUN_LOG`) | 100 | | — |
| failures in a row before a generator rests (`FAILURES_TO_REST`) | 3 | a broken routine must not fail forever | — (state `resting`, a notice) |
| run of a generator | like an order of module code: 10 s, depth 16 | | `module.timeout`, `module.depth` |
| lifetime of an invitation (`INVITE_TTL_HOURS`, `INVITE_TTL_MAX_HOURS`) | 72 hours by default, at most 30 days (`ttl` in hours) | misuse of forwarded links | `invitation.bad_ttl` |
| attempts to redeem invitations (`REDEEM_PER_ADDRESS`, `REDEEM_PER_INSTANCE`) | 10 per minute per address, 100 per minute per instance | guessing, overload | 429 `invitation.rate_limited` |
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
same `Idempotency-Key`. Versions therefore form a clean chain per object, and each committed
writing transaction gets the next number of its tenant's sequence, taken right before the commit
(gap-free, in commit order; read-only orders and refused orders take none). A dry run reports
the number it would have taken; it is not committed and never becomes a version. Keep orders
short: an operation holds what it locked until its order ends.

### Versions and conflicts

Every object carries its version: `_version` in `GET /v1/objects/{id}` (also the `ETag` header)
and in the front matter of its index. A writer that read an object can make the write depend on
that version: `"expectVersions": {"<id>": <version>}` in an order, or `If-Match: "<version>"` on the
single-object shortcuts (`PATCH`, `DELETE`, types, `move`, `PUT …/content`, `PUT`/`DELETE …/texts/…`;
`*` asks for nothing, anything else that is not one version is refused with
`precondition.bad_if_match`). If the object changed meanwhile, the
whole order is refused with 409 `version.changed` (`params.id`, `expected`, `current`, and
`params.objects`: per changed object `{id, expected, current, object}` with the current state as
`GET /v1/objects/{id}` shows it; a caller who may not read one of the changed objects gets 404
`rights.denied` instead, see *Locks*). Like all error
params, `params.id`, `expected` and `current` are strings; the entries of `params.objects` carry
numbers. Decide on that state and repeat with its version. Ids in
`expectVersions` that are not object ids are refused (`order.bad_expect`). The index file of an
object in an aspect carries `_version` in its front matter; writing the index back with it
writes only if nobody changed the object since. `GET /v1/objects/{id}?at=<version>` answers with
the version of the state shown at that point. Without an expected version the last writer wins. The version after a write is
the order's `txn`: versions are numbers of the tenant's sequence, not counters per object (an
object may go from 81858 to 81861).

### Locks

`POST /v1/locks` holds objects for a while so that nobody else writes them:

```json
{"objects": ["<id>", "<id>"], "mode": "write", "ttl": 600}
{"filter": "@dms:needsMd", "limit": 5, "mode": "write"}
```

`mode` is `write` (exclusive, default) or `read` (several readers may hold one; nobody else writes
while any is held). A lock takes all objects or none and covers their parts; with `filter` it takes
up to `limit` objects of a named filter that the caller may lock and nobody else holds; the
filter and the right are checked again once the objects are held, so an object another order
changed meanwhile is left out. Locking needs write on the object, or read on it and create on a
type that can be attached to it and is not attached yet. The answer
names the lock (`lock`), the objects and when it expires:
`{"lock": "lk_…", "mode": "write", "objects": ["<id>"], "expires": "2026-11-29T10:00:00Z"}`. A lock by
filter that finds nothing to lock creates no lock and answers `{"lock": null, "objects": [],
"expires": null}`. `GET /v1/locks` lists the caller's locks that have not expired
(`{"locks": [{"lock", "mode", "objects", "expires"}]}`, objects with their parts).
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
404 `rights.denied` instead of `lock.held` or `version.changed`. `POST /v1/locks/{id}/refresh {"ttl": …}` sets the lock to expire `ttl` seconds from now (default
10 minutes; this may also shorten it), `DELETE /v1/locks/{id}`
releases it; whoever may grant rights in the rooms of the objects can break someone else's lock
with `DELETE /v1/locks/{id}?break=true` (recorded). There are no transactions across orders: what
belongs together goes into one order.

```json
{"ops": [
  {"op": "create", "ref": "e", "room": "<room id>", "types": {"fibu:JournalEntry": {"documentDate": "2026-03-01", "postingDate": "2026-03-01", "documentNumber": "R-1", "fiscalYear": 2026}}},
  {"op": "create", "ref": "l1", "room": "<room id>", "types": {"fibu:JournalLine": {"side": "debit", "amount": {"amount": "10.00", "currency": "EUR"}}}},
  {"op": "link", "reference": "fibu:JournalLine.entry", "from": "l1", "to": "e"},
  {"op": "update", "id": "<id>", "types": {"base:Person": {"lastName": "New"}}},
  {"op": "attach", "id": "<id>", "type": "base:PersonAccount", "values": {"login": "x"}},
  {"op": "detach", "id": "<id>", "type": "base:PersonAccount"},
  {"op": "move", "id": "<id>", "room": "<room id>"},
  {"op": "unlink", "reference": "fibu:JournalLine.account", "id": "<link id>"},
  {"op": "content", "id": "e", "mediaType": "application/pdf", "filename": "r-1.pdf", "upload": "upl_…"},
  {"op": "text", "id": "e", "textType": "dms:mdplain", "content": "..."},
  {"op": "delete", "id": "<id>"}
]}
```

`content` and `text` write the content and a text of an object in the same order as the structure,
so that both are stored or neither; content and text hooks of modules run for them. A `text`
operation with `"content": null` ends the text (no current version afterwards, the history keeps
it), as does `DELETE /v1/objects/{id}/texts/{textType}`; text hooks then see `"deleted": true`.
The content comes from a
completed upload (`upload`, see [Uploads](#uploads)); `base64` instead of `upload` is still accepted
for small contents (see [Limits](#limits)) and answered with the warning `content.inline_deprecated`.

Response: `{"txn": 123, "dry_run": false, "created": {"e": "<id>", ...}, "links": [...], "warnings": [...], "_written": {...}}`
(`warnings` only when there are any). `_written` names what the order wrote, in a dry run what it
would write: `created`, `updated`, `deleted` (object ids), `linked`, `unlinked` (link ids), `linkEnds`, `txn`,
and `hidden`, the number of written objects and links the caller cannot read (they are left out of
the lists; a link counts as readable when one of its ends is; an object created and deleted in the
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

### Events of a named filter

`GET /v1/filters` lists the named filters of the active modules whose type the caller may read:
`{"filters": [{"name", "type", "where", "events"}]}` (`events: false` for filters with `%me`, time
or reference paths, which work in queries and rights conditions only).

`GET /v1/filters/{ns:name}/events` reports objects that entered or left a named filter (the same
detection as filter hooks of modules: only filters without `%me`, time or reference paths). Each
event is `{"seq", "kind": "enter" | "leave", "id", "filter"}`. Event numbers grow per tenant in the
order in which orders committed; they are not contiguous and need not start small. A filter whose type the caller cannot read anywhere, or
whose module is not active, is `404 filter.unknown`; a subscriber gets only events of
objects it may read (a leave of a deleted object: if it could read objects of the type in that
room). Two ways to receive them:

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
`drone:<name>` (type `base:DroneAccount`) with the given profiles and answers its id and a token
(`token.token`, shown once). The profiles are those of the active modules (`GET /v1/profiles`
lists them; `dms:renderer` is the one for text recognition and conversion). A drone account never grants rights or issues tokens for others, even
with an administrator profile; it has no password and no interactive login. Deactivating a drone
or deleting it releases its locks at once.

**Configuration.** Attach `base:DroneConfig` to the drone account (`{"op": "attach", "id":
"<drone>", "type": "base:DroneConfig", "values": {"filters": ["dms:needsMdOcr"], "worker":
"ocrmypdf", "concurrency": 2, "pollSeconds": 60}}`). `filters` names the named filters the drone
works on (`ns:name`, see `GET /v1/filters`); free settings go into the text `base:settings`, a JSON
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

The queue counts what a listing of the filter would show the drone (its rights, blocks with a
condition included), at most for the first 10 configured filters of a drone. It takes any named
filter a drone can poll with `POST /v1/locks {"filter": …}`, also one with paths, `now()` or
`today()` (those serve no events, but polling works). Unusable filters are reported and kept 30 s
as well.

### Workers

A worker is a WebAssembly component of the world `i3cm:worker` (`wit/worker/worker.wit`, see
`docs/developer/workers.md`). Drones run it with tools. The kernel runs it without tools: as a preview that stores nothing
(below), and inside an order when module code calls `run-worker`.

| Request | Who | Answer |
|---|---|---|
| `POST /v1/workers/{name}/preview` | tenant administrators | body `{"task": {…}, "inputs": [{"name": "md", "object": "<id>"}, {"name": "scan", "upload": "<handle>", "mediaType": "application/pdf"}]}`; runs the worker without tools and stores nothing: `verdict`, `texts` (by text type), `blobs` (`name`, `mediaType`, `size`, `sha256`, `base64`), `metrics`, `note`, `toolVersion`, `log`, `durationMs` |
| `GET /v1/workers/{name}/package` | drones of the tenant, tenant administrators | the installed package (`application/gzip`) with `I3cm-Signature` (hex ed25519 signature, when the package came with one), `I3cm-Signature-Trusted` (`true` when a key this instance trusts made it; a development instance also takes and keeps a signature of another key, marked `false`) and `I3cm-Worker-Version`; the drone verifies it against its own keys |

Inputs are object ids (read with the caller's rights: `404` otherwise) or the caller's own
completed uploads, never checksums or bytes (`worker.bad_input`). When the worker declares its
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
  the next occurrence; missed occurrences are not made up, each occurrence runs exactly once even
  with several main containers.
* **Templates** (`"target": {"clone": true, "room": "<room id>"}`): `POST
  /v1/generators/{id}/templates {"types": {"ns:Type": {attributes}}, "texts": {"ns:text": "..."},
  "content": {"from": "<object id>"}, "links": [{"reference": "ns:Type.end", "to": "<id>"}]}`, `PUT`
  and `DELETE /v1/generators/{id}/templates/{tid}`. A template belongs to its generator only: it is
  no object and appears in no aspect, list, search, `grep`, FUSE view or export; required attributes
  may be empty until a run. A run creates one object per template in the room, with the texts, the
  same content (no copy of the file) and the links to objects outside the templates; hooks run as
  for any order. `rules` at the generator set attributes per run: `{"due": "P3D"}` (an ISO
  duration added to the run's date, for dates and date-times) or `{"title": "Closing {month}"}`
  (`{date}`, `{month}`, `{year}`, `{run}`); a key `ns:Type.attr` limits a rule to one type.
* `GET /v1/generators/{id}/preview[?count=5]` shows what the generator will do without writing:
  `next` (the next occurrences, at most 20), `run` (the number of the next run) and, for a
  generator that clones, `ops`: the operations of the next run with the rules applied (or
  `{"error": …}` if the templates cannot be cloned). Rights are checked at the run, as its account.
* `GET /v1/generators` lists what the caller may change or resume, `GET /v1/generators/{id}` adds
  the templates, the last runs (`due`, `result`, `error`, `created`) and the open notice; `PATCH`
  changes `name`, `rrule`, `target`, `rules` (never origin or identity); `DELETE` removes the
  generator with its templates and log.
* **Errors**: a failed run is logged; the generator keeps one notice (`GET
  /v1/generators/notices`: own user generators, and for tenant administrators the tenant and module
  generators), updated by later failures; after three failures in a row it rests until `POST
  /v1/generators/{id}/resume` (rule, target and identity unchanged). A generator whose account is
  deactivated or deleted rests at its next run: user generators without a notice, the others with
  one for the tenant administrators.
* The `schedules` of a module are module generators (name `schedule:<op>`, running as the module's
  first carrier); they follow the module's catalog on every scheduler pass (new ones created,
  removed ones deleted, changed rules taken over, a resting state kept).

## Objects: bodies and answers

The single-operation shortcuts take the same fields as the operations of an order:

* `POST /v1/objects` `{"room": "<room id>", "types": {"ns:Type": {attributes}, …}}` creates an
  object in that room; the answer is that of an order (see [Orders](#orders)), the new id under
  `created.new`.
* `PATCH /v1/objects/{id}` `{"types": {"ns:Type": {attributes to change}}}` changes attributes of
  parts the object has; attributes not named stay as they are. `If-Match: "<version>"` makes it
  conditional.
* `DELETE /v1/objects/{id}`, `POST`/`DELETE /v1/objects/{id}/types/{type}` (body: the attributes),
  `POST /v1/objects/{id}/move {"room": "<id>"}`, `POST /v1/references {"reference", "from", "to"}`.

`GET /v1/objects/{id}` answers the current state with the readable parts only:

```json
{"id": "<id>", "room": "<room id>", "deleted": false, "created_by": "<account>", "created_at": "2026-11-29T09:00:00Z",
 "types": [{"type": "tasks:Task", "implied": false, "displayName": "First task", "displayDescription": ""}],
 "parts": [{"type": "tasks:Task", "attributes": {"subject": "First task", "status": "open"}}],
 "content": null, "texts": [], "_version": 17}
```

`content` is `{"sha256", "size", "mediaType", "filename"}` when the object has content; `texts`
names the text types it has. Lists (`GET /v1/types/{type}/objects`, `…/ends/{end}`,
`GET /v1/rooms/{id}/objects`) answer an array of summaries
`[{"id", "displayName", "types": ["ns:Type"]}]`, with `value` when listed by `attr`; read an object
for its attributes, or several at once with `POST /v1/objects/batch`. `GET /v1/types` names the
types of the active modules with their required attributes; `GET /v1/types/{type}` gives one type
in full (value types, enum values, content, texts, the references that end at it).

## Uploads

A file is uploaded first and assigned afterwards: the upload takes one file and returns one handle
`upl_…`, nothing else (no object, no assignment). An order then assigns it with the `content`
operation. If the order fails, nothing came into being and the handle can be used again.

```sh
# small files: one request
curl -X POST -H "Authorization: Bearer $TOKEN" --data-binary @r-1.pdf "$SERVER/v1/uploads?single=1&mediaType=application/pdf&filename=r-1.pdf"
# large files: open, send parts (any order, a repeat of the same part changes nothing), complete
curl -X POST -H "Authorization: Bearer $TOKEN" -d '{"sha256": "<optional>", "mediaType": "application/pdf", "filename": "r-1.pdf"}' $SERVER/v1/uploads
curl -X PUT  -H "Authorization: Bearer $TOKEN" --data-binary @part1 $SERVER/v1/uploads/upl_…/parts/1
curl -X POST -H "Authorization: Bearer $TOKEN" -d '{"parts": 2}' $SERVER/v1/uploads/upl_…/complete
```

* `mediaType`, `filename` and `sha256` are optional when opening (body, or query with `?single=1`).
  A `content` operation that names no `mediaType` or `filename` takes them from the upload
  (`content.media_type_missing` if neither has one). A `sha256` that is not 64 hexadecimal
characters is `upload.bad_checksum`; one that does not match the bytes is `upload.checksum_mismatch`.
* Completing assembles the parts (the upload shows `completing` meanwhile); a second `complete`
  while it runs is `upload.completing`, after it the same answer again.
* Parts are numbered from 1 without gaps and may have any size up to the part limit (there is no
  minimum; equal parts of e.g. 8 MiB with a shorter last one are usual). `complete` with `parts` names missing parts (`upload.incomplete`, `missing`); with a
  `sha256` (at open or complete) the assembled file is checked, and a mismatch keeps the upload open
  (`upload.checksum_mismatch`: send a missing last part and complete again). Other bytes under a part
  number already sent are `upload.part_conflict`.
* Downloads (`GET /v1/objects/{id}/content` and files of aspects backed by content) answer one range per request; a `Range` header that is not a single `bytes=` range is
  ignored and the whole content is sent (as HTTP allows), an unsatisfiable one gives 416.
* `GET /v1/uploads/{id}` shows state (`open`, `complete`, `consumed`, `expired`) and, while it is
  open, the parts received, so an interrupted transfer can resume with the missing parts (after
  `complete` the list is empty).
* A handle belongs to the account that opened it; others get `upload.not_found`. It is used up by its
  first assignment (`upload.consumed`) and expires unassigned after the time in [Limits](#limits)
  (`upload.expired`). One exception: in the operation a request starts
  (`POST /v1/modules/{name}/ops/{op}`), a carrier handle (`impersonate`) may assign an upload of
  the caller whose handle stands anywhere in the request's parameters as a string `upl_…` (a drone
  hands a file over with `"upload": "upl_…"`). Hooks and operations called from module code never
  get this, whatever their parameters hold; any other handle stays `upload.not_found`, and an
  upload of another account stays `upload.not_found` also when its handle is in the parameters.
* `DELETE /v1/uploads/{id}` deletes an own completed upload that was never assigned (`204`); it no
  longer counts against the open uploads. An open upload gives `upload.incomplete`, an assigned
  one `upload.consumed` (409), an expired one `upload.expired`, another account's `upload.not_found`.

## Idempotent requests

`POST /v1/orders`, `POST /v1/modules/{name}/ops/{op}`, `POST /v1/uploads` and
`POST /v1/uploads/{id}/complete` take a header `Idempotency-Key` (1 to 255 visible characters, e.g. a
UUID). Keys belong to the account. The first request with a key runs; a repeat with the same key on
the same endpoint and the same body returns the stored answer with `Idempotent-Replay: true` and
writes nothing. For orders and module operations the answer is stored in the same transaction as
the data, so a repeat after a crash or a lost connection finds it. The same key with another endpoint or body is `409 idempotency.conflict`; a repeat
while the first request still runs is `409 idempotency.in_progress`. Only successful answers are
stored: after an error (4xx or 5xx) the key is free again. The client library and the tools send a
fresh key with every order.

## Endpoints

| Method and path | Purpose |
|---|---|
| `POST /v1/objects`, `PATCH`/`DELETE /v1/objects/{id}` | single-operation shortcuts (`?dry_run=true`) |
| `POST`/`DELETE /v1/objects/{id}/types/{type}` | attach / detach a type |
| `POST /v1/objects/{id}/move` | move to a room |
| `GET /v1/objects/{id}` | current state, readable parts only; `?at=<version>` for history |
| `POST /v1/objects/batch` | `{"ids": [...], "references"?: true}` (at most 200, with `references` at most 50, `objects.too_many`): `{"objects": [...], "missing": [...]}`, each object with `_version`; ids that do not exist or are not readable are in `missing`. With `references: true` each object carries `references` (end → ids of readable objects, at most 100 per end, as `query` in module code) and `referencesTruncated`: the ends with more readable objects than returned (ends the caller cannot read are skipped; an end with more than 500 links may be listed after scanning those) |
| `GET /v1/objects/{id}/versions` | every version the object had, up to its `_version`: `{"version", "at", "account", "kinds"}`, oldest first. `kinds` names what changed in it: `created`, `state` (deleted or restored), `attributes`, `type` (attached or detached, also later detached types), `content`, `text`, `reference` (a link made or ended). Each kind only for the parts the caller may read; a version whose changes the caller may not read in detail stays in the list as `{"version", "at", "kinds": ["hidden"]}`, without account. `created` and `state` count as detail of the whole object: only a caller who reads every type it carries sees them, and only such a caller sees the account of the first version (the creation), also when it shows through a readable part. Types of modules inactive in the tenant do not count. A link whose other end the caller cannot read shows as `hidden`; per page at most 200 other ends are checked, links to further ones show as `hidden` as well. Paged: `?limit=` (1 to 1000, default 1000), `?after=<version>` for the next page, its value in the header `I3cm-Next` (absent at the end); `?newest=true` lists newest first |
| `GET /v1/objects/{id}/ends/{end}` | objects at a named reference end (`limit`, `offset`); the header `I3cm-Next` carries the offset of the next page and is absent at the real end. Unreadable objects are left out after paging, so a short or empty page is not the end: page on with `I3cm-Next`. Paging this way counts the links at the end, unreadable ones included (how many there are, not who they are) |
| `GET /v1/objects/{id}/content` | binary content, streamed; `Range: bytes=…` gives 206 with `Content-Range`; `ETag` is the SHA-256; `Content-Disposition` carries the file name, for names beyond ASCII as `filename*=UTF-8''…` (RFC 5987) with an ASCII stand-in in `filename` |
| `PUT /v1/objects/{id}/content` | write content directly (`Content-Type`, `X-Filename`); deprecated, answered with `Deprecation: true`: use uploads |
| `POST /v1/uploads`, `PUT /v1/uploads/{id}/parts/{n}`, `POST /v1/uploads/{id}/complete`, `GET /v1/uploads/{id}`, `DELETE /v1/uploads/{id}` | uploads (see [Uploads](#uploads)) |
| `PUT`/`GET`/`DELETE /v1/objects/{id}/texts/{textType}` | texts, e.g. `base:mail.md` (DELETE ends the text); `GET` names the text `<id>.<textType with : and / as ->.md` in `Content-Disposition` |
| `POST /v1/references`, `DELETE /v1/references/{reference}/{id}` | link / unlink |
| `GET /v1/me`, `GET /v1/me/groups` | me and my groups (resolved through subgroups); `GET /v1/me` carries `_tenant: {id, name, development, timeZone, effectiveTimeZone}` (`effectiveTimeZone`: the tenant's zone, else the server's `I3CM_TIMEZONE`, else `UTC`) |
| `PUT /v1/tenant/time-zone` | `{"timeZone": "Europe/Berlin" \| null}`: the zone `today()` is the calendar day of (tenant administrators; others get `rights.denied`, an unknown name `tenant.bad_time_zone`); in force from the next query, audited |
| `GET /v1/groups/{id}/members` | members, `?transitive=true` |
| `GET /v1/rooms` | module rooms by name and `root` |
| `GET /v1/rooms/{id}/children`, `/objects`, `/path` | room tree |
| `GET /v1/types` | types of the active modules: `[{"type", "abstract", "extends", "required": [...], "attributes": {"name": "kind"}}]` |
| `GET /v1/types/{type}` | one type in full and the references that end at it (`type.unknown` for a type of no active module) |
| `GET /v1/locks` | the caller's locks (see [Locks](#locks)) |
| `GET /v1/types/{type}/objects` | list by one attribute: `attr`, `eq` or `from`/`to`, `desc`, `limit` (without `attr` ordered by object id); paging by key with `after=<last id>` (or `offset` for short lists); or `where=<filter>` in the filter language (`active = true`, `@ns:name`), only readable objects, ordered by id, paged with `after` and `limit` (at most 500), combinable with `attr` together with `eq` or `from`/`to` (the intersection of both, one query; the values follow the attribute's type: an integer or decimal only as digits, a boolean as `true` or `false`, else `value.invalid`), not with `attr` alone, `desc` or `offset` (`list.where_combined`); an invalid `where` gives the error of the filter language |
| `GET /v1/types/{type}/groups` | counts per `unit` (year, month, day) of a date attribute `attr` |
| `GET /v1/catalog`, `GET /v1/profiles` | catalog and profiles |
| `POST /v1/assignments` | `{"profile": "fibu:accountant", "carrier": "<group or account>"}` |
| `GET /v1/assignments`, `DELETE /v1/assignments/{id}` | current assignments (`?carrier=` filters), end one |
| `POST /v1/tokens` | `{"account": "<id>", "label": "...", "ttl": 90}` issues a token; see Tokens |
| `GET /v1/tokens`, `DELETE /v1/tokens/{id}` | list (without secrets), revoke |
| `GET /v1/metrics` | requests served by this server process |
| `GET /health` | liveness, no token |
| `GET /v1/version` | version and source revision, no token |
| `GET /v1/objects/{id}/eval?expr=` | evaluate a path (FHIRPath, profile views) on an object |
| `GET /v1/aspects` | aspects |
| `GET /v1/aspects/{aspect}/children?node=&after=&limit=` | children of a node; empty `node` is the entry; every listing is paged by key (`after` = last node id of the previous page; `offset` still works for short lists) |
| `GET /v1/aspects/{aspect}/path?node=` | the chain of nodes from the top of the view down to `node` (to open a tree at a node) |
| `GET /v1/aspects/{aspect}/node?node=` | details: name, description, attributes, files, tabs, functions (each `{name, label}` with `op` or `url`) |
| `POST /v1/aspects/{aspect}/function?node=&name=` | run a function of a node that names an operation, see [Functions of a node](#functions-of-a-node) |
| `POST /v1/aspects/{aspect}/locate` | where objects stand in the view: `{"ids": [...]}`, see [Locating objects](#locating-objects) |
| `GET /v1/aspects/{aspect}/data?node=o:<id>` | the data of an object node as raw values, with the rights of the view: `{"aspect", "node", "id", "types", "attributes": {key: [values]}, "tabs": {key: [{"node", "id", "cells": {key: [values]}}]}}`, keys as the aspect names its attributes, tabs and columns; rows the caller cannot read are absent; a group node is `aspect.bad_node` |
| `GET /v1/aspects/{aspect}/file?node=&name=` | a file of a node |
| `PUT /v1/aspects/{aspect}/file?node=&name=` | write a file of a node: the content or text behind it (one order) |
| `PUT /v1/aspects/{aspect}/index?node=` | write the index of an object: changed values in the front matter become an update (one order) |
| `POST /v1/aspects/{aspect}/drop?node=&name=` | a new file in a folder whose sub node declares `dropType`: creates an object with the bytes as content, linked over the folder's reference end |
| `GET /v1/aspects/{aspect}/tab?node=&tab=&offset=&limit=&sort=&desc=&format=` | one tab of an object node or a group node: `{key, label, columns, total, rows: [{node, displayName, type, cells}]}`, paged (default 100, at most 1000), sorted by the server by column index `sort` (`desc=true` descending; numbers, integer and decimal attributes and amounts by value, other values (also number-like text) as lower-case text, empty cells last in both directions; in a group tab a plain attribute of the entry type sorts in the database); `format=csv` or `format=xlsx` returns **all** rows as a download (CSV: UTF-8 with BOM, RFC 4180; a tab without columns exports the display names; a group tab exports at most 20,000 rows, `aspect.tab_too_large` beyond). The node details of a group list its tabs with empty `rows`; read them here. A group without an object the caller can read is `404 aspect.no_group`, the same as a group that does not exist, on every route that takes the node (details, tabs, `path`, `entry`, `index`, `children`). Pages of a tab may hold fewer rows than `limit` while `total` is higher (an object that can no longer be shown is left out), so page by `offset` until `offset ≥ total`. A group export reads every row one by one and keeps them in memory; it may take a while for large groups |
| `GET /v1/aspects/{aspect}/index?node=&name=` | the index of a node (Markdown, see below) |
| `GET /v1/aspects/{aspect}/entry?node=&name=` | the node itself with the metadata of a listing |
| `POST /v1/aspects/{aspect}/files` | several files at once: `{"items": [{"node", "name"}, {"node", "index": true, "name"}]}`, answers `[{"data": "<base64>"}, …]` |
| `POST /v1/tools/{tool}`, `POST /v1/tools/exec` | the Unix tools on the data, see [tools.md](tools.md) |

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

**Equal names.** `name` need not be unique within a listing; clients that need unique names
(FUSE, tools) resolve collisions over the complete listing: an entry whose `name` occurs more
than once takes its `fallbackName`, names that still collide stay plain for the smallest node id
and get ` ~2`, ` ~3`, … in node id order. The result does not depend on the order of the listing,
so a name always means the same object (`i3cm_tools::project`). An index shown under such a
name links relative to that name and has its own `ino`.

The **index** of an object node is a Markdown file: front matter with `_id`, `_type`, `_room`
and the readable attributes, then the display name, the description and the references as
`[[target|label]]` links. Targets below the node (its sub nodes and folders) are relative to the
directory name given as `name` (default: the node's `name`) and name exactly the entry a listing
shows (collisions resolved as above), everything else is `/_id/<id>`.
The index of a group or folder is its name as a heading. `GET /v1/aspects` reports `size` and
`ino` of the index of each aspect's entry.

Built-in views need no definition and are listed before the module aspects:

- `_id`: every object by its id; the entry lists nothing. Ids are addresses, view paths
  are not: store ids, never paths.
- `_type`: types with object counts, then their objects. Below an object: its content
  (named by its file name, else `content`), its texts, and one folder per named end that holds
  objects. Object details show `_id`, `_room`, `_type`, `_createdBy`, `_createdAt`, `_changedBy`,
  `_changedAt` and all attributes.


## Filters and rights conditions

One filter language serves the condition `when` of a right, the `where` of an aspect, named filters
and queries. It translates into SQL; what does not translate is refused when the catalog is loaded.

* `today()` is the calendar day in the tenant's time zone (`timeZone`, see `PUT /v1/tenant/time-zone`;
  else `I3CM_TIMEZONE`; else UTC), in every query, view, named filter and rights condition alike:
  a right with `due <= today()` changes at midnight local time. `now()` is a point in time and does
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
* `exists()`, `empty()` on attributes and reference ends; `and`, `or`, `not()` (also `not(x)`); the
  logic is two-valued: a comparison with an absent value is false, so its `not()` is true;
* list attributes: `list = v` is true when the list contains `v`, `list != v` when it does not
  (also when the list is absent), `list in ('a', 'b')` when it contains one of the values;
  `list.count()` compares the number of values like a whole number (an absent list counts 0);
  `list.empty()` is true for an absent or empty list, `exists()` for one with a value; other
  comparisons of a list (`<`, `>`, a list with another attribute) are refused (`path.bad_filter`).
  This holds in rights conditions as well;
* paths over reference ends with at most 3 steps, to `%me` (`applicant.team.leader = %me`) or to an
  attribute of the object reached (`applicant.team.name = 'a'`, true when some object reached matches);
  `_room` is a step to the room the object lies in directly (a `base:Room`), from there on over
  ordinary references: `_room.roomProject.projectMembers = %me` gives a right on every object in a
  project's room, and none after it was moved out (checked at reading). A right on `*` may carry such
  a condition (a path that starts with `_room`): it then holds for every type in the room, except
  that it only reads the structural types `base:Room`, `base:Group`, `base:GroupMembership`,
  `base:Carrier` and the account types (`base:Account`, `base:PersonAccount`, `base:AgentAccount`,
  `base:DroneAccount`, `base:DroneConfig`): writing, creating or deleting those needs a right that
  names them (otherwise a room member could move a subroom, and the rights that hang on it, by
  relinking `parent`). The reference from the room to the object the path goes on to
  (`roomProject` above) needs `remove` on rooms in that room to link or unlink (see
  [References, rights and deletion](#references-rights-and-deletion)). Known limit: references
  further along the path that touch no room (`projectMembers` above) are linked like any other
  reference, with write on one end and read on the other. Whoever may write the project may add
  members to it, himself included, and with that reach what lies in its room. Give write on such
  objects only to those who may decide this, or let the module change these references through an
  operation that checks who asks. Other conditions need named types. The same limit holds for plus rights only: a block or minus right on
  `*` with a condition stops the structural types as well. It counts as one of the 3 steps; there is no search up the room tree
  (`_room.parent…` names the parent, so a member list two room levels up takes 4 steps and is
  refused: keep a reference from the inner room to its project instead). A room is never `%me`
  (`_room = %me` is `path.bad_room_step`). `_room` in the middle of a path is the room of the object
  reached. Moving an object out of a room needs `remove` without a condition there; rights that hold
  only through `_room` do not let anyone take things out;
* `<path>._createdBy = %me`: the object reached was created by the caller
  (`applicant._createdBy = %me`);
* texts and content: `_texts.<text type>.exists()` / `.empty()`, `_content.exists()`,
  `_content.mediaType in (…)`, `_content.size > n`, `_content.sha256 = '…'`; media types are stored
  in lower case without parameters (`Text/Plain; charset=UTF-8` is stored as `text/plain`), so
  compare with that form;
* the object itself: `_id = %me` (the object is the caller's account or one of its groups),
  `_createdBy = %me` (created by the caller), `_createdAt` compared like a date-time
  (`_createdAt > today() - 30 days`);
* attributes of attachable types (`@requires` on the entry type) by their name; when the type is not
  attached the attribute is absent (`empty()` is true, comparisons are false); attributes of hosts an
  object is guaranteed to carry (`@requires` with one type, `@requiresAll`, `@imprintsOn` with one
  type) are names of the type itself, in filters as in name rules (display names);
* named filters: `@name` (a filter of the module that writes the condition, view or filter) or
  `@ns:name`, defined in the module's catalog (see [modules](modules.md)); a named filter on a type
  applies to its subtypes as well. Named filters and attachable types of modules not active in the
  tenant do not exist for its filters.

`%me` is the account or any of its groups. A **right with a condition** applies only to objects for
which it holds; conditions are plus rights on named types and grant read, write and delete on existing
objects, and create and place on the **end state of the order**: a conditional `create` (or `place`)
is decided after all operations of the order, on the object as it then is (with its links), so
"create documents below a step whose lead I am" is one order of `create` and `link`; a refused one
answers `rights.denied` with the object's `id`. Remove and grant need unconditional rights. A right on a type applies to that
type's part of every object carrying it, also of objects of a subtype; the subtype's own part needs a
right on the subtype. A **query** over the API or from module code (`where` of `query`) may follow one
reference to `%me` but no longer paths (`query.path_not_allowed`), also not inside a named filter it
refers to: paths in queries could reveal objects the caller cannot read. For the same reason values of
other type parts of the object (supertype, host and attached types, their texts) count in a query, and
in the attribute filter of `find`, only where the caller may read that part; elsewhere they are
absent. Module code can ask `query` for the references of each result with `"references": true`.

Lists combine the rooms with unconditional rights and each condition as separate branches of one
`UNION` (no `OR` in a query) and page by key, so every page costs the same. Measured with 100,000
objects, pages of 50, a condition with `or`, `not()` and a path of three steps: p95 3.8 ms (2.9 ms
when nothing matches).

## References, rights and deletion

References have no direction; the end that declares a reference in TypeScript only names it.

* **Linking or unlinking** a reference needs write on one of the two objects (create for an object of
  the same order; rights paths count) and read on the other, from either side. An end at the caller's
  own account (or one of its groups) needs no read right. References to rooms over rights paths and
  the room tree need more (below).
* **Unlinking without link ids:** `{"op": "unlink", "id": "<object>", "end": "duplicateOf"}` ends
  every link at that end of the object (seen from it), `"target": "<object>"` only the one to that
  object (`reference.not_found` if there is none). The form with `reference` and the link `id` stays.
* **Unique per room:** an attribute with `@uniqueIn("room")` is unique among the current objects of
  the type in the same room, checked on the end state of the order (`integrity.not_unique` with
  `existing`, the id of the other object, if the caller may read it).
* A reference is **rights-relevant** when a condition of some profile runs over it. Linking or
  unlinking it needs nothing more than any other reference, unless one of its ends is a room:
  writing data never grants rights. The profiles decide who may write which object (who may set
  `Team.leader` is whoever may write the team), and the tenant administrator decides who gets a
  profile. A module should therefore not give write on objects its own rights paths depend on to
  the people those paths favour.
* **A rights-relevant reference with a room at one end** (`Project.room` with a condition
  `_room.roomProject.projectMembers = %me`, or a reference to `*` whose end is a room) passes on
  what lies in the room when it is linked and withdraws it when it is unlinked. Both need `remove`
  on rooms (`base:Room`, or `*`) in that room, without a condition, and write on the other end
  (create for an object of the same order). For a room created in the same order, `create` on
  rooms where it is created serves instead of `remove` (write does not). Reading the room is not
  enough, and neither is write on it. A refusal is `rights.denied` with `art` `remove` and the
  `room`. Exception: deleting the object at the other end (or the room) ends the link with the
  right to delete alone; deleting only withdraws what the link gave, it hands on nothing.
* **The room tree** (`base:Room.parent`): taking a room out of its parent (unlinking `parent`)
  needs `remove` on rooms in that parent; hanging it under a parent (linking `parent`) needs
  `place` on rooms in the new parent, and read on it. Moving a room is both, in one order: unlink
  `parent`, link the new one. A room created in the same order needs `create` on rooms in the new
  parent instead of `place`. Rights in a room cover what lies in it, not the room itself: write on
  a room renames it but does not move it. A room that has a parent gets no second one
  (`room.has_parent`): unlink first, in the same order. An existing room without parent (not
  unlinked earlier in the order) is hung in only with `remove` on rooms in it as well, since that
  hands on what lies in it. The root never gets a parent (`room.root_fixed`). Rights at the root
  count for every room, also for one whose chain of parents does not reach the root (no parent,
  or a cycle left by an earlier version); a cycle is repaired by unlinking `parent` of one of its
  rooms and linking it outside. Changes of the room tree run one at a time per tenant and read the
  tree inside the transaction, so two orders cannot close a cycle crosswise; the kernel refuses a
  parent that would close one (`room.cycle`). A block on `remove` in the old parent or on `place`
  in the new one stops the move. A refusal is `rights.denied` with `art` `remove` or `place`
  (`create` for a new room) and, for `place`, the new parent as `room`; `room.has_parent` and
  `room.root_fixed` come only after the rights (place in the new parent, read on both rooms)
  held. A room created under a conditional `create` is hung in on that right too (decided on the
  end state). The lock on the room tree is held until the order commits, so put room operations
  at the end of an order: other orders that change rooms of the tenant wait meanwhile, and one
  that locked the same objects before may end as `order.retry` (safe to repeat). A room without
  parent can be hung in by whoever holds `place` and `remove` on rooms at the root, but what lies
  in it gets no rights from the root until it is hung in again.
* `place` and `remove` on rooms are meant for the module's carrier: users ask the module to move
  or link rooms through its operations, which check who may. Until modules name these rights in
  their profiles, a module's carrier holds them wherever one of its profiles gives it write on
  rooms (an unconditional right on `base:Room` or `*`), in the same room, also through a group it
  is a member of; a person holding the same profile does not. The tenant administrator (`base:admin`) holds them everywhere.
* Group memberships need `grant` on the membership.
* **Deleting** an object ends all its references at both ends. It is refused only if an object at the
  other end would fall below the minimum of its end (`integrity.violated`, `cardinality.violated`).
  Parts (`@partOf`) are deleted with their whole; the right to delete the whole suffices.
* A **room** is deleted only when it is empty: no live object in it and no child room
  (`room.not_empty` with the counts); objects deleted or moved earlier in the same order no longer
  count.

## Writing through views

Every write is one order: rights, required attributes and checks apply, all or nothing.
Writable are the content of an object, its texts and the attribute values in the front matter
of its index; the reserved fields and the body (references) are not writable through the index
(`index.reserved_field`, `index.body_readonly`; references are changed with orders). A file
copied into a folder with `dropType` creates an object; required text attributes named
`filename`, `name` or `title` take the file name. `sed -i` on files of the tree (tools) runs on
the server as one order over all files.

## Tokens

A token belongs to an account; the server stores only its hash. Without `account`, a caller
issues a token for itself; it needs no right and never expires later than the token of the
request. A token for another account needs the right to grant rights. `ttl` is in days
(default 90, at most 365). Tokens created on the command line expire as well:
`i3cm-server create-token <tenant> <login> [--ttl <days>]` (default 90, at most 365); the first
token printed by `init-tenant` is a start key valid for one day. `GET /v1/tokens` lists the caller's tokens, or all tokens of the
tenant with the right to grant rights (`?account=` filters). The list holds the device tokens of
signed-in people too: `kind` is `bearer` for a token and `device` for a browser's cookie (label: the
device name). `DELETE /v1/tokens/{id}` revokes a token at once; revoking it again answers the same
(idempotent). A token unused for 90 days lapses (`auth.unused_token`). The tokens of a deactivated
(`deactivated: true` on the account) or deleted account are refused (`auth.account_inactive`); after
reactivation they work again.

**The last administrator is protected.** An order, or the end of an assignment, that would leave the
tenant without an active account able to grant rights at the root room is refused with 409
`tenant.last_admin` (deleting, deactivating or detaching that account, deleting or unlinking its group
or membership, ending the profile assignment or adding one with `-` or `block` rights). A deactivated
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
- `POST /v1/invitations/redeem {"secret", "deviceName"?, "replace"?}` needs no token but the header
  `X-I3cm-Request: 1`. It succeeds once (`invitation.used`, `invitation.expired`, `invitation.revoked`,
  `invitation.unknown` otherwise; of two concurrent attempts exactly one wins). A browser that is
  signed in already gets 409 `invitation.session_active` until the request says `"replace": true`
  (no silent switch to another account). The answer sets the cookie `i3cm_device` (`HttpOnly`,
  `SameSite=Strict`, `Path=/v1`, `Secure`) and names account and device; the token is never in the body.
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
  no pass is issued.
  The browser posts the token to `actionUrl` into an iframe (the module `office` does that). `view`
  needs the right to read the content, `edit` the right to write it.
- `GET /v1/office` answers whether an office is set up, its origin and the extensions it opens per
  action: `{"configured": true, "origin": "https://office.example.com", "extensions": {"docx":
  ["edit", "view"], …}}` (`{"configured": false}` without one).
- **The pass has no rights of its own.** Every WOPI call checks the current rights of the account the
  pass was issued to; a withdrawn right or a deactivated account counts at once. A pass for another
  file answers 401, an expired one 401 `wopi.session_expired`. A `view` pass refuses every writing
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
  `X-I3cm-Buffer-Locked` (`true` while the lock runs); 404 `wopi.no_buffer` without one. When a
  buffer was not taken at the end of its lock, or the closing save was refused,
  `POST …/wopi-buffer/adopt` makes the buffer the new version (an order like any save) and
  `DELETE` discards it; both answer 409 `lock.held` while the lock runs.
- **Conflicts.** A PutFile whose `X-COOL-WOPI-Timestamp` (or `X-LOOL-WOPI-Timestamp`) differs from the
  `LastModifiedTime` of the stored content answers 409 with `{"COOLStatusCode": 1010}`.
- **Proof keys.** Every call must carry the office's proof (`X-WOPI-Proof`, `X-WOPI-ProofOld`,
  `X-WOPI-TimeStamp`, at most 20 minutes old), checked against `I3CM_PUBLIC_URL`, with the current and
  the previous key of the discovery. A call without a valid proof answers 500 and is logged.

## Modules

| Method and path | Purpose |
|---|---|
| `GET /v1/modules` | Installed modules: requires, mandatory, developmentOnly, active in the tenant, operations; `ui` (entry of the browser code, `<ns>.js`) and, with it, `i18n` (the module's texts); `template` (true when the module brings a template file `modules/<name>.html`; the web interface asks for the file only then); `loaded` and `trusted` (false on a development instance for a module whose package is not signed by a trusted key). A module installed but not loaded is listed with `"loaded": false` and `loadError` (`error_id`: `profile.guardian_not_allowed`, `module.untrusted`, `module.bad_part`; `hint` for tenant administrators only). `stale` is `{error_id: "module.stale", description, hint}` when the container answering runs an older module state than a live container started later: it serves the tenant as that one left it and changes no profiles (during a rolling deploy), else null |
| `GET /v1/ui/modules/{path}` | Files of the installed modules' UI, without a token: templates `<ns>.html`, browser code `<ns>/….js` (from the packages), of loaded modules only and, for a module loaded from a checked package or bundle, only while the file is unchanged; 404 `ui.not_found` otherwise |
| `GET /v1/modules` (versions) | Each module also carries `version` and `sha256` of the package this container loaded (version from the installation history); when another package was installed after it (a container with its own modules volume), `latest` holds that one's `version` and `sha256`, otherwise `null`; a module without one carries the version it declares (`module.version`, `null` if it names none; `base` the kernel's) and no `sha256`; `"bundled": true` when it was loaded byte for byte from the image's bundle |
| `POST /v1/modules/{name}/activate` | Activate a module in the tenant (needs `grant` at the root); `?dry_run=true` runs the same checks and computes the same answer (with `"dry_run": true`), then rolls back: nothing of the module is created, and an activation that would fail fails with the same error. A dry run does not run the module's `activate` hooks (module code may reach beyond the order), so a hook that would refuse is not seen in it |
| `POST /v1/modules/{name}/schedules/{op}/run` | Run a declared schedule once now, in a development tenant only (`module.development_only` elsewhere), for tenant administrators only (`rights.denied` otherwise). It runs as the scheduler would, as the module's first carrier, with the parameters `scheduled` (now) and `onDemand: true`; a deactivated carrier does not run, and a run of the same schedule in progress answers `module.schedule_running` (409). The audit trail records who asked as an account (action `schedule_run`). Answer: `{"result": ..., "identity": "<carrier>"}` |
| `POST /v1/modules/{name}/ops/{op}` | Run an operation of the module as one order; body: JSON params. A `_context` in the params is dropped: the key is the kernel's, set only for a function run at its node ([Functions of a node](#functions-of-a-node)). A module whose last sync failed in the tenant, or whose lifecycle hooks have not run for its installed version there (a failed upgrade, a server without module code), answers `module.upgrade_pending` (409), as do its schedules, orders that would run its hooks and calls to it from other modules, until a sync succeeds. An operation declared `hookOnly` answers `module.hook_only` (400): only the module's hooks run it ([modules](modules.md#module-code-webassembly)) |
| `GET /v1/modules/{name}/sources` | The module's sources (`{module, files: [{path, text}]}`, paths `i3cm/...`) if its package carries them; for modules active in the tenant, in a development tenant for every installed module |

With module code loaded (`--modules-dir`), every write runs the hooks of the modules around each
operation: `POST /v1/orders`, the single-operation shortcuts (`POST`/`PATCH`/`DELETE /v1/objects…`,
`/v1/references…`), writes to files of aspects (FUSE, `PUT /v1/aspects/{a}/file`, drops) and the tools.
Writes of content and texts (`content`, `text`, `PUT …/content`, `PUT …/texts/…`, files written
through views) run the hooks `on: "content"` and `on: "text"`; filter hooks run at the end of every
order (see [modules](modules.md)). Errors from module code come back with the module's error id and
the status it set (400, 404, 409 or 422; 400 otherwise); kernel errors module code passes on keep
their status.

## Development tenants and source checks (studio)

The operator allows development tenants per instance with `I3CM_ALLOW_DEVELOPMENT=true`; then
`i3cm-server init-tenant <name> --development` creates one. A module that declares
`developmentOnly: true` in `module.ts` can only be activated there (`module.development_only`).

`POST /v1/catalog/check` (development tenants only, for guardians or whoever may write
`studio:SourceFile`) checks module sources that are not installed yet:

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
`kernel:<path>`. The server needs `node` and typecat: `I3CM_NODE` (default `node`), `I3CM_TYPECAT`
(typecat.mjs), `I3CM_TYPES_DIR` (kernel type sources); the image sets them.

`i3cm-server catalog check [catalog.json]` runs the same checker on a catalog without a database
(exit 1 on an error).

## Operator surface

Separate from tenant tokens and off by default: with `I3CM_OPERATOR_TOKEN` (at least 32
characters) and a modules directory, the server also offers the operator calls,
authenticated with that secret: the registry's entries and installing from it
(`GET /v1/operator/registry`, `POST /v1/operator/modules/install`), the module sync of tenants
(state, a forced sync and its result), removing one object for good and removing unreferenced
blobs. The table of all seven calls is in
[the operator documentation](../operator/tenants-and-modules.md#the-operator-surface-over-http);
installing is also described in [modules.md](modules.md).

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

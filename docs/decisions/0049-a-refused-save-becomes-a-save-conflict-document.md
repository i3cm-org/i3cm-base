# 0049 — A refused save becomes a document of its own with a save conflict and a task

- Status: proposed
- Date: 2026-12-26
- Planned for: 0.13 (nothing of it is built yet)

## Context

Saving must never fail silently. Today a save that the kernel refuses leaves the bytes only in
the editor: the online office answers with an error the user may click away, a browser tab may be
closed, a client may give up. Places where a save is refused today:

- frozen: `wopi_may_write` (`wopi.view_only`), `wopi_buffer_put`, `wopi_lock`; in orders the
  freeze check of the write;
- lock lost: `wopi_put` finds no lease or another lock id (`PutResult::Conflict`), `lock.held`,
  `wopi.not_locked`;
- no right: `wopi_may_write` (`rights.denied`, art `write`) and the order's own check;
- outdated: the PutFile timestamp differs from `LastModifiedTime`, or the order answers
  `version.changed` (`PutResult::Stale`);
- hook: the order of the save fails in module code (`on: "content"` hooks);
- unreadable: `type_seen` / `may_content` (the object was deleted or may no longer be read).

Two further gaps: PutFile checks the right to write *before* it reads the body
(`wopi_check_write` in `put_file`), so a refused save never reaches the kernel's memory at all;
and an autosave buffer whose adoption fails at the end of its lock (rights, hooks) waits 7 days and
is then removed (`BUFFER_DAYS`) without anybody being told.

The online office and other editors (desktop clients, module pages) share the problem,
so its answer belongs to the kernel. The `tasks` module is mandatory and bundled, so the kernel can
rely on `tasks:Task` being in the catalog of every tenant.

Routes that do not exist yet are written relative to `/v1` in this record
(`POST save-conflicts/{id}/keep`); the api.md text will carry the full path.

## Decision

1. **A refused save becomes a new document.** When a save by a person is refused for one of six
   reasons, the kernel stores the bytes as a new object in that person's personal room (made by
   the kernel when the person has none yet, as the first `PUT /v1/settings/{module}` does), carrying
   `base:SavedDocument` (content) and the kernel part type `base:SaveConflict`, and attaches a
   `tasks:Task` for that person. The caller gets an answer that says so (points 5 and 8). Saves by
   agents and drones are not diverted: they have no personal room and handle errors themselves.
2. **Data model.**

   ```ts
   /** Content kept by the kernel for a person: a document in the person's own room. */
   @ns("base") @noFreeze @hasContent()
   export class SavedDocument {}

   /** Why a save did not reach its object. Written only by the kernel. */
   @ns("base") @noFreeze @requires(SavedDocument)
   export class SaveConflict {
     @indexed original!: string;      // id of the object the save was meant for (no reference)
     originalName?: string;           // its display name when the save was refused
     versionAtOpen?: number;          // what the editor started from; empty if unknown
     versionAtSave?: number;          // the object's version when the save was refused
     reason!: Enum<"frozen" | "lock_lost" | "denied" | "outdated" | "hook" | "unreadable">;
     text!: string;                   // short, no content: the kernel's or the hook's message
     source!: Enum<"wopi" | "api">;
     savedAt!: DateTime;
     @indexed saveKey!: string;       // point 6
     taskPending?: boolean;           // the task could not be attached yet (point 4)
   }
   ```

   `original` is a plain id, not a reference: a reference would protect the original from
   deletion (`object.referenced`) and would let the case reveal objects the person can no longer
   read. It is not a failure record: no attempts, no error list, no log.

   When several reasons hold, the first of `unreadable`, `denied`, `frozen`, `lock_lost`,
   `outdated`, `hook` is recorded (today the office route checks frozen before the rights), so a
   case tells nothing about an object the person may not read. For `unreadable` the kernel reads
   nothing of the original at the refusal: `versionAtSave` stays empty, and `originalName`, the
   file name and the media type of the new document are those the person last saw (for the
   office: recorded with the pass; for the route: the request's), never the current ones. The
   bytes are the caller's alone; the kernel copies no content of the original into the document.
3. **Rights.** The document lies in the personal room. `base:self` grows by `read`, `history`,
   `write` (content and texts) and `delete` on `base:SavedDocument`, `read` on `base:SaveConflict`
   and `read` on `tasks:Task`, in the personal room only. Only the kernel attaches, changes or
   detaches `base:SaveConflict` (`saveconflict.kernel_only` for every order) and creates
   `base:SavedDocument` there. Nobody else reads the document or its part, with the exception of
   point 9. The personal room gives up "settings only": it holds the person's settings and their
   saved documents.
4. **The task.** The kernel attaches `tasks:Task` to the new document in the same order that
   creates it: `subject` from the kernel's texts ("Not saved: {originalName}"), `status: open`,
   `assignees` the person; the task's action is the commands of point 7, so nobody ticks it off.
   The tasks module's hooks run as for any order. When the attachment fails (tasks not loaded in
   the tenant, its hook refuses, `module.upgrade_pending`), the document is created anyway in a
   second order with `taskPending: true`; the kernel's minute sweep (the one that adopts expired
   office buffers) attaches it later. The document is the guarantee; the task is the notice.
5. **WOPI PutFile.** The body is read after pass and proof, and also when the right to write
   fails, within the same byte budget (`IN_FLIGHT`). A `view` pass, an unknown token, a
   deactivated account, a failed proof, a body over `MAX_FILE_BYTES` and errors that are not
   refusals (`tenant.busy`, which is a 409 today, 503 `wopi.busy` or a tenant still syncing,
   5xx) are answered as today and create nothing: the office still holds the document and
   retries or shows the error. An
   autosave that is refused creates nothing either; the office sends a regular or exit save
   later. A regular or exit save that is refused for one of the six reasons creates the
   conflict, and the office gets the status it already understands, so it shows its own message:

   | Reason | Answer to the office |
   |---|---|
   | frozen | 401 (as today, `wopi.view_only`) |
   | denied, unreadable | 404 (as today, `rights.denied` / `object.not_found`) |
   | lock_lost | 409 with `X-WOPI-Lock` (current or empty) |
   | outdated | 409 `{"COOLStatusCode": 1010}` |
   | hook | 500 with `X-WOPI-ServerError: <text>` (today: the status of the hook's error) |

   Every such answer carries `X-I3cm-Save-Conflict: <id>`. The office's message is generic, so
   the page around the office frame (module `office`) asks
   `GET save-conflicts?original=<id>&since=<time the page opened>` after a save error and
   shows "Your changes were kept as a separate document; see your Inbox". A pass now records
   `versionAtOpen` (the object's version at `POST …/wopi-session`). An expired pass still diverts
   a regular save (reason `lock_lost`): it names the account and the object, and a session of
   more than 10 hours is exactly where work gets lost. The proof is checked and the account must
   be active as for any call, nothing is written to the original, and the answer stays 401
   `wopi.session_expired`. This holds while the kernel still knows the pass: one day after its
   end (the rows are removed then), after which the token is unknown.
6. **Idempotence.** `saveKey` is the hex SHA-256 of account, original id, `versionAtOpen` (empty
   if unknown) and the SHA-256 of the bytes, each field with its length so that no two inputs
   run together. Among open conflicts of a tenant it is unique (a
   partial unique index on the part's table). A repeated save that would create the same key
   answers the existing conflict and creates nothing; this holds for the office's retries, which
   carry no `Idempotency-Key`, and for clients whose refused request is not stored by the
   idempotency store (only successful answers are). When a later save of the same account to the
   same original with the same bytes succeeds (the user chose "overwrite" in the office), the
   kernel ends the open case with that key as `accept` would (point 7), without a second write,
   but only while the document still holds the bytes of the key (the person has not edited it
   since); otherwise the case stays. Two equal saves at the same time make one case: the second
   meets the unique index and answers the first's. The case keeps its first `reason` when a
   repeat is refused for another one.
7. **Commands.** Three kernel operations on a document with `base:SaveConflict`, declared on the
   type with `commands: true` so that the frame shows them on the object page and as the task's
   action. Only the person in whose room the document lies may run them.
   - `accept {expectVersion?}`: one order of the person that writes the document's content as a
     new version of the original (rights, locks, frozen and hooks as for any save, the bytes by
     their hash, no copy) and deletes the document with its task. `expectVersion` is the version
     of the original the person saw; the frame always sends it. If the order is refused, nothing
     changes and the answer is the refusal (`lock.held`, `version.changed`, …); the case stays
     open with its first `reason`.
   - `keep`: detaches `base:SaveConflict` and the task; the document stays in the personal room.
   - `discard`: deletes the document with its part and task.
   A document someone is editing in the office (a content lock) refuses `keep` and `discard` with
   `lock.held` like any delete; `accept` reads it at its current version.
8. **Generic save route** for other editors:
   `POST objects/{id}/save` with `{"ticket": "tk_…", "versionAtOpen": n, "mediaType"?,
   "filename"?}`, an optional presented lock (`I3cm-Lock`) and `Idempotency-Key`. It writes like
   the `content` operation with `expectVersions: {id: versionAtOpen}`. A lock that expired while
   the client was idle does not count against it: only another holder's running lock is
   `lock_lost`, and only a changed version is `outdated`. A refusal for one of the six reasons
   answers 409 `save.kept_apart` with `params.conflict`, `params.reason`; other errors as today.
   The existing routes (orders, `PUT …/content`, the mount) do not divert: their callers keep
   the bytes and get the error.
9. **Tenant administrators** list every open case of the tenant without content
   (`GET save-conflicts?all=true`: id, account, reason, `savedAt`, size, and `original` only
   when the administrator may read it; no `text`, no `originalName`) and may discard one
   (`POST save-conflicts/{id}/admin-discard`, a transaction with function `admin_discard`
   and a line in the audit trail). That is the one exception to "nobody else reaches the
   personal room".
10. **Account deletion.** Deleting an account deletes its personal room with the documents, as
    for settings. When open cases exist, the delete is refused once with 409
    `account.open_save_conflicts` (`params.cases`: up to 100 entries shaped as in point 9,
    `params.total`); repeated with `"confirm": ["save-conflicts"]` (order) or
    `I3cm-Confirm: save-conflicts` (shortcut), it deletes them. A dry run reports the same.
11. **Events and history.** Creation, `accept`, `keep`, `discard` and `admin_discard` are
    transactions with those functions; `accept` is also a version in the original's history.
    The original's history shows nothing of a refused save. The server logs the case (object,
    account, reason; never bytes or text).
12. **Limits.** Bytes as for the source (`MAX_FILE_BYTES` for the office, `MAX_UPLOAD_SIZE` for
    the route). Per person at most 100 open cases and 2 GiB in them (`MAX_SAVE_CONFLICTS`,
    `MAX_SAVE_CONFLICT_BYTES`); beyond that nothing is kept, which is loud, not silent: the
    office gets the status of the table in point 5 without `X-I3cm-Save-Conflict`, the route
    answers 409 `saveconflict.too_many` with `params.reason`. The count is checked before the
    body of a PutFile is read, so a full account costs no further memory.
13. **The adopt of an office buffer** at unlock or expiry that is refused for a reason of the
    table, when the buffer's writer is an active person, creates a case from the buffer
    (`source: "wopi"`) and drops the buffer, instead of letting it expire unseen.
14. **Feature** `save-conflicts` in `GET /v1/version` `features`, for `kernelFeatures`.

## Planned text for api.md

New section after "Online office (WOPI)":

> ### Save conflicts
>
> A save by a person that is refused because the object is frozen (`frozen`), its lock is held
> by someone else (`lock_lost`), the person may no longer write it (`denied`), someone saved in
> between (`outdated`), module code refused it (`hook`) or the object can no longer be read
> (`unreadable`) is not lost: the kernel keeps the bytes as a new document in the person's
> personal room, with the type `base:SavedDocument` and the part `base:SaveConflict` (`original`,
> `originalName`, `versionAtOpen`, `versionAtSave`, `reason`, `text`, `source`, `savedAt`), and
> attaches a `tasks:Task` for the person. Saves of agents and drones are not kept this way.
>
> - `POST objects/{id}/save`: save from an editor, `{"ticket", "versionAtOpen",
>   "mediaType"?, "filename"?}`, optional `I3cm-Lock`; written like `content` with
>   `expectVersions`; a refusal for one of the reasons answers 409 `save.kept_apart`
>   (`params.conflict`, `params.reason`).
> - `GET save-conflicts`: the caller's open cases (`original`, `since`, `limit`, `after`);
>   `?all=true` for tenant administrators: every open case, without content.
> - `POST save-conflicts/{id}/accept` `{"expectVersion"?}`: the content becomes the
>   original's new version and the case ends; a refusal leaves it open.
> - `POST save-conflicts/{id}/keep`: the document stays, the conflict part and the task go.
> - `POST save-conflicts/{id}/discard`: the document goes.
> - `POST save-conflicts/{id}/admin-discard`: the same for a tenant administrator, with a
>   line in the audit trail.
>
> The online office gets its usual answer (401, 404, 409, 500) with `X-I3cm-Save-Conflict`;
> the page around it asks `GET save-conflicts?original=…&since=…`. A repeat of the same save
> (same account, object, `versionAtOpen` and bytes) answers the open case again and creates no
> second one; a later successful save of the same bytes ends it. An expired pass still keeps a
> regular save. Per person at most 100 open cases and 2 GiB (`saveconflict.too_many`).
> Deleting an account with open cases needs `"confirm": ["save-conflicts"]`
> (`account.open_save_conflicts`). Errors: `saveconflict.kernel_only`, `saveconflict.not_found`
> (also for a case of someone else), `saveconflict.too_many`.

In "Settings of a person", the paragraph "Nobody else reaches the settings …" gets:

> The personal room also holds the person's saved documents (see "Save conflicts"),
> which only the kernel puts there. One exception reaches into it: a tenant administrator lists
> the open cases without their content and may discard one
> (`POST save-conflicts/{id}/admin-discard`). Nothing else of the room, and no setting,
> reaches the administrator.

and "In orders of the person: … any other type there `personal.type_not_allowed`" reads "any
other type there but a saved document's".

## Alternatives considered

- **Keep the bytes in the original's version history as a side branch:** versions are one line
  per object; a branch would touch every reader of history, frozen objects and redaction.
- **Keep the bytes in the autosave buffer:** one per object, 7 days, readable by everyone who
  may write the object; a case is per person and must outlive the object.
- **A module (office) does it:** other editors need the same, and only the kernel sees the
  refusal with the bytes in hand.
- **Store a failure record:** failures describe processing work that can be retried; a case is
  content waiting for a person's decision.

## Consequences

- The personal room is no longer "settings only"; its boundary stays closed in both directions.
  A kept document can be cloned elsewhere but not moved (open question 2).
- A case holds the whole file as the editor had it, not only the person's changes. For
  `denied` and `unreadable` the person keeps a copy of content they may no longer read in the
  original's room; they had it on screen, but the copy is outside that room's rights, freeze and
  redaction, and the administrator cannot see it. With several people in one office document
  the save carries one person's pass: the case goes to that person and holds everyone's changes.
- PutFile reads bodies of callers who no longer may write. The pass and the proof are still
  checked first, and the byte budget applies, so the cost stays bounded.
- **Upgrade:** two new kernel types; `base:self` grows (existing personal rooms get the rights
  through the profile, no migration); `wopi_session` gets `version_at_open` (empty for passes
  issued before the upgrade: such cases have no `versionAtOpen`, `saveKey` uses the empty
  value); a partial unique index on `saveKey`. An older office module keeps working: the office
  shows its own message and the task appears in the Inbox. Modules that list everything in a
  person's room (none known) see a new type. Texts that change: the hint of
  `personal.type_not_allowed` ("only the person's settings"), and in api.md "Online office
  (WOPI)" the sentences on a buffer whose order fails ("the buffer stays") and on its removal
  after 7 days. An office that told a hook's refusal by its status (4xx today) now gets 500.

## Test plan

1. PutFile on a frozen object (edit pass issued before the freeze): 401, case `frozen`, task;
   for a person without a personal room the room is made.
2. PutFile with another lock id, and with an API lock (`scope: all`): 409, case `lock_lost`.
3. PutFile after the right to write was withdrawn: 404, body read, case `denied`.
4. PutFile with an old timestamp: 409 1010, case `outdated`, `versionAtOpen` from the pass.
5. PutFile refused by a content hook: 500 with `X-WOPI-ServerError`, case `hook` with its text.
6. PutFile after the object was deleted, and after the read right was withdrawn: 404, both
   `unreadable`, no way to tell them apart from the case. The original was renamed, frozen and
   saved by someone else in between: the case is `unreadable`, has no `versionAtSave` and
   carries the old name and file name.
7. PutFile with an expired pass: 401, case `lock_lost`, original untouched; with a pass that
   ended more than a day ago, an unknown token, a deactivated account or a bad proof: nothing
   created.
8. Refused autosave and refused view-pass PutFile: nothing created.
9. The same PutFile three times, and twice at the same time: one case, same id in every answer.
10. "Overwrite" afterwards succeeds with the same bytes: the case ends, no second version; when
    the person edited the kept document before, the case stays.
11. `POST …/save` with a stale `versionAtOpen`: 409 `save.kept_apart`, `outdated`; with an
    expired own lock and an unchanged version: saved, no case.
12. `accept` when possible: new version of the original by the person, document and task gone.
13. `accept` while an office lock runs, and with a wrong `expectVersion`: refused, case open.
14. `keep` and `discard`; both refused with `lock.held` while the document is open in the office.
15. Another person, an admin and module code cannot read the document (`object.not_found`);
    an order attaching `base:SaveConflict` is `saveconflict.kernel_only`.
16. Admin list hides `text`, `originalName` and an unreadable `original`; `admin-discard` writes
    an audit line; a non-admin gets `rights.denied`.
17. Account delete with open cases: 409 listing them; with confirm: room and cases gone.
18. Tasks not loaded in the tenant: document created with `taskPending`, sweep attaches later.
19. 101st case and 2 GiB: `saveconflict.too_many` on the route, the usual status without the
    header for the office, nothing kept, the body of the PutFile not read.
20. Office buffer whose adopt a hook refuses at expiry: becomes a case, buffer gone.
21. Agent account saving through `POST …/save`: plain error, no case.
22. Backup and restore keep cases and tasks; `features` lists `save-conflicts`.

## Open questions

1. **Admin discard at any time?** Recommendation: only when the account is deactivated or the
   case is older than 30 days (`saveconflict.too_recent` otherwise); the administrator cannot
   see the content and should not decide while its owner can.
2. **A way out of the personal room for kept documents.** Recommendation: `keep` takes an
   optional `room`; the kernel then moves the document there (the one crossing the boundary
   allows, one way, needing `create` and `place` there), so it can join a module's documents.
   Without `room` it stays private.
3. **Should the task set `role`** so that `tasks.status_reserved` refuses closing it by hand?
   Recommendation: no role; the command action already keeps the row from being ticked off,
   and a role would need a profile the person holds.
4. **`commands: true` does not exist in the catalog yet.** Recommendation: define it with this
   record as "kernel operations of the type, shown by the frame as buttons and as the task's
   action", in the shape of the row action of record 0048.
5. **WOPI lock expired while idle, version unchanged:** write instead of diverting, as the
   generic route does? Recommendation: yes, after the office tests show Collabora and
   ONLYOFFICE take the answer; until then divert with `lock_lost`.
6. **Hook refusals as 500:** the office then shows "saving failed". Recommendation: keep it,
   with `X-WOPI-ServerError`: WOPI knows 409 only as a lock mismatch, so a hook's 409 without a
   lock would be read as a lock or document conflict. To confirm in the office tests.

Raised in review, not decided here:

7. **Kept documents become a private store.** After `keep` a document is no open case: it
   counts in no limit, no administrator lists it, and it never leaves. Recommendation: the
   personal room holds settings and open cases only. `keep` names a `room` and types; the kernel
   creates a new object there from the bytes (the person's `create` right, by hash) and ends the
   case. Nothing crosses the boundary, so open question 2 needs no exception to it.
8. **One case per bytes or per editing session?** Every refused save with new bytes makes a
   new document and task (a person who keeps typing and saving on a frozen document fills the
   100). Recommendation: one open case per account, original and pass (or `versionAtOpen` on the
   route); a later refused save becomes a new version of that document. Refused autosaves can
   then be kept the same way instead of trusting that a regular save follows.
9. **Point 13 and co-editors.** Today everyone who may write the object can read and adopt a
   buffer that was not taken; its writer is only the last session that autosaved. Turning it
   into one person's case at the first refusal takes it from the others. Recommendation: build
   point 13 as a second step; in the first, a buffer only becomes a case when it would
   otherwise be removed after `BUFFER_DAYS`. A deactivated writer is not covered either way.
10. **The base naming `tasks:Task`.** `base:self` and the row's action refer to a type of a
    module the base does not require, and record 0048 gives a row one action that is a page,
    declared with `@displays` by the carrying type. Recommendation: one action, a page of the
    frame for the case with the three commands, instead of `commands: true`; the catalog needs a
    way for a base type to name `tasks:Task` that holds when `tasks` is not loaded.
11. **Who may use the generic route to divert.** As written, anyone can post any id and get a
    document in their personal room (`unreadable`, `denied`, `frozen`), without ever having been
    able to write the object. Recommendation: divert only for a caller who shows they opened
    it for editing (a lock they held, or a pass as for the office); else the plain error.

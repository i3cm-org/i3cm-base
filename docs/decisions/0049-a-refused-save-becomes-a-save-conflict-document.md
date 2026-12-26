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

The online office and other editors (desktop clients, module pages) share the problem, so its
answer belongs to the kernel. The office module and the `tasks` module may each be inactive in a
tenant; the answer must hold without either.

Routes that do not exist yet are written relative to `/v1` in this record
(`POST save-conflicts/{id}/keep`); the api.md text will carry the full path.

## Decision

1. **A refused save becomes a case.** When a save by a person is refused for one of six reasons,
   the kernel stores the bytes as a new object in that person's personal room, carrying
   `base:SavedDocument` (content) and the kernel part type `base:SaveConflict`: an open case.
   The kernel makes the room when the person has none yet, as the first
   `PUT /v1/settings/{module}` does, and `check_personal` lets the kernel place a case there.
   The caller gets an answer that says so (points 5 and 8). Saves by agents and drones are not
   diverted: they have no personal room and handle errors themselves.
2. **Data model.**

   ```ts
   /** Content kept by the kernel for a person: an open case in the person's own room. */
   @ns("base") @noFreeze @hasContent()
   export class SavedDocument {}

   /** Why a save did not reach its object. Written only by the kernel. */
   @ns("base") @noFreeze @requires(SavedDocument)
   export class SaveConflict {
     @indexed original!: string;      // id of the object the save was meant for (no reference)
     originalName?: string;           // its display name as the person last saw it
     session!: string;                // id of the office pass or the edit ticket (point 8)
     versionAtOpen?: number;          // what the editor last stood on; empty if unknown
     versionAtSave?: number;          // the object's version when the save was refused
     reason!: Enum<"frozen" | "lock_lost" | "denied" | "outdated" | "hook" | "unreadable">;
     text!: string;                   // short, no content: the kernel's or the hook's message
     source!: Enum<"wopi" | "api">;
     savedAt!: DateTime;              // the latest refused save of the case
     @indexed saveKey!: string;       // point 6
     taskPending?: boolean;           // the task is still to be attached (point 4)
   }
   ```

   `original` is a plain id, not a reference: a reference would protect the original from
   deletion (`object.referenced`) and would let the case reveal objects the person can no longer
   read. Redacting or purging the original leaves the case as it is. It is no failure record.

   When several reasons hold, the first of `unreadable`, `denied`, `frozen`, `lock_lost`,
   `outdated`, `hook` is recorded, so a case tells nothing about an object the person may not
   read. For `unreadable` the kernel reads nothing of the original at the refusal:
   `versionAtSave` stays empty, and `originalName`, the file name and the media type are those
   the person last saw (recorded with the pass or ticket), never the current ones. The bytes are
   the caller's alone; the kernel copies no content of the original into the case.
3. **Rights.** `base:self` grows by `read`, `history`, `write` (content and texts) and `delete`
   on `base:SavedDocument` and `read` on `base:SaveConflict`, in the personal room only. Only the
   kernel attaches, changes or detaches `base:SaveConflict` (`saveconflict.kernel_only`) and
   creates `base:SavedDocument`. An order of anyone that would delete an object with an open
   case is refused with 409 `saveconflict.use_discard`; only `discard` (point 7) and the kernel
   delete it. Nobody else reads the case, with the exception of point 9. The personal room holds
   the person's settings and open cases, and nothing else: nothing kept stays there (point 7),
   so the limits (point 12) and the administrator's list (point 9) cover all of it.
4. **The task.** The case is created alone, with `taskPending: true`. When `tasks:Task` is in
   the tenant's catalog, a second order attaches it (`subject` "Not saved: {originalName}" from
   the kernel's texts, `status: open`, `assignees` the person; the tasks module's hooks run) and
   clears `taskPending`. If that fails or tasks is not active, the case stays; the kernel's
   minute sweep (the one that adopts expired office buffers) retries while `tasks:Task` is in the
   catalog. The case is the guarantee, the task the notice. Without tasks the case still appears
   on the kernel's own list of the person's open cases (a frame page over `GET save-conflicts`).
   The base does not require `tasks`, and nothing in the base catalog names a tasks type: kernel
   code looks up `tasks:Task` at runtime, and the task, the person's right to read it (granted
   by the kernel with the task, not in `base:self`) and the row action exist only then.
   **Inbox row.** Record 0048 gives a row at most one action, a page. A row whose object carries
   `base:SaveConflict` gets one, added by the kernel when it lists the display kind: it opens the
   kernel's page for the case, which offers `accept`, `keep` and `discard`. A row with an action
   cannot be completed in the list, so nobody ticks it off; the task ends with the case.
5. **WOPI PutFile.** The body is read after pass and proof, and also when the right to write
   fails, within the same byte budget (`IN_FLIGHT`). A `view` pass, an unknown token, a
   deactivated account, a failed proof, a body over `MAX_FILE_BYTES` and errors that are not
   refusals (`tenant.busy`, which is a 409 today, 503 `wopi.busy` or a tenant still syncing,
   5xx) are answered as today and create nothing: the office still holds the document and
   retries or shows the error. A refused autosave creates nothing either; the office sends a
   regular or exit save later. A regular or exit save that is refused for one of the six reasons
   creates or updates the case (point 6), and the office gets the status it already understands:

   | Reason | Answer to the office |
   |---|---|
   | frozen | 401 (as today, `wopi.view_only`) |
   | denied, unreadable | 404 (as today, `rights.denied` / `object.not_found`) |
   | lock_lost | 409 with `X-WOPI-Lock` (current or empty) |
   | outdated | 409 `{"COOLStatusCode": 1010}` |
   | hook | 500 with `X-WOPI-ServerError: <text>` (today: the status of the hook's error) |

   Every such answer carries `X-I3cm-Save-Conflict: <id>`. The office's message is generic, so
   the page around the office frame (module `office`) asks
   `GET save-conflicts?original=<id>&since=<time the page opened>` after a save error and shows
   "Your changes were kept as a separate document; see your Inbox". A pass now records
   `versionAtOpen`: the object's version at `POST …/wopi-session`, updated on each successful
   PutFile of the pass. An expired pass still diverts a regular save (reason `lock_lost`): it
   names the account and the object, and a session of more than 10 hours is exactly where work
   gets lost. The proof is checked and the account must be active as for any call, nothing is
   written to the original, and the answer stays 401 `wopi.session_expired`, for one day after
   the pass's end (then the token is unknown).
6. **One case per session.** A case belongs to an account, an original and a session: the
   office pass or the edit ticket. `saveKey` is the hex SHA-256 of these three ids, each with
   its length so that no two inputs run together; it is unique among open cases of a tenant
   (a partial unique index). A later refused save with the same key adds a new version of the
   case document (content replaced, history keeps the earlier ones) and updates `reason`,
   `text`, `versionAtOpen`, `versionAtSave` and `savedAt`; with the same bytes as the case's
   current content it changes nothing and answers the case again. This holds for the office's
   retries, which carry no `Idempotency-Key`, and for clients whose refused request the
   idempotency store does not keep (it keeps only successful answers). Two refused saves at the
   same time make one case: the second meets the unique index and becomes a version of the
   first's. When a later save with the same key succeeds (the user chose "overwrite" in the
   office) and its bytes are exactly the case's current content, the kernel ends the case as
   `accept` would (point 7), without a second write; otherwise the case stays.
7. **Accept, keep, discard.** Kernel operations on an open case, run by the person in whose room
   it lies (`saveconflict.not_found` for anyone else), from the case page or the routes below.
   - `accept {expectVersion}`: one order of the person that writes the case's content as a new
     version of the original (rights, locks, frozen and hooks as for any save, the bytes by their
     hash, no copy) and deletes the case with its task. `expectVersion`, the version of the
     original the person saw, is required (400 `saveconflict.expect_version_required`). If the
     order is refused, nothing changes and the answer is the refusal (`lock.held`,
     `version.changed`, `object.not_found` for a purged original, …); the case stays open.
   - `keep {room, types, name?}`: one order of the person that creates a new object in `room`
     with `types` from the case's bytes (by content hash, no copy), the case's file name and
     media type and `name` or `originalName`, under the person's own `create` right there, and
     deletes the case with its task. Nothing moves: `room.park_boundary` stays without
     exception. Rights, hooks of the modules of `types` and the room's rules apply as for any
     create; a refusal leaves the case open. `types` must hold content
     (`saveconflict.no_content_type`); a personal room is refused (`personal.type_not_allowed`).
   - `discard`: deletes the case with its task.
   A case someone has open in the office (a content lock) refuses all three with `lock.held`.
8. **Generic save route** for other editors: `POST objects/{id}/edit-ticket` opens an object for
   editing. It issues a ticket only to a person who may write the object at that time; the
   ticket names the account and the object, records `versionAtOpen` (updated on each successful
   save with it) and the name, file name and media type the person sees, and expires 10 hours
   after it was issued or last used (the kernel forgets it one day later). Then
   `POST objects/{id}/save` with `{"ticket"?, "versionAtOpen"?, "mediaType"?, "filename"?}`, an
   optional presented lock (`I3cm-Lock`) and `Idempotency-Key` writes like the `content`
   operation with `expectVersions: {id: versionAtOpen}` (the ticket's, else the body's). A lock
   that expired while the client was idle does not count: only another holder's running lock is
   `lock_lost`, and only a changed version is `outdated`. Only a valid ticket diverts: a
   refusal for one of the six reasons answers 409 `save.kept_apart` (`params.conflict`,
   `params.reason`). Without a ticket a refusal is the plain error; an unknown, expired or
   foreign ticket (another account or object) answers 403 `save.ticket_invalid`, writing
   nothing; neither makes a case. Orders, `PUT …/content` and the mount do not divert.
9. **Tenant administrators** list every open case of the tenant without content
   (`GET save-conflicts?all=true`: id, account, reason, `savedAt`, size, and `original` only
   when the administrator may read it; no `text`, no `originalName`) and may discard one
   (`POST save-conflicts/{id}/admin-discard`, a transaction with function `admin_discard` and a
   line in the audit trail), but only when the account is deactivated or `savedAt` is more than
   30 days ago; otherwise 409 `saveconflict.too_recent`. The administrator cannot see the
   content and should not decide while its owner can. That is the one exception to "nobody else
   reaches the personal room".
10. **Account deletion.** Deleting an account deletes its personal room with the cases, as for
    settings. When open cases exist, the delete is refused once with 409
    `account.open_save_conflicts` (`params.cases`: up to 100 entries shaped as in point 9,
    `params.total`); repeated with `"confirm": ["save-conflicts"]` (order) or
    `I3cm-Confirm: save-conflicts` (shortcut), it deletes them. A dry run reports the same.
    Purging the account removes them with the room.
11. **Events and history.** Creation, a new version of a case, `accept`, `keep`, `discard` and
    `admin_discard` are transactions with those functions; `accept` is also a version in the
    original's history, `keep` the creation of the new object. The original's history shows
    nothing of a refused save. The server logs the case (object, account, reason; never bytes or
    text).
12. **Limits.** Bytes as for the source (`MAX_FILE_BYTES` for the office, `MAX_UPLOAD_SIZE` for
    the route). Per person at most 100 open cases and 2 GiB in them, all versions counted
    (`MAX_SAVE_CONFLICTS`, `MAX_SAVE_CONFLICT_BYTES`); beyond that nothing is kept, which is
    loud, not silent: the office gets the status of the table in point 5 without
    `X-I3cm-Save-Conflict`, the route answers 409 `saveconflict.too_many` with `params.reason`.
    The count is checked before the body of a PutFile is read.
13. **Office buffers, first step.** An autosave buffer that would be removed after `BUFFER_DAYS`
    unseen becomes a case for its writer (`source: "wopi"`, the writer's pass as session) when
    the writer is an active person, and the buffer goes. Until then everyone who may write the
    object keeps today's access to it. A fuller design (cases at the first refused adopt,
    deactivated writers, co-editors) is later work.
14. **Feature** `save-conflicts` in `GET /v1/version` `features`, for `kernelFeatures`.

## Planned text for api.md

New section after "Online office (WOPI)":

> ### Save conflicts
>
> A person's save refused as `frozen`, `lock_lost`, `denied`, `outdated`, `hook` or
> `unreadable` is not lost: the kernel keeps the bytes as an open case in the person's personal
> room (`base:SavedDocument` with the part `base:SaveConflict`), one per account, object and
> office pass or edit ticket; further refused saves of that session become versions of it.
> With the tasks module active, a `tasks:Task` points to it. Agents' saves are not kept.
>
> - `POST objects/{id}/edit-ticket`: open for editing (needs write); returns a ticket.
> - `POST objects/{id}/save`: `{"ticket"?, "versionAtOpen"?, "mediaType"?, "filename"?}`,
>   optional `I3cm-Lock`; written like `content` with `expectVersions`; with a valid ticket a
>   refusal for one of the reasons answers 409 `save.kept_apart` (`params.conflict`,
>   `params.reason`); a bad ticket answers 403 `save.ticket_invalid`.
> - `GET save-conflicts`: the caller's open cases (`original`, `since`, `limit`, `after`);
>   `?all=true` for tenant administrators: every open case, without content.
> - `POST save-conflicts/{id}/accept` `{"expectVersion"}`: the content becomes the original's
>   new version and the case ends; a refusal leaves it open.
> - `POST save-conflicts/{id}/keep` `{"room", "types", "name"?}`: a new object in that room
>   from the bytes, with the caller's `create` right; the case ends.
> - `POST save-conflicts/{id}/discard`, and `…/admin-discard` for a tenant administrator
>   (deactivated account or case older than 30 days, audit line): the case ends.
>
> The office gets its usual answer (401, 404, 409, 500) with `X-I3cm-Save-Conflict`. Per
> person at most 100 open cases and 2 GiB. Deleting an account with open cases needs
> `"confirm": ["save-conflicts"]`. Errors: `saveconflict.*` (`kernel_only`, `use_discard`,
> `not_found` also for another's case, `too_many`, `too_recent`, `expect_version_required`,
> `no_content_type`), `account.open_save_conflicts`.

In "Settings of a person", the paragraph "Nobody else reaches the settings …" gets:

> The personal room also holds the person's open save conflicts, which only the kernel puts
> there. One exception reaches into it: a tenant administrator lists the open cases without
> their content and may discard old ones or those of a deactivated account. Nothing else of the
> room, and no setting, reaches the administrator.

## Alternatives considered

- **Keep the bytes in the original's version history as a side branch:** versions are one line
  per object; a branch would touch every reader of history, frozen objects and redaction.
- **Keep the bytes in the autosave buffer:** one per object, 7 days, readable by everyone who
  may write the object; a case is per person and must outlive the object.
- **A module (office) does it:** other editors need the same, and only the kernel sees the
  refusal with the bytes in hand.
- **Store a failure record:** failures describe processing work that can be retried; a case is
  content waiting for a person's decision.
- **`keep` moves the document out; a catalog flag `commands: true`:** the first needs an
  exception to the room's boundary, the second grows the catalog; points 7 and 4 need neither.

## Consequences

- The personal room holds settings and open cases; its boundary stays closed in both directions.
- A case holds the whole file as the editor had it, not only the person's changes. For `denied`
  and `unreadable` the person keeps a copy of content they may no longer read in the original's
  room; they had it on screen, but the copy is outside that room's rights, freeze and
  redaction. So a person removed from a room keeps a private copy of their last state as a
  case, which the administrator sees as a case but cannot read. With several people in one
  office document the case goes to the person whose pass saved and holds everyone's changes.
- PutFile reads bodies of callers who no longer may write. The pass and the proof are still
  checked first, and the byte budget applies, so the cost stays bounded.
- **Upgrade:** two new kernel types; `base:self` grows (existing personal rooms get the rights
  through the profile, no migration); `wopi_session` gets `version_at_open` (empty for passes
  issued before the upgrade); a table of edit tickets; a partial unique index on `saveKey`.
  An older office module keeps working (its own message, the task in the Inbox). Texts that
  change: the hint of `personal.type_not_allowed`, and in api.md the buffer's removal after
  7 days. An office that told a hook's refusal by its status (4xx today) now gets 500.

## Test plan

1. PutFile, each with its answer of point 5: frozen (pass issued before the freeze; a person
   without a personal room gets one), another lock id and an API lock (`lock_lost`), right to
   write withdrawn (`denied`, body read), refused by a content hook (`hook` with its text).
2. PutFile with an old timestamp: 409 1010, case `outdated`, `versionAtOpen` from the pass,
   which moved with the pass's earlier successful saves.
3. PutFile after the object was deleted, and after the read right was withdrawn: 404, both
   `unreadable`, indistinguishable in the case; renamed, frozen and saved by someone else in
   between: no `versionAtSave`, the old name and file name.
4. PutFile with an expired pass: 401, case `lock_lost`, original untouched; with a pass that
   ended more than a day ago, an unknown token, a deactivated account, a bad proof, a refused
   autosave or a view pass: nothing.
5. The same PutFile three times, and twice at the same time: one case, one version, same id.
6. Repeated refused saves with new bytes in one pass, and in one ticket: one case with a
   version per save, history keeps them; a new pass makes a second case.
7. "Overwrite" afterwards succeeds with the case's current bytes: the case ends, no second
   version; with earlier bytes of the case, or after the person edited it: the case stays.
8. `POST …/save` with a valid ticket and a stale version: 409 `save.kept_apart`, `outdated`;
   with an expired own lock and an unchanged version: saved, no case.
9. `POST …/save` without a ticket: plain refusal, no case; with an expired ticket, one of
   another account and one of another object: 403 `save.ticket_invalid`, nothing written, no
   case. An edit ticket for a caller without write: `rights.denied`; for an agent: no ticket,
   plain error, no case.
10. `accept` when possible: new version of the original by the person, case and task gone;
    without `expectVersion`: 400; while an office lock runs or with a wrong `expectVersion`:
    refused, case open.
11. `keep` into a room with `create`: new object with the bytes by hash, the hooks of the
    modules of its types run on it, case and task gone; without `create`, into a personal room
    or without a content type: refused, case open; `discard`: gone. All three refused with
    `lock.held` while the case is open in the office.
12. Another person, an admin and module code cannot read the case (`object.not_found`); an
    order attaching `base:SaveConflict` is `saveconflict.kernel_only`; a plain order deleting
    the case is `saveconflict.use_discard`.
13. Redaction and purge of the original with an open case: the case is untouched; `accept`
    then answers `object.not_found`, `keep` and `discard` still work.
14. Admin list hides `text`, `originalName` and an unreadable `original`; `admin-discard` of a
    recent case of an active account: `saveconflict.too_recent`; of a deactivated account or
    after 30 days: done, audit line; a non-admin gets `rights.denied`.
15. Account delete with open cases: 409 listing them; with confirm, and on purge: cases gone.
16. Inbox: the case's row has one action that opens the case page; the row cannot be completed.
17. Tenant without tasks: case with `taskPending`, listed on the kernel's page; after tasks is
    activated the sweep attaches the task. Tenant without the office: the route, the cases and
    the three operations work.
18. 101st case and 2 GiB: `saveconflict.too_many` on the route, the usual status without the
    header for the office, nothing kept, the body of the PutFile not read.
19. Office buffer reaching `BUFFER_DAYS` unseen: case for its active writer, buffer gone; before
    that a co-editor still adopts it.
20. Backup and restore keep cases, tasks and tickets; `features` lists `save-conflicts`.

## Open questions

1. **Should the task set `role`** so that `tasks.status_reserved` refuses closing it by hand?
   Recommendation: no role; the row's action already keeps it from being ticked off, and a role
   would need a profile the person holds.
2. **WOPI lock expired while idle, version unchanged:** write instead of diverting, as the
   generic route does? Recommendation: yes, after the office tests show Collabora and
   ONLYOFFICE take the answer; until then divert with `lock_lost`.
3. **Hook refusals as 500:** the office then shows "saving failed". Recommendation: keep it,
   with `X-WOPI-ServerError`: WOPI knows 409 only as a lock mismatch, so a hook's 409 without a
   lock would be read as a lock or document conflict. To confirm in the office tests.

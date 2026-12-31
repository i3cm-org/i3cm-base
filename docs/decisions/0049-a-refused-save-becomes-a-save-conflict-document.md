# 0049 — A refused save becomes a document of its own with a save conflict and a task

- Status: proposed
- Date: 2026-12-26
- Planned for: 0.13 (step 1 built; step 2 not yet)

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
     session!: string;                // public id of the office pass or edit ticket, not its token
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
   `session` is an id the pass or ticket carries beside its token; the token and its hash stay
   out of the case.

   When several reasons hold, the first of `unreadable`, `denied`, `frozen`, `lock_lost`,
   `outdated`, `hook` is recorded, so a case tells nothing about an object the person may not
   read. For `unreadable` the kernel reads nothing of the original at the refusal:
   `versionAtSave` stays empty, and `originalName`, the file name and the media type are those
   the person last saw (recorded with the pass or ticket), never the current ones. The bytes are
   the caller's alone; the kernel copies no content of the original into the case.
3. **Rights: the case is read-only for the person.** `base:self` grows by `read` and `history`
   on `base:SavedDocument` and `read` on `base:SaveConflict`, in the personal room only; it
   gets no `write`, `create` or `delete` there. The person reads and downloads the case and its
   earlier versions and changes nothing in it. Only the kernel writes a case: through the
   refused saves of its session (point 6) and through the three operations (point 7). So an
   order of the person that writes the case's content, texts or fields is `rights.denied`, the
   office opens a case with a view pass only, and an edit ticket for a case is refused. Only
   the kernel creates either type and attaches, changes or detaches `base:SaveConflict`,
   whatever a profile grants (409 `saveconflict.kernel_only`). The person's order to delete an
   open case is refused with 409 `saveconflict.use_discard`; only `discard` (point 7) and the
   kernel delete it. Nobody else reads the case, with the exception of point 9. The personal
   room holds the person's settings and open cases, and nothing else: nothing kept stays there
   (point 7), so the limits (point 12) and the administrator's list (point 9) cover all of it.
4. **The task.** The case is created alone, with `taskPending: true`. When `tasks:Task` is in
   the tenant's catalog, a second order of the kernel attaches it to the case (`subject`
   "Not saved: {originalName}" from the kernel's texts, `status: open`, `assignees` the person,
   no `role`; the tasks module's hooks run) and clears `taskPending`. If that fails or tasks is
   not active, the case stays; the kernel's minute sweep (the one that adopts expired office
   buffers) retries while `tasks:Task` is in the catalog. The case is the guarantee, the task
   the notice. Without tasks the case still appears on the kernel's own list of the person's
   open cases (a frame page over `GET save-conflicts`). The base does not require `tasks`, and
   nothing in the base catalog names a tasks type, neither a type nor `base:self`: kernel code
   looks up `tasks:Task` at runtime. `check_personal` admits that one part on a case, and the
   kernel's rights check lets the person read (never write) the task part of their own case, by
   a rule in kernel code and not by a profile or a grant.
   **Inbox row.** Record 0048 lets a module's type declare `@displays(X, { action })`. The
   kernel type cannot declare that for `tasks:Task` without naming it in the base catalog, so
   kernel code stands in for the declaration: for the list of a display kind, an object that
   carries `base:SaveConflict` counts as declaring one action, the kernel's page for the case,
   offered when the caller may read the case. The row has the shape of any row with a declared
   action, so the frame and the Inbox page need no special case, and the rules of record 0048
   hold unchanged: at most one action per row, and a row with an action cannot be completed in
   the list. The person has no write right on the task either, so nobody ticks it off; the
   task ends with the case. The page offers `accept`, `keep` and `discard`.
5. **WOPI PutFile.** The body is read after pass and proof, and also when the right to write
   fails, within the same byte budget (`IN_FLIGHT`). A `view` pass, an unknown token, a
   deactivated account (buffers: point 13), a failed proof, a body over `MAX_FILE_BYTES` and
   errors that are not
   refusals (`tenant.busy`, which is a 409 today, 503 `wopi.busy` or a tenant still syncing,
   5xx) are answered as today and create nothing: the office still holds the document and
   retries or shows the error. A refused autosave creates nothing in the first build step; from
   the second it is handled like a regular save (point 13). A regular or exit save that is
   refused for one of the six reasons creates or updates the case (point 6), and the office
   gets the status it already understands:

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
   the pass's end (then the token is unknown). If `unreadable`, `denied` or `frozen` holds as
   well, that reason is recorded instead (the order of point 2).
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
   `accept` would (point 7, recorded as `accept`), without a second write; otherwise the case
   stays. The person cannot change a case (point 3), so its current content is always the
   latest refused save of the session.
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
   A case is never locked: nobody holds a right to write it, so the office shows it with a
   view pass. `types` of `keep` may name neither kernel type (`saveconflict.kernel_only`).
8. **Generic save route** for other editors, in two calls.
   `POST objects/{id}/edit-ticket` with `{"versionAtOpen"?}` opens an object for editing. It
   issues a ticket only to a person (an agent or drone gets 403 `save.ticket_persons_only`)
   who may write the object at that time (else the usual `rights.denied` or
   `object.not_found`), and answers `{"ticket", "id", "versionAtOpen", "expiresAt"}`. The
   ticket names the account and the object and records `versionAtOpen`: the version the editor
   stands on as the client states it, else the current one, updated on each successful save
   with the ticket. A client that renews a ticket states the version it loaded, so a renewed
   ticket never hides somebody else's change. The ticket also records the name, file name and
   media type the person sees. It expires 10 hours after it was issued or last used, and the
   kernel forgets it one day later. A ticket is no credential: it grants no right, every save
   checks the caller's rights anew, and it counts only with the sign-in of its own account for
   its own object, so a stolen ticket is worth nothing without that sign-in. The kernel stores
   its hash, not the ticket. An account holds at most 1 000 unexpired tickets
   (`MAX_EDIT_TICKETS`, 409 `save.too_many_tickets`).
   `POST objects/{id}/save` with `{"ticket"?, "versionAtOpen"?, "mediaType"?, "filename"?}`, an
   optional presented lock (`I3cm-Lock`) and `Idempotency-Key` writes like the `content`
   operation with `expectVersions: {id: versionAtOpen}`: the ticket's value, and without a
   ticket the body's (with a ticket the body's is ignored; with neither there is no version
   check, as for `content`). A lock that expired while the client was idle does not count:
   only another holder's running lock is `lock_lost`, and only a changed version is
   `outdated`. Only a valid ticket diverts: a refusal for one of the six reasons answers 409
   `save.kept_apart` (`params.conflict`, `params.reason`). Without a ticket a refusal is the
   plain error; an unknown, expired or foreign ticket (another account or object) answers 403
   `save.ticket_invalid` with the hint to open for editing again, writing nothing; neither
   makes a case, and the client still holds the bytes. Orders, `PUT …/content` and the mount do
   not divert.
9. **Tenant administrators** list every open case of the tenant without content
   (`GET save-conflicts?all=true`: id, account, reason, `savedAt`, size, and `original` only
   when the administrator may read it; no `text`, no `originalName`) and may discard one
   (`POST save-conflicts/{id}/admin-discard`, a transaction with function `admin_discard` and a
   line in the audit trail), but only when the account is deactivated; otherwise 409
   `saveconflict.owner_active`. A case never expires, however old: while its person is active,
   only the person ends it. The administrator cannot see the content and should not decide
   while its owner can. That is the one exception to "nobody else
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
    The count is checked before the body of a PutFile is read; it limits new cases, a new
    version of an existing case meets only the byte limit, and so does a case from an office
    buffer (point 13). Both limits are per person and not
    per session, so opening many passes or tickets raises neither; tickets have their own
    limit (point 8).
13. **Office buffers.** No autosave buffer is removed without being adopted or kept as a case,
    except where it holds nothing new. The buffer records each person who wrote it under the
    current lock, with that person's pass and the time of their last write (`savedAt` of a
    case made from it). Agents and drones get no case (point 1); a buffer only they wrote
    ends as today (`BUFFER_DAYS`), now with a line in the audit trail (object, writers, size).
    - **Adoption at the end of the lock** stays as today: by the last writer, else by the
      account that ends the lock. Then, for the buffer of that lock:
      - adopted, or equal to the stored content: removed;
      - older than a later successful save or open case of the same pass: removed (that save
        carries the newer state; a case never gets an older version than its current one);
      - refused as `frozen`, `denied` (also `wopi.writer_gone` at expiry), `hook` or
        `unreadable`: a case for each person who wrote it, with that reason;
      - overtaken by a save of another pass (`version.changed`): a case for each writer,
        `outdated`;
      - a new lock already runs (`lock.held`, `wopi.not_locked`): a case for each writer,
        `lock_lost`. A later lock's autosave never replaces an earlier lock's buffer that is
        still there; it becomes cases first.
    - **Each case** joins the open case of the writer's pass as a new version if there is one
      (keeping its `versionAtOpen`), else it is new without `versionAtOpen`. The office merges
      the edits of all sessions, so each case holds everyone's work. A deactivated person gets
      the case too (the kernel makes the personal room as in point 1); the administrator may
      discard it (point 9). A deleted account gets none. Name and file name are the
      original's when the person may still read it, else those of the pass while the kernel
      has it, else none. Once the cases are made, the buffer goes.
    - **A refused autosave** of an edit pass makes or updates the case of that pass like a
      regular save: the same answer and header (point 5) and the same limit check before the
      body. The kernel does not rely on the office saving again.
    - **The sweep** also takes buffers whose lease row is gone and whose adoption was never
      tried (the gap after expiry, a tenant still syncing), and handles them as above.
    - **Limits.** The count limit of point 12 does not stop a case from a buffer: there is at
      most one per lock and writer, and dropping it would lose work silently. The byte limit
      does: the buffer stays, the sweep tries again each hour, the server logs a warning at
      most once an hour per object, and the person's `GET save-conflicts` reports
      `buffersWaiting` so the page can ask them to end cases. Such a buffer never expires;
      it waits until the person has room.
    - **Routes.** `GET …/wopi-buffer` and `…/adopt` stay for a buffer that is still there (a
      running lock, a buffer waiting at the byte limit). `DELETE …/wopi-buffer` is removed
      (405): a person ends their case instead.
14. **Feature** `save-conflicts` in `GET /v1/version` `features`, for `kernelFeatures`. It is
    listed once all of this record is built (after the second build step).
15. **Errors.** All new ids with their status:

    | Error | Status | When |
    |---|---|---|
    | `save.kept_apart` | 409 | a save with a ticket was refused and kept as a case |
    | `save.ticket_invalid` | 403 | unknown, expired or foreign ticket |
    | `save.ticket_persons_only` | 403 | an agent or drone asks for an edit ticket |
    | `save.too_many_tickets` | 409 | more than 1 000 unexpired tickets of the account |
    | `saveconflict.not_found` | 404 | no such case, or a case of somebody else |
    | `saveconflict.kernel_only` | 409 | an order creates or changes a kernel type of the case |
    | `saveconflict.use_discard` | 409 | the person's order would delete an open case |
    | `saveconflict.expect_version_required` | 400 | `accept` without `expectVersion` |
    | `saveconflict.no_content_type` | 400 | `keep` with `types` that hold no content |
    | `saveconflict.too_many` | 409 | a limit of point 12 is reached; nothing was kept |
    | `saveconflict.owner_active` | 409 | `admin-discard` of a case whose account is active |
    | `account.open_save_conflicts` | 409 | account delete without the confirmation |

    Existing ids keep their status (`rights.denied`, `object.not_found`, `lock.held`,
    `version.changed`, `personal.type_not_allowed`, `wopi.*`).

## Planned text for api.md

New section after "Online office (WOPI)":

> ### Save conflicts
>
> A person's save refused as `frozen`, `lock_lost`, `denied`, `outdated`, `hook` or
> `unreadable` is not lost: the kernel keeps the bytes as an open case in the person's personal
> room (`base:SavedDocument` with the part `base:SaveConflict`), one per account, object and
> office pass or edit ticket; further refused saves of that session become versions of it.
> The person reads a case and cannot change it; it ends by one of the three operations below.
> With the tasks module active, the case carries a `tasks:Task` and shows in the Inbox.
> Agents' saves are not kept.
>
> - `POST objects/{id}/edit-ticket` `{"versionAtOpen"?}`: open for editing (a person who may
>   write); returns `{"ticket", "id", "versionAtOpen", "expiresAt"}`. The ticket lasts 10
>   hours from its last use, grants nothing and counts only for its account and object.
> - `POST objects/{id}/save`: `{"ticket"?, "versionAtOpen"?, "mediaType"?, "filename"?}`,
>   optional `I3cm-Lock`; written like `content` with `expectVersions` (the ticket's version,
>   without a ticket the body's); with a valid ticket a refusal for one of the reasons answers
>   409 `save.kept_apart` (`params.conflict`, `params.reason`); a bad ticket answers 403
>   `save.ticket_invalid`; without a ticket a refusal is the plain error and nothing is kept.
> - `GET save-conflicts`: the caller's open cases (`original`, `since`, `limit`, `after`);
>   `?all=true` for tenant administrators: every open case, without content.
> - `POST save-conflicts/{id}/accept` `{"expectVersion"}`: the content becomes the original's
>   new version and the case ends; a refusal leaves it open.
> - `POST save-conflicts/{id}/keep` `{"room", "types", "name"?}`: a new object in that room
>   from the bytes, with the caller's `create` right; the case ends.
> - `POST save-conflicts/{id}/discard`, and `…/admin-discard` for a tenant administrator
>   (deactivated account only, audit line): the case ends. A case never expires.
>
> The office gets its usual answer (401, 404, 409, 500) with `X-I3cm-Save-Conflict`. Per
> person at most 100 open cases and 2 GiB, and 1 000 unexpired edit tickets. Deleting an
> account with open cases needs `"confirm": ["save-conflicts"]`. Errors: 409
> `save.kept_apart`, 403 `save.ticket_invalid`, 403 `save.ticket_persons_only`, 409
> `save.too_many_tickets`; `saveconflict.*`: 404 `not_found` (also for another's case), 409
> `kernel_only`, 409 `use_discard`, 409 `too_many`, 409 `owner_active`, 400
> `expect_version_required`, 400 `no_content_type`; 409 `account.open_save_conflicts`.

The three limits also get rows in the limits table of api.md.

In "Settings of a person", the paragraph "Nobody else reaches the settings …" gets:

> The personal room also holds the person's open save conflicts, which only the kernel puts
> there. One exception reaches into it: a tenant administrator lists the open cases without
> their content and may discard those of a deactivated account. Nothing else of the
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
- A case cannot be edited, not even by its person. To go on working, the person keeps it as a
  new object (or accepts it) and edits that; the case page says so.
- A case holds the whole file as the editor had it, not only the person's changes. For `denied`
  and `unreadable` the person keeps a copy of content they may no longer read in the original's
  room; they had it on screen, but the copy is outside that room's rights, freeze and
  redaction. So a person removed from a room keeps a private copy of their last state as a
  case, which the administrator sees as a case but cannot read. With several people in one
  office document a refused save makes a case for the person whose pass saved; a buffer makes
  one for each person who wrote it, all with the same content (everyone's changes). Whoever
  never wrote the buffer gets none; when one of them accepts, the others' cases stay open.
- PutFile reads bodies of callers who no longer may write. The pass and the proof are still
  checked first, and the byte budget applies, so the cost stays bounded.
- **Upgrade:** two new kernel types; `base:self` grows (existing personal rooms get the rights
  through the profile, no migration); `wopi_session` gets a public id, `version_at_open` and
  the name, file name and media type shown (passes issued before the upgrade get an id and
  leave the rest empty: their cases have no `versionAtOpen` and, when `unreadable`, no name);
  `wopi_buffer` gets a list of the persons who wrote it under the current lock, each with
  pass and time (empty before the upgrade: such a buffer makes a case for the account of its
  existing `session` only); a table of edit tickets; a partial unique index on `saveKey`.
  An older office module keeps working (its own message, the task in the Inbox). Texts that
  change: the hint of `personal.type_not_allowed`, and in api.md the buffer's removal after
  7 days (it now ends in cases), `DELETE …/wopi-buffer` (removed), and in
  `docs/operator/office.md` the sections on saving with Collabora and on refused saves. An
  office that told a hook's refusal by its status (4xx today) now gets 500.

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
   autosave (first step only; from the second, test 19) or a view pass: nothing.
5. The same PutFile three times, and twice at the same time: one case, one version, same id.
6. Repeated refused saves with new bytes in one pass, and in one ticket: one case with a
   version per save, history keeps them; a new pass makes a second case.
7. "Overwrite" afterwards succeeds with the case's current bytes: the case ends, no second
   version; with earlier bytes of the case, or with other bytes: the case stays.
8. `POST …/save` with a valid ticket and a stale version: 409 `save.kept_apart`, `outdated`;
   with an expired own lock and an unchanged version: saved, no case.
9. `POST …/save` without a ticket: plain refusal, no case; with an expired ticket, one of
   another account and one of another object: 403 `save.ticket_invalid`, nothing written, no
   case. An edit ticket for a caller without write: `rights.denied`; for an agent:
   `save.ticket_persons_only`; the 1 001st: `save.too_many_tickets`. A ticket renewed with the
   old `versionAtOpen` after someone else saved: `save.kept_apart`, `outdated`, original
   untouched. The stored ticket is a hash; the case's `session` is the ticket's id.
10. `accept` when possible: new version of the original by the person, case and task gone;
    without `expectVersion`: 400; while an office lock runs or with a wrong `expectVersion`:
    refused, case open.
11. `keep` into a room with `create`: new object with the bytes by hash, the hooks of the
    modules of its types run on it, case and task gone; without `create`, into a personal room
    or without a content type: refused, case open; with a kernel type in `types`:
    `saveconflict.kernel_only`; `discard`: gone.
12. Read-only: the person reads the case, its content and its earlier versions; the person's
    order writing its content, a text or a field: `rights.denied`; `POST …/wopi-session` for
    the case in mode `edit` gives a view pass; an edit ticket for it: `rights.denied`; the
    person's order deleting it: `saveconflict.use_discard`. Another person, an admin and module
    code cannot read the case (`object.not_found`); an order attaching `base:SaveConflict`
    anywhere, also under a profile that grants it: `saveconflict.kernel_only`.
13. Redaction and purge of the original with an open case: the case is untouched; `accept`
    then answers `object.not_found`, `keep` and `discard` still work.
14. Admin list hides `text`, `originalName` and an unreadable `original`; `admin-discard` of a
    case of an active account, also one older than a year: `saveconflict.owner_active`; of a
    deactivated account: done, audit line; a non-admin gets `rights.denied`.
15. Account delete with open cases: 409 listing them; with confirm, and on purge: cases gone.
16. Inbox: the case's row has one action that opens the case page, in the shape of a declared
    action; the row cannot be completed, and the person's order closing the task is refused.
17. Tenant without tasks: case with `taskPending`, listed on the kernel's page; after tasks is
    activated the sweep attaches the task. Tenant without the office: the route, the cases and
    the three operations work.
18. 101st case and 2 GiB: `saveconflict.too_many` on the route, the usual status without the
    header for the office, nothing kept, the body of the PutFile not read.
19. Office buffers: a refused adoption at Unlock and at lease expiry makes a case for each
    person who wrote the buffer under that lock (two co-editors: two cases, same content),
    joined to the open case of the same pass with its `versionAtOpen`; a deactivated writer
    gets one too, an agent none. A save of another pass first: cases `outdated`; a new lock
    first: cases `lock_lost`, and its autosave does not replace the old buffer before. A
    buffer older than a later save of the same pass: removed, no case. A refused autosave of
    an edit pass makes or updates the case with the answer of point 5. A buffer without lease
    row is taken by the sweep. At the byte limit the buffer stays and `buffersWaiting` counts
    it; at the count limit the case is made. `DELETE …/wopi-buffer`: 405.
20. Backup and restore keep cases, tasks and tickets; `features` lists `save-conflicts`.

## Build steps

Two steps, each one pull request; the feature is listed with the second.

1. **The case and its life from the office.** Points 1 to 3, 5, 6, 7 and 10 to 12, the errors
   they use, `GET save-conflicts` for the caller and the kernel's list and case page. After
   this step no refused office save is lost and every case can be read and ended. Tests 1 to
   7, 10 to 13, 15, 18 and 20 (without tickets and tasks).
2. **The rest.** Edit tickets and the save route (point 8), the task, its sweep and the Inbox
   row (point 4), the administrator's list and discard (point 9), office buffers (point 13),
   the feature (point 14) and the texts of api.md. Tests 8, 9, 14, 16, 17 and 19. The Inbox
   row needs the display kinds of record 0048; if they are not built by then, the row action
   and test 16 follow with them, and the task shows as a plain row that cannot be ticked off.

## Notes from building step 1

Where the first build step differs from or adds to the text above:

- `saveKey` is declared `@unique` rather than `@indexed`: the catalog then makes the partial
  unique index over current rows that point 6 asks for, so no index is added by hand.
- Transactions that write a case carry the function `save_conflict` (a new case) or
  `save_conflict_version` (a new version of it); the ends carry `accept`, `keep` or `discard`.
- A hook refusal answers the office 500 with `X-WOPI-ServerError` and the body error id
  `wopi.save_refused`. Every refusal of the save's order that is not one of the other reasons
  (an invalid, conflict or not-found answer that is no lock, version, right or frozen error)
  counts as `hook`.
- `keep` takes `types` as a list of type names or as a map of type to attributes; `name` (or
  `originalName`) fills the string attribute `name` of the first given type that has one, and
  is dropped when none has.
- `GET save-conflicts` answers 400 `saveconflict.bad_since`, `saveconflict.bad_after` and
  `saveconflict.bad_limit` for malformed query values.
- `saveconflict.too_many` belongs to the save route and comes with step 2; the office never
  sees it (point 12).
- The kernel's list and case page are one frame page, `save-conflicts`; a link to one case for
  the Inbox row comes with step 2.
- No module code runs on the types of a case: the module check refuses hooks and filter hooks
  on `base:SavedDocument` and `base:SaveConflict` (`hook.save_conflict`) and types imprinted on
  them (`type.imprints_on_save_conflict`). The kernel writes a case without module code; the
  ends delete it the same way inside the person's transaction.
- `account.open_save_conflicts` is checked after every right and block of the account's
  delete, so it names cases only to a caller who may delete the account.
- A case is kept under the person's lock, so the limits hold for saves of several passes at
  once.
- An `object.not_found` or `rights.denied` of the save's order counts as `hook` when the kernel
  finds the document readable and writable (a hook raised it about another object).
- `accept` and `keep` take `I3cm-Lock` like any writing request. `accept` leaves the original's
  media type and file name where the case has none (a pass made before the upgrade).
- Autosaves and saves of a view pass keep the answers they had before save conflicts. Saves of
  agents and of a person at the limit keep nothing but get the new answers. For every save a lost
  lock comes before an outdated state.
- The routes, errors and the order field `confirm` are in api.md with step 1 already.

## To confirm in the office tests

The build follows the decision above; these two points are checked against Collabora and
ONLYOFFICE and changed only if the tests say so.

1. **WOPI lock expired while idle, version unchanged:** the decision diverts with `lock_lost`.
   Writing instead, as the generic route does, is better for the user if both offices take the
   answer.
2. **Hook refusals as 500** with `X-WOPI-ServerError`: the office then shows "saving failed".
   WOPI knows 409 only as a lock mismatch, so a hook's 409 without a lock would be read as a
   lock or document conflict.
